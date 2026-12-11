// SPDX-License-Identifier: GPL-3.0-or-later
//! Loopback Clash API for node latency checks. The module owns the controller:
//! any imported clash_api is replaced so the socket stays on 127.0.0.1 with a
//! fresh secret, and the credentials are written next to runtime state for the
//! CLI. The core must be running for the API to answer.

use crate::error::{self, Code};
use crate::runtime::Runtime;
use serde::Deserialize;
use serde_json::{json, Value};

pub const PORT: u16 = 20190;
const MAX_CREDENTIALS_BYTES: u64 = 4096;

#[derive(Deserialize)]
pub struct Credentials {
    pub port: u16,
    pub secret: String,
}

pub fn install(runtime: &Runtime, config: &mut Value) -> Result<(), Code> {
    let port = pick_port();
    let secret = random_secret()?;
    let root = config.as_object_mut().ok_or(error::CONFIG_INVALID)?;
    let experimental = root
        .entry("experimental")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(error::CONFIG_INVALID)?;
    experimental.insert(
        "clash_api".to_owned(),
        json!({
            "external_controller": format!("127.0.0.1:{port}"),
            "secret": secret,
        }),
    );
    crate::atomic::write_json(
        &runtime.path(&["runtime", "clash.json"]),
        &json!({ "port": port, "secret": secret }),
    )
    .map_err(|_| error::STATE_WRITE_FAILED)
}

/// The default port may be taken by another app; walk a small range so a
/// loopback API conflict cannot take the whole core down.
fn pick_port() -> u16 {
    (PORT..=PORT + 15)
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .unwrap_or(PORT)
}

pub fn credentials(runtime: &Runtime) -> Result<Credentials, Code> {
    crate::atomic::read_json(
        &runtime.path(&["runtime", "clash.json"]),
        MAX_CREDENTIALS_BYTES,
    )
    .map_err(|_| error::CLASH_UNAVAILABLE)
}

fn random_secret() -> Result<String, Code> {
    use std::fmt::Write as _;
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| error::STATE_WRITE_FAILED)?;
    let mut secret = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(secret, "{byte:02x}");
    }
    Ok(secret)
}
