//! Public, read-only network status for dashboards (`GET /status`).
//!
//! Everything here is chain data any peer could compute, so the endpoint needs
//! no token. It never exposes mempool contents, peer addresses or the miner's
//! coinbase address. The answer is cached for a few seconds so a busy page
//! cannot load the node.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adel_consensus::ChainView;
use adel_core::{
    params::{block_reward, EMISSION_END_HEIGHT, HALVING_INTERVAL, MAX_SUPPLY, TARGET_BLOCK_TIME_MS},
    Hash256, U256,
};
use serde_json::{json, Value};

use crate::context::NodeContext;

const CACHE_TTL: Duration = Duration::from_secs(5);
/// Blocks (at most) averaged to estimate block time and hashrate.
const WINDOW: u64 = 60;

static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

/// Cached status; recomputed at most every [`CACHE_TTL`].
pub async fn status(ctx: &NodeContext) -> Value {
    if let Some((at, v)) = CACHE.lock().unwrap().as_ref() {
        if at.elapsed() < CACHE_TTL {
            return v.clone();
        }
    }
    let v = build(ctx).await;
    *CACHE.lock().unwrap() = Some((Instant::now(), v.clone()));
    v
}

/// `12345678901` satoshis -> `"123.45678901"`.
pub fn fmt_adel(sat: u64) -> String {
    format!("{}.{:08}", sat / 100_000_000, sat % 100_000_000)
}

/// Expected hashes per block for a target: `2^256 / target`, saturated to `u64`.
pub fn difficulty_of(target: U256) -> u64 {
    if target.is_zero() {
        return u64::MAX;
    }
    let d = U256::MAX / target;
    if d > U256::from(u64::MAX) { u64::MAX } else { d.as_u64() }
}

/// Mean seconds per block from two header timestamps (ms) `n` blocks apart.
pub fn avg_block_secs(older_ms: u64, newer_ms: u64, n: u64) -> Option<f64> {
    (n >= 2 && newer_ms > older_ms).then(|| (newer_ms - older_ms) as f64 / 1000.0 / n as f64)
}

async fn build(ctx: &NodeContext) -> Value {
    let height = ctx.store.get_chain_height();
    let best_hash = ctx.store.best_hash().ok().flatten().unwrap_or(Hash256::ZERO);
    let supply = ctx.store.get_total_supply_mined();
    let net_diff = adel_consensus::expected_target(&*ctx.store, height + 1).ok().map(difficulty_of);

    // Average over recent blocks, never reaching back to genesis (its timestamp is arbitrary).
    let n = height.saturating_sub(1).min(WINDOW);
    let avg = if n >= 2 {
        match (ctx.store.header_at(height - n), ctx.store.header_at(height)) {
            (Some(old), Some(new)) => avg_block_secs(old.timestamp, new.timestamp, n),
            _ => None,
        }
    } else {
        None
    };
    let hashps = match (net_diff, avg) {
        (Some(d), Some(s)) if s > 0.0 => (d as f64 / s) as u64,
        _ => 0,
    };

    let last_block = ctx
        .store
        .get_hash_at_height(height)
        .ok()
        .flatten()
        .and_then(|h| ctx.store.get_block(&h).ok().flatten())
        .map(|b| json!({"height": b.header.height, "timestamp_ms": b.header.timestamp, "tx_count": b.transactions.len()}));

    let peers = match &ctx.swarm {
        Some(s) => s.peers().await.map(|v| v.len()).unwrap_or(0),
        None => 0,
    };
    let mp = ctx.mempool.info();
    let next_halving = (height / HALVING_INTERVAL + 1) * HALVING_INTERVAL;

    json!({
        "chain": "adel",
        "network": if ctx.testnet { "testnet" } else { "mainnet" },
        "phase": "PoW",
        "height": height,
        "best_hash": best_hash.to_string(),
        "max_reorg_depth": ctx.store.max_reorg_depth(),
        "last_block": last_block,
        "supply": {
            "mined_sat": supply,
            "mined": fmt_adel(supply),
            "max_sat": MAX_SUPPLY,
            "max": fmt_adel(MAX_SUPPLY),
            "percent_mined": ((supply as u128 * 10_000 / MAX_SUPPLY as u128) as f64) / 100.0,
        },
        "block_reward_sat": block_reward(height + 1),
        "block_reward": fmt_adel(block_reward(height + 1)),
        "next_halving_height": (next_halving <= EMISSION_END_HEIGHT).then_some(next_halving),
        "difficulty": net_diff,
        "network_hashps": hashps,
        "target_block_secs": TARGET_BLOCK_TIME_MS / 1000,
        "avg_block_secs": avg,
        "peers": peers,
        "mempool": {"tx_count": mp.tx_count, "bytes": mp.total_bytes},
        "node_mining": ctx.hashrate.load(std::sync::atomic::Ordering::Relaxed) > 0,
        "updated_at": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_satoshis_as_adel() {
        assert_eq!(fmt_adel(0), "0.00000000");
        assert_eq!(fmt_adel(1), "0.00000001");
        assert_eq!(fmt_adel(431_253_168), "4.31253168");
        assert_eq!(fmt_adel(MAX_SUPPLY), "17000000.00000000");
    }

    #[test]
    fn difficulty_is_expected_hashes_per_block() {
        assert_eq!(difficulty_of(U256::MAX >> 15), 32_768);
        assert_eq!(difficulty_of(U256::MAX), 1);
        assert_eq!(difficulty_of(U256::zero()), u64::MAX);
    }

    #[test]
    fn average_block_time_needs_two_blocks_and_forward_time() {
        assert_eq!(avg_block_secs(0, 60_000, 2), Some(30.0));
        assert_eq!(avg_block_secs(0, 60_000, 1), None);
        assert_eq!(avg_block_secs(60_000, 60_000, 5), None);
        assert_eq!(avg_block_secs(90_000, 60_000, 5), None);
    }
}
