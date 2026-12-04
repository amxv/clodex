//! Deploy the relay Worker through the Cloudflare REST API: no wrangler, no
//! Node. The Worker source is embedded in the clodex binary.
//!
//! Needs only an account API token with Workers Scripts: Edit. Durable
//! Objects with SQLite storage are on the Workers Free plan, and the relay
//! uses no KV, so nothing else is required.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::cloudflare::{ApiError, Cloudflare, Part};
use crate::relay::{MAIN_MODULE, SOURCES, build_id};

/// Bump only with a matching new migration step for the `Relay` class.
const MIGRATION_TAG: &str = "v1";
const COMPATIBILITY_DATE: &str = "2026-09-01";
/// `enable_request_signal`: the relay hears when claude.ai closes a request
/// (which cancels the call) and tells clodex to stop the command. Dates from
/// 2026-11-17 turn it on by default.
const COMPATIBILITY_FLAGS: &[&str] = &["enable_request_signal"];
/// Cloudflare's error code for "this account has no workers.dev subdomain yet".
const NO_SUBDOMAIN: u64 = 10007;

pub struct Target<'a> {
    pub account_id: &'a str,
    pub worker_name: &'a str,
    pub origin: &'a str,
    pub device_secret: &'a str,
}

/// The account's workers.dev subdomain, or `None` if it has none yet.
pub async fn subdomain(cf: &Cloudflare, account_id: &str) -> Result<Option<String>> {
    match cf
        .get(&format!("/accounts/{account_id}/workers/subdomain"))
        .await
    {
        Ok(result) => Ok(result["subdomain"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)),
        Err(e) if ApiError::has_code(&e, NO_SUBDOMAIN) || ApiError::status_of(&e) == Some(404) => {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Register a workers.dev subdomain for an account that has none.
pub async fn register_subdomain(cf: &Cloudflare, account_id: &str, name: &str) -> Result<String> {
    let result = cf
        .put(
            &format!("/accounts/{account_id}/workers/subdomain"),
            &json!({ "subdomain": name }),
        )
        .await?;
    Ok(result["subdomain"].as_str().unwrap_or(name).to_owned())
}

/// A workers.dev label: lowercase letters, digits and inner hyphens.
pub fn valid_label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Turn an account name like "Jane.Doe@example.com's Account" into a label.
pub fn suggest_label(account_name: &str, random: &str) -> String {
    let base = account_name.split('@').next().unwrap_or("");
    let mut label: String = base
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while label.contains("--") {
        label = label.replace("--", "-");
    }
    let label = label.trim_matches('-');
    let label: String = label.chars().take(40).collect();
    let label = label.trim_end_matches('-');
    if label.is_empty() {
        format!("clodex-{random}")
    } else {
        format!("{label}-{random}")
    }
}

/// The deployed script's migration tag, or `None` if the script does not exist.
async fn existing_migration_tag(
    cf: &Cloudflare,
    account_id: &str,
    name: &str,
) -> Result<Option<Option<String>>> {
    let scripts = cf
        .get(&format!("/accounts/{account_id}/workers/scripts"))
        .await?;
    Ok(scripts.as_array().into_iter().flatten().find_map(|s| {
        (s["id"].as_str() == Some(name)).then(|| s["migration_tag"].as_str().map(str::to_owned))
    }))
}

pub fn metadata(target: &Target, migration: bool) -> Value {
    let mut metadata = json!({
        "main_module": MAIN_MODULE,
        "compatibility_date": COMPATIBILITY_DATE,
        "compatibility_flags": COMPATIBILITY_FLAGS,
        "bindings": [
            {"name": "RELAY", "type": "durable_object_namespace", "class_name": "Relay"},
            {"name": "ORIGIN", "type": "plain_text", "text": target.origin},
            {"name": "RELAY_BUILD", "type": "plain_text", "text": build_id()},
            {"name": "DEVICE_SECRET", "type": "secret_text", "text": target.device_secret},
        ],
    });
    if migration {
        metadata["migrations"] = json!({
            "new_tag": MIGRATION_TAG,
            "steps": [{"new_sqlite_classes": ["Relay"]}],
        });
    }
    metadata
}

/// Upload (or update) the relay and turn on its workers.dev route. The
/// Durable Object's data (connections, tool list) survives an update.
pub async fn deploy(cf: &Cloudflare, target: &Target<'_>) -> Result<bool> {
    let existing = existing_migration_tag(cf, target.account_id, target.worker_name).await?;
    let migration = match &existing {
        None | Some(None) => true,
        Some(Some(tag)) if tag == MIGRATION_TAG => false,
        Some(Some(tag)) => bail!(
            "the Worker {} has migration tag {tag}, which this clodex does not know. Was it deployed by a newer clodex?",
            target.worker_name
        ),
    };
    let mut parts = vec![Part {
        name: "metadata".into(),
        content_type: "application/json",
        body: metadata(target, migration).to_string().into_bytes(),
    }];
    for (name, source) in SOURCES {
        parts.push(Part {
            name: (*name).to_owned(),
            content_type: "application/javascript+module",
            body: source.as_bytes().to_vec(),
        });
    }
    let script = format!(
        "/accounts/{}/workers/scripts/{}",
        target.account_id, target.worker_name
    );
    let result = cf
        .put_multipart(&script, parts)
        .await
        .context("upload the relay Worker")?;
    tracing::debug!(usage_model = %result["usage_model"], "relay uploaded");
    cf.post(
        &format!("{script}/subdomain"),
        &json!({"enabled": true, "previews_enabled": false}),
    )
    .await
    .context("turn on the relay's workers.dev address")?;
    Ok(existing.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert!(valid_label("jane-doe-1a2b"));
        assert!(!valid_label("-x"));
        assert!(!valid_label("Upper"));
        assert!(!valid_label("a_b"));
        assert_eq!(
            suggest_label("Jane.Doe@example.com's Account", "1a2b"),
            "jane-doe-1a2b"
        );
        assert_eq!(suggest_label("@@", "1a2b"), "clodex-1a2b");
        assert!(valid_label(&suggest_label(
            "A__very..long--name_with_lots_of_characters_more_than_forty@x",
            "zz"
        )));
    }

    #[test]
    fn metadata_binds_the_secret_and_migrates_only_first_time() {
        let target = Target {
            account_id: "a",
            worker_name: "clodex-1",
            origin: "https://clodex-1.me.workers.dev",
            device_secret: "s3cret",
        };
        let first = metadata(&target, true);
        assert_eq!(first["main_module"], MAIN_MODULE);
        assert_eq!(first["migrations"]["new_tag"], MIGRATION_TAG);
        assert_eq!(
            first["compatibility_flags"],
            serde_json::json!(["enable_request_signal"])
        );
        let bindings = first["bindings"].as_array().unwrap();
        let secret = bindings
            .iter()
            .find(|b| b["name"] == "DEVICE_SECRET")
            .unwrap();
        assert_eq!(secret["type"], "secret_text");
        assert!(metadata(&target, false).get("migrations").is_none());
    }
}
