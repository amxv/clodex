#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use clodex::access::{AccessPolicy, AccessVerifier, parse_jwks};
use clodex::config::Config;
use clodex::history::History;
use clodex::recorder::Recorder;
use clodex::redact::Redactor;
use clodex::shell::Shell;
use clodex::tools::Engine;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};

pub const TEAM: &str = "testteam.cloudflareaccess.com";
pub const AUD: &str = "test-aud-tag";
pub const EMAIL: &str = "owner@example.com";
pub const HOST: &str = "clodex.example.com";

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Signs with a throwaway RSA key generated for these tests only. Its public
/// half is `fixtures/test-jwks.json`; production never loads either file and
/// fetches Cloudflare Access keys from the team's `/cdn-cgi/access/certs`.
pub fn sign(claims: Value) -> String {
    let pem = include_bytes!("../fixtures/test-signing-key.pem");
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("test-kid".into());
    encode(&header, &claims, &EncodingKey::from_rsa_pem(pem).unwrap()).unwrap()
}

pub fn good_claims() -> Value {
    json!({
        "aud": [AUD],
        "email": EMAIL,
        "exp": now() + 300,
        "iat": now(),
        "iss": format!("https://{TEAM}"),
        "sub": "user-123",
        "type": "app",
    })
}

pub fn with(mut claims: Value, key: &str, value: Value) -> Value {
    claims[key] = value;
    claims
}

pub fn verifier() -> Arc<AccessVerifier> {
    let set: JwkSet = serde_json::from_str(include_str!("../fixtures/test-jwks.json")).unwrap();
    let policy = AccessPolicy::new(TEAM, AUD, EMAIL);
    Arc::new(AccessVerifier::with_keys(policy, parse_jwks(&set).unwrap()).unwrap())
}

pub struct TestEngine {
    pub engine: Arc<Engine>,
    pub history: History,
    pub dir: tempfile::TempDir,
    /// The engine's start directory, canonicalized the way `clodex start`
    /// does it (macOS temp dirs live under the `/var` -> `/private/var` link,
    /// and Windows ones can use 8.3 short names).
    work: PathBuf,
}

impl TestEngine {
    pub fn path(&self, name: &str) -> PathBuf {
        self.work.join(name)
    }
    pub fn work(&self) -> PathBuf {
        self.work.clone()
    }
}

pub fn engine() -> TestEngine {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    let tasks = dir.path().join("tasks");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&tasks).unwrap();
    let work = clodex::paths::canonical_path(&work).unwrap();
    let history = History::in_memory().unwrap();
    let recorder = Recorder::new("rt-test".into(), Some(history.clone()), Redactor::new());
    let shell = Shell::detect().map_err(|e| e.to_string());
    let prefs = clodex::prefs::PreferencesStore::new(dir.path().join("prefs.json"));
    let engine = Engine::new(recorder, work.clone(), shell, tasks, prefs);
    TestEngine {
        engine,
        history,
        dir,
        work,
    }
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn test_config() -> Config {
    let mut mcp_port = free_port();
    let mut liveboard_port = free_port();
    while liveboard_port == mcp_port {
        liveboard_port = free_port();
        mcp_port = free_port();
    }
    Config {
        public_host: HOST.into(),
        team_domain: TEAM.into(),
        access_aud: AUD.into(),
        allowed_email: EMAIL.into(),
        account_id: "acct".into(),
        tunnel_id: "tid".into(),
        tunnel_name: "clodex".into(),
        mcp_port,
        liveboard_port,
        history_retention_days: 60,
        cloudflared: None,
    }
}
