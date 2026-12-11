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
    } else if let Some(inbounds) = config
        .get_mut("inbounds")
        .and_then(|value| value.as_array_mut())
    {
        inbounds.retain(|item| item.get("tag").and_then(|tag| tag.as_str()) != Some(TAG));
    }
}

/// Holds the TPROXY firewall and policy-routing state for one core run.
/// Dropping it removes the rules again, including when the core exits early.
pub struct RoutingGuard {
    active: bool,
    runtime: Arc<Runtime>,
}

impl RoutingGuard {
    pub fn start(runtime: Arc<Runtime>, enabled: bool) -> Result<Self, Code> {
        if enabled {
            routing_apply(&runtime)?;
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

pub fn routing_apply(runtime: &Runtime) -> Result<(), Code> {
    let _lock = rules_lock(runtime).ok_or(error::SHARE_ROUTING_FAILED)?;
    remove_locked();
    let uplinks = uplink_interfaces()?;
    if let Err(code) = install_routing(&uplinks) {
        remove_locked();
        return Err(code);
    }
    Ok(())
}

fn install_routing(uplinks: &[String]) -> Result<(), Code> {
    install_ipv4(uplinks)?;
    if install_ipv6(uplinks).is_err() {
        // IPv6 TPROXY is missing on some kernels; keep IPv4 sharing working
        // instead of failing the whole core start.
        remove_ipv6();
    }
    Ok(())
}

fn install_ipv4(uplinks: &[String]) -> Result<(), Code> {
    add_rule(false)?;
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
    install_family("iptables", false, uplinks)?;
    install_input("iptables")
}

fn install_ipv6(uplinks: &[String]) -> Result<(), Code> {
    add_rule(true)?;
    run(
        "ip",
        &[
            "-6", "route", "replace", "local", "::/0", "dev", "lo", "table", TABLE,
        ],
    )
    .then_some(())
    .ok_or(error::SHARE_ROUTING_FAILED)?;
    install_family("ip6tables", true, uplinks)?;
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

fn install_family(program: &str, ipv6: bool, uplinks: &[String]) -> Result<(), Code> {
    // A dedicated chain keeps the rules removable as one unit even after a
    // crash; `-N`/`-F` are allowed to fail when the chain does not exist.
    let _ = run(program, &["-w", "2", "-t", "mangle", "-N", CHAIN]);
    let _ = run(program, &["-w", "2", "-t", "mangle", "-F", CHAIN]);
    let port = PORT.to_string();
    for rule in chain_rules(ipv6, &port, uplinks) {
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

fn chain_rules(ipv6: bool, port: &str, uplinks: &[String]) -> Vec<Vec<String>> {
    let mut rules: Vec<Vec<String>> = Vec::new();
    for uplink in uplinks {
        push_rule(&mut rules, &["-i", uplink, "-j", "RETURN"]);
    }
    if !ipv6 {
        push_rule(&mut rules, &["-d", "255.255.255.255/32", "-j", "RETURN"]);
    }
    for network in if ipv6 { RETURNS_V6 } else { RETURNS_V4 } {
        push_rule(&mut rules, &["-d", network, "-j", "RETURN"]);
    }
    // LAN DNS stays direct; public resolvers are hijacked before the catch-all.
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
        let rules = chain_rules(false, "2080", &uplinks);
        assert_eq!(rules[0].join(" "), "-i wlan0 -j RETURN");
        assert_eq!(rules[1].join(" "), "-i tun0 -j RETURN");
        let position = |needle: &str| {
            rules
                .iter()
                .position(|rule| rule.iter().any(|part| part == needle))
                .unwrap()
        };
        assert!(position("192.168.0.0/16") < position("53"));
        assert!(position("10.0.0.0/8") < position("53"));
        assert_eq!(
            rules.last().unwrap().join(" ").split(' ').nth(1),
            Some("tcp")
        );
        assert!(rules.last().unwrap().contains(&"TPROXY".to_owned()));
    }

    #[test]
    fn ipv6_chain_has_no_broadcast_rule_and_returns_ula() {
        let rules = chain_rules(true, "2080", &[]);
        assert!(!rules
            .iter()
            .any(|rule| rule.iter().any(|part| part == "255.255.255.255/32")));
        let position = |needle: &str| {
            rules
                .iter()
                .position(|rule| rule.iter().any(|part| part == needle))
                .unwrap()
        };
        assert!(position("fc00::/7") < position("53"));
        assert_eq!(
            rules.last().unwrap().join(" ").split(' ').nth(1),
            Some("tcp")
        );
    }
}
