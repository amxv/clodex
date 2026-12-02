//! Open a file from the Liveboard in the user's editor (`editor_command` in
//! Liveboard settings: an executable name or absolute path, never a shell line).

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub fn launch_editor(editor_command: &str, path: &Path) -> Result<()> {
    match spawn_first_available(&editor_executables(editor_command), path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to launch editor command `{editor_command}`"));
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(app) = macos_editor_app(editor_command) {
        return open_macos_app(app, path)
            .with_context(|| format!("failed to launch editor command `{editor_command}`"));
    }
    bail!(
        "failed to launch editor command `{editor_command}`: executable not found; set an absolute executable path in Liveboard settings"
    )
}

fn editor_executables(editor_command: &str) -> Vec<PathBuf> {
    let command = PathBuf::from(editor_command);
    if command.components().count() > 1 {
        return vec![command];
    }
    let mut candidates = vec![command];
    if let Some(found) = crate::shell::which(editor_command) {
        candidates.push(found);
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = crate::paths::home_dir() {
            candidates.push(home.join(".local/bin").join(editor_command));
            candidates.push(home.join("bin").join(editor_command));
        }
        candidates.push(PathBuf::from("/opt/homebrew/bin").join(editor_command));
        candidates.push(PathBuf::from("/usr/local/bin").join(editor_command));
    }
    candidates
}

fn spawn_first_available(executables: &[PathBuf], path: &Path) -> io::Result<()> {
    for executable in executables {
        match Command::new(executable)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from(io::ErrorKind::NotFound))
}

#[cfg(target_os = "macos")]
fn macos_editor_app(editor_command: &str) -> Option<&'static str> {
    match editor_command {
        "zed" => Some("Zed"),
        "code" => Some("Visual Studio Code"),
        "cursor" => Some("Cursor"),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn open_macos_app(app: &str, path: &Path) -> Result<()> {
    let status = Command::new("/usr/bin/open")
        .args(["-a", app])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        bail!("macOS application `{app}` could not open the file ({status})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_editor_paths_are_used_as_is() {
        let exe = std::env::temp_dir().join("custom-editor");
        assert_eq!(editor_executables(exe.to_str().unwrap()), vec![exe]);
    }

    #[test]
    fn missing_editor_is_an_actionable_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-such-editor");
        let err = launch_editor(missing.to_str().unwrap(), dir.path()).unwrap_err();
        assert!(err.to_string().contains("absolute executable path"));
    }
}
