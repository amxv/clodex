//! Masks credentials before text reaches history, the Liveboard or logs.
//!
//! Tool results returned to claude.ai are never altered; this only applies to
//! what clodex itself records and displays. Two layers:
//! - exact values clodex knows are secret (the relay device secret and the
//!   per-run control token), and
//! - common credential shapes (JWTs, GitHub/OpenAI/Anthropic/Slack/AWS/
//!   Cloudflare tokens, `Authorization: Bearer ...`, `password=...`).

use std::sync::{Arc, LazyLock, RwLock};

use regex::Regex;

pub const MASK: &str = "[redacted]";

static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // JSON Web Tokens (Cloudflare Access assertions among them).
        r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
        r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}",
        r"\bgithub_pat_[A-Za-z0-9_]{20,}",
        r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}",
        r"\bxox[abposr]-[A-Za-z0-9-]{10,}",
        r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        r"\bcfut_[A-Za-z0-9_-]{20,}",
        r"\bAIza[0-9A-Za-z_-]{30,}",
        // ReceiveFile upload links, if one is passed to another tool.
        r"/upload/[A-Za-z0-9_-]{43}",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("valid redaction pattern"))
    .collect()
});

/// `Bearer <token>` and `password=<value>` style pairs keep their label.
static LABELLED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(\bbearer\s+|\b(?:password|passwd|secret|api[_-]?key|access[_-]?token|auth[_-]?token|client[_-]?secret)\s*[=:]\s*["']?)([^\s"'&;,]{6,})"#,
    )
    .expect("valid labelled pattern")
});

#[derive(Clone, Default)]
pub struct Redactor {
    exact: Arc<RwLock<Vec<String>>>,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a value that must never be shown. Short values are ignored so
    /// that masking cannot mangle ordinary text.
    pub fn add_secret(&self, secret: &str) {
        let secret = secret.trim();
        if secret.len() >= 12 {
            let mut exact = self.exact.write().expect("redactor lock");
            if !exact.iter().any(|s| s == secret) {
                exact.push(secret.to_owned());
            }
        }
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for secret in self.exact.read().expect("redactor lock").iter() {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), MASK);
            }
        }
        for pattern in PATTERNS.iter() {
            if pattern.is_match(&out) {
                out = pattern.replace_all(&out, MASK).into_owned();
            }
        }
        if LABELLED.is_match(&out) {
            out = LABELLED
                .replace_all(&out, |caps: &regex::Captures<'_>| {
                    format!("{}{MASK}", &caps[1])
                })
                .into_owned();
        }
        out
    }

    pub fn redact_json(&self, value: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(s) => Value::String(self.redact(s)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|v| self.redact_json(v)).collect())
            }
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), self.redact_json(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_known_shapes_and_exact_values() {
        let r = Redactor::new();
        r.add_secret("my-device-secret-value-123");
        let input = "RELAY=my-device-secret-value-123 gh=ghp_abcdefghijklmnopqrstuvwxyz0123 \
                     key=AKIAABCDEFGHIJKLMNOP jwt=eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJlc2ln \
                     curl -H 'Authorization: Bearer abc123def456' password=hunter22 sk-ant-api03-abcdefghijklmnopqrstuv";
        let out = r.redact(input);
        for leaked in [
            "my-device-secret-value-123",
            "ghp_abcdefghijklmnopqrstuvwxyz0123",
            "AKIAABCDEFGHIJKLMNOP",
            "eyJhbGciOiJSUzI1NiJ9",
            "abc123def456",
            "hunter22",
            "sk-ant-api03",
        ] {
            assert!(!out.contains(leaked), "{leaked} leaked in {out}");
        }
        assert!(out.contains("Bearer [redacted]"));
        assert!(out.contains("password=[redacted]"));
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let r = Redactor::new();
        r.add_secret("short");
        let text = "cargo test --workspace && echo short && git log --oneline";
        assert_eq!(r.redact(text), text);
    }

    #[test]
    fn redacts_inside_json() {
        let r = Redactor::new();
        let v = serde_json::json!({"command": "export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123"});
        assert!(!r.redact_json(&v).to_string().contains("ghp_"));
    }
}
