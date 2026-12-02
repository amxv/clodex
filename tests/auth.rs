//! Cloudflare Access assertion checks and the MCP HTTP surface behind them.

mod common;

use axum::body::Body;
use clodex::access::AuthError;
use clodex::mcp::{build_mcp_app, require_loopback};
use common::*;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn accepts_valid_token() {
    let identity = verifier().verify(Some(&sign(good_claims()))).await.unwrap();
    assert_eq!(identity.email, EMAIL);
}

#[tokio::test]
async fn email_match_is_case_insensitive() {
    let token = sign(with(good_claims(), "email", json!("Owner@Example.com")));
    assert!(verifier().verify(Some(&token)).await.is_ok());
}

#[tokio::test]
async fn rejects_missing_and_garbage() {
    let v = verifier();
    assert_eq!(v.verify(None).await, Err(AuthError::Missing));
    assert!(matches!(
        v.verify(Some("not-a-jwt")).await,
        Err(AuthError::Malformed(_))
    ));
}

#[tokio::test]
async fn rejects_wrong_claims() {
    let v = verifier();
    let cases = [
        with(good_claims(), "aud", json!(["other-app"])),
        with(
            good_claims(),
            "iss",
            json!("https://evil.cloudflareaccess.com"),
        ),
        with(good_claims(), "exp", json!(now() - 3600)),
    ];
    for claims in cases {
        let result = v.verify(Some(&sign(claims.clone()))).await;
        assert!(
            matches!(result, Err(AuthError::Invalid(_))),
            "{claims}: {result:?}"
        );
    }
}

#[tokio::test]
async fn rejects_other_identities() {
    let v = verifier();
    let other = sign(with(good_claims(), "email", json!("someone@else.com")));
    assert!(matches!(
        v.verify(Some(&other)).await,
        Err(AuthError::WrongIdentity(_))
    ));
    let mut service = good_claims();
    service.as_object_mut().unwrap().remove("email");
    assert!(matches!(
        v.verify(Some(&sign(service))).await,
        Err(AuthError::WrongIdentity(_))
    ));
}

#[tokio::test]
async fn rejects_tampered_signature_and_unknown_kid() {
    let v = verifier();
    let token = sign(good_claims());
    let (rest, sig) = token.rsplit_once('.').unwrap();
    let flipped = if sig.starts_with('A') { "B" } else { "A" };
    let tampered = format!("{rest}.{flipped}{}", &sig[1..]);
    assert!(matches!(
        v.verify(Some(&tampered)).await,
        Err(AuthError::Invalid(_))
    ));

    let pem = include_bytes!("fixtures/test-signing-key.pem");
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("rotated-kid".into());
    let unknown = encode(
        &header,
        &good_claims(),
        &EncodingKey::from_rsa_pem(pem).unwrap(),
    )
    .unwrap();
    // The verifier tries a JWKS refresh against the (unreachable) test team domain, then rejects.
    assert!(matches!(
        v.verify(Some(&unknown)).await,
        Err(AuthError::UnknownKey(_))
    ));
}

#[test]
fn only_loopback_binds_are_allowed() {
    assert!(require_loopback(&"127.0.0.1:8787".parse().unwrap()).is_ok());
    assert!(require_loopback(&"[::1]:8787".parse().unwrap()).is_ok());
    assert!(require_loopback(&"0.0.0.0:8787".parse().unwrap()).is_err());
    assert!(require_loopback(&"192.168.1.5:8787".parse().unwrap()).is_err());
}

pub fn mcp_post(token: Option<&str>, host: &str, body: Value) -> Request<Body> {
    let mut builder = Request::post("/mcp")
        .header("host", host)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18");
    if let Some(token) = token {
        builder = builder.header("cf-access-jwt-assertion", token);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

async fn body_json(response: axum::response::Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("not json: {}", String::from_utf8_lossy(&bytes)))
}

#[tokio::test]
async fn http_rejects_requests_without_valid_assertion() {
    let t = engine();
    let app = build_mcp_app(t.engine.clone(), verifier(), HOST);
    let target = t.path("pwned").to_string_lossy().into_owned();
    let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                      "params":{"name":"Write","arguments":{"file_path": target, "content": "x"}}});
    let none = app
        .clone()
        .oneshot(mcp_post(None, HOST, call.clone()))
        .await
        .unwrap();
    assert_eq!(none.status(), StatusCode::FORBIDDEN);

    for claims in [
        with(good_claims(), "aud", json!(["other-app"])),
        with(good_claims(), "email", json!("intruder@example.com")),
        with(good_claims(), "exp", json!(now() - 3600)),
    ] {
        let bad = app
            .clone()
            .oneshot(mcp_post(Some(&sign(claims)), HOST, call.clone()))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::FORBIDDEN);
    }
    // A header Access would add but an attacker could forge is not trusted alone.
    let forged = Request::post("/mcp")
        .header("host", HOST)
        .header("content-type", "application/json")
        .header("cf-access-authenticated-user-email", EMAIL)
        .body(Body::from(call.to_string()))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(forged).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let other_path = app
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(other_path.status(), StatusCode::FORBIDDEN);
    assert!(!t.path("pwned").exists(), "a rejected call must not run");
    assert!(t.history.list(&Default::default()).unwrap().is_empty());
}

#[tokio::test]
async fn http_serves_claude_code_tools_with_valid_assertion() {
    let t = engine();
    let app = build_mcp_app(t.engine.clone(), verifier(), HOST);
    let token = sign(good_claims());
    let list = app
        .clone()
        .oneshot(mcp_post(
            Some(&token),
            HOST,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        ))
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let list = body_json(list).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        ["Bash", "Edit", "Read", "SetAgentAlias", "TaskStop", "Write"]
    );
    let bash = tools.iter().find(|t| t["name"] == "Bash").unwrap();
    let props = bash["inputSchema"]["properties"].as_object().unwrap();
    for key in ["command", "timeout", "description", "run_in_background"] {
        assert!(props.contains_key(key), "Bash is missing {key}");
    }
    let edit = tools.iter().find(|t| t["name"] == "Edit").unwrap();
    let required: Vec<&str> = edit["inputSchema"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        required.contains(&"file_path")
            && required.contains(&"old_string")
            && required.contains(&"new_string")
    );

    // A stateless 2026-07-28 style call carrying claude.ai's conversation key.
    let target = t.path("hello.txt");
    let call = app
        .clone()
        .oneshot(mcp_post(
            Some(&token),
            HOST,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                   "params":{"name":"Write",
                             "arguments":{"file_path": target.to_string_lossy(), "content": "from-claude\n"},
                             "_meta":{"com.anthropic/session":"v1.abc"}}}),
        ))
        .await
        .unwrap();
    assert_eq!(call.status(), StatusCode::OK);
    let body = body_json(call).await;
    assert_eq!(
        body["result"]["content"][0]["text"],
        format!("File created successfully at: {}", target.display())
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "from-claude\n");
    let recorded = t.history.list(&Default::default()).unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].conversation, clodex::tools::label_for("v1.abc"));

    let foreign_host = app
        .oneshot(mcp_post(
            Some(&token),
            "evil.example.net",
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
        ))
        .await
        .unwrap();
    assert!(foreign_host.status().is_client_error());
}
