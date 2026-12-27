//! `clodex setup`: deploy (or update) the clodex relay in the user's own free
//! Cloudflare account, then hand over to claude.ai.
//!
//! Interactive with no required flags: it opens Cloudflare sign-up and a
//! pre-filled API token page, reads the token with hidden input (it is used
//! for this run only and never saved), registers a workers.dev subdomain if
//! the account has none, deploys the embedded Worker through the REST API,
//! uploads the tool list, and finishes by copying the connector URL, opening
//! claude.ai's connector settings and printing a one-time pairing code.
//!
//! Re-running it updates the relay in place: the Worker name, device secret
//! and every claude.ai connection are kept.

pub mod cloudflare;
pub mod deploy;

use std::io::{BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::config::{Config, DEFAULT_LIVEBOARD_PORT, DEFAULT_RETENTION_DAYS};
use crate::mcp::McpServer;
use crate::paths::Paths;
use crate::relay::{self, DeviceApi};
use cloudflare::Cloudflare;
use deploy::Target;

pub const SIGN_UP_URL: &str = "https://dash.cloudflare.com/sign-up";
/// A Cloudflare API token template with exactly one permission:
/// Account > Workers Scripts > Edit.
pub const TOKEN_TEMPLATE_URL: &str = "https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys=%5B%7B%22key%22%3A%22workers_scripts%22%2C%22type%22%3A%22edit%22%7D%5D&accountId=%2A&zoneId=all&name=clodex%20relay";
pub const CLAUDE_CONNECTORS_URL: &str = "https://claude.ai/settings/connectors";

pub struct SetupOptions {
    /// From `CLOUDFLARE_API_TOKEN` or `--api-token-stdin`; prompted for otherwise.
    pub api_token: Option<String>,
    pub account_id: Option<String>,
    /// Open web pages and copy to the clipboard (off for scripted runs).
    pub open: bool,
}

fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn prompt(question: &str) -> Result<String> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

fn open(url: &str, enabled: bool) {
    if enabled {
        let _ = crate::lifecycle::open_browser(url);
    }
}

fn step(message: &str) {
    println!("  - {message}");
}

pub async fn run(paths: &Paths, opts: SetupOptions) -> Result<Config> {
    paths.ensure()?;
    let previous = Config::load(paths).ok();
    let legacy = Config::load_legacy(paths);
    let interactive = interactive();

    println!(
        "clodex is the missing filesystem connector for claude.ai and Claude Projects. It connects them to"
    );
    println!(
        "this computer through a small relay that runs in your own free Cloudflare account. No domain,"
    );
    println!("payment card or extra software is needed.\n");

    let token = match opts.api_token.clone() {
        Some(token) => token,
        None => {
            if !interactive {
                bail!(
                    "clodex setup needs a Cloudflare API token. Create one at {TOKEN_TEMPLATE_URL} and pass it in CLOUDFLARE_API_TOKEN or with --api-token-stdin."
                );
            }
            ask_for_token(previous.is_some(), opts.open)?
        }
    };
    let cf = Cloudflare::new(token)?;

    println!("\nSetting up the relay:");
    let (account_id, account_name) = pick_account(
        &cf,
        opts.account_id.as_deref(),
        previous.as_ref(),
        interactive,
    )
    .await?;
    step(&format!("Cloudflare account: {account_name}"));

    let subdomain = match deploy::subdomain(&cf, &account_id).await? {
        Some(subdomain) => subdomain,
        None => register_subdomain(&cf, &account_id, &account_name, interactive).await?,
    };
    step(&format!("workers.dev address: {subdomain}.workers.dev"));

    let worker_name = previous
        .as_ref()
        .filter(|c| c.account_id == account_id)
        .map(|c| c.worker_name.clone())
        .unwrap_or_else(|| format!("clodex-{}", crate::recorder::new_id(8)));
    let relay_url = format!("https://{worker_name}.{subdomain}.workers.dev");
    let secret = relay::ensure_secret(paths)?;
    let created = deploy::deploy(
        &cf,
        &Target {
            account_id: &account_id,
            worker_name: &worker_name,
            origin: &relay_url,
            device_secret: &secret,
        },
    )
    .await?;
    step(&format!(
        "{} the relay Worker \"{worker_name}\"",
        if created { "deployed" } else { "updated" }
    ));
    drop(cf);
    // The relay now runs this version's code: a "run setup" notice is done.
    let _ = crate::update::UpdateState::update(paths, |s| s.relay_notice = None);

    let api = DeviceApi::new(&relay_url, secret)?;
    let status = wait_until_online(&api).await?;
    let snapshot = setup_snapshot(paths).await?;
    api.upload_snapshot(&snapshot).await?;
    step("the relay answers, and has the tool list to show while clodex is off");

    let config = Config {
        relay_url,
        account_id,
        worker_name,
        liveboard_port: previous
            .as_ref()
            .map(|c| c.liveboard_port)
            .or(legacy.as_ref().and_then(|l| l.liveboard_port))
            .unwrap_or(DEFAULT_LIVEBOARD_PORT),
        history_retention_days: previous
            .as_ref()
            .map(|c| c.history_retention_days)
            .or(legacy.as_ref().and_then(|l| l.history_retention_days))
            .unwrap_or(DEFAULT_RETENTION_DAYS),
    };
    config.save(paths)?;
    step(&format!("wrote {}", paths.config_file().display()));
    if let Some(legacy) = &legacy {
        retire_tunnel_setup(paths, legacy);
    }

    finish(&api, &config, status.connections, opts.open).await?;
    Ok(config)
}

fn ask_for_token(rerun: bool, open_pages: bool) -> Result<String> {
    if !rerun {
        println!("Step 1. Sign in to Cloudflare, or create a free account:");
        println!("        {SIGN_UP_URL}");
        open(SIGN_UP_URL, open_pages);
        prompt("        Press Enter once you are signed in. ")?;
        println!();
    }
    println!(
        "{}Create an API token for clodex. This page has the one permission it needs already",
        if rerun { "" } else { "Step 2. " }
    );
    println!("        filled in (Account, Workers Scripts, Edit):");
    println!("        {TOKEN_TEMPLATE_URL}");
    println!("        Click \"Continue to summary\", then \"Create Token\", and copy the token.");
    open(TOKEN_TEMPLATE_URL, open_pages);
    let token = rpassword::prompt_password(
        "        Paste the token here (hidden; clodex uses it for this setup only and does not save it): ",
    )?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        bail!("no token entered");
    }
    Ok(token)
}

