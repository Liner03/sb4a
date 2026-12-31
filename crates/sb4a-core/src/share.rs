// SPDX-License-Identifier: GPL-3.0-or-later
//! LAN sharing for hotspot / same-network clients.
//!
//! The stored snapshot stays untouched: the supervisor adds a transparent
//! proxy inbound to the effective config and installs the TPROXY firewall
//! rules when sharing is on, so toggling never rewrites or re-registers the
//! profile. Clients need no proxy settings.

use crate::error::{self, Code};
use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

const SCHEMA_VERSION: i32 = 1;
const TAG: &str = "sb4a-share-in";
pub const PORT: u16 = 2080;
const CHAIN: &str = "SB4A_SHARE";
const INPUT_CHAIN: &str = "SB4A_SHARE_IN";
// High bits keep the mark out of the 16-bit netId Android netd writes.
const FWMARK: &str = "0x53530000/0xffff0000";
const TABLE: &str = "21331";
const PREF: &str = "8500";
/// Higher priority than [`PREF`]: Android sets `tcp_fwmark_accept`, so
/// SYN-ACKs and replies from the transparent sockets inherit the TPROXY mark
/// and must be routed back to the client instead of table [`TABLE`] (dev lo).
const REPLY_LOCAL_PREF: &str = "8490";
/// TPROXY only copies the mark to TCP replies (`tcp_fwmark_accept`); UDP
/// replies leave unmarked and would hit sing-box's auto_route rule into the
/// TUN, so route packets destined for tether subnets back out explicitly.
/// Prefix rules stay ahead of the generic `main` fallback so a main default
/// route cannot steal marked replies from a per-interface tether route.
const REPLY_SUBNET_PREF: &str = "8491";
const REPLY_MAIN_PREF: &str = "8492";
const LOCAL_NETWORK_TABLE: &str = "local_network";
const LEGACY_FWMARK: &str = "0x53/0x53";
const LEGACY_TABLE: &str = "2080";
const RULES_LOCK: &str = "share-rules.lock";
const RULES_LOCK_WAIT: Duration = Duration::from_secs(2);
const INTERFACES: &[&str] = &[
    "ap+", "swlan+", "softap+", "wlan+", "rndis+", "usb+", "eth+", "p2p+", "br+",
];
const RETURNS_V4: &[&str] = &[
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.0.0.0/24",
    "192.168.0.0/16",
    "198.18.0.0/15",
    "224.0.0.0/4",
    "240.0.0.0/4",
];
const RETURNS_V6: &[&str] = &["::1/128", "fc00::/7", "fe80::/10", "ff00::/8"];

#[derive(Serialize, Deserialize)]
pub struct Share {
    #[serde(rename = "schemaVersion")]
    pub schema_version: i32,
    #[serde(default)]
    pub enabled: bool,
}

impl Default for Share {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            enabled: false,
        }
    }
}

pub fn load(runtime: &crate::runtime::Runtime) -> Share {
    crate::atomic::read_json::<Share>(&runtime.path(&["share.json"]), 4096)
        .ok()
        .filter(|share| share.schema_version == SCHEMA_VERSION)
        .unwrap_or_default()
}

pub fn save(runtime: &crate::runtime::Runtime, enabled: bool) -> Result<(), Code> {
    crate::atomic::write_json(
        &runtime.path(&["share.json"]),
        &Share {
            schema_version: SCHEMA_VERSION,
            enabled,
        },
    )
    .map_err(|_| error::STATE_WRITE_FAILED)
}

pub fn install(config: &mut serde_json::Value, enabled: bool) {
    apply(config, enabled);
}

fn apply(config: &mut serde_json::Value, enabled: bool) {
    let inbound = serde_json::json!({
        "type": "tproxy",
        "tag": TAG,
        "listen": "::",
        "listen_port": PORT,
    });
    if enabled {
        match config
            .get_mut("inbounds")
            .and_then(|value| value.as_array_mut())
        {
            Some(inbounds) => {
                inbounds.retain(|item| item.get("tag").and_then(|tag| tag.as_str()) != Some(TAG));
                inbounds.push(inbound);
            }
            None => {
                if config.is_object() {
                    config["inbounds"] = serde_json::Value::Array(vec![inbound]);
                }
            }
        }
        sniff_share(config);
    } else if let Some(inbounds) = config
        .get_mut("inbounds")
        .and_then(|value| value.as_array_mut())
    {
        inbounds.retain(|item| item.get("tag").and_then(|tag| tag.as_str()) != Some(TAG));
    }
}

