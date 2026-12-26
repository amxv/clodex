//! Where clodex lives on macOS: the CLI is inside `Clodex.app`, the app is in
//! `~/Applications`, and the `clodex` command is a link to it, so both are
//! always replaced together.
//!
//! Releases before 0.5.1 kept the two side by side, usually in
//! `~/.local/bin`, and their updater still installs a new release that way.
//! [`adopt`] finishes the move the next time clodex starts or its menu bar
//! app looks for updates. It never runs under a running runtime: macOS checks
//! the file a process was started from when it asks for folder access.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::update::install;

pub const APP: &str = "Clodex.app";
const CLI: &str = "Contents/Helpers/clodex";
const HELPER: &str = "Contents/MacOS/clodex-menubar";
const APP_ID: &str = "xyz.ashray.clodex.menubar";
const CLI_ID: &str = "xyz.ashray.clodex.cli";
/// SHA-1 of apps/menubar/signing/release.pem. It never changes: macOS ties
/// permissions to it.
const CERTIFICATE: &str = "2587f9ca8ce882159e991a4d959ab15264a5b560";

/// The `Clodex.app` that contains `exe`.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let app = exe.ancestors().nth(3)?;
    (app.file_name()? == APP && exe == app.join(CLI)).then(|| app.to_path_buf())
}

/// The standalone CLI of an install from before 0.5.1, given any of its
/// programs.
fn legacy_cli(exe: &Path) -> Option<PathBuf> {
    let Some(app) = bundle_of(exe) else {
        return Some(exe.to_path_buf());
    };
    let beside = app.parent()?.join("clodex");
    std::fs::symlink_metadata(&beside)
        .is_ok_and(|m| m.is_file())
        .then_some(beside)
}

/// The menu bar app that belongs to `exe` (symlinks resolved).
pub fn app_for(exe: &Path) -> Option<PathBuf> {
    bundle_of(exe).or_else(|| Some(exe.parent()?.join(APP)))
}

/// An install that just moved to `~/Applications`.
#[derive(Debug)]
pub struct Moved {
    pub app: PathBuf,
    /// Menu bar processes still running from the old place.
    menubar: Vec<i32>,
}

impl Moved {
    pub fn cli(&self) -> PathBuf {
        self.app.join(CLI)
    }

    /// Reopen a running menu bar app from the new place. Call it last: the
    /// menu bar app may be what started this process.
    pub fn reopen_menubar(&self) {
        install::relaunch_menubar(&self.menubar, &self.app);
    }
}

/// Finish the move of an install from before 0.5.1. Returns `None` when there
/// is nothing to move: a finished install, a development build, or no menu
/// bar app. Only call it while no runtime runs.
pub fn adopt() -> Result<Option<Moved>> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let exe = install::current_exe()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let Some(old) = legacy_cli(&exe) else {
        return Ok(None);
    };
    let beside = old.with_file_name(APP);
    if !beside.is_dir()
        || app_version(&beside).as_deref() != Some(env!("CARGO_PKG_VERSION"))
        || verify(&beside).is_err()
    {
        return Ok(None);
    }
    install_app(&beside, &old).map(Some)
}

/// [`adopt`], for callers whose own work matters more than the move.
pub fn adopt_or_warn() -> Option<Moved> {
    adopt().unwrap_or_else(|e| {
        eprintln!("clodex: could not move to ~/Applications yet: {e:#}");
        None
    })
}

/// Put the app at `source` in `~/Applications` and turn the standalone CLI at
/// `old` into a link to the CLI inside it. A failure leaves `old` as it was.
pub fn install_app(source: &Path, old: &Path) -> Result<Moved> {
    let home = crate::paths::home_dir().context("no home directory")?;
    install_app_in(&home, source, old)
}

fn install_app_in(home: &Path, source: &Path, old: &Path) -> Result<Moved> {
    let applications = home.join("Applications");
    std::fs::create_dir_all(&applications)?;
    let app = applications.join(APP);
    if let Ok(meta) = std::fs::symlink_metadata(&app)
        && (!meta.is_dir() || plist_value(&app, "CFBundleIdentifier").as_deref() != Some(APP_ID))
    {
        bail!("{} is something else; move it away first", app.display());
    }
    let beside = old.with_file_name(APP);
    let menubar = install::menubar_pids(&beside);
    let at_login = helper(&beside, "--login-item-status").is_ok_and(|s| s == "enabled");

    let aside = install::swap_app(source, &app)?;
    if let Err(e) = link(&app.join(CLI), old) {
        let _ = std::fs::remove_dir_all(&app);
        if let Some(aside) = &aside {
            let _ = std::fs::rename(aside, &app);
        }
        return Err(e);
    }
    if let Some(aside) = aside {
        let _ = std::fs::remove_dir_all(aside);
    }
    // A command that links to the old CLI should not depend on it any more.
    let command = home.join(".local/bin/clodex");
    if std::fs::read_link(&command).is_ok_and(|to| to == old) {
        let _ = link(&app.join(CLI), &command);
    }
    if at_login {
        // macOS ties a login item to the place of its app.
        let _ = helper(&beside, "--unregister-login-item");
        if let Err(e) = helper(&app, "--register-login-item") {
            eprintln!(
                "clodex: the menu bar no longer opens at login ({e:#}); turn it on again in its menu"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&beside);
    Ok(Moved { app, menubar })
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) -> Result<()> {
    let fresh = at.with_file_name(format!(".clodex-new-{}", install::unique()));
    std::os::unix::fs::symlink(to, &fresh)
        .and_then(|()| std::fs::rename(&fresh, at))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&fresh);
        })
        .with_context(|| format!("link {}", at.display()))
}

