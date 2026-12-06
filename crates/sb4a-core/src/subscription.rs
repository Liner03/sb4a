// SPDX-License-Identifier: GPL-3.0-or-later
//! Subscription profiles: fetch a remote source, accept Clash YAML / Clash
//! JSON / base64-wrapped variants / sing-box JSON, convert the nodes and render
//! them into a config template with the `__NODES__` placeholder.
//!
//! The subscription URL is a credential (providers embed tokens). It is stored
//! in the 0600 registry and never logged; failures surface as stable codes.

use crate::atomic;
use crate::error::{self, Code};
use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_BODY_BYTES: usize = 8 << 20;
const MAX_REGISTRY_BYTES: u64 = 1 << 20;
const MAX_TEMPLATE_BYTES: u64 = 1 << 20;
const SCHEMA_VERSION: i32 = 1;
const MAX_SUBSCRIPTIONS: usize = 64;
const MAX_NAME_CHARS: usize = 40;
const PLACEHOLDER: &str = "__NODES__";
const DEFAULT_TEMPLATE: &str = include_str!("../templates/default.json");

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserInfo {
    #[serde(default)]
    pub upload: u64,
    #[serde(default)]
    pub download: u64,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub expire: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub nodes: u64,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: u64,
    #[serde(default)]
    pub userinfo: Option<UserInfo>,
    /// Stable error code from the last failed update; empty on success.
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Registry {
    #[serde(rename = "schemaVersion")]
    pub schema_version: i32,
    #[serde(default)]
    pub subscriptions: Vec<Subscription>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            subscriptions: Vec::new(),
        }
    }
}

pub fn load(runtime: &Runtime) -> Registry {
    crate::atomic::read_json::<Registry>(&runtime.path(&["subscriptions.json"]), MAX_REGISTRY_BYTES)
        .ok()
        .filter(|registry| registry.schema_version == SCHEMA_VERSION)
        .unwrap_or_default()
}

pub fn save(runtime: &Runtime, registry: &Registry) -> Result<(), Code> {
    crate::atomic::write_json(&runtime.path(&["subscriptions.json"]), registry)
        .map_err(|_| error::STATE_WRITE_FAILED)
}

pub fn validate_name(name: &str) -> Result<(), Code> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(error::SUBSCRIPTION_INVALID);
    }
    Ok(())
}

/// `http://` is allowed because a self-hosted provider behind a private
/// network often has no certificate; the URL is entered by the owner, not
/// copied from an imported config.
pub fn validate_url(url: &str) -> Result<(), Code> {
    let url = url.trim();
    if url.is_empty()
        || url.len() > 2048
        || url.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(error::SUBSCRIPTION_INVALID);
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or(error::SUBSCRIPTION_INVALID)?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err(error::SUBSCRIPTION_INVALID);
    }
    Ok(())
}

/// Insert or replace by name. A replaced entry keeps its revision until the
/// next successful update, so the last working profile stays usable.
pub fn upsert(
    runtime: &Runtime,
    name: &str,
    url: &str,
    template: &str,
) -> Result<Subscription, Code> {
    validate_name(name)?;
    validate_url(url)?;
    let name = name.trim();
    let mut registry = load(runtime);
    if !registry.subscriptions.iter().any(|sub| sub.name == name)
        && registry.subscriptions.len() >= MAX_SUBSCRIPTIONS
    {
        return Err(error::SUBSCRIPTION_INVALID);
    }
    let existing = registry
        .subscriptions
        .iter()
        .position(|sub| sub.name == name);
    let subscription = Subscription {
        name: name.to_owned(),
        url: url.trim().to_owned(),
        template: template.trim().to_owned(),
        revision: existing
            .map(|index| registry.subscriptions[index].revision.clone())
            .unwrap_or_default(),
        nodes: existing
            .map(|index| registry.subscriptions[index].nodes)
            .unwrap_or(0),
        updated_at: existing
            .map(|index| registry.subscriptions[index].updated_at)
            .unwrap_or(0),
        userinfo: None,
        error: String::new(),
    };
    match existing {
        Some(index) => registry.subscriptions[index] = subscription.clone(),
        None => registry.subscriptions.push(subscription.clone()),
    }
    save(runtime, &registry)?;
    Ok(subscription)
}

pub fn remove(runtime: &Runtime, name: &str) -> Result<Subscription, Code> {
    let mut registry = load(runtime);
    let index = registry
        .subscriptions
        .iter()
        .position(|sub| sub.name == name)
        .ok_or(error::SUBSCRIPTION_NOT_FOUND)?;
    let subscription = registry.subscriptions.remove(index);
    save(runtime, &registry)?;
    Ok(subscription)
}

