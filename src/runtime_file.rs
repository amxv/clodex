//! `runtime.json`: how the CLI finds the running clodex. Owner-only (0600),
//! because it holds the per-run control token.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::{Paths, write_private_file};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeFile {
    pub pid: u32,
    pub runtime_id: String,
    pub version: String,
    pub started_at: i64,
    pub expires_at: Option<i64>,
    pub start_dir: String,
    pub public_host: String,
    pub mcp_port: u16,
    pub liveboard_port: u16,
    /// Bearer token for the loopback control API (stop, status, Liveboard login).
    pub control_token: String,
}

impl RuntimeFile {
    pub fn read(paths: &Paths) -> Result<Option<Self>> {
        let file = paths.runtime_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => Ok(Some(
                serde_json::from_str(&text).with_context(|| format!("parse {}", file.display()))?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("read {}", file.display())),
        }
    }

    pub fn write(&self, paths: &Paths) -> Result<()> {
        write_private_file(
            &paths.runtime_file(),
            serde_json::to_string_pretty(self)?.as_bytes(),
        )
    }

    pub fn remove(paths: &Paths) {
        let _ = std::fs::remove_file(paths.runtime_file());
    }

    pub fn control_url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.liveboard_port)
    }
}
