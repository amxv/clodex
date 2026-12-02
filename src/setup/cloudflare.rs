//! Minimal Cloudflare API v4 client. The API token is only held in memory and
//! sent in the Authorization header; it is never logged or written to disk.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

pub const API_BASE: &str = "https://api.cloudflare.com/client/v4";

pub struct Cloudflare {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Cloudflare {
    pub fn new(token: String) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .user_agent(concat!("clodex/", env!("CARGO_PKG_VERSION")))
                .build()?,
            base: API_BASE.to_owned(),
            token,
        })
    }

    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let url = format!("{}{}", self.base, path);
        let mut request = self
            .http
            .request(method.clone(), &url)
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("{method} {path}"))?;
        let status = response.status();
        let data: Value = response
            .json()
            .await
            .with_context(|| format!("{method} {path}: response was not JSON (HTTP {status})"))?;
        if data["success"].as_bool() != Some(true) {
            let errors = data["errors"]
                .as_array()
                .map(|errs| {
                    errs.iter()
                        .map(|e| {
                            format!("{} ({})", e["message"].as_str().unwrap_or("?"), e["code"])
                        })
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .unwrap_or_default();
            let hint =
                if status == reqwest::StatusCode::FORBIDDEN || errors.contains("Authentication") {
                    " - check the API token's permissions (see README: Setup)"
                } else {
                    ""
                };
            bail!("Cloudflare API {method} {path} failed (HTTP {status}): {errors}{hint}");
        }
        Ok(data["result"].clone())
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.call(reqwest::Method::GET, path, None).await
    }
    pub async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.call(reqwest::Method::POST, path, Some(body)).await
    }
    pub async fn put(&self, path: &str, body: &Value) -> Result<Value> {
        self.call(reqwest::Method::PUT, path, Some(body)).await
    }
    pub async fn patch(&self, path: &str, body: &Value) -> Result<Value> {
        self.call(reqwest::Method::PATCH, path, Some(body)).await
    }
}