pub fn find<'a>(registry: &'a Registry, name: &str) -> Option<&'a Subscription> {
    registry.subscriptions.iter().find(|sub| sub.name == name)
}

pub fn find_mut<'a>(registry: &'a mut Registry, name: &str) -> Option<&'a mut Subscription> {
    registry
        .subscriptions
        .iter_mut()
        .find(|sub| sub.name == name)
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[derive(Debug)]
pub struct Fetched {
    pub body: Vec<u8>,
    pub userinfo: Option<UserInfo>,
}

pub fn fetch(runtime: &Runtime, url: &str) -> Result<Fetched, Code> {
    validate_url(url)?;
    let dir = runtime.path(&["tmp"]);
    atomic::private_dir(&dir).map_err(|_| error::STATE_WRITE_FAILED)?;
    let headers = dir.join(format!("sub-{}.hdr", std::process::id()));
    // Response headers may carry a session cookie; create the file 0600 rather
    // than letting curl pick the umask.
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&headers)
            .map_err(|_| error::STATE_WRITE_FAILED)?;
    }
    let limit = MAX_BODY_BYTES.to_string();
    // A subscription URL is a credential: never let an https fetch redirect
    // down to plaintext. An http source is already insecure and may redirect
    // to https.
    let redirects = if url.starts_with("https://") {
        "=https"
    } else {
        "=http,https"
    };
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "60",
            "--max-filesize",
            &limit,
            "--proto-redir",
            redirects,
            "-A",
            "clash.meta/mihomo",
            "-H",
            "Accept: */*",
            "-D",
        ])
        .arg(&headers)
        .arg(url)
        .output()
        .map_err(|_| error::SUBSCRIPTION_FETCH_FAILED)?;
    let header_bytes = std::fs::read(&headers).unwrap_or_default();
    let _ = std::fs::remove_file(&headers);
    if !output.status.success() || output.stdout.is_empty() || output.stdout.len() > MAX_BODY_BYTES
    {
        return Err(error::SUBSCRIPTION_FETCH_FAILED);
    }
    Ok(Fetched {
        body: output.stdout,
        userinfo: parse_userinfo(&header_bytes),
    })
}

fn parse_userinfo(headers: &[u8]) -> Option<UserInfo> {
    let text = String::from_utf8_lossy(headers);
    let mut info = UserInfo::default();
    let mut found = false;
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.eq_ignore_ascii_case("subscription-userinfo") {
            continue;
        }
        found = true;
        for pair in value.split(';') {
            let Some((key, raw)) = pair.split_once('=') else {
                continue;
            };
            let Ok(number) = raw.trim().parse::<u64>() else {
                continue;
            };
            match key.trim().to_ascii_lowercase().as_str() {
                "upload" => info.upload = number,
                "download" => info.download = number,
                "total" => info.total = number,
                "expire" => info.expire = number,
                _ => {}
            }
        }
    }
    found.then_some(info)
}

enum Source {
    Full(Value),
    Nodes(Vec<Value>),
    Clash(Vec<Value>),
}

fn parse_source(body: &[u8]) -> Result<Source, Code> {
    let text = std::str::from_utf8(body)
        .map_err(|_| error::SUBSCRIPTION_FORMAT_UNSUPPORTED)?
        .trim_start_matches('\u{feff}')
        .trim();
    if text.is_empty() {
        return Err(error::SUBSCRIPTION_FORMAT_UNSUPPORTED);
    }
    if let Some(decoded) = try_base64(text) {
        let decoded = decoded.trim_start_matches('\u{feff}').trim();
        if is_json_like(decoded) || looks_like_yaml(decoded) {
            return parse_plain(decoded);
        }
    }
    parse_plain(text)
}

fn is_json_like(text: &str) -> bool {
    text.starts_with('{') || text.starts_with('[')
}

fn looks_like_yaml(text: &str) -> bool {
    text.starts_with("proxies:") || text.starts_with("outbounds:") || text.contains("\nproxies:")
}

fn parse_plain(text: &str) -> Result<Source, Code> {
    if is_json_like(text) {
        let value: Value =
            serde_json::from_str(text).map_err(|_| error::SUBSCRIPTION_FORMAT_UNSUPPORTED)?;
        return from_value(value);
    }
    let documents = yaml_rust::YamlLoader::load_from_str(text)
        .map_err(|_| error::SUBSCRIPTION_FORMAT_UNSUPPORTED)?;
    let value = documents
        .first()
        .and_then(yaml_to_json)
        .ok_or(error::SUBSCRIPTION_FORMAT_UNSUPPORTED)?;
    from_value(value)
}

