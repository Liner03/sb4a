// SPDX-License-Identifier: GPL-3.0-or-later
//! Route the phone's own DNS into the TUN core.
//!
//! Android resolves through netd, which marks its sockets with the network id.
//! A TUN config that excludes private or CN destinations from its routes (many
//! subscription configs do) also excludes the system resolver's LAN DNS server,
//! so `hijack-dns` never sees those queries and the resolver can return poisoned
//! answers. Mark only already-marked :53 traffic and send that mark through the
//! TUN. Unmarked :53 traffic (the core's own upstream resolvers) is left alone,
//! so this cannot loop back into the same DNS module.
//!
//! Best effort: a config without a TUN + `hijack-dns` needs no capture, and a
//! device without iptables keeps working exactly as before.

use crate::error;
use crate::runtime::Runtime;
use crate::share::{capture, run};
use serde_json::Value;
use std::thread::sleep;
use std::time::Duration;

const CHAIN: &str = "SB4A_DNS";
// The top byte is outside Android's 16-bit netId and deliberately not 0x53:
// the share TPROXY mark is 0x5353xxxx, and the fwmark rule below masks only the
// top byte. The mask preserves netd's mark bits if a rule is left behind.
const MARK: &str = "0x54000000/0xff000000";
// The first cut of this feature used this mark; removing it also upgrades a
// device that still has that rule installed.
const LEGACY_MARK: &str = "0x53000000/0xff000000";
const TABLE: &str = "21332";
const PREF: &str = "8400";

pub struct RoutingGuard {
    active: bool,
}

impl RoutingGuard {
    pub fn start(runtime: &Runtime, config: &Value) -> Self {
        let Some(target) = capture_target(config) else {
            routing_remove();
            return Self { active: false };
        };
        routing_remove();
        if apply(&target) {
            Self { active: true }
        } else {
            routing_remove();
            runtime.record_event(error::DNS_ROUTING_FAILED.0);
            Self { active: false }
        }
    }
}

impl Drop for RoutingGuard {
    fn drop(&mut self) {
        if self.active {
            routing_remove();
        }
    }
}

fn apply(target: &Target) -> bool {
    // A dedicated chain makes the rules one removable unit even after a crash.
    let _ = run("iptables", &["-w", "2", "-t", "mangle", "-N", CHAIN]);
    if !run("iptables", &["-w", "2", "-t", "mangle", "-F", CHAIN]) {
        return false;
    }
    // A config can mark its own dialer sockets (`route.default_mark` or an
    // outbound's `routing_mark`); those must not be sent back into the TUN.
    for mark in &target.marks {
        let mark = format!("{mark}/0xffffffff");
        for proto in ["udp", "tcp"] {
            if !run(
                "iptables",
                &[
                    "-w",
                    "2",
                    "-t",
                    "mangle",
                    "-A",
                    CHAIN,
                    "-p",
                    proto,
                    "--dport",
                    "53",
                    "-m",
                    "mark",
                    "--mark",
                    mark.as_str(),
                    "-j",
                    "RETURN",
                ],
            ) {
                return false;
            }
        }
    }
    let rules: [&[&str]; 4] = [
        &[
            "-p",
            "udp",
            "--dport",
            "53",
            "-m",
            "mark",
            "--mark",
            "0x0/0xffffffff",
            "-j",
            "RETURN",
        ],
        &[
            "-p",
            "tcp",
            "--dport",
            "53",
            "-m",
            "mark",
            "--mark",
            "0x0/0xffffffff",
            "-j",
            "RETURN",
        ],
        &[
            "-p",
            "udp",
            "--dport",
            "53",
            "-j",
            "MARK",
            "--set-xmark",
            MARK,
        ],
        &[
            "-p",
            "tcp",
            "--dport",
            "53",
            "-j",
            "MARK",
            "--set-xmark",
            MARK,
        ],
    ];
    for rule in rules {
        let mut args = vec!["-w", "2", "-t", "mangle", "-A", CHAIN];
        args.extend_from_slice(rule);
        if !run("iptables", &args) {
            return false;
        }
    }
    if !run(
        "iptables",
        &["-w", "2", "-t", "mangle", "-C", "OUTPUT", "-j", CHAIN],
    ) && !run(
        "iptables",
        &["-w", "2", "-t", "mangle", "-A", "OUTPUT", "-j", CHAIN],
    ) {
        return false;
    }
    if !run(
        "ip",
        &["rule", "add", "fwmark", MARK, "lookup", TABLE, "pref", PREF],
    ) {
        return false;
    }
    // The TUN may appear just after the core writes its ready file.
    for attempt in 0..50 {
        let interface = target.interface();
        if run(
            "ip",
            &[
                "route",
                "replace",
                "default",
                "dev",
                interface.as_str(),
                "table",
                TABLE,
            ],
        ) {
            return true;
        }
        if attempt < 49 {
            sleep(Duration::from_millis(100));
        }
    }
    false
}

