//! Updates: `clodex update` and automatic daily updates.
//!
//! The rules (modelled on Zodex's updater):
//!
//! - Releases come from GitHub Releases: the same archive and `SHA256SUMS`
//!   that `scripts/install.sh` and `install.ps1` use. The archive is checked
//!   against `SHA256SUMS` and the unpacked binary must run and report the
//!   expected version before anything is replaced. Only newer releases are
//!   installed, never older ones.
//! - Automatic updates are on by default and checked at most once a day
//!   (`automatic_updates` in `login.json`; `clodex update --auto off`).
//! - Who checks: the running runtime (every minute it asks whether a check
//!   or an install is due), and on macOS the menu bar app (which calls
//!   `clodex update --background` while clodex is stopped). Either starts a
//!   detached worker (`clodex update --worker`), so the update outlives the
//!   runtime it stops.
//! - A running clodex is never stopped while it works: the worker asks the
//!   runtime to stop only if no tool call or command has run for
//!   [`idle_window`] (10 minutes), checked and closed atomically by the
//!   runtime. Then it installs and starts clodex again in the same folder
//!   with the same remaining time limit. A stopped clodex is updated at any
//!   time and stays stopped.
//! - Failures leave the current install in place; they are logged to
//!   `update.log` and shown by `clodex status` and the menu bar.

pub mod cli;
pub mod install;
pub mod release;
pub mod schedule;
pub mod worker;

use std::time::Duration;

use anyhow::{Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::activity::ActivitySnapshot;
use crate::paths::{Paths, write_private_file};

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const DEFAULT_IDLE_WINDOW: Duration = Duration::from_secs(10 * 60);
const DEFAULT_RETRY: Duration = Duration::from_secs(15 * 60);
const DEFAULT_POLL: Duration = Duration::from_secs(60);

fn env_secs(name: &str) -> Option<Duration> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// How long clodex must have run nothing before an automatic update may stop
/// it. `CLODEX_UPDATE_IDLE_SECS` overrides it (for testing).
pub fn idle_window() -> Duration {
    env_secs("CLODEX_UPDATE_IDLE_SECS").unwrap_or(DEFAULT_IDLE_WINDOW)
}

/// Minimum time between attempts to install a release already found.
pub fn retry_interval() -> Duration {
    env_secs("CLODEX_UPDATE_RETRY_SECS").unwrap_or(DEFAULT_RETRY)
}

/// How often a running runtime asks whether an update is due.
pub fn poll_interval() -> Duration {
    env_secs("CLODEX_UPDATE_POLL_SECS").unwrap_or(DEFAULT_POLL)
}

pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo version is semver")
}

pub fn parse_version(text: &str) -> Result<Version> {
    let text = text.trim();
    Version::parse(text.strip_prefix('v').unwrap_or(text))
        .with_context(|| format!("not a release version: {text:?}"))
}

/// What the last update attempt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    UpToDate,
    Installed,
    /// A newer release is downloaded and waits for clodex to be idle.
    Waiting,
    /// A newer release needs the relay updated first (`clodex setup`).
    HeldBack,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub at: i64,
    pub kind: OutcomeKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// `update.json` in the state directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    /// When the latest release was last looked up (ms).
    #[serde(default)]
    pub last_check_at: Option<i64>,
    /// The latest published release at that time.
    #[serde(default)]
    pub latest_version: Option<String>,
    /// When a worker last tried to install `latest_version`.
    #[serde(default)]
    pub last_attempt_at: Option<i64>,
    #[serde(default)]
    pub outcome: Option<Outcome>,
    /// About the deployed relay, as of the last check.
    #[serde(default)]
    pub relay_notice: Option<String>,
}

impl UpdateState {
    pub fn load(paths: &Paths) -> UpdateState {
        std::fs::read(paths.update_state_file())
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        write_private_file(
            &paths.update_state_file(),
            serde_json::to_string_pretty(self)?.as_bytes(),
        )
    }

    /// Change and save the state file.
    pub fn update(paths: &Paths, change: impl FnOnce(&mut UpdateState)) -> Result<UpdateState> {
        let mut state = Self::load(paths);
        change(&mut state);
        state.save(paths)?;
        Ok(state)
    }

    /// The newer release found by the last check, if any.
    pub fn available(&self, current: &Version) -> Option<Version> {
        self.latest_version
            .as_deref()
            .and_then(|v| parse_version(v).ok())
            .filter(|v| v > current)
    }

    fn daily_check_due(&self, now: i64) -> bool {
        self.last_check_at
            .is_none_or(|last| now < last || now - last >= DAY_MS)
    }

    fn held_back(&self, version: &Version) -> bool {
        self.outcome.as_ref().is_some_and(|o| {
            o.kind == OutcomeKind::HeldBack && o.version.as_deref() == Some(&version.to_string())
        })
    }

