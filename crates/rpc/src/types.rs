//! JSON-RPC 2.0 wire types and domain DTOs.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use adel_core::Hash256;

// ── JSON-RPC 2.0 envelope ─────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        JsonRpcResponse { jsonrpc: "2.0", id, result: Some(result), error: None }
    }

    pub fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError { code, message: message.into() }),
        }
    }

    pub fn method_not_found(id: Value, method: &str) -> Self {
        Self::err(id, -32601, format!("Method not found: {method}"))
    }

    pub fn invalid_params(id: Value, detail: impl Into<String>) -> Self {
        Self::err(id, -32602, detail)
    }

    pub fn internal(id: Value, detail: impl Into<String>) -> Self {
        Self::err(id, -32000, detail)
    }
}

// ── Chain ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockInfo {
    pub hash: Hash256,
    pub height: u64,
    pub timestamp: u64,
    pub tx_count: u32,
    pub size: u32,
    pub miner: String,
    pub prev_hash: Hash256,
    pub merkle_root: Hash256,
    pub confirmations: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxInfo {
    pub txid: Hash256,
    pub version: u8,
    pub inputs: Vec<InputInfo>,
    pub outputs: Vec<OutputInfo>,
    pub fee: u64,
    pub fee_burned: u64,
    pub size: usize,
    pub block_hash: Option<Hash256>,
    pub block_height: Option<u64>,
    pub confirmations: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputInfo {
    pub prev_txid: Hash256,
    pub prev_idx: u16,
    pub sequence: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputInfo {
    pub amount: u64,
    pub recipient: String,
    pub spent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainTip {
    pub hash: Hash256,
    pub height: u64,
    pub finalized_height: u64,
    pub phase: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainInfo {
    pub chain: String,
    pub blocks: u64,
    pub best_block_hash: Hash256,
    pub difficulty: String,
    pub median_time: u64,
    pub chain_work: String,
    pub phase: String,
}

// ── Mempool ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MempoolInfoRpc {
    pub tx_count: usize,
    pub total_bytes: usize,
    pub min_fee_rate: u64,
}

// ── Mining ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MiningInfo {
    /// Current chain height.
    pub blocks: u64,
    /// Current difficulty target as a compact big-endian hex string.
    pub difficulty_target: String,
    /// Rolling hashrate in hashes per second.
    pub network_hashps: u64,
    /// Whether this node is currently mining.
    pub mining: bool,
    /// Expected block time in seconds.
    pub block_time_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkTemplate {
    /// Block height to mine.
    pub height: u64,
    /// Previous block hash (hex).
    pub prev_hash: String,
    /// Difficulty target (big-endian hex U256).
    pub difficulty_target: String,
    /// RandomX seed (key) hash for this height (hex).  The PoW hash is
    /// `RandomX(seed_hash, header.canonical_bytes()) <= difficulty_target`.
    pub seed_hash: String,
    /// The block timestamp must be strictly greater than this (Unix ms).
    pub min_timestamp_exclusive: u64,
    /// Serialised transactions to include (hex bincode).
    pub transactions: Vec<String>,
    /// Coinbase reward in satoshis.
    pub coinbase_value: u64,
    /// Template creation timestamp (Unix ms).
    pub timestamp: u64,
    /// Coinbase address hash (20-byte, hex).
    pub coinbase_address: String,
}

// ── Validators ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidatorEntry {
    /// 20-byte pubkey hash (hex).
    pub pubkey_hash: String,
    /// Staked amount in satoshis.
    pub stake: u64,
    /// Status string: "active", "jailed", "unstaking", "removed".
    pub status: String,
    /// Block height at registration.
    pub registered_at: u64,
    /// Total blocks proposed.
    pub blocks_proposed: u64,
    /// Reward address (hex).
    pub reward_address: String,
}

// ── Wallet / address ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UtxoInfo {
    pub txid: Hash256,
    pub output_idx: u16,
    pub amount: u64,
    pub confirmations: u32,
    pub is_coinbase: bool,
}

/// A UTXO belonging to a specific address, returned by `getaddressutxos`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddressUtxoEntry {
    pub txid: Hash256,
    pub output_idx: u32,
    pub amount: u64,
}

/// Transaction summary for address history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxHistoryEntry {
    pub txid: Hash256,
    pub block_height: u64,
    pub amount_delta: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalanceInfo {
    pub address: String,
    pub confirmed: u64,
    pub unconfirmed: u64,
}

// ── Submit transaction ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendRawTxParams {
    /// Hex-encoded serialized transaction.
    pub raw_tx: String,
    /// Hex-encoded Dilithium3 public keys (one per signature slot, in order).
    #[serde(default)]
    pub pubkeys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendRawTxResult {
    pub txid: Hash256,
}
