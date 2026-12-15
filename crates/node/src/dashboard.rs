//! ASCII terminal dashboard — refreshes every 2 seconds.
//!
//! Uses ANSI escape codes to clear and redraw the dashboard in-place.
//! Compatible with any ANSI terminal (xterm, Windows Terminal, iTerm2, …).

use std::sync::Arc;
use std::time::Instant;

use adel_mempool::Mempool;
use adel_storage::ChainStore;
use tokio::time::{interval, Duration};
use tracing::debug;

use crate::miner::HASHRATE;

/// Spawn the dashboard task.  It runs until `shutdown_rx` fires.
pub fn spawn_dashboard(
    store:   Arc<ChainStore>,
    mempool: Arc<Mempool>,
    rpc_addr: String,
    testnet: bool,
    mining:  bool,
    start:   Instant,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                _ = ticker.tick() => {},
                _ = shutdown_rx.changed() => break,
            }

            let height   = store.get_chain_height();
            let supply   = store.get_total_supply_mined();
            let mp_info  = mempool.info();
            let hashrate = HASHRATE.load(std::sync::atomic::Ordering::Relaxed);

            let best_hash = store
                .best_hash()
                .ok()
                .flatten()
                .map(|h| format!("{:.16}…", h.to_hex()))
                .unwrap_or_else(|| "—".into());

            let supply_adel = supply as f64 / 1e8;
            let network    = if testnet { "testnet" } else { "mainnet" };
            let elapsed    = start.elapsed();
            let uptime     = format_duration(elapsed);

            let hashrate_str = if mining {
                if hashrate > 0 {
                    format!("{} H/s", format_number(hashrate))
                } else {
                    "starting…".into()
                }
            } else {
                "disabled".into()
            };

            let block_time_str: String = if mining && hashrate > 0 {
                // Rough ETA: assume genesis difficulty (U256::MAX >> 20)
                // We just show hashrate; accurate ETA is expensive without
                // reading the current difficulty target.
                "—".into()
            } else {
                "—".into()
            };

            let dashboard = format!(
                "\x1B[2J\x1B[H\
╔══════════════════════════════════════════════════════════════╗\n\
║  Adel Node  v{:<8}  [{:<8}]          PoW Phase          ║\n\
╠══════════════════════════════════════════════════════════════╣\n\
║  Height:  {:<12}  Best: {:<25}    ║\n\
║  Supply:  {:<.8} ADEL  ({} txs in mempool / {:.1} KB)  ║\n\
╠══════════════════════════════════════════════════════════════╣\n\
║  Mining:  {:<18}  ETA: {:<16}        ║\n\
╠══════════════════════════════════════════════════════════════╣\n\
║  Uptime:  {:<22}  RPC: {:<22}  ║\n\
╚══════════════════════════════════════════════════════════════╝\n\
  Press Ctrl-C to stop.\n",
                env!("CARGO_PKG_VERSION"),
                network,
                height,
                best_hash,
                supply_adel,
                mp_info.tx_count,
                mp_info.total_bytes as f64 / 1024.0,
                hashrate_str,
                block_time_str,
                uptime,
                rpc_addr,
            );

            // Print dashboard to stderr so stdout stays clean for piped usage.
            eprint!("{}", dashboard);
            debug!(height, supply, mp_txs = mp_info.tx_count, "dashboard tick");
        }
    });
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn format_duration(d: std::time::Duration) -> String {
    let total_s = d.as_secs();
    let h = total_s / 3600;
    let m = (total_s % 3600) / 60;
    let s = total_s % 60;
    format!("{h}h {m:02}m {s:02}s")
}

fn format_number(n: u64) -> String {
    // Insert thousands separators.
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out.chars().rev().collect()
}
