//! The MCP surface: tool names, parameters and descriptions follow Claude
//! Code's Bash, Read, Edit and TaskStop, adjusted for claude.ai (calls
//! end at 230 s and results are limited to about 150,000 characters).
//! ReceiveFile has no Claude Code counterpart: there, files are already local.

use std::sync::Arc;

use agent_tools::text::cap_result;
use agent_tools::{ReadOutput, ToolOutput};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, RequestMetaObject, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, tool, tool_handler, tool_router};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::Engine;
use super::bash::{BashRequest, run_bash, task_stop};
use super::file_calls::{EditRequest, ReadRequest, edit, read};
use super::receive::{ReceiveRequest, receive_file};
use crate::client::{CLIENT_HEADER, ChatApp};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BashInput {
    /// The command to execute
    pub command: String,
    /// Optional timeout in milliseconds (max 200000). Defaults to 120000. A command still running at its timeout moves to the background.
    pub timeout: Option<f64>,
    /// Clear, concise description of what this command does in 5-10 words, in active voice.
    pub description: Option<String>,
    /// Set to true to run this command in the background. Read its output file with Read later.
    #[serde(default)]
    pub run_in_background: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadInput {
    /// The absolute path to the file to read
    pub file_path: String,
    /// The line number to start reading from. Only provide if the file is too large to read at once
    pub offset: Option<f64>,
    /// The number of lines to read. Only provide if the file is too large to read at once.
    pub limit: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EditInput {
    /// The absolute path to the file to modify
    pub file_path: String,
    /// The text to replace
    pub old_string: String,
    /// The text to replace it with (must be different from old_string)
    pub new_string: String,
    /// Replace all occurrences of old_string (default false)
    #[serde(default)]
    pub replace_all: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReceiveFileInput {
    /// The absolute path on the user's computer to save the file to, including its name. Missing folders are created.
    pub file_path: String,
    /// The file's exact size in bytes (`stat -c %s FILE` or `wc -c < FILE`); at most 100000000
    pub size: u64,
    /// The file's SHA-256 as 64 hexadecimal characters (`sha256sum FILE`)
    pub sha256: String,
    /// Replace a file that already exists at file_path (default false: fail instead)
    #[serde(default)]
    pub overwrite: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskStopInput {
    /// The ID of the background task to stop
    pub task_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SetAgentAliasInput {
    /// A concise 2-7 word description of your current task, e.g. "Rindle implementation". An empty string clears it.
    pub alias: String,
}

#[derive(Clone)]
pub struct ClodexTools {
    engine: Arc<Engine>,
    tool_router: ToolRouter<Self>,
}

impl ClodexTools {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self {
            engine,
            tool_router: Self::tool_router(),
        }
    }

    /// Attach pending background-task notices and context for this conversation.
    fn respond(&self, conversation: &str, out: ToolOutput) -> CallToolResult {
        let mut content = vec![ContentBlock::text(cap_result(out.text))];
        self.attach_notices(conversation, &mut content);
        self.attach_context(conversation, !out.is_error, &mut content);
        if out.is_error {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        }
    }

    /// The user's CLAUDE.md and skills on a conversation's first call, and
    /// what a project folder holds the first time it works there (see
    /// `crate::context`). A new conversation also gets its Liveboard link
    /// copied for the user.
    fn attach_context(&self, conversation: &str, succeeded: bool, content: &mut Vec<ContentBlock>) {
        let engine = &self.engine;
        let Some(context) = &engine.context else {
            return;
        };
        if context.first_call(conversation)
            && let Some(hook) = engine.on_first_call.get()
        {
            hook(conversation);
        }
        let mut parts = Vec::new();
        if let Some(global) = context.global(conversation) {
            parts.push(global);
        }
        if succeeded && let Some(project) = context.project(conversation, &engine.cwd(conversation))
        {
            parts.push(project);
        }
        if !parts.is_empty() {
            content.push(ContentBlock::text(format!(
                "<system-reminder>\nContext from the user's computer (sent once, not part of the tool result):\n\n{}\n</system-reminder>",
                parts.join("\n\n")
            )));
        }
    }

    fn attach_notices(&self, conversation: &str, content: &mut Vec<ContentBlock>) {
        for notice in self.engine.take_notices(conversation) {
            content.push(ContentBlock::text(format!(
                "<task-notification>{notice}</task-notification>"
            )));
        }
    }
}

/// The chat app of a request, which the relay sends in `x-clodex-client`
/// (see `crate::client`).
fn app_of(ctx: &RequestContext<RoleServer>) -> ChatApp {
    ChatApp::from_header(
        ctx.extensions
            .get::<http::request::Parts>()
            .and_then(|parts| parts.headers.get(CLIENT_HEADER))
            .and_then(|value| value.to_str().ok()),
    )
}

/// Gemini drops image content from tool results (it reached the model as `{}`,
/// observed 2026-12-04), so it gets this note instead of the image.
fn image_not_shown(mime: &str, base64_len: usize) -> String {
    format!(
        "This file is an image ({mime}, about {} KB). Gemini does not pass images that a tool \
         returns on to the model, so clodex cannot show it here. Use Bash to inspect it instead \
         (for example `file`, or `sips -g all` on macOS), or ask the user to attach it to the chat.",
        (base64_len * 3 / 4).div_ceil(1024)
    )
}

impl ClodexTools {
    /// The calling conversation's id. Also records its chat app.
    fn conversation(&self, meta: &RequestMetaObject, ctx: &RequestContext<RoleServer>) -> String {
        let app = app_of(ctx);
        let conversation = super::conversation_label(&meta.0.0, app);
        self.engine.recorder.note_app(&conversation, app);
        conversation
    }
}

#[tool_router]
impl ClodexTools {
    #[tool(
        name = "Bash",
        description = "Executes a bash command on the USER'S OWN COMPUTER (their real machine, reached through clodex), not in a sandbox or code-execution container. Commands have real, persistent effects on the user's files and system.\n\nUsage notes:\n- The working directory persists between commands in this conversation: a `cd` in a command that exits 0 carries over to the next command. Environment variables and shell state do not persist. It starts in the directory clodex was started from (see the server instructions).\n- Always quote file paths that contain spaces with double quotes. Prefer absolute paths.\n- The command must be non-interactive: stdin is closed, so anything that prompts fails. Use flags like --yes or -y.\n- timeout is in milliseconds. In claude.ai: default 120000 (2 minutes), max 200000 (200 seconds), because claude.ai ends a tool call at 230 seconds. In Gemini: default and max 50000 (50 seconds), because Gemini ends a tool call after about a minute. A command that is still running at its timeout is moved to the background instead of being stopped (unless it starts with `sleep`); the result gives its task ID and output file. If the call is cancelled instead (the user stops it), the command and everything it started are stopped.\n- run_in_background: true starts the command as a background task and returns at once with its task ID and the path of the file its output is written to. Read that file with the Read tool to check progress; a line `[clodex] background command exited with code N` is appended when it ends. Stop it with TaskStop. Use this for dev servers, watchers, and builds that may take longer than the timeout.\n- stdout and stderr are combined. Output over 30000 characters is saved to a file and the result shows its path and a preview; read the rest with Read.\n- Prefer the Read and Edit tools over cat/head/tail and sed/awk for reading and changing files. Create new files or replace whole files with a quoted heredoc (cat > file <<'EOF'); Read an existing file before replacing it.\n- Chain dependent commands with &&; use ; when later commands should run even if earlier ones fail.",
        annotations(
            title = "Bash on your computer",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn bash(
        &self,
        Parameters(input): Parameters<BashInput>,
        meta: RequestMetaObject,
        ctx: RequestContext<RoleServer>,
        cancelled: CancellationToken,
    ) -> CallToolResult {
        let conversation = self.conversation(&meta, &ctx);
        let run = run_bash(
            &self.engine,
            &conversation,
            BashRequest {
                app: app_of(&ctx),
                command: input.command,
                timeout_ms: input.timeout,
                description: input.description,
                run_in_background: input.run_in_background.unwrap_or(false),
            },
        );
        // rmcp runs this handler in its own task and only signals the token
        // when the caller gives up (claude.ai closed the request, the relay
        // sent a cancel, or the relay link dropped). Dropping `run` then stops
        // a running foreground command and everything it started.
        let out = tokio::select! {
            out = run => out,
            _ = cancelled.cancelled() => ToolOutput::error(super::tasks::CANCELLED),
        };
        self.respond(&conversation, out)
    }

    #[tool(
        name = "Read",
        description = "Reads a file from the USER'S OWN COMPUTER (their real machine, reached through clodex), not from a sandbox. You can access any file on the machine directly with this tool.\n\nUsage:\n- file_path should be an absolute path (relative paths are resolved against this conversation's working directory).\n- By default it reads up to 2000 lines from the start of the file. You can optionally give a line offset and limit (especially handy for long files), but it's recommended to read the whole file by not providing these parameters.\n- Lines longer than 2000 characters are truncated.\n- Results are returned in cat -n format, with line numbers starting at 1.\n- Reads images (PNG, JPEG, GIF, WebP) and returns them as images you can see.\n- Reads files only, not directories; list a directory with Bash (ls).\n- Reading a file is required before editing it with Edit.",
        annotations(
            title = "Read a file on your computer",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn read(
        &self,
        Parameters(input): Parameters<ReadInput>,
        meta: RequestMetaObject,
        ctx: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let conversation = self.conversation(&meta, &ctx);
        let engine = self.engine.clone();
        let conv = conversation.clone();
        let out = tokio::task::spawn_blocking(move || {
            read(
                &engine,
                &conv,
                ReadRequest {
                    file_path: input.file_path,
                    offset: input.offset,
                    limit: input.limit,
                },
            )
        })
        .await
        .unwrap_or_else(|e| ReadOutput::Text(ToolOutput::error(format!("Read failed: {e}"))));
        match out {
            ReadOutput::Text(text) => self.respond(&conversation, text),
            ReadOutput::Image { mime, base64 } if app_of(&ctx) == ChatApp::Gemini => self.respond(
                &conversation,
                ToolOutput::ok(image_not_shown(mime, base64.len())),
            ),
            ReadOutput::Image { mime, base64 } => {
                let mut content = vec![ContentBlock::image(base64, mime)];
                self.attach_notices(&conversation, &mut content);
                self.attach_context(&conversation, true, &mut content);
                CallToolResult::success(content)
            }
        }
    }

    #[tool(
        name = "Edit",
        description = "Performs exact string replacements in a file on the USER'S OWN COMPUTER (their real machine, reached through clodex).\n\nUsage:\n- You must use the Read tool at least once in this conversation before editing a file. This tool errors if you attempt an edit without reading the file.\n- When editing text from Read output, preserve the exact indentation (tabs/spaces) as it appears AFTER the line number prefix. The line number prefix format is: spaces + line number + tab. Everything after that tab is the actual file content. Never include any part of the line number prefix in old_string or new_string.\n- The edit FAILS if old_string is not unique in the file. Either provide a larger string with more surrounding context to make it unique or use replace_all to change every instance of old_string.\n- Use replace_all for replacing and renaming strings across the file.\n- An empty old_string creates a new file with new_string as its content.",
        annotations(
            title = "Edit a file on your computer",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn edit(
        &self,
        Parameters(input): Parameters<EditInput>,
        meta: RequestMetaObject,
        ctx: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let conversation = self.conversation(&meta, &ctx);
        let engine = self.engine.clone();
        let conv = conversation.clone();
        let out = tokio::task::spawn_blocking(move || {
            edit(
                &engine,
                &conv,
                EditRequest {
                    file_path: input.file_path,
                    old_string: input.old_string,
                    new_string: input.new_string,
                    replace_all: input.replace_all.unwrap_or(false),
                },
            )
        })
        .await
        .unwrap_or_else(|e| ToolOutput::error(format!("Edit failed: {e}")));
        self.respond(&conversation, out)
    }

    #[tool(
        name = "ReceiveFile",
        description = "Copies a file from YOUR SANDBOX (code-execution container) to the USER'S OWN COMPUTER, byte for byte. Use it for anything you made or have in the sandbox that belongs on the user's machine: PDFs, images, archives, spreadsheets, or text too long to write out in a Bash heredoc. It needs a sandbox where you can run curl with network access.\n\nHow it works:\n1. In the sandbox, get the file's size and SHA-256 (`stat -c %s FILE; sha256sum FILE`).\n2. Call this tool with them and the destination path. It returns a one-time upload URL; nothing is saved yet.\n3. In the sandbox, run the curl command from the result. curl prints whether the file was saved.\n\n- The file only appears at file_path once it is complete and its SHA-256 matches.\n- At most 100 MB (100000000 bytes) per file. Send larger files in parts and join them with Bash.\n- The link is valid for 10 minutes and for this one file. Don't show it to the user or put it anywhere else.\n- Files that are already online (a URL, a git repository) are simpler to download on the user's computer with Bash.",
        annotations(
            title = "Save a file from Claude's sandbox to your computer",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn receive_file(
        &self,
        Parameters(input): Parameters<ReceiveFileInput>,
        meta: RequestMetaObject,
        ctx: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let conversation = self.conversation(&meta, &ctx);
        let out = receive_file(
            &self.engine,
            &conversation,
            ReceiveRequest {
                file_path: input.file_path,
                size: input.size,
                sha256: input.sha256,
                overwrite: input.overwrite.unwrap_or(false),
            },
        )
        .await;
        self.respond(&conversation, out)
    }

    #[tool(
        name = "TaskStop",
        description = "Stops a running background task (a Bash command started with run_in_background, or one moved to the background at its timeout) by its task ID, along with every process it started, on the user's own computer.",
        annotations(
            title = "Stop a background command",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn task_stop(
        &self,
        Parameters(input): Parameters<TaskStopInput>,
        meta: RequestMetaObject,
        ctx: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let conversation = self.conversation(&meta, &ctx);
        let out = task_stop(&self.engine, &conversation, &input.task_id).await;
        self.respond(&conversation, out)
    }
    #[tool(
        name = "SetAgentAlias",
        description = "Optional. Labels this conversation's column on the user's clodex Liveboard (the live view of your tool calls on their computer) with a concise 2-7 word description of your current task, such as \"Rindle implementation\". Call it near the start of a task and again when the main task changes. It changes nothing else: not permissions, not the working directory, not history. An empty alias clears the label.",
        annotations(
            title = "Name this chat on the Liveboard",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_agent_alias(
        &self,
        Parameters(input): Parameters<SetAgentAliasInput>,
        meta: RequestMetaObject,
        ctx: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let conversation = self.conversation(&meta, &ctx);
        let alias = input.alias.trim().to_owned();
        let prefs = self.engine.prefs.clone();
        let agent = conversation.clone();
        let label = alias.clone();
        let result = tokio::task::spawn_blocking(move || {
            prefs.mutate(&crate::prefs::PreferencesPatch::alias(&agent, &label))
        })
        .await;
        let out = match result {
            Ok(Ok(_)) => {
                self.engine.recorder.touch_agent(&conversation);
                self.engine
                    .recorder
                    .publish(None, crate::events::EventKind::PreferencesChanged);
                if alias.is_empty() {
                    ToolOutput::ok(format!(
                        "Cleared the Liveboard label for agent {conversation}."
                    ))
                } else {
                    ToolOutput::ok(format!(
                        "Agent {conversation} is now labelled \"{alias}\" on the Liveboard."
                    ))
                }
            }
            Ok(Err(e)) => ToolOutput::error(format!("Could not set the alias: {e}")),
            Err(e) => ToolOutput::error(format!("Could not set the alias: {e}")),
        };
        self.respond(&conversation, out)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ClodexTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("clodex", env!("CARGO_PKG_VERSION")).with_title("clodex"),
            )
            .with_instructions(instructions(&self.engine))
    }
}

pub fn instructions(engine: &Engine) -> String {
    let shell = match &engine.shell {
        Ok(shell) => shell.name(),
        Err(_) => "unavailable",
    };
    format!(
        "clodex runs Claude Code style tools (Bash, Read, Edit, TaskStop) on the user's OWN computer \
         ({os}/{arch}, shell: {shell}), not in a sandbox or code-execution container. Use clodex tools whenever \
         the user asks about or wants to act on their own machine, files or projects; commands and edits have \
         real effects. To copy a file from your sandbox to the user's computer, use ReceiveFile. clodex was started in {start}, which is the initial working directory for Bash and for \
         relative paths. Each claude.ai conversation keeps its own working directory and read-before-edit state; \
         Gemini sends no conversation id, so all Gemini chats share one. A tool call must finish within 230 seconds in \
         claude.ai (Bash waits at most 200) and within about a minute in Gemini (Bash waits at most 50), so run long \
         builds, servers and watchers with \
         run_in_background and check their output file with Read. The user may be watching \
         your calls live on the clodex Liveboard; SetAgentAlias optionally names your column there.",
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        start = engine.start_dir.display(),
    )
}
