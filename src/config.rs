//! `config.toml`: the non-secret settings `clodex setup` writes.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths::{Paths, write_private_file};

pub const DEFAULT_MCP_PORT: u16 = 8787;
pub const DEFAULT_LIVEBOARD_PORT: u16 = 47787;
pub const DEFAULT_RETENTION_DAYS: u32 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Public hostname claude.ai connects to, e.g. `clodex.example.com`.
    pub public_host: String,
    /// Cloudflare Zero Trust team domain, e.g. `myteam.cloudflareaccess.com`.
    pub team_domain: String,
    /// AUD tag of the Access application protecting `public_host`.
    pub access_aud: String,
    /// The one email address allowed to use clodex.
    pub allowed_email: String,
    pub account_id: String,
    pub tunnel_id: String,
    pub tunnel_name: String,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    #[serde(default = "default_liveboard_port")]
    pub liveboard_port: u16,
    #[serde(default = "default_retention_days")]
    pub history_retention_days: u32,
    /// Path to `cloudflared`; looked up on PATH when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflared: Option<String>,
}

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}
fn default_liveboard_port() -> u16 {
    DEFAULT_LIVEBOARD_PORT
}
fn default_retention_days() -> u32 {
    DEFAULT_RETENTION_DAYS
}

impl Config {
    pub fn mcp_url(&self) -> String {
        format!("https://{}/mcp", self.public_host)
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
        let config: Self =
            toml::from_str(&text).with_context(|| format!("parse {}", file.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        self.validate()?;
        let body = toml::to_string_pretty(self)?;
        let text = format!("# Written by `clodex setup`. No secrets live in this file.\n{body}");
        write_private_file(&paths.config_file(), text.as_bytes())
    }

    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("public_host", &self.public_host),
            ("team_domain", &self.team_domain),
            ("access_aud", &self.access_aud),
            ("allowed_email", &self.allowed_email),
        ] {
            if value.trim().is_empty() {
                bail!("config: {name} is empty");
            }
        }
        if self.mcp_port == self.liveboard_port {
            bail!("config: mcp_port and liveboard_port must differ");
        }
        if !self.allowed_email.contains('@') {
            bail!("config: allowed_email is not an email address");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Config {
        Config {
            public_host: "clodex.example.com".into(),
            team_domain: "team.cloudflareaccess.com".into(),
            access_aud: "aud".into(),
            allowed_email: "me@example.com".into(),
            account_id: "acct".into(),
            tunnel_id: "tid".into(),
            tunnel_name: "clodex".into(),
            mcp_port: DEFAULT_MCP_PORT,
            liveboard_port: DEFAULT_LIVEBOARD_PORT,
            history_retention_days: DEFAULT_RETENTION_DAYS,
            cloudflared: None,
        }
    }

    #[test]
    fn round_trips_and_defaults_ports() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        sample().save(&paths).unwrap();
        assert_eq!(Config::load(&paths).unwrap(), sample());

        let minimal = "public_host='h'\nteam_domain='t'\naccess_aud='a'\nallowed_email='e@x'\naccount_id='c'\ntunnel_id='i'\ntunnel_name='n'\n";
        let parsed: Config = toml::from_str(minimal).unwrap();
        assert_eq!(parsed.mcp_port, DEFAULT_MCP_PORT);
        assert_eq!(parsed.liveboard_port, DEFAULT_LIVEBOARD_PORT);
    }

    #[test]
    fn missing_config_points_at_setup() {
        let dir = tempfile::tempdir().unwrap();
        let err = Config::load(&Paths::under(dir.path())).unwrap_err();
        assert!(err.to_string().contains("clodex setup"));
    }
}
