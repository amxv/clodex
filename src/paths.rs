//! Where clodex keeps its files.
//!
//! - Config (settings and the relay device secret): `~/.config/clodex` on
//!   macOS and Linux (or `$XDG_CONFIG_HOME/clodex`), `%APPDATA%\clodex` on Windows.
//! - State (runtime file, logs, history database, background command output):
//!   `~/.local/state/clodex` on macOS and Linux (or `$XDG_STATE_HOME/clodex`),
//!   `%LOCALAPPDATA%\clodex` on Windows.
//!
//! `CLODEX_HOME` overrides both and puts them under `<CLODEX_HOME>/config` and
//! `<CLODEX_HOME>/state` (used by tests and for side-by-side installs).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
}

impl Paths {
    pub fn resolve() -> Result<Self> {
        if let Some(home) = std::env::var_os("CLODEX_HOME").filter(|v| !v.is_empty()) {
            let home = PathBuf::from(home);
            return Ok(Self::under(&home));
        }
        let home = home_dir().context("cannot determine the home directory")?;
        Ok(Self {
            config_dir: platform_config_dir(&home).join("clodex"),
            state_dir: platform_state_dir(&home).join("clodex"),
        })
    }

    /// Both directories under one root, as `CLODEX_HOME` does.
    pub fn under(root: &Path) -> Self {
        Self {
            config_dir: root.join("config"),
            state_dir: root.join("state"),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    /// The secret clodex uses to open its link to the relay (owner-only).
    pub fn relay_secret_file(&self) -> PathBuf {
        self.config_dir.join("relay.secret")
    }
    /// The Cloudflare Tunnel connector token of clodex 0.1.x; setup removes it.
    pub fn legacy_tunnel_token_file(&self) -> PathBuf {
        self.config_dir.join("tunnel.token")
    }
    pub fn runtime_file(&self) -> PathBuf {
        self.state_dir.join("runtime.json")
    }
    pub fn lock_file(&self) -> PathBuf {
        self.state_dir.join("daemon.lock")
    }
    pub fn daemon_log(&self) -> PathBuf {
        self.state_dir.join("daemon.log")
    }
    pub fn history_db(&self) -> PathBuf {
        self.state_dir.join("history.sqlite3")
    }
    pub fn liveboard_preferences(&self) -> PathBuf {
        self.state_dir.join("liveboard-preferences.json")
    }
    pub fn tasks_dir(&self) -> PathBuf {
        self.state_dir.join("tasks")
    }
    /// Automatic update state: last check, available release, last result.
    pub fn update_state_file(&self) -> PathBuf {
        self.state_dir.join("update.json")
    }
    /// Held by the one update that may run at a time.
    pub fn update_lock(&self) -> PathBuf {
        self.state_dir.join("update.lock")
    }
    pub fn update_log(&self) -> PathBuf {
        self.state_dir.join("update.log")
    }
    /// Downloads and unpacked releases waiting to be installed.
    pub fn update_dir(&self) -> PathBuf {
        self.state_dir.join("update")
    }

    pub fn ensure(&self) -> Result<()> {
        create_private_dir(&self.config_dir)?;
        create_private_dir(&self.state_dir)?;
        create_private_dir(&self.tasks_dir())?;
        Ok(())
    }
}

pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn platform_config_dir(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
    }
}

fn platform_state_dir(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("state"))
    }
}

/// `std::fs::canonicalize`, minus the `\\?\` prefix Windows canonical paths
/// carry: shells and people expect the plain form of a working directory.
pub fn canonical_path(path: &Path) -> std::io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    let text = path.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    })
}

/// Create a directory readable only by the current user (0700 on Unix; Windows
/// relies on the per-user profile ACLs of the parent).
pub fn create_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 700 {}", dir.display()))?;
    }
    Ok(())
}

/// Write a file that only the current user can read (0600 on Unix), replacing
/// any previous content.
pub fn write_private_file(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .with_context(|| format!("open {}", tmp.display()))?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}