#[cfg(not(unix))]
fn link(_to: &Path, _at: &Path) -> Result<()> {
    bail!("macOS only")
}

fn helper(app: &Path, argument: &str) -> Result<String> {
    run(Command::new(app.join(HELPER)).arg(argument))
}

fn plist_value(app: &Path, key: &str) -> Option<String> {
    run(Command::new("/usr/bin/plutil")
        .args(["-extract", key, "raw"])
        .arg(app.join("Contents/Info.plist")))
    .ok()
}

fn app_version(app: &Path) -> Option<String> {
    plist_value(app, "ClodexVersion")
}

/// Accept only an app, and the CLI inside it, that clodex's release
/// certificate signed.
pub fn verify(app: &Path) -> Result<()> {
    let signed =
        |id: &str| format!("-R=identifier \"{id}\" and certificate leaf = H\"{CERTIFICATE}\"");
    let codesign = || {
        let mut command = Command::new("/usr/bin/codesign");
        command.args(["--verify", "--strict"]);
        command
    };
    run(codesign().arg("--deep").arg(app))
        .and_then(|_| run(codesign().arg(signed(APP_ID)).arg(app)))
        .and_then(|_| run(codesign().arg(signed(CLI_ID)).arg(app.join(CLI))))
        .context("Clodex.app is not signed with clodex's release certificate")?;
    Ok(())
}

fn run(command: &mut Command) -> Result<String> {
    let output = command.stdin(Stdio::null()).output()?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Wait up to five seconds for `pids` to exit.
#[cfg(unix)]
pub(crate) fn wait_for_exit(pids: &[i32]) {
    for _ in 0..50 {
        // SAFETY: signal 0 only asks whether the process exists.
        if pids.iter().all(|pid| unsafe { libc::kill(*pid, 0) } != 0) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_app_and_the_old_cli() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join(APP);
        let inside = app.join(CLI);
        assert_eq!(bundle_of(&inside).as_deref(), Some(app.as_path()));
        assert_eq!(app_for(&inside).as_deref(), Some(app.as_path()));
        let old = dir.path().join("clodex");
        assert_eq!(bundle_of(&old), None);
        assert_eq!(app_for(&old).as_deref(), Some(app.as_path()));
        assert_eq!(legacy_cli(&old).as_deref(), Some(old.as_path()));
        assert_eq!(legacy_cli(&inside), None, "a finished install");
        std::fs::write(&old, "standalone").unwrap();
        assert_eq!(legacy_cli(&inside).as_deref(), Some(old.as_path()));
    }

    /// An app whose menu bar program is a script that logs what it is asked.
    #[cfg(unix)]
    fn scripted_app(dir: &Path, name: &str, login_item: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let app = dir.join(APP);
        for (file, text) in [
            (
                HELPER,
                format!(
                    "#!/bin/sh\necho {name} $1 >>'{}/log'\necho {login_item}\n",
                    dir.parent().unwrap().display()
                ),
            ),
            (CLI, format!("{name} cli")),
        ] {
            let path = app.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        app
    }

    #[cfg(unix)]
    #[test]
    fn moves_an_old_install_with_its_login_item() {
        for (state, expected) in [
            (
                "enabled",
                "new --login-item-status\nnew --unregister-login-item\nnew --register-login-item\n",
            ),
            ("disabled", "new --login-item-status\n"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let bin = root.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let old = bin.join("clodex");
            std::fs::write(&old, "standalone").unwrap();
            // What the old updater leaves: the new app beside the new CLI.
            let beside = scripted_app(&bin, "new", state);
            // The scripts log to the folder above their app's folder.
            let home = root.path().join("home");
            let command = home.join(".local/bin/clodex");
            std::fs::create_dir_all(command.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&old, &command).unwrap();

            let moved = install_app_in(&home, &beside, &old).unwrap();
            assert_eq!(moved.app, home.join("Applications").join(APP));
            assert_eq!(std::fs::read_link(&old).unwrap(), moved.cli());
            assert_eq!(std::fs::read_link(&command).unwrap(), moved.cli());
            assert_eq!(std::fs::read_to_string(&old).unwrap(), "new cli");
            assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1);
            assert_eq!(
                std::fs::read_dir(home.join("Applications"))
                    .unwrap()
                    .count(),
                1
            );
            let log = std::fs::read_to_string(root.path().join("log")).unwrap();
            assert_eq!(log, expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn never_replaces_another_app() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let old = bin.join("clodex");
        std::fs::write(&old, "standalone").unwrap();
        let beside = scripted_app(&bin, "new", "disabled");
        let other = root.path().join("home/Applications").join(APP);
        std::fs::create_dir_all(&other).unwrap();
        assert!(install_app_in(&root.path().join("home"), &beside, &old).is_err());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "standalone");
        assert!(other.is_dir() && beside.is_dir());
    }

    #[test]
    fn the_certificate_is_the_committed_one() {
        use base64::Engine as _;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let pem = std::fs::read_to_string(root.join("apps/menubar/signing/release.pem")).unwrap();
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(body)
            .unwrap();
        let pin: String = <sha1::Sha1 as sha1::Digest>::digest(der)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(CERTIFICATE, pin);
        let installer = std::fs::read_to_string(root.join("scripts/install.sh")).unwrap();
        assert!(installer.contains(&format!("certificate='{pin}'")));
    }
}
