//! Putting a checked release in place, the way the install scripts do: on
//! macOS `Clodex.app` with the CLI inside it (reopened if it was running; see
//! `layout`), elsewhere the `clodex` binary.
//!
//! Files are swapped by rename, never overwritten in place: on macOS and
//! Linux a new file is renamed over the old one (running processes keep the
//! old file); on Windows, where a running .exe cannot be replaced, the old
//! one is first renamed aside (Windows allows that) and removed on a later run.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::binary_name;
use super::release::Staged;
use crate::layout;

/// The directory the running `clodex` was installed in.
pub fn install_dir() -> Result<PathBuf> {
    let exe = current_exe()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    Ok(exe
        .parent()
        .context("the clodex binary has no parent directory")?
        .to_path_buf())
}

/// `std::env::current_exe`, without the " (deleted)" Linux appends once the
/// file was replaced under a running process.
pub fn current_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("locate the clodex binary")?;
    let text = exe.to_string_lossy();
    Ok(match text.strip_suffix(" (deleted)") {
        Some(path) => PathBuf::from(path),
        None => exe,
    })
}

pub(crate) fn unique() -> String {
    format!("{}-{}", std::process::id(), crate::duration::now_ms())
}

/// Remove what earlier updates left behind (best effort; a Windows .exe
/// that is still running stays until next time). Call with the update lock
/// held.
pub fn clean_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let leftover = [
            ".clodex-old-",
            ".clodex-new-",
            ".Clodex.app-old-",
            ".Clodex.app-new-",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix));
        if leftover {
            let path = entry.path();
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

/// Install `staged` over the `clodex` in `dir`. If it cannot be replaced,
/// nothing changes. A release with `Clodex.app` replaces the whole app, and
/// moves an install that still has a standalone CLI.
pub fn install(staged: &Staged, dir: &Path) -> Result<()> {
    let exe = dir.join(binary_name());
    let Some(source) = &staged.app else {
        if layout::bundle_of(&exe).is_some() {
            bail!("the release archive has no Clodex.app");
        }
        return replace_binary(&staged.binary, &exe);
    };
    layout::verify(source)?;
    match layout::bundle_of(&exe) {
        Some(app) => replace_app(source, &app),
        None => {
            layout::install_app(source, &exe)?.reopen_menubar();
            Ok(())
        }
    }
}

fn replace_binary(source: &Path, dest: &Path) -> Result<()> {
    let dir = dest.parent().context("install path has no parent")?;
    let fresh = dir.join(format!(".clodex-new-{}", unique()));
    std::fs::copy(source, &fresh)
        .with_context(|| format!("copy the new binary to {}", fresh.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755))?;
    }
    let result = swap_into_place(&fresh, dest);
    if result.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    result
}

#[cfg(not(windows))]
fn swap_into_place(fresh: &Path, dest: &Path) -> Result<()> {
    std::fs::rename(fresh, dest).with_context(|| format!("replace {}", dest.display()))
}

#[cfg(windows)]
fn swap_into_place(fresh: &Path, dest: &Path) -> Result<()> {
    let dir = dest.parent().context("install path has no parent")?;
    let aside = dir.join(format!(".clodex-old-{}.exe", unique()));
    let had_old = dest.exists();
    if had_old {
        std::fs::rename(dest, &aside)
            .with_context(|| format!("move the running {} aside", dest.display()))?;
    }
    if let Err(e) = std::fs::rename(fresh, dest) {
        if had_old {
            let _ = std::fs::rename(&aside, dest);
        }
        return Err(e).with_context(|| format!("put the new {} in place", dest.display()));
    }
    // Fails while the old one still runs (this updater); removed next time.
    let _ = std::fs::remove_file(&aside);
    Ok(())
}

fn replace_app(source: &Path, dest: &Path) -> Result<()> {
    let running = menubar_pids(dest);
    if let Some(aside) = swap_app(source, dest)? {
        let _ = std::fs::remove_dir_all(&aside);
    }
    relaunch_menubar(&running, dest);
    Ok(())
}

