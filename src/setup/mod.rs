//! `clodex setup`: provision or reuse the Cloudflare side through the API.
//!
//! Idempotent. Each resource is looked up first and only changed when it
//! differs from what clodex needs:
//! - Access application (self-hosted, the hostname) with Managed OAuth on and
//!   Dynamic Client Registration limited to the claude.ai callback, plus an
//!   allow policy for the owner's email;
//! - a remotely managed named Tunnel with ingress `hostname -> 127.0.0.1:<port>`;
//! - a proxied CNAME `hostname -> <tunnel>.cfargotunnel.com`;
//! - the connector token, saved owner-only in the config directory.

pub mod cloudflare;
pub mod plan;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::config::{Config, DEFAULT_LIVEBOARD_PORT, DEFAULT_MCP_PORT, DEFAULT_RETENTION_DAYS};
use crate::paths::{Paths, write_private_file};
use cloudflare::Cloudflare;
use plan::{
    CLAUDE_CALLBACK, DnsPlan, app_update_body, desired_ingress, dns_plan, new_app_body,
    oauth_update, policy_allows_email,
};

pub struct SetupOptions {
    pub hostname: String,
    pub email: String,
    pub tunnel_name: String,
    pub app_name: String,
    pub mcp_port: u16,
    pub liveboard_port: u16,
    pub api_token: String,
}

fn step(message: &str) {
    println!("  - {message}");
}