/// YAML subscriptions are Clash `proxies` lists: mappings of string keys to
/// strings, numbers, booleans and lists. Anchors, aliases and tags are not
/// emitted by providers, so they are left unsupported rather than guessed.
fn yaml_to_json(value: &yaml_rust::Yaml) -> Option<Value> {
    use yaml_rust::Yaml;
    match value {
        Yaml::String(text) => Some(Value::String(text.clone())),
        Yaml::Integer(number) => Some(Value::from(*number)),
        Yaml::Real(number) => number
            .parse::<i64>()
            .ok()
            .map(Value::from)
            .or_else(|| serde_json::Number::from_f64(number.parse().ok()?).map(Value::Number)),
        Yaml::Boolean(flag) => Some(Value::Bool(*flag)),
        Yaml::Null => Some(Value::Null),
        Yaml::Array(items) => Some(Value::Array(
            items.iter().map(yaml_to_json).collect::<Option<Vec<_>>>()?,
        )),
        Yaml::Hash(map) => {
            let mut object = Map::new();
            for (key, item) in map {
                let key = key.as_str()?;
                object.insert(key.to_owned(), yaml_to_json(item)?);
            }
            Some(Value::Object(object))
        }
        Yaml::Alias(_) | Yaml::BadValue => None,
    }
}

fn from_value(value: Value) -> Result<Source, Code> {
    match &value {
        Value::Array(items) => from_array(items.clone()),
        Value::Object(map) => {
            if let Some(proxies) = map.get("proxies").and_then(Value::as_array) {
                return Ok(Source::Clash(proxies.clone()));
            }
            let Some(outbounds) = map.get("outbounds").and_then(Value::as_array) else {
                return Err(error::SUBSCRIPTION_FORMAT_UNSUPPORTED);
            };
            if map.contains_key("inbounds") || map.contains_key("route") || map.contains_key("dns")
            {
                return Ok(Source::Full(value));
            }
            from_array(outbounds.clone())
        }
        _ => Err(error::SUBSCRIPTION_FORMAT_UNSUPPORTED),
    }
}

fn from_array(items: Vec<Value>) -> Result<Source, Code> {
    if items.iter().any(|item| item.get("server").is_some()) {
        return Ok(Source::Nodes(items));
    }
    if items.iter().any(|item| item.get("name").is_some()) {
        return Ok(Source::Clash(items));
    }
    Err(error::SUBSCRIPTION_FORMAT_UNSUPPORTED)
}

fn try_base64(text: &str) -> Option<String> {
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact.len() < 16
        || !compact
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b))
    {
        return None;
    }
    let bytes = decode_base64(&compact)?;
    let decoded = String::from_utf8(bytes).ok()?;
    let decoded = decoded.trim().to_owned();
    (decoded.len() > 16
        && (is_json_like(&decoded)
            || decoded.starts_with("proxies:")
            || decoded.starts_with("outbounds:")
            || decoded.contains("\nproxies:")))
    .then_some(decoded)
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut values = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        values.push(value);
    }
    let mut out = Vec::with_capacity(values.len() * 3 / 4);
    for chunk in values.chunks(4) {
        match chunk.len() {
            2 => out.push((chunk[0] << 2) | (chunk[1] >> 4)),
            3 => {
                out.push((chunk[0] << 2) | (chunk[1] >> 4));
                out.push((chunk[1] << 4) | (chunk[2] >> 2));
            }
            4 => {
                out.push((chunk[0] << 2) | (chunk[1] >> 4));
                out.push((chunk[1] << 4) | (chunk[2] >> 2));
                out.push((chunk[2] << 6) | chunk[3]);
            }
            _ => return None,
        }
    }
    Some(out)
}

#[derive(Debug)]
pub struct Built {
    pub config: Value,
    pub nodes: usize,
    pub skipped: usize,
}

/// Parse `body` and produce a complete config. `template` is only used for
/// node lists; a full sing-box config is returned untouched.
pub fn build(runtime: &Runtime, body: &[u8], template: &str) -> Result<Built, Code> {
    match parse_source(body)? {
        Source::Full(config) => {
            if config.get("outbounds").and_then(Value::as_array).is_none() {
                return Err(error::SUBSCRIPTION_CONVERT_FAILED);
            }
            let nodes = config["outbounds"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| item.get("server").is_some())
                        .count()
                })
                .unwrap_or(0);
            Ok(Built {
                config,
                nodes,
                skipped: 0,
            })
        }
        Source::Nodes(items) => {
            let (nodes, skipped) = sanitize_nodes(items)?;
            render(&load_template(runtime, template)?, &nodes, skipped)
        }
        Source::Clash(proxies) => {
            let (nodes, skipped) = convert_proxies(&proxies);
            if nodes.is_empty() {
                return Err(error::SUBSCRIPTION_CONVERT_FAILED);
            }
            render(&load_template(runtime, template)?, &nodes, skipped)
        }
    }
}