async fn pick_account(
    cf: &Cloudflare,
    wanted: Option<&str>,
    previous: Option<&Config>,
    interactive: bool,
) -> Result<(String, String)> {
    let accounts = cf
        .get("/accounts")
        .await
        .context("list Cloudflare accounts")?;
    let accounts: Vec<(String, String)> = accounts
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some((
                a["id"].as_str()?.to_owned(),
                a["name"].as_str().unwrap_or("").to_owned(),
            ))
        })
        .collect();
    if accounts.is_empty() {
        bail!(
            "this API token cannot see any Cloudflare account. Create it from the link clodex setup shows."
        );
    }
    let preferred = wanted.or(previous.map(|c| c.account_id.as_str()));
    if let Some(id) = preferred
        && let Some(found) = accounts.iter().find(|(a, _)| a == id)
    {
        return Ok(found.clone());
    }
    if let Some(id) = wanted {
        bail!("this API token has no access to account {id}");
    }
    if accounts.len() == 1 {
        return Ok(accounts[0].clone());
    }
    if !interactive {
        let list: Vec<String> = accounts
            .iter()
            .map(|(id, name)| format!("{id} ({name})"))
            .collect();
        bail!(
            "this token can use several accounts; choose one with --account-id: {}",
            list.join(", ")
        );
    }
    println!("  This token can use several Cloudflare accounts:");
    for (i, (_, name)) in accounts.iter().enumerate() {
        println!("    {}. {name}", i + 1);
    }
    loop {
        let answer = prompt("  Which one should run the relay? ")?;
        if let Some(choice) = answer
            .parse::<usize>()
            .ok()
            .and_then(|n| accounts.get(n.wrapping_sub(1)))
        {
            return Ok(choice.clone());
        }
    }
}

async fn register_subdomain(
    cf: &Cloudflare,
    account_id: &str,
    account_name: &str,
    interactive: bool,
) -> Result<String> {
    let suggestion = deploy::suggest_label(account_name, &crate::recorder::new_id(4));
    println!(
        "  This account has no workers.dev address yet. It becomes part of the connector URL,"
    );
    println!(
        "  like clodex-xxxx.<name>.workers.dev, and Cloudflare does not let you change it often."
    );
    loop {
        let name = if interactive {
            let answer = prompt(&format!("  Name to use [{suggestion}]: "))?;
            if answer.is_empty() {
                suggestion.clone()
            } else {
                answer.to_ascii_lowercase()
            }
        } else {
            suggestion.clone()
        };
        if !deploy::valid_label(&name) {
            println!("  Use lowercase letters, digits and hyphens (not at the start or end).");
            continue;
        }
        match deploy::register_subdomain(cf, account_id, &name).await {
            Ok(registered) => return Ok(registered),
            Err(e) if interactive => println!("  That did not work: {e:#}\n  Try another name."),
            Err(e) => return Err(e.context("register a workers.dev subdomain")),
        }
    }
}