/// Subscription configs usually limit their sniff rule to the TUN inbound;
/// without sniffing, hotspot traffic gets no domain / protocol rules or DNS
/// hijack and routes differently from the phone.
fn sniff_share(config: &mut serde_json::Value) {
    if !config.is_object() {
        return;
    }
    let has_dns = has_dns_servers(config);
    if config.get("route").is_none() {
        config["route"] = serde_json::json!({"rules": []});
    }
    let Some(route) = config.get_mut("route").filter(|route| route.is_object()) else {
        return;
    };
    if route.get("rules").is_none() {
        route["rules"] = serde_json::Value::Array(Vec::new());
    }
    let Some(rules) = route
        .get_mut("rules")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    rules.retain(|rule| !rule.get("inbound").is_some_and(inbound_has_tag));
    rules.insert(
        0,
        serde_json::json!({
            "action": "sniff",
            "inbound": [TAG],
        }),
    );
    if has_dns && !rules.iter().any(hijack_rule_applies) {
        rules.insert(
            1,
            serde_json::json!({
                "action": "hijack-dns",
                "inbound": [TAG],
                "protocol": "dns",
            }),
        );
    }
}

fn has_dns_servers(config: &serde_json::Value) -> bool {
    config
        .get("dns")
        .and_then(|dns| dns.get("servers"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|servers| !servers.is_empty())
}

/// Whether the effective config's route rules hijack DNS for the share
/// inbound. The firewall only intercepts gateway/private DNS when they do;
/// otherwise local dnsmasq keeps answering those names.
pub fn hijacks_dns(config: &serde_json::Value) -> bool {
    config
        .get("route")
        .and_then(|route| route.get("rules"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|rules| rules.iter().any(hijack_rule_applies))
}

fn hijack_rule_applies(rule: &serde_json::Value) -> bool {
    let Some(object) = rule.as_object() else {
        return false;
    };
    object.get("action").and_then(serde_json::Value::as_str) == Some("hijack-dns")
        && object
            .keys()
            .all(|key| matches!(key.as_str(), "action" | "inbound" | "protocol" | "network"))
        && object
            .get("protocol")
            .and_then(serde_json::Value::as_str)
            .map_or(true, |protocol| protocol == "dns")
        && object.get("inbound").map_or(true, inbound_has_tag)
}

pub fn effective_hijacks_dns(runtime: &Runtime) -> bool {
    let Ok(revision) = runtime.current_revision() else {
        return false;
    };
    if revision.is_empty() {
        return false;
    }
    let path = runtime.path(&["generations", &revision, "run", "effective.json"]);
    crate::atomic::read_json::<serde_json::Value>(&path, crate::snapshot::MAX_CONFIG_BYTES as u64)
        .ok()
        .is_some_and(|config| hijacks_dns(&config))
}

fn inbound_has_tag(inbound: &serde_json::Value) -> bool {
    match inbound {
        serde_json::Value::String(name) => name == TAG,
        serde_json::Value::Array(names) => names.iter().any(|name| name.as_str() == Some(TAG)),
        _ => false,
    }
}

/// Holds the TPROXY firewall and policy-routing state for one core run.
/// Dropping it removes the rules again, including when the core exits early.
pub struct RoutingGuard {
    active: bool,
    runtime: Arc<Runtime>,
}

impl RoutingGuard {
    pub fn start(runtime: Arc<Runtime>, enabled: bool, hijack_dns: bool) -> Result<Self, Code> {
        if enabled {
            routing_apply(&runtime, hijack_dns)?;
            Ok(Self {
                active: true,
                runtime,
            })
        } else {
            // A supervisor killed without Drop leaves its rules behind; the
            // next start must not inherit a black hole on 2080.
            routing_remove(&runtime);
            Ok(Self {
                active: false,
                runtime,
            })
        }
    }
}

impl Drop for RoutingGuard {
    fn drop(&mut self) {
        if self.active {
            routing_remove(&self.runtime);
        }
    }
}

/// Serialize rule edits between the supervisor and CLI commands. A refresh and
/// a core restart must not remove each other's freshly installed rules.
fn rules_lock(runtime: &Runtime) -> Option<crate::atomic::Lock> {
    crate::atomic::Lock::acquire(&runtime.path(&["runtime", RULES_LOCK]), RULES_LOCK_WAIT).ok()
}

pub fn routing_apply(runtime: &Runtime, hijack_dns: bool) -> Result<(), Code> {
    let _lock = rules_lock(runtime).ok_or(error::SHARE_ROUTING_FAILED)?;
    remove_locked();
    let uplinks = uplink_interfaces()?;
    if let Err(code) = install_routing(&uplinks, hijack_dns) {
        remove_locked();
        return Err(code);
    }
    Ok(())
}

fn install_routing(uplinks: &[String], hijack_dns: bool) -> Result<(), Code> {
    install_ipv4(uplinks, hijack_dns)?;
    if install_ipv6(uplinks, hijack_dns).is_err() {
        // IPv6 TPROXY is missing on some kernels; keep IPv4 sharing working
        // instead of failing the whole core start.
        remove_ipv6();
    }
    Ok(())
}

fn install_ipv4(uplinks: &[String], hijack_dns: bool) -> Result<(), Code> {
    add_rule(false)?;
    add_reply_rules(false)?;
    run(
        "ip",
        &[
            "route",
            "replace",
            "local",
            "0.0.0.0/0",
            "dev",
            "lo",
            "table",
            TABLE,
        ],
    )
    .then_some(())
    .ok_or(error::SHARE_ROUTING_FAILED)?;
    add_subnet_rules(false, uplinks)?;
    install_family("iptables", false, uplinks, hijack_dns)?;
    install_input("iptables")
}

fn install_ipv6(uplinks: &[String], hijack_dns: bool) -> Result<(), Code> {
    add_rule(true)?;
    add_reply_rules(true)?;
    run(
        "ip",
        &[
            "-6", "route", "replace", "local", "::/0", "dev", "lo", "table", TABLE,
        ],
    )
    .then_some(())
    .ok_or(error::SHARE_ROUTING_FAILED)?;
    add_subnet_rules(true, uplinks)?;
    install_family("ip6tables", true, uplinks, hijack_dns)?;
    install_input("ip6tables")
}

fn add_rule(ipv6: bool) -> Result<(), Code> {
    let mut args = if ipv6 {
        vec!["-6", "rule", "add"]
    } else {
        vec!["rule", "add"]
    };
    args.extend(["fwmark", FWMARK, "lookup", TABLE, "pref", PREF]);
    run("ip", &args)
        .then_some(())
        .ok_or(error::SHARE_ROUTING_FAILED)
}

fn reply_rule(ipv6: bool, action: &str, pref: &str, table: &str) -> bool {
    run("ip", &reply_rule_args(ipv6, action, pref, table))
}

fn reply_rule_args<'a>(ipv6: bool, action: &'a str, pref: &'a str, table: &'a str) -> Vec<&'a str> {
    let mut args = if ipv6 {
        vec!["-6", "rule", action]
    } else {
        vec!["rule", action]
    };
    args.extend(["pref", pref, "iif", "lo", "fwmark", FWMARK, "lookup", table]);
    args
}

