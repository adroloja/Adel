//! Multi-threaded PoW miner with RandomX, rayon work-stealing, and live metrics.
//!
//! ## Architecture
//!
//! ```text
//! mine_block_parallel(header, config, stop_rx)
//!   │
//!   ├── snapshot header.canonical_bytes() → shared Arc<Vec<u8>>
//!   ├── rayon::scope → N worker tasks (one per logical thread)
//!   │     Each task:
//!   │       1. Creates its own RandomXContext for the current epoch
//!   │       2. Iterates nonces with stride N:
//!   │            thread 0 → nonces 0, N, 2N, …
//!   │            thread 1 → nonces 1, N+1, 2N+1, …
//!   │       3. On solution: sends result via mpsc::channel, sets stop flag
//!   │       4. On stop flag: exits early
//!   └── collect first result from channel, build MineResult
//! ```
//!
//! ## Cancellation
//!
//! Pass a `tokio::sync::watch::Receiver<bool>`.  Set it to `true` from any
//! thread or async task to abort an in-progress mining session.  Workers check
//! the signal at startup and every [`STOP_CHECK_INTERVAL`] hashes thereafter.
//!
//! ## Feature flag
//!
//! When compiled without `--features pow` the hasher falls back to BLAKE3.
//! All public APIs remain identical so tests run without cmake.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use adel_core::{block::BlockHeader, Hash256, U256};
use tokio::sync::watch;
use tracing::{debug, info};

use super::randomx::RandomXContext;

// ── Internal constants ────────────────────────────────────────────────────────

/// Byte offset of the `nonce` field inside `BlockHeader::canonical_bytes()`.
///
/// Layout (fixed, 125 bytes total):
/// ```text
/// version(4) + prev_hash(32) + merkle_root(32) + timestamp(8)
///           + height(8)      + difficulty(32)   = 116
/// nonce(8)  starts at byte 116
/// phase(1)  at byte 124
/// ```
pub const NONCE_OFFSET: usize = 4 + 32 + 32 + 8 + 8 + 32; // = 116

/// Workers check the stop flags every this many hash iterations.
/// RandomX light runs at a few hundred H/s per thread, so 32 hashes is well
/// under 100 ms — fast enough to abandon a stale template promptly.
const STOP_CHECK_INTERVAL: u64 = 32;

/// Process-wide count of PoW hashes computed by this miner (monotonic).
///
/// Sample it periodically to get a live hashrate even while no block is found.
static HASH_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Total PoW hashes computed by this process so far.
pub fn total_hashes() -> u64 {
    HASH_COUNTER.load(Ordering::Relaxed)
}

// ── Public types ──────────────────────────────────────────────────────────────

/// Configuration for the parallel miner.
#[derive(Debug, Clone)]
pub struct MinerConfig {
    /// Number of parallel worker threads (clamped to `1..=64` internally).
    ///
    /// Defaults to the number of logical CPU cores reported by the OS.
    pub num_threads: usize,

    /// Hash of the RandomX seed block for the height being mined
    /// (see [`seed_height`][super::randomx::seed_height]).
    pub key_block_hash: Hash256,

    /// Use the 2 GiB RandomX dataset (several times faster).
    pub fast: bool,
}

impl Default for MinerConfig {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        MinerConfig { num_threads: cpus, key_block_hash: Hash256::ZERO, fast: false }
    }
}

/// Result returned when a valid nonce has been found.
#[derive(Debug, Clone)]
pub struct MineResult {
    /// The nonce value that produced a valid block hash.
    pub nonce: u64,

    /// Block hash that satisfies `hash_as_u256 ≤ difficulty_target`.
    pub block_hash: [u8; 32],

    /// Number of hashes computed by the winning thread.
    pub attempts: u64,

    /// Total hashes across all threads (approximate; updated atomically).
    pub total_hashes: u64,

    /// Observed hash rate in H/s over the entire mining session.
    pub hashrate_hps: f64,

    /// Wall-clock duration from start to solution (milliseconds).
    pub elapsed_ms: u64,
}

/// A point-in-time metrics snapshot, suitable for dashboard updates.
#[derive(Debug, Clone)]
pub struct MiningMetrics {
    /// Current hash rate (H/s).
    pub hashrate_hps: f64,

    /// Total hashes computed since mining started.
    pub total_hashes: u64,

    /// Elapsed wall-clock time (ms).
    pub elapsed_ms: u64,

