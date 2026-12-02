//! Pure decisions for `clodex setup`: given what Cloudflare returned, what
//! (if anything) must change.

use serde_json::{Value, json};

/// The only redirect URI claude.ai uses for OAuth.
pub const CLAUDE_CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";

fn desired_dcr() -> Value {
    json!({
        "enabled": true,
        "allowed_uris": [CLAUDE_CALLBACK],
        "allow_any_on_localhost": false,
        "allow_any_on_loopback": false,
    })
}

fn default_grant() -> Value {
    json!({"session_duration": "336h", "access_token_lifetime": "15m"})
}

/// The `oauth_configuration` to set, or `None` when the app already has
/// Managed OAuth on with DCR restricted to exactly the claude.ai callback.
pub fn oauth_update(app: &Value) -> Option<Value> {
    let oauth = &app["oauth_configuration"];
    let dcr = &oauth["dynamic_client_registration"];
    let uris_ok = dcr["allowed_uris"]
        .as_array()
        .is_some_and(|u| u.len() == 1 && u[0] == CLAUDE_CALLBACK);
    let ok = oauth["enabled"] == true
        && dcr["enabled"] == true
        && uris_ok
        && dcr["allow_any_on_localhost"] != true
        && dcr["allow_any_on_loopback"] != true;
    if ok {
        return None;
    }
    let grant = if oauth["grant"].is_object() {
        oauth["grant"].clone()
    } else {
        default_grant()
    };
    Some(json!({
        "enabled": true,
        "grant": grant,
        "dynamic_client_registration": desired_dcr(),
    }))
}

pub fn new_app_body(name: &str, hostname: &str, email: &str) -> Value {
    json!({
        "type": "self_hosted",
        "name": name,
        "domain": hostname,
        "destinations": [{"type": "public", "uri": hostname}],
        "session_duration": "720h",
        "app_launcher_visible": false,
        "http_only_cookie_attribute": true,
        "policies": [{
            "name": "Allow clodex owner",
            "decision": "allow",
            "precedence": 1,
            "include": [{"email": {"email": email}}],
        }],
        "oauth_configuration": {
            "enabled": true,
            "grant": default_grant(),
            "dynamic_client_registration": desired_dcr(),
        },
    })
}

/// Full PUT body for an existing app: its current settings with a new
/// `oauth_configuration`, and its policies kept by reference.
pub fn app_update_body(app: &Value, oauth: Value) -> Value {
    let mut body = serde_json::Map::new();
    for key in [
        "type",
        "name",
        "domain",
        "destinations",
        "self_hosted_domains",
        "session_duration",
        "app_launcher_visible",
        "allowed_idps",
        "auto_redirect_to_identity",
        "http_only_cookie_attribute",
        "enable_binding_cookie",
        "options_preflight_bypass",
        "same_site_cookie_attribute",
        "custom_deny_url",
        "custom_deny_message",
        "logo_url",
        "tags",
        "cors_headers",
    ] {
        if let Some(value) = app.get(key).filter(|v| !v.is_null()) {
            body.insert(key.to_owned(), value.clone());
        }
    }
    if body.contains_key("destinations") {
        body.remove("self_hosted_domains");
    }
    if let Some(policies) = app["policies"].as_array() {
        let refs: Vec<Value> = policies
            .iter()
            .filter_map(|p| {
                p["id"]
                    .as_str()
                    .map(|id| json!({"id": id, "precedence": p["precedence"]}))
            })
            .collect();
        body.insert("policies".into(), Value::Array(refs));
    }
    body.insert("oauth_configuration".into(), oauth);
    Value::Object(body)
}

fn includes_email(policy: &Value, email: &str) -> bool {
    policy["include"].as_array().is_some_and(|rules| {
        rules.iter().any(|r| {
            r["email"]["email"]
                .as_str()
                .is_some_and(|e| e.eq_ignore_ascii_case(email))
        })
    })
}

/// Does an allow policy include this exact email?
pub fn policy_allows_email(policies: &Value, email: &str) -> bool {
    policies.as_array().is_some_and(|ps| {
        ps.iter()
            .any(|p| p["decision"] == "allow" && includes_email(p, email))
    })
}

/// Describe allow rules that admit anyone other than `email`.
pub fn other_allowed(policies: &Value, email: &str) -> Vec<String> {
    let mut out = Vec::new();
    for policy in policies.as_array().into_iter().flatten() {
        if policy["decision"] != "allow" && policy["decision"] != "bypass" {
            continue;
        }
        for rule in policy["include"].as_array().into_iter().flatten() {
            match rule.as_object().and_then(|o| o.iter().next()) {
                Some((kind, value)) if kind == "email" => {
                    if let Some(e) = value["email"].as_str()
                        && !e.eq_ignore_ascii_case(email)
                    {
                        out.push(e.to_owned());
                    }
                }
                Some((kind, _)) => out.push(format!("a \"{kind}\" rule")),
                None => {}
            }
        }
    }
    out
}

/// The tunnel config with `hostname -> service` as the first rule and a 404
/// catch-all last, keeping other hostnames. `None` when already correct.
pub fn desired_ingress(current: &Value, hostname: &str, service: &str) -> Option<Value> {
    let rules = current["ingress"].as_array().cloned().unwrap_or_default();
    let has_rule = rules
        .iter()
        .any(|r| r["hostname"] == hostname && r["service"] == service);
    let ends_with_catch_all = rules
        .last()
        .is_some_and(|r| r.get("hostname").is_none_or(Value::is_null));
    if has_rule && ends_with_catch_all {
        return None;
    }
    let mut ingress: Vec<Value> =
        vec![json!({"hostname": hostname, "service": service, "originRequest": {}})];
    for rule in &rules {
        let is_catch_all = rule.get("hostname").is_none_or(Value::is_null);
        if !is_catch_all && rule["hostname"] != hostname {
            ingress.push(rule.clone());
        }
    }
    let catch_all = rules
        .iter()
        .rev()
        .find(|r| r.get("hostname").is_none_or(Value::is_null))
        .cloned()
        .unwrap_or_else(|| json!({"service": "http_status:404"}));
    ingress.push(catch_all);
    let mut config = if current.is_object() {
        current.clone()
    } else {
        json!({})
    };
    config["ingress"] = Value::Array(ingress);
    Some(config)
}

