//! Light-client RPC: talks to the public wallet endpoint of an ADEL node.

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::time::Duration;

pub const DEFAULT_RPC_URL: &str = "https://crypto.adeltechnology.com/api/wallet-rpc";

#[derive(Clone)]
pub struct Rpc {
    http: reqwest::Client,
}

impl Rpc {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("adel-wallet/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        Rpc { http }
    }

    pub async fn call<T: DeserializeOwned>(&self, url: &str, method: &str, params: Value) -> Result<T, String> {
        let resp = self
            .http
            .post(url)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await
            .map_err(|_| "Cannot reach the ADEL network. Check your connection.".to_string())?;
        if resp.status().as_u16() == 429 {
            return Err("Too many requests, wait a few seconds.".into());
        }
        let v: Value = resp.json().await.map_err(|_| "Unexpected answer from the node.".to_string())?;
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            return Err(e.get("message").and_then(Value::as_str).unwrap_or("node error").to_string());
        }
        serde_json::from_value(v.get("result").cloned().unwrap_or(Value::Null))
            .map_err(|_| "Unexpected answer from the node.".to_string())
    }
}

/// Only HTTPS (or a local node) is accepted: balances and transactions must not travel in clear text.
pub fn validate_url(url: &str) -> Result<(), String> {
    let u = url.trim();
    let local = u.starts_with("http://127.0.0.1") || u.starts_with("http://localhost");
    if (u.starts_with("https://") && u.len() > 10) || local {
        Ok(())
    } else {
        Err("The node address must start with https:// (or http://127.0.0.1 for a local node)".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_local() {
        assert!(validate_url("https://crypto.adeltechnology.com/api/wallet-rpc").is_ok());
        assert!(validate_url("http://127.0.0.1:8332/").is_ok());
        assert!(validate_url("http://example.com/rpc").is_err());
        assert!(validate_url("ftp://x").is_err());
        assert!(validate_url("https://").is_err());
    }
}