    fn attempted_recently(&self, now: i64, retry: Duration) -> bool {
        self.last_attempt_at
            .is_some_and(|at| now >= at && now - at < retry.as_millis() as i64)
    }
}

/// Why an update worker should start now, if it should.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Due {
    /// The daily look for a new release.
    Check,
    /// A newer release is known and clodex is idle (or stopped).
    Install(Version),
}

/// Decide whether to start an update worker. `runtime` is the running
/// runtime's activity, `None` when clodex is stopped.
pub fn due(
    state: &UpdateState,
    enabled: bool,
    now: i64,
    current: &Version,
    runtime: Option<&ActivitySnapshot>,
    idle_window: Duration,
    retry: Duration,
) -> Option<Due> {
    if !enabled {
        return None;
    }
    if state.daily_check_due(now) {
        return Some(Due::Check);
    }
    let version = state.available(current)?;
    if state.held_back(&version) || state.attempted_recently(now, retry) {
        return None;
    }
    let idle = runtime.is_none_or(|a| a.idle_for(now, idle_window.as_millis() as i64));
    idle.then_some(Due::Install(version))
}

/// The release archive for this platform, as named in `SHA256SUMS`.
pub fn target() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-musl")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("aarch64-unknown-linux-musl")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("x86_64-pc-windows-gnu")
    } else {
        None
    }
}

pub fn asset_name(target: &str) -> String {
    if target.contains("windows") {
        format!("clodex-{target}.zip")
    } else {
        format!("clodex-{target}.tar.gz")
    }
}

pub fn binary_name() -> &'static str {
    if cfg!(windows) {
        "clodex.exe"
    } else {
        "clodex"
    }
}

/// One line for `clodex status` and the menu bar, plus warnings to show.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub automatic: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub last_check_at: Option<i64>,
    pub outcome: Option<Outcome>,
    /// What the update line in `clodex status` says.
    pub line: String,
    /// Things the user should act on (update failures, relay updates).
    pub notices: Vec<String>,
}