pub fn routing_remove() {
    for _ in 0..8 {
        if !run(
            "iptables",
            &["-w", "2", "-t", "mangle", "-D", "OUTPUT", "-j", CHAIN],
        ) {
            break;
        }
    }
    let _ = run("iptables", &["-w", "2", "-t", "mangle", "-F", CHAIN]);
    let _ = run("iptables", &["-w", "2", "-t", "mangle", "-X", CHAIN]);
    let _ = run(
        "ip",
        &["rule", "del", "fwmark", MARK, "lookup", TABLE, "pref", PREF],
    );
    let _ = run(
        "ip",
        &[
            "rule",
            "del",
            "fwmark",
            LEGACY_MARK,
            "lookup",
            TABLE,
            "pref",
            PREF,
        ],
    );
    let _ = run("ip", &["route", "flush", "table", TABLE]);
}

struct Target {
    name: Option<String>,
    address: Option<String>,
    marks: Vec<u64>,
}

impl Target {
    fn interface(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        if let Some(address) = &self.address {
            if let Some(name) = find_interface(address) {
                return name;
            }
        }
        // Last resort for a TUN without an IPv4 address or a missing ip tool.
        "tun0".to_owned()
    }
}

fn capture_target(config: &Value) -> Option<Target> {
    let inbounds = config.get("inbounds")?.as_array()?;
    let tun = inbounds
        .iter()
        .find(|inbound| inbound.get("type").and_then(Value::as_str) == Some("tun"))?;
    let hijack = config
        .get("route")?
        .get("rules")?
        .as_array()?
        .iter()
        .any(|rule| rule.get("action").and_then(Value::as_str) == Some("hijack-dns"));
    if !hijack {
        return None;
    }
    Some(Target {
        name: tun
            .get("interface_name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        address: tun
            .get("address")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|address| address.contains('.'))
            })
            .or_else(|| tun.get("inet4_address").and_then(Value::as_str))
            .map(str::to_owned),
        marks: core_marks(config),
    })
}

/// sing-box only creates the TUN after writing its ready file; if the config
/// does not pin `interface_name`, find the device by its configured IPv4
/// address instead of assuming `tun0` is ours.
fn find_interface(address: &str) -> Option<String> {
    capture("ip", &["-o", "-4", "addr", "show"])
        .and_then(|output| parse_interface(&output, address))
}

fn parse_interface(output: &str, address: &str) -> Option<String> {
    for line in output.lines() {
        let mut tokens = line.split_whitespace();
        let Some(_index) = tokens.next() else {
            continue;
        };
        let Some(name) = tokens.next() else {
            continue;
        };
        let name = name.trim_end_matches(':').to_owned();
        let mut previous = "";
        for token in tokens {
            if previous == "inet" && token == address {
                return Some(name);
            }
            previous = token;
        }
    }
    None
}