pub async fn run(paths: &Paths, opts: SetupOptions) -> Result<Config> {
    let hostname = opts
        .hostname
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if hostname.split('.').count() < 3 {
        bail!("use a subdomain such as clodex.example.com for --hostname");
    }
    let email = opts.email.trim().to_ascii_lowercase();
    let cf = Cloudflare::new(opts.api_token)?;
    paths.ensure()?;
    println!("Setting up clodex on {hostname} for {email}");

    // Zone and account.
    let (zone_id, zone_name, account_id) = find_zone(&cf, &hostname).await?;
    step(&format!("zone {zone_name} (account {account_id})"));

    // Zero Trust organization (team domain = JWT issuer).
    let org = cf
        .get(&format!("/accounts/{account_id}/access/organizations"))
        .await
        .context("read the Zero Trust organization; open Cloudflare One once to create it")?;
    let team_domain = org["auth_domain"]
        .as_str()
        .filter(|d| !d.is_empty())
        .context("the account has no Zero Trust team domain yet; open Cloudflare One (one.dash.cloudflare.com) once to create it")?
        .to_owned();
    step(&format!("Zero Trust team domain {team_domain}"));

    // Identity provider: only add one-time PIN when the account has no IdP at all.
    let idps = cf
        .get(&format!("/accounts/{account_id}/access/identity_providers"))
        .await?;
    if idps.as_array().is_none_or(|a| a.is_empty()) {
        cf.post(
            &format!("/accounts/{account_id}/access/identity_providers"),
            &json!({"name": "Email one-time PIN", "type": "onetimepin", "config": {}}),
        )
        .await?;
        step("created the email one-time PIN login method");
    }

    // Access application.
    let apps = cf
        .get(&format!("/accounts/{account_id}/access/apps"))
        .await?;
    let existing = apps.as_array().and_then(|apps| {
        apps.iter()
            .find(|a| {
                a["type"] == "self_hosted"
                    && (a["domain"].as_str() == Some(hostname.as_str())
                        || a["self_hosted_domains"].as_array().is_some_and(|d| {
                            d.iter().any(|x| x.as_str() == Some(hostname.as_str()))
                        }))
            })
            .cloned()
    });
    let app = match existing {
        Some(app) => {
            let app_id = app["id"].as_str().context("app without id")?.to_owned();
            if let Some(oauth) = oauth_update(&app) {
                cf.put(
                    &format!("/accounts/{account_id}/access/apps/{app_id}"),
                    &app_update_body(&app, oauth),
                )
                .await?;
                step(&format!(
                    "Access app \"{}\": set Managed OAuth with DCR limited to the claude.ai callback",
                    app["name"].as_str().unwrap_or("")
                ));
            } else {
                step(&format!(
                    "Access app \"{}\" already has Managed OAuth for claude.ai",
                    app["name"].as_str().unwrap_or("")
                ));
            }
            let policies = cf
                .get(&format!(
                    "/accounts/{account_id}/access/apps/{app_id}/policies"
                ))
                .await?;
            if !policy_allows_email(&policies, &email) {
                let precedence = policies.as_array().map_or(1, |p| p.len() + 1);
                cf.post(
                    &format!("/accounts/{account_id}/access/apps/{app_id}/policies"),
                    &json!({
                        "name": "Allow clodex owner", "decision": "allow", "precedence": precedence,
                        "include": [{"email": {"email": email}}],
                    }),
                )
                .await?;
                step(&format!("added an Access policy allowing {email}"));
            }
            let others = plan::other_allowed(&policies, &email);
            if !others.is_empty() {
                println!(
                    "    note: this Access app also lets in {}; clodex itself only accepts {email}.",
                    others.join(", ")
                );
            }
            cf.get(&format!("/accounts/{account_id}/access/apps/{app_id}"))
                .await?
        }
        None => {
            let app = cf
                .post(
                    &format!("/accounts/{account_id}/access/apps"),
                    &new_app_body(&opts.app_name, &hostname, &email),
                )
                .await?;
            step(&format!(
                "created Access app \"{}\" with Managed OAuth",
                opts.app_name
            ));
            app
        }
    };
    let aud = app["aud"]
        .as_str()
        .context("Access app has no AUD tag")?
        .to_owned();
    if oauth_update(&app).is_some() {
        bail!("the Access app's OAuth settings did not take effect; check it in Cloudflare One");
    }

    // Tunnel.
    let tunnels = cf
        .get(&format!(
            "/accounts/{account_id}/cfd_tunnel?name={}&is_deleted=false",
            opts.tunnel_name
        ))
        .await?;
    let tunnel = match tunnels.as_array().and_then(|t| t.first()).cloned() {
        Some(t) => {
            step(&format!("tunnel \"{}\" exists", opts.tunnel_name));
            t
        }
        None => {
            let t = cf
                .post(
                    &format!("/accounts/{account_id}/cfd_tunnel"),
                    &json!({"name": opts.tunnel_name, "config_src": "cloudflare"}),
                )
                .await?;
            step(&format!("created tunnel \"{}\"", opts.tunnel_name));
            t
        }
    };
    let tunnel_id = tunnel["id"]
        .as_str()
        .context("tunnel without id")?
        .to_owned();
    if tunnel["config_src"]
        .as_str()
        .is_some_and(|s| s != "cloudflare")
    {
        bail!(
            "tunnel \"{}\" is locally managed (config file); clodex needs a remotely managed tunnel. Pick another --tunnel-name.",
            opts.tunnel_name
        );
    }
    let service = format!("http://127.0.0.1:{}", opts.mcp_port);
    let current = cf
        .get(&format!(
            "/accounts/{account_id}/cfd_tunnel/{tunnel_id}/configurations"
        ))
        .await
        .unwrap_or(Value::Null);
    match desired_ingress(&current["config"], &hostname, &service) {
        Some(config) => {
            cf.put(
                &format!("/accounts/{account_id}/cfd_tunnel/{tunnel_id}/configurations"),
                &json!({ "config": config }),
            )
            .await?;
            step(&format!("tunnel ingress: {hostname} -> {service}"));
        }
        None => step(&format!(
            "tunnel ingress already routes {hostname} -> {service}"
        )),
    }
    let token = cf
        .get(&format!(
            "/accounts/{account_id}/cfd_tunnel/{tunnel_id}/token"
        ))
        .await?;
    let token = token.as_str().context("tunnel token missing")?;
    write_private_file(&paths.tunnel_token_file(), token.as_bytes())?;
    step(&format!(
        "saved the connector token to {} (owner-only)",
        paths.tunnel_token_file().display()
    ));

    // DNS.
    let target = format!("{tunnel_id}.cfargotunnel.com");
    let records = cf
        .get(&format!("/zones/{zone_id}/dns_records?name={hostname}"))
        .await?;
    match dns_plan(&records, &target) {
        DnsPlan::Ok => step(&format!("DNS {hostname} already points at the tunnel")),
        DnsPlan::Create => {
            cf.post(
                &format!("/zones/{zone_id}/dns_records"),
                &json!({
                    "type": "CNAME", "name": hostname, "content": target,
                    "proxied": true, "ttl": 1, "comment": "clodex tunnel",
                }),
            )
            .await?;
            step(&format!("created DNS {hostname} -> tunnel (proxied)"));
        }
        DnsPlan::Proxy(record_id) => {
            cf.patch(
                &format!("/zones/{zone_id}/dns_records/{record_id}"),
                &json!({"proxied": true}),
            )
            .await?;
            step(&format!("turned on proxying for DNS {hostname}"));
        }
        DnsPlan::Conflict(what) => bail!(
            "DNS {hostname} already exists ({what}). Remove it or choose another --hostname; clodex will not repoint it."
        ),
    }

    let previous = Config::load(paths).ok();
    let config = Config {
        public_host: hostname.clone(),
        team_domain,
        access_aud: aud,
        allowed_email: email,
        account_id,
        tunnel_id,
        tunnel_name: opts.tunnel_name,
        mcp_port: opts.mcp_port,
        liveboard_port: opts.liveboard_port,
        history_retention_days: previous
            .as_ref()
            .map_or(DEFAULT_RETENTION_DAYS, |c| c.history_retention_days),
        cloudflared: previous.and_then(|c| c.cloudflared),
    };
    config.save(paths)?;
    step(&format!("wrote {}", paths.config_file().display()));
    println!();
    println!("Done. In claude.ai: Settings > Connectors > Add custom connector");
    println!(
        "  URL: {}   (leave the OAuth client ID and secret empty)",
        config.mcp_url()
    );
    println!(
        "Sign-in uses Cloudflare Access; only {} is allowed.",
        config.allowed_email
    );
    println!("DCR is limited to {CLAUDE_CALLBACK}.");
    println!("Then run `clodex start` in the folder you want Claude to start in.");
    Ok(config)
}

