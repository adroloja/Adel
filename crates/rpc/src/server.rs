//! Axum-based JSON-RPC 2.0 HTTP server.
//!
//! ## Endpoints
//! - `POST /`           — JSON-RPC 2.0 dispatcher (all methods)
//! - `GET  /health`     — liveness probe
//! - `GET  /openapi.json` — OpenAPI 3.0 specification
//!
//! No CORS headers are sent, so web pages cannot call a local node.
//!
//! ## Auth
//! When `NodeContext::auth_token` is `Some(token)`, every JSON-RPC request
//! must carry `Authorization: Bearer <token>`.
//!
//! ## Rate limiting
//! 100 requests per second per source IP using the `governor` crate.

use std::{
    net::IpAddr,
    num::NonZeroU32,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{ConnectInfo, DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};

/// Maximum JSON-RPC request body size.  `submitblock` sends a whole block as
/// hex, so this is twice `MAX_BLOCK_SIZE` plus the envelope.
const MAX_RPC_BODY_BYTES: usize = 2 * MAX_BLOCK_SIZE + 64 * 1024;

/// Requests executing at once; they run off the async threads that also drive
/// the network and consensus.
const MAX_CONCURRENT_REQUESTS: usize = 4;

/// Newest blocks `getaddresstxs` may scan in one call.
const MAX_HISTORY_BLOCKS: u64 = 1_000;
use governor::{
    clock::DefaultClock,
    state::keyed::DefaultKeyedStateStore,
    Quota, RateLimiter,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tracing::info;

use adel_core::{
    block::Block,
    params::{block_reward, COINBASE_MATURITY, MAX_BLOCK_SIZE, TARGET_BLOCK_TIME_MS},
    transaction::Transaction,
    Hash256,
};
use adel_storage::Accepted;

use crate::{
    context::{NodeContext, TipChange},
    types::*,
};

// ── Rate limiter type alias ───────────────────────────────────────────────────

type IpLimiter = RateLimiter<IpAddr, DefaultKeyedStateStore<IpAddr>, DefaultClock>;

// ── App state ─────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct AppState {
    ctx:     NodeContext,
    limiter: Arc<IpLimiter>,
    /// Stricter per-IP limit for the unauthenticated wallet endpoint.
    wallet_limiter: Arc<IpLimiter>,
    workers: Arc<tokio::sync::Semaphore>,
}

// ── Server entry point ────────────────────────────────────────────────────────

pub struct RpcServer;

impl RpcServer {
    /// Bind and serve the JSON-RPC HTTP server on `addr`.
    ///
    /// Runs until an error occurs or the caller drops the returned future.
    pub async fn start(addr: &str, ctx: NodeContext) -> anyhow::Result<()> {
        let quota   = Quota::per_second(NonZeroU32::new(100).unwrap())
            .allow_burst(NonZeroU32::new(200).unwrap());
        let limiter = Arc::new(IpLimiter::keyed(quota));

        // The per-IP table would otherwise grow for ever.
        let sweeper = Arc::downgrade(&limiter);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                ticker.tick().await;
                let Some(limiter) = sweeper.upgrade() else { break };
                limiter.retain_recent();
            }
        });

        let wallet_quota = Quota::per_second(NonZeroU32::new(10).unwrap())
            .allow_burst(NonZeroU32::new(30).unwrap());
        let wallet_limiter = Arc::new(IpLimiter::keyed(wallet_quota));
        let wsweeper = Arc::downgrade(&wallet_limiter);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                ticker.tick().await;
                let Some(l) = wsweeper.upgrade() else { break };
                l.retain_recent();
            }
        });

        let workers = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS));
        let state = AppState { ctx, limiter, wallet_limiter, workers };

        let app = Router::new()
            .route("/", post(handle_rpc))
            .route("/health", get(health_handler))
            .route("/status", get(status_handler))
            .route("/wallet-rpc", post(handle_wallet_rpc))
            .route("/openapi.json", get(openapi_handler))
            .layer(DefaultBodyLimit::max(MAX_RPC_BODY_BYTES))
            .with_state(state);

        let listener = TcpListener::bind(addr).await?;
        let local = listener.local_addr()?;
        info!("JSON-RPC server listening on http://{local}");

        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await?;
        Ok(())
    }
}

