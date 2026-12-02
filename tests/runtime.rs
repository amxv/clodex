//! The whole runtime over real loopback sockets: TTL expiry, history that
//! survives restarts, Liveboard and control API authentication.

mod common;

use std::time::Duration;

use clodex::daemon::{ServeOptions, start_runtime};
use clodex::history::History;
use clodex::paths::Paths;
use clodex::runtime_file::RuntimeFile;
use common::*;
use serde_json::{Value, json};

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

async fn call_tool(port: u16, name: &str, args: Value, session: &str) -> Value {
    let response = client()
        .post(format!("http://127.0.0.1:{port}/mcp"))
        .header("host", HOST)
        .header("accept", "application/json, text/event-stream")
        .header("cf-access-jwt-assertion", sign(good_claims()))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                      "params":{"name": name, "arguments": args,
                                "_meta": {"com.anthropic/session": session}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.json().await.unwrap()
}

async fn get_json(c: &reqwest::Client, base: &str, cookie: &str, path: &str) -> Value {
    let r = c
        .get(format!("{base}{path}"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "{path}");
    r.json::<Value>().await.unwrap()
}

fn options(dir: &std::path::Path, ttl: Option<Duration>) -> ServeOptions {
    ServeOptions {
        start_dir: dir.to_path_buf(),
        ttl,
        tunnel: None,
    }
}

#[tokio::test]
async fn ttl_expiry_stops_the_runtime_and_is_recorded() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let config = test_config();
    let runtime = start_runtime(
        paths.clone(),
        config.clone(),
        verifier(),
        options(home.path(), Some(Duration::from_millis(1500))),
    )
    .await
    .unwrap();
    assert!(RuntimeFile::read(&paths).unwrap().is_some());
    let reason = tokio::time::timeout(Duration::from_secs(15), runtime.wait())
        .await
        .expect("runtime should stop by itself")
        .unwrap();
    assert_eq!(reason, "TTL expired");
    assert!(RuntimeFile::read(&paths).unwrap().is_none());
    // Nothing listens any more.
    let gone = client()
        .post(format!("http://127.0.0.1:{}/mcp", config.mcp_port))
        .send()
        .await;
    assert!(gone.is_err());
    let history = History::open(&paths.history_db()).unwrap();
    let runs = history.runtimes(5).unwrap();
    assert_eq!(runs[0].stop_reason.as_deref(), Some("TTL expired"));
    assert!(runs[0].expires_at.is_some());
}

#[tokio::test]
async fn history_survives_restarts_and_shows_in_the_liveboard() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let config = test_config();
    let work = home.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let file = work.join("note.txt");

    let first = start_runtime(
        paths.clone(),
        config.clone(),
        verifier(),
        options(&work, None),
    )
    .await
    .unwrap();
    let first_id = first.runtime_file.runtime_id.clone();
    let result = call_tool(
        config.mcp_port,
        "Write",
        json!({"file_path": file.to_string_lossy(), "content": "persist me\n"}),
        "v1.persist",
    )
    .await;
    assert_eq!(result["result"]["isError"], json!(false), "{result}");
    first.shutdown.cancel();
    assert_eq!(first.wait().await.unwrap(), "stopped by signal");

    let second = start_runtime(
        paths.clone(),
        config.clone(),
        verifier(),
        options(&work, None),
    )
    .await
    .unwrap();
    assert_ne!(second.runtime_file.runtime_id, first_id);
    let rt = second.runtime_file.clone();

    // Liveboard: sign in with a one-time code from the control API.
    let base = format!("http://127.0.0.1:{}", rt.liveboard_port);
    let c = client();
    let code: Value = c
        .post(format!("{base}/control/login-code"))
        .bearer_auth(&rt.control_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = code["code"].as_str().unwrap();
    let login = c
        .get(format!("{base}/login?code={code}"))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 303);
    let cookie = login.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let reused = c
        .get(format!("{base}/login?code={code}"))
        .send()
        .await
        .unwrap();
    assert_eq!(reused.status(), 401, "login codes are single-use");

    let agent = clodex::tools::label_for("v1.persist");
    let status = get_json(&c, &base, &cookie, "/api/status").await;
    assert_eq!(status["runtime_id"], rt.runtime_id);
    assert_eq!(status["presentation_version"], 3);
    let page = get_json(
        &c,
        &base,
        &cookie,
        &format!("/api/timeline?agent_id={agent}&limit=20&diffs=full"),
    )
    .await;
    let records = page["records"].as_array().unwrap();
    assert_eq!(records.len(), 1, "{page}");
    assert_eq!(records[0]["kind"], "file_changes");
    assert_eq!(records[0]["agent_id"], agent);
    assert_eq!(records[0]["changes"][0]["operation"], "created");
    assert_eq!(records[0]["changes"][0]["lines"][0]["text"], "persist me");
    assert_eq!(page["has_more"], false);
    let id = records[0]["presentation_id"].as_str().unwrap().to_owned();
    let detail = get_json(&c, &base, &cookie, &format!("/api/timeline/{id}")).await;
    assert_eq!(detail["record"]["presentation_id"], id);
    let inv = records[0]["primary_invocation_id"].as_i64().unwrap();
    let audit = get_json(&c, &base, &cookie, &format!("/api/invocations/{inv}")).await;
    assert_eq!(audit["invocation"]["tool_name"], "Write");
    assert_eq!(audit["invocation"]["agent_id"], agent);
    let prefs = get_json(&c, &base, &cookie, "/preferences").await;
    assert_eq!(prefs["max_visible_agents"], 4);
    let index = c
        .get(format!("{base}/"))
        .header("cookie", cookie.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(index.status(), 200);
    assert!(index.text().await.unwrap().contains("clodex Liveboard"));

    second.shutdown.cancel();
    second.wait().await.unwrap();
    let history = History::open(&paths.history_db()).unwrap();
    assert_eq!(history.runtimes(10).unwrap().len(), 2);
}

#[tokio::test]
async fn liveboard_and_control_reject_unauthenticated_requests() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let config = test_config();
    let runtime = start_runtime(
        paths.clone(),
        config.clone(),
        verifier(),
        options(home.path(), None),
    )
    .await
    .unwrap();
    let rt = runtime.runtime_file.clone();
    let base = format!("http://127.0.0.1:{}", rt.liveboard_port);
    let c = client();
    for path in [
        "/",
        "/api/status",
        "/api/agents",
        "/api/timeline",
        "/api/events",
        "/api/invocations/1/output",
        "/preferences",
    ] {
        let r = c.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
    }
    let forged = c
        .get(format!("{base}/api/status"))
        .header("cookie", format!("clodex_lb_{}=guess", rt.liveboard_port))
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), 401);
    let bad_code = c
        .get(format!("{base}/login?code=guess"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_code.status(), 401);
    let stop = c.post(format!("{base}/control/stop")).send().await.unwrap();
    assert_eq!(stop.status(), 401);
    let stop = c
        .post(format!("{base}/control/stop"))
        .bearer_auth("wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(stop.status(), 401);
    // DNS-rebinding style Host is refused even with the right token.
    let rebound = c
        .get(format!("{base}/control/status"))
        .header("host", "attacker.example:80")
        .bearer_auth(&rt.control_token)
        .send()
        .await
        .unwrap();
    assert_eq!(rebound.status(), 403);
    // The MCP port refuses calls without an Access assertion.
    let mcp = c
        .post(format!("http://127.0.0.1:{}/mcp", config.mcp_port))
        .header("host", HOST)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(mcp.status(), 403);
    // A second runtime cannot start while the first holds the lock.
    let second = start_runtime(
        paths.clone(),
        test_config(),
        verifier(),
        options(home.path(), None),
    )
    .await;
    assert!(second.is_err());

    let status: Value = c
        .get(format!("{base}/control/status"))
        .bearer_auth(&rt.control_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["runtime_id"], rt.runtime_id);
    let stop = c
        .post(format!("{base}/control/stop"))
        .bearer_auth(&rt.control_token)
        .send()
        .await
        .unwrap();
    assert_eq!(stop.status(), 200);
    assert_eq!(runtime.wait().await.unwrap(), "stopped with clodex stop");
}