    /// Estimated seconds to the next block.
    ///
    /// `None` when the hash rate is zero or the target is zero (impossible).
    pub eta_seconds: Option<f64>,
}

impl MiningMetrics {
    /// Build a metrics snapshot from live atomic counters.
    ///
    /// `target` is used only for the ETA estimate; pass `U256::MAX` to skip.
    pub fn snapshot(total_hashes: u64, start: &Instant, target: U256) -> Self {
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let elapsed_s = elapsed_ms as f64 / 1_000.0;
        let hashrate = if elapsed_s > 0.0 {
            total_hashes as f64 / elapsed_s
        } else {
            0.0
        };
        let eta = if hashrate > 0.0 {
            let exp = expected_hashes_for_target(target);
            if exp.is_finite() { Some(exp / hashrate) } else { None }
        } else {
            None
        };
        MiningMetrics { hashrate_hps: hashrate, total_hashes, elapsed_ms, eta_seconds: eta }
    }
}

// ── Private helpers ───────────────────────────────────────────────────────────

/// Approximate expected number of hashes to find a valid block at `target`.
///
/// Uses: `E[hashes] ≈ 2^(leading_zero_bits_of_target)`.
///
/// This is a log-space approximation that avoids 256-bit integer arithmetic
/// while remaining accurate enough for ETA estimates.
fn expected_hashes_for_target(target: U256) -> f64 {
    if target == U256::zero() {
        return f64::INFINITY;
    }
    let mut bytes = [0u8; 32];
    target.to_big_endian(&mut bytes);

    // Count leading zero bits to approximate log₂(2²⁵⁶ / target).
    let mut leading: u32 = 0;
    for &byte in &bytes {
        if byte == 0 {
            leading += 8;
        } else {
            leading += byte.leading_zeros();
            break;
        }
    }
    // E ≈ 2^leading  (first-order approximation; accurate to within 2×)
    2f64.powi(leading as i32)
}

/// Mine a range of nonces on a single thread (internal worker).
///
/// Thread `thread_id` tries nonces `thread_id`, `thread_id + stride`,
/// `thread_id + 2×stride`, … stopping when:
/// - a valid hash is found, OR
/// - `global_stop` is set (another thread won or external cancel), OR
/// - the nonce wraps past `u64::MAX` (practically never happens).
///
/// Returns `(winning_nonce, block_hash, local_hash_count)` on success.
fn mine_range(
    base_bytes: &[u8],
    thread_id: u64,
    stride: u64,
    target: U256,
    key_hash: Hash256,
    fast: bool,
    global_stop: &AtomicBool,
    external_stop: &watch::Receiver<bool>,
    global_hashes: &AtomicU64,
) -> Option<(u64, [u8; 32], u64)> {
    // Each thread owns its own RandomX VM — not safe to share concurrently.
    let ctx = if fast {
        RandomXContext::new_fast(&key_hash)
    } else {
        RandomXContext::new_light(&key_hash)
    };

    // Local mutable copy of the header bytes; the nonce field is stamped in
    // the loop body.  No allocation per hash — just an 8-byte write.
    let mut buf = base_bytes.to_vec();
    let mut nonce = thread_id;
    let mut local_count: u64 = 0;

    loop {
        // Periodic stop check — every STOP_CHECK_INTERVAL hashes.
        if local_count % STOP_CHECK_INTERVAL == 0
            && (global_stop.load(Ordering::Relaxed) || *external_stop.borrow())
        {
            global_hashes.fetch_add(local_count, Ordering::Relaxed);
            return None;
        }

        // Stamp this nonce into the candidate header buffer.
        buf[NONCE_OFFSET..NONCE_OFFSET + 8].copy_from_slice(&nonce.to_le_bytes());

        let hash = ctx.hash(&buf);
        let hash_val = U256::from_big_endian(&hash.0);
        local_count += 1;
        HASH_COUNTER.fetch_add(1, Ordering::Relaxed);

        if hash_val <= target {
            // Flush local count before signalling victory.
            global_hashes.fetch_add(local_count, Ordering::Relaxed);
            // Signal other threads to stop.
            global_stop.store(true, Ordering::Relaxed);
            debug!(
                nonce,
                thread_id,
                local_count,
                hash = %hex::encode(hash.0),
                "thread found valid nonce"
            );
            return Some((nonce, hash.0, local_count));
        }

        // Advance nonce; exit cleanly if we overflow u64.
        nonce = match nonce.checked_add(stride) {
            Some(n) => n,
            None => {
                global_hashes.fetch_add(local_count, Ordering::Relaxed);
                return None; // nonce space exhausted
            }
        };
    }
}

