//! Background mining task.
//!
//! The miner loop:
//!
//! 1. Reads the current chain tip snapshot from `tip_rx`.
//! 2. Builds a coinbase transaction for the next block.
//! 3. Selects high-fee-rate transactions from the mempool.
//! 4. Computes the Merkle root and assembles a `BlockHeader` template.
//! 5. Calls `mine_block_async` (RandomX / BLAKE3 fallback, rayon parallel).
//! 6. On success: persists the block and sends it to the main event loop.
//! 7. Loops back to step 1 for the next block.
//!
//! Cancellation: when `tip_rx` changes (new block received from the network)
//! the current mining session is aborted and restarts with the updated tip.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use bgd_core::{
    block::{Block, BlockHeader},
    merkle::compute_merkle_root,
    params::{block_reward, MAX_BLOCK_SIZE},
    transaction::Transaction,
    Hash256, U256,
};
use bgd_consensus::pow::miner::{mine_block_async, MinerConfig};
use bgd_mempool::Mempool;
use bgd_storage::ChainStore;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

// ── Public types ──────────────────────────────────────────────────────────────

/// Snapshot of the current chain tip used to build block templates.
#[derive(Debug, Clone)]
pub struct ChainTip {
    pub height:     u64,
    pub prev_hash:  [u8; 32],
    pub difficulty: U256,
}

/// Notification sent to the main event loop when a new block is mined.
pub struct MinedBlock {
    pub block:        Block,
    /// H/s reported by the rayon miner for this round.
    pub hashrate:     f64,
    /// Total hashes computed this round.
    pub total_hashes: u64,
}

// ── Live metrics (readable by the dashboard) ──────────────────────────────────

/// Shared hashrate counter written by the miner, read by the dashboard.
pub static HASHRATE: AtomicU64 = AtomicU64::new(0);

// ── Mining task ───────────────────────────────────────────────────────────────

/// Spawn the mining background task and return its result channel.
///
/// The caller must drive the returned `mpsc::Receiver<MinedBlock>` inside its
/// main event loop.  When `shutdown_rx` fires the task exits cleanly.
///
/// **The caller is responsible for persisting and broadcasting mined blocks.**
pub fn spawn_miner(
    store:           Arc<ChainStore>,
    mempool:         Arc<Mempool>,
    coinbase_hash:   [u8; 20],
    num_threads:     usize,
    mut tip_rx:      watch::Receiver<ChainTip>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> mpsc::Receiver<MinedBlock> {
    let (result_tx, result_rx) = mpsc::channel::<MinedBlock>(4);

    tokio::spawn(async move {
        loop {
            // ── 1. Read tip ─────────────────────────────────────────────────
            let tip = tip_rx.borrow().clone();
            let next_height = tip.height + 1;
            let reward      = block_reward(next_height);

            // ── 2. Build coinbase ────────────────────────────────────────────
            let coinbase = Transaction::coinbase(
                next_height as u32,
                reward,
                coinbase_hash,
            );

            // ── 3. Select mempool transactions ───────────────────────────────
            let txs = mempool.select_transactions(MAX_BLOCK_SIZE, Some(coinbase));

            // ── 4. Merkle root + header ──────────────────────────────────────
            let tx_hashes: Vec<Hash256> = txs.iter().map(|tx| tx.txid()).collect();
            let merkle_root = compute_merkle_root(&tx_hashes);

            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;

            let header = BlockHeader::new_pow(
                tip.prev_hash,
                merkle_root.0,
                now_ms,
                next_height,
                tip.difficulty,
            );

            let config = MinerConfig {
                num_threads: num_threads.clamp(1, 64),
                key_block_hash: Hash256::ZERO,
            };

            // ── 5. Mine (cancellable) ────────────────────────────────────────
            let (stop_tx, stop_rx) = watch::channel(false);

            let mine_fut = mine_block_async(header, config, stop_rx);
            tokio::pin!(mine_fut);

            let mine_result = tokio::select! {
                result = &mut mine_fut => result,

                // New block from network — cancel and rebuild template.
                _ = tip_rx.changed() => {
                    stop_tx.send(true).ok();
                    debug!("mining cancelled: new chain tip");
                    continue;
                }

                _ = shutdown_rx.changed() => {
                    stop_tx.send(true).ok();
                    break;
                }
            };

            let Some((solved_header, mine_result)) = mine_result else {
                continue; // cancelled
            };

            // ── 6. Assemble block ────────────────────────────────────────────
            let block = Block {
                header:               solved_header,
                transactions:         txs,
                validator_signatures: vec![],
            };

            HASHRATE.store(mine_result.hashrate_hps as u64, Ordering::Relaxed);

            info!(
                height   = next_height,
                nonce    = mine_result.nonce,
                hashes   = mine_result.total_hashes,
                hashrate = mine_result.hashrate_hps as u64,
                "block mined"
            );

            // Persist first.
            if let Err(e) = store.insert_block(&block) {
                warn!("insert mined block: {e}");
                continue;
            }

            // Send to main loop for mempool cleanup and broadcast.
            let _ = result_tx.try_send(MinedBlock {
                block,
                hashrate: mine_result.hashrate_hps,
                total_hashes: mine_result.total_hashes,
            });
        }

        HASHRATE.store(0, Ordering::Relaxed);
        info!("miner task stopped");
    });

    result_rx
}