fn sanitize_nodes(items: Vec<Value>) -> Result<(Vec<Value>, usize), Code> {
    let mut tagger = Tagger::default();
    let mut nodes = Vec::new();
    let mut skipped = 0;
    for mut item in items {
        let Some(object) = item.as_object_mut() else {
            skipped += 1;
            continue;
        };
        let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(
            kind,
            "selector" | "urltest" | "direct" | "block" | "dns" | "tor" | "ssh"
        ) || object.get("server").is_none()
            || object.get("server_port").is_none()
        {
            skipped += 1;
            continue;
        }
        let Some(tag) = object.get("tag").and_then(Value::as_str) else {
            skipped += 1;
            continue;
        };
        let tag = tagger.unique(tag);
        object.insert("tag".to_owned(), Value::String(tag));
        nodes.push(item);
    }
    if nodes.is_empty() {
        return Err(error::SUBSCRIPTION_CONVERT_FAILED);
    }
    Ok((nodes, skipped))
}

fn render(template: &Value, nodes: &[Value], skipped: usize) -> Result<Built, Code> {
    let mut config = template.clone();
    let Some(outbounds) = config.get_mut("outbounds").and_then(Value::as_array_mut) else {
        return Err(error::TEMPLATE_INVALID);
    };
    let tags: Vec<Value> = nodes
        .iter()
        .filter_map(|node| node.get("tag").cloned())
        .collect();
    let mut used = false;
    for outbound in outbounds.iter_mut() {
        let Some(members) = outbound.get_mut("outbounds").and_then(Value::as_array_mut) else {
            continue;
        };
        if !members.iter().any(|member| member == PLACEHOLDER) {
            continue;
        }
        used = true;
        let mut expanded = Vec::with_capacity(members.len() + tags.len());
        for member in members.drain(..) {
            if member == PLACEHOLDER {
                expanded.extend(tags.iter().cloned());
            } else {
                expanded.push(member);
            }
        }
        *members = expanded;
    }
    if !used {
        return Err(error::TEMPLATE_INVALID);
    }
    let fixed = std::mem::take(outbounds);
    outbounds.extend(nodes.iter().cloned());
    outbounds.extend(fixed);
    Ok(Built {
        config,
        nodes: nodes.len(),
        skipped,
    })
}

const RESERVED: &[&str] = &["节点选择", "自动选择", "direct", "block", "dns-out"];

#[derive(Default)]
struct Tagger {
    used: BTreeSet<String>,
}

impl Tagger {
    fn new() -> Self {
        Self {
            used: RESERVED.iter().map(|tag| (*tag).to_owned()).collect(),
        }
    }

    fn unique(&mut self, raw: &str) -> String {
        let base: String = raw.trim().chars().take(160).collect();
        let base = if base.is_empty() {
            "node".to_owned()
        } else {
            base
        };
        if self.used.insert(base.clone()) {
            return base;
        }
        (2..)
            .map(|n| format!("{base} ({n})"))
            .find(|candidate| self.used.insert(candidate.clone()))
            .unwrap_or(base)
    }
}

fn convert_proxies(proxies: &[Value]) -> (Vec<Value>, usize) {
    let mut tagger = Tagger::new();
    let mut nodes = Vec::new();
    let mut skipped = 0;
    for proxy in proxies {
        let Some(object) = proxy.as_object() else {
            skipped += 1;
            continue;
        };
        match convert_proxy(object, &mut tagger) {
            Some(node) => nodes.push(node),
            None => skipped += 1,
        }
    }
    (nodes, skipped)
}

fn convert_proxy(proxy: &Map<String, Value>, tagger: &mut Tagger) -> Option<Value> {
    let kind = text(proxy, "type")?;
    let server = text(proxy, "server")?;
    let port = number(proxy, "port")?;
    if server.is_empty() || !(1..=65535).contains(&port) {
        return None;
    }
    let name = text(proxy, "name").unwrap_or_default();
    let tag = tagger.unique(&name);
    match kind.as_str() {
        "ss" => ss(proxy, tag, &server, port),
        "vmess" => vmess(proxy, tag, &server, port),
        "vless" => vless(proxy, tag, &server, port),
        "trojan" => trojan(proxy, tag, &server, port),
        "hysteria2" | "hy2" => hysteria2(proxy, tag, &server, port),
        "tuic" => tuic(proxy, tag, &server, port),
        "anytls" => anytls(proxy, tag, &server, port),
        "socks5" | "socks" => socks(proxy, tag, &server, port),
        "http" => http(proxy, tag, &server, port),
        _ => None,
    }
}

