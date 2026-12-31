// SPDX-License-Identifier: GPL-3.0-or-later
//! sb4a control CLI. Mirrors the Go `wanboxctl` command surface plus a
//! standard-config entry point for GUI-generated `config.json`.

use sb4a_core::error::{self, Code};
use sb4a_core::process;
use sb4a_core::runtime::Runtime;
use sb4a_core::snapshot::{self, Snapshot};
use sb4a_core::state::Response;
use sb4a_core::supervisor::{redact_auth_url, Supervisor};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const DATA_ROOT: &str = "/data/adb/sb4a";
/// Exported snapshots are user-visible backups; both import and export stay in
/// this one folder so the app never browses the rest of Downloads.
const EXPORT_DIR: &str = "/sdcard/Download/sb4a";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if handle_help(&args) {
        return;
    }
    let runtime = runtime_from_exe();

    if args.as_slice() == ["bridge"] {
        let error = if !is_root() {
            Some(error::ROOT_REQUIRED)
        } else if let Err(code) = process::independent_cgroup() {
            Some(code)
        } else {
            bridge(&runtime).err()
        };
        if let Some(code) = error {
            eprintln!("error: {}", sanitize(&code));
            std::process::exit(1);
        }
        return;
    }

    let error = if !is_root() {
        Some(error::ROOT_REQUIRED)
    } else if let Err(code) = process::independent_cgroup() {
        Some(code)
    } else {
        run(&runtime, &args).err()
    };

    // Commands whose stdout is the payload, not a status envelope: a trailing
    // envelope would corrupt the pipe, so they report errors through stderr and
    // the exit code.
    let raw = match args.as_slice() {
        [command] if command == "ip" || command == "nodes" || command == "module" => true,
        [group, action] if group == "config" && (action == "convert" || action == "list") => true,
        [group, action, ..] if group == "config" && (action == "export" || action == "exports") => {
            true
        }
        [command, ..] if command == "delay" => true,
        [command, ..] if command == "sub" || command == "template" => true,
        [group, action] if group == "ruleset" && action == "status" => true,
        [command, action] if command == "share" && action == "status" => true,
        [command, action, flag]
            if command == "share" && action == "status" && flag == "--no-clean" =>
        {
            true
        }
        [group, action, ..] if group == "node" && action == "select" => true,
        [command, ..] if command == "tailscale" => true,
        [command, ..] if command == "apps" => true,
        _ => false,
    };
    if raw {
        if let Some(code) = &error {
            eprintln!("error: {}", sanitize(code));
            std::process::exit(1);
        }
        return;
    }

    let mut state = runtime.status();
    if args.as_slice() == ["logs"] {
        state.events = runtime.events();
        // The full core output is too large for a JSON envelope; point at it.
        if runtime.path(&["runtime", "core.log"]).exists() {
            println!(
                "core.log: {}",
                runtime.path(&["runtime", "core.log"]).display()
            );
        }
    }
    let response = Response::new(state, error.map(|code| sanitize(&code)));
    println!("{}", serde_json::to_string(&response).unwrap_or_default());
    if !response.ok {
        std::process::exit(1);
    }
}

/// Long-lived bridge for the Android app. Newline-delimited JSON over
/// stdin/stdout: status is pushed once per second, and each request runs this
/// same binary with an argv vector (never a shell). The app is the only writer
/// on the pipe, so the pipe itself is the authorization boundary.
fn bridge(runtime: &Runtime) -> Result<(), Code> {
    let running = Arc::new(AtomicBool::new(true));
    let (line_tx, line_rx) = mpsc::channel::<String>();
    let (tick_tx, tick_rx) = mpsc::channel::<()>();

    std::thread::spawn(move || {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        for line in line_rx {
            if writeln!(out, "{line}").is_err() || out.flush().is_err() {
                break;
            }
        }
    });

    let _ = line_tx.send(
        serde_json::json!({
            "event": "ready",
            "version": env!("CARGO_PKG_VERSION"),
        })
        .to_string(),
    );

    {
        let sender = line_tx.clone();
        let running = Arc::clone(&running);
        std::thread::spawn(move || {
            let runtime = runtime_from_exe();
            let mut tick: u64 = 0;
            loop {
                if !running.load(Ordering::Relaxed) {
                    break;
                }
                let text = status_text(&runtime, tick % 10 == 0);
                let event = serde_json::json!({ "event": "status", "text": text });
                if sender.send(event.to_string()).is_err() {
                    break;
                }
                tick = tick.wrapping_add(1);
                match tick_rx.recv_timeout(Duration::from_secs(1)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    }

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let id = value
            .get("id")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        match value
            .get("cmd")
            .and_then(|value| value.as_str())
            .unwrap_or("")
        {
            "run" => {
                let args: Vec<String> = value
                    .get("argv")
                    .and_then(|value| value.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let input = value
                    .get("input")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned);
                if args.is_empty()
                    || matches!(
                        args[0].as_str(),
                        "bridge" | "help" | "--help" | "-h" | "--version"
                    )
                {
                    let _ = line_tx.send(bridge_error(id, "arguments_invalid"));
                    continue;
                }
                let sender = line_tx.clone();
                std::thread::spawn(move || {
                    let result = run_bridge_child(&args, input.as_deref());
                    let _ = sender.send(
                        serde_json::json!({
                            "id": id,
                            "ok": result.success,
                            "code": result.code,
                            "stdout": result.stdout,
                            "stderr": result.stderr,
                        })
                        .to_string(),
                    );
                });
            }
            "logs" => {
                let lines = value
                    .get("lines")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(300)
                    .min(5000) as usize;
                let text = tail_log(runtime, lines);
                let _ = line_tx.send(
                    serde_json::json!({
                        "id": id,
                        "ok": true,
                        "code": 0,
                        "stdout": text,
                        "stderr": "",
                    })
                    .to_string(),
                );
            }
            "status" => {
                let _ = tick_tx.send(());
                let _ = line_tx.send(
                    serde_json::json!({
                        "id": id,
                        "ok": true,
                        "code": 0,
                        "stdout": "",
                        "stderr": "",
                    })
                    .to_string(),
                );
            }
            "ping" => {
                let _ = line_tx.send(
                    serde_json::json!({
                        "id": id,
                        "ok": true,
                        "code": 0,
                        "stdout": "",
                        "stderr": "",
                    })
                    .to_string(),
                );
            }
            _ => {
                let _ = line_tx.send(bridge_error(id, "arguments_invalid"));
            }
        }
    }
    running.store(false, Ordering::Relaxed);
    Ok(())
}

struct BridgeChild {
    success: bool,
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_bridge_child(args: &[String], input: Option<&str>) -> BridgeChild {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return bridge_child_error(format!("无法定位 sb4a：{err}")),
    };
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return bridge_child_error(format!("命令执行失败：{err}")),
    };
    if let Some(input) = input {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.as_bytes());
        }
    }
    match child.wait_with_output() {
        Ok(output) => BridgeChild {
            success: output.status.success(),
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(err) => bridge_child_error(format!("命令执行失败：{err}")),
    }
}

fn bridge_child_error(message: String) -> BridgeChild {
    BridgeChild {
        success: false,
        code: -1,
        stdout: String::new(),
        stderr: message,
    }
}

fn bridge_error(id: u64, code: &str) -> String {
    serde_json::json!({
        "id": id,
        "ok": false,
        "code": code,
        "stdout": "",
        "stderr": format!("error: {code}"),
    })
    .to_string()
}

fn status_text(runtime: &Runtime, with_night: bool) -> String {
    let state = runtime.status();
    let connected = state.phase == "connected";
    let pid = state.core.pid;
    let response = Response::new(state, None);
    let mut text = serde_json::to_string(&response).unwrap_or_default();
    text.push_str("\n__SB4A_AUTOSTART__\n");
    if let Ok(raw) = std::fs::read_to_string(runtime.path(&["boot.json"])) {
        text.push_str(raw.trim());
    }
    text.push_str("\n__SB4A_CORE_MEM__\n");
    if let Some(mem) = core_mem(pid) {
        text.push_str(&mem);
    }
    text.push_str("\n__SB4A_NIGHT__\n");
    if with_night {
        if let Some(night) = night_mode() {
            text.push_str(&night);
        }
    }
    if connected {
        // Written by rootbox on every Tailscale state change. The app reads it
        // from the same one-second status stream instead of polling the CLI.
        text.push_str("\n__SB4A_TAILSCALE__\n");
        text.push_str(
            &tailscale_live_text(runtime).unwrap_or_else(|| "{\"endpoints\":[]}".to_owned()),
        );
    }
    text
}

fn core_mem(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let raw = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mut rss = 0u64;
    let mut anon = 0u64;
    for line in raw.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            if let Some(parsed) = value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok())
            {
                rss = parsed;
            }
        } else if let Some(value) = line.strip_prefix("RssAnon:") {
            if let Some(parsed) = value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok())
            {
                anon = parsed;
            }
        }
    }
    (rss > 0).then(|| format!("{rss} {anon}"))
}

