//! clodex: claude.ai or Gemini -> the clodex relay (a Worker in the user's own
//! Cloudflare account, with its own OAuth) -> an outbound WebSocket opened by
//! clodex -> an in-process MCP server with Claude Code style tools.

pub mod activity;
pub mod autostart;
pub mod client;
pub mod clipboard;
pub mod config;
pub mod context;
pub mod daemon;
pub mod duration;
pub mod editor;
pub mod events;
pub mod history;
pub mod history_cli;
pub mod layout;
pub mod lifecycle;
pub mod liveboard;
pub mod mcp;
pub mod menubar;
pub mod observer;
pub mod pairing;
pub mod paths;
pub mod prefs;
pub mod presentation;
pub mod process_tree;
pub mod recorder;
pub mod redact;
pub mod relay;
pub mod runtime_file;
pub mod setup;
pub mod shell;
pub mod tools;
pub mod update;
