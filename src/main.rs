use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

use clodex::config::Config;
use clodex::daemon::{ServeOptions, serve};
use clodex::duration::parse_duration;
use clodex::history_cli::{self, HistoryArgs};
use clodex::paths::Paths;
use clodex::setup::{self, SetupOptions};
use clodex::update::cli as update_cli;
use clodex::{autostart, lifecycle, menubar, pairing};

/// The missing filesystem connector for claude.ai and Claude Projects: Claude Code's Bash, Read and Edit tools on this computer.
#[derive(Parser, Debug)]
#[command(name = "clodex", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Deploy or update your clodex relay in your own free Cloudflare account (interactive).
    Setup {
        /// Read the Cloudflare API token from stdin instead of CLOUDFLARE_API_TOKEN or a prompt.
        #[arg(long)]
        api_token_stdin: bool,
        /// Cloudflare account to use when the token can reach several.
        #[arg(long)]
        account_id: Option<String>,
        /// Don't open web pages or copy the connector URL to the clipboard.
        #[arg(long)]
        no_open: bool,
        /// macOS: don't open the menu bar app or add it to login items.
        #[arg(long)]
        no_menu_bar: bool,
    },
    /// Start clodex in the background; claude.ai and Gemini can reach this computer until it stops.
    Start {
        /// Initial working directory for Bash (default: the current directory).
        dir: Option<PathBuf>,
        /// Stop automatically after this long, e.g. 30m, 4h, 2d.
        #[arg(long)]
        ttl: Option<String>,
        /// Run in this terminal instead of the background (Ctrl-C stops it).
        #[arg(long)]
        foreground: bool,
    },
    /// Stop clodex and every command it started. Chat apps stay connected but can't reach this computer.
    Stop,
    /// Print a one-time pairing code for connecting claude.ai, or Gemini (experimental), to this computer.
    Pair {
        #[arg(long)]
        json: bool,
    },
    /// Disconnect claude.ai and Gemini: revoke every connection and token the relay issued.
    Disconnect {
        /// Don't ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Show whether clodex is running, its relay link, TTL and background tasks.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Open the Liveboard (live commands, output and file changes) in a browser.
    Watch {
        /// Print the Liveboard link instead of opening a browser.
        #[arg(long)]
        print: bool,
    },
    /// Show or change the Liveboard's port (default 47787): the Liveboard is at http://127.0.0.1:<port>/.
    LiveboardPort { port: Option<u16> },
    /// Show recorded activity (kept across restarts).
    History {
        /// How many entries to show.
        #[arg(long, default_value_t = 30)]
        last: usize,
        /// Only this conversation (the 4-character label).
        #[arg(long)]
        conversation: Option<String>,
        /// Show one entry in full, with its output and diff.
        #[arg(long)]
        id: Option<String>,
        /// List runtimes (start/stop times and reasons) instead.
        #[arg(long)]
        runs: bool,
        #[arg(long)]
        json: bool,
    },
    /// Start folder and launch-at-login settings used by the macOS menu bar app.
    Autostart {
        #[command(subcommand)]
        action: AutostartAction,
    },
    /// Update clodex to the latest release, or turn automatic daily updates on or off.
    #[command(
        after_help = "Automatic updates are on by default: clodex checks once a day and installs a new release while it is stopped, or once it has been idle (no tool call or command) for 10 minutes, then starts again in the same folder with the same time left.\n\nExamples:\n  clodex update             install the latest release now\n  clodex update --check     only look for one\n  clodex update --auto off  turn automatic updates off"
    )]
    Update {
        /// Only check for a newer release; install nothing.
        #[arg(long, conflicts_with_all = ["auto", "background", "worker"])]
        check: bool,
        /// Turn automatic daily updates on or off.
        #[arg(long, value_name = "on|off", value_parser = parse_on_off)]
        auto: Option<bool>,
        #[arg(long, requires = "check")]
        json: bool,
        /// Start a background update if one is due (the menu bar app's timer).
        #[arg(long, hide = true)]
        background: bool,
        /// Run an automatic update attempt (started by `--background` or the runtime).
        #[arg(long, hide = true)]
        worker: bool,
        /// The runtime that started this worker.
        #[arg(long, hide = true, requires = "worker")]
        runtime: Option<String>,
    },
    /// Open the macOS menu bar app (Clodex.app).
    Menu,
    /// Show where clodex keeps its files.
    Paths,
    /// Print the relay link protocols this binary speaks (used by updates).
    #[command(name = "__relay-compat", hide = true)]
    RelayCompat,
    /// Run the runtime in this process (used by `clodex start`).
    #[command(hide = true)]
    Serve {
        #[arg(long)]
        start_dir: PathBuf,
        #[arg(long)]
        ttl_secs: Option<u64>,
    },
}

#[derive(Subcommand, Debug)]
enum AutostartAction {
    /// Show the settings.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Set the folder the menu bar's Start uses.
    Folder { path: PathBuf },
    /// Start clodex when the menu bar app launches at login.
    Enable { path: Option<PathBuf> },
    /// Don't start clodex at login (the default).
    Disable,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run(cli))
}

fn init_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,rmcp=warn".into()),
        )
        .with_ansi(false)
        .init();
}

