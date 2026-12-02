//! When a new claude.ai conversation makes its first tool call, put its
//! focused Liveboard link (`http://127.0.0.1:<port>/?agent=<id>`) on the
//! clipboard, so the user can paste it into a new tab or split view.
//!
//! On macOS the menu bar app does the copy and shows a short "link copied"
//! toast (`clodex-menubar --copy-liveboard-link`); without it, and on Linux
//! and Windows, the platform's clipboard command is used, with no toast.
//! Best effort and off the request path: a failure is only logged.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// The focused Liveboard link for one conversation.
pub fn focused_link(agent: &str, port: u16) -> Option<String> {
    let valid = agent.len() == 4
        && agent
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    valid.then(|| format!("http://127.0.0.1:{port}/?agent={agent}"))
}

/// Copy the link in the background.
pub fn copy_focused_link(agent: &str, port: u16) {
    let Some(url) = focused_link(agent, port) else {
        return;
    };
    let agent = agent.to_owned();
    std::thread::spawn(move || {
        if let Err(e) = copy(&agent, &url) {
            tracing::warn!(error = %format!("{e:#}"), "could not copy the Liveboard link");
        } else {
            tracing::info!(%agent, "copied the focused Liveboard link");
        }
    });
}

fn menubar_helper() -> Option<PathBuf> {
    let dir = crate::update::install::install_dir().ok()?;
    Some(dir.join("Clodex.app/Contents/MacOS/clodex-menubar")).filter(|p| p.is_file())
}

fn copy(agent: &str, url: &str) -> Result<()> {
    if cfg!(target_os = "macos") {
        if let Some(helper) = menubar_helper()
            && run(&helper, &["--copy-liveboard-link", "--agent", agent], url).is_ok()
        {
            return Ok(());
        }
        return run(Path::new("/usr/bin/pbcopy"), &[], url);
    }
    if cfg!(windows) {
        return run(Path::new("clip"), &[], url);
    }
    let candidates: [(&str, &[&str]); 3] = [
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    let mut last = anyhow::anyhow!("no clipboard command (wl-copy, xclip or xsel)");
    for (program, args) in candidates {
        match run(Path::new(program), args, url) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Run a clipboard command with `input` on stdin, for at most a few seconds.
fn run(program: &Path, args: &[&str], input: &str) -> Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start {}", program.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes())?;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            bail!("{} exited with {status}", program.display());
        }
        if Instant::now() > deadline {
            // wl-copy and xclip may stay to serve the selection; that is fine.
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_links_only_for_agent_ids() {
        assert_eq!(
            focused_link("k7m2", 6666).as_deref(),
            Some("http://127.0.0.1:6666/?agent=k7m2")
        );
        assert_eq!(focused_link("K7M2", 6666), None);
        assert_eq!(focused_link("k7m2&x=1", 6666), None);
        assert_eq!(focused_link("", 6666), None);
    }
}
