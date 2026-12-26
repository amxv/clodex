//! One update attempt, from `clodex update` (manual) or the detached
//! `clodex update --worker` (automatic): look up the latest release,
//! download and check it, make sure it works with the deployed relay, stop
//! clodex only if it is idle, install, and start clodex again where it was.

use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use semver::Version;

use super::release::{self, Compat};
use super::{Outcome, OutcomeKind, UpdateState, binary_name, current_version, install, target};
use crate::config::Config;
use crate::duration::{format_utc, now_ms};
use crate::lifecycle;
use crate::paths::Paths;
use crate::runtime_file::RuntimeFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// `clodex update`: the user asked. Stops a running clodex only if no
    /// tool call or command is in progress.
    Manual,
    /// The automatic worker. `runtime` is the runtime that started it; a
    /// worker started while clodex was stopped never stops a runtime.
    Auto { runtime: Option<String> },
}

/// What one attempt may do.
#[derive(Debug, Clone)]
pub struct Options {
    pub mode: Mode,
    /// The directory of the installed `clodex` binary (inside `Clodex.app` on macOS).
    pub install_dir: PathBuf,
    /// How long a running clodex must have been idle (automatic mode).
    pub idle_window: Duration,
    pub source: release::Source,
}

impl Options {
    /// For the installed binary, with the default (or overridden) settings.
    pub fn for_install(mode: Mode) -> Result<Self> {
        Ok(Self {
            mode,
            install_dir: install::install_dir()?,
            idle_window: super::idle_window(),
            source: release::Source::from_env(),
        })
    }
}

/// Progress goes to `update.log`, and to the terminal for `clodex update`.
pub struct Log {
    file: Option<File>,
    echo: bool,
}

impl Log {
    pub fn new(paths: &Paths, echo: bool) -> Self {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(paths.update_log())
            .ok();
        Self { file, echo }
    }

    pub fn say(&mut self, message: &str) {
        if self.echo {
            println!("{message}");
        }
        if let Some(file) = &mut self.file {
            let _ = writeln!(
                file,
                "{} [{}] {message}",
                format_utc(now_ms()),
                std::process::id()
            );
        }
    }
}

/// Held while an update runs; only one may run at a time.
pub struct UpdateLock {
    _file: File,
}

impl UpdateLock {
    pub fn acquire(paths: &Paths) -> Result<Self> {
        use fs2::FileExt;
        paths.ensure()?;
        // A process forked elsewhere in this program can briefly hold a
        // just-released lock (it inherits the descriptor until it execs), so
        // a busy lock is retried for a moment before giving up.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(paths.update_lock())
                .context("open the update lock")?;
            if file.try_lock_exclusive().is_ok() {
                return Ok(Self { _file: file });
            }
            if Instant::now() > deadline {
                bail!("another clodex update is already running");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn is_free(paths: &Paths) -> bool {
        Self::acquire(paths).is_ok()
    }
}

/// Where and how long clodex ran before the update stopped it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPlan {
    pub start_dir: PathBuf,
    /// The original deadline (ms); the restart keeps it, never extends it.
    pub expires_at: Option<i64>,
}

impl RestartPlan {
    pub fn of(runtime: &RuntimeFile) -> Self {
        Self {
            start_dir: PathBuf::from(&runtime.start_dir),
            expires_at: runtime.expires_at,
        }
    }

