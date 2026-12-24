//! ReceiveFile against a stand-in relay on loopback: the upload link, what
//! ends up on disk, and what is recorded. The relay's own side is tested in
//! `relay/test/upload.test.mjs`.

mod common;

use std::path::Path;

use clodex::daemon::{Runtime, ServeOptions, start_runtime};
use clodex::events::Status;
use clodex::history::{History, Query};
use clodex::paths::Paths;
use clodex::tools::receive::{MAX_FILE_BYTES, hex};
use common::relay::FakeRelay;
use common::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SECRET: &str = "test-device-secret-0123456789";

struct Setup {
    relay: FakeRelay,
    runtime: Runtime,
    paths: Paths,
    /// Where files are received, apart from clodex's own files.
    work: tempfile::TempDir,
    _home: tempfile::TempDir,
}

async fn setup() -> Setup {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let relay = FakeRelay::start(SECRET).await;
    let paths = Paths::under(home.path());
    paths.ensure().unwrap();
    std::fs::write(paths.relay_secret_file(), SECRET).unwrap();
    let mut config = test_config();
    config.relay_url = relay.url.clone();
    let runtime = start_runtime(
        paths.clone(),
        config,
        ServeOptions {
            start_dir: work.path().to_path_buf(),
            ttl: None,
            relay_url: Some(relay.url.clone()),
            automatic_updates: false,
            copy_liveboard_links: false,
        },
    )
    .await
    .unwrap();
    relay.wait_connected().await;
    Setup {
        relay,
        runtime,
        paths,
        work,
        _home: home,
    }
}

