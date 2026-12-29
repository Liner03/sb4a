// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-app routing filter.
//!
//! The stored choice never touches the snapshot: at core start the supervisor
//! resolves the selected package names to Android UIDs from
//! `/data/system/packages.list` and writes them into the TUN inbound's
//! `include_uid` / `exclude_uid`. sing-box turns those into UID policy-routing
//! rules in the kernel, so excluded apps never enter the TUN and there is no
//! per-packet userspace cost.

use crate::error::{self, Code};
use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

const SCHEMA_VERSION: i32 = 1;
const MAX_STORE_BYTES: u64 = 64 << 10;
const MAX_PACKAGES: usize = 512;
const MAX_PACKAGE_LEN: usize = 200;
const PACKAGES_LIST: &str = "/data/system/packages.list";
const USER_DIR: &str = "/data/user";
const UID_PER_USER: u32 = 100_000;
/// sing-tun's `userEnd`: no real process owns this UID. Used to fail closed in
/// allow mode when nothing resolves, so every real UID skips the TUN.
const NOBODY_UID: u32 = u32::MAX - 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Off,
    Allow,
    Exclude,
}

/// Wire shape shared by `apps status`, `apps set` and `apps.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub packages: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Store {
    #[serde(rename = "schemaVersion", default = "schema_version")]
    schema_version: i32,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    packages: Vec<String>,
}

fn schema_version() -> i32 {
    SCHEMA_VERSION
}

pub fn load(runtime: &Runtime) -> Settings {
    crate::atomic::read_json::<Store>(&runtime.path(&["apps.json"]), MAX_STORE_BYTES)
        .ok()
        .filter(|store| store.schema_version == SCHEMA_VERSION)
        .map(|store| Settings {
            mode: store.mode,
            packages: store.packages,
        })
        .unwrap_or_default()
}

pub fn save(runtime: &Runtime, settings: &Settings) -> Result<(), Code> {
    crate::atomic::write_json(
        &runtime.path(&["apps.json"]),
        &Store {
            schema_version: SCHEMA_VERSION,
            mode: settings.mode,
            packages: settings.packages.clone(),
        },
    )
    .map_err(|_| error::STATE_WRITE_FAILED)
}

/// Parse and validate the JSON accepted by `apps set`.
pub fn parse(raw: &str) -> Result<Settings, Code> {
    let input: Settings = serde_json::from_str(raw).map_err(|_| error::APPS_INVALID)?;
    normalize(input)
}

fn normalize(input: Settings) -> Result<Settings, Code> {
    let mut packages = Vec::new();
    for package in input.packages {
        let package = package.trim().to_owned();
        if !valid_package(&package) {
            return Err(error::APPS_INVALID);
        }
        if !packages.contains(&package) {
            if packages.len() >= MAX_PACKAGES {
                return Err(error::APPS_INVALID);
            }
            packages.push(package);
        }
    }
    if input.mode == Mode::Allow && packages.is_empty() {
        return Err(error::APPS_INVALID);
    }
    let settings = Settings {
        mode: input.mode,
        packages,
    };
    // `load` refuses anything larger, which would silently reset the filter to
    // Off after a successful save.
    let store = Store {
        schema_version: SCHEMA_VERSION,
        mode: settings.mode,
        packages: settings.packages.clone(),
    };
    let encoded = serde_json::to_vec(&store).map_err(|_| error::APPS_INVALID)?;
    if encoded.len() as u64 > MAX_STORE_BYTES {
        return Err(error::APPS_INVALID);
    }
    Ok(settings)
}

/// Android package names: at least two dot-separated segments, each starting
/// with a letter or underscore and made of ASCII letters, digits or `_`.
pub fn valid_package(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_PACKAGE_LEN {
        return false;
    }
    let mut segments = 0;
    for segment in name.split('.') {
        segments += 1;
        let bytes = segment.as_bytes();
        let Some(first) = bytes.first() else {
            return false;
        };
        if !(first.is_ascii_alphabetic() || *first == b'_') {
            return false;
        }
        if !bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            return false;
        }
    }
    segments >= 2
}