// ── Public mining API ─────────────────────────────────────────────────────────

/// Mine a PoW block using multiple threads in parallel (rayon work-stealing).
///
/// Divides the u64 nonce space into `config.num_threads` interleaved strides.
/// The first thread to find a valid nonce wins; all others are cancelled via
/// an `AtomicBool` stop flag.
///
/// # Returns
///
/// `Some(result)` containing the winning nonce and metrics, or `None` if:
/// - `stop_rx` was already `true` at entry, or
/// - the nonce space was exhausted without a solution (practically impossible).
///
/// **Callers must write `result.nonce` back into the `BlockHeader`** before
/// broadcasting the block to the network.
pub fn mine_block_parallel(
    header: &BlockHeader,
    config: &MinerConfig,
    stop_rx: &watch::Receiver<bool>,
) -> Option<MineResult> {
    assert!(header.phase.is_pow(), "mine_block_parallel: header is not PoW");

    // Bail out immediately if a stop has already been requested.
    if *stop_rx.borrow() {
        return None;
    }

    let start = Instant::now();
    let num_threads = config.num_threads.clamp(1, 64) as u64;
    let target = header.difficulty_target;
    let key_hash = config.key_block_hash;
    // Build the dataset once, before the workers need it.
    let fast = config.fast
        && super::randomx::prepare_fast_mode(&key_hash)
            .map_err(|e| tracing::warn!("RandomX fast mode unavailable, mining light: {e}"))
            .is_ok();

    let global_stop = Arc::new(AtomicBool::new(false));
    let global_hashes = Arc::new(AtomicU64::new(0));

    // Snapshot the header bytes once; workers stamp their own nonce into a
    // private copy, so no locking is needed.
    let base_bytes = Arc::new(header.canonical_bytes());

    // mpsc channel: the first winner sends its result; duplicates are ignored.
    let (tx, rx) = std::sync::mpsc::channel::<(u64, [u8; 32], u64)>();

    rayon::scope(|s| {
        for tid in 0..num_threads {
            let tx = tx.clone();
            let stop = Arc::clone(&global_stop);
            let hashes = Arc::clone(&global_hashes);
            let base = Arc::clone(&base_bytes);
            let stop_rx_clone = stop_rx.clone();

            s.spawn(move |_| {
                // Check external stop signal at thread startup.
                if *stop_rx_clone.borrow() || stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(result) = mine_range(
                    &base, tid, num_threads, target, key_hash, fast, &stop, &stop_rx_clone, &hashes,
                ) {
                    let _ = tx.send(result);
                }
            });
        }
        // Drop the sender owned by the spawner so `rx` returns `Err` once all
        // worker senders have also been dropped (scope exit).
        drop(tx);
    }); // blocks until all rayon tasks have finished

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let total = global_hashes.load(Ordering::Relaxed);
    let hashrate = if elapsed_ms > 0 {
        total as f64 / elapsed_ms as f64 * 1_000.0
    } else {
        0.0
    };

    rx.try_recv().ok().map(|(nonce, block_hash, attempts)| {
        info!(
            nonce,
            total_hashes = total,
            elapsed_ms,
            hashrate = hashrate as u64,
            "PoW solution found"
        );
        MineResult {
            nonce,
            block_hash,
            attempts,
            total_hashes: total,
            hashrate_hps: hashrate,
            elapsed_ms,
        }
    })
}

/// Asynchronous wrapper — offloads [`mine_block_parallel`] to tokio's blocking
/// thread pool and returns when a solution (or stop) is received.
///
/// The returned [`BlockHeader`] has its `nonce` field already updated.
pub async fn mine_block_async(
    mut header: BlockHeader,
    config: MinerConfig,
    stop_rx: watch::Receiver<bool>,
) -> Option<(BlockHeader, MineResult)> {
    tokio::task::spawn_blocking(move || {
        let result = mine_block_parallel(&header, &config, &stop_rx)?;
        header.nonce = result.nonce;
        Some((header, result))
    })
    .await
    .ok()
    .flatten()
}