fn add_reply_rules(ipv6: bool) -> Result<(), Code> {
    // `local_network` is where Android keeps tether subnets, but older builds
    // may lack the table name; prefix routes (pref 8491) and `main` (8492)
    // still cover them.
    let _ = reply_rule(ipv6, "add", REPLY_LOCAL_PREF, LOCAL_NETWORK_TABLE);
    reply_rule(ipv6, "add", REPLY_MAIN_PREF, "main")
        .then_some(())
        .ok_or(error::SHARE_ROUTING_FAILED)
}

fn remove_reply_rules(ipv6: bool) {
    let _ = reply_rule(ipv6, "del", REPLY_LOCAL_PREF, LOCAL_NETWORK_TABLE);
    let _ = reply_rule(ipv6, "del", REPLY_MAIN_PREF, "main");
}

fn subnet_rule_args<'a>(
    ipv6: bool,
    action: &'a str,
    prefix: &'a str,
    table: &'a str,
) -> Vec<&'a str> {
    let mut args = if ipv6 {
        vec!["-6", "rule", action]
    } else {
        vec!["rule", action]
    };
    args.extend([
        "pref",
        REPLY_SUBNET_PREF,
        "iif",
        "lo",
        "to",
        prefix,
        "lookup",
        table,
    ]);
    args
}