/// Add the stored filter to every TUN inbound of the effective config.
pub fn apply(runtime: &Runtime, config: &mut Value) {
    let settings = load(runtime);
    if settings.mode == Mode::Off {
        return;
    }
    let resolved = if settings.packages.is_empty() {
        Vec::new()
    } else {
        resolve(&settings.packages)
    };
    if resolved.is_empty() {
        runtime.record_event("apps_unresolved");
    }
    if !has_routable_tun(config) {
        runtime.record_event("apps_no_tun");
        return;
    }
    let Some(uids) = select_uids(settings.mode, resolved) else {
        return;
    };
    apply_uids(&settings.mode, &uids, config);
}

/// sing-tun only installs UID rules when a TUN inbound has `auto_route: true`.
pub fn has_routable_tun(config: &Value) -> bool {
    config
        .get("inbounds")
        .and_then(Value::as_array)
        .is_some_and(|inbounds| {
            inbounds.iter().any(|inbound| {
                inbound.get("type").and_then(Value::as_str) == Some("tun")
                    && inbound.get("auto_route").and_then(Value::as_bool) == Some(true)
            })
        })
}

/// Allow mode fails closed when nothing resolves: without an `include_uid`
/// sing-tun routes every UID into the TUN, which is the opposite of "only the
/// selected apps". When something resolves it also includes UID 0: with the
/// system/mixed stack sing-tun terminates TCP through a kernel listener owned
/// by the root core, and its SYN-ACK from the TUN subnet would otherwise skip
/// the `src 172.19.0.0/30 lookup tun` rule and never reach the app.
fn select_uids(mode: Mode, resolved: Vec<u32>) -> Option<Vec<u32>> {
    match mode {
        Mode::Allow => {
            if resolved.is_empty() {
                Some(vec![NOBODY_UID])
            } else {
                let mut uids = Vec::with_capacity(resolved.len() + 1);
                uids.push(0);
                uids.extend(resolved);
                Some(uids)
            }
        }
        Mode::Exclude => (!resolved.is_empty()).then_some(resolved),
        Mode::Off => None,
    }
}

fn apply_uids(mode: &Mode, uids: &[u32], config: &mut Value) {
    if uids.is_empty() {
        return;
    }
    let key = match mode {
        Mode::Allow => "include_uid",
        Mode::Exclude => "exclude_uid",
        Mode::Off => return,
    };
    let Some(inbounds) = config.get_mut("inbounds").and_then(Value::as_array_mut) else {
        return;
    };
    for inbound in inbounds {
        let Some(map) = inbound.as_object_mut() else {
            continue;
        };
        if map.get("type").and_then(Value::as_str) != Some("tun") {
            continue;
        }
        let mut merged: Vec<u64> = match map.get(key) {
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_u64).collect(),
            Some(Value::Number(number)) => number.as_u64().into_iter().collect(),
            _ => Vec::new(),
        };
        for uid in uids {
            let uid = u64::from(*uid);
            if !merged.contains(&uid) {
                merged.push(uid);
            }
        }
        map.insert(
            key.to_owned(),
            Value::Array(merged.into_iter().map(Value::from).collect()),
        );
    }
}

/// Resolve package names to UIDs for every Android user on this device.
pub fn resolve(packages: &[String]) -> Vec<u32> {
    resolution(packages).1
}

/// Resolve package names to `(matched package count, UIDs)`. The count tells
/// the CLI/UI how many selected packages actually exist in packages.list.
pub fn resolution(packages: &[String]) -> (usize, Vec<u32>) {
    let list = std::fs::read_to_string(PACKAGES_LIST).unwrap_or_default();
    resolve_parts(packages, &list, &android_users())
}