fn base(kind: &str, tag: String, server: &str, port: u64) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("type".into(), Value::String(kind.into()));
    out.insert("tag".into(), Value::String(tag));
    out.insert("server".into(), Value::String(server.into()));
    out.insert("server_port".into(), Value::from(port));
    out
}

fn ss(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let method = text(proxy, "cipher").or_else(|| text(proxy, "method"))?;
    let password = text(proxy, "password")?;
    let mut out = base("shadowsocks", tag, server, port);
    out.insert("method".into(), Value::String(method));
    out.insert("password".into(), Value::String(password));
    if let Some(plugin) = text(proxy, "plugin") {
        let opts = proxy.get("plugin-opts").and_then(Value::as_object);
        match plugin.as_str() {
            "obfs" => {
                let opts = opts?;
                let mode = text(opts, "mode").unwrap_or_else(|| "http".to_owned());
                let host = text(opts, "host").unwrap_or_else(|| server.to_owned());
                out.insert("plugin".into(), Value::String("obfs-local".into()));
                out.insert(
                    "plugin_opts".into(),
                    Value::String(format!("obfs={mode};obfs-host={host}")),
                );
            }
            "v2ray-plugin" => {
                let opts = opts?;
                let mode = text(opts, "mode").unwrap_or_else(|| "websocket".to_owned());
                let host = text(opts, "host").unwrap_or_else(|| server.to_owned());
                let path = text(opts, "path").unwrap_or_else(|| "/".to_owned());
                let mut value = format!("mode={mode};host={host};path={path}");
                if bool_of(opts, "tls") {
                    value.push_str(";tls");
                }
                out.insert("plugin".into(), Value::String("v2ray-plugin".into()));
                out.insert("plugin_opts".into(), Value::String(value));
            }
            _ => return None,
        }
    }
    Some(Value::Object(out))
}

fn vmess(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let uuid = text(proxy, "uuid")?;
    let mut out = base("vmess", tag, server, port);
    out.insert("uuid".into(), Value::String(uuid));
    out.insert(
        "security".into(),
        Value::String(
            text(proxy, "cipher")
                .or_else(|| text(proxy, "security"))
                .unwrap_or_else(|| "auto".to_owned()),
        ),
    );
    out.insert(
        "alter_id".into(),
        Value::from(
            number(proxy, "alterId")
                .or_else(|| number(proxy, "alter-id"))
                .unwrap_or(0),
        ),
    );
    if let Some(tls) = tls(proxy, bool_of(proxy, "tls") || bool_of(proxy, "reality")) {
        out.insert("tls".into(), tls);
    }
    if let Some(transport) = transport(proxy) {
        out.insert("transport".into(), transport);
    }
    Some(Value::Object(out))
}

fn vless(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let uuid = text(proxy, "uuid")?;
    let mut out = base("vless", tag, server, port);
    out.insert("uuid".into(), Value::String(uuid));
    if let Some(flow) = text(proxy, "flow").filter(|flow| !flow.is_empty()) {
        out.insert("flow".into(), Value::String(flow));
    }
    if let Some(tls) = tls(proxy, bool_of(proxy, "tls") || bool_of(proxy, "reality")) {
        out.insert("tls".into(), tls);
    }
    if let Some(transport) = transport(proxy) {
        out.insert("transport".into(), transport);
    }
    Some(Value::Object(out))
}

fn trojan(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let password = text(proxy, "password")?;
    let mut out = base("trojan", tag, server, port);
    out.insert("password".into(), Value::String(password));
    out.insert("tls".into(), tls(proxy, true)?);
    if let Some(transport) = transport(proxy) {
        out.insert("transport".into(), transport);
    }
    Some(Value::Object(out))
}

fn hysteria2(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let password = text(proxy, "password")?;
    let mut out = base("hysteria2", tag, server, port);
    out.insert("password".into(), Value::String(password));
    if let Some(obfs) = text(proxy, "obfs").filter(|obfs| obfs == "salamander") {
        if let Some(password) = text(proxy, "obfs-password") {
            out.insert(
                "obfs".into(),
                serde_json::json!({ "type": obfs, "password": password }),
            );
        }
    }
    if let Some(ports) = text(proxy, "ports").or_else(|| text(proxy, "server-ports")) {
        let ports: Vec<Value> = ports
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(|part| Value::String(part.replace('-', ":")))
            .collect();
        if !ports.is_empty() {
            out.insert("server_ports".into(), Value::Array(ports));
        }
    }
    out.insert("tls".into(), tls(proxy, true)?);
    Some(Value::Object(out))
}