fn add_subnet_rules(ipv6: bool, uplinks: &[String]) -> Result<(), Code> {
    for (prefix, table) in tether_routes(ipv6, uplinks) {
        let args = subnet_rule_args(ipv6, "add", &prefix, &table);
        run("ip", &args)
            .then_some(())
            .ok_or(error::SHARE_ROUTING_FAILED)?;
    }
    Ok(())
}

fn remove_subnet_rules(ipv6: bool) {
    let args: &[&str] = if ipv6 {
        &["-6", "rule", "del", "pref", REPLY_SUBNET_PREF]
    } else {
        &["rule", "del", "pref", REPLY_SUBNET_PREF]
    };
    for _ in 0..64 {
        if !run("ip", args) {
            break;
        }
    }
}

fn tether_routes(ipv6: bool, uplinks: &[String]) -> Vec<(String, String)> {
    let family = if ipv6 { "-6" } else { "-4" };
    let Some(output) = capture("ip", &[family, "route", "show", "table", "all"]) else {
        return Vec::new();
    };
    parse_tether_routes(&output, uplinks)
}

fn parse_tether_routes(output: &str, uplinks: &[String]) -> Vec<(String, String)> {
    let mut routes: Vec<(String, String)> = Vec::new();
    for line in output.lines() {
        let mut tokens = line.split_whitespace();
        let Some(dest) = tokens.next() else {
            continue;
        };
        if dest == "default"
            || dest == "0.0.0.0/0"
            || dest == "::/0"
            || !dest.contains('/')
            || dest.starts_with("local")
            || dest.starts_with("anycast")
            || dest.starts_with("multicast")
            || dest.starts_with("broadcast")
            || dest.starts_with("unreachable")
            || dest.starts_with("blackhole")
            || dest.starts_with("224.")
            || dest.starts_with("ff")
            || dest.starts_with("fe80")
        {
            continue;
        }
        let mut dev = None;
        let mut table = "main";
        while let Some(token) = tokens.next() {
            match token {
                "dev" => dev = tokens.next(),
                "table" => table = tokens.next().unwrap_or("main"),
                _ => {}
            }
        }
        let Some(dev) = dev else { continue };
        if table == "local"
            || uplinks.iter().any(|uplink| uplink == dev)
            || !INTERFACES.iter().any(|pattern| {
                pattern
                    .strip_suffix('+')
                    .is_some_and(|prefix| dev.starts_with(prefix))
            })
        {
            continue;
        }
        if let Some((_, existing)) = routes.iter_mut().find(|(prefix, _)| prefix == dest) {
            if existing != "main" && table == "main" {
                *existing = table.to_owned();
            }
        } else {
            routes.push((dest.to_owned(), table.to_owned()));
        }
    }
    routes
}

/// The phone's own uplink must never enter the TPROXY chain: its return
/// traffic and new inbound connections would be sent to 2080. Android often
/// keeps the real default route in a per-network table, so inspect all tables.
fn uplink_interfaces() -> Result<Vec<String>, Code> {
    let mut output =
        capture("ip", &["route", "show", "table", "all"]).ok_or(error::SHARE_ROUTING_FAILED)?;
    if let Some(v6) = capture("ip", &["-6", "route", "show", "table", "all"]) {
        output.push('\n');
        output.push_str(&v6);
    }
    Ok(parse_default_devs(&output))
}