#[derive(Debug, PartialEq, Eq)]
pub enum DnsPlan {
    Ok,
    Create,
    /// A correct CNAME that is not proxied (record id).
    Proxy(String),
    Conflict(String),
}

pub fn dns_plan(records: &Value, target: &str) -> DnsPlan {
    let records = records.as_array().cloned().unwrap_or_default();
    if records.is_empty() {
        return DnsPlan::Create;
    }
    for record in &records {
        if record["type"] == "CNAME" && record["content"].as_str() == Some(target) {
            if record["proxied"] == true {
                return DnsPlan::Ok;
            }
            return DnsPlan::Proxy(record["id"].as_str().unwrap_or_default().to_owned());
        }
    }
    let first = &records[0];
    DnsPlan::Conflict(format!(
        "{} {}",
        first["type"].as_str().unwrap_or("?"),
        first["content"].as_str().unwrap_or("?")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spike_app() -> Value {
        json!({
            "id": "app1", "type": "self_hosted", "name": "clodex", "aud": "aud1",
            "domain": "clodex.example.com",
            "destinations": [{"type": "public", "uri": "clodex.example.com"}],
            "self_hosted_domains": ["clodex.example.com"],
            "session_duration": "720h", "allowed_idps": [],
            "policies": [{"id": "p1", "precedence": 1, "decision": "allow",
                          "include": [{"email": {"email": "me@example.com"}}]}],
            "oauth_configuration": {
                "enabled": true,
                "grant": {"session_duration": "336h", "access_token_lifetime": "15m"},
                "dynamic_client_registration": {
                    "enabled": true, "allowed_uris": [CLAUDE_CALLBACK],
                    "allow_any_on_localhost": false, "allow_any_on_loopback": false
                }
            }
        })
    }

    #[test]
    fn existing_spike_app_needs_no_change() {
        assert_eq!(oauth_update(&spike_app()), None);
        assert!(policy_allows_email(
            &spike_app()["policies"],
            "ME@example.com"
        ));
        assert!(other_allowed(&spike_app()["policies"], "me@example.com").is_empty());
    }

    #[test]
    fn oauth_is_turned_on_and_restricted() {
        let mut app = spike_app();
        app["oauth_configuration"] = json!(null);
        let oauth = oauth_update(&app).unwrap();
        assert_eq!(oauth["enabled"], true);
        assert_eq!(
            oauth["dynamic_client_registration"]["allowed_uris"],
            json!([CLAUDE_CALLBACK])
        );
        let mut loose = spike_app();
        loose["oauth_configuration"]["dynamic_client_registration"]["allowed_uris"] =
            json!([CLAUDE_CALLBACK, "https://evil.example/cb"]);
        assert!(oauth_update(&loose).is_some());
        let body = app_update_body(&app, oauth);
        assert_eq!(body["policies"], json!([{"id": "p1", "precedence": 1}]));
        assert!(body.get("self_hosted_domains").is_none());
        assert!(body.get("aud").is_none() && body.get("id").is_none());
    }

    #[test]
    fn ingress_is_added_once_and_keeps_other_hosts() {
        let current = json!({"ingress": [
            {"hostname": "other.example.com", "service": "http://127.0.0.1:3000"},
            {"service": "http_status:404"}
        ]});
        let new = desired_ingress(&current, "clodex.example.com", "http://127.0.0.1:8787").unwrap();
        let rules = new["ingress"].as_array().unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0]["hostname"], "clodex.example.com");
        assert_eq!(rules[1]["hostname"], "other.example.com");
        assert_eq!(rules[2]["service"], "http_status:404");
        assert_eq!(
            desired_ingress(&new, "clodex.example.com", "http://127.0.0.1:8787"),
            None
        );
        let moved = desired_ingress(&new, "clodex.example.com", "http://127.0.0.1:9999").unwrap();
        assert_eq!(moved["ingress"].as_array().unwrap().len(), 3);
        assert!(desired_ingress(&Value::Null, "h.example.com", "http://127.0.0.1:1").is_some());
    }

    #[test]
    fn dns_plans() {
        let t = "abc.cfargotunnel.com";
        assert_eq!(dns_plan(&json!([]), t), DnsPlan::Create);
        assert_eq!(
            dns_plan(
                &json!([{"id": "r", "type": "CNAME", "content": t, "proxied": true}]),
                t
            ),
            DnsPlan::Ok
        );
        assert_eq!(
            dns_plan(
                &json!([{"id": "r", "type": "CNAME", "content": t, "proxied": false}]),
                t
            ),
            DnsPlan::Proxy("r".into())
        );
        assert!(matches!(
            dns_plan(&json!([{"id": "r", "type": "A", "content": "1.2.3.4"}]), t),
            DnsPlan::Conflict(_)
        ));
    }

    #[test]
    fn new_app_has_owner_policy_and_oauth() {
        let body = new_app_body("clodex", "c.example.com", "me@example.com");
        assert!(policy_allows_email(&body["policies"], "me@example.com"));
        assert_eq!(oauth_update(&body), None);
    }
}
