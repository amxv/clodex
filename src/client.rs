//! Which chat app a tool call came from: claude.ai or the Gemini web app.
//!
//! The relay decides it from the OAuth client the request's token was issued
//! to (claude.ai's callback or one of Google's redirect URIs), and sends it to
//! clodex in the `x-clodex-client` header it adds to every MCP request it
//! passes on. A request cannot set it itself. Relays deployed before Gemini
//! support send no header; every client of theirs is claude.ai.

use serde::{Deserialize, Serialize};

/// Header the relay sets on every MCP request it passes to clodex.
pub const CLIENT_HEADER: &str = "x-clodex-client";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatApp {
    #[default]
    Claude,
    Gemini,
}

impl ChatApp {
    /// From the relay's `x-clodex-client` value; claude.ai when absent.
    pub fn from_header(value: Option<&str>) -> Self {
        match value {
            Some("gemini") => Self::Gemini,
            _ => Self::Claude,
        }
    }

    /// Stored in history and sent to the Liveboard.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Gemini => "gemini",
        }
    }

    pub fn parse(value: &str) -> Self {
        Self::from_header(Some(value))
    }

    /// The product name people know it by.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "claude.ai",
            Self::Gemini => "Gemini",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_or_missing_header_is_claude() {
        assert_eq!(ChatApp::from_header(None), ChatApp::Claude);
        assert_eq!(ChatApp::from_header(Some("claude")), ChatApp::Claude);
        assert_eq!(ChatApp::from_header(Some("Gemini")), ChatApp::Claude);
        assert_eq!(ChatApp::from_header(Some("gemini")), ChatApp::Gemini);
        assert_eq!(ChatApp::parse(ChatApp::Gemini.as_str()), ChatApp::Gemini);
        assert_eq!(
            serde_json::to_value(ChatApp::Gemini).unwrap(),
            serde_json::json!("gemini")
        );
    }
}