impl Setup {
    /// Call ReceiveFile for `body`; `extra` overrides arguments.
    async fn call(&self, path: &str, body: &[u8], extra: Value) -> (bool, String) {
        let mut args = json!({
            "file_path": path, "size": body.len(), "sha256": hex(&Sha256::digest(body)),
        });
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        let reply = self
            .relay
            .call_tool("ReceiveFile", args, "v1.receive")
            .await;
        let result = &reply["result"];
        (
            result["isError"].as_bool().unwrap(),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    /// The upload URL ReceiveFile returns for `body`.
    async fn link(&self, path: &str, body: &[u8], extra: Value) -> String {
        let (is_error, text) = self.call(path, body, extra).await;
        assert!(!is_error, "{text}");
        let url = text
            .split('\'')
            .find(|part| part.starts_with("http"))
            .unwrap_or_else(|| panic!("no URL in: {text}"));
        assert!(url.starts_with(&format!("{}/upload/", self.relay.url)));
        assert_eq!(self.relay.upload_size(url), Some(body.len() as u64));
        url.to_owned()
    }

    async fn stop(self) {
        self.runtime.shutdown.cancel();
        self.runtime.wait().await.unwrap();
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_file_is_saved_once_it_is_complete_and_the_link_is_used_up() {
    let s = setup().await;
    let body: Vec<u8> = (0..1_500_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let url = s.link("new folder/report.pdf", &body, json!({})).await;
    let target = s.work.path().join("new folder").join("report.pdf");
    assert!(!target.exists(), "nothing is saved before the upload");

    let recorded = |s: &Setup| s.runtime.engine.recorder.history().unwrap().clone();
    let waiting = recorded(&s)
        .list(&Query {
            limit: 10,
            ..Query::default()
        })
        .unwrap();
    assert_eq!(waiting[0].tool, "ReceiveFile");
    assert_eq!(waiting[0].status, Status::Background);

    let (status, text) = s.relay.send_file(&url, &body).await;
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("Saved 1500000 bytes"), "{text}");
    assert!(std::fs::read(&target).unwrap() == body);
    assert_eq!(names(target.parent().unwrap()), ["report.pdf"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The same permissions as any other new file, not a private temp file's.
        let plain = s.work.path().join("plain");
        std::fs::write(&plain, "").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode();
        assert_eq!(mode(&target), mode(&plain));
    }

    let done = recorded(&s)
        .list(&Query {
            limit: 10,
            ..Query::default()
        })
        .unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].status, Status::Ok);
    let token = url.rsplit('/').next().unwrap();
    assert!(!serde_json::to_string(&done).unwrap().contains(token));

    let (status, text) = s.relay.send_file(&url, &body).await;
    assert_eq!(status, 410, "{text}");
    s.stop().await;
}

#[tokio::test]
async fn wrong_bytes_are_not_saved_and_the_link_can_be_retried() {
    let s = setup().await;
    let url = s.link("a.bin", b"expected", json!({})).await;
    for (bytes, reason) in [
        (&b"exp3cted"[..], "do not match the SHA-256"),
        (&b"short"[..], "only 5 of 8 bytes"),
        (&b"much too long"[..], "more than the announced 8 bytes"),
    ] {
        let (status, text) = s.relay.send_file(&url, bytes).await;
        assert_eq!(status, 422);
        assert!(text.contains(reason), "{text}");
        assert!(names(s.work.path()).is_empty(), "nothing is left behind");
    }
    let (status, _) = s.relay.send_file(&url, b"expected").await;
    assert_eq!(status, 200);
    assert_eq!(
        std::fs::read(s.work.path().join("a.bin")).unwrap(),
        b"expected"
    );

    // An empty file is a file too.
    let url = s.link("empty", b"", json!({})).await;
    assert_eq!(s.relay.send_file(&url, b"").await.0, 200);
    assert_eq!(std::fs::read(s.work.path().join("empty")).unwrap(), b"");
    s.stop().await;
}

#[tokio::test]
async fn existing_files_are_only_replaced_on_request() {
    let s = setup().await;
    let target = s.work.path().join("keep.txt");
    std::fs::write(&target, "mine").unwrap();
    let (is_error, text) = s.call("keep.txt", b"new", json!({})).await;
    assert!(is_error && text.contains("already exists"), "{text}");

    // A file that appears while the link is waiting is safe too.
    let url = s.link("later.txt", b"new", json!({})).await;
    std::fs::write(s.work.path().join("later.txt"), "mine").unwrap();
    let (status, text) = s.relay.send_file(&url, b"new").await;
    assert!(status == 422 && text.contains("already exists"), "{text}");
    assert_eq!(names(s.work.path()), ["keep.txt", "later.txt"]);

    let url = s.link("keep.txt", b"new", json!({"overwrite": true})).await;
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "mine");
    assert_eq!(s.relay.send_file(&url, b"new").await.0, 200);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    s.stop().await;
}

#[tokio::test]
async fn impossible_requests_are_refused_before_a_link_is_made() {
    let s = setup().await;
    std::fs::create_dir(s.work.path().join("folder")).unwrap();
    for (path, extra, reason) in [
        ("folder", json!({}), "is a directory"),
        ("not-there/", json!({}), "is a directory"),
        ("a", json!({"sha256": "abc"}), "64 hexadecimal"),
        ("a", json!({"size": MAX_FILE_BYTES + 1}), "too large"),
    ] {
        let (is_error, text) = s.call(path, b"x", extra).await;
        assert!(is_error && text.contains(reason), "{path}: {text}");
    }
    // A relay deployed before ReceiveFile existed.
    s.relay.without_uploads();
    let (is_error, text) = s.call("a", b"x", json!({})).await;
    assert!(is_error && text.contains("`clodex setup`"), "{text}");
    s.stop().await;
}

#[tokio::test]
async fn stopping_clodex_closes_waiting_links() {
    let s = setup().await;
    s.link("never.txt", b"x", json!({})).await;
    let paths = s.paths.clone();
    let Setup { runtime, _home, .. } = s;
    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
    let calls = History::open(&paths.history_db())
        .unwrap()
        .list(&Query {
            limit: 10,
            ..Query::default()
        })
        .unwrap();
    assert_eq!(calls[0].status, Status::Interrupted);
}
