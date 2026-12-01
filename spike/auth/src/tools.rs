//! The two spike tools: a Claude Code shaped `Bash` and a trivial `Whoami`.
//! Both run on the user's own computer, not in a sandbox.

use std::process::Stdio;
use std::time::{Duration, Instant};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::access::AccessIdentity;

pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
/// claude.ai kills a tool call at 240 s, so stay safely under it.
pub const MAX_TIMEOUT_MS: u64 = 230_000;
pub const MAX_OUTPUT_CHARS: usize = 30_000;

const INSTRUCTIONS: &str = "clodex runs tools on the user's own computer (their real Mac/PC), \
not in a sandbox or code-execution container. Use clodex tools when the user asks about or \
wants to act on their own machine, files or projects. Commands have real effects.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BashInput {
    /// The command to execute
    pub command: String,
    /// Optional timeout in milliseconds (max 230000). Defaults to 120000.
    pub timeout: Option<u64>,
    /// Clear, concise description of what this command does in 5-10 words
    pub description: Option<String>,
}

#[derive(Clone)]
pub struct ClodexTools {
    tool_router: ToolRouter<Self>,
}

impl Default for ClodexTools {
    fn default() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }
}

fn caller(parts: &http::request::Parts) -> String {
    parts
        .extensions
        .get::<AccessIdentity>()
        .map_or_else(|| "unknown".to_owned(), |i| i.email.clone())
}

#[tool_router]
impl ClodexTools {
    #[tool(
        name = "Bash",
        description = "Executes a bash command on the USER'S OWN COMPUTER (their real machine, reached through clodex), NOT in a sandbox or code-execution container. Commands have real, persistent effects on the user's files and system. The working directory is the user's home directory; use absolute paths or cd within the command. Output (stdout then stderr) is truncated to 30000 characters. Default timeout 120000 ms, max 230000 ms.",
        annotations(
            title = "Bash on your computer",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn bash(
        &self,
        Parameters(input): Parameters<BashInput>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> CallToolResult {
        let who = caller(&parts);
        let started = Instant::now();
        tracing::info!(caller = %who, command = %input.command, description = ?input.description, "Bash start");
        let outcome = run_bash(&input.command, input.timeout).await;
        tracing::info!(
            caller = %who,
            elapsed_ms = started.elapsed().as_millis() as u64,
            exit = ?outcome.exit_code,
            timed_out = outcome.timed_out,
            "Bash done"
        );
        outcome.into_result()
    }

    #[tool(
        name = "Whoami",
        description = "Reports which computer clodex tools run on: the user's OWN machine (OS user, hostname, OS, home directory), not a sandbox. Also reports the Cloudflare Access identity that authorized this call.",
        annotations(
            title = "Which computer is this?",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn whoami(&self, Extension(parts): Extension<http::request::Parts>) -> String {
        let who = caller(&parts);
        tracing::info!(caller = %who, "Whoami");
        let hostname = run_bash("scutil --get ComputerName 2>/dev/null || hostname", None)
            .await
            .text;
        format!(
            "user: {}\nhostname: {}\nos: {} {}\nhome: {}\naccess_identity: {}\nnote: these tools run on the user's own computer, not in a sandbox",
            std::env::var("USER").unwrap_or_default(),
            hostname.trim(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::env::var("HOME").unwrap_or_default(),
            who,
        )
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ClodexTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(INSTRUCTIONS)
    }
}

#[derive(Debug)]
pub struct BashOutcome {
    pub text: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

impl BashOutcome {
    fn into_result(self) -> CallToolResult {
        let mut text = self.text;
        if self.timed_out {
            text.push_str("\n[clodex] Command timed out and its process group was killed");
        } else if let Some(code) = self.exit_code.filter(|c| *c != 0) {
            text.push_str(&format!("\nExit code {code}"));
        }
        if text.is_empty() {
            text.push_str("(no output)");
        }
        let content = vec![ContentBlock::text(text)];
        if self.timed_out || self.exit_code != Some(0) {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        }
    }
}

pub fn clamp_timeout(timeout_ms: Option<u64>) -> Duration {
    Duration::from_millis(
        timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(1, MAX_TIMEOUT_MS),
    )
}

/// Keep the head and tail of long output, like Claude Code does.
pub fn truncate_output(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars / 2;
    let head: String = text.chars().take(keep).collect();
    let tail: String = text.chars().skip(count - keep).collect();
    format!(
        "{head}\n\n... [{} characters truncated] ...\n\n{tail}",
        count - 2 * keep
    )
}

pub async fn run_bash(command: &str, timeout_ms: Option<u64>) -> BashOutcome {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let mut child = match Command::new("/bin/bash")
        .arg("-c")
        .arg(command)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            return BashOutcome {
                text: format!("failed to start bash: {e}"),
                exit_code: None,
                timed_out: false,
            };
        }
    };
    let pid = child.id();
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let collect = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (_, _, status) = tokio::join!(
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
            child.wait()
        );
        (out, err, status)
    };
    let (out, err, status, timed_out) =
        match tokio::time::timeout(clamp_timeout(timeout_ms), collect).await {
            Ok((out, err, status)) => (out, err, status.ok(), false),
            Err(_) => {
                if let Some(pid) = pid {
                    // SAFETY: plain kill(2) on the process group we created.
                    unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
                }
                (Vec::new(), Vec::new(), None, true)
            }
        };
    let mut text = String::from_utf8_lossy(&out).into_owned();
    let err = String::from_utf8_lossy(&err);
    if !err.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err);
    }
    BashOutcome {
        text: truncate_output(text.trim_end(), MAX_OUTPUT_CHARS),
        exit_code: status.and_then(|s| s.code()),
        timed_out,
    }
}