/// Put a copy of the app at `source` at `dest`. Returns where the app that was
/// there is now, for the caller to put back or remove.
pub(crate) fn swap_app(source: &Path, dest: &Path) -> Result<Option<PathBuf>> {
    let dir = dest.parent().context("install path has no parent")?;
    let fresh = dir.join(format!(".Clodex.app-new-{}", unique()));
    if let Err(e) = copy_dir(source, &fresh) {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(e);
    }
    let aside = dir.join(format!(".Clodex.app-old-{}", unique()));
    let had_old = dest.exists();
    if had_old {
        std::fs::rename(dest, &aside)?;
    }
    if let Err(e) = std::fs::rename(&fresh, dest) {
        if had_old {
            let _ = std::fs::rename(&aside, dest);
        }
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(e).context("put the new Clodex.app in place");
    }
    Ok(had_old.then_some(aside))
}

/// Copy a directory tree (an app bundle) with `cp -R`, as install.sh does.
fn copy_dir(source: &Path, dest: &Path) -> Result<()> {
    let status = std::process::Command::new("cp")
        .arg("-R")
        .arg(source)
        .arg(dest)
        .status()
        .context("run cp")?;
    if !status.success() {
        bail!("could not copy {}", source.display());
    }
    Ok(())
}

/// The menu bar processes running from this exact app bundle (never another
/// install's).
pub(crate) fn menubar_pids(app: &Path) -> Vec<i32> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let executable = app.join("Contents/MacOS/clodex-menubar");
    let Ok(output) = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(format!("^{}", executable.display()))
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

/// Quit the menu bar processes `pids` and open `app` instead, if there are any.
#[cfg(unix)]
pub(crate) fn relaunch_menubar(pids: &[i32], app: &Path) {
    if pids.is_empty() {
        return;
    }
    for pid in pids {
        // SAFETY: kill(2) with a pid pgrep just reported.
        unsafe {
            libc::kill(*pid, libc::SIGTERM);
        }
    }
    layout::wait_for_exit(pids);
    // -n: a fresh instance from the new bundle, not the old process.
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("-n")
        .arg(app)
        .status();
}

#[cfg(not(unix))]
pub(crate) fn relaunch_menubar(_pids: &[i32], _app: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use semver::Version;

    fn staged(dir: &Path, body: &str) -> Staged {
        let binary = dir.join(binary_name());
        std::fs::write(&binary, body).unwrap();
        Staged {
            version: Version::new(9, 9, 9),
            binary,
            app: None,
            compat: super::super::release::Compat::local(),
        }
    }

    #[test]
    fn swaps_the_binary_and_cleans_up() {
        let src = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let dest = bin.path().join(binary_name());
        std::fs::write(&dest, "old").unwrap();
        install(&staged(src.path(), "new"), bin.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        clean_leftovers(bin.path());
        let names: Vec<_> = std::fs::read_dir(bin.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![binary_name().to_owned()]);
    }

    #[test]
    fn a_failed_swap_leaves_the_old_binary() {
        let src = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let dest = bin.path().join(binary_name());
        std::fs::write(&dest, "old").unwrap();
        let mut bad = staged(src.path(), "new");
        bad.binary = src.path().join("missing");
        assert!(install(&bad, bin.path()).is_err());
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "old");
    }

    #[test]
    fn replaces_the_app_bundle() {
        let src = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let app = src.path().join("Clodex.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(app.join("Contents/Info.plist"), "new").unwrap();
        let old = bin.path().join("Clodex.app/Contents");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("Info.plist"), "old").unwrap();
        std::fs::write(old.join("stale"), "x").unwrap();
        if cfg!(windows) {
            return; // no app bundles (or cp) on Windows
        }
        replace_app(&app, &bin.path().join("Clodex.app")).unwrap();
        assert_eq!(
            std::fs::read_to_string(old.join("Info.plist")).unwrap(),
            "new"
        );
        assert!(!old.join("stale").exists());
        assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 1);
    }

    #[test]
    fn an_app_without_the_release_signature_changes_nothing() {
        let src = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let dest = bin.path().join(binary_name());
        std::fs::write(&dest, "old").unwrap();
        let mut s = staged(src.path(), "new");
        let app = src.path().join("Clodex.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        s.app = Some(app);
        assert!(install(&s, bin.path()).is_err());
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "old");
        assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 1);
    }
}
