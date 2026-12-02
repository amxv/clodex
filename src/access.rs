//! Verification of the `Cf-Access-Jwt-Assertion` header that Cloudflare Access
//! adds to every request it lets through to the origin.
//!
//! The tunnel alone is not trusted: every request must carry a JWT signed by the
//! team's Access keys, issued by the team domain, for this application's AUD
//! tag, and for the one allowed email.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;
use tokio::sync::RwLock;

pub const ASSERTION_HEADER: &str = "cf-access-jwt-assertion";

/// Minimum gap between two JWKS refreshes triggered by an unknown `kid`.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Deserialize)]
pub struct AccessClaims {
    pub email: Option<String>,
    pub sub: Option<String>,
    pub iss: String,
    #[serde(rename = "type")]
    pub token_type: Option<String>,
    pub exp: u64,
    pub iat: Option<u64>,
}

/// Identity attached to the request after successful verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessIdentity {
    pub email: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthError {
    Missing,
    Malformed(String),
    UnknownKey(String),
    Invalid(String),
    WrongIdentity(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "missing Cf-Access-Jwt-Assertion"),
            Self::Malformed(e) => write!(f, "malformed Access JWT: {e}"),
            Self::UnknownKey(kid) => write!(f, "Access JWT signed by unknown key id {kid}"),
            Self::Invalid(e) => write!(f, "Access JWT rejected: {e}"),
            Self::WrongIdentity(e) => write!(f, "Access identity not allowed: {e}"),
        }
    }
}

/// Static verification policy, independent of where keys come from.
#[derive(Debug, Clone)]
pub struct AccessPolicy {
    pub issuer: String,
    pub audience: String,
    pub allowed_email: String,
}

impl AccessPolicy {
    pub fn new(team_domain: &str, audience: &str, allowed_email: &str) -> Self {
        let domain = team_domain
            .trim_start_matches("https://")
            .trim_end_matches('/');
        Self {
            issuer: format!("https://{domain}"),
            audience: audience.to_owned(),
            allowed_email: allowed_email.to_ascii_lowercase(),
        }
    }

    pub fn certs_url(&self) -> String {
        format!("{}/cdn-cgi/access/certs", self.issuer)
    }

    /// Verify a token against an already-resolved key.
    pub fn verify(&self, token: &str, key: &DecodingKey) -> Result<AccessIdentity, AuthError> {
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[&self.audience]);
        validation.set_issuer(&[&self.issuer]);
        validation.set_required_spec_claims(&["exp", "iss", "aud"]);
        let data = decode::<AccessClaims>(token, key, &validation)
            .map_err(|e| AuthError::Invalid(e.to_string()))?;
        let claims = data.claims;
        match claims.email.as_deref() {
            Some(email) if email.eq_ignore_ascii_case(&self.allowed_email) => Ok(AccessIdentity {
                email: email.to_owned(),
            }),
            Some(email) => Err(AuthError::WrongIdentity(format!("email {email}"))),
            None => Err(AuthError::WrongIdentity(format!(
                "no email claim (sub={:?}, type={:?})",
                claims.sub, claims.token_type
            ))),
        }
    }
}

pub fn parse_jwks(set: &JwkSet) -> Result<HashMap<String, DecodingKey>> {
    let mut keys = HashMap::new();
    for jwk in &set.keys {
        let Some(kid) = jwk.common.key_id.clone() else {
            continue;
        };
        let key = DecodingKey::from_jwk(jwk).with_context(|| format!("bad JWK {kid}"))?;
        keys.insert(kid, key);
    }
    if keys.is_empty() {
        bail!("JWKS contained no usable keys");
    }
    Ok(keys)
}

struct KeyCache {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Option<Instant>,
}

/// Verifier that fetches and caches the team's Access signing keys.
pub struct AccessVerifier {
    policy: AccessPolicy,
    http: reqwest::Client,
    cache: RwLock<KeyCache>,
}

impl AccessVerifier {
    pub fn new(policy: AccessPolicy) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            policy,
            http,
            cache: RwLock::new(KeyCache {
                keys: HashMap::new(),
                fetched_at: None,
            }),
        })
    }

    /// Build a verifier with pre-loaded keys (tests and offline use).
    pub fn with_keys(policy: AccessPolicy, keys: HashMap<String, DecodingKey>) -> Result<Self> {
        let verifier = Self::new(policy)?;
        verifier.cache.try_write()?.keys = keys;
        Ok(verifier)
    }

    pub fn policy(&self) -> &AccessPolicy {
        &self.policy
    }

    /// Fetch the JWKS now; used at startup so a bad team domain fails fast.
    pub async fn refresh(&self) -> Result<usize> {
        let url = self.policy.certs_url();
        let set: JwkSet = self
            .http
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .with_context(|| format!("fetch {url}"))?
            .json()
            .await
            .with_context(|| format!("parse {url}"))?;
        let keys = parse_jwks(&set)?;
        let count = keys.len();
        let mut cache = self.cache.write().await;
        cache.keys = keys;
        cache.fetched_at = Some(Instant::now());
        Ok(count)
    }

    pub async fn verify(&self, token: Option<&str>) -> Result<AccessIdentity, AuthError> {
        let token = token.ok_or(AuthError::Missing)?;
        let header = decode_header(token).map_err(|e| AuthError::Malformed(e.to_string()))?;
        let kid = header
            .kid
            .ok_or_else(|| AuthError::Malformed("no kid".into()))?;
        {
            let cache = self.cache.read().await;
            if let Some(key) = cache.keys.get(&kid) {
                return self.policy.verify(token, key);
            }
        }
        let stale = {
            let cache = self.cache.read().await;
            cache
                .fetched_at
                .is_none_or(|t| t.elapsed() >= REFRESH_COOLDOWN)
        };
        if stale && let Err(error) = self.refresh().await {
            tracing::warn!(%error, "JWKS refresh failed");
        }
        let cache = self.cache.read().await;
        let key = cache.keys.get(&kid).ok_or(AuthError::UnknownKey(kid))?;
        self.policy.verify(token, key)
    }
}