/// Marks the core itself puts on outbound sockets. Exempt their :53 traffic so
/// a config that uses marks for policy routing does not loop through its own
/// DNS hijack.
fn core_marks(config: &Value) -> Vec<u64> {
    let mut marks = Vec::new();
    collect_marks(config, &mut marks);
    marks.sort_unstable();
    marks.dedup();
    marks
}

fn collect_marks(value: &Value, marks: &mut Vec<u64>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                if matches!(key.as_str(), "default_mark" | "routing_mark") {
                    if let Some(mark) = value
                        .as_u64()
                        .filter(|mark| *mark > 0 && *mark <= u32::MAX as u64)
                    {
                        marks.push(mark);
                    }
                }
                collect_marks(value, marks);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_marks(item, marks);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{capture_target, core_marks, parse_interface, MARK};
    use serde_json::json;

    #[test]
    fn capture_needs_a_tun_and_dns_hijack() {
        let both = json!({
            "inbounds": [{"type": "tun"}],
            "route": {"rules": [{"action": "hijack-dns"}]},
        });
        let target = capture_target(&both).unwrap();
        assert_eq!(target.name, None);
        assert_eq!(target.address, None);
        assert_eq!(target.interface(), "tun0");

        let no_hijack = json!({
            "inbounds": [{"type": "tun"}],
            "route": {"rules": [{"action": "sniff"}]},
        });
        assert!(capture_target(&no_hijack).is_none());

        let no_tun = json!({
            "inbounds": [{"type": "mixed"}],
            "route": {"rules": [{"action": "hijack-dns"}]},
        });
        assert!(capture_target(&no_tun).is_none());
    }

    #[test]
    fn capture_uses_the_configured_interface_name() {
        let config = json!({
            "inbounds": [{"type": "tun", "interface_name": "sb4a-tun"}],
            "route": {"rules": [{"action": "hijack-dns"}]},
        });
        assert_eq!(
            capture_target(&config).unwrap().interface(),
            "sb4a-tun".to_owned()
        );

        let empty = json!({
            "inbounds": [{"type": "tun", "interface_name": ""}],
            "route": {"rules": [{"action": "hijack-dns"}]},
        });
        assert_eq!(capture_target(&empty).unwrap().interface(), "tun0");
    }

    #[test]
    fn capture_records_the_tun_ipv4_address() {
        let config = json!({
            "inbounds": [{"type": "tun", "address": ["fc00::/18", "172.18.0.1/30"]}],
            "route": {"rules": [{"action": "hijack-dns"}]},
        });
        assert_eq!(
            capture_target(&config).unwrap().address.as_deref(),
            Some("172.18.0.1/30")
        );
    }

    #[test]
    fn parses_the_interface_owning_the_tun_address() {
        let output = "\
167: tun0    inet 172.18.0.1/30 brd 172.18.0.3 scope global tun0\\       valid_lft forever
168: tun1    inet 10.0.0.1/24 brd 10.0.0.255 scope global tun1\\       valid_lft forever
";
        assert_eq!(
            parse_interface(output, "172.18.0.1/30").as_deref(),
            Some("tun0")
        );
        assert_eq!(parse_interface(output, "192.0.2.1/32"), None);
    }

    #[test]
    fn core_marks_are_collected_and_deduplicated() {
        let config = json!({
            "route": {
                "default_mark": 255,
                "rules": [{"routing_mark": 257}]
            },
            "outbounds": [
                {"routing_mark": 257},
                {"routing_mark": 0},
                {"routing_mark": 4294967296_u64}
            ]
        });
        assert_eq!(core_marks(&config), vec![255, 257]);
    }

    #[test]
    fn dns_mark_cannot_match_the_share_mark() {
        let dns = u32::from_str_radix(MARK.split('/').next().unwrap().trim_start_matches("0x"), 16)
            .unwrap();
        // The share TPROXY mark matches 0x5353xxxx; the DNS rule masks the top
        // byte only. If these equal, pref 8400 steals every shared packet.
        assert_ne!(dns & 0xff00_0000, 0x5353_0000 & 0xff00_0000);
    }
}
