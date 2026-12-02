//! Which shell runs Bash commands and how process trees are started and killed.
//!
//! - macOS/Linux: the user's `$SHELL` when it is bash or zsh (as Claude Code
//!   does), otherwise `bash`.
//! - Windows: Git Bash (`bash.exe` from Git for Windows), as Claude Code
//!   requires. `CLODEX_GIT_BASH_PATH` points at it explicitly.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Result, bail};
use tokio::process::{Child, Command};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub path: PathBuf,
    pub kind: ShellKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
}

impl Shell {
    pub fn detect() -> Result<Self> {
        #[cfg(windows)]
        {
            detect_git_bash()
        }
        #[cfg(not(windows))]
        {
            if let Some(shell) = std::env::var_os("SHELL").map(PathBuf::from)
                && let Some(kind) = kind_of(&shell)
                && shell.is_file()
            {
                return Ok(Self { path: shell, kind });
            }
            for candidate in ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash"] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Ok(Self {
                        path,
                        kind: ShellKind::Bash,
                    });
                }
            }
            if let Some(path) = which("bash") {
                return Ok(Self {
                    path,
                    kind: ShellKind::Bash,
                });
            }
            bail!("no bash found; install bash or set SHELL to a bash or zsh path")
        }
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            ShellKind::Bash => "bash",
            ShellKind::Zsh => "zsh",
        }
    }

    /// The script clodex runs: the command, then the final working directory
    /// written to `cwd_file` so a `cd` can carry over to the next command.
    pub fn script(&self, command: &str, cwd_file: &Path) -> String {
        let cwd_file = shell_quote(&cwd_file.to_string_lossy());
        let pwd = if cfg!(windows) { "pwd -W" } else { "pwd -P" };
        // stdin is /dev/null; stderr is merged into stdout so output keeps its order.
        format!(
            "exec 2>&1\n{command}\n__clodex_status=$?\n{pwd} >| {cwd_file} 2>/dev/null\nexit $__clodex_status\n"
        )
    }

    pub fn command(&self, script: &str, cwd: &Path) -> Command {
        let mut cmd = Command::new(&self.path);
        cmd.arg("-c").arg(script);
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("CLODEX", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .env("PAGER", "cat")
            .env("GIT_PAGER", "cat")
            .kill_on_drop(false);
        new_process_group(&mut cmd);
        cmd
    }
}

#[cfg(not(windows))]
fn kind_of(path: &Path) -> Option<ShellKind> {
    let name = path.file_stem()?.to_string_lossy().to_ascii_lowercase();
    match name.as_str() {
        "bash" => Some(ShellKind::Bash),
        "zsh" => Some(ShellKind::Zsh),
        _ => None,
    }
}

#[cfg(windows)]
fn detect_git_bash() -> Result<Shell> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(explicit) = std::env::var_os("CLODEX_GIT_BASH_PATH") {
        candidates.push(PathBuf::from(explicit));
    }
    for var in [
        "ProgramFiles",
        "ProgramW6432",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
    ] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            candidates.push(base.join("Git").join("bin").join("bash.exe"));
            candidates.push(
                base.join("Programs")
                    .join("Git")
                    .join("bin")
                    .join("bash.exe"),
            );
        }
    }
    if let Some(git) = which("git") {
        // ...\Git\cmd\git.exe -> ...\Git\bin\bash.exe
        if let Some(root) = git.parent().and_then(Path::parent) {
            candidates.push(root.join("bin").join("bash.exe"));
        }
    }
    for path in candidates {
        if path.is_file() {
            return Ok(Shell {
                path,
                kind: ShellKind::Bash,
            });
        }
    }
    bail!(
        "clodex needs Git Bash on Windows (as Claude Code does). Install Git for Windows \
         (https://git-scm.com/downloads/win) or set CLODEX_GIT_BASH_PATH to bash.exe"
    )
}

pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        vec![".exe".into(), ".cmd".into(), String::new()]
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// POSIX single-quote a string.
pub fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Start the child in its own process group (Unix) or console process group
/// (Windows) so the whole tree can be killed together.
pub fn new_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

/// Kill a process and everything it started (best effort).
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: kill(2) with a negative pid signals the process group we
        // created with process_group(0); it touches no memory.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Ask a process tree to stop (SIGTERM on Unix), used before `kill_tree`.
pub fn terminate_tree(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: as in kill_tree.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
    }
    #[cfg(windows)]
    {
        kill_tree(pid);
    }
}

pub fn spawn(cmd: &mut Command) -> std::io::Result<Child> {
    cmd.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_single_quotes() {
        assert_eq!(shell_quote("a'b"), r"'a'\''b'");
    }

    #[cfg(not(windows))]
    #[test]
    fn recognises_bash_and_zsh() {
        assert_eq!(kind_of(Path::new("/bin/zsh")), Some(ShellKind::Zsh));
        assert_eq!(kind_of(Path::new("/usr/bin/bash")), Some(ShellKind::Bash));
        assert_eq!(kind_of(Path::new("/usr/bin/fish")), None);
    }
}
