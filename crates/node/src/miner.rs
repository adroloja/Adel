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

use adel_core::{
    block::{Block, BlockHeader},
    params::{block_reward, MAX_BLOCK_SIZE},
    transaction::Transaction,
    Hash256, U256,
};
use adel_consensus::pow::miner::{mine_block_async, MinerConfig};
use adel_mempool::Mempool;
use adel_storage::{Accepted, ChainStore};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

// ── Public types ──────────────────────────────────────────────────────────────

/// Snapshot of the current chain tip used to build block templates.
///
/// `difficulty`, `seed_hash` and `median_time_past` are the consensus
/// parameters for the **next** block (height `height + 1`).
#[derive(Debug, Clone)]
pub struct ChainTip {
    pub height:           u64,
    pub prev_hash:        [u8; 32],
    pub difficulty:       U256,
    pub seed_hash:        Hash256,
    pub median_time_past: u64,
}

/// Notification sent to the main event loop when a new block is mined.
pub struct MinedBlock {
    pub block:        Block,
    /// Blocks that joined and left the active chain.
    pub connected:    Vec<Block>,
    pub disconnected: Vec<Block>,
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
/// Mined blocks are already stored; **the caller updates the mempool and
/// broadcasts them.**
pub fn spawn_miner(
    store:           Arc<ChainStore>,
    mempool:         Arc<Mempool>,
    coinbase_hash:   [u8; 20],
    num_threads:     usize,
    fast:            bool,
    mut tip_rx:      watch::Receiver<ChainTip>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> mpsc::Receiver<MinedBlock> {
    let (result_tx, result_rx) = mpsc::channel::<MinedBlock>(4);

    // Live hashrate sampler: RandomX blocks can take minutes for a small
    // miner, so report the rate continuously instead of only on success.
    {
        let mut shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            const SAMPLE_SECS: u64 = 5;
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(SAMPLE_SECS));
            let mut last = adel_consensus::pow::miner::total_hashes();
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        let now = adel_consensus::pow::miner::total_hashes();
                        HASHRATE.store((now - last) / SAMPLE_SECS, Ordering::Relaxed);
                        last = now;
                    }
                    _ = shutdown.changed() => break,
                }
            }
        });
    }

    tokio::spawn(async move {
        loop {
            // ── 1. Read tip ─────────────────────────────────────────────────
            // Mark the current value as seen, then read the store itself so
            // the template is never built on a stale parent.
            tip_rx.borrow_and_update();
            let tip = crate::node::read_tip(&store);
            let next_height = tip.height + 1;
            let reward      = block_reward(next_height);

            // ── 2. Build coinbase ────────────────────────────────────────────
            let coinbase = Transaction::coinbase(
                next_height as u32,
                reward,
                coinbase_hash,
            );

            // ── 3. Select mempool transactions ───────────────────────────────
            mempool.revalidate(next_height, &*store);
            // Leave room for the header and framing.
            let mut txs = mempool.select_transactions(MAX_BLOCK_SIZE - 4096, Some(coinbase));
            // The coinbase may claim the miner's share of the fees.
            let fees = txs.iter().skip(1).fold(0u64, |a, t| a.saturating_add(t.fee_miner()));
            if let Some(out) = txs.first_mut().and_then(|cb| cb.outputs.first_mut()) {
                out.amount = out.amount.saturating_add(fees);
            }

            // ── 4. Merkle root + header ──────────────────────────────────────
            let merkle_root = Block::merkle_root_of(&txs);

            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            // Consensus requires timestamp > median time past.
            let now_ms = now_ms.max(tip.median_time_past + 1);

            let header = BlockHeader::new_pow(
                tip.prev_hash,
                merkle_root,
                now_ms,
                next_height,
                tip.difficulty,
            );

            let config = MinerConfig {
                num_threads: num_threads.clamp(1, 64),
                key_block_hash: tip.seed_hash,
                fast,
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

            info!(
                height   = next_height,
                nonce    = mine_result.nonce,
                hashes   = mine_result.total_hashes,
                hashrate = mine_result.hashrate_hps as u64,
                "block mined"
            );

            // Validated and stored by the same path as a block from a peer.
            match store.accept_block(&block, unix_now_ms()) {
                Ok(Accepted::Tip { connected, disconnected }) => {
                    let mined = MinedBlock {
                        block,
                        connected,
                        disconnected,
                        hashrate: mine_result.hashrate_hps,
                        total_hashes: mine_result.total_hashes,
                    };
                    if result_tx.send(mined).await.is_err() {
                        break;
                    }
                }
                Ok(_) => info!(height = next_height, "mined block lost the race"),
                Err(e) => warn!(height = next_height, "mined block rejected: {e}"),
            }
        }

        HASHRATE.store(0, Ordering::Relaxed);
        info!("miner task stopped");
    });

    result_rx
}

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
