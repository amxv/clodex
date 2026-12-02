//! Automatic updates against a running runtime: the runtime refuses to stop
//! while a tool call or command runs or before the idle window has passed,
//! and the update worker installs a checked release and starts clodex again
//! in the same folder with the time it had left. Unix only: the stand-in
//! release binary is a shell script (Windows swaps are unit-tested in
//! `update::install`).
#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use clodex::daemon::{Runtime, ServeOptions, start_runtime};
use clodex::paths::Paths;
use clodex::update::worker::{self, Log, Mode, Options};
use clodex::update::{OutcomeKind, UpdateState};
use common::*;
use serde_json::{Value, json};

/// These tests fork commands (tar, the fake release binary, Bash) while
/// holding locks and binding ports; a fork in a parallel test briefly
/// inherits those descriptors. Run them one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

async fn start(paths: &Paths, work: &Path, ttl: Option<Duration>) -> Runtime {
    start_runtime(
        paths.clone(),
        test_config(),
        ServeOptions {
            start_dir: work.to_path_buf(),
            ttl,
            relay_url: None,
            automatic_updates: false,
            copy_liveboard_links: false,
        },
    )
    .await
    .unwrap()
}

async fn update_stop(runtime: &Runtime, min_idle_ms: i64) -> Value {
    let rt = &runtime.runtime_file;
    client()
        .post(rt.control_url("/control/update-stop"))
        .bearer_auth(&rt.control_token)
        .json(&json!({"min_idle_ms": min_idle_ms, "version": "9.9.9"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn sleep_command(secs: u32) -> String {
    format!("sleep {secs}")
}

async fn kill_background(runtime: &Runtime) {
    for job in runtime.engine.tasks.running() {
        job.kill().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runtime_stops_for_an_update_only_when_idle() {
    let _serial = SERIAL.lock().await;
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let runtime = start(&paths, home.path(), None).await;
    if runtime.engine.shell.is_err() {
        eprintln!("skipping: no Bash");
        return;
    }

    // A tool call in progress.
    let mcp = runtime.mcp.clone();
    let call = tokio::spawn(async move {
        call_tool(&mcp, "Bash", json!({"command": sleep_command(2)}), "v1.a").await
    });
    tokio::time::sleep(Duration::from_millis(700)).await;
    let busy = update_stop(&runtime, 0).await;
    assert_eq!(busy["stopping"], false, "{busy}");
    assert!(
        busy["reason"].as_str().unwrap().contains("tool call"),
        "{busy}"
    );
    call.await.unwrap();

    // A background command still running, long after the call returned.
    let started = call_tool(
        &runtime.mcp,
        "Bash",
        json!({"command": sleep_command(60), "run_in_background": true}),
        "v1.a",
    )
    .await;
    assert_eq!(started["result"]["isError"], false, "{started}");
    let busy = update_stop(&runtime, 0).await;
    assert_eq!(busy["stopping"], false);
    assert!(
        busy["reason"].as_str().unwrap().contains("command"),
        "{busy}"
    );
    let status = runtime.engine.activity_snapshot();
    assert_eq!(status.running_commands, 1);

    // Nothing runs, but something ran just now: the idle window is not over.
    kill_background(&runtime).await;
    let busy = update_stop(&runtime, 60_000).await;
    assert_eq!(busy["stopping"], false);
    assert!(
        busy["reason"].as_str().unwrap().contains("needs 60s idle"),
        "{busy}"
    );

    // Idle long enough (a zero window here): it stops, and a call arriving
    // now is told to retry instead of being cut off.
    let ok = update_stop(&runtime, 0).await;
    assert_eq!(ok["stopping"], true, "{ok}");
    let late = call_tool(&runtime.mcp, "Bash", json!({"command": "echo hi"}), "v1.a").await;
    assert_eq!(late["result"]["isError"], true);
    assert!(
        late["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("restarting to install an update"),
        "{late}"
    );
    let reason = runtime.wait().await.unwrap();
    assert_eq!(reason, "restarting to install clodex v9.9.9");
}

/// A stand-in GitHub: the latest-release API and one release whose binary
/// is a script that reports its version and records how it was started.
struct FakeReleases {
    url: String,
    _dir: tempfile::TempDir,
}

const NEW_VERSION: &str = "99.0.0";

async fn fake_releases(compat: Option<&str>) -> FakeReleases {
    use axum::Router;
    use axum::routing::get;

    let target = clodex::update::target().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(format!("clodex-{target}"));
    std::fs::create_dir_all(&root).unwrap();
    let compat_line = compat
        .map(|c| format!("  __relay-compat) echo '{c}' ;;\n"))
        .unwrap_or_default();
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\n  --version) echo \"clodex {NEW_VERSION}\" ;;\n{compat_line}  start) printf '%s\\n' \"$@\" > \"$(dirname \"$0\")/started\" ;;\nesac\n"
    );
    let binary = root.join("clodex");
    std::fs::write(&binary, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let asset = clodex::update::asset_name(target);
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(dir.path().join(&asset))
        .arg("-C")
        .arg(dir.path())
        .arg(format!("clodex-{target}"))
        .status()
        .unwrap();
    assert!(status.success());
    let archive = std::fs::read(dir.path().join(&asset)).unwrap();
    let sum = clodex::update::release::sha256_file(&dir.path().join(&asset)).unwrap();
    let sums = format!("{sum}  {asset}\n{}  clodex-other.zip\n", "0".repeat(64));

    let app = Router::new()
        .route(
            "/latest",
            get(|| async { axum::Json(json!({"tag_name": format!("v{NEW_VERSION}")})) }),
        )
        .route(
            &format!("/download/v{NEW_VERSION}/SHA256SUMS"),
            get(move || async move { sums }),
        )
        .route(
            &format!("/download/v{NEW_VERSION}/{asset}"),
            get(move || async move { archive }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    FakeReleases { url, _dir: dir }
}

fn options(releases: &FakeReleases, mode: Mode, bin: &Path, idle: Duration) -> Options {
    Options {
        mode,
        install_dir: bin.to_path_buf(),
        idle_window: idle,
        source: clodex::update::release::Source {
            latest_url: format!("{}/latest", releases.url),
            download_url: format!("{}/download", releases.url),
        },
    }
}

fn install_dir(root: &Path) -> PathBuf {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("clodex"), "old").unwrap();
    bin
}

fn binary(bin: &Path) -> String {
    std::fs::read_to_string(bin.join("clodex")).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_worker_waits_for_idle_then_restarts_in_the_same_folder_with_the_time_left() {
    let _serial = SERIAL.lock().await;
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(&home.path().join("clodex"));
    let work = clodex::paths::canonical_path(home.path())
        .unwrap()
        .join("my project");
    std::fs::create_dir_all(&work).unwrap();
    let bin = install_dir(home.path());
    let releases = fake_releases(None).await;
    let runtime = start(&paths, &work, Some(Duration::from_secs(3600))).await;
    let id = runtime.runtime_file.runtime_id.clone();
    let auto = |idle| {
        options(
            &releases,
            Mode::Auto {
                runtime: Some(id.clone()),
            },
            &bin,
            idle,
        )
    };
    let mut log = Log::new(&paths, false);

    // A background command runs: the release is downloaded and checked,
    // but clodex keeps running and nothing is installed.
    call_tool(
        &runtime.mcp,
        "Bash",
        json!({"command": sleep_command(60), "run_in_background": true}),
        "v1.b",
    )
    .await;
    let kind = worker::run(&paths, &auto(Duration::ZERO), &mut log)
        .await
        .unwrap();
    assert_eq!(kind, OutcomeKind::Waiting);
    assert_eq!(binary(&bin), "old");
    assert!(clodex::lifecycle::running(&paths).await.unwrap().is_some());
    let state = UpdateState::load(&paths);
    assert_eq!(state.latest_version.as_deref(), Some(NEW_VERSION));
    assert!(
        state
            .outcome
            .unwrap()
            .message
            .contains("command(s) still running")
    );

    // Quiet, but not for the whole window yet.
    kill_background(&runtime).await;
    let kind = worker::run(&paths, &auto(Duration::from_secs(600)), &mut log)
        .await
        .unwrap();
    assert_eq!(kind, OutcomeKind::Waiting);
    assert_eq!(binary(&bin), "old");

    // A worker that some other process started never stops this runtime.
    let stranger = options(
        &releases,
        Mode::Auto { runtime: None },
        &bin,
        Duration::ZERO,
    );
    let kind = worker::run(&paths, &stranger, &mut log).await.unwrap();
    assert_eq!(kind, OutcomeKind::Waiting);
    assert_eq!(binary(&bin), "old");

    // Idle for the window: stop, install, start again.
    let kind = worker::run(&paths, &auto(Duration::ZERO), &mut log)
        .await
        .unwrap();
    assert_eq!(kind, OutcomeKind::Installed);
    let reason = tokio::time::timeout(Duration::from_secs(5), runtime.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reason,
        format!("restarting to install clodex v{NEW_VERSION}")
    );
    assert!(binary(&bin).contains(NEW_VERSION));
    let started = std::fs::read_to_string(bin.join("started")).unwrap();
    let args: Vec<&str> = started.lines().collect();
    assert_eq!(args[0], "start");
    assert_eq!(args[1], work.to_string_lossy());
    assert_eq!(args[2], "--ttl");
    let secs: u64 = args[3].strip_suffix('s').unwrap().parse().unwrap();
    assert!(
        (3500..3600).contains(&secs),
        "the remaining time, not a new hour: {secs}s"
    );
    let state = UpdateState::load(&paths);
    assert_eq!(state.outcome.unwrap().kind, OutcomeKind::Installed);
    assert!(!paths.update_dir().exists(), "downloads are cleaned up");
    let log = std::fs::read_to_string(paths.update_log()).unwrap();
    assert!(log.contains("checksum verified"), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_clodex_is_updated_and_stays_stopped() {
    let _serial = SERIAL.lock().await;
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(&home.path().join("clodex"));
    let bin = install_dir(home.path());
    let releases = fake_releases(None).await;
    let mut log = Log::new(&paths, false);
    let opts = options(
        &releases,
        Mode::Auto { runtime: None },
        &bin,
        Duration::from_secs(600),
    );
    let kind = worker::run(&paths, &opts, &mut log).await.unwrap();
    assert_eq!(kind, OutcomeKind::Installed);
    assert!(binary(&bin).contains(NEW_VERSION));
    assert!(
        !bin.join("started").exists(),
        "a stopped clodex stays stopped"
    );

    // Opted out: the automatic worker does nothing.
    clodex::autostart::set_automatic_updates(&paths, false).unwrap();
    std::fs::write(bin.join("clodex"), "old").unwrap();
    worker::run(&paths, &opts, &mut log).await.unwrap();
    assert_eq!(binary(&bin), "old");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_checksum_installs_nothing_and_is_reported() {
    let _serial = SERIAL.lock().await;
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(&home.path().join("clodex"));
    let bin = install_dir(home.path());
    let releases = fake_releases(None).await;
    let mut opts = options(
        &releases,
        Mode::Auto { runtime: None },
        &bin,
        Duration::ZERO,
    );
    // A release server whose SHA256SUMS does not match: point downloads at a
    // path that serves a different checksum file.
    let target = clodex::update::target().unwrap();
    let asset = clodex::update::asset_name(target);
    let bad = {
        use axum::Router;
        use axum::routing::get;
        let sums = format!("{}  {asset}\n", "1".repeat(64));
        let real = format!("{}/download/v{NEW_VERSION}/{asset}", releases.url);
        let app = Router::new()
            .route(
                &format!("/v{NEW_VERSION}/SHA256SUMS"),
                get(move || async move { sums }),
            )
            .route(
                &format!("/v{NEW_VERSION}/{asset}"),
                get(
                    move || async move { reqwest::get(real).await.unwrap().bytes().await.unwrap() },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    };
    opts.source.download_url = bad;
    let mut log = Log::new(&paths, false);
    let err = worker::run(&paths, &opts, &mut log).await.unwrap_err();
    assert!(format!("{err:#}").contains("checksum mismatch"), "{err:#}");
    assert_eq!(binary(&bin), "old");
    let outcome = UpdateState::load(&paths).outcome.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Failed);
    let summary =
        clodex::update::summary(&UpdateState::load(&paths), true, None, &paths.update_log());
    assert!(summary.notices[0].contains("checksum mismatch"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_that_needs_a_newer_relay_is_held_back() {
    let _serial = SERIAL.lock().await;
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(&home.path().join("clodex"));
    paths.ensure().unwrap();
    let relay = common::relay::FakeRelay::start("secret-0123456789").await;
    std::fs::write(paths.relay_secret_file(), "secret-0123456789").unwrap();
    let mut config = test_config();
    config.relay_url = relay.url.clone();
    config.save(&paths).unwrap();
    let bin = install_dir(home.path());
    // The new release speaks only link protocol 2; the deployed relay is 1.
    let releases = fake_releases(Some(
        r#"{"min_relay_protocol":2,"relay_protocol":2,"relay_build":"new"}"#,
    ))
    .await;
    let opts = options(
        &releases,
        Mode::Auto { runtime: None },
        &bin,
        Duration::ZERO,
    );
    let mut log = Log::new(&paths, false);
    let kind = worker::run(&paths, &opts, &mut log).await.unwrap();
    assert_eq!(kind, OutcomeKind::HeldBack);
    assert_eq!(binary(&bin), "old", "the working install is kept");
    let state = UpdateState::load(&paths);
    let summary = clodex::update::summary(&state, true, None, &paths.update_log());
    assert!(
        summary.notices.iter().any(|n| n.contains("clodex setup")),
        "{summary:?}"
    );
    // Held back: the schedule does not retry it every few minutes.
    let due = clodex::update::due(
        &state,
        true,
        clodex::duration::now_ms(),
        &clodex::update::current_version(),
        None,
        Duration::ZERO,
        Duration::ZERO,
    );
    assert_eq!(due, None);

    // `clodex update` (by hand) installs it and says to run setup.
    let manual = options(&releases, Mode::Manual, &bin, Duration::ZERO);
    let kind = worker::run(&paths, &manual, &mut log).await.unwrap();
    assert_eq!(kind, OutcomeKind::Installed);
    assert!(binary(&bin).contains(NEW_VERSION));
    let state = UpdateState::load(&paths);
    assert!(state.relay_notice.unwrap().contains("clodex setup"));
}
