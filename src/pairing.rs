//! `clodex pair` and `clodex disconnect`: owner actions on the relay that work
//! whether or not clodex is running.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Result, bail};
use serde_json::json;

use crate::config::Config;
use crate::paths::Paths;
use crate::relay::{DeviceApi, PairingCode, require_secret};

fn api(paths: &Paths, config: &Config) -> Result<DeviceApi> {
    DeviceApi::new(&config.relay_url, require_secret(paths)?)
}

pub async fn new_code(paths: &Paths, config: &Config) -> Result<PairingCode> {
    api(paths, config)?.pair().await
}

pub fn print_code(code: &PairingCode, config: &Config) {
    println!("Pairing code: {}", code.code);
    println!(
        "It works once, within {} minutes. In claude.ai, or Gemini (experimental), connect the clodex connector",
        code.expires_in / 60
    );
    println!(
        "({}) and enter the code on the page that opens.",
        config.mcp_url()
    );
}

pub async fn pair(paths: &Paths, as_json: bool) -> Result<()> {
    let config = Config::load(paths)?;
    let code = new_code(paths, &config).await?;
    if as_json {
        println!(
            "{}",
            json!({"code": code.code, "expires_in": code.expires_in, "connector_url": config.mcp_url()})
        );
    } else {
        print_code(&code, &config);
    }
    Ok(())
}

pub async fn disconnect(paths: &Paths, yes: bool) -> Result<()> {
    let config = Config::load(paths)?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("pass --yes to disconnect without a prompt");
        }
        print!("Disconnect every claude.ai and Gemini connection to this computer? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
            println!("Nothing changed.");
            return Ok(());
        }
    }
    let revoked = api(paths, &config)?.revoke_all().await?;
    println!(
        "Disconnected {revoked} connection{}. Every token the relay issued is revoked.",
        if revoked == 1 { "" } else { "s" }
    );
    println!(
        "To connect again, connect the clodex connector in claude.ai or Gemini and enter a code from `clodex pair`."
    );
    Ok(())
}