fn night_mode() -> Option<String> {
    let output = Command::new("cmd")
        .args(["uimode", "night"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find(|line| line.contains("Night mode"))
        .map(|line| line.trim().to_owned())
}

fn tail_log(runtime: &Runtime, lines: usize) -> String {
    const WINDOW: u64 = 256 * 1024;
    let path = runtime.path(&["runtime", "core.log"]);
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(_) => return "(暂无日志)".to_owned(),
    };
    let length = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let start = length.saturating_sub(WINDOW);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return "(暂无日志)".to_owned();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return "(暂无日志)".to_owned();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut items: Vec<&str> = text.lines().collect();
    if start > 0 && !items.is_empty() {
        items.remove(0);
    }
    let begin = items.len().saturating_sub(lines);
    items[begin..]
        .iter()
        .map(|line| redact_auth_url(line))
        .collect::<Vec<_>>()
        .join("\n")
}

const HELP: &str = "\
sb4a — sing-box root module control

Usage:
  sb4a <command> [arguments]
  sb4a help <group>
  sb4a --version

Service:
  status                    print the core state as JSON
  start | stop | restart | reload
                            control the core
  logs                      print recent status events
  ip                        print the current exit IP
  autostart on|off          start the core at boot
  module                    print module information

Configuration:
  config list               list saved profiles
  config use <revision>     switch the active profile
  config import             import a config or snapshot from stdin
  config import --file      import a file from Download/sb4a
  config export [--save]    print or save the active snapshot
  config exports            list exported files
  config apply|validate     apply or validate a snapshot from stdin
  config convert            print a portable config
  config rollback           restore the previous generation

Subscriptions:
  sub list | add | update | remove
  template list | show | import | remove

Nodes and rulesets:
  nodes                     list proxy groups and concrete outbounds
  node select <group> <tag> switch a selector member
  delay [tag]               test node latency
  ruleset status | list | update | download

Tailscale:
  tailscale status          print endpoint state as JSON
  tailscale enable          add a tailscale endpoint to the current config
  tailscale hostname <endpoint> <name>
                            rename this device in Tailscale
  tailscale exit-node <endpoint> <stable-id|->
                            use or clear an exit node for this run
  tailscale logout <endpoint>
                            sign out and start a new login

Hotspot sharing:
  share status              print enabled / running / port
  share on | off            enable or disable transparent sharing
  share refresh             reinstall rules for the current uplink

Per-app routing:
  apps status               print the app filter as JSON
  apps set                  read {\"mode\":\"…\",\"packages\":[…]} from stdin and apply

Run `sb4a help <group>` for one group.
";

const HELP_CONFIG: &str = "\
sb4a config

  config list
  config use <revision>
  config export [<revision>]
  config export --save
  config exports
  config import [--name <name>]
  config import --file
  config convert
  config apply|validate < snapshot.json
  config rollback

`config import` and `config apply|validate` read stdin. `config export --save`
writes to Download/sb4a.
";

const HELP_SUB: &str = "\
sb4a sub / template

  sub list
  sub add                    read {\"name\",\"url\",\"template\"} JSON from stdin
  sub add <name> <url> [template]
  sub update [name]
  sub remove <name>

  template list
  template show <name>
  template import <name>     read the template from stdin
  template remove <name>
";

const HELP_NODE: &str = "\
sb4a node / delay

  nodes
  node select <group> <tag>
  node select                read {\"group\",\"tag\"} JSON from stdin
  delay [tag]

`delay` needs a running core: it probes through the loopback Clash API.
";

const HELP_TAILSCALE: &str = "\
sb4a tailscale

  tailscale status
  tailscale enable
  tailscale hostname <endpoint> <name>
  tailscale exit-node <endpoint> <stable-id|->
  tailscale logout <endpoint>

`status` prints the live endpoint state, including the login URL when the
endpoint needs authentication. `enable` appends a tagged Tailscale endpoint
(named sb4a by default) to the active config and does not change routing.
`hostname` renames this device: 1–63 ASCII letters, digits or hyphens. It
applies a new config revision and restarts a running core, keeping the login.
`exit-node` uses `-` to clear the selection. Exit-node and logout changes apply
to the running core only.
";

const HELP_RULESET: &str = "\
sb4a ruleset

  ruleset status
  ruleset list
  ruleset update
  ruleset download <family> <code> [url]
";

const HELP_SHARE: &str = "\
sb4a share

  share status
  share on
  share off
  share refresh

`share refresh` reinstalls the firewall rules for the current default route;
use it after switching Wi-Fi / mobile data. It does not restart the core on
success and returns share_disabled, share_not_running or share_routing_failed
when it cannot apply. If the old rules cannot be replaced, the core is stopped
so hotspot clients are not left silently unproxied.
";

const HELP_APPS: &str = "\
sb4a apps

  apps status
  apps set

`apps status` prints {\"mode\",\"packages\",\"applicable\",\"resolved\"};
`applicable` is false when the active config has no TUN inbound with
`auto_route: true`, in which case the saved filter has no effect; `resolved`
is how many selected packages resolve to a UID in packages.list.
`apps set` reads {\"mode\":\"off|allow|exclude\",\"packages\":[...]} from stdin.
`allow` sends only the listed apps through the core; `exclude` lets them
bypass it. `allow` requires at least one package and fails closed when no
selected package resolves to a UID. The active config needs a TUN inbound with
`auto_route: true`; otherwise the filter is saved but has no effect
(`apps_no_tun`). A running core restarts so the TUN UID rules take effect;
after installing or removing an app, save again or restart the core to refresh
the resolved UIDs. Excluded apps still use the config DNS because the system
DNS is hijacked globally; only their connections bypass the core.
";

const HELP_SERVICE: &str = "\
sb4a service

  status
  start
  stop
  restart | reload
  logs
  ip
  autostart on|off
  module

`status` prints the JSON envelope; `ip` prints {\"ip\",\"country\"}.
";

fn handle_help(args: &[String]) -> bool {
    if let [help, flag] = args {
        if help == "help" && matches!(flag.as_str(), "-V" | "--version") {
            println!("sb4a {}", env!("CARGO_PKG_VERSION"));
            return true;
        }
    }
    if let Some(topic) = help_topic(args) {
        match topic {
            Some(topic) => print_help_topic(topic),
            None => print!("{HELP}"),
        }
        return true;
    }
    if let [arg] = args {
        if matches!(arg.as_str(), "-V" | "--version") {
            println!("sb4a {}", env!("CARGO_PKG_VERSION"));
            return true;
        }
    }
    false
}

fn help_topic(args: &[String]) -> Option<Option<&str>> {
    if args.len() > 1 && args.iter().any(|arg| is_help_flag(arg)) {
        return Some(
            args.iter()
                .find(|arg| arg.as_str() != "help" && !arg.starts_with('-'))
                .map(String::as_str),
        );
    }
    match args {
        [] => Some(None),
        [arg] if arg == "help" || is_help_flag(arg) => Some(None),
        [help, topic] if help == "help" => Some(Some(topic)),
        _ => None,
    }
}

fn is_help_flag(arg: &str) -> bool {
    matches!(arg, "-h" | "--help")
}

fn print_help_topic(topic: &str) {
    match group_help(topic) {
        Some(text) => print!("{text}"),
        None => {
            eprintln!("sb4a: unknown help topic `{topic}`");
            eprint!("{HELP}");
            std::process::exit(2);
        }
    }
}

fn group_help(topic: &str) -> Option<&'static str> {
    Some(match topic {
        "config" => HELP_CONFIG,
        "sub" | "template" => HELP_SUB,
        "node" | "nodes" | "delay" => HELP_NODE,
        "tailscale" => HELP_TAILSCALE,
        "ruleset" => HELP_RULESET,
        "share" => HELP_SHARE,
        "apps" => HELP_APPS,
        "service" | "status" | "start" | "stop" | "restart" | "reload" | "logs" | "ip"
        | "autostart" | "module" => HELP_SERVICE,
        _ => return None,
    })
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

fn sanitize(code: &Code) -> String {
    if error::is_valid_code(code.0) {
        code.0.to_string()
    } else {
        error::MODULE_OPERATION_FAILED.0.to_string()
    }
}

fn runtime_from_exe() -> Runtime {
    let module_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|p| p.to_path_buf()))
        .and_then(|bin| bin.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("/data/adb/modules/sb4a"));
    Runtime::new(DATA_ROOT, module_dir)
}

fn run(runtime: &Runtime, args: &[String]) -> Result<(), Code> {
    match args {
        [command] if command == "status" || command == "logs" => Ok(()),
        [command] if command == "module" => {
            println!(
                "{}",
                serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "moduleDir": runtime.module_dir().display().to_string(),
                    "dataDir": runtime.root().display().to_string(),
                })
            );
            Ok(())
        }
        [command] if command == "ip" => ip_lookup(),
        [command] if command == "nodes" => list_nodes(runtime),
        [group, action] if group == "node" && action == "select" => select_node_stdin(runtime),
        [group, action, target, tag] if group == "node" && action == "select" => {
            select_node(runtime, target, tag)
        }
        [command] if command == "tailscale" => tailscale_status(runtime),
        [group, action] if group == "tailscale" && action == "status" => tailscale_status(runtime),
        [group, action] if group == "tailscale" && action == "enable" => tailscale_enable(runtime),
        [group, action, endpoint, hostname] if group == "tailscale" && action == "hostname" => {
            tailscale_hostname(runtime, endpoint, hostname)
        }
        [group, action, endpoint, stable_id] if group == "tailscale" && action == "exit-node" => {
            tailscale_exit_node(runtime, endpoint, stable_id)
        }
        [group, action, endpoint] if group == "tailscale" && action == "logout" => {
            tailscale_logout(runtime, endpoint)
        }
        [group, tag] if group == "delay" => test_delays(runtime, Some(tag.as_str())),
        [command] if command == "delay" => test_delays(runtime, None),
        [command] if command == "start" => start(runtime),
        [command] if command == "stop" => Supervisor::stop(runtime),
        [command] if command == "restart" || command == "reload" => {
            // One lock for the whole stop-then-start window: another CLI must
            // not slip an `apply` in between.
            let guard = runtime.lock()?;
            Supervisor::stop(runtime)?;
            start_locked(runtime, guard)
        }
        [group, action] if group == "config" && action == "rollback" => rollback(runtime),
        [group, action] if group == "config" && action == "list" => list_profiles(runtime),
        [group, action] if group == "config" && action == "export" => {
            export_config(runtime, None, false)
        }
        [group, action, flag] if group == "config" && action == "export" && flag == "--save" => {
            export_config(runtime, None, true)
        }
        [group, action, revision] if group == "config" && action == "export" => {
            export_config(runtime, Some(revision), false)
        }
        [group, action] if group == "config" && action == "exports" => list_exports(),
        [group, action, flag] if group == "config" && action == "import" && flag == "--file" => {
            import_config_file(runtime)
        }
        [group, action, revision] if group == "config" && action == "use" => {
            use_profile(runtime, revision)
        }
        [command, action] if command == "config" && action == "import" => {
            import_config(runtime, None)
        }
        [command, action, flag, name]
            if command == "config" && action == "import" && flag == "--name" =>
        {
            import_config(runtime, Some(name))
        }
        // `config convert` prints a portable config to stdout without touching
        // the active generation, so it can be inspected before applying.
        [command, action] if command == "config" && action == "convert" => convert_config(),
        [group, action] if group == "config" && (action == "apply" || action == "validate") => {
            let mut raw = Vec::new();
            std::io::stdin()
                .take(snapshot::MAX_SNAPSHOT_BYTES + 1)
                .read_to_end(&mut raw)
                .map_err(|_| error::SNAPSHOT_INVALID)?;
            let snapshot = snapshot::decode_any(&raw)?;
            if action == "validate" {
                let revision = runtime.stage(&snapshot)?;
                sb4a_core::supervisor::check_generation(runtime, &revision)
            } else {
                apply(runtime, snapshot)?;
                Ok(())
            }
        }
        [group, action] if group == "autostart" && (action == "on" || action == "off") => {
            let _guard = runtime.lock()?;
            sb4a_core::atomic::write_json(
                &runtime.path(&["boot.json"]),
                &serde_json::json!({ "autoStart": action == "on" }),
            )
            .map_err(|_| error::STATE_WRITE_FAILED)
        }
        [group, action] if group == "ruleset" && action == "status" => {
            let rulesets = sb4a_core::ruleset::status(runtime);
            println!(
                "{}",
                serde_json::json!({ "schemaVersion": 1, "rulesets": rulesets })
            );
            Ok(())
        }
        [command, action] if command == "share" && action == "status" => {
            share_status(runtime, true)
        }
        [command, action, flag]
            if command == "share" && action == "status" && flag == "--no-clean" =>
        {
            share_status(runtime, false)
        }
        [command, action] if command == "share" && action == "refresh" => refresh_share(runtime),
        [command, action] if command == "share" && (action == "on" || action == "off") => {
            set_share(runtime, action == "on")
        }
        [command, action] if command == "apps" && action == "status" => apps_status(runtime),
        [command, action] if command == "apps" && action == "set" => apps_set(runtime),
        [group, action] if group == "ruleset" && action == "update" => {
            sb4a_core::ruleset::update_all(runtime)
        }
        [group, action] if group == "ruleset" && action == "list" => {
            for name in sb4a_core::ruleset::list_cached(runtime) {
                println!("{name}");
            }
            Ok(())
        }
        // `ruleset download <family> <code> [url]` pulls one ruleset into the
        // active generation so a config can reference it offline. Supplying a URL
        // uses that source instead of the default mirror.
        [group, action, family, code] if group == "ruleset" && action == "download" => {
            let path = sb4a_core::ruleset::download(runtime, family, code)?;
            runtime.record_event("ruleset_downloaded");
            println!("{}", path.display());
            Ok(())
        }
        [group, action, family, code, url] if group == "ruleset" && action == "download" => {
            let path = sb4a_core::ruleset::download_from(runtime, family, code, Some(url))?;
            runtime.record_event("ruleset_downloaded");
            println!("{}", path.display());
            Ok(())
        }
        [group, action] if group == "sub" && action == "list" => list_subscriptions(runtime),
        [group, action, name] if group == "sub" && action == "update" => {
            update_subscription(runtime, name)
        }
        [group, action] if group == "sub" && action == "update" => {
            update_all_subscriptions(runtime)
        }
        [group, action] if group == "sub" && action == "add" => add_subscription_stdin(runtime),
        [group, action, name, url] if group == "sub" && action == "add" => {
            add_subscription(runtime, name, url, "")
        }
        [group, action, name, url, template] if group == "sub" && action == "add" => {
            add_subscription(runtime, name, url, template)
        }
        [group, action, name] if group == "sub" && action == "remove" => {
            remove_subscription(runtime, name)
        }
        [group, action] if group == "template" && action == "list" => list_templates(runtime),
        [group, action, name] if group == "template" && action == "show" => {
            show_template(runtime, name)
        }
        [group, action, name] if group == "template" && action == "import" => {
            import_template(runtime, name)
        }
        [group, action, name] if group == "template" && action == "remove" => {
            remove_template(runtime, name)
        }
        [internal, action] if internal == "__internal" && action == "supervise" => {
            supervise(runtime)
        }
        [internal, action] if internal == "__internal" && action == "boot" => boot(runtime),
        _ => Err(error::ARGUMENTS_INVALID),
    }
}

/// Print the current exit IP and its country as Cloudflare sees them. The
/// request follows the device's route, so with the TUN up it reports the proxy
/// exit; with the core stopped it reports the carrier's IP.
fn ip_lookup() -> Result<(), Code> {
    let curl = std::process::Command::new("curl")
        .args([
            "-fsS",
            "--max-time",
            "8",
            "--max-filesize",
            "65536",
            "https://www.cloudflare.com/cdn-cgi/trace",
        ])
        .output()
        .map_err(|_| error::IP_LOOKUP_FAILED)?;
    if !curl.status.success() {
        return Err(error::IP_LOOKUP_FAILED);
    }
    let text = String::from_utf8_lossy(&curl.stdout);
    let (ip, country) = parse_trace(&text).ok_or(error::IP_LOOKUP_FAILED)?;
    println!("{}", serde_json::json!({ "ip": ip, "country": country }));
    Ok(())
}

fn parse_trace(text: &str) -> Option<(String, String)> {
    let mut ip = None;
    let mut country = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("ip=") {
            let value = value.trim();
            value.parse::<std::net::IpAddr>().ok()?;
            ip = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("loc=") {
            country = value.trim().to_owned();
        }
    }
    Some((ip?, country))
}

const DELAY_PROBE_URL: &str = "https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204";
/// One curl process per probe; cap the fan-out so a large subscription cannot
/// exhaust the phone while still testing dozens of nodes at once.
const DELAY_CONCURRENCY: usize = 32;

struct NodeInfo {
    tag: String,
    kind: String,
    server: String,
    port: u64,
}

struct GroupInfo {
    tag: String,
    kind: String,
    now: String,
    all: Vec<String>,
    selectable: bool,
}

/// Concrete proxy outbounds (an address to test), in config order. Direct,
/// block, dns, selectors and urltest groups are not nodes.
fn nodes_from_config(config: &serde_json::Value) -> Vec<NodeInfo> {
    let Some(outbounds) = config.get("outbounds").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for outbound in outbounds {
        let (Some(tag), Some(kind), Some(server), Some(port)) = (
            outbound.get("tag").and_then(|value| value.as_str()),
            outbound.get("type").and_then(|value| value.as_str()),
            outbound.get("server").and_then(|value| value.as_str()),
            outbound.get("server_port").and_then(|value| value.as_u64()),
        ) else {
            continue;
        };
        if matches!(kind, "direct" | "block" | "dns" | "selector" | "urltest")
            || tag.is_empty()
            || server.is_empty()
        {
            continue;
        }
        nodes.push(NodeInfo {
            tag: tag.to_owned(),
            kind: kind.to_owned(),
            server: server.to_owned(),
            port,
        });
    }
    nodes
}

fn node_list(runtime: &Runtime) -> Result<Vec<NodeInfo>, Code> {
    let (_, snapshot) = runtime.current()?;
    let snapshot = snapshot.ok_or(error::CONFIG_MISSING)?;
    Ok(nodes_from_config(&snapshot.config))
}

/// Selector and urltest groups from the config, in config order. The current
/// member is the config default until the running core's Clash API answers.
fn groups_from_config(config: &serde_json::Value) -> Vec<GroupInfo> {
    let Some(outbounds) = config.get("outbounds").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut groups = Vec::new();
    for outbound in outbounds {
        let kind = outbound.get("type").and_then(|value| value.as_str());
        if !matches!(kind, Some("selector" | "urltest")) {
            continue;
        }
        let Some(tag) = outbound.get("tag").and_then(|value| value.as_str()) else {
            continue;
        };
        let all: Vec<String> = outbound
            .get("outbounds")
            .and_then(|value| value.as_array())
            .map(|members| {
                members
                    .iter()
                    .filter_map(|member| member.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let now = outbound
            .get("default")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .or_else(|| all.first().cloned())
            .unwrap_or_default();
        groups.push(GroupInfo {
            tag: tag.to_owned(),
            kind: kind.unwrap_or_default().to_owned(),
            now,
            all,
            selectable: kind == Some("selector"),
        });
    }
    groups
}

struct RuntimeGroup {
    now: String,
    all: Vec<String>,
    selectable: bool,
}

/// The live groups, keyed by tag, from the loopback Clash API. `None` when the
/// core is stopped or the API is not ready; config defaults are used then.
fn runtime_groups(
    credentials: &sb4a_core::clash::Credentials,
) -> Option<std::collections::HashMap<String, RuntimeGroup>> {
    let auth = format!("Authorization: Bearer {}", credentials.secret);
    let url = format!("http://127.0.0.1:{}/proxies", credentials.port);
    let output = std::process::Command::new("curl")
        .args(["-fsS", "--max-time", "3", "-H", &auth, &url])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let proxies = value.get("proxies")?.as_object()?;
    let mut groups = std::collections::HashMap::new();
    for (tag, proxy) in proxies {
        let api_kind = proxy.get("type").and_then(|value| value.as_str());
        if !matches!(api_kind, Some("Selector" | "URLTest")) || tag == "GLOBAL" {
            continue;
        }
        let all: Vec<String> = proxy
            .get("all")
            .and_then(|value| value.as_array())
            .map(|members| {
                members
                    .iter()
                    .filter_map(|member| member.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        groups.insert(
            tag.clone(),
            RuntimeGroup {
                now: proxy
                    .get("now")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_owned(),
                all,
                selectable: api_kind == Some("Selector"),
            },
        );
    }
    Some(groups)
}

fn list_nodes(runtime: &Runtime) -> Result<(), Code> {
    let (_, snapshot) = runtime.current()?;
    let snapshot = snapshot.ok_or(error::CONFIG_MISSING)?;
    let nodes: Vec<_> = nodes_from_config(&snapshot.config)
        .into_iter()
        .map(|node| {
            serde_json::json!({
                "tag": node.tag,
                "type": node.kind,
                "server": node.server,
                "port": node.port,
            })
        })
        .collect();
    let live = sb4a_core::clash::credentials(runtime)
        .ok()
        .and_then(|credentials| runtime_groups(&credentials));
    let groups: Vec<_> = groups_from_config(&snapshot.config)
        .into_iter()
        .map(|mut group| {
            if let Some(live) = live.as_ref().and_then(|groups| groups.get(&group.tag)) {
                group.now = live.now.clone();
                group.all = live.all.clone();
                group.selectable = live.selectable;
            }
            serde_json::json!({
                "tag": group.tag,
                "type": group.kind,
                "now": group.now,
                "all": group.all,
                "selectable": group.selectable,
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({ "nodes": nodes, "groups": groups })
    );
    Ok(())
}

const TAILSCALE_STATUS_MAX: u64 = 2 << 20;
const TAILSCALE_RESULT_MAX: u64 = 16 << 10;

fn tailscale_live(runtime: &Runtime) -> Option<serde_json::Value> {
    let value: serde_json::Value = sb4a_core::atomic::read_json(
        &runtime.path(&["runtime", "tailscale.json"]),
        TAILSCALE_STATUS_MAX,
    )
    .ok()?;
    value.get("endpoints")?.as_array()?;
    Some(value)
}

fn tailscale_live_text(runtime: &Runtime) -> Option<String> {
    serde_json::to_string(&tailscale_live(runtime)?).ok()
}

/// Tailscale endpoints that the current config asks for, in config order.
fn tailscale_endpoints_from_config(config: &serde_json::Value) -> Vec<serde_json::Value> {
    let Some(endpoints) = config.get("endpoints").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for (index, endpoint) in endpoints.iter().enumerate() {
        if endpoint.get("type").and_then(|value| value.as_str()) != Some("tailscale") {
            continue;
        }
        let tag = endpoint
            .get("tag")
            .and_then(|value| value.as_str())
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| index.to_string());
        if !seen.insert(tag.clone()) {
            continue;
        }
        result.push(serde_json::json!({
            "tag": tag,
            "state": "Stopped",
            "acceptRoutes": endpoint.get("accept_routes").and_then(|value| value.as_bool()).unwrap_or(false),
            "hostname": endpoint.get("hostname").and_then(|value| value.as_str()).unwrap_or(""),
        }));
    }
    result
}

/// Merge live rootbox state by tag. Endpoints the config no longer has are
/// dropped, and endpoints rootbox has not reported yet show Starting/Stopped.
fn merge_tailscale(
    config: &serde_json::Value,
    live: Option<&serde_json::Value>,
    running: bool,
) -> Vec<serde_json::Value> {
    let live: std::collections::HashMap<String, serde_json::Value> = live
        .and_then(|value| value.get("endpoints"))
        .and_then(|value| value.as_array())
        .map(|endpoints| {
            endpoints
                .iter()
                .filter_map(|endpoint| {
                    endpoint
                        .get("tag")
                        .and_then(|value| value.as_str())
                        .map(|tag| (tag.to_owned(), endpoint.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut merged = Vec::new();
    for mut configured in tailscale_endpoints_from_config(config) {
        let Some(tag) = configured
            .get("tag")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
        else {
            continue;
        };
        if let Some(live_endpoint) = live.get(&tag) {
            let mut entry = live_endpoint.clone();
            if entry.get("state").is_none() {
                entry["state"] = serde_json::json!(if running { "Starting" } else { "Stopped" });
            }
            if entry.get("acceptRoutes").is_none() {
                entry["acceptRoutes"] = configured["acceptRoutes"].clone();
            }
            if entry.get("hostname").is_none() {
                entry["hostname"] = configured["hostname"].clone();
            }
            merged.push(entry);
        } else {
            if running {
                configured["state"] = serde_json::json!("Starting");
            }
            merged.push(configured);
        }
    }
    merged
}

fn tailscale_report(runtime: &Runtime) -> Result<serde_json::Value, Code> {
    let running = runtime.status().phase == "connected";
    let live = if running {
        tailscale_live(runtime)
    } else {
        None
    };
    let (_, snapshot) = runtime.current()?;
    let endpoints = snapshot
        .as_ref()
        .map(|snapshot| merge_tailscale(&snapshot.config, live.as_ref(), running))
        .unwrap_or_default();
    Ok(serde_json::json!({ "running": running, "endpoints": endpoints }))
}

fn tailscale_status(runtime: &Runtime) -> Result<(), Code> {
    println!("{}", tailscale_report(runtime)?);
    Ok(())
}

fn tailscale_exit_node(runtime: &Runtime, endpoint: &str, stable_id: &str) -> Result<(), Code> {
    let stable_id = if stable_id == "-" { "" } else { stable_id };
    tailscale_action(runtime, endpoint, "exit_node", stable_id)
}

fn tailscale_logout(runtime: &Runtime, endpoint: &str) -> Result<(), Code> {
    tailscale_action(runtime, endpoint, "logout", "")
}

/// Add a Tailscale endpoint to the active config so the app has something to
/// log in to. The endpoint is tagged (tag collisions get a suffix) and route
/// rules are left untouched: joining the tailnet is opt-in, not a traffic
/// switch.
fn tailscale_enable(runtime: &Runtime) -> Result<(), Code> {
    let (current_revision, current) = runtime.current()?;
    let mut snapshot = current.ok_or(error::CONFIG_MISSING)?;
    let Some(tag) = add_tailscale_endpoint(&mut snapshot.config)? else {
        println!(
            "{}",
            serde_json::json!({ "enabled": false, "reason": "already" })
        );
        return Ok(());
    };
    // Compare-and-swap against the revision we just read, so a config switch
    // racing this command is not silently overwritten.
    snapshot.expected_revision = current_revision.clone();
    let revision = apply(runtime, snapshot)?;
    // Keep the active profile, and the subscription that generated it, pointing
    // at the new revision instead of spawning a duplicate.
    point_registry_at_revision(runtime, &current_revision, &revision)?;
    println!(
        "{}",
        serde_json::json!({ "enabled": true, "tag": tag, "revision": revision })
    );
    Ok(())
}

/// Rename the device inside an existing Tailscale endpoint. The name is a DNS
/// label; rootbox passes it to the endpoint at startup, so `apply` restarts a
/// running core. The state directory keeps the login.
fn tailscale_hostname(runtime: &Runtime, endpoint: &str, name: &str) -> Result<(), Code> {
    let name = normalize_tailscale_hostname(name)?;
    let (current_revision, current) = runtime.current()?;
    let mut snapshot = current.ok_or(error::CONFIG_MISSING)?;
    if !set_tailscale_hostname(&mut snapshot.config, endpoint, name)? {
        println!(
            "{}",
            serde_json::json!({ "hostname": name, "changed": false })
        );
        return Ok(());
    }
    snapshot.expected_revision = current_revision.clone();
    let revision = apply(runtime, snapshot)?;
    point_registry_at_revision(runtime, &current_revision, &revision)?;
    println!(
        "{}",
        serde_json::json!({ "hostname": name, "changed": true, "revision": revision })
    );
    Ok(())
}

/// The control plane treats this as the machine name, so keep it a DNS label:
/// 1–63 ASCII letters, digits or hyphens, not on either edge.
fn normalize_tailscale_hostname(name: &str) -> Result<&str, Code> {
    let name = name.trim();
    let valid = !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if valid {
        Ok(name)
    } else {
        Err(error::TAILSCALE_HOSTNAME_INVALID)
    }
}

fn set_tailscale_hostname(
    config: &mut serde_json::Value,
    endpoint: &str,
    name: &str,
) -> Result<bool, Code> {
    let Some(endpoints) = config
        .get_mut("endpoints")
        .and_then(|value| value.as_array_mut())
    else {
        return Err(error::TAILSCALE_NOT_FOUND);
    };
    for (index, item) in endpoints.iter_mut().enumerate() {
        if item.get("type").and_then(|value| value.as_str()) != Some("tailscale") {
            continue;
        }
        // Untagged endpoints are addressed by their index, like `nodes` does.
        let tag = item
            .get("tag")
            .and_then(|value| value.as_str())
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| index.to_string());
        if tag != endpoint {
            continue;
        }
        let object = item.as_object_mut().ok_or(error::CONFIG_INVALID)?;
        if object.get("hostname").and_then(|value| value.as_str()) == Some(name) {
            return Ok(false);
        }
        object.insert(
            "hostname".to_owned(),
            serde_json::Value::String(name.to_owned()),
        );
        return Ok(true);
    }
    Err(error::TAILSCALE_NOT_FOUND)
}

/// Point the profile and subscription that own `current_revision` at the
/// revision just staged, so an edit does not spawn a duplicate entry.
fn point_registry_at_revision(
    runtime: &Runtime,
    current_revision: &str,
    revision: &str,
) -> Result<(), Code> {
    let guard = runtime.lock()?;
    if runtime.current_revision()? == revision {
        let mut profiles = sb4a_core::profiles::load(runtime);
        if let Some(profile) = profiles
            .profiles
            .iter_mut()
            .find(|profile| profile.revision == current_revision)
        {
            profile.revision = revision.to_owned();
            sb4a_core::profiles::save(runtime, &profiles)?;
        } else {
            sb4a_core::profiles::ensure_current(runtime, &mut profiles)?;
            sb4a_core::profiles::save(runtime, &profiles)?;
        }
        let mut subscriptions = sb4a_core::subscription::load(runtime);
        if let Some(subscription) = subscriptions
            .subscriptions
            .iter_mut()
            .find(|subscription| subscription.revision == current_revision)
        {
            subscription.revision = revision.to_owned();
            sb4a_core::subscription::save(runtime, &subscriptions)?;
        }
    }
    drop(guard);
    Ok(())
}

/// Returns the chosen tag, or `None` when the config already has a Tailscale
/// endpoint.
fn add_tailscale_endpoint(config: &mut serde_json::Value) -> Result<Option<String>, Code> {
    let config = config.as_object_mut().ok_or(error::CONFIG_INVALID)?;
    if config
        .get("endpoints")
        .and_then(|value| value.as_array())
        .is_some_and(|endpoints| {
            endpoints.iter().any(|endpoint| {
                endpoint.get("type").and_then(|value| value.as_str()) == Some("tailscale")
            })
        })
    {
        return Ok(None);
    }
    // sing-box tags share one namespace across inbounds, outbounds and
    // endpoints; avoid producing a duplicate when "tailscale" is taken.
    let mut used = std::collections::HashSet::new();
    for key in ["inbounds", "outbounds", "endpoints"] {
        if let Some(items) = config.get(key).and_then(|value| value.as_array()) {
            for item in items {
                if let Some(tag) = item.get("tag").and_then(|value| value.as_str()) {
                    used.insert(tag.to_owned());
                }
            }
        }
    }
    let mut tag = "tailscale".to_owned();
    let mut attempt = 2;
    while used.contains(&tag) {
        tag = format!("tailscale-{attempt}");
        attempt += 1;
    }
    let endpoints = config
        .entry("endpoints")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
        .ok_or(error::CONFIG_INVALID)?;
    endpoints.push(serde_json::json!({
        "type": "tailscale",
        "tag": tag,
        "hostname": "sb4a"
    }));
    Ok(Some(tag))
}

/// rootbox owns the live endpoint, so actions go through a root-only command
/// file and a result file. The control lock serializes writers.
fn tailscale_action(
    runtime: &Runtime,
    endpoint: &str,
    action: &str,
    stable_id: &str,
) -> Result<(), Code> {
    if endpoint.is_empty() || endpoint.len() > 512 || stable_id.len() > 512 {
        return Err(error::ARGUMENTS_INVALID);
    }
    let _guard = runtime.try_lock()?;
    if runtime.status().phase != "connected" {
        return Err(error::TAILSCALE_NOT_RUNNING);
    }
    let (_, snapshot) = runtime.current()?;
    let snapshot = snapshot.ok_or(error::CONFIG_MISSING)?;
    if !tailscale_endpoints_from_config(&snapshot.config)
        .iter()
        .any(|item| item.get("tag").and_then(|value| value.as_str()) == Some(endpoint))
    {
        return Err(error::TAILSCALE_NOT_FOUND);
    }
    let command_path = runtime.path(&["runtime", "tailscale.cmd"]);
    let result_path = runtime.path(&["runtime", "tailscale.result"]);
    let _ = std::fs::remove_file(&result_path);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let id = format!("{}-{nanos}", std::process::id());
    let created_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    sb4a_core::atomic::write_json(
        &command_path,
        &serde_json::json!({
            "id": id,
            "endpoint": endpoint,
            "action": action,
            "stableId": stable_id,
            "createdAt": created_at,
        }),
    )
    .map_err(|_| error::STATE_WRITE_FAILED)?;
    // rootbox can sit behind one 8 s action and then spend 8 s on this one;
    // wait long enough that a reported timeout really means it did not run.
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Ok(result) =
            sb4a_core::atomic::read_json::<serde_json::Value>(&result_path, TAILSCALE_RESULT_MAX)
        {
            if result.get("id").and_then(|value| value.as_str()) == Some(id.as_str()) {
                let _ = std::fs::remove_file(&result_path);
                if result.get("ok").and_then(|value| value.as_bool()) == Some(true) {
                    println!("{}", serde_json::json!({ "ok": true }));
                    return Ok(());
                }
                return Err(
                    match result
                        .get("error")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                    {
                        "tailscale_not_found" => error::TAILSCALE_NOT_FOUND,
                        "tailscale_not_running" => error::TAILSCALE_NOT_RUNNING,
                        "tailscale_timeout" => error::TAILSCALE_TIMEOUT,
                        "arguments_invalid" => error::ARGUMENTS_INVALID,
                        _ => error::TAILSCALE_ACTION_FAILED,
                    },
                );
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // A timed-out CLI must not leave a command that rootbox will execute after
    // the user has moved on. Only remove the file if it is still ours; rootbox
    // may have moved it to the processing path.
    if let Ok(value) = sb4a_core::atomic::read_json::<serde_json::Value>(&command_path, 8 << 10) {
        if value.get("id").and_then(|value| value.as_str()) == Some(id.as_str()) {
            let _ = std::fs::remove_file(&command_path);
        }
    }
    if runtime.status().phase != "connected" {
        return Err(error::TAILSCALE_NOT_RUNNING);
    }
    Err(error::TAILSCALE_TIMEOUT)
}

/// Select a node in a selector through the Clash API and remember it for the
/// current revision, so the next start re-applies it as the selector default.
fn select_node(runtime: &Runtime, group: &str, tag: &str) -> Result<(), Code> {
    if group.is_empty() || tag.is_empty() {
        return Err(error::ARGUMENTS_INVALID);
    }
    let credentials = sb4a_core::clash::credentials(runtime)?;
    let auth = format!("Authorization: Bearer {}", credentials.secret);
    let url = format!(
        "http://127.0.0.1:{}/proxies/{}",
        credentials.port,
        percent_encode(group)
    );
    let body = serde_json::json!({ "name": tag }).to_string();
    let output = std::process::Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "8",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "-X",
            "PUT",
            "-H",
            &auth,
            "-H",
            "Content-Type: application/json",
            "-d",
            &body,
            &url,
        ])
        .output()
        .map_err(|_| error::CLASH_UNAVAILABLE)?;
    if !output.status.success() {
        return Err(error::CLASH_UNAVAILABLE);
    }
    let status = String::from_utf8_lossy(&output.stdout);
    if !status.trim().starts_with('2') {
        return Err(error::NODE_SELECT_FAILED);
    }
    let revision = runtime.current_revision()?;
    sb4a_core::selection::set(runtime, &revision, group, tag)?;
    println!("{}", serde_json::json!({ "group": group, "now": tag }));
    Ok(())
}

fn select_node_stdin(runtime: &Runtime) -> Result<(), Code> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take(64 * 1024)
        .read_to_end(&mut raw)
        .map_err(|_| error::ARGUMENTS_INVALID)?;
    let value: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| error::ARGUMENTS_INVALID)?;
    let group = value
        .get("group")
        .and_then(|value| value.as_str())
        .ok_or(error::ARGUMENTS_INVALID)?;
    let tag = value
        .get("tag")
        .and_then(|value| value.as_str())
        .ok_or(error::ARGUMENTS_INVALID)?;
    select_node(runtime, group, tag)
}

/// Test one node by tag, or every concrete node when no tag is given. The
/// Clash API's delay check runs the probe through the outbound, so it measures
/// the actual proxy path rather than a raw TCP handshake.
fn test_delays(runtime: &Runtime, requested: Option<&str>) -> Result<(), Code> {
    let credentials = sb4a_core::clash::credentials(runtime)?;
    api_ready(&credentials)?;
    let tags: Vec<String> = match requested {
        Some(tag) => vec![tag.to_owned()],
        None => node_list(runtime)?
            .into_iter()
            .map(|node| node.tag)
            .collect(),
    };
    let credentials = &credentials;
    let mut results = Vec::new();
    for chunk in tags.chunks(DELAY_CONCURRENCY) {
        let tested: Vec<(String, Option<u64>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|tag| scope.spawn(|| (tag.clone(), test_delay(tag, credentials))))
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_else(|_| (String::new(), None)))
                .collect()
        });
        results.extend(
            tested
                .into_iter()
                .map(|(tag, delay)| serde_json::json!({ "tag": tag, "delay": delay })),
        );
    }
    println!("{}", serde_json::json!({ "results": results }));
    Ok(())
}

fn api_ready(credentials: &sb4a_core::clash::Credentials) -> Result<(), Code> {
    let auth = format!("Authorization: Bearer {}", credentials.secret);
    let url = format!("http://127.0.0.1:{}/proxies", credentials.port);
    let output = std::process::Command::new("curl")
        .args(["-fsS", "--max-time", "3", "-H", &auth, &url])
        .output()
        .map_err(|_| error::CLASH_UNAVAILABLE)?;
    if !output.status.success() {
        return Err(error::CLASH_UNAVAILABLE);
    }
    Ok(())
}

fn test_delay(tag: &str, credentials: &sb4a_core::clash::Credentials) -> Option<u64> {
    let auth = format!("Authorization: Bearer {}", credentials.secret);
    let url = format!(
        "http://127.0.0.1:{}/proxies/{}/delay?url={}&timeout=5000",
        credentials.port,
        percent_encode(tag),
        DELAY_PROBE_URL
    );
    let output = std::process::Command::new("curl")
        .args(["-fsS", "--max-time", "8", "-H", &auth, &url])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    value
        .get("delay")
        .and_then(|value| value.as_u64())
        .filter(|delay| *delay > 0)
}

/// Names can be emoji or Chinese; the delay endpoint takes one path segment.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Rewrite a desktop config into a module-portable one and print it.
fn convert_config() -> Result<(), Code> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take(snapshot::MAX_SNAPSHOT_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| error::CONFIG_INVALID)?;
    if raw.len() as u64 > snapshot::MAX_SNAPSHOT_BYTES {
        return Err(error::SNAPSHOT_TOO_LARGE);
    }
    let mut config: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| error::CONFIG_INVALID)?;
    let report = sb4a_core::portable::make_portable(&mut config)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&config).unwrap_or_default()
    );
    // Diagnostics go to stderr so stdout stays pipeable into `config import`.
    for item in &report.removed {
        eprintln!("removed: {item}");
    }
    for item in &report.normalised {
        eprintln!("normalised: {item}");
    }
    for item in &report.dropped {
        eprintln!("dropped rule_set (no portable source): {item}");
    }
    eprintln!("rule_sets rewritten: {}", report.rulesets);
    Ok(())
}

/// Accept a plain sing-box `config.json` and wrap it in the envelope the module
/// expects, so a config copied from a desktop client works unchanged. Every
/// successful import is registered as a named profile; importing a payload that
/// is already known reuses the existing profile instead of duplicating it.
fn import_config(runtime: &Runtime, requested_name: Option<&str>) -> Result<(), Code> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take(snapshot::MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| error::CONFIG_INVALID)?;
    if raw.len() > snapshot::MAX_CONFIG_BYTES {
        return Err(error::SNAPSHOT_TOO_LARGE);
    }
    import_bytes(runtime, &raw, requested_name)
}

/// Import one of the snapshots exported to `EXPORT_DIR`. The name comes from
/// `config exports`; reject separators so the app can never name another path.
fn import_config_file(runtime: &Runtime) -> Result<(), Code> {
    #[derive(serde::Deserialize)]
    struct Input {
        name: String,
    }
    let mut raw = Vec::new();
    std::io::stdin()
        .take(4096)
        .read_to_end(&mut raw)
        .map_err(|_| error::CONFIG_INVALID)?;
    let input: Input = serde_json::from_slice(&raw).map_err(|_| error::CONFIG_INVALID)?;
    let path = export_file_path(&input.name)?;
    let bytes = sb4a_core::atomic::read_limited(&path, snapshot::MAX_CONFIG_BYTES as u64)
        .map_err(|_| error::CONFIG_INVALID)?;
    import_bytes(runtime, &bytes, None)
}

fn import_bytes(runtime: &Runtime, raw: &[u8], requested_name: Option<&str>) -> Result<(), Code> {
    let mut snapshot = snapshot::decode_any(raw)?;
    let mut registry = sb4a_core::profiles::load(runtime);
    sb4a_core::profiles::ensure_current(runtime, &mut registry)?;

    let existing = find_profile_payload(runtime, &registry, &snapshot);
    let name = match &existing {
        Some(profile) => profile.name.clone(),
        None => requested_name
            .map(|name| unique_name(&registry, name))
            .unwrap_or_else(|| sb4a_core::profiles::name_for(&registry, &snapshot.profile_name)),
    };
    snapshot.profile_name = name.clone();

    let revision = apply(runtime, snapshot)?;
    if !registry
        .profiles
        .iter()
        .any(|profile| profile.revision == revision)
    {
        registry
            .profiles
            .push(sb4a_core::profiles::Profile { revision, name });
        sb4a_core::profiles::save(runtime, &registry)?;
    }
    Ok(())
}

/// Print the stored snapshot for a revision, or write it to `EXPORT_DIR` with
/// `--save`. The snapshot is the module's own envelope, so a re-import keeps
/// plugins, ruleset files and the profile name intact.
fn export_config(runtime: &Runtime, revision: Option<&str>, save: bool) -> Result<(), Code> {
    let (revision, mut snapshot) = match revision {
        Some(revision) => {
            if !snapshot::is_revision(revision) {
                return Err(error::REVISION_INVALID);
            }
            let path = runtime.path(&["generations", revision, "snapshot.json"]);
            let snapshot: Snapshot =
                sb4a_core::atomic::read_json(&path, snapshot::MAX_SNAPSHOT_BYTES)
                    .map_err(|_| error::REVISION_INVALID)?;
            snapshot::check(&snapshot)?;
            (revision.to_owned(), snapshot)
        }
        None => {
            let (revision, snapshot) = runtime.current()?;
            (revision, snapshot.ok_or(error::CONFIG_MISSING)?)
        }
    };
    // Revisions staged before the precondition fix still carry the CAS value.
    // It is request metadata, not config content: strip it on the way out so
    // every export can be imported again.
    snapshot.expected_revision.clear();
    let bytes = serde_json::to_vec(&snapshot).map_err(|_| error::SNAPSHOT_INVALID)?;
    if !save {
        println!("{}", String::from_utf8_lossy(&bytes));
        return Ok(());
    }
    let dir = std::path::Path::new(EXPORT_DIR);
    std::fs::create_dir_all(dir).map_err(|_| error::STATE_WRITE_FAILED)?;
    let name = export_name(&snapshot.profile_name, &revision);
    sb4a_core::atomic::write(&dir.join(&name), &bytes, 0o644)
        .map_err(|_| error::STATE_WRITE_FAILED)?;
    println!(
        "{}",
        serde_json::json!({ "name": name, "bytes": bytes.len() })
    );
    Ok(())
}

fn export_name(profile: &str, revision: &str) -> String {
    let mut slug = String::new();
    for ch in profile.trim().chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch);
        } else if ch == ' ' || ch == '.' {
            slug.push('-');
        }
        if slug.chars().count() >= 40 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "config" } else { slug };
    format!("sb4a-{slug}-{}.json", &revision[..12])
}

fn export_file_path(name: &str) -> Result<PathBuf, Code> {
    if name.is_empty()
        || name.len() > 255
        || name.starts_with('.')
        || !name.ends_with(".json")
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(|ch| ch.is_control())
    {
        return Err(error::CONFIG_INVALID);
    }
    Ok(std::path::Path::new(EXPORT_DIR).join(name))
}

fn list_exports() -> Result<(), Code> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(EXPORT_DIR) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || !name.ends_with(".json")
                || name.chars().any(|ch| ch.is_control())
            {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|age| age.as_secs())
                .unwrap_or(0);
            files.push((name, metadata.len(), modified));
        }
    }
    files.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    files.truncate(50);
    let files: Vec<_> = files
        .into_iter()
        .map(|(name, bytes, modified)| {
            serde_json::json!({ "name": name, "bytes": bytes, "modified": modified })
        })
        .collect();
    println!("{}", serde_json::json!({ "files": files }));
    Ok(())
}

