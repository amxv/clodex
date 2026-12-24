//! The clodex relay: a small Cloudflare Worker (source in `relay/`, embedded
//! here) that `clodex setup` deploys into the user's own Cloudflare account.
//! claude.ai and Gemini connect to it; clodex connects out to it over a WebSocket.
//!
//! This module holds the embedded Worker source, the device secret and the
//! device API client (`/device/*` on the relay, authenticated with that
//! secret in the `Authorization` header, never in a URL).

pub mod frame;
pub mod link;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::paths::{Paths, write_private_file};

/// Must match `RELAY_PROTOCOL` in `relay/relay.js`.
pub const RELAY_PROTOCOL: u32 = 1;
/// The oldest relay link protocol this clodex still speaks. A deployed relay
/// only changes when the user runs `clodex setup` (it needs their Cloudflare
/// token), while clodex itself updates automatically, so a new release must
/// keep working with relays that older releases deployed. Raise this only
/// when that is impossible: automatic updates then hold back a release whose
/// range excludes the deployed relay and tell the user to run `clodex setup`.
pub const MIN_RELAY_PROTOCOL: u32 = 1;

pub fn speaks_relay_protocol(protocol: u32) -> bool {
    (MIN_RELAY_PROTOCOL..=RELAY_PROTOCOL).contains(&protocol)
}

/// What to tell the user about a deployed relay, if anything: `Err` when
/// this clodex cannot use it at all, `Ok(Some)` when it works but was
/// deployed from different relay code.
pub fn relay_notice(
    status: &RelayStatus,
    protocols: std::ops::RangeInclusive<u32>,
    local_build: &str,
) -> std::result::Result<Option<String>, String> {
    if !protocols.contains(&status.relay_protocol) {
        return Err(format!(
            "Your relay speaks link protocol {}, but this clodex needs {}..={}. Run `clodex setup` to update the relay; until then chat apps are told clodex is off.",
            status.relay_protocol,
            protocols.start(),
            protocols.end()
        ));
    }
    if !status.relay_build.is_empty() && status.relay_build != local_build {
        return Ok(Some(
            "Your relay was deployed by a different clodex version. It keeps working; run `clodex setup` when convenient to update it.".to_owned(),
        ));
    }
    Ok(None)
}

/// The Worker modules, uploaded as-is (plain JavaScript, no bundling).
pub const SOURCES: &[(&str, &str)] = &[
    ("worker.js", include_str!("../../relay/worker.js")),
    ("relay.js", include_str!("../../relay/relay.js")),
    ("oauth.js", include_str!("../../relay/oauth.js")),
    ("upload.js", include_str!("../../relay/upload.js")),
    ("common.js", include_str!("../../relay/common.js")),
];
pub const MAIN_MODULE: &str = "worker.js";

const USER_AGENT: &str = concat!("clodex/", env!("CARGO_PKG_VERSION"));