fn tuic(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let uuid = text(proxy, "uuid")?;
    let password = text(proxy, "password")?;
    let mut out = base("tuic", tag, server, port);
    out.insert("uuid".into(), Value::String(uuid));
    out.insert("password".into(), Value::String(password));
    out.insert(
        "congestion_control".into(),
        Value::String(
            text(proxy, "congestion-controller")
                .or_else(|| text(proxy, "congestion_control"))
                .unwrap_or_else(|| "bbr".to_owned()),
        ),
    );
    out.insert(
        "udp_relay_mode".into(),
        Value::String(
            text(proxy, "udp-relay-mode")
                .or_else(|| text(proxy, "udp_relay_mode"))
                .unwrap_or_else(|| "native".to_owned()),
        ),
    );
    out.insert("tls".into(), tls(proxy, true)?);
    Some(Value::Object(out))
}

fn anytls(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let password = text(proxy, "password")?;
    let mut out = base("anytls", tag, server, port);
    out.insert("password".into(), Value::String(password));
    out.insert("tls".into(), tls(proxy, true)?);
    Some(Value::Object(out))
}

fn socks(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let mut out = base("socks", tag, server, port);
    out.insert("version".into(), Value::String("5".into()));
    if let Some(username) = text(proxy, "username") {
        out.insert("username".into(), Value::String(username));
    }
    if let Some(password) = text(proxy, "password") {
        out.insert("password".into(), Value::String(password));
    }
    Some(Value::Object(out))
}

fn http(proxy: &Map<String, Value>, tag: String, server: &str, port: u64) -> Option<Value> {
    let mut out = base("http", tag, server, port);
    if let Some(username) = text(proxy, "username") {
        out.insert("username".into(), Value::String(username));
    }
    if let Some(password) = text(proxy, "password") {
        out.insert("password".into(), Value::String(password));
    }
    if bool_of(proxy, "tls") {
        if let Some(tls) = tls(proxy, true) {
            out.insert("tls".into(), tls);
        }
    }
    Some(Value::Object(out))
}

/// `include` false builds a TLS block only when the transport actually has
/// TLS; `enabled` says whether TLS is on for this proxy.
fn tls(proxy: &Map<String, Value>, enabled: bool) -> Option<Value> {
    if !enabled && !bool_of(proxy, "reality") {
        return None;
    }
    let mut tls = Map::new();
    tls.insert("enabled".into(), Value::Bool(true));
    if let Some(server_name) = text(proxy, "servername").or_else(|| text(proxy, "sni")) {
        if !server_name.is_empty() {
            tls.insert("server_name".into(), Value::String(server_name));
        }
    }
    if bool_of(proxy, "skip-cert-verify") {
        tls.insert("insecure".into(), Value::Bool(true));
    }
    if let Some(alpn) = string_array(proxy, "alpn") {
        tls.insert("alpn".into(), Value::Array(alpn));
    }
    if let Some(fingerprint) = text(proxy, "client-fingerprint") {
        tls.insert(
            "utls".into(),
            serde_json::json!({ "enabled": true, "fingerprint": fingerprint }),
        );
    }
    if bool_of(proxy, "reality") {
        let reality = proxy.get("reality-opts").and_then(Value::as_object)?;
        let public_key = text(reality, "public-key")?;
        let short_id = text(reality, "short-id").unwrap_or_default();
        tls.insert(
            "reality".into(),
            serde_json::json!({
                "enabled": true,
                "public_key": public_key,
                "short_id": short_id,
            }),
        );
    }
    Some(Value::Object(tls))
}