/// A brand-new workers.dev address can take a little while to answer.
async fn wait_until_online(api: &DeviceApi) -> Result<relay::RelayStatus> {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut announced = false;
    loop {
        match api.status().await {
            Ok(status)
                if status.relay_protocol == relay::RELAY_PROTOCOL
                    && status.relay_build == relay::build_id() =>
            {
                return Ok(status);
            }
            Ok(_) | Err(_) if Instant::now() < deadline => {
                if !announced {
                    step(
                        "waiting for the relay to come online (a new address can take a minute)...",
                    );
                    announced = true;
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Ok(status) => bail!(
                "the relay still runs an older build ({}) after the update; run `clodex setup` again in a minute",
                status.relay_build
            ),
            Err(e) => return Err(e.context("the relay did not come online")),
        }
    }
}

/// The tool list for the relay to serve until clodex first connects.
async fn setup_snapshot(paths: &Paths) -> Result<Value> {
    let recorder =
        crate::recorder::Recorder::new("setup".into(), None, crate::redact::Redactor::new());
    let home = crate::paths::home_dir().context("no home directory")?;
    let shell = crate::shell::Shell::detect().map_err(|e| e.to_string());
    let prefs = crate::prefs::PreferencesStore::new(paths.liveboard_preferences());
    let engine = crate::tools::Engine::new(recorder, home, shell, paths.tasks_dir(), prefs, None);
    McpServer::new(engine).snapshot().await
}

/// Moving from 0.1.x: the local Tunnel token is no longer used. Cloudflare
/// resources are left for the owner to remove.
fn retire_tunnel_setup(paths: &Paths, legacy: &crate::config::LegacyConfig) {
    let token = paths.legacy_tunnel_token_file();
    if token.exists() && std::fs::remove_file(&token).is_ok() {
        step(&format!("removed the old tunnel token {}", token.display()));
    }
    println!();
    println!("Moved from the Cloudflare Tunnel setup to the clodex relay.");
    if let Some(host) = &legacy.public_host {
        println!(
            "  The old connector (https://{host}/mcp) no longer reaches this computer. Remove it in"
        );
        println!(
            "  claude.ai, and when you are ready, delete its Cloudflare Tunnel, Access application and"
        );
        println!(
            "  DNS record for {host} in the Cloudflare dashboard. clodex did not change them."
        );
    }
    println!("  cloudflared is no longer needed by clodex.");
}

async fn finish(
    api: &DeviceApi,
    config: &Config,
    connections: u64,
    open_pages: bool,
) -> Result<()> {
    let url = config.mcp_url();
    println!();
    println!("Connector URL: {url}");
    if open_pages && copy_to_clipboard(&url) {
        println!("               (copied to the clipboard)");
    }
    if connections > 0 {
        println!(
            "\nA chat app is already connected to this relay ({connections} connection{}); nothing else to do there.",
            if connections == 1 { "" } else { "s" }
        );
        println!("To connect again from somewhere else, run `clodex pair` for a new code.");
    } else {
        let code = api.pair().await?;
        println!("\nIn claude.ai, open Customize > Connectors:");
        println!(
            "  1. Click Add, then \"Add custom connector\". Paste the URL above and name it clodex. Keep the"
        );
        println!("     sign-in settings Claude picks, and click Add.");
        println!("  2. Click Connect. On the page that opens, enter this pairing code:");
        println!();
        println!("       {}", code.code);
        println!();
        println!(
            "     It works once, within {} minutes. `clodex pair` prints a new one.",
            code.expires_in / 60
        );
        println!(
            "\nGemini support is experimental. To try it, open Settings > Connected Apps at gemini.google.com,"
        );
        println!(
            "click \"Add a custom app\", paste the same URL, click Next and enter a pairing code."
        );
        open(CLAUDE_CONNECTORS_URL, open_pages);
    }
    println!(
        "\nThen run `clodex start` in the folder you want Claude to start in, and tell Claude to look on"
    );
    println!("your computer.");
    Ok(())
}

/// Best effort: true when the text reached the system clipboard.
pub fn copy_to_clipboard(text: &str) -> bool {
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else if cfg!(windows) {
        &[("clip", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    };
    for (program, args) in candidates {
        let child = std::process::Command::new(program)
            .args(*args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        let wrote = child
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
        if wrote && child.wait().is_ok_and(|s| s.success()) {
            return true;
        }
    }
    false
}