/// Summarize the update state. `live_relay_notice` comes from a running
/// runtime's relay link and wins over the last check's.
pub fn summary(
    state: &UpdateState,
    automatic: bool,
    live_relay_notice: Option<String>,
    log: &std::path::Path,
) -> Summary {
    let current = current_version();
    let available = state.available(&current);
    let mut notices = Vec::new();
    let line = match (&state.outcome, &available) {
        (Some(o), _) if o.kind == OutcomeKind::Failed => {
            notices.push(format!(
                "Update failed: {} (details in {})",
                o.message,
                log.display()
            ));
            format!("last attempt failed: {}", o.message)
        }
        (Some(o), Some(v)) if o.kind == OutcomeKind::HeldBack => {
            notices.push(o.message.clone());
            format!("v{v} is held back until the relay is updated")
        }
        (_, Some(v)) if automatic => {
            format!("v{v} available; installs when clodex is stopped or idle for a while")
        }
        (_, Some(v)) => format!("v{v} available; run `clodex update`"),
        _ => "up to date".to_owned(),
    };
    let relay = live_relay_notice.or_else(|| state.relay_notice.clone());
    if let Some(relay) = relay
        && !notices.contains(&relay)
    {
        notices.push(relay);
    }
    Summary {
        automatic,
        current_version: current.to_string(),
        latest_version: state.latest_version.clone(),
        last_check_at: state.last_check_at,
        outcome: state.outcome.clone(),
        line,
        notices,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const WINDOW: Duration = Duration::from_secs(600);
    const RETRY: Duration = Duration::from_secs(900);

    fn v(text: &str) -> Version {
        parse_version(text).unwrap()
    }

    fn checked(now: i64, latest: &str) -> UpdateState {
        UpdateState {
            last_check_at: Some(now - MIN),
            latest_version: Some(latest.to_owned()),
            ..Default::default()
        }
    }

    fn activity(inflight: usize, running: usize, last: i64) -> ActivitySnapshot {
        ActivitySnapshot {
            inflight_calls: inflight,
            running_commands: running,
            last_activity_ms: last,
        }
    }

    #[test]
    fn checks_once_a_day_and_honours_the_opt_out() {
        let now = 100 * DAY_MS;
        let current = v("0.2.0");
        let fresh = UpdateState::default();
        assert_eq!(
            due(&fresh, true, now, &current, None, WINDOW, RETRY),
            Some(Due::Check)
        );
        assert_eq!(due(&fresh, false, now, &current, None, WINDOW, RETRY), None);
        let state = checked(now, "0.2.0");
        assert_eq!(due(&state, true, now, &current, None, WINDOW, RETRY), None);
        assert_eq!(
            due(&state, true, now + DAY_MS, &current, None, WINDOW, RETRY),
            Some(Due::Check)
        );
        // A clock that moved backwards checks again rather than never.
        assert_eq!(
            due(&state, true, now - DAY_MS, &current, None, WINDOW, RETRY),
            Some(Due::Check)
        );
    }

    #[test]
    fn a_stopped_clodex_installs_at_once() {
        let now = 100 * DAY_MS;
        let state = checked(now, "v0.3.0");
        assert_eq!(
            due(&state, true, now, &v("0.2.0"), None, WINDOW, RETRY),
            Some(Due::Install(v("0.3.0")))
        );
    }

    #[test]
    fn a_running_clodex_installs_only_after_the_idle_window() {
        let now = 100 * DAY_MS;
        let current = v("0.2.0");
        let state = checked(now, "0.3.0");
        let at = |a: ActivitySnapshot| due(&state, true, now, &current, Some(&a), WINDOW, RETRY);
        // Nothing ran for 10 minutes: install.
        assert_eq!(
            at(activity(0, 0, now - 10 * MIN)),
            Some(Due::Install(v("0.3.0")))
        );
        // Activity 9 minutes ago: wait.
        assert_eq!(at(activity(0, 0, now - 9 * MIN)), None);
        // A tool call in flight or a background command still running: wait,
        // however long ago the last call ended.
        assert_eq!(at(activity(1, 0, now - 60 * MIN)), None);
        assert_eq!(at(activity(0, 1, now - 60 * MIN)), None);
    }

    #[test]
    fn never_downgrades_and_backs_off_between_attempts() {
        let now = 100 * DAY_MS;
        let older = checked(now, "0.1.9");
        assert_eq!(
            due(&older, true, now, &v("0.2.0"), None, WINDOW, RETRY),
            None
        );
        let same = checked(now, "0.2.0");
        assert_eq!(
            due(&same, true, now, &v("0.2.0"), None, WINDOW, RETRY),
            None
        );
        let mut state = checked(now, "0.3.0");
        state.last_attempt_at = Some(now - 5 * MIN);
        assert_eq!(
            due(&state, true, now, &v("0.2.0"), None, WINDOW, RETRY),
            None
        );
        state.last_attempt_at = Some(now - 15 * MIN);
        assert!(due(&state, true, now, &v("0.2.0"), None, WINDOW, RETRY).is_some());
    }

    #[test]
    fn a_held_back_release_waits_for_setup() {
        let now = 100 * DAY_MS;
        let mut state = checked(now, "0.3.0");
        state.outcome = Some(Outcome {
            at: now,
            kind: OutcomeKind::HeldBack,
            message: "run clodex setup".into(),
            version: Some("0.3.0".into()),
        });
        assert_eq!(
            due(&state, true, now, &v("0.2.0"), None, WINDOW, RETRY),
            None
        );
        // A later release is tried again.
        state.latest_version = Some("0.3.1".into());
        assert!(due(&state, true, now, &v("0.2.0"), None, WINDOW, RETRY).is_some());
    }

    #[test]
    fn summary_surfaces_failures_and_relay_notices() {
        let log = std::path::Path::new("/x/update.log");
        let mut state = UpdateState {
            latest_version: Some("99.0.0".into()),
            relay_notice: Some("old relay".into()),
            ..Default::default()
        };
        let s = summary(&state, true, None, log);
        assert!(s.line.contains("v99.0.0 available"), "{}", s.line);
        assert_eq!(s.notices, vec!["old relay".to_owned()]);
        let s = summary(&state, true, Some("live relay".into()), log);
        assert_eq!(s.notices, vec!["live relay".to_owned()]);
        state.outcome = Some(Outcome {
            at: 1,
            kind: OutcomeKind::Failed,
            message: "checksum mismatch".into(),
            version: Some("99.0.0".into()),
        });
        let s = summary(&state, true, None, log);
        assert!(s.notices[0].contains("checksum mismatch"));
        assert!(s.notices[0].contains("/x/update.log"));
        state.latest_version = None;
        state.outcome = None;
        state.relay_notice = None;
        let s = summary(&state, false, None, log);
        assert_eq!(s.line, "up to date");
        assert!(s.notices.is_empty());
    }

    #[test]
    fn release_asset_names_match_the_installers() {
        assert_eq!(
            asset_name("aarch64-apple-darwin"),
            "clodex-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            asset_name("x86_64-pc-windows-gnu"),
            "clodex-x86_64-pc-windows-gnu.zip"
        );
        assert!(target().is_some(), "every release platform has an asset");
        assert_eq!(v("v1.2.3"), v("1.2.3"));
        assert!(parse_version("latest").is_err());
    }
}