fn transport(proxy: &Map<String, Value>) -> Option<Value> {
    let network = text(proxy, "network").unwrap_or_else(|| "tcp".to_owned());
    let opts = |key: &str| proxy.get(key).and_then(Value::as_object);
    match network.as_str() {
        "ws" => {
            let opts = opts("ws-opts");
            let path = opts
                .and_then(|opts| text(opts, "path"))
                .unwrap_or_else(|| "/".to_owned());
            let mut ws = Map::new();
            ws.insert("type".into(), Value::String("ws".into()));
            ws.insert("path".into(), Value::String(path));
            if let Some(headers) = opts
                .and_then(|opts| opts.get("headers"))
                .and_then(Value::as_object)
            {
                let mut clean = Map::new();
                for (key, value) in headers {
                    if let Some(value) = scalar_text(value) {
                        clean.insert(key.clone(), Value::String(value));
                    }
                }
                if !clean.is_empty() {
                    ws.insert("headers".into(), Value::Object(clean));
                }
            }
            if let Some(early) = opts.and_then(|opts| number(opts, "max-early-data")) {
                ws.insert("max_early_data".into(), Value::from(early));
            }
            if let Some(name) = opts.and_then(|opts| text(opts, "early-data-header-name")) {
                ws.insert("early_data_header_name".into(), Value::String(name));
            }
            Some(Value::Object(ws))
        }
        "grpc" => {
            let name = opts("grpc-opts")
                .and_then(|opts| text(opts, "grpc-service-name"))
                .unwrap_or_default();
            Some(serde_json::json!({ "type": "grpc", "service_name": name }))
        }
        "h2" => {
            let opts = opts("h2-opts");
            let mut h2 = Map::new();
            h2.insert("type".into(), Value::String("http".into()));
            if let Some(host) = opts.and_then(|opts| string_array(opts, "host")) {
                h2.insert("host".into(), Value::Array(host));
            }
            if let Some(path) = opts.and_then(|opts| text(opts, "path")) {
                h2.insert("path".into(), Value::String(path));
            }
            Some(Value::Object(h2))
        }
        "http" => {
            let opts = opts("http-opts");
            let mut http = Map::new();
            http.insert("type".into(), Value::String("http".into()));
            if let Some(method) = opts.and_then(|opts| text(opts, "method")) {
                http.insert("method".into(), Value::String(method));
            }
            if let Some(path) = opts.and_then(|opts| string_array(opts, "path")) {
                if let Some(first) = path.first() {
                    http.insert("path".into(), first.clone());
                }
            }
            if let Some(host) = opts
                .and_then(|opts| opts.get("headers"))
                .and_then(Value::as_object)
                .and_then(|headers| string_array(headers, "Host"))
            {
                http.insert("host".into(), Value::Array(host));
            }
            Some(Value::Object(http))
        }
        _ => None,
    }
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// Clash sources are YAML: an unquoted password or short-id arrives as a
/// number. Credentials are strings to sing-box, so scalars are coerced here.
fn text(map: &Map<String, Value>, key: &str) -> Option<String> {
    scalar_text(map.get(key)?)
}

fn bool_of(map: &Map<String, Value>, key: &str) -> bool {
    match map.get(key) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn number(map: &Map<String, Value>, key: &str) -> Option<u64> {
    match map.get(key)? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn string_array(map: &Map<String, Value>, key: &str) -> Option<Vec<Value>> {
    let items = map.get(key)?.as_array()?;
    let values: Vec<Value> = items
        .iter()
        .filter_map(scalar_text)
        .map(Value::String)
        .collect();
    (!values.is_empty()).then_some(values)
}

pub fn template_path(runtime: &Runtime, name: &str) -> PathBuf {
    runtime.path(&["templates", &format!("{name}.json")])
}

pub fn validate_template_name(name: &str) -> Result<(), Code> {
    if name.is_empty()
        || name.len() > 32
        || name == "default"
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(error::TEMPLATE_INVALID);
    }
    Ok(())
}

pub fn load_template(runtime: &Runtime, name: &str) -> Result<Value, Code> {
    if name.is_empty() || name == "default" {
        return serde_json::from_str(DEFAULT_TEMPLATE).map_err(|_| error::TEMPLATE_INVALID);
    }
    validate_template_name(name)?;
    let value: Value = crate::atomic::read_json(&template_path(runtime, name), MAX_TEMPLATE_BYTES)
        .map_err(|_| error::TEMPLATE_INVALID)?;
    value
        .get("outbounds")
        .and_then(Value::as_array)
        .ok_or(error::TEMPLATE_INVALID)?;
    Ok(value)
}

pub fn save_template(runtime: &Runtime, name: &str, bytes: &[u8]) -> Result<(), Code> {
    validate_template_name(name)?;
    if bytes.len() as u64 > MAX_TEMPLATE_BYTES {
        return Err(error::TEMPLATE_INVALID);
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| error::TEMPLATE_INVALID)?;
    if value.get("outbounds").and_then(Value::as_array).is_none() {
        return Err(error::TEMPLATE_INVALID);
    }
    crate::atomic::private_dir(&runtime.path(&["templates"]))
        .map_err(|_| error::STATE_WRITE_FAILED)?;
    crate::atomic::write_json(&template_path(runtime, name), &value)
        .map_err(|_| error::STATE_WRITE_FAILED)
}

pub fn remove_template(runtime: &Runtime, name: &str) -> Result<(), Code> {
    validate_template_name(name)?;
    let path = template_path(runtime, name);
    if !path.is_file() {
        return Err(error::TEMPLATE_INVALID);
    }
    std::fs::remove_file(path).map_err(|_| error::STATE_WRITE_FAILED)
}

pub fn list_templates(runtime: &Runtime) -> Vec<String> {
    let mut names = vec!["default".to_owned()];
    if let Ok(entries) = std::fs::read_dir(runtime.path(&["templates"])) {
        let mut custom: Vec<String> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let stem = name.strip_suffix(".json")?.to_owned();
                validate_template_name(&stem).ok()?;
                Some(stem)
            })
            .collect();
        custom.sort();
        names.extend(custom);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(source: &str) -> Vec<u8> {
        source.as_bytes().to_vec()
    }

    fn template() -> Value {
        serde_json::from_str(DEFAULT_TEMPLATE).unwrap()
    }

    #[test]
    fn decodes_standard_and_urlsafe_base64() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8_").unwrap(), b"hello?");
    }

    #[test]
    fn parses_subscription_userinfo() {
        let info = parse_userinfo(
            b"HTTP/1.1 200 OK\r\nSubscription-Userinfo: upload=1024; download=2048; total=4096; expire=1700000000\r\n",
        )
        .unwrap();
        assert_eq!(info.upload, 1024);
        assert_eq!(info.download, 2048);
        assert_eq!(info.total, 4096);
        assert_eq!(info.expire, 1700000000);
    }

    #[test]
    fn converts_clash_yaml_and_fills_the_template() {
        let yaml = r#"
proxies:
  - name: "节点 A"
    type: ss
    server: example.com
    port: 443
    cipher: aes-128-gcm
    password: 123456
  - name: direct
    type: vmess
    server: example.net
    port: 8443
    uuid: 2b3d4c
    alterId: 0
    cipher: auto
    tls: true
    servername: example.net
    network: ws
    ws-opts:
      path: /ws
      headers:
        Host: example.net
  - name: unsupported
    type: wireguard
    server: wg.example
    port: 51820
"#;
        let source = parse_source(&wrap(yaml)).unwrap();
        let Source::Clash(proxies) = source else {
            panic!("expected clash");
        };
        let (nodes, skipped) = convert_proxies(&proxies);
        assert_eq!(nodes.len(), 2);
        assert_eq!(skipped, 1);
        assert_eq!(nodes[0]["tag"], "节点 A");
        assert_eq!(nodes[0]["password"], "123456");
        assert_eq!(nodes[1]["tag"], "direct (2)");
        assert_eq!(nodes[1]["tls"]["server_name"], "example.net");
        assert_eq!(nodes[1]["transport"]["type"], "ws");
        let built = render(&template(), &nodes, skipped).unwrap();
        assert_eq!(built.nodes, 2);
        let outbounds = built.config["outbounds"].as_array().unwrap();
        let selector = outbounds
            .iter()
            .find(|item| item["tag"] == "节点选择")
            .unwrap();
        assert_eq!(
            selector["outbounds"],
            serde_json::json!(["自动选择", "direct", "节点 A", "direct (2)"])
        );
        let urltest = outbounds
            .iter()
            .find(|item| item["tag"] == "自动选择")
            .unwrap();
        assert_eq!(
            urltest["outbounds"],
            serde_json::json!(["节点 A", "direct (2)"])
        );
    }

    #[test]
    fn detects_full_singbox_and_keeps_it_as_is() {
        let value = serde_json::json!({
            "inbounds": [{"type": "tun", "tag": "tun-in"}],
            "outbounds": [{"type": "direct", "tag": "direct"}],
            "route": {"final": "direct"}
        });
        let built = build_detached(value);
        assert!(built.get("inbounds").is_some());
    }

    fn build_detached(value: Value) -> Value {
        let source = from_value(value).unwrap();
        match source {
            Source::Full(config) => config,
            _ => panic!("expected full"),
        }
    }

    #[test]
    fn base64_clash_payload_is_decoded() {
        let yaml = "proxies:\n  - {name: a, type: ss, server: x, port: 1, cipher: aes-128-gcm, password: p}\n";
        let encoded = base64_encode(yaml.as_bytes());
        let source = parse_source(&wrap(&encoded)).unwrap();
        assert!(matches!(source, Source::Clash(_)));
    }

    fn base64_encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            out.push(ALPHABET[(b[0] >> 2) as usize] as char);
            out.push(ALPHABET[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[(b[2] & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }
}
