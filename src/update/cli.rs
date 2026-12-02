//! `clodex update`.

use anyhow::Result;

use super::worker::{self, Log, Mode, Options};
use super::{UpdateState, current_version, release};
use crate::duration::now_ms;
use crate::paths::Paths;

pub struct Args {
    pub check: bool,
    pub auto: Option<bool>,
    pub json: bool,
    pub background: bool,
    pub worker: bool,
    pub runtime: Option<String>,
}

pub async fn run(paths: &Paths, args: Args) -> Result<()> {
    if let Some(enabled) = args.auto {
        crate::autostart::set_automatic_updates(paths, enabled)?;
        if enabled {
            println!(
                "Automatic updates are on: clodex checks once a day and installs a new release while it is stopped or has been idle for {}.",
                crate::duration::format_duration(super::idle_window())
            );
        } else {
            println!("Automatic updates are off. Run `clodex update` to update by hand.");
        }
        return Ok(());
    }
    if args.background {
        super::schedule::background(paths).await?;
        return Ok(());
    }
    if args.worker {
        let mut log = Log::new(paths, false);
        let mode = Mode::Auto {
            runtime: args.runtime,
        };
        let result = match Options::for_install(mode) {
            Ok(options) => worker::run(paths, &options, &mut log).await,
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            log.say(&format!("automatic update ended: {e:#}"));
        }
        return Ok(());
    }
    if args.check {
        return check(paths, args.json).await;
    }
    let mut log = Log::new(paths, true);
    let options = Options::for_install(Mode::Manual)?;
    worker::run(paths, &options, &mut log).await?;
    Ok(())
}

async fn check(paths: &Paths, json: bool) -> Result<()> {
    let current = current_version();
    let latest = release::latest(&release::client()?, &release::Source::from_env()).await?;
    UpdateState::update(paths, |s| {
        s.last_check_at = Some(now_ms());
        s.latest_version = Some(latest.to_string());
    })?;
    let automatic = crate::autostart::load(paths)?.automatic_updates;
    let available = latest > current;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "current_version": current.to_string(),
                "latest_version": latest.to_string(),
                "update_available": available,
                "automatic": automatic,
            })
        );
    } else if available {
        println!(
            "Update available: clodex v{current} -> v{latest}. Run `clodex update` to install it."
        );
    } else {
        println!("clodex v{current} is up to date (latest release: v{latest}).");
    }
    Ok(())
}
