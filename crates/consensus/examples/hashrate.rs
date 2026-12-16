//! RandomX light-mode hashrate benchmark.
//!
//! ```text
//! cargo run --release -p adel-consensus --example hashrate -- [threads] [seconds]
//! ```
//!
//! Mines against an impossible target for the given time and reports H/s.
//! Used to calibrate `GENESIS_DIFFICULTY_BITS` and to compare devices.

use std::time::Duration;

use adel_consensus::pow::miner::{mine_block_parallel, MinerConfig};
use adel_core::{block::BlockHeader, ConsensusPhase, Hash256, U256};
use tokio::sync::watch;

fn main() {
    let mut args = std::env::args().skip(1);
    let threads: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or_else(|| {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
    });
    let secs: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(15);

    println!("RandomX enabled: {}", adel_consensus::RANDOMX_ENABLED);
    println!("threads: {threads}, duration: {secs}s (cache init not counted)");

    // Build the shared cache up front so its init time is not measured.
    let seed = Hash256::digest(b"adel-hashrate-bench");
    let _ = adel_consensus::RandomXContext::new_light(&seed);

    let header = BlockHeader {
        version: BlockHeader::VERSION,
        prev_hash: [1u8; 32],
        merkle_root: [2u8; 32],
        timestamp: 0,
        height: 1,
        difficulty_target: U256::zero(), // impossible: run until stopped
        nonce: 0,
        phase: ConsensusPhase::ProofOfWork,
    };

    // `ADEL_FAST=1` measures fast mode (2 GiB).
    let fast = std::env::var("ADEL_FAST").is_ok_and(|v| v == "1");
    if fast {
        adel_consensus::pow::randomx::prepare_fast_mode(&seed).expect("dataset");
    }
    let (stop_tx, stop_rx) = watch::channel(false);
    let before = adel_consensus::pow::miner::total_hashes();
    let start = std::time::Instant::now();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(secs));
        let _ = stop_tx.send(true);
        // Keep the sender alive until the miner has observed the stop.
        std::thread::sleep(Duration::from_secs(5));
    });

    let cfg = MinerConfig { num_threads: threads, key_block_hash: seed, fast };
    let _ = mine_block_parallel(&header, &cfg, &stop_rx);
    let elapsed = start.elapsed().as_secs_f64();
    let total = adel_consensus::pow::miner::total_hashes() - before;
    let hps = total as f64 / elapsed;
    println!("hashes: {total}  elapsed: {elapsed:.1}s  →  {hps:.0} H/s ({:.0} H/s per thread)", hps / threads as f64);
}