    /// Arguments for `clodex start` at `now`; `None` once the time limit has
    /// run out (clodex would have stopped by now anyway).
    pub fn start_args(&self, now: i64) -> Option<Vec<OsString>> {
        let mut args: Vec<OsString> = vec!["start".into(), self.start_dir.clone().into()];
        if let Some(expires_at) = self.expires_at {
            let left = (expires_at - now) / 1000;
            if left < 1 {
                return None;
            }
            args.push("--ttl".into());
            args.push(format!("{left}s").into());
        }
        Some(args)
    }
}

/// Record and return a failed attempt.
fn failed(
    paths: &Paths,
    log: &mut Log,
    version: Option<&Version>,
    message: String,
) -> anyhow::Error {
    log.say(&format!("failed: {message}"));
    let _ = UpdateState::update(paths, |s| {
        s.outcome = Some(Outcome {
            at: now_ms(),
            kind: OutcomeKind::Failed,
            message: message.clone(),
            version: version.map(Version::to_string),
        });
    });
    anyhow!(message)
}

fn record(paths: &Paths, kind: OutcomeKind, version: &Version, message: &str) {
    let _ = UpdateState::update(paths, |s| {
        s.outcome = Some(Outcome {
            at: now_ms(),
            kind,
            message: message.to_owned(),
            version: Some(version.to_string()),
        });
    });
}

/// The deployed relay's status, `None` when clodex is not set up.
async fn relay_status(paths: &Paths) -> Option<Result<crate::relay::RelayStatus>> {
    let config = Config::load(paths).ok()?;
    let secret = crate::relay::load_secret(paths).ok().flatten()?;
    let result = async {
        crate::relay::DeviceApi::new(&config.relay_url, secret)?
            .status()
            .await
    }
    .await;
    Some(result)
}

/// Run one update attempt. Returns what it did.
pub async fn run(paths: &Paths, options: &Options, log: &mut Log) -> Result<OutcomeKind> {
    let _lock = UpdateLock::acquire(paths)?;
    let mode = &options.mode;
    let manual = *mode == Mode::Manual;
    let dir = &options.install_dir;
    install::clean_leftovers(dir);
    if let Some(app) = crate::layout::bundle_of(&dir.join(binary_name()))
        && let Some(parent) = app.parent()
    {
        install::clean_leftovers(parent);
    }
    let current = current_version();

    if let Mode::Auto { runtime } = mode {
        if !crate::autostart::load(paths)?.automatic_updates {
            log.say("automatic updates are off; nothing to do");
            return Ok(OutcomeKind::UpToDate);
        }
        let running = lifecycle::running(paths).await?;
        if let Some(rt) = &running
            && runtime.as_deref() != Some(rt.runtime_id.as_str())
        {
            // The runtime installs its own updates, with its own environment.
            log.say("clodex is running; its runtime installs the update when idle");
            return Ok(OutcomeKind::Waiting);
        }
    }

    let target = target().context("clodex publishes no releases for this platform")?;
    let client = release::client()?;
    let latest = match release::latest(&client, &options.source).await {
        Ok(v) => v,
        Err(e) => return Err(failed(paths, log, None, format!("{e:#}"))),
    };
    let relay = relay_status(paths).await;
    let local_notice = match &relay {
        Some(Ok(status)) => {
            let compat = Compat::local();
            match crate::relay::relay_notice(status, compat.protocols(), &compat.relay_build) {
                Ok(notice) => notice,
                Err(notice) => Some(notice),
            }
        }
        _ => None,
    };
    UpdateState::update(paths, |s| {
        s.last_check_at = Some(now_ms());
        s.latest_version = Some(latest.to_string());
        if relay.as_ref().is_some_and(|r| r.is_ok()) {
            s.relay_notice = local_notice.clone();
        }
    })?;
    if latest <= current {
        let message = if latest == current {
            format!("clodex v{current} is up to date")
        } else {
            format!("clodex v{current} is newer than the latest release v{latest}; not downgrading")
        };
        log.say(&message);
        record(paths, OutcomeKind::UpToDate, &current, &message);
        return Ok(OutcomeKind::UpToDate);
    }

    UpdateState::update(paths, |s| s.last_attempt_at = Some(now_ms()))?;
    log.say(&format!("downloading clodex v{latest} ({target})"));
    let work = paths.update_dir().join(format!("v{latest}"));
    let archive = match release::download(&client, &options.source, &latest, target, &work).await {
        Ok(a) => a,
        Err(e) => return Err(failed(paths, log, Some(&latest), format!("{e:#}"))),
    };
    log.say("checksum verified against SHA256SUMS");
    let staged = match release::unpack(&archive, target, &latest, &work.join("unpacked")) {
        Ok(s) => s,
        Err(e) => return Err(failed(paths, log, Some(&latest), format!("{e:#}"))),
    };

    // The relay only changes with `clodex setup`, so the new version must
    // work with the one deployed now.
    let mut after_notice = None;
    match &relay {
        None => {}
        Some(Err(e)) if manual => {
            log.say(&format!(
                "warning: could not check your relay ({e:#}); installing anyway"
            ));
        }
        Some(Err(e)) => {
            return Err(failed(
                paths,
                log,
                Some(&latest),
                format!("could not check that v{latest} works with your relay: {e:#}"),
            ));
        }
        Some(Ok(status)) => {
            let compat = &staged.compat;
            match crate::relay::relay_notice(status, compat.protocols(), &compat.relay_build) {
                Ok(notice) => after_notice = notice,
                Err(_) if !manual => {
                    let message = format!(
                        "clodex v{latest} needs a newer relay than the one deployed. Your connector keeps working on v{current}. To move to v{latest}, run `clodex update` and then `clodex setup`."
                    );
                    log.say(&message);
                    record(paths, OutcomeKind::HeldBack, &latest, &message);
                    return Ok(OutcomeKind::HeldBack);
                }
                Err(notice) => {
                    log.say(&format!(
                        "warning: v{latest} needs a newer relay. Run `clodex setup` right after this update."
                    ));
                    after_notice = Some(notice);
                }
            }
        }
    }

    let plan = match lifecycle::running(paths).await? {
        None => None,
        Some(rt) => {
            if let Mode::Auto { runtime } = mode
                && runtime.as_deref() != Some(rt.runtime_id.as_str())
            {
                log.say("clodex was started meanwhile; its runtime installs the update when idle");
                return Ok(OutcomeKind::Waiting);
            }
            let min_idle_ms = if manual {
                0
            } else {
                options.idle_window.as_millis() as i64
            };
            if let Err(reason) = request_stop(&rt, min_idle_ms, &latest).await {
                if manual {
                    return Err(failed(
                        paths,
                        log,
                        Some(&latest),
                        format!(
                            "clodex is busy ({reason}). Try again when it is done, or stop it first."
                        ),
                    ));
                }
                let message = format!(
                    "v{latest} is downloaded and installs once clodex has been idle for {} ({reason})",
                    crate::duration::format_duration(options.idle_window)
                );
                log.say(&message);
                record(paths, OutcomeKind::Waiting, &latest, &message);
                return Ok(OutcomeKind::Waiting);
            }
            log.say(&format!(
                "clodex was idle; stopped it (started in {}) to install v{latest}",
                rt.start_dir
            ));
            wait_stopped(paths, &rt).await;
            Some(RestartPlan::of(&rt))
        }
    };

    let installed = install::install(&staged, dir);
    let exe = dir.join(binary_name());
    let restart = plan.as_ref().map(|plan| restart(&exe, plan, log));
    if let Err(e) = installed {
        return Err(failed(
            paths,
            log,
            Some(&latest),
            format!("could not install v{latest}, kept v{current}: {e:#}"),
        ));
    }
    let _ = std::fs::remove_dir_all(paths.update_dir());
    UpdateState::update(paths, |s| s.relay_notice = after_notice.clone())?;
    if let Some(Err(e)) = restart {
        return Err(failed(
            paths,
            log,
            Some(&latest),
            format!("installed v{latest}, but could not start clodex again: {e:#}"),
        ));
    }
    let message = format!("updated clodex from v{current} to v{latest}");
    log.say(&message);
    record(paths, OutcomeKind::Installed, &latest, &message);
    if let Some(notice) = after_notice {
        log.say(&notice);
    }
    Ok(OutcomeKind::Installed)
}

/// Ask the runtime to stop if it has been idle for `min_idle_ms`. `Err`
/// carries why it is busy.
async fn request_stop(
    rt: &RuntimeFile,
    min_idle_ms: i64,
    version: &Version,
) -> std::result::Result<(), String> {
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?
        .post(rt.control_url("/control/update-stop"))
        .bearer_auth(&rt.control_token)
        .json(&serde_json::json!({"min_idle_ms": min_idle_ms, "version": version.to_string()}))
        .send()
        .await
        .map_err(|e| format!("could not reach the runtime: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "the running clodex v{} cannot be stopped for an update (HTTP {}); stop it with `clodex stop`",
            rt.version,
            response.status()
        ));
    }
    let body: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
    if body["stopping"] == true {
        Ok(())
    } else {
        Err(body["reason"].as_str().unwrap_or("busy").to_owned())
    }
}

