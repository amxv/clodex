//! When automatic updates run: the runtime's own loop while clodex runs, and
//! `clodex update --background` (the macOS menu bar's timer) while it is
//! stopped. Both only start a detached worker; the worker does the rest.

use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

use super::worker::UpdateLock;
use super::{Due, UpdateState, current_version, due, idle_window, poll_interval, retry_interval};
use crate::duration::now_ms;
use crate::paths::Paths;
use crate::tools::Engine;

/// Start a detached `clodex update --worker`, logging to `update.log`.
pub fn spawn_worker(paths: &Paths, runtime: Option<&str>) -> Result<()> {
    let exe = super::install::current_exe()?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.update_log())
        .context("open update.log")?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("update").arg("--worker");
    if let Some(runtime) = runtime {
        cmd.arg("--runtime").arg(runtime);
    }
    // Not inside a folder the user may want to delete or unmount.
    cmd.current_dir(&paths.state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    crate::lifecycle::detach(&mut cmd);
    let mut child = cmd.spawn().context("start the update worker")?;
    // Reap it when it exits (it may outlive this process, which is fine).
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The runtime's loop: every [`poll_interval`], start a worker if a daily
/// check is due, or if a newer release is waiting and nothing has run for
/// [`idle_window`].
pub fn run_in_runtime(
    paths: Paths,
    engine: Arc<Engine>,
    runtime_id: String,
    shutdown: CancellationToken,
) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(poll_interval()) => {}
                _ = shutdown.cancelled() => break,
            }
            let enabled = crate::autostart::load(&paths)
                .map(|p| p.automatic_updates)
                .unwrap_or(false);
            let state = UpdateState::load(&paths);
            let activity = engine.activity_snapshot();
            let reason = due(
                &state,
                enabled,
                now_ms(),
                &current_version(),
                Some(&activity),
                idle_window(),
                retry_interval(),
            );
            let Some(reason) = reason else { continue };
            if !UpdateLock::is_free(&paths) {
                continue;
            }
            tracing::info!(?reason, "starting the update worker");
            if let Err(e) = spawn_worker(&paths, Some(&runtime_id)) {
                tracing::warn!(error = %format!("{e:#}"), "could not start the update worker");
            }
        }
    });
}

/// `clodex update --background`: while clodex is stopped, start a worker if
/// one is due. A running clodex schedules its own updates.
pub async fn background(paths: &Paths) -> Result<Option<Due>> {
    if crate::lifecycle::running(paths).await?.is_some() {
        return Ok(None);
    }
    // An updater from before 0.5.1 may have just installed this release.
    if UpdateLock::is_free(paths)
        && let Some(moved) = crate::layout::adopt_or_warn()
    {
        // The menu bar app that asked is replaced by one that asks again.
        moved.reopen_menubar();
        return Ok(None);
    }
    let enabled = crate::autostart::load(paths)?.automatic_updates;
    let state = UpdateState::load(paths);
    let reason = due(
        &state,
        enabled,
        now_ms(),
        &current_version(),
        None,
        idle_window(),
        retry_interval(),
    );
    if reason.is_some() && UpdateLock::is_free(paths) {
        spawn_worker(paths, None)?;
        return Ok(reason);
    }
    Ok(None)
}
