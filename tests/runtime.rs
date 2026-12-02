//! The whole runtime over real loopback sockets: TTL expiry, history that
//! survives restarts, Liveboard and control API authentication. Tool calls
//! go to the in-process MCP server the relay link feeds (tests/relay.rs
//! covers the link itself).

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

async fn get_json(c: &reqwest::Client, base: &str, path: &str) -> Value {
    let r = c.get(format!("{base}{path}")).send().await.unwrap();
    assert_eq!(r.status(), 200, "{path}");
    r.json::<Value>().await.unwrap()
}

fn options(dir: &std::path::Path, ttl: Option<Duration>) -> ServeOptions {
    ServeOptions {
        start_dir: dir.to_path_buf(),
        ttl,
        relay_url: None,
        automatic_updates: false,
        copy_liveboard_links: false,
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
        .get(format!(
            "http://127.0.0.1:{}/healthz",
            config.liveboard_port
        ))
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

    let first = start_runtime(paths.clone(), config.clone(), options(&work, None))
        .await
        .unwrap();
    let first_id = first.runtime_file.runtime_id.clone();
    let result = call_tool(
        &first.mcp,
        "Edit",
        json!({"file_path": file.to_string_lossy(), "old_string": "", "new_string": "persist me\n"}),
        "v1.persist",
    )
    .await;
    assert_eq!(result["result"]["isError"], json!(false), "{result}");
    first.shutdown.cancel();
    assert_eq!(first.wait().await.unwrap(), "stopped by signal");

    let second = start_runtime(paths.clone(), config.clone(), options(&work, None))
        .await
        .unwrap();
    assert_ne!(second.runtime_file.runtime_id, first_id);
    let rt = second.runtime_file.clone();

    // Liveboard: open at the port, no sign-in.
    let base = format!("http://127.0.0.1:{}", rt.liveboard_port);
    let c = client();

    let agent = clodex::tools::label_for("v1.persist");
    let status = get_json(&c, &base, "/api/status").await;
    assert_eq!(status["runtime_id"], rt.runtime_id);
    assert_eq!(status["presentation_version"], 3);
    let page = get_json(
        &c,
        &base,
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
    let detail = get_json(&c, &base, &format!("/api/timeline/{id}")).await;
    assert_eq!(detail["record"]["presentation_id"], id);
    let inv = records[0]["primary_invocation_id"].as_i64().unwrap();
    let audit = get_json(&c, &base, &format!("/api/invocations/{inv}")).await;
    assert_eq!(audit["invocation"]["tool_name"], "Edit");
    assert_eq!(audit["invocation"]["agent_id"], agent);
    let prefs = get_json(&c, &base, "/preferences").await;
    assert_eq!(prefs["max_visible_agents"], 4);
    let index = c.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(index.status(), 200);
    assert!(index.text().await.unwrap().contains("clodex Liveboard"));

    second.shutdown.cancel();
    second.wait().await.unwrap();
    let history = History::open(&paths.history_db()).unwrap();
    assert_eq!(history.runtimes(10).unwrap().len(), 2);
}

#[tokio::test]
async fn liveboard_is_same_origin_only_and_control_needs_the_token() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let config = test_config();
    let runtime = start_runtime(paths.clone(), config.clone(), options(home.path(), None))
        .await
        .unwrap();
    let rt = runtime.runtime_file.clone();
    let base = format!("http://127.0.0.1:{}", rt.liveboard_port);
    let c = client();
    // Opens at the port from this computer: no sign-in.
    let r = c.get(format!("{base}/api/status")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let r = c
        .get(format!("{base}/api/status"))
        .header("host", format!("localhost:{}", rt.liveboard_port))
        .header("origin", format!("http://localhost:{}", rt.liveboard_port))
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // A web page elsewhere cannot call or read it: not another site, not
    // another port on this computer (same-site), not a rebound DNS name.
    for (header, value) in [
        ("origin", "https://evil.example".to_owned()),
        ("origin", "http://127.0.0.1:3000".to_owned()),
        ("origin", "null".to_owned()),
        ("sec-fetch-site", "cross-site".to_owned()),
        ("sec-fetch-site", "same-site".to_owned()),
        ("host", "evil.example".to_owned()),
        ("host", format!("evil.example:{}", rt.liveboard_port)),
    ] {
        for path in ["/", "/api/status", "/api/events", "/preferences"] {
            let r = c
                .get(format!("{base}{path}"))
                .header(header, &value)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 403, "{path} with {header}: {value}");
        }
    }
    let r = c
        .patch(format!("{base}/preferences"))
        .header("origin", "http://127.0.0.1:3000")
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "cross-origin writes are refused");
    // There is no login route any more.
    let r = c.get(format!("{base}/login?code=x")).send().await.unwrap();
    assert_eq!(r.status(), 404);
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
    // clodex listens only on the Liveboard port: there is no MCP port to reach.
    assert!(
        std::net::TcpListener::bind(("127.0.0.1", rt.liveboard_port)).is_err(),
        "the Liveboard port is taken by the runtime"
    );
    // A second runtime cannot start while the first holds the lock.
    let second = start_runtime(paths.clone(), test_config(), options(home.path(), None)).await;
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
