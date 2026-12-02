//! clodex: claude.ai -> Cloudflare Access (Managed OAuth) -> Cloudflare Tunnel
//! -> a loopback MCP server on the user's computer with Claude Code style tools.

pub mod access;
pub mod autostart;
pub mod config;
pub mod daemon;
pub mod duration;
pub mod editor;
pub mod events;
pub mod history;
pub mod history_cli;
pub mod lifecycle;
pub mod liveboard;
pub mod mcp;
pub mod menubar;
pub mod observer;
pub mod paths;
pub mod prefs;
pub mod presentation;
pub mod recorder;
pub mod redact;
pub mod runtime_file;
pub mod setup;
pub mod shell;
pub mod tools;
pub mod tunnel;