fn resolve_parts(packages: &[String], list: &str, users: &[u32]) -> (usize, Vec<u32>) {
    let wanted: BTreeSet<&str> = packages.iter().map(String::as_str).collect();
    let mut matched: Vec<&str> = Vec::new();
    let mut app_ids: Vec<u32> = Vec::new();
    for line in list.lines() {
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else {
            continue;
        };
        if !wanted.contains(name) {
            continue;
        }
        let Some(app_id) = fields.next().and_then(|id| id.parse::<u32>().ok()) else {
            continue;
        };
        if app_id == 0 || app_id >= UID_PER_USER {
            continue;
        }
        if !matched.contains(&name) {
            matched.push(name);
        }
        if !app_ids.contains(&app_id) {
            app_ids.push(app_id);
        }
    }
    let mut uids = Vec::new();
    for app_id in app_ids {
        for user in users {
            let uid = user.saturating_mul(UID_PER_USER).saturating_add(app_id);
            if !uids.contains(&uid) {
                uids.push(uid);
            }
        }
    }
    uids.sort_unstable();
    (matched.len(), uids)
}

fn android_users() -> Vec<u32> {
    let mut users: Vec<u32> = std::fs::read_dir(USER_DIR)
        .map(|dir| {
            dir.flatten()
                .filter_map(|entry| {
                    if !entry.path().is_dir() {
                        return None;
                    }
                    let user = entry.file_name().to_string_lossy().parse::<u32>().ok()?;
                    (user <= (u32::MAX - UID_PER_USER) / UID_PER_USER).then_some(user)
                })
                .collect()
        })
        .unwrap_or_default();
    if users.is_empty() {
        users.push(0);
    }
    users.sort_unstable();
    users.dedup();
    users
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn temp_runtime(name: &str) -> Runtime {
        let dir: PathBuf =
            std::env::temp_dir().join(format!("sb4a-apps-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Runtime::new(&dir, &dir)
    }

    #[test]
    fn package_names_are_validated() {
        assert!(valid_package("com.sankuai.meituan"));
        assert!(valid_package("com.example_1.app2"));
        assert!(!valid_package("meituan"));
        assert!(!valid_package("com..meituan"));
        assert!(!valid_package(".com.meituan"));
        assert!(!valid_package("com.1meituan"));
        assert!(!valid_package("com.mei tuan"));
        assert!(!valid_package("com.meituan;rm"));
        assert!(!valid_package(&"a".repeat(MAX_PACKAGE_LEN + 1)));
    }

    #[test]
    fn parse_dedupes_and_rejects_bad_input() {
        let settings =
            parse(r#"{"mode":"allow","packages":["com.a.b","com.a.b"," com.c.d "]}"#).unwrap();
        assert_eq!(settings.mode, Mode::Allow);
        assert_eq!(settings.packages, vec!["com.a.b", "com.c.d"]);

        assert_eq!(parse("not json").unwrap_err(), error::APPS_INVALID);
        assert_eq!(
            parse(r#"{"mode":"allow","extra":1}"#).unwrap_err(),
            error::APPS_INVALID
        );
        assert_eq!(
            parse(r#"{"mode":"only","packages":[]}"#).unwrap_err(),
            error::APPS_INVALID
        );
        assert_eq!(
            parse(r#"{"mode":"exclude","packages":["bad name"]}"#).unwrap_err(),
            error::APPS_INVALID
        );
        assert_eq!(
            parse(r#"{"mode":"allow","packages":[]}"#).unwrap_err(),
            error::APPS_INVALID
        );
        assert!(parse(r#"{"mode":"exclude","packages":[]}"#).is_ok());
        assert!(parse(r#"{"mode":"off","packages":[]}"#).is_ok());
        let too_many: Vec<String> = (0..=MAX_PACKAGES)
            .map(|index| format!("com.example.app{index}"))
            .collect();
        let raw = serde_json::json!({"mode": "allow", "packages": too_many}).to_string();
        assert_eq!(parse(&raw).unwrap_err(), error::APPS_INVALID);
    }

    #[test]
    fn store_never_exceeds_the_load_limit() {
        let names = |pad: usize| -> Vec<String> {
            (0..MAX_PACKAGES)
                .map(|index| format!("com.example.app{index}.{}", "a".repeat(pad)))
                .collect()
        };
        let fits = names(106);
        let raw = serde_json::json!({"mode": "exclude", "packages": fits}).to_string();
        assert!(raw.len() > 60_000 && raw.len() <= MAX_STORE_BYTES as usize);
        let settings = parse(&raw).unwrap();
        let runtime = temp_runtime("boundary");
        save(&runtime, &settings).unwrap();
        assert_eq!(load(&runtime), settings);
        let _ = std::fs::remove_dir_all(runtime.root());

        let too_long = names(108);
        let raw = serde_json::json!({"mode": "exclude", "packages": too_long}).to_string();
        assert_eq!(parse(&raw).unwrap_err(), error::APPS_INVALID);
    }

    #[test]
    fn resolve_maps_users_and_ignores_unknown_packages() {
        let list = "\
com.sankuai.meituan 10123 0 /data/user/0/com.sankuai.meituan default
com.tencent.mm 10124 0 /data/user/0/com.tencent.mm default
com.bad.zero 0 0 /data/user/0/com.bad.zero default
com.bad.huge 100000 0 /data/user/0/com.bad.huge default
";
        let packages = vec![
            "com.sankuai.meituan".to_owned(),
            "com.tencent.mm".to_owned(),
            "com.missing.app".to_owned(),
            "com.bad.zero".to_owned(),
            "com.bad.huge".to_owned(),
        ];
        assert_eq!(
            resolve_parts(&packages, list, &[0, 10]).1,
            vec![10123, 10124, 10 * 100_000 + 10123, 10 * 100_000 + 10124]
        );
        assert_eq!(resolve_parts(&packages, list, &[0]).1, vec![10123, 10124]);
        assert_eq!(resolve_parts(&packages, list, &[0]).0, 2);
    }

    #[test]
    fn apply_uids_only_touches_tun_inbounds() {
        let mut config = json!({
            "inbounds": [
                {"type": "mixed", "tag": "mixed"},
                {"type": "tun", "tag": "tun-in", "include_uid": [1000]}
            ],
            "route": {"final": "proxy"}
        });
        apply_uids(&Mode::Allow, &[10123], &mut config);
        assert_eq!(config["inbounds"][0].get("include_uid"), None);
        assert_eq!(config["inbounds"][1]["include_uid"], json!([1000, 10123]));
        assert_eq!(config["inbounds"][1].get("exclude_uid"), None);

        let mut excluded = json!({"inbounds": [{"type": "tun"}]});
        apply_uids(&Mode::Exclude, &[10123], &mut excluded);
        assert_eq!(excluded["inbounds"][0]["exclude_uid"], json!([10123]));
        assert_eq!(excluded["inbounds"][0].get("include_uid"), None);

        // sing-box's Listable accepts a scalar; keep it when merging.
        let mut scalar = json!({"inbounds": [{"type": "tun", "exclude_uid": 1000}]});
        apply_uids(&Mode::Exclude, &[10123], &mut scalar);
        assert_eq!(scalar["inbounds"][0]["exclude_uid"], json!([1000, 10123]));
    }

    #[test]
    fn stored_allow_with_no_packages_fails_closed() {
        let runtime = temp_runtime("allow-empty");
        std::fs::write(
            runtime.path(&["apps.json"]),
            br#"{"schemaVersion":1,"mode":"allow","packages":[]}"#,
        )
        .unwrap();
        let mut config = json!({"inbounds": [{"type": "tun", "auto_route": true}]});
        apply(&runtime, &mut config);
        assert_eq!(config["inbounds"][0]["include_uid"], json!([NOBODY_UID]));
        assert_eq!(config["inbounds"][0].get("exclude_uid"), None);
        let _ = std::fs::remove_dir_all(runtime.root());
    }

    #[test]
    fn apply_without_a_routable_tun_is_a_noop() {
        let runtime = temp_runtime("no-tun");
        save(
            &runtime,
            &Settings {
                mode: Mode::Exclude,
                packages: vec!["com.sankuai.meituan".to_owned()],
            },
        )
        .unwrap();
        let mut plain = json!({"inbounds": [{"type": "tun"}]});
        apply(&runtime, &mut plain);
        assert_eq!(plain, json!({"inbounds": [{"type": "tun"}]}));
        let mut no_auto_route = json!({"inbounds": [{"type": "tun", "auto_route": false}]});
        apply(&runtime, &mut no_auto_route);
        assert_eq!(
            no_auto_route,
            json!({"inbounds": [{"type": "tun", "auto_route": false}]})
        );
        let _ = std::fs::remove_dir_all(runtime.root());
        assert!(has_routable_tun(
            &json!({"inbounds": [{"type": "tun", "auto_route": true}]})
        ));
        assert!(!has_routable_tun(&plain));
        assert!(!has_routable_tun(&no_auto_route));
    }

    #[test]
    fn exclude_with_no_packages_still_reports_missing_tun() {
        let runtime = temp_runtime("exclude-empty-no-tun");
        save(
            &runtime,
            &Settings {
                mode: Mode::Exclude,
                packages: Vec::new(),
            },
        )
        .unwrap();
        let mut plain = json!({"inbounds": [{"type": "tun"}]});
        apply(&runtime, &mut plain);
        let codes: Vec<String> = runtime.events().into_iter().map(|e| e.code).collect();
        assert!(codes.contains(&"apps_no_tun".to_owned()));
        assert!(codes.contains(&"apps_unresolved".to_owned()));
        let _ = std::fs::remove_dir_all(runtime.root());
    }

    #[test]
    fn allow_mode_fails_closed_when_nothing_resolves() {
        assert_eq!(select_uids(Mode::Allow, vec![10123]), Some(vec![0, 10123]));
        assert_eq!(select_uids(Mode::Allow, Vec::new()), Some(vec![NOBODY_UID]));
        assert_eq!(select_uids(Mode::Exclude, Vec::new()), None);
        assert_eq!(select_uids(Mode::Exclude, vec![10123]), Some(vec![10123]));
        assert_eq!(select_uids(Mode::Off, Vec::new()), None);

        let mut config = json!({"inbounds": [{"type": "tun"}]});
        apply_uids(
            &Mode::Allow,
            &select_uids(Mode::Allow, Vec::new()).unwrap(),
            &mut config,
        );
        assert_eq!(config["inbounds"][0]["include_uid"], json!([NOBODY_UID]));

        let mut selected = json!({"inbounds": [{"type": "tun"}]});
        apply_uids(
            &Mode::Allow,
            &select_uids(Mode::Allow, vec![10123]).unwrap(),
            &mut selected,
        );
        assert_eq!(selected["inbounds"][0]["include_uid"], json!([0, 10123]));
    }

    #[test]
    fn apply_is_a_noop_without_a_mode_or_tun() {
        let mut config = json!({"inbounds": [{"type": "tun"}]});
        apply_uids(&Mode::Off, &[10123], &mut config);
        assert_eq!(config, json!({"inbounds": [{"type": "tun"}]}));

        apply_uids(&Mode::Allow, &[], &mut config);
        assert_eq!(config, json!({"inbounds": [{"type": "tun"}]}));

        let mut no_tun = json!({"inbounds": [{"type": "mixed"}]});
        apply_uids(&Mode::Allow, &[10123], &mut no_tun);
        assert_eq!(no_tun, json!({"inbounds": [{"type": "mixed"}]}));
    }

    #[test]
    fn store_round_trips() {
        let runtime = temp_runtime("roundtrip");
        assert_eq!(load(&runtime), Settings::default());
        let settings = Settings {
            mode: Mode::Exclude,
            packages: vec!["com.sankuai.meituan".to_owned()],
        };
        save(&runtime, &settings).unwrap();
        assert_eq!(load(&runtime), settings);
        let _ = std::fs::remove_dir_all(runtime.root());
    }

    #[test]
    fn corrupt_store_falls_back_to_off() {
        let runtime = temp_runtime("corrupt");
        std::fs::write(runtime.path(&["apps.json"]), b"{not json").unwrap();
        assert_eq!(load(&runtime), Settings::default());
        let _ = std::fs::remove_dir_all(runtime.root());
    }
}
