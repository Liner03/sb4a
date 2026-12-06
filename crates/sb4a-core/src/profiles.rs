// SPDX-License-Identifier: GPL-3.0-or-later
//! Named config profiles. The current generation stays the source of truth for
//! what runs; this registry only gives a generation a stable display name and
//! keeps it out of the pruning pass.

use crate::error::{self, Code};
use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};

const MAX_REGISTRY_BYTES: u64 = 1 << 20;
const SCHEMA_VERSION: i32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub revision: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Registry {
    #[serde(rename = "schemaVersion")]
    pub schema_version: i32,
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            profiles: Vec::new(),
        }
    }
}

pub fn load(runtime: &Runtime) -> Registry {
    let path = runtime.path(&["profiles.json"]);
    crate::atomic::read_json::<Registry>(&path, MAX_REGISTRY_BYTES)
        .ok()
        .filter(|registry| registry.schema_version == SCHEMA_VERSION)
        .unwrap_or_default()
}

pub fn save(runtime: &Runtime, registry: &Registry) -> Result<(), Code> {
    crate::atomic::write_json(&runtime.path(&["profiles.json"]), registry)
        .map_err(|_| error::STATE_WRITE_FAILED)
}

/// Make sure the config that is already active has a name before a new import
/// displaces it. Existing imports created before profiles existed have no
/// registry entry, but their generation is still current.
pub fn ensure_current(runtime: &Runtime, registry: &mut Registry) -> Result<(), Code> {
    let (revision, snapshot) = runtime.current()?;
    if revision.is_empty() || registry.profiles.iter().any(|p| p.revision == revision) {
        return Ok(());
    }
    let name = snapshot
        .as_ref()
        .map(|snapshot| snapshot.profile_name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("当前配置")
        .to_owned();
    registry.profiles.push(Profile { revision, name });
    Ok(())
}

/// Pick the first `配置 N` that is not already used. Names are deliberately
/// short; the dashboard's profile hero is the place for a longer name.
pub fn next_name(registry: &Registry) -> String {
    (1..)
        .map(|n| format!("配置 {n}"))
        .find(|candidate| !registry.profiles.iter().any(|p| &p.name == candidate))
        .unwrap_or_else(|| "配置".to_owned())
}

/// Prefer the snapshot's own name unless it is the generic bare-config default
/// or already taken by another profile.
pub fn name_for(registry: &Registry, snapshot_name: &str) -> String {
    let name = snapshot_name.trim();
    if !name.is_empty() && name != "imported" && !registry.profiles.iter().any(|p| p.name == name) {
        return name.to_owned();
    }
    next_name(registry)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(names: &[&str]) -> Registry {
        Registry {
            schema_version: SCHEMA_VERSION,
            profiles: names
                .iter()
                .map(|name| Profile {
                    revision: "a".repeat(64),
                    name: (*name).to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn next_name_skips_taken_numbers() {
        assert_eq!(next_name(&registry(&[])), "配置 1");
        assert_eq!(next_name(&registry(&["配置 1", "配置 3"])), "配置 2");
    }

    #[test]
    fn name_for_keeps_meaningful_names_only() {
        assert_eq!(name_for(&registry(&[]), "work"), "work");
        assert_eq!(name_for(&registry(&[]), "imported"), "配置 1");
        assert_eq!(name_for(&registry(&["work"]), "work"), "配置 1");
    }
}