// ── Public status ─────────────────────────────────────────────────────────────

/// `GET /status`: read-only chain statistics for dashboards. No token needed
/// (nothing private in it); allowed from any origin so a web page can fetch it.
async fn status_handler(State(state): State<AppState>) -> Response {
    let body = crate::status::status(&state.ctx).await;
    (
        [
            (axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            (axum::http::header::CACHE_CONTROL, "public, max-age=5"),
        ],
        Json(body),
    )
        .into_response()
}

// ── Public wallet endpoint ────────────────────────────────────────────────────

/// Methods for light wallets and the block explorer: public chain data plus
/// sending a signed transaction. Everything that controls the node (work
/// templates, block submission, validators) stays behind the token.
const WALLET_METHODS: &[&str] = &[
    "getchaininfo", "getblockcount", "getblock", "getblockhash", "getmempoolinfo", "getmempool",
    "getmininginfo", "getrawtransaction", "getaddressbalance", "getaddressutxos", "getaddresstxs",
    "sendrawtransaction",
];

/// Client address for rate limiting. Forwarding headers are believed only when
/// the TCP peer is the local reverse proxy (loopback or a private/bridge address).
fn client_ip(peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    let local = match peer.ip() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback(),
    };
    if local {
        if let Some(ip) = headers
            .get("x-real-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<IpAddr>().ok())
        {
            return ip;
        }
    }
    peer.ip()
}

/// `POST /wallet-rpc`: JSON-RPC limited to [`WALLET_METHODS`], no token, own rate limit.
async fn handle_wallet_rpc(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if state.wallet_limiter.check_key(&client_ip(peer, &headers)).is_err() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(JsonRpcResponse::err(Value::Null, -32099, "Rate limit exceeded")),
        )
            .into_response();
    }
    let req: JsonRpcRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return Json(JsonRpcResponse::err(Value::Null, -32700, format!("Parse error: {e}")))
                .into_response();
        }
    };
    if req.jsonrpc != "2.0" {
        return Json(JsonRpcResponse::err(req.id, -32600, "Invalid Request: jsonrpc must be \"2.0\""))
            .into_response();
    }
    if !WALLET_METHODS.contains(&req.method.as_str()) {
        return Json(JsonRpcResponse::method_not_found(req.id, &req.method)).into_response();
    }
    let Ok(_permit) = state.workers.clone().acquire_owned().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let ctx = state.ctx.clone();
    let runtime = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || runtime.block_on(dispatch(&ctx, req))).await {
        Ok(resp) => Json(resp).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

// ── Health check ──────────────────────────────────────────────────────────────

async fn health_handler(State(state): State<AppState>) -> impl IntoResponse {
    let height = state.ctx.store.get_chain_height();
    Json(json!({ "status": "ok", "height": height }))
}

// ── Main JSON-RPC dispatcher ──────────────────────────────────────────────────

async fn handle_rpc(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    // ── Rate limiting ─────────────────────────────────────────────────────────
    let ip = peer.ip();
    if state.limiter.check_key(&ip).is_err() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(JsonRpcResponse::err(Value::Null, -32099, "Rate limit exceeded")),
        )
            .into_response();
    }

    // ── Parse JSON-RPC envelope ───────────────────────────────────────────────
    let req: JsonRpcRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return Json(JsonRpcResponse::err(
                Value::Null,
                -32700,
                format!("Parse error: {e}"),
            ))
            .into_response();
        }
    };

    if req.jsonrpc != "2.0" {
        return Json(JsonRpcResponse::err(
            req.id,
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ))
        .into_response();
    }

    // ── Bearer token auth ─────────────────────────────────────────────────────
    if let Some(ref expected) = state.ctx.auth_token {
        let ok = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| constant_time_eq(t.as_bytes(), expected.as_bytes()))
            .unwrap_or(false);
        if !ok {
            return (
                StatusCode::UNAUTHORIZED,
                Json(JsonRpcResponse::err(req.id, -32001, "Unauthorized")),
            )
                .into_response();
        }
    }

    // ── Dispatch ──────────────────────────────────────────────────────────────
    let Ok(_permit) = state.workers.clone().acquire_owned().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let ctx = state.ctx.clone();
    let runtime = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || runtime.block_on(dispatch(&ctx, req))).await {
        Ok(resp) => Json(resp).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Compare without leaking, through timing, how much of a token was right.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ── Method dispatch ───────────────────────────────────────────────────────────

async fn dispatch(ctx: &NodeContext, req: JsonRpcRequest) -> JsonRpcResponse {
    let id     = req.id;
    let params = req.params;

    match req.method.as_str() {
        // Chain
        "getblockcount"      => m_getblockcount(ctx, id).await,
        "getblock"           => m_getblock(ctx, id, params).await,
        "getblockhash"       => m_getblockhash(ctx, id, params).await,
        "getchaininfo"       => m_getchaininfo(ctx, id).await,
        "getrawtransaction"  => m_getrawtransaction(ctx, id, params).await,
        // Mempool / tx submission
        "sendrawtransaction" => m_sendrawtransaction(ctx, id, params).await,
        "getmempoolinfo"     => m_getmempoolinfo(ctx, id).await,
        "getmempool"         => m_getmempool(ctx, id).await,
        // Address / wallet
        "getaddressbalance"  => m_getaddressbalance(ctx, id, params).await,
        "getaddressutxos"    => m_getaddressutxos(ctx, id, params).await,
        "getaddresstxs"      => m_getaddresstxs(ctx, id, params).await,
        // Mining
        "getmininginfo"      => m_getmininginfo(ctx, id).await,
        "getworktemplate"    => m_getworktemplate(ctx, id, params).await,
        "submitblock"        => m_submitblock(ctx, id, params).await,
        // Validators
        "getvalidators"      => m_getvalidators(ctx, id).await,
        "getvalidatorinfo"   => m_getvalidatorinfo(ctx, id, params).await,
        other => JsonRpcResponse::method_not_found(id, other),
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Extract `params[index]` as a `String`.
fn param_str(params: &Value, index: usize) -> Option<String> {
    params.get(index)?.as_str().map(str::to_owned)
}

/// Extract `params[index]` as a `u64`.
fn param_u64(params: &Value, index: usize) -> Option<u64> {
    params.get(index)?.as_u64()
}

/// Parse a 40-char hex string into a 20-byte address hash.
fn parse_addr_hex(s: &str) -> Result<[u8; 20], String> {
    let bytes = hex::decode(s).map_err(|e| e.to_string())?;
    if bytes.len() != 20 {
        return Err(format!("address must be 20-byte hex (40 chars), got {} chars", s.len()));
    }
    let mut arr = [0u8; 20];
    arr.copy_from_slice(&bytes);
    Ok(arr)
}

fn validator_status_str(v: &adel_consensus::pos::staking::Validator) -> String {
    use adel_consensus::pos::staking::ValidatorStatus;
    match &v.status {
        ValidatorStatus::Active             => "active".into(),
        ValidatorStatus::Jailed             => "jailed".into(),
        ValidatorStatus::Unstaking { .. }   => "unstaking".into(),
        ValidatorStatus::Removed            => "removed".into(),
    }
}

// ── Chain methods ─────────────────────────────────────────────────────────────

async fn m_getblockcount(ctx: &NodeContext, id: Value) -> JsonRpcResponse {
    let height = ctx.store.get_chain_height();
    JsonRpcResponse::ok(id, json!(height))
}

async fn m_getblock(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let hash_or_height = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected hash or height"),
    };

    let hash = if hash_or_height.len() == 64 {
        match Hash256::from_hex(&hash_or_height) {
            Ok(h) => h,
            Err(e) => return JsonRpcResponse::invalid_params(id, e.to_string()),
        }
    } else {
        let h: u64 = match hash_or_height.parse() {
            Ok(v) => v,
            Err(e) => return JsonRpcResponse::invalid_params(id, e.to_string()),
        };
        match ctx.store.get_hash_at_height(h) {
            Ok(Some(hash)) => hash,
            Ok(None)       => return JsonRpcResponse::err(id, -32001, "block not found"),
            Err(e)         => return JsonRpcResponse::internal(id, e.to_string()),
        }
    };

    let block = match ctx.store.get_block(&hash) {
        Ok(Some(b)) => b,
        Ok(None)    => return JsonRpcResponse::err(id, -32001, "block not found"),
        Err(e)      => return JsonRpcResponse::internal(id, e.to_string()),
    };

    let best_height  = ctx.store.get_chain_height();
    let confirmations = (best_height.saturating_sub(block.height()) + 1) as u32;
    let miner = hex::encode(
        block.transactions.first()
            .and_then(|cb| cb.outputs.first())
            .map(|o| o.recipient_hash)
            .unwrap_or([0u8; 20]),
    );

    let info = BlockInfo {
        hash,
        height: block.height(),
        timestamp: block.header.timestamp,
        tx_count: block.transactions.len() as u32,
        size: block.approx_size() as u32,
        miner,
        prev_hash: Hash256(block.header.prev_hash),
        merkle_root: Hash256(block.header.merkle_root),
        confirmations,
    };

    match serde_json::to_value(info) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getblockhash(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let height = match param_u64(&params, 0) {
        Some(h) => h,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected height (u64)"),
    };
    match ctx.store.get_hash_at_height(height) {
        Ok(Some(hash)) => JsonRpcResponse::ok(id, json!(hash.to_string())),
        Ok(None)       => JsonRpcResponse::err(id, -32001, "block not found at height"),
        Err(e)         => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getchaininfo(ctx: &NodeContext, id: Value) -> JsonRpcResponse {
    let height = ctx.store.get_chain_height();
    let best_hash = match ctx.store.best_hash() {
        Ok(h) => h.unwrap_or(Hash256::ZERO),
        Err(e) => return JsonRpcResponse::internal(id, e.to_string()),
    };

    let target = match adel_consensus::expected_target(&*ctx.store, height + 1) {
        Ok(t) => t,
        Err(e) => return JsonRpcResponse::internal(id, e.to_string()),
    };
    let median_time = adel_consensus::median_time_past(&*ctx.store, height + 1)
        .unwrap_or_else(|_| unix_now_ms());
    let mut target_bytes = [0u8; 32];
    target.to_big_endian(&mut target_bytes);

    let info = ChainInfo {
        chain:           "adel".into(),
        blocks:          height,
        best_block_hash: best_hash,
        difficulty:      hex::encode(target_bytes),
        median_time:     median_time / 1000,
        chain_work:      format!("0x{:x}", ctx.store.get_chain_work().unwrap_or_default()),
        phase:           "PoW".into(),
    };
    match serde_json::to_value(info) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getrawtransaction(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let txid_str = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected txid hex"),
    };
    let txid = match Hash256::from_hex(&txid_str) {
        Ok(h) => h,
        Err(e) => return JsonRpcResponse::invalid_params(id, e.to_string()),
    };
    let tx = match ctx.store.get_transaction(&txid) {
        Ok(Some(t)) => t,
        Ok(None)    => return JsonRpcResponse::err(id, -32001, "transaction not found"),
        Err(e)      => return JsonRpcResponse::internal(id, e.to_string()),
    };
    match bincode::serialize(&tx) {
        Ok(bytes) => JsonRpcResponse::ok(id, json!(hex::encode(bytes))),
        Err(e)    => JsonRpcResponse::internal(id, e.to_string()),
    }
}

// ── Mempool methods ───────────────────────────────────────────────────────────

async fn m_sendrawtransaction(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let raw_hex = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected raw tx hex"),
    };
    let raw = match hex::decode(&raw_hex) {
        Ok(b) => b,
        Err(e) => return JsonRpcResponse::invalid_params(id, e.to_string()),
    };
    let tx: Transaction = match adel_core::codec::decode(&raw) {
        Ok(t) => t,
        Err(e) => return JsonRpcResponse::invalid_params(id, e.to_string()),
    };

    let now = unix_now_ms() / 1000;
    let next_height = ctx.store.get_chain_height() + 1;

    match ctx.mempool.submit(tx.clone(), now, next_height, &*ctx.store) {
        Ok(txid) => {
            // Propagate to peers now that the tx is locally accepted.
            if let Some(swarm) = &ctx.swarm {
                let swarm2 = Arc::clone(swarm);
                tokio::spawn(async move {
                    let _ = swarm2.broadcast_tx(tx).await;
                });
            }
            JsonRpcResponse::ok(id, json!(hex::encode(txid.0)))
        }
        Err(e) => JsonRpcResponse::err(id, -32010, e.to_string()),
    }
}

async fn m_getmempoolinfo(ctx: &NodeContext, id: Value) -> JsonRpcResponse {
    let info = ctx.mempool.info();
    let r = MempoolInfoRpc {
        tx_count:     info.tx_count,
        total_bytes:  info.total_bytes,
        min_fee_rate: info.min_fee_rate,
    };
    match serde_json::to_value(r) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getmempool(ctx: &NodeContext, id: Value) -> JsonRpcResponse {
    // select_transactions returns all pending txs sorted by fee-rate.
    let txs = ctx.mempool.select_transactions(usize::MAX, None);
    let txids: Vec<String> = txs.iter()
        .map(|tx| hex::encode(tx.txid().0))
        .collect();
    JsonRpcResponse::ok(id, json!(txids))
}

// ── Address / wallet methods ──────────────────────────────────────────────────

async fn m_getaddressbalance(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let addr_str = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected address hex"),
    };
    let addr = match parse_addr_hex(&addr_str) {
        Ok(a) => a,
        Err(e) => return JsonRpcResponse::invalid_params(id, e),
    };
    match ctx.store.get_balance_for_address(&addr) {
        Ok(confirmed) => {
            let info = BalanceInfo { address: addr_str, confirmed, unconfirmed: 0 };
            match serde_json::to_value(info) {
                Ok(v) => JsonRpcResponse::ok(id, v),
                Err(e) => JsonRpcResponse::internal(id, e.to_string()),
            }
        }
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getaddressutxos(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let addr_str = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected address hex"),
    };
    let addr = match parse_addr_hex(&addr_str) {
        Ok(a) => a,
        Err(e) => return JsonRpcResponse::invalid_params(id, e),
    };
    match ctx.store.get_utxos_for_address(&addr) {
        Ok(utxos) => {
            // Leave out coinbase outputs that cannot be spent yet, so wallets
            // do not build transactions that would be rejected.
            let next_height = ctx.store.get_chain_height() + 1;
            let entries: Vec<AddressUtxoEntry> = utxos
                .into_iter()
                .filter(|(txid, idx, _)| {
                    matches!(
                        ctx.store.get_utxo_entry(&txid.0, *idx),
                        Ok(Some(u)) if !u.coinbase
                            || next_height.saturating_sub(u.height) >= COINBASE_MATURITY
                    )
                })
                .map(|(txid, output_idx, amount)| AddressUtxoEntry { txid, output_idx, amount })
                .collect();
            match serde_json::to_value(entries) {
                Ok(v) => JsonRpcResponse::ok(id, v),
                Err(e) => JsonRpcResponse::internal(id, e.to_string()),
            }
        }
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getaddresstxs(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let addr_str = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected address hex"),
    };
    let addr = match parse_addr_hex(&addr_str) {
        Ok(a) => a,
        Err(e) => return JsonRpcResponse::invalid_params(id, e),
    };
    let limit = param_u64(&params, 1).unwrap_or(100).min(MAX_HISTORY_BLOCKS);

    let best  = ctx.store.get_chain_height();
    let start = best.saturating_sub(limit.saturating_sub(1));

    let mut entries = Vec::new();
    for h in start..=best {
        let Ok(Some(block)) = ctx.store.get_block_by_height(h) else { continue };
        // Spent outputs are gone from the UTXO set; the undo data has them.
        let spent = match ctx.store.get_spent_outputs(&block.hash()) {
            Ok(s) => s,
            Err(e) => return JsonRpcResponse::internal(id, e.to_string()),
        };
        for tx in &block.transactions {
            let mut delta: i128 = 0;
            for out in &tx.outputs {
                if out.recipient_hash == addr {
                    delta += i128::from(out.amount);
                }
            }
            for inp in &tx.inputs {
                if let Some(prev) = spent.get(&(inp.prev_tx_hash, inp.prev_output_idx)) {
                    if prev.output.recipient_hash == addr {
                        delta -= i128::from(prev.output.amount);
                    }
                }
            }
            if delta != 0 {
                entries.push(TxHistoryEntry {
                    txid:         tx.txid(),
                    block_height: h,
                    amount_delta: delta.clamp(i64::MIN.into(), i64::MAX.into()) as i64,
                });
            }
        }
    }

    match serde_json::to_value(entries) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

// ── Mining methods ────────────────────────────────────────────────────────────

async fn m_getmininginfo(ctx: &NodeContext, id: Value) -> JsonRpcResponse {
    use std::sync::atomic::Ordering;

    let height = ctx.store.get_chain_height();
    let target = match adel_consensus::expected_target(&*ctx.store, height + 1) {
        Ok(t) => t,
        Err(e) => return JsonRpcResponse::internal(id, e.to_string()),
    };
    let mut tb  = [0u8; 32];
    target.to_big_endian(&mut tb);
    let hashrate = ctx.hashrate.load(Ordering::Relaxed);

    let info = MiningInfo {
        blocks:           height,
        difficulty_target: hex::encode(tb),
        network_hashps:   hashrate,
        mining:           hashrate > 0,
        block_time_secs:  TARGET_BLOCK_TIME_MS / 1000,
    };
    match serde_json::to_value(info) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getworktemplate(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let coinbase_address = param_str(&params, 0).unwrap_or_default();

    let next = match adel_consensus::next_block_params(&*ctx.store, ctx.store.get_chain_height()) {
        Ok(p) => p,
        Err(e) => return JsonRpcResponse::internal(id, e.to_string()),
    };
    let height = next.height;
    let mut tb = [0u8; 32];
    next.difficulty_target.to_big_endian(&mut tb);

    let coinbase_value = block_reward(height);

    // Collect pending transactions (up to 500 for the template).
    let pending = ctx.mempool.select_transactions(MAX_BLOCK_SIZE - 4096, None);
    let transactions: Vec<String> = pending
        .into_iter()
        .filter_map(|tx| bincode::serialize(&tx).ok())
        .map(|b| hex::encode(b))
        .take(500)
        .collect();

    let template = WorkTemplate {
        height,
        prev_hash: hex::encode(next.prev_hash),
        difficulty_target: hex::encode(tb),
        seed_hash: hex::encode(next.seed_hash.0),
        min_timestamp_exclusive: next.median_time_past,
        transactions,
        coinbase_value,
        timestamp: unix_now_ms().max(next.median_time_past + 1),
        coinbase_address,
    };

    match serde_json::to_value(template) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_submitblock(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let block_hex = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected block hex"),
    };
    let raw = match hex::decode(&block_hex) {
        Ok(b) => b,
        Err(e) => return JsonRpcResponse::invalid_params(id, e.to_string()),
    };
    let block: Block = match adel_core::codec::decode(&raw) {
        Ok(b) => b,
        Err(e) => return JsonRpcResponse::invalid_params(id, e.to_string()),
    };

    match ctx.store.accept_block(&block, unix_now_ms()) {
        Ok(Accepted::Tip { connected, disconnected }) => {
            match &ctx.tip_changes {
                Some(tx) => {
                    let _ = tx.send(TipChange { connected, disconnected }).await;
                }
                None => ctx
                    .mempool
                    .revalidate(ctx.store.get_chain_height() + 1, &*ctx.store),
            }
            JsonRpcResponse::ok(id, json!("ok"))
        }
        Ok(Accepted::SideChain) => JsonRpcResponse::ok(id, json!("side-chain")),
        Ok(Accepted::Duplicate) => JsonRpcResponse::ok(id, json!("duplicate")),
        Err(e) => JsonRpcResponse::err(id, -32020, format!("invalid block: {e}")),
    }
}

// ── Validator methods ─────────────────────────────────────────────────────────

async fn m_getvalidators(ctx: &NodeContext, id: Value) -> JsonRpcResponse {
    let raw_list = match ctx.store.list_validators() {
        Ok(l) => l,
        Err(e) => return JsonRpcResponse::internal(id, e.to_string()),
    };

    let entries: Vec<ValidatorEntry> = raw_list
        .into_iter()
        .filter_map(|(key, data)| {
            let v: adel_consensus::pos::staking::Validator = adel_core::codec::decode(&data).ok()?;
            Some(ValidatorEntry {
                pubkey_hash:    hex::encode(key),
                stake:          v.stake,
                status:         validator_status_str(&v),
                registered_at:  v.registered_at,
                blocks_proposed: v.blocks_proposed,
                reward_address: hex::encode(v.reward_address),
            })
        })
        .collect();

    match serde_json::to_value(entries) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(e) => JsonRpcResponse::internal(id, e.to_string()),
    }
}

async fn m_getvalidatorinfo(ctx: &NodeContext, id: Value, params: Value) -> JsonRpcResponse {
    let hash_str = match param_str(&params, 0) {
        Some(s) => s,
        None => return JsonRpcResponse::invalid_params(id, "params[0]: expected pubkey_hash hex"),
    };
    let addr = match parse_addr_hex(&hash_str) {
        Ok(a) => a,
        Err(e) => return JsonRpcResponse::invalid_params(id, e),
    };

    let raw = match ctx.store.get_validator(&addr) {
        Ok(Some(b)) => b,
        Ok(None)    => return JsonRpcResponse::err(id, -32001, "validator not found"),
        Err(e)      => return JsonRpcResponse::internal(id, e.to_string()),
    };

    let v: adel_consensus::pos::staking::Validator = match adel_core::codec::decode(&raw) {
        Ok(val) => val,
        Err(e)  => return JsonRpcResponse::internal(id, format!("deserialize validator: {e}")),
    };

    let entry = ValidatorEntry {
        pubkey_hash:    hex::encode(addr),
        stake:          v.stake,
        status:         validator_status_str(&v),
        registered_at:  v.registered_at,
        blocks_proposed: v.blocks_proposed,
        reward_address: hex::encode(v.reward_address),
    };

    match serde_json::to_value(entry) {
        Ok(val) => JsonRpcResponse::ok(id, val),
        Err(e)  => JsonRpcResponse::internal(id, e.to_string()),
    }
}

// ── OpenAPI ──────────────────────────────────────────────────────

async fn openapi_handler() -> impl IntoResponse {
    let spec = json!({
        "openapi": "3.0.3",
        "info": {
            "title": "Adel JSON-RPC API",
            "version": "0.1.0",
            "description": "Post-quantum sound money node API. All methods are called via POST / with a JSON-RPC 2.0 body."
        },
        "servers": [{ "url": "/" }],
        "paths": {
            "/": {
                "post": {
                    "summary": "JSON-RPC 2.0 endpoint",
                    "description": "Accepts a JSON-RPC 2.0 request and dispatches to the appropriate method.",
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/JsonRpcRequest" }
                            }
                        }
                    },
                    "responses": {
                        "200": {
                            "description": "JSON-RPC 2.0 response",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/JsonRpcResponse" }
                                }
                            }
                        }
                    }
                }
            },
            "/health": {
                "get": {
                    "summary": "Liveness probe",
                    "responses": { "200": { "description": "Node is alive" } }
                }
            }
        },
        "components": {
            "schemas": {
                "JsonRpcRequest": {
                    "type": "object",
                    "required": ["jsonrpc", "method"],
                    "properties": {
                        "jsonrpc": { "type": "string", "enum": ["2.0"] },
                        "id": {},
                        "method": {
                            "type": "string",
                            "enum": [
                                "getblockcount", "getblock", "getblockhash", "getchaininfo",
                                "getrawtransaction", "sendrawtransaction", "getmempoolinfo",
                                "getmempool", "getaddressbalance", "getaddressutxos",
                                "getaddresstxs", "getmininginfo", "getworktemplate",
                                "submitblock", "getvalidators", "getvalidatorinfo"
                            ]
                        },
                        "params": { "type": "array" }
                    }
                },
                "JsonRpcResponse": {
                    "type": "object",
                    "properties": {
                        "jsonrpc": { "type": "string" },
                        "id": {},
                        "result": {},
                        "error": {
                            "type": "object",
                            "properties": {
                                "code":    { "type": "integer" },
                                "message": { "type": "string" }
                            }
                        }
                    }
                }
            },
            "securitySchemes": {
                "BearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                }
            }
        },
        "security": [{ "BearerAuth": [] }]
    });
    Json(spec)
}

#[cfg(test)]
mod wallet_endpoint_tests {
    use super::*;

    fn h(ip: &str) -> HeaderMap {
        let mut m = HeaderMap::new();
        m.insert("x-real-ip", ip.parse().unwrap());
        m
    }

    #[test]
    fn forwarded_ip_is_trusted_only_from_the_local_proxy() {
        let proxy: SocketAddr = "172.23.0.1:5555".parse().unwrap();
        let stranger: SocketAddr = "203.0.113.9:5555".parse().unwrap();
        assert_eq!(client_ip(proxy, &h("198.51.100.7")), "198.51.100.7".parse::<IpAddr>().unwrap());
        assert_eq!(client_ip("127.0.0.1:1".parse().unwrap(), &h("198.51.100.7")), "198.51.100.7".parse::<IpAddr>().unwrap());
        // A direct client cannot pick its own rate-limit bucket.
        assert_eq!(client_ip(stranger, &h("198.51.100.7")), stranger.ip());
        assert_eq!(client_ip(proxy, &HeaderMap::new()), proxy.ip());
        assert_eq!(client_ip(proxy, &h("not-an-ip")), proxy.ip());
    }

    #[test]
    fn wallet_endpoint_never_exposes_node_control_methods() {
        for m in ["submitblock", "getworktemplate", "getvalidators", "getvalidatorinfo", "stop"] {
            assert!(!WALLET_METHODS.contains(&m), "{m} must stay behind the token");
        }
        assert!(WALLET_METHODS.contains(&"sendrawtransaction"));
    }
}
