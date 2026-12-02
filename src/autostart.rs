//! Login preferences shared with the macOS menu bar app (`login.json` in the
//! config directory): the folder the menu's Start uses, whether the menu
//! bar app starts clodex when it launches at login (off by default), and
//! whether clodex updates itself (on by default).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths::{Paths, write_private_file};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginPreferences {
    /// Folder the menu bar's Start uses (default: home).
    pub start_folder: Option<String>,
    /// Start clodex when the menu bar app launches at login.
    #[serde(default)]
    pub launch_tunnel_at_login: bool,
    /// Check for and install new releases once a day (see `update`).
    #[serde(default = "default_true")]
    pub automatic_updates: bool,
}

fn default_true() -> bool {
    true
}

impl Default for LoginPreferences {
    fn default() -> Self {
        Self {
            start_folder: None,
            launch_tunnel_at_login: false,
            automatic_updates: true,
        }
    }
}

fn file(paths: &Paths) -> PathBuf {
    paths.config_dir.join("login.json")
}

pub fn load(paths: &Paths) -> Result<LoginPreferences> {
    match std::fs::read(file(paths)) {
        Ok(raw) => serde_json::from_slice(&raw).context("parse login.json"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LoginPreferences::default()),
        Err(e) => Err(e).context("read login.json"),
    }
}

pub fn save(paths: &Paths, prefs: &LoginPreferences) -> Result<()> {
    paths.ensure()?;
    write_private_file(
        &file(paths),
        serde_json::to_string_pretty(prefs)?.as_bytes(),
    )
}

fn canonical_dir(path: &Path) -> Result<String> {
    let dir = std::fs::canonicalize(path).with_context(|| format!("{}", path.display()))?;
    if !dir.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    Ok(dir.to_string_lossy().into_owned())
}

pub fn set_folder(paths: &Paths, folder: &Path) -> Result<LoginPreferences> {
    let mut prefs = load(paths)?;
    prefs.start_folder = Some(canonical_dir(folder)?);
    save(paths, &prefs)?;
    Ok(prefs)
}

pub fn set_automatic_updates(paths: &Paths, enabled: bool) -> Result<LoginPreferences> {
    let mut prefs = load(paths)?;
    prefs.automatic_updates = enabled;
    save(paths, &prefs)?;
    Ok(prefs)
}

pub fn set_enabled(
    paths: &Paths,
    enabled: bool,
    folder: Option<&Path>,
) -> Result<LoginPreferences> {
    let mut prefs = load(paths)?;
    if let Some(folder) = folder {
        prefs.start_folder = Some(canonical_dir(folder)?);
    }
    if enabled && prefs.start_folder.is_none() {
        let home = crate::paths::home_dir().context("no home directory")?;
        prefs.start_folder = Some(canonical_dir(&home)?);
    }
    prefs.launch_tunnel_at_login = enabled;
    save(paths, &prefs)?;
    Ok(prefs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_validates_folders() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        assert_eq!(load(&paths).unwrap(), LoginPreferences::default());
        let prefs = set_enabled(&paths, true, Some(dir.path())).unwrap();
        assert!(prefs.launch_tunnel_at_login);
        assert_eq!(
            prefs.start_folder.as_deref(),
            Some(std::fs::canonicalize(dir.path()).unwrap().to_str().unwrap())
        );
        assert!(set_folder(&paths, &dir.path().join("missing")).is_err());
        let off = set_enabled(&paths, false, None).unwrap();
        assert!(!off.launch_tunnel_at_login);
        assert_eq!(load(&paths).unwrap(), off);
    }

    #[test]
    fn automatic_updates_default_on_and_opt_out_sticks() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        assert!(load(&paths).unwrap().automatic_updates);
        // A login.json written before automatic updates existed.
        paths.ensure().unwrap();
        std::fs::write(
            paths.config_dir.join("login.json"),
            r#"{"start_folder":null,"launch_tunnel_at_login":true}"#,
        )
        .unwrap();
        assert!(load(&paths).unwrap().automatic_updates);
        assert!(
            !set_automatic_updates(&paths, false)
                .unwrap()
                .automatic_updates
        );
        let prefs = set_enabled(&paths, false, None).unwrap();
        assert!(!prefs.automatic_updates, "other settings keep the opt-out");
        assert!(
            set_automatic_updates(&paths, true)
                .unwrap()
                .automatic_updates
        );
    }
}
