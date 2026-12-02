//! Minimal Cloudflare API v4 client. The API token is only held in memory and
//! sent in the Authorization header; it is never logged or written to disk.

use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;

pub const API_BASE: &str = "https://api.cloudflare.com/client/v4";

/// A Cloudflare API call that returned `success: false`.
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub codes: Vec<u64>,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    pub fn has_code(error: &anyhow::Error, code: u64) -> bool {
        error
            .downcast_ref::<ApiError>()
            .is_some_and(|e| e.codes.contains(&code))
    }
    pub fn status_of(error: &anyhow::Error) -> Option<u16> {
        error.downcast_ref::<ApiError>().map(|e| e.status)
    }
}

pub struct Cloudflare {
    http: reqwest::Client,
    base: String,
    token: String,
}

/// One part of a `multipart/form-data` upload.
pub struct Part {
    pub name: String,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Cloudflare {
    pub fn new(token: String) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .user_agent(concat!("clodex/", env!("CARGO_PKG_VERSION")))
                .build()?,
            base: API_BASE.to_owned(),
            token,
        })
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        request: reqwest::RequestBuilder,
    ) -> Result<Value> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .with_context(|| format!("{method} {path}"))?;
        let status = response.status();
        let data: Value = response
            .json()
            .await
            .with_context(|| format!("{method} {path}: response was not JSON (HTTP {status})"))?;
        if data["success"].as_bool() != Some(true) {
            let errors = data["errors"].as_array().cloned().unwrap_or_default();
            let codes = errors.iter().filter_map(|e| e["code"].as_u64()).collect();
            let text = errors
                .iter()
                .map(|e| format!("{} ({})", e["message"].as_str().unwrap_or("?"), e["code"]))
                .collect::<Vec<_>>()
                .join("; ");
            let hint = if status == reqwest::StatusCode::FORBIDDEN
                || status == reqwest::StatusCode::UNAUTHORIZED
                || text.contains("Authentication")
            {
                " - check that the API token has Account > Workers Scripts > Edit on this account"
            } else {
                ""
            };
            return Err(ApiError {
                status: status.as_u16(),
                codes,
                message: format!(
                    "Cloudflare API {method} {path} failed (HTTP {status}): {text}{hint}"
                ),
            }
            .into());
        }
        Ok(data["result"].clone())
    }

    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let mut request = self
            .http
            .request(method.clone(), format!("{}{}", self.base, path));
        if let Some(body) = body {
            request = request.json(body);
        }
        self.send(method, path, request).await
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

    pub async fn put_multipart(&self, path: &str, parts: Vec<Part>) -> Result<Value> {
        let mut form = reqwest::multipart::Form::new();
        for part in parts {
            let mut file =
                reqwest::multipart::Part::bytes(part.body).mime_str(part.content_type)?;
            if part.name != "metadata" {
                file = file.file_name(part.name.clone());
            }
            form = form.part(part.name, file);
        }
        let request = self
            .http
            .put(format!("{}{}", self.base, path))
            .multipart(form);
        self.send(reqwest::Method::PUT, path, request).await
    }
}
