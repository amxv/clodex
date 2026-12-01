use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use clodex_auth_spike::access::{AccessPolicy, AccessVerifier, AuthError, parse_jwks};
use clodex_auth_spike::{build_app, require_loopback};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};
use tower::ServiceExt;

const TEAM: &str = "testteam.cloudflareaccess.com";
const AUD: &str = "test-aud-tag";
const EMAIL: &str = "owner@example.com";
const HOST: &str = "clodex.example.com";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn sign(claims: Value) -> String {
    let pem = include_bytes!("fixtures/test-signing-key.pem");
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("test-kid".into());
    encode(&header, &claims, &EncodingKey::from_rsa_pem(pem).unwrap()).unwrap()
}

fn good_claims() -> Value {
    json!({
        "aud": [AUD],
        "email": EMAIL,
        "exp": now() + 300,
        "iat": now(),
        "iss": format!("https://{TEAM}"),
        "sub": "user-123",
        "type": "app",
    })
}

fn with(mut claims: Value, key: &str, value: Value) -> Value {
    claims[key] = value;
    claims
}

fn verifier() -> Arc<AccessVerifier> {
    let set: JwkSet = serde_json::from_str(include_str!("fixtures/test-jwks.json")).unwrap();
    let policy = AccessPolicy::new(TEAM, AUD, EMAIL);
    Arc::new(AccessVerifier::with_keys(policy, parse_jwks(&set).unwrap()).unwrap())
}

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
    // The verifier tries a JWKS refresh against the (unreachable) test team domain,
    // then still rejects.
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

fn mcp_post(token: Option<&str>, host: &str, body: Value) -> Request<Body> {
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
    let app = build_app(verifier(), HOST);
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let none = app
        .clone()
        .oneshot(mcp_post(None, HOST, list.clone()))
        .await
        .unwrap();
    assert_eq!(none.status(), StatusCode::FORBIDDEN);

    let wrong_aud = sign(with(good_claims(), "aud", json!(["other-app"])));
    let bad = app
        .clone()
        .oneshot(mcp_post(Some(&wrong_aud), HOST, list))
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::FORBIDDEN);

    let other_path = app
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(other_path.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn http_serves_tools_with_valid_assertion() {
    let app = build_app(verifier(), HOST);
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
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"Bash") && names.contains(&"Whoami"));

    let call = app
        .clone()
        .oneshot(mcp_post(
            Some(&token),
            HOST,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                   "params":{"name":"Whoami","arguments":{}}}),
        ))
        .await
        .unwrap();
    assert_eq!(call.status(), StatusCode::OK);
    let text = body_json(call).await["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        text.contains(&format!("access_identity: {EMAIL}")),
        "{text}"
    );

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