fn parse_default_devs(output: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in output.lines() {
        let mut tokens = line.split_whitespace();
        if tokens.next() != Some("default") {
            continue;
        }
        while let Some(token) = tokens.next() {
            if token == "dev" {
                if let Some(name) = tokens.next() {
                    if !names.iter().any(|known| known == name) {
                        names.push(name.to_owned());
                    }
                }
                break;
            }
        }
    }
    names
}

fn install_family(
    program: &str,
    ipv6: bool,
    uplinks: &[String],
    hijack_dns: bool,
) -> Result<(), Code> {
    // A dedicated chain keeps the rules removable as one unit even after a
    // crash; `-N`/`-F` are allowed to fail when the chain does not exist.
    let _ = run(program, &["-w", "2", "-t", "mangle", "-N", CHAIN]);
    let _ = run(program, &["-w", "2", "-t", "mangle", "-F", CHAIN]);
    let port = PORT.to_string();
    for rule in chain_rules(ipv6, &port, uplinks, hijack_dns) {
        let mut args = vec!["-w", "2", "-t", "mangle", "-A", CHAIN];
        let parts: Vec<&str> = rule.iter().map(String::as_str).collect();
        args.extend(parts);
        run(program, &args)
            .then_some(())
            .ok_or(error::SHARE_ROUTING_FAILED)?;
    }
    for interface in INTERFACES {
        let check = [
            "-w",
            "2",
            "-t",
            "mangle",
            "-C",
            "PREROUTING",
            "-i",
            interface,
            "-j",
            CHAIN,
        ];
        if !run(program, &check) {
            let add = [
                "-w",
                "2",
                "-t",
                "mangle",
                "-A",
                "PREROUTING",
                "-i",
                interface,
                "-j",
                CHAIN,
            ];
            run(program, &add)
                .then_some(())
                .ok_or(error::SHARE_ROUTING_FAILED)?;
        }
    }
    Ok(())
}

fn chain_rules(ipv6: bool, port: &str, uplinks: &[String], hijack_dns: bool) -> Vec<Vec<String>> {
    let mut rules: Vec<Vec<String>> = Vec::new();
    for uplink in uplinks {
        push_rule(&mut rules, &["-i", uplink, "-j", "RETURN"]);
    }
    if !ipv6 {
        push_rule(&mut rules, &["-d", "255.255.255.255/32", "-j", "RETURN"]);
    }
    if hijack_dns {
        // All client DNS (including the hotspot gateway DNS) goes to the share
        // inbound so it resolves with the config's DNS rules like the phone.
        // Without a hijack rule, private DNS stays local for dnsmasq and the
        // catch-all below still sends public DNS through the share inbound.
        for proto in ["udp", "tcp"] {
            push_rule(
                &mut rules,
                &[
                    "-p",
                    proto,
                    "--dport",
                    "53",
                    "-j",
                    "TPROXY",
                    "--on-port",
                    port,
                    "--tproxy-mark",
                    FWMARK,
                ],
            );
        }
    }
    for network in if ipv6 { RETURNS_V6 } else { RETURNS_V4 } {
        push_rule(&mut rules, &["-d", network, "-j", "RETURN"]);
    }
    for proto in ["udp", "tcp"] {
        push_rule(
            &mut rules,
            &[
                "-p",
                proto,
                "-j",
                "TPROXY",
                "--on-port",
                port,
                "--tproxy-mark",
                FWMARK,
            ],
        );
    }
    rules
}

fn push_rule(rules: &mut Vec<Vec<String>>, parts: &[&str]) {
    rules.push(parts.iter().map(|part| (*part).to_owned()).collect());
}

fn install_input(program: &str) -> Result<(), Code> {
    let port = PORT.to_string();
    let _ = run(program, &["-w", "2", "-t", "filter", "-N", INPUT_CHAIN]);
    let _ = run(program, &["-w", "2", "-t", "filter", "-F", INPUT_CHAIN]);
    for proto in ["tcp", "udp"] {
        let add = [
            "-w",
            "2",
            "-t",
            "filter",
            "-A",
            INPUT_CHAIN,
            "-p",
            proto,
            "--dport",
            &port,
            "-j",
            "DROP",
        ];
        run(program, &add)
            .then_some(())
            .ok_or(error::SHARE_ROUTING_FAILED)?;
    }
    let check = ["-w", "2", "-t", "filter", "-C", "INPUT", "-j", INPUT_CHAIN];
    if !run(program, &check) {
        let add = ["-w", "2", "-t", "filter", "-A", "INPUT", "-j", INPUT_CHAIN];
        run(program, &add)
            .then_some(())
            .ok_or(error::SHARE_ROUTING_FAILED)?;
    }
    Ok(())
}

