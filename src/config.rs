//! `config.toml`: the non-secret settings `clodex setup` writes. The device
//! secret that authenticates clodex to its relay lives next to it in
//! `relay.secret` (owner-only), never in this file.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths::{Paths, write_private_file};

pub const DEFAULT_LIVEBOARD_PORT: u16 = 47787;
pub const DEFAULT_RETENTION_DAYS: u32 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The relay Worker's address, e.g. `https://clodex-1a2b3c4d.you.workers.dev`.
    pub relay_url: String,
    /// Cloudflare account that runs the relay.
    pub account_id: String,
    /// Name of the relay Worker in that account.
    pub worker_name: String,
    #[serde(default = "default_liveboard_port")]
    pub liveboard_port: u16,
    #[serde(default = "default_retention_days")]
    pub history_retention_days: u32,
}

fn default_liveboard_port() -> u16 {
    DEFAULT_LIVEBOARD_PORT
}
fn default_retention_days() -> u32 {
    DEFAULT_RETENTION_DAYS
}

/// The parts of an older (0.1.x, Cloudflare Tunnel) config worth keeping.
#[derive(Debug, Default, Deserialize)]
pub struct LegacyConfig {
    pub public_host: Option<String>,
    pub liveboard_port: Option<u16>,
    pub history_retention_days: Option<u32>,
}

impl Config {
    /// The URL to add as a custom connector in claude.ai.
    pub fn mcp_url(&self) -> String {
        format!("{}/mcp", self.relay_url)
    }

    pub fn load(paths: &Paths) -> Result<Self> {
        let file = paths.config_file();
        if !file.exists() {
            bail!(
                "clodex is not set up yet ({} is missing). Run `clodex setup` first.",
                file.display()
            );
        }
        Self::load_from(&file)
    }

    pub fn load_from(file: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
        if !text.contains("relay_url") && text.contains("public_host") {
            bail!(
                "{} is from an older clodex that used a Cloudflare Tunnel. Run `clodex setup` to move to the clodex relay.",
                file.display()
            );
        }
        let config: Self =
            toml::from_str(&text).with_context(|| format!("parse {}", file.display()))?;
        config.validate()?;
        Ok(config)
    }

    /// Settings from a 0.1.x config, if that is what `config.toml` holds.
    pub fn load_legacy(paths: &Paths) -> Option<LegacyConfig> {
        let text = std::fs::read_to_string(paths.config_file()).ok()?;
        if text.contains("relay_url") {
            return None;
        }
        toml::from_str(&text).ok()
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        self.validate()?;
        let body = toml::to_string_pretty(self)?;
        let text = format!("# Written by `clodex setup`. No secrets live in this file.\n{body}");
        write_private_file(&paths.config_file(), text.as_bytes())
    }

    pub fn validate(&self) -> Result<()> {
        let url = self.relay_url.trim_end_matches('/');
        let loopback = url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:");
        if !(url.starts_with("https://") || loopback) || url != self.relay_url {
            bail!(
                "config: relay_url must be an https:// address without a trailing slash, got {:?}",
                self.relay_url
            );
        }
        for (name, value) in [
            ("account_id", &self.account_id),
            ("worker_name", &self.worker_name),
        ] {
            if value.trim().is_empty() {
                bail!("config: {name} is empty");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Config {
        Config {
            relay_url: "https://clodex-1a2b3c4d.me.workers.dev".into(),
            account_id: "acct".into(),
            worker_name: "clodex-1a2b3c4d".into(),
            liveboard_port: DEFAULT_LIVEBOARD_PORT,
            history_retention_days: DEFAULT_RETENTION_DAYS,
        }
    }

    #[test]
    fn round_trips_and_defaults_ports() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        sample().save(&paths).unwrap();
        assert_eq!(Config::load(&paths).unwrap(), sample());
        assert_eq!(
            sample().mcp_url(),
            "https://clodex-1a2b3c4d.me.workers.dev/mcp"
        );

        let minimal =
            "relay_url='https://r.example.workers.dev'\naccount_id='c'\nworker_name='n'\n";
        let parsed: Config = toml::from_str(minimal).unwrap();
        assert_eq!(parsed.liveboard_port, DEFAULT_LIVEBOARD_PORT);
        assert_eq!(parsed.history_retention_days, DEFAULT_RETENTION_DAYS);
    }

    #[test]
    fn rejects_plain_http_and_trailing_slash() {
        let mut c = sample();
        c.relay_url = "http://evil.example".into();
        assert!(c.validate().is_err());
        c.relay_url = "https://r.example.workers.dev/".into();
        assert!(c.validate().is_err());
        c.relay_url = "http://127.0.0.1:9999".into();
        assert!(c.validate().is_ok());
    }

    #[test]
    fn missing_config_points_at_setup() {
        let dir = tempfile::tempdir().unwrap();
        let err = Config::load(&Paths::under(dir.path())).unwrap_err();
        assert!(err.to_string().contains("clodex setup"));
    }

    #[test]
    fn tunnel_era_config_points_at_setup_and_keeps_settings() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        std::fs::write(
            paths.config_file(),
            "public_host = 'clodex.example.com'\nteam_domain = 't'\naccess_aud = 'a'\nallowed_email = 'e@x'\naccount_id = 'c'\ntunnel_id = 'i'\ntunnel_name = 'n'\nmcp_port = 8787\nliveboard_port = 40000\nhistory_retention_days = 90\n",
        )
        .unwrap();
        let err = Config::load(&paths).unwrap_err().to_string();
        assert!(err.contains("clodex setup"), "{err}");
        let legacy = Config::load_legacy(&paths).unwrap();
        assert_eq!(legacy.public_host.as_deref(), Some("clodex.example.com"));
        assert_eq!(legacy.liveboard_port, Some(40000));
        assert_eq!(legacy.history_retention_days, Some(90));
    }
}