/// Single-threaded convenience wrapper — useful for tests and low-power nodes.
///
/// Equivalent to `mine_block_parallel` with `num_threads = 1`.
/// Writes the winning nonce back into `header` on success.
pub fn mine_block(
    header: &mut BlockHeader,
    config: &MinerConfig,
    stop_rx: &watch::Receiver<bool>,
) -> Option<MineResult> {
    let cfg = MinerConfig { num_threads: 1, ..config.clone() };
    let result = mine_block_parallel(header, &cfg, stop_rx)?;
    header.nonce = result.nonce;
    Some(result)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use adel_core::ConsensusPhase;

    // ── Helpers ──────────────────────────────────────────────────────────────

    /// Header with the easiest possible target (U256::MAX = any hash is valid).
    fn easy_header() -> BlockHeader {
        BlockHeader {
            version: BlockHeader::VERSION,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: 1_742_000_000_000,
            height: 1,
            difficulty_target: U256::MAX,
            nonce: 0,
            phase: ConsensusPhase::ProofOfWork,
        }
    }

    /// `(tx, rx)` pair already fired — used to test immediate cancellation.
    fn stopped_rx() -> (watch::Sender<bool>, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        tx.send(true).unwrap();
        (tx, rx)
    }

    // ── NONCE_OFFSET ─────────────────────────────────────────────────────────

    /// Verify that NONCE_OFFSET matches the actual nonce position in the
    /// canonical byte encoding, so workers stamp the correct field.
    #[test]
    fn nonce_offset_matches_canonical_bytes() {
        let mut header = easy_header();
        header.nonce = 0xDEAD_BEEF_CAFE_1234_u64;
        let bytes = header.canonical_bytes();
        let stamped =
            u64::from_le_bytes(bytes[NONCE_OFFSET..NONCE_OFFSET + 8].try_into().unwrap());
        assert_eq!(
            stamped, 0xDEAD_BEEF_CAFE_1234_u64,
            "NONCE_OFFSET {NONCE_OFFSET} does not point to the nonce field"
        );
    }

    // ── Single-threaded mining ────────────────────────────────────────────────

    /// With target = U256::MAX every hash passes, so nonce 0 wins immediately.
    #[test]
    fn single_thread_finds_nonce_zero_on_easy_target() {
        let mut header = easy_header();
        let config = MinerConfig { num_threads: 1, key_block_hash: Hash256::ZERO, fast: false };
        let (_, stop_rx) = watch::channel(false);

        let result = mine_block(&mut header, &config, &stop_rx)
            .expect("single-thread miner must solve U256::MAX target");

        assert_eq!(result.nonce, 0, "nonce 0 satisfies any target");
        assert_eq!(result.attempts, 1);
        assert_eq!(header.nonce, 0, "mine_block must write nonce back into header");
    }

    // ── Parallel mining ───────────────────────────────────────────────────────

    /// Parallel miner (4 threads) solves the easy target and returns a valid
    /// nonce.  No assertions on which thread wins — any is correct.
    #[test]
    fn parallel_miner_solves_easy_target() {
        let header = easy_header();
        let config = MinerConfig { num_threads: 4, key_block_hash: Hash256::ZERO, fast: false };
        let (_, stop_rx) = watch::channel(false);

        let result = mine_block_parallel(&header, &config, &stop_rx)
            .expect("parallel miner must solve U256::MAX target");

        // The hash of the returned nonce must meet the target.
        let hash_val = U256::from_big_endian(&result.block_hash);
        assert!(
            hash_val <= header.difficulty_target,
            "reported block_hash does not satisfy difficulty_target"
        );
        assert!(result.total_hashes >= 1);
    }

    /// All 8 threads collectively cover nonces 0-7 in their first iteration.
    /// With U256::MAX target, thread 0 wins at nonce 0 after exactly 1 hash.
    #[test]
    fn parallel_miner_total_hashes_at_least_one() {
        let header = easy_header();
        let config = MinerConfig { num_threads: 8, key_block_hash: Hash256::ZERO, fast: false };
        let (_, stop_rx) = watch::channel(false);

        let result = mine_block_parallel(&header, &config, &stop_rx).unwrap();
        assert!(result.total_hashes >= 1);
        assert!(result.elapsed_ms < 60_000, "miner took unreasonably long");
    }

    // ── Cancellation ─────────────────────────────────────────────────────────

    /// A pre-fired stop signal must cause immediate return of `None`.
    #[test]
    fn prefired_stop_returns_none() {
        let header = easy_header();
        let config = MinerConfig { num_threads: 2, key_block_hash: Hash256::ZERO, fast: false };
        let (_tx, stop_rx) = stopped_rx();

        let result = mine_block_parallel(&header, &config, &stop_rx);
        assert!(result.is_none(), "pre-fired stop must return None");
    }

    // ── Difficulty check ─────────────────────────────────────────────────────

    /// Mine with a mildly hard target (1 in 16 hashes pass on average) and
    /// verify the reported nonce actually satisfies the target when re-hashed.
    #[test]
    fn reported_nonce_satisfies_target() {
        // U256::MAX >> 4  ⟹  probability ≈ 1/16 per hash → very fast in tests
        let mut header = easy_header();
        header.difficulty_target = U256::MAX >> 4;

        let config = MinerConfig { num_threads: 2, key_block_hash: Hash256::ZERO, fast: false };
        let (_, stop_rx) = watch::channel(false);

        let result = mine_block_parallel(&header, &config, &stop_rx)
            .expect("must find solution with U256::MAX>>4 target");

        // Re-hash using the same hasher to independently verify correctness.
        let ctx = RandomXContext::new_light(&Hash256::ZERO);
        let mut bytes = header.canonical_bytes();
        bytes[NONCE_OFFSET..NONCE_OFFSET + 8]
            .copy_from_slice(&result.nonce.to_le_bytes());
        let recomputed = ctx.hash(&bytes);
        let val = U256::from_big_endian(&recomputed.0);

        assert!(
            val <= header.difficulty_target,
            "nonce {:#x} re-hash {recomputed} does not satisfy target",
            result.nonce
        );
    }

    // ── Metrics ──────────────────────────────────────────────────────────────

    /// `expected_hashes_for_target` must return 1 for the easiest target and
    /// grow as the target decreases (difficulty increases).
    #[test]
    fn expected_hashes_grows_with_difficulty() {
        let easy = expected_hashes_for_target(U256::MAX);
        let medium = expected_hashes_for_target(U256::MAX >> 20);
        let hard = expected_hashes_for_target(U256::MAX >> 128);
        let impossible = expected_hashes_for_target(U256::zero());

        assert!(easy >= 1.0, "U256::MAX: expected ≥ 1 hash");
        assert!(medium > easy, "harder target must require more expected hashes");
        assert!(hard > medium);
        assert!(impossible.is_infinite(), "zero target is impossible");
    }

    /// `MiningMetrics::snapshot` produces a positive hashrate and a finite ETA
    /// after at least one hash with a non-zero target.
    #[test]
    fn metrics_snapshot_produces_valid_fields() {
        let start = Instant::now();
        // Simulate a short mining window
        std::thread::sleep(std::time::Duration::from_millis(5));

        let metrics = MiningMetrics::snapshot(1_000, &start, U256::MAX >> 20);

        assert!(metrics.hashrate_hps > 0.0, "hashrate must be positive");
        assert_eq!(metrics.total_hashes, 1_000);
        assert!(metrics.elapsed_ms >= 5);
        assert!(
            metrics.eta_seconds.is_some(),
            "ETA must be Some for non-zero hashrate and finite target"
        );
    }

    /// ETA is `None` when the hash rate is zero (e.g. before any hashes).
    #[test]
    fn metrics_zero_hashrate_gives_none_eta() {
        let start = Instant::now();
        // elapsed_ms = 0 → hashrate = 0
        let metrics = MiningMetrics::snapshot(0, &start, U256::MAX >> 10);
        assert!(metrics.eta_seconds.is_none());
    }

    // ── Async wrapper (integration) ───────────────────────────────────────────

    /// `mine_block_async` resolves with an updated header nonce.
    #[tokio::test]
    async fn async_miner_updates_header_nonce() {
        let header = easy_header();
        let config = MinerConfig { num_threads: 2, key_block_hash: Hash256::ZERO, fast: false };
        let (_, stop_rx) = watch::channel(false);

        let (solved_header, result) = mine_block_async(header, config, stop_rx)
            .await
            .expect("async miner must find solution");

        assert_eq!(solved_header.nonce, result.nonce,
            "mine_block_async must write nonce back into the returned header");

        let hash_val = U256::from_big_endian(&result.block_hash);
        assert!(hash_val <= U256::MAX); // trivially true but exercises the path
    }
}