pub fn routing_remove(runtime: &Runtime) {
    if let Some(_lock) = rules_lock(runtime) {
        remove_locked();
    }
}

fn remove_locked() {
    remove_family("iptables");
    remove_family("ip6tables");
    remove_subnet_rules(false);
    remove_reply_rules(false);
    remove_ipv6_policy();
    let _ = run(
        "ip",
        &[
            "rule", "del", "fwmark", FWMARK, "lookup", TABLE, "pref", PREF,
        ],
    );
    let _ = run("ip", &["route", "flush", "table", TABLE]);
    remove_legacy();
}

fn remove_family(program: &str) {
    for interface in INTERFACES {
        for _ in 0..8 {
            let deleted = run(
                program,
                &[
                    "-w",
                    "2",
                    "-t",
                    "mangle",
                    "-D",
                    "PREROUTING",
                    "-i",
                    interface,
                    "-j",
                    CHAIN,
                ],
            );
            if !deleted {
                break;
            }
        }
    }
    let _ = run(program, &["-w", "2", "-t", "mangle", "-F", CHAIN]);
    let _ = run(program, &["-w", "2", "-t", "mangle", "-X", CHAIN]);
    for _ in 0..8 {
        let deleted = run(
            program,
            &["-w", "2", "-t", "filter", "-D", "INPUT", "-j", INPUT_CHAIN],
        );
        if !deleted {
            break;
        }
    }
    let _ = run(program, &["-w", "2", "-t", "filter", "-F", INPUT_CHAIN]);
    let _ = run(program, &["-w", "2", "-t", "filter", "-X", INPUT_CHAIN]);
}

fn remove_ipv6() {
    remove_family("ip6tables");
    remove_ipv6_policy();
}

fn remove_ipv6_policy() {
    remove_subnet_rules(true);
    remove_reply_rules(true);
    let _ = run(
        "ip",
        &[
            "-6", "rule", "del", "fwmark", FWMARK, "lookup", TABLE, "pref", PREF,
        ],
    );
    let _ = run("ip", &["-6", "route", "flush", "table", TABLE]);
}

/// Remove the fwmark/table used before the netd-safe values, without flushing
/// a table another component might own.
fn remove_legacy() {
    let _ = run(
        "ip",
        &[
            "rule",
            "del",
            "fwmark",
            LEGACY_FWMARK,
            "lookup",
            LEGACY_TABLE,
            "pref",
            "100",
        ],
    );
    let _ = run(
        "ip",
        &[
            "route",
            "del",
            "local",
            "0.0.0.0/0",
            "dev",
            "lo",
            "table",
            LEGACY_TABLE,
        ],
    );
    let _ = run(
        "ip",
        &[
            "-6",
            "rule",
            "del",
            "fwmark",
            LEGACY_FWMARK,
            "lookup",
            LEGACY_TABLE,
            "pref",
            "100",
        ],
    );
    let _ = run(
        "ip",
        &[
            "-6",
            "route",
            "del",
            "local",
            "::/0",
            "dev",
            "lo",
            "table",
            LEGACY_TABLE,
        ],
    );
}

