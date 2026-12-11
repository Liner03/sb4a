// SPDX-License-Identifier: GPL-3.0-or-later
//! Remember the node chosen in each selector, per config revision. The Clash
//! API's selection is runtime-only, so the stored choice is written into the
//! effective config's selector `default` on every start.

use crate::error::{self, Code};
use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_SELECTION_BYTES: u64 = 1 << 20;
const SCHEMA_VERSION: i32 = 1;

#[derive(Serialize, Deserialize)]
pub struct Store {
    #[serde(rename = "schemaVersion", default = "schema_version")]
    pub schema_version: i32,
    #[serde(default)]
    pub revisions: BTreeMap<String, BTreeMap<String, String>>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            revisions: BTreeMap::new(),
        }
    }
}

fn schema_version() -> i32 {
    SCHEMA_VERSION
}

pub fn load(runtime: &Runtime) -> Store {
    crate::atomic::read_json::<Store>(&runtime.path(&["selection.json"]), MAX_SELECTION_BYTES)
        .ok()
        .filter(|store| store.schema_version == SCHEMA_VERSION)
        .unwrap_or_default()
}

pub fn set(runtime: &Runtime, revision: &str, group: &str, tag: &str) -> Result<(), Code> {
    let mut store = load(runtime);
    store
        .revisions
        .entry(revision.to_owned())
        .or_default()
        .insert(group.to_owned(), tag.to_owned());
    crate::atomic::write_json(&runtime.path(&["selection.json"]), &store)
        .map_err(|_| error::STATE_WRITE_FAILED)
}

/// Set each selector's `default` to the stored pick when it is still a member.
pub fn apply(store: &Store, revision: &str, config: &mut Value) {
    let Some(choices) = store.revisions.get(revision) else {
        return;
    };
    let Some(outbounds) = config.get_mut("outbounds").and_then(Value::as_array_mut) else {
        return;
    };
    for outbound in outbounds {
        let Some(object) = outbound.as_object_mut() else {
            continue;
        };
        if object.get("type").and_then(Value::as_str) != Some("selector") {
            continue;
        }
        let Some(tag) = object.get("tag").and_then(Value::as_str) else {
            continue;
        };
        let Some(choice) = choices.get(tag) else {
            continue;
        };
        let member = object
            .get("outbounds")
            .and_then(Value::as_array)
            .is_some_and(|members| members.iter().any(|member| member.as_str() == Some(choice)));
        if member {
            object.insert("default".to_owned(), Value::String(choice.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn apply_sets_a_valid_default_only() {
        let mut store = Store::default();
        store.revisions.insert(
            "rev".into(),
            BTreeMap::from([
                ("main".to_owned(), "node-a".to_owned()),
                ("other".to_owned(), "gone".to_owned()),
            ]),
        );
        let mut config = json!({
            "outbounds": [
                {"type": "selector", "tag": "main", "outbounds": ["node-a", "node-b"]},
                {"type": "selector", "tag": "other", "outbounds": ["node-a"]},
                {"type": "urltest", "tag": "auto", "outbounds": ["node-a"]},
                {"type": "hysteria2", "tag": "node-a", "server": "example.com", "server_port": 443}
            ]
        });
        apply(&store, "rev", &mut config);
        assert_eq!(config["outbounds"][0]["default"], "node-a");
        assert!(config["outbounds"][1].get("default").is_none());
        assert!(config["outbounds"][2].get("default").is_none());
    }

    #[test]
    fn apply_ignores_unknown_revision() {
        let store = Store::default();
        let mut config =
            json!({"outbounds": [{"type": "selector", "tag": "main", "outbounds": ["a"]}]});
        apply(&store, "rev", &mut config);
        assert!(config["outbounds"][0].get("default").is_none());
    }
}
