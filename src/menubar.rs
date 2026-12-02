//! The macOS menu bar app (`Clodex.app`, built from `apps/menubar`). It is
//! installed next to the `clodex` binary and drives it.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

/// `Clodex.app` next to the running `clodex` binary.
pub fn app_path() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("locate the clodex binary")?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = exe
        .parent()
        .context("clodex binary has no parent directory")?;
    Ok(dir.join("Clodex.app"))
}

pub fn open() -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!(
            "the menu bar app is macOS only; use `clodex start`, `clodex status` and `clodex watch`"
        );
    }
    let app = app_path()?;
    if !app.is_dir() {
        bail!(
            "{} is not installed (reinstall clodex with install.sh)",
            app.display()
        );
    }
    let status = std::process::Command::new("/usr/bin/open")
        .arg(&app)
        .status()
        .context("open Clodex.app")?;
    if !status.success() {
        bail!("could not open {}", app.display());
    }
    Ok(())
}

/// Register the menu bar app as a login item and open it. Returns false when
/// the app is not installed next to clodex (e.g. a bare binary).
pub fn enable() -> Result<bool> {
    let app = app_path()?;
    if !app.is_dir() {
        return Ok(false);
    }
    let helper = app.join("Contents/MacOS/clodex-menubar");
    let status = std::process::Command::new(&helper)
        .arg("--register-login-item")
        .stdout(std::process::Stdio::null())
        .status()
        .with_context(|| format!("run {}", helper.display()))?;
    if !status.success() {
        bail!("Clodex.app could not add itself to login items");
    }
    open()?;
    Ok(true)
}