pub(crate) fn run(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(crate) fn capture(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_inbound_is_added_and_removed_without_touching_other_inbounds() {
        let mut config = serde_json::json!({
            "inbounds": [{"type": "tun", "tag": "tun-in"}]
        });
        apply(&mut config, true);
        apply(&mut config, true);
        let inbounds = config["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 2);
        assert_eq!(inbounds[1]["tag"], TAG);
        assert_eq!(inbounds[1]["type"], "tproxy");
        assert_eq!(inbounds[1]["listen"], "::");
        assert_eq!(inbounds[1]["listen_port"], PORT);
        apply(&mut config, false);
        let inbounds = config["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 1);
        assert_eq!(inbounds[0]["tag"], "tun-in");
    }

    #[test]
    fn share_inbound_gets_its_own_sniff_rule() {
        let mut config = serde_json::json!({
            "route": {
                "rules": [
                    {"action": "sniff", "inbound": "tun-in"},
                    {"action": "route", "inbound": "tun-in", "outbound": "direct"}
                ]
            }
        });
        apply(&mut config, true);
        apply(&mut config, true);
        let rules = config["route"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0]["action"], "sniff");
        assert_eq!(rules[0]["inbound"], serde_json::json!([TAG]));
        assert_eq!(rules[1]["inbound"], serde_json::json!("tun-in"));
        assert_eq!(rules[2]["outbound"], "direct");
    }

    #[test]
    fn share_injects_dns_hijack_only_when_dns_servers_exist() {
        let mut config = serde_json::json!({
            "dns": {
                "servers": [{"tag": "local", "type": "udp", "server": "223.5.5.5"}]
            },
            "route": {
                "rules": [
                    {"action": "sniff", "inbound": "tun-in"},
                    {"action": "route", "inbound": "tun-in", "outbound": "direct"}
                ]
            }
        });
        apply(&mut config, true);
        apply(&mut config, true);
        let rules = config["route"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 4);
        assert_eq!(rules[0]["action"], "sniff");
        assert_eq!(rules[0]["inbound"], serde_json::json!([TAG]));
        assert_eq!(rules[1]["action"], "hijack-dns");
        assert_eq!(rules[1]["inbound"], serde_json::json!([TAG]));
        assert_eq!(rules[1]["protocol"], "dns");
        assert_eq!(rules[2]["inbound"], serde_json::json!("tun-in"));
        assert!(hijacks_dns(&config));

        let mut scoped = serde_json::json!({
            "dns": {
                "servers": [{"tag": "local", "type": "udp", "server": "223.5.5.5"}]
            },
            "route": {
                "rules": [
                    {"action": "sniff", "inbound": "tun-in"},
                    {"action": "hijack-dns", "inbound": "tun-in", "protocol": "dns"}
                ]
            }
        });
        assert!(!hijacks_dns(&scoped));
        apply(&mut scoped, true);
        let rules = scoped["route"]["rules"].as_array().unwrap();
        assert_eq!(rules[0]["action"], "sniff");
        assert_eq!(rules[1]["action"], "hijack-dns");
        assert_eq!(rules[1]["inbound"], serde_json::json!([TAG]));
        assert_eq!(
            rules
                .iter()
                .filter(|rule| rule["action"] == "hijack-dns")
                .count(),
            2
        );
        assert!(hijacks_dns(&scoped));

        let mut no_dns = serde_json::json!({
            "route": {"rules": [{"action": "sniff", "inbound": "tun-in"}]}
        });
        apply(&mut no_dns, true);
        assert!(!hijacks_dns(&no_dns));
        assert!(!no_dns["route"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|rule| rule["action"] == "hijack-dns"));
    }

    #[test]
    fn reply_exception_rules_guard_loopback_before_the_tproxy_rule() {
        assert_eq!(
            reply_rule_args(false, "add", REPLY_LOCAL_PREF, LOCAL_NETWORK_TABLE).join(" "),
            "rule add pref 8490 iif lo fwmark 0x53530000/0xffff0000 lookup local_network"
        );
        assert_eq!(
            reply_rule_args(true, "del", REPLY_MAIN_PREF, "main").join(" "),
            "-6 rule del pref 8492 iif lo fwmark 0x53530000/0xffff0000 lookup main"
        );
        let local = REPLY_LOCAL_PREF.parse::<u32>().unwrap();
        let subnet = REPLY_SUBNET_PREF.parse::<u32>().unwrap();
        let main = REPLY_MAIN_PREF.parse::<u32>().unwrap();
        let tproxy = PREF.parse::<u32>().unwrap();
        assert!(local < subnet && subnet < main && main < tproxy);
    }

    #[test]
    fn tether_subnets_get_unmarked_udp_reply_rules() {
        let output = "\
10.98.242.0/24 dev wlan2 table wlan2 proto static scope link
10.98.242.0/24 dev wlan2 proto kernel scope link src 10.98.242.235
10.24.105.96/30 dev rmnet_data2 proto kernel scope link src 10.24.105.97
10.99.0.0/24 dev ethsrv0 proto kernel scope link src 10.99.0.1
192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.96
local 10.98.242.235 dev wlan2 table local proto kernel scope host
224.0.0.0/24 dev wlan2 table wlan2_local proto static scope link
0.0.0.0/0 dev wlan2 table wlan2 proto static
default via 192.168.1.1 dev wlan0 table wlan0 proto static
";
        let uplinks = vec!["wlan0".to_owned()];
        let routes = parse_tether_routes(output, &uplinks);
        assert_eq!(
            routes,
            vec![
                ("10.98.242.0/24".to_owned(), "main".to_owned()),
                ("10.99.0.0/24".to_owned(), "main".to_owned()),
            ]
        );
        assert_eq!(
            subnet_rule_args(false, "add", &routes[0].0, &routes[0].1).join(" "),
            "rule add pref 8491 iif lo to 10.98.242.0/24 lookup main"
        );
        let v6 = parse_tether_routes(
            "2408:840d:ab10:2ec1::/64 dev wlan2 table wlan2 proto kernel metric 256\n\
             fe80::/64 dev wlan2 table wlan2 proto kernel metric 256\n",
            &uplinks,
        );
        assert_eq!(
            v6,
            vec![("2408:840d:ab10:2ec1::/64".to_owned(), "wlan2".to_owned())]
        );
        assert_eq!(
            subnet_rule_args(true, "del", &v6[0].0, &v6[0].1).join(" "),
            "-6 rule del pref 8491 iif lo to 2408:840d:ab10:2ec1::/64 lookup wlan2"
        );
        assert!(REPLY_SUBNET_PREF.parse::<u32>().unwrap() < PREF.parse::<u32>().unwrap());
    }

    #[test]
    fn default_routes_yield_uplink_interfaces_from_every_table() {
        let output = "\
default via 192.168.1.1 dev wlan0 table wlan0 proto static
default dev tun0 table 2022
192.168.1.0/24 dev wlan0 proto kernel scope link
default via fe80::1 dev wlan0 table wlan0 proto ra
";
        assert_eq!(parse_default_devs(output), vec!["wlan0", "tun0"]);
    }

    #[test]
    fn uplink_returns_come_before_private_returns_and_dns() {
        let uplinks = vec!["wlan0".to_owned(), "tun0".to_owned()];
        let rules = chain_rules(false, "2080", &uplinks, true);
        assert_eq!(rules[0].join(" "), "-i wlan0 -j RETURN");
        assert_eq!(rules[1].join(" "), "-i tun0 -j RETURN");
        let position = |needle: &str| {
            rules
                .iter()
                .position(|rule| rule.iter().any(|part| part == needle))
                .unwrap()
        };
        assert!(position("53") < position("192.168.0.0/16"));
        assert!(position("53") < position("10.0.0.0/8"));
        assert_eq!(
            rules.last().unwrap().join(" ").split(' ').nth(1),
            Some("tcp")
        );
        assert!(rules.last().unwrap().contains(&"TPROXY".to_owned()));

        let rules = chain_rules(false, "2080", &uplinks, false);
        assert!(rules
            .iter()
            .all(|rule| !rule.iter().any(|part| part == "53")));
        assert!(rules.last().unwrap().contains(&"TPROXY".to_owned()));
    }

    #[test]
    fn ipv6_chain_has_no_broadcast_rule_and_returns_ula() {
        let rules = chain_rules(true, "2080", &[], true);
        assert!(!rules
            .iter()
            .any(|rule| rule.iter().any(|part| part == "255.255.255.255/32")));
        let position = |needle: &str| {
            rules
                .iter()
                .position(|rule| rule.iter().any(|part| part == needle))
                .unwrap()
        };
        assert!(position("53") < position("fc00::/7"));
        assert_eq!(
            rules.last().unwrap().join(" ").split(' ').nth(1),
            Some("tcp")
        );
    }
}