/// Wait for the runtime to exit (it holds its lock until then).
async fn wait_stopped(paths: &Paths, rt: &RuntimeFile) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if lifecycle::running(paths).await.ok().flatten().is_none()
            && lifecycle::lock_is_free(paths)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    crate::process_tree::kill_pid_tree(rt.pid);
    RuntimeFile::remove(paths);
    for _ in 0..50 {
        if lifecycle::lock_is_free(paths) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Start clodex again with the updated binary, in the same folder with the
/// same remaining time limit.
fn restart(exe: &Path, plan: &RestartPlan, log: &mut Log) -> Result<()> {
    let Some(args) = plan.start_args(now_ms()) else {
        log.say("clodex's time limit ran out during the update; leaving it stopped");
        return Ok(());
    };
    log.say(&format!(
        "starting clodex again: {} {}",
        exe.display(),
        args.iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    ));
    let output = std::process::Command::new(exe)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("run {}", exe.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    log.say(text.trim());
    if !output.status.success() {
        bail!("`clodex start` failed: {}", text.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_keeps_the_folder_and_the_remaining_time_limit() {
        let plan = RestartPlan {
            start_dir: PathBuf::from("/work/project"),
            expires_at: Some(10_000_000),
        };
        let args = |now| {
            plan.start_args(now).map(|a| {
                a.into_iter()
                    .map(|s| s.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            })
        };
        // 90 minutes left: restart with 90 minutes, not the original TTL.
        assert_eq!(
            args(10_000_000 - 5_400_000).unwrap(),
            ["start", "/work/project", "--ttl", "5400s"]
        );
        assert_eq!(args(10_000_000 - 1_500).unwrap()[3], "1s");
        // Ran out during the update: stay stopped.
        assert_eq!(args(10_000_000 - 999), None);
        assert_eq!(args(10_000_001), None);
        let forever = RestartPlan {
            start_dir: PathBuf::from("/work/project"),
            expires_at: None,
        };
        assert_eq!(forever.start_args(0).unwrap().len(), 2);
    }

    #[test]
    fn restart_plan_comes_from_the_runtime_file() {
        let rt = RuntimeFile {
            pid: 1,
            runtime_id: "r".into(),
            version: "0.2.0".into(),
            started_at: 0,
            expires_at: Some(42),
            start_dir: "/a b/c".into(),
            liveboard_port: 1,
            control_token: "t".into(),
        };
        assert_eq!(
            RestartPlan::of(&rt),
            RestartPlan {
                start_dir: PathBuf::from("/a b/c"),
                expires_at: Some(42)
            }
        );
    }

    #[test]
    fn only_one_update_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let held = UpdateLock::acquire(&paths).unwrap();
        assert!(!UpdateLock::is_free(&paths));
        assert!(UpdateLock::acquire(&paths).is_err());
        drop(held);
        assert!(UpdateLock::is_free(&paths));
    }
}