/// Identifies the embedded Worker source; the relay reports the build it runs.
pub fn build_id() -> String {
    let mut hash = Sha256::new();
    for (name, source) in SOURCES {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(source.as_bytes());
        hash.update([0]);
    }
    let digest = hash.finalize();
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// The device secret, if setup has created one.
pub fn load_secret(paths: &Paths) -> Result<Option<String>> {
    match std::fs::read_to_string(paths.relay_secret_file()) {
        Ok(text) if !text.trim().is_empty() => Ok(Some(text.trim().to_owned())),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", paths.relay_secret_file().display())),
    }
}

pub fn require_secret(paths: &Paths) -> Result<String> {
    load_secret(paths)?.with_context(|| {
        format!(
            "the relay secret is missing ({}). Run `clodex setup` again.",
            paths.relay_secret_file().display()
        )
    })
}

/// The existing device secret, or a new random one saved owner-only.
pub fn ensure_secret(paths: &Paths) -> Result<String> {
    if let Some(secret) = load_secret(paths)? {
        return Ok(secret);
    }
    let secret = crate::recorder::new_secret();
    write_private_file(&paths.relay_secret_file(), secret.as_bytes())?;
    Ok(secret)
}

#[derive(Debug, Clone, Deserialize)]
pub struct RelayStatus {
    pub relay_protocol: u32,
    #[serde(default)]
    pub relay_build: String,
    pub connected: bool,
    /// claude.ai and Gemini connections (live refresh-token grants).
    pub connections: u64,
    pub snapshot_version: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PairingCode {
    pub code: String,
    pub expires_in: u64,
}

/// Client for the relay's device API.
pub struct DeviceApi {
    http: reqwest::Client,
    base: String,
    secret: String,
}

impl DeviceApi {
    pub fn new(relay_url: &str, secret: String) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .user_agent(USER_AGENT)
                .build()?,
            base: relay_url.trim_end_matches('/').to_owned(),
            secret,
        })
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        what: &str,
    ) -> Result<reqwest::Response> {
        let response = request
            .bearer_auth(&self.secret)
            .send()
            .await
            .with_context(|| format!("reach the relay at {} ({what})", self.base))?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            bail!(
                "the relay at {} did not accept this computer's secret. Run `clodex setup` again.",
                self.base
            );
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            bail!(
                "no clodex relay answered at {} (HTTP 404). Run `clodex setup` again.",
                self.base
            );
        }
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            bail!(
                "the relay refused {what} (HTTP {status}): {}",
                text.chars().take(200).collect::<String>()
            );
        }
        Ok(response)
    }

    pub async fn status(&self) -> Result<RelayStatus> {
        let response = self
            .send(
                self.http.get(format!("{}/device/status", self.base)),
                "status",
            )
            .await?;
        response.json().await.context("parse the relay status")
    }

    pub async fn pair(&self) -> Result<PairingCode> {
        let response = self
            .send(
                self.http.post(format!("{}/device/pair", self.base)),
                "a pairing code",
            )
            .await?;
        response.json().await.context("parse the pairing code")
    }

    pub async fn upload_snapshot(&self, snapshot: &Value) -> Result<()> {
        self.send(
            self.http
                .post(format!("{}/device/snapshot", self.base))
                .json(snapshot),
            "the tool list",
        )
        .await?;
        Ok(())
    }

    /// Where the sandbox sends the file of the link with this token.
    pub fn upload_url(&self, token: &str) -> String {
        format!("{}/upload/{token}", self.base)
    }

    /// Register a ReceiveFile link: the relay accepts one file of `size`
    /// bytes from whoever holds the token that hashes to `id`.
    pub async fn register_upload(&self, id: &str, size: u64, ttl: Duration) -> Result<()> {
        let status = self
            .http
            .post(format!("{}/device/upload", self.base))
            .bearer_auth(&self.secret)
            .json(&json!({ "id": id, "size": size, "ttl_ms": ttl.as_millis() as u64 }))
            .send()
            .await
            .with_context(|| format!("reach the relay at {}", self.base))?
            .status();
        match status {
            _ if status.is_success() => Ok(()),
            reqwest::StatusCode::NOT_FOUND => bail!(
                "the user's relay was deployed by an older clodex version, which cannot receive files. Ask the user to run `clodex setup` once to update it."
            ),
            reqwest::StatusCode::UNAUTHORIZED => bail!(
                "the relay did not accept this computer's secret. Ask the user to run `clodex setup` again."
            ),
            _ => bail!("the relay refused it (HTTP {status})"),
        }
    }

    /// Collect the file that is arriving for a link. The transfer may take as
    /// long as it needs, but not stall for a minute.
    pub async fn open_upload(&self, id: &str) -> Result<reqwest::Response> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .user_agent(USER_AGENT)
            .build()?;
        let response = http
            .get(format!("{}/device/upload/{id}", self.base))
            .bearer_auth(&self.secret)
            .send()
            .await
            .context("reach the relay")?;
        if !response.status().is_success() {
            bail!("the relay answered HTTP {}", response.status());
        }
        Ok(response)
    }

    /// Tell the relay, and through it the sender, how an upload ended.
    pub async fn finish_upload(&self, id: &str, status: u16, message: &str) -> Result<()> {
        self.send(
            self.http
                .post(format!("{}/device/upload/{id}", self.base))
                .json(&json!({ "status": status, "message": message })),
            "an upload's outcome",
        )
        .await?;
        Ok(())
    }

    /// Disconnect every claude.ai and Gemini connection; returns how many there were.
    pub async fn revoke_all(&self) -> Result<u64> {
        let response = self
            .send(
                self.http.post(format!("{}/device/revoke", self.base)),
                "disconnect",
            )
            .await?;
        let body: Value = response.json().await.context("parse the relay reply")?;
        Ok(body["revoked"].as_u64().unwrap_or(0))
    }
}

/// The WebSocket address of the device link for a relay URL.
pub fn connect_url(relay_url: &str) -> String {
    let base = relay_url.trim_end_matches('/');
    let ws = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_owned()
    };
    format!("{ws}/device/connect")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_sources_agree_with_rust() {
        let relay = SOURCES.iter().find(|(n, _)| *n == "relay.js").unwrap().1;
        assert!(
            relay.contains(&format!("export const RELAY_PROTOCOL = {RELAY_PROTOCOL};")),
            "RELAY_PROTOCOL differs between relay.js and Rust"
        );
        let main = SOURCES.iter().find(|(n, _)| *n == MAIN_MODULE).unwrap().1;
        for (name, _) in SOURCES.iter().filter(|(n, _)| *n != MAIN_MODULE) {
            let imported = SOURCES
                .iter()
                .any(|(_, src)| src.contains(&format!("\"./{name}\"")));
            assert!(imported, "{name} is embedded but never imported");
        }
        assert!(main.contains("export { Relay }"));
        assert_eq!(build_id().len(), 16);
    }

    #[test]
    fn relay_notices() {
        let status = |protocol, build: &str| RelayStatus {
            relay_protocol: protocol,
            relay_build: build.to_owned(),
            connected: false,
            connections: 0,
            snapshot_version: None,
        };
        assert_eq!(relay_notice(&status(1, "abc"), 1..=1, "abc"), Ok(None));
        // Builds that predate the build id say nothing.
        assert_eq!(relay_notice(&status(1, ""), 1..=1, "abc"), Ok(None));
        assert!(
            relay_notice(&status(1, "old"), 1..=1, "abc")
                .unwrap()
                .unwrap()
                .contains("clodex setup")
        );
        let err = relay_notice(&status(1, "old"), 2..=3, "abc").unwrap_err();
        assert!(
            err.contains("protocol 1") && err.contains("clodex setup"),
            "{err}"
        );
        assert!(speaks_relay_protocol(RELAY_PROTOCOL));
        assert!(!speaks_relay_protocol(RELAY_PROTOCOL + 1));
    }

    #[test]
    fn connect_urls() {
        assert_eq!(
            connect_url("https://r.me.workers.dev"),
            "wss://r.me.workers.dev/device/connect"
        );
        assert_eq!(
            connect_url("http://127.0.0.1:9000/"),
            "ws://127.0.0.1:9000/device/connect"
        );
    }

    #[test]
    fn secret_is_created_once_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        assert!(load_secret(&paths).unwrap().is_none());
        assert!(require_secret(&paths).is_err());
        let first = ensure_secret(&paths).unwrap();
        assert_eq!(ensure_secret(&paths).unwrap(), first);
        assert_eq!(require_secret(&paths).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(paths.relay_secret_file())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