async fn run(cli: Cli) -> Result<()> {
    let paths = Paths::resolve()?;
    match cli.command {
        Command::Setup {
            api_token_stdin,
            account_id,
            no_open,
            no_menu_bar,
        } => {
            let api_token = read_api_token(api_token_stdin)?;
            setup::run(
                &paths,
                SetupOptions {
                    api_token,
                    account_id,
                    open: !no_open,
                },
            )
            .await?;
            if cfg!(target_os = "macos") && !no_menu_bar {
                match menubar::enable() {
                    Ok(true) => println!(
                        "\nThe clodex menu bar app is open and starts at login (clodex itself stays off until you start it)."
                    ),
                    Ok(false) => {}
                    Err(e) => println!("\nNote: could not set up the menu bar app: {e:#}"),
                }
            }
            Ok(())
        }
        Command::Autostart { action } => {
            let prefs = match action {
                AutostartAction::Status { json } => {
                    let prefs = autostart::load(&paths)?;
                    if json {
                        println!("{}", serde_json::to_string(&prefs)?);
                        return Ok(());
                    }
                    prefs
                }
                AutostartAction::Folder { path } => autostart::set_folder(&paths, &path)?,
                AutostartAction::Enable { path } => {
                    autostart::set_enabled(&paths, true, path.as_deref())?
                }
                AutostartAction::Disable => autostart::set_enabled(&paths, false, None)?,
            };
            println!(
                "start folder:            {}",
                prefs.start_folder.as_deref().unwrap_or("(home)")
            );
            println!(
                "start clodex at login:   {}",
                if prefs.launch_tunnel_at_login {
                    "on"
                } else {
                    "off"
                }
            );
            Ok(())
        }
        Command::Menu => {
            if lifecycle::running(&paths).await?.is_none() {
                // Opening the app below also reopens a running one.
                if let Some(moved) = clodex::layout::adopt_or_warn() {
                    moved.reopen_menubar();
                }
            }
            menubar::open()
        }
        Command::RelayCompat => {
            println!(
                "{}",
                serde_json::to_string(&clodex::update::release::Compat::local())?
            );
            Ok(())
        }
        Command::Update {
            check,
            auto,
            json,
            background,
            worker,
            runtime,
        } => {
            update_cli::run(
                &paths,
                update_cli::Args {
                    check,
                    auto,
                    json,
                    background,
                    worker,
                    runtime,
                },
            )
            .await
        }
        Command::Start {
            dir,
            ttl,
            foreground,
        } => {
            let config = Config::load(&paths)?;
            let ttl = ttl.as_deref().map(parse_duration).transpose()?;
            if foreground {
                init_logging();
                let dir = match dir {
                    Some(d) => d,
                    None => std::env::current_dir()?,
                };
                let reason = serve_runtime(paths, config, dir, ttl).await?;
                eprintln!("clodex stopped: {reason}");
                Ok(())
            } else {
                lifecycle::start(&paths, &config, dir, ttl).await
            }
        }
        Command::Stop => lifecycle::stop(&paths).await,
        Command::Pair { json } => pairing::pair(&paths, json).await,
        Command::Disconnect { yes } => pairing::disconnect(&paths, yes).await,
        Command::Status { json } => lifecycle::status(&paths, json).await,
        Command::Watch { print } => lifecycle::watch(&paths, print).await,
        Command::LiveboardPort { port } => lifecycle::liveboard_port(&paths, port).await,
        Command::History {
            last,
            conversation,
            id,
            runs,
            json,
        } => history_cli::run(
            &paths,
            HistoryArgs {
                last,
                conversation,
                id,
                runs,
                json,
            },
        ),
        Command::Paths => {
            println!("config: {}", paths.config_dir.display());
            println!("state:  {}", paths.state_dir.display());
            println!("history: {}", paths.history_db().display());
            println!("log:    {}", paths.daemon_log().display());
            println!("updates: {}", paths.update_log().display());
            Ok(())
        }
        Command::Serve {
            start_dir,
            ttl_secs,
        } => {
            init_logging();
            let config = Config::load(&paths)?;
            let ttl = ttl_secs.map(std::time::Duration::from_secs);
            let reason = serve_runtime(paths, config, start_dir, ttl).await?;
            tracing::info!(%reason, "exiting");
            Ok(())
        }
    }
}

async fn serve_runtime(
    paths: Paths,
    config: Config,
    start_dir: PathBuf,
    ttl: Option<std::time::Duration>,
) -> Result<String> {
    clodex::relay::require_secret(&paths)?;
    let relay_url = config.relay_url.clone();
    serve(
        paths,
        config,
        ServeOptions {
            start_dir,
            ttl,
            relay_url: Some(relay_url),
            automatic_updates: true,
            copy_liveboard_links: true,
        },
    )
    .await
}

fn parse_on_off(text: &str) -> std::result::Result<bool, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Ok(true),
        "off" | "false" | "no" | "0" => Ok(false),
        _ => Err("use on or off".into()),
    }
}

/// The Cloudflare API token never travels on the command line. `None` means
/// setup should prompt for it.
fn read_api_token(from_stdin: bool) -> Result<Option<String>> {
    if from_stdin {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        let token = line.trim().to_owned();
        if token.is_empty() {
            bail!("no API token on stdin");
        }
        return Ok(Some(token));
    }
    if let Ok(token) = std::env::var("CLOUDFLARE_API_TOKEN")
        && !token.trim().is_empty()
    {
        return Ok(Some(token.trim().to_owned()));
    }
    if !std::io::stdin().is_terminal() {
        bail!("provide a Cloudflare API token in CLOUDFLARE_API_TOKEN or with --api-token-stdin");
    }
    Ok(None)
}