fn find_profile_payload(
    runtime: &Runtime,
    registry: &sb4a_core::profiles::Registry,
    incoming: &Snapshot,
) -> Option<sb4a_core::profiles::Profile> {
    registry.profiles.iter().find_map(|profile| {
        let path = runtime.path(&["generations", &profile.revision, "snapshot.json"]);
        let stored: Snapshot =
            sb4a_core::atomic::read_json(&path, snapshot::MAX_SNAPSHOT_BYTES).ok()?;
        same_payload(&stored, incoming).then(|| profile.clone())
    })
}

fn unique_name(registry: &sb4a_core::profiles::Registry, requested: &str) -> String {
    let base: String = requested.trim().chars().take(40).collect();
    let base = if base.is_empty() {
        sb4a_core::profiles::next_name(registry)
    } else {
        base
    };
    if !registry.profiles.iter().any(|profile| profile.name == base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| {
            !registry
                .profiles
                .iter()
                .any(|profile| &profile.name == candidate)
        })
        .unwrap_or(base)
}

fn list_profiles(runtime: &Runtime) -> Result<(), Code> {
    let mut registry = sb4a_core::profiles::load(runtime);
    sb4a_core::profiles::ensure_current(runtime, &mut registry)?;
    let current = runtime.current_revision()?;
    let profiles: Vec<_> = registry
        .profiles
        .iter()
        .filter(|profile| {
            runtime
                .path(&["generations", &profile.revision, "snapshot.json"])
                .is_file()
        })
        .map(|profile| {
            serde_json::json!({
                "revision": profile.revision,
                "name": profile.name,
                "active": profile.revision == current,
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({ "schemaVersion": 1, "profiles": profiles })
    );
    Ok(())
}

fn use_profile(runtime: &Runtime, revision: &str) -> Result<(), Code> {
    if !snapshot::is_revision(revision) {
        return Err(error::REVISION_INVALID);
    }
    let registry = sb4a_core::profiles::load(runtime);
    if !registry
        .profiles
        .iter()
        .any(|profile| profile.revision == revision)
    {
        return Err(error::REVISION_INVALID);
    }
    let path = runtime.path(&["generations", revision, "snapshot.json"]);
    let snapshot: Snapshot = sb4a_core::atomic::read_json(&path, snapshot::MAX_SNAPSHOT_BYTES)
        .map_err(|_| error::ROLLBACK_INVALID)?;
    snapshot::check(&snapshot)?;

    let guard = runtime.lock()?;
    let current = runtime.current_revision()?;
    if current == revision {
        return Ok(());
    }
    let status = runtime.status();
    let was_running =
        process::same_process(&status.supervisor) || process::same_process(&status.core);
    if was_running {
        Supervisor::stop(runtime)?;
    }
    if !current.is_empty() {
        sb4a_core::atomic::write(&runtime.path(&["previous"]), current.as_bytes(), 0o600)
            .map_err(|_| error::STATE_WRITE_FAILED)?;
    }
    sb4a_core::atomic::write(&runtime.path(&["current"]), revision.as_bytes(), 0o600)
        .map_err(|_| error::STATE_WRITE_FAILED)?;
    if was_running {
        return start_locked(runtime, guard);
    }
    runtime.record_event("config_switched");
    runtime.prune_generations();
    Ok(())
}

/// Consume the revision precondition: check it against the current revision,
/// then clear it so it is never written into the staged snapshot.
fn check_expected_revision(snapshot: &mut Snapshot, current: &str) -> Result<(), Code> {
    if !snapshot.expected_revision.is_empty() && snapshot.expected_revision != current {
        return Err(error::REVISION_CONFLICT);
    }
    snapshot.expected_revision.clear();
    Ok(())
}

fn apply(runtime: &Runtime, mut snapshot: Snapshot) -> Result<String, Code> {
    let guard = runtime.lock()?;
    let (current_revision, current) = runtime.current()?;
    // An empty expectedRevision means "no precondition"; the desktop CLI has no
    // revision to echo back, while the app protocol still gets compare-and-swap.
    check_expected_revision(&mut snapshot, &current_revision)?;
    if let Some(existing) = &current {
        if same_content(existing, &snapshot) {
            return Ok(current_revision);
        }
    }
    let revision = runtime.stage(&snapshot)?;
    // Reject a config the core cannot even construct before activating it, so a
    // running core is never stopped for something that cannot start.
    sb4a_core::supervisor::check_generation(runtime, &revision)?;
    if !current_revision.is_empty() {
        sb4a_core::atomic::write(
            &runtime.path(&["previous"]),
            current_revision.as_bytes(),
            0o600,
        )
        .map_err(|_| error::STATE_WRITE_FAILED)?;
    }
    let was_running = process::same_process(&runtime.status().supervisor);
    if was_running {
        Supervisor::stop(runtime)?;
    }
    sb4a_core::atomic::write(&runtime.path(&["current"]), revision.as_bytes(), 0o600)
        .map_err(|_| error::STATE_WRITE_FAILED)?;
    if was_running {
        start_locked(runtime, guard)?;
    } else {
        runtime.record_event("config_applied");
        runtime.prune_generations();
    }
    Ok(revision)
}

fn list_subscriptions(runtime: &Runtime) -> Result<(), Code> {
    let registry = sb4a_core::subscription::load(runtime);
    let current = runtime.current_revision().unwrap_or_default();
    let subscriptions: Vec<_> = registry
        .subscriptions
        .iter()
        .map(|sub| {
            serde_json::json!({
                "name": sub.name,
                "url": sub.url,
                "template": if sub.template.is_empty() { "default" } else { &sub.template },
                "revision": sub.revision,
                "nodes": sub.nodes,
                "active": !sub.revision.is_empty() && sub.revision == current,
                "updatedAt": sub.updated_at,
                "userinfo": sub.userinfo,
                "error": sub.error,
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({ "schemaVersion": 1, "subscriptions": subscriptions })
    );
    Ok(())
}

/// App path: name and URL arrive as JSON on stdin so neither has to survive
/// shell quoting (subscription URLs carry `&`, tokens and unicode names).
fn add_subscription_stdin(runtime: &Runtime) -> Result<(), Code> {
    #[derive(serde::Deserialize)]
    struct Input {
        name: String,
        url: String,
        #[serde(default)]
        template: String,
    }
    let mut raw = Vec::new();
    std::io::stdin()
        .take(64 * 1024)
        .read_to_end(&mut raw)
        .map_err(|_| error::SUBSCRIPTION_INVALID)?;
    let input: Input = serde_json::from_slice(&raw).map_err(|_| error::SUBSCRIPTION_INVALID)?;
    add_subscription(runtime, &input.name, &input.url, &input.template)
}

fn add_subscription(runtime: &Runtime, name: &str, url: &str, template: &str) -> Result<(), Code> {
    sb4a_core::subscription::validate_name(name)?;
    sb4a_core::subscription::validate_url(url)?;
    if !template.trim().is_empty() {
        sb4a_core::subscription::load_template(runtime, template.trim())?;
    }
    let registry = sb4a_core::subscription::load(runtime);
    let existing = sb4a_core::subscription::find(&registry, name.trim()).cloned();
    if existing.is_none()
        && sb4a_core::profiles::load(runtime)
            .profiles
            .iter()
            .any(|profile| profile.name == name.trim())
    {
        return Err(error::SUBSCRIPTION_INVALID);
    }
    let subscription = sb4a_core::subscription::upsert(runtime, name, url, template)?;
    let (revision, nodes, skipped, active) = update_one(runtime, &subscription)?;
    println!(
        "{}",
        serde_json::json!({
            "name": subscription.name,
            "revision": revision,
            "nodes": nodes,
            "skipped": skipped,
            "active": active,
        })
    );
    Ok(())
}

fn update_subscription(runtime: &Runtime, name: &str) -> Result<(), Code> {
    let registry = sb4a_core::subscription::load(runtime);
    let subscription = sb4a_core::subscription::find(&registry, name)
        .cloned()
        .ok_or(error::SUBSCRIPTION_NOT_FOUND)?;
    let (revision, nodes, skipped, active) = update_one(runtime, &subscription)?;
    println!(
        "{}",
        serde_json::json!({
            "name": subscription.name,
            "revision": revision,
            "nodes": nodes,
            "skipped": skipped,
            "active": active,
        })
    );
    Ok(())
}

fn update_all_subscriptions(runtime: &Runtime) -> Result<(), Code> {
    let names: Vec<String> = sb4a_core::subscription::load(runtime)
        .subscriptions
        .iter()
        .map(|sub| sub.name.clone())
        .collect();
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    for name in names {
        let registry = sb4a_core::subscription::load(runtime);
        let Some(subscription) = sb4a_core::subscription::find(&registry, &name).cloned() else {
            continue;
        };
        match update_one(runtime, &subscription) {
            Ok((revision, nodes, skipped, active)) => updated.push(serde_json::json!({
                "name": subscription.name,
                "revision": revision,
                "nodes": nodes,
                "skipped": skipped,
                "active": active,
            })),
            Err(code) => failed.push(serde_json::json!({
                "name": subscription.name,
                "error": code.0,
            })),
        }
    }
    println!(
        "{}",
        serde_json::json!({ "updated": updated, "failed": failed })
    );
    Ok(())
}

/// Fetch, convert, stage and (only when the subscription is the running
/// profile) restart. Inactive subscriptions are staged without interrupting
/// the current core; `config use` switches to them later.
fn update_one(
    runtime: &Runtime,
    subscription: &sb4a_core::subscription::Subscription,
) -> Result<(String, usize, usize, bool), Code> {
    let result = (|| -> Result<(String, usize, usize, bool, sb4a_core::subscription::UserInfo), Code> {
        let fetched = sb4a_core::subscription::fetch(runtime, &subscription.url)?;
        let built = sb4a_core::subscription::build(
            runtime,
            &fetched.body,
            &subscription.template,
        )?;
        let current = runtime.current_revision()?;
        let active = !subscription.revision.is_empty() && subscription.revision == current;
        let snapshot = Snapshot {
            schema_version: sb4a_core::state::PROTOCOL_VERSION,
            expected_revision: String::new(),
            config: built.config,
            files: Default::default(),
            plugins: Vec::new(),
            performance_priority: false,
            auto_start: false,
            profile_id: 1,
            profile_name: subscription.name.clone(),
        };
        let revision = if active {
            apply(runtime, snapshot)?
        } else {
            let guard = runtime.lock()?;
            let revision = runtime.stage(&snapshot)?;
            sb4a_core::supervisor::check_generation(runtime, &revision)?;
            drop(guard);
            revision
        };
        register_subscription_profile(runtime, &subscription.name, &revision)?;
        if !active {
            runtime.prune_generations();
        }
        Ok((
            revision,
            built.nodes,
            built.skipped,
            active,
            fetched.userinfo.unwrap_or_default(),
        ))
    })();

    let mut registry = sb4a_core::subscription::load(runtime);
    let Some(entry) = sb4a_core::subscription::find_mut(&mut registry, &subscription.name) else {
        return Err(error::SUBSCRIPTION_NOT_FOUND);
    };
    let saved = match &result {
        Ok((revision, nodes, _, _, userinfo)) => {
            entry.revision = revision.clone();
            entry.nodes = *nodes as u64;
            entry.updated_at = sb4a_core::subscription::now_secs();
            entry.userinfo = Some(userinfo.clone());
            entry.error.clear();
            sb4a_core::subscription::save(runtime, &registry)
        }
        Err(code) => {
            entry.error = code.0.to_string();
            let _ = sb4a_core::subscription::save(runtime, &registry);
            Ok(())
        }
    };
    let (revision, nodes, skipped, active, _) = result?;
    saved?;
    Ok((revision, nodes, skipped, active))
}

fn register_subscription_profile(
    runtime: &Runtime,
    name: &str,
    revision: &str,
) -> Result<(), Code> {
    let mut registry = sb4a_core::profiles::load(runtime);
    sb4a_core::profiles::ensure_current(runtime, &mut registry)?;
    registry
        .profiles
        .retain(|profile| profile.name != name || profile.revision == revision);
    if !registry
        .profiles
        .iter()
        .any(|profile| profile.revision == revision && profile.name == name)
    {
        registry.profiles.push(sb4a_core::profiles::Profile {
            revision: revision.to_owned(),
            name: name.to_owned(),
        });
    }
    sb4a_core::profiles::save(runtime, &registry)
}

fn remove_subscription(runtime: &Runtime, name: &str) -> Result<(), Code> {
    let registry = sb4a_core::subscription::load(runtime);
    let subscription = sb4a_core::subscription::find(&registry, name)
        .cloned()
        .ok_or(error::SUBSCRIPTION_NOT_FOUND)?;
    let current = runtime.current_revision()?;
    if !subscription.revision.is_empty() && subscription.revision == current {
        return Err(error::SUBSCRIPTION_ACTIVE);
    }
    if !subscription.revision.is_empty() {
        let mut profiles = sb4a_core::profiles::load(runtime);
        profiles.profiles.retain(|profile| {
            !(profile.name == subscription.name && profile.revision == subscription.revision)
        });
        sb4a_core::profiles::save(runtime, &profiles)?;
    }
    sb4a_core::subscription::remove(runtime, name)?;
    runtime.prune_generations();
    println!("{}", serde_json::json!({ "name": name }));
    Ok(())
}

fn list_templates(runtime: &Runtime) -> Result<(), Code> {
    let templates: Vec<_> = sb4a_core::subscription::list_templates(runtime)
        .into_iter()
        .map(|name| {
            serde_json::json!({
                "name": name,
                "builtin": name == "default",
            })
        })
        .collect();
    println!("{}", serde_json::json!({ "templates": templates }));
    Ok(())
}

fn show_template(runtime: &Runtime, name: &str) -> Result<(), Code> {
    let template = sb4a_core::subscription::load_template(runtime, name)?;
    println!("{template}");
    Ok(())
}

fn import_template(runtime: &Runtime, name: &str) -> Result<(), Code> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take((1 << 20) + 1)
        .read_to_end(&mut raw)
        .map_err(|_| error::TEMPLATE_INVALID)?;
    sb4a_core::subscription::save_template(runtime, name, &raw)?;
    println!("{}", serde_json::json!({ "name": name }));
    Ok(())
}

fn remove_template(runtime: &Runtime, name: &str) -> Result<(), Code> {
    if sb4a_core::subscription::load(runtime)
        .subscriptions
        .iter()
        .any(|sub| sub.template == name)
    {
        return Err(error::TEMPLATE_INVALID);
    }
    sb4a_core::subscription::remove_template(runtime, name)?;
    println!("{}", serde_json::json!({ "name": name }));
    Ok(())
}

fn same_content(a: &Snapshot, b: &Snapshot) -> bool {
    a.profile_name == b.profile_name && same_payload(a, b)
}

/// The config payload without its display name; re-importing the same config
/// under a new name must reuse the existing profile, not duplicate it.
fn same_payload(a: &Snapshot, b: &Snapshot) -> bool {
    a.schema_version == b.schema_version
        && a.performance_priority == b.performance_priority
        && a.auto_start == b.auto_start
        && a.profile_id == b.profile_id
        && a.config == b.config
        && a.files == b.files
        && a.plugins == b.plugins
}

fn start(runtime: &Runtime) -> Result<(), Code> {
    let guard = runtime.lock()?;
    start_locked(runtime, guard)
}

/// Caller already owns the control lock.
fn start_locked(runtime: &Runtime, guard: sb4a_core::atomic::Lock) -> Result<(), Code> {
    if !runtime.enabled() {
        return Err(error::MODULE_DISABLED);
    }
    let status = runtime.status();
    if process::same_process(&status.supervisor) {
        return if status.phase == "connected" {
            Ok(())
        } else {
            Err(error::MODULE_BUSY)
        };
    }
    if process::same_process(&status.core) {
        return Err(error::CLEANUP_REQUIRED);
    }
    let (revision, snapshot) = runtime.current()?;
    snapshot.ok_or(error::CONFIG_MISSING)?;
    let _ = std::fs::remove_file(runtime.path(&["runtime", "stop"]));
    let _ = std::fs::remove_file(runtime.path(&["runtime", "ready"]));

    let mut child = spawn_supervisor()?;
    // Keep the operation lock until this start finishes: a concurrent apply or
    // share toggle must not stop or replace the supervisor mid-start.
    let _guard = guard;

    let deadline = Instant::now() + Duration::from_secs(270);
    while Instant::now() < deadline {
        let state = runtime.status();
        if state.running_revision == revision && state.phase == "connected" {
            runtime.record_event("core_started");
            return Ok(());
        }
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return Err(start_error(runtime));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(error::STARTUP_TIMEOUT)
}

/// The supervisor records why it gave up; surface a routing failure instead of
/// flattening everything into `core_start_failed`.
fn start_error(runtime: &Runtime) -> Code {
    if runtime.status().error == error::SHARE_ROUTING_FAILED.0 {
        error::SHARE_ROUTING_FAILED
    } else {
        error::CORE_START_FAILED
    }
}

/// The supervisor must outlive the short CLI call that starts it.
fn spawn_supervisor() -> Result<std::process::Child, Code> {
    let exe = std::env::current_exe().map_err(|_| error::SUPERVISOR_START_FAILED)?;
    let mut command = std::process::Command::new(exe);
    command
        .args(["__internal", "supervise"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    process::detach(&mut command);
    command.spawn().map_err(|_| error::SUPERVISOR_START_FAILED)
}

fn share_status(runtime: &Runtime, clean: bool) -> Result<(), Code> {
    let share = sb4a_core::share::load(runtime);
    let state = runtime.status();
    let alive = process::same_process(&state.supervisor) || process::same_process(&state.core);
    if clean && !alive {
        // A supervisor killed without Drop cannot clean its own rules; opening
        // the status page is a safe place to remove the leftovers. Do not race
        // an external start/restart: those hold the control lock and install
        // their own rules.
        if let Ok(_guard) = runtime.try_lock() {
            let state = runtime.status();
            let alive =
                process::same_process(&state.supervisor) || process::same_process(&state.core);
            if !alive {
                sb4a_core::share::routing_remove(runtime);
                sb4a_core::dns::routing_remove();
            }
        }
    }
    let running = state.phase == "connected";
    println!(
        "{}",
        serde_json::json!({
            "enabled": share.enabled,
            "running": running,
            "port": sb4a_core::share::PORT,
            "refresh": true,
        })
    );
    Ok(())
}

/// Reinstall the firewall and policy-routing rules for the current default
/// route. Switching Wi-Fi / mobile data changes the uplink that must stay out
/// of the TPROXY chain; restarting the core is unnecessary for that.
fn refresh_share(runtime: &Runtime) -> Result<(), Code> {
    let _guard = runtime.lock()?;
    if !runtime.enabled() {
        return Err(error::MODULE_DISABLED);
    }
    if !sb4a_core::share::load(runtime).enabled {
        return Err(error::SHARE_DISABLED);
    }
    if runtime.status().phase != "connected" {
        return Err(error::SHARE_NOT_RUNNING);
    }
    let hijack_dns = sb4a_core::share::effective_hijacks_dns(runtime);
    if let Err(code) = sb4a_core::share::routing_apply(runtime, hijack_dns) {
        // routing_apply removed the old rules before it failed. A running core
        // with sharing on and no TPROXY rules would silently send hotspot
        // clients direct; stop it so the UI shows sharing as not running.
        let _ = Supervisor::stop(runtime);
        runtime.record_event(code.0);
        return Err(code);
    }
    // The core must own the rules while it is connected. A restart in progress
    // gets a fresh set from its own guard when it becomes ready; keeping this
    // refresh's rules alive for a retry that may never reach that point would
    // leave sharing on with no owner.
    if runtime.status().phase != "connected" {
        sb4a_core::share::routing_remove(runtime);
        return Err(error::SHARE_NOT_RUNNING);
    }
    runtime.record_event("share_routing_refreshed");
    Ok(())
}

/// Toggle the LAN transparent inbound. The share file is the source of truth;
/// a running core is restarted so the effective config and firewall pick it up.
/// The new config is checked before the restart, and a rejected share is rolled
/// back to the previous core.
fn set_share(runtime: &Runtime, enabled: bool) -> Result<(), Code> {
    let guard = runtime.lock()?;
    let previous = sb4a_core::share::load(runtime).enabled;
    if enabled && runtime.current_revision()?.is_empty() {
        return Err(error::CONFIG_MISSING);
    }
    let status = runtime.status();
    let was_running =
        process::same_process(&status.supervisor) || process::same_process(&status.core);
    if previous == enabled {
        if !enabled {
            // Also clears rules left by a supervisor killed without Drop.
            if !was_running {
                sb4a_core::dns::routing_remove();
            }
            sb4a_core::share::routing_remove(runtime);
            return Ok(());
        }
        if was_running {
            return Ok(());
        }
        // Enabled in the file but stopped: fall through and start the core.
    } else if was_running {
        Supervisor::stop(runtime)?;
    }
    if previous != enabled {
        sb4a_core::share::save(runtime, enabled)?;
        let revision = runtime.current_revision()?;
        if !revision.is_empty() {
            if let Err(code) = sb4a_core::supervisor::check_generation(runtime, &revision) {
                let _ = sb4a_core::share::save(runtime, previous);
                if was_running {
                    if let Err(restore) = start_locked(runtime, guard) {
                        runtime.record_event("share_restore_failed");
                        return Err(restore);
                    }
                }
                return Err(code);
            }
        }
    }
    if enabled || was_running {
        if let Err(code) = start_locked(runtime, guard) {
            if previous != enabled {
                let _ = sb4a_core::share::save(runtime, previous);
                if was_running {
                    if let Ok(guard) = runtime.lock() {
                        if let Err(restore) = start_locked(runtime, guard) {
                            runtime.record_event("share_restore_failed");
                            return Err(restore);
                        }
                    }
                }
            }
            return Err(code);
        }
    } else {
        sb4a_core::share::routing_remove(runtime);
        sb4a_core::dns::routing_remove();
    }
    if previous != enabled {
        runtime.record_event(if enabled {
            "share_enabled"
        } else {
            "share_disabled"
        });
    }
    Ok(())
}

/// Per-app filter: the stored package list is resolved to UIDs by the
/// supervisor at core start; saving here restarts a running core so the new
/// TUN UID rules take effect immediately.
fn apps_status(runtime: &Runtime) -> Result<(), Code> {
    let settings = sb4a_core::apps::load(runtime);
    println!("{}", apps_payload(runtime, &settings));
    Ok(())
}

/// `applicable` tells the app whether the active config can use UID rules at
/// all (a TUN inbound with auto_route), so the UI can warn instead of showing
/// a saved filter that silently does nothing.
fn apps_payload(runtime: &Runtime, settings: &sb4a_core::apps::Settings) -> serde_json::Value {
    let applicable = runtime
        .current()
        .ok()
        .and_then(|(_, snapshot)| snapshot)
        .is_some_and(|snapshot| sb4a_core::apps::has_routable_tun(&snapshot.config));
    let (resolved, _) = sb4a_core::apps::resolution(&settings.packages);
    serde_json::json!({
        "mode": settings.mode,
        "packages": settings.packages,
        "applicable": applicable,
        "resolved": resolved,
    })
}

fn apps_set(runtime: &Runtime) -> Result<(), Code> {
    let mut raw = String::new();
    std::io::stdin()
        .take((64 << 10) + 1)
        .read_to_string(&mut raw)
        .map_err(|_| error::APPS_INVALID)?;
    let settings = sb4a_core::apps::parse(&raw)?;
    let guard = runtime.lock()?;
    let previous = sb4a_core::apps::load(runtime);
    let status = runtime.status();
    let was_running =
        process::same_process(&status.supervisor) || process::same_process(&status.core);
    if was_running {
        Supervisor::stop(runtime)?;
    }
    if let Err(code) = sb4a_core::apps::save(runtime, &settings) {
        if was_running && start_locked(runtime, guard).is_err() {
            runtime.record_event("apps_restore_failed");
            return Err(error::APPS_RESTORE_FAILED);
        }
        return Err(code);
    }
    if was_running {
        if let Err(code) = start_locked(runtime, guard) {
            // The failed start consumed the lock; reacquire before touching
            // apps.json so a concurrent save cannot be overwritten.
            let Ok(guard) = runtime.lock() else {
                runtime.record_event("apps_restore_failed");
                return Err(error::APPS_RESTORE_FAILED);
            };
            if sb4a_core::apps::save(runtime, &previous).is_err()
                || start_locked(runtime, guard).is_err()
            {
                runtime.record_event("apps_restore_failed");
                return Err(error::APPS_RESTORE_FAILED);
            }
            return Err(code);
        }
    }
    runtime.record_event("apps_updated");
    println!("{}", apps_payload(runtime, &settings));
    Ok(())
}

/// Boot runs from `service.sh`, so it returns as soon as the supervisor is
/// spawned instead of waiting for the core to connect.
fn boot(runtime: &Runtime) -> Result<(), Code> {
    if !runtime.enabled() {
        return Ok(());
    }
    let auto_start = std::fs::read(runtime.path(&["boot.json"]))
        .ok()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .and_then(|value| value.get("autoStart").and_then(|flag| flag.as_bool()))
        .unwrap_or(false);
    if !auto_start {
        return Ok(());
    }
    let guard = runtime.lock()?;
    if process::same_process(&runtime.status().supervisor) {
        return Ok(());
    }
    if runtime.current()?.1.is_none() {
        return Ok(());
    }
    let _ = std::fs::remove_file(runtime.path(&["runtime", "stop"]));
    let _ = std::fs::remove_file(runtime.path(&["runtime", "ready"]));
    spawn_supervisor()?;
    drop(guard);
    Ok(())
}

fn supervise(runtime: &Runtime) -> Result<(), Code> {
    let (revision, snapshot) = runtime.current()?;
    let snapshot = snapshot.ok_or(error::CONFIG_MISSING)?;
    Supervisor::new(Arc::new(runtime.clone())).run(&revision, &snapshot)
}

fn rollback(runtime: &Runtime) -> Result<(), Code> {
    let guard = runtime.lock()?;
    let raw = std::fs::read(runtime.path(&["previous"])).map_err(|_| error::ROLLBACK_MISSING)?;
    let previous = String::from_utf8_lossy(&raw).trim().to_string();
    if !snapshot::is_revision(&previous) {
        return Err(error::ROLLBACK_INVALID);
    }
    let path = runtime.path(&["generations", &previous, "snapshot.json"]);
    let snapshot: Snapshot = sb4a_core::atomic::read_json(&path, snapshot::MAX_SNAPSHOT_BYTES)
        .map_err(|_| error::ROLLBACK_INVALID)?;
    snapshot::check(&snapshot)?;
    let status = runtime.status();
    let was_running =
        process::same_process(&status.supervisor) || process::same_process(&status.core);
    if was_running {
        Supervisor::stop(runtime)?;
    }
    sb4a_core::atomic::write(&runtime.path(&["current"]), previous.as_bytes(), 0o600)
        .map_err(|_| error::STATE_WRITE_FAILED)?;
    if was_running {
        start_locked(runtime, guard)?;
    }
    runtime.record_event("config_rolled_back");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_trace;

    #[test]
    fn export_names_are_portable_and_unique() {
        let revision = "d0d4be377dde6c06f3289b34e674a7825ee12571aa3d9ad9c6c86a4d5972b385";
        assert_eq!(
            super::export_name("imported", revision),
            "sb4a-imported-d0d4be377dde.json"
        );
        assert_eq!(
            super::export_name(" 我的 配置/x ", revision),
            "sb4a-我的-配置x-d0d4be377dde.json"
        );
        assert_eq!(
            super::export_name("", revision),
            "sb4a-config-d0d4be377dde.json"
        );
    }

    #[test]
    fn import_file_names_cannot_escape_the_export_folder() {
        assert!(super::export_file_path("sb4a-imported-d0d4be377dde.json").is_ok());
        assert!(super::export_file_path("../escape.json").is_err());
        assert!(super::export_file_path("a/b.json").is_err());
        assert!(super::export_file_path(".hidden.json").is_err());
        assert!(super::export_file_path("config.txt").is_err());
        assert!(super::export_file_path("").is_err());
    }

    #[test]
    fn trace_parses_ip_and_country() {
        let text = "fl=1\nip=203.0.113.7\nloc=JP\ntls=TLSv1.3\n";
        assert_eq!(
            parse_trace(text),
            Some(("203.0.113.7".to_owned(), "JP".to_owned()))
        );
        assert_eq!(
            parse_trace("ip=2001:db8::1\nloc=DE\n"),
            Some(("2001:db8::1".to_owned(), "DE".to_owned()))
        );
    }

    #[test]
    fn trace_rejects_garbage() {
        assert_eq!(parse_trace("loc=JP\n"), None);
        assert_eq!(parse_trace("ip=not-an-ip\n"), None);
        assert_eq!(parse_trace(""), None);
    }

    #[test]
    fn nodes_skip_groups_and_ports_are_required() {
        let config = serde_json::json!({
            "outbounds": [
                {"type": "selector", "tag": "sel", "outbounds": ["a"]},
                {"type": "direct", "tag": "direct"},
                {"type": "hysteria2", "tag": "a", "server": "1.2.3.4", "server_port": 443},
                {"type": "trojan", "tag": "no-port", "server": "example.com"}
            ]
        });
        let nodes = super::nodes_from_config(&config);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].tag, "a");
        assert_eq!(nodes[0].port, 443);
    }

    #[test]
    fn tailscale_endpoints_are_extracted_in_config_order() {
        let config = serde_json::json!({
            "endpoints": [
                {"type": "wireguard", "tag": "wg"},
                {"type": "tailscale", "tag": "ts", "accept_routes": true, "hostname": "phone"},
                {"type": "tailscale", "tag": "ts"},
                {"type": "tailscale"}
            ]
        });
        let endpoints = super::tailscale_endpoints_from_config(&config);
        assert_eq!(endpoints.len(), 2);
        assert_eq!(endpoints[0]["tag"], "ts");
        assert_eq!(endpoints[0]["state"], "Stopped");
        assert_eq!(endpoints[0]["acceptRoutes"], true);
        assert_eq!(endpoints[0]["hostname"], "phone");
        // sing-box auto-tags an untagged endpoint with its array index.
        assert_eq!(endpoints[1]["tag"], "3");
    }

    #[test]
    fn tailscale_login_urls_are_redacted_from_logs() {
        assert_eq!(
            super::redact_auth_url("Waiting for authentication: https://login.tailscale.com/a/abc"),
            "Waiting for authentication: [redacted]"
        );
        assert_eq!(
            super::redact_auth_url("Waiting for authentication: https://example.test/a y"),
            "Waiting for authentication: [redacted] y"
        );
        assert_eq!(
            super::redact_auth_url("Waiting for authentication: http://headscale.test/a"),
            "Waiting for authentication: [redacted]"
        );
        assert_eq!(
            super::redact_auth_url("controlclient: AuthURL is https://login.test/a tail"),
            "controlclient: AuthURL is [redacted] tail"
        );
        assert_eq!(
            super::redact_auth_url("Waiting for authentication: not-a-url"),
            "Waiting for authentication: not-a-url"
        );
        assert_eq!(super::redact_auth_url("plain log line"), "plain log line");
    }

    #[test]
    fn expected_revision_is_consumed_not_persisted() {
        let mut snapshot = sb4a_core::snapshot::Snapshot {
            schema_version: sb4a_core::state::PROTOCOL_VERSION,
            expected_revision: "a".repeat(64),
            config: serde_json::json!({"log": {"level": "warn"}}),
            files: Default::default(),
            plugins: Vec::new(),
            performance_priority: false,
            auto_start: false,
            profile_id: 1,
            profile_name: "test".to_owned(),
        };
        assert!(super::check_expected_revision(&mut snapshot, "b").is_err());
        assert_eq!(snapshot.expected_revision.len(), 64);
        super::check_expected_revision(&mut snapshot, "a".repeat(64).as_str()).unwrap();
        assert!(snapshot.expected_revision.is_empty());
    }

    #[test]
    fn tailscale_enable_appends_one_unique_endpoint() {
        let mut config = serde_json::json!({"outbounds":[{"type":"direct","tag":"tailscale"}]});
        assert_eq!(
            super::add_tailscale_endpoint(&mut config).unwrap(),
            Some("tailscale-2".to_owned())
        );
        assert_eq!(config["endpoints"][0]["type"], "tailscale");
        assert_eq!(config["endpoints"][0]["tag"], "tailscale-2");
        assert_eq!(config["endpoints"][0]["hostname"], "sb4a");
        // Idempotent: a second call must not add another endpoint.
        assert_eq!(super::add_tailscale_endpoint(&mut config).unwrap(), None);
        assert_eq!(config["endpoints"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn tailscale_hostname_renames_the_addressed_endpoint() {
        let mut config = serde_json::json!({
            "endpoints": [
                {"type": "tailscale", "tag": "ts"},
                {"type": "tailscale"}
            ]
        });
        assert!(
            super::set_tailscale_hostname(&mut config, "ts", "sb4a").unwrap(),
            "first assignment changes the config"
        );
        assert_eq!(config["endpoints"][0]["hostname"], "sb4a");
        assert_eq!(config["endpoints"][1]["hostname"], serde_json::Value::Null);
        // An untagged endpoint is addressed by its index in endpoints.
        assert!(super::set_tailscale_hostname(&mut config, "1", "phone").unwrap());
        assert_eq!(config["endpoints"][1]["hostname"], "phone");
        // Same value is a no-op, unknown endpoint is rejected.
        assert!(!super::set_tailscale_hostname(&mut config, "ts", "sb4a").unwrap());
        assert!(super::set_tailscale_hostname(&mut config, "missing", "x").is_err());
    }

    #[test]
    fn tailscale_hostname_stays_a_dns_label() {
        assert_eq!(
            super::normalize_tailscale_hostname("  sb4a  ").unwrap(),
            "sb4a"
        );
        assert!(super::normalize_tailscale_hostname("Lin-Phone").is_ok());
        for bad in [
            "",
            " ",
            "-node",
            "node-",
            "my phone",
            "手机",
            &"a".repeat(64),
        ] {
            assert!(
                super::normalize_tailscale_hostname(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn tailscale_merge_keeps_config_order_and_live_state() {
        let config = serde_json::json!({
            "endpoints": [
                {"type": "tailscale", "tag": "ts1", "accept_routes": true},
                {"type": "tailscale", "tag": "ts2"}
            ]
        });
        let live = serde_json::json!({
            "endpoints": [
                {"tag": "ts2", "state": "Running", "network": "example.com", "peerCount": 2},
                {"tag": "stale", "state": "Running"}
            ]
        });
        let merged = super::merge_tailscale(&config, Some(&live), true);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0]["tag"], "ts1");
        assert_eq!(merged[0]["state"], "Starting");
        assert_eq!(merged[0]["acceptRoutes"], true);
        assert_eq!(merged[1]["tag"], "ts2");
        assert_eq!(merged[1]["state"], "Running");
        assert!(merged.iter().all(|endpoint| endpoint["tag"] != "stale"));
    }

    #[test]
    fn tailscale_merge_marks_stopped_when_core_is_down() {
        let config = serde_json::json!({
            "endpoints": [{"type": "tailscale", "tag": "ts"}]
        });
        let merged = super::merge_tailscale(&config, None, false);
        assert_eq!(merged[0]["state"], "Stopped");
    }

    #[test]
    fn groups_keep_config_order_and_defaults() {
        let config = serde_json::json!({
            "outbounds": [
                {"type": "selector", "tag": "main", "outbounds": ["a", "b"], "default": "b"},
                {"type": "urltest", "tag": "auto", "outbounds": ["a", "b"]},
                {"type": "hysteria2", "tag": "a", "server": "1.2.3.4", "server_port": 443}
            ]
        });
        let groups = super::groups_from_config(&config);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].tag, "main");
        assert_eq!(groups[0].now, "b");
        assert!(groups[0].selectable);
        assert_eq!(groups[1].tag, "auto");
        assert_eq!(groups[1].now, "a");
        assert!(!groups[1].selectable);
    }

    #[test]
    fn percent_encodes_unicode_tags() {
        assert_eq!(super::percent_encode("HY2-443"), "HY2-443");
        assert_eq!(
            super::percent_encode("🚀 节点选择"),
            "%F0%9F%9A%80%20%E8%8A%82%E7%82%B9%E9%80%89%E6%8B%A9"
        );
    }

    #[test]
    fn refresh_share_checks_module_and_share_state() {
        let base = std::env::temp_dir().join(format!("sb4a-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("data");
        let module = base.join("module");
        std::fs::create_dir_all(&module).unwrap();
        let runtime = super::Runtime::new(&data, &module);
        assert_eq!(
            super::refresh_share(&runtime).unwrap_err(),
            super::error::MODULE_DISABLED
        );
        std::fs::write(module.join("module.prop"), "version=v0.2.0\n").unwrap();
        assert_eq!(
            super::refresh_share(&runtime).unwrap_err(),
            super::error::SHARE_DISABLED
        );
        sb4a_core::share::save(&runtime, true).unwrap();
        assert_eq!(
            super::refresh_share(&runtime).unwrap_err(),
            super::error::SHARE_NOT_RUNNING
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn help_lists_every_topic() {
        for topic in [
            "config", "sub", "template", "node", "nodes", "delay", "ruleset", "share", "apps",
            "service", "status", "reload",
        ] {
            assert!(super::group_help(topic).is_some(), "{topic}");
        }
        assert!(super::HELP.contains("\n  module"));
        assert!(super::HELP.contains("reload"));
        assert!(super::HELP_CONFIG.contains("config export --save"));
        assert!(super::group_help("nope").is_none());
    }

    #[test]
    fn help_dispatch_handles_flags_anywhere() {
        let args = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(super::help_topic(&args(&[])), Some(None));
        assert_eq!(super::help_topic(&args(&["help"])), Some(None));
        assert_eq!(
            super::help_topic(&args(&["share", "--help"])),
            Some(Some("share"))
        );
        assert_eq!(
            super::help_topic(&args(&["share", "refresh", "--help"])),
            Some(Some("share"))
        );
        assert_eq!(
            super::help_topic(&args(&["help", "config"])),
            Some(Some("config"))
        );
        assert_eq!(super::help_topic(&args(&["help", "--help"])), Some(None));
        assert_eq!(super::help_topic(&args(&["status"])), None);
        assert_eq!(super::help_topic(&args(&["--version"])), None);
    }
}
