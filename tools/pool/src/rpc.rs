//! Minimal JSON-RPC client for the Adel node.

use anyhow::{anyhow, bail, Result};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};

pub struct Rpc {
    url: String,
    token: Option<String>,
    http: reqwest::Client,
}

/// The fields of `getworktemplate` the pool uses.
#[derive(Debug, Clone, Deserialize)]
pub struct Template {
    pub height: u64,
    pub prev_hash: String,
    pub difficulty_target: String,
    pub seed_hash: String,
    pub transactions: Vec<String>,
    pub coinbase_value: u64,
    pub timestamp: u64,
}

#[derive(Debug, Deserialize)]
pub struct UtxoEntry {
    pub txid: adel_core::Hash256,
    pub output_idx: u32,
    pub amount: u64,
}

impl Rpc {
    pub fn new(url: String) -> Self {
        Rpc {
            url,
            token: std::env::var("ADEL_RPC_TOKEN").ok().filter(|t| !t.is_empty()),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .expect("static reqwest config"),
        }
    }

    async fn call<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T> {
        let mut req = self.http.post(&self.url);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let resp: Value = req
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await?
            .json()
            .await?;
        if let Some(err) = resp.get("error").filter(|e| !e.is_null()) {
            bail!("RPC {method}: {err}");
        }
        serde_json::from_value(resp.get("result").cloned().unwrap_or(Value::Null))
            .map_err(|e| anyhow!("RPC {method}: bad result: {e}"))
    }

    pub async fn template(&self) -> Result<Template> {
        self.call("getworktemplate", json!([])).await
    }

    pub async fn block_count(&self) -> Result<u64> {
        self.call("getblockcount", json!([])).await
    }

    pub async fn block_hash(&self, height: u64) -> Result<String> {
        self.call("getblockhash", json!([height])).await
    }

    pub async fn address_utxos(&self, addr_hex: &str) -> Result<Vec<UtxoEntry>> {
        self.call("getaddressutxos", json!([addr_hex])).await
    }

    pub async fn send_raw(&self, raw_hex: &str) -> Result<Value> {
        self.call("sendrawtransaction", json!([raw_hex])).await
    }

    /// `"ok"`, `"side-chain"` or `"duplicate"`; an invalid block is an `Err`.
    pub async fn submit_block(&self, raw_hex: &str) -> Result<String> {
        self.call("submitblock", json!([raw_hex])).await
    }

    /// True once the transaction is in a block.
    pub async fn tx_confirmed(&self, txid: &str) -> bool {
        self.call::<Value>("getrawtransaction", json!([txid])).await.is_ok()
    }
}