async fn find_zone(cf: &Cloudflare, hostname: &str) -> Result<(String, String, String)> {
    let labels: Vec<&str> = hostname.split('.').collect();
    for i in 1..labels.len().saturating_sub(1) {
        let candidate = labels[i..].join(".");
        let zones = cf.get(&format!("/zones?name={candidate}")).await?;
        if let Some(zone) = zones.as_array().and_then(|z| z.first()) {
            let id = zone["id"].as_str().context("zone id")?.to_owned();
            let account = zone["account"]["id"]
                .as_str()
                .context("zone account id")?
                .to_owned();
            return Ok((id, candidate, account));
        }
    }
    bail!(
        "no Cloudflare zone found for {hostname}. The domain must be on Cloudflare and the API token needs Zone Read on it."
    )
}

/// Defaults for flags on a re-run: whatever the current config says.
pub fn defaults(paths: &Paths) -> (Option<String>, Option<String>, String, u16, u16) {
    match Config::load(paths) {
        Ok(c) => (
            Some(c.public_host),
            Some(c.allowed_email),
            c.tunnel_name,
            c.mcp_port,
            c.liveboard_port,
        ),
        Err(_) => (
            None,
            None,
            "clodex".into(),
            DEFAULT_MCP_PORT,
            DEFAULT_LIVEBOARD_PORT,
        ),
    }
}
