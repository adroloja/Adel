//! Node orchestration — wires together every crate in the workspace.
//!
//! ## Startup sequence
//!
//! 1. Open RocksDB (`bgd-storage`).
//! 2. If `chain_height == 0`, insert the hardcoded genesis block.
//! 3. Create the `Mempool`.
//! 4. Build and start the libp2p `SwarmManager` (`bgd-network`).
//! 5. Connect to configured bootstrap peers.
//! 6. If `mining.enabled`, spawn the mining background task.
//! 7. If `rpc.enabled`, start the JSON-RPC HTTP server.
//! 8. Spawn the terminal dashboard.
//! 9. Run the main event loop.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use bgd_consensus::pow::verify_pow;
use bgd_core::params::genesis_difficulty_target;
use bgd_core::transaction::TxId;
use bgd_mempool::{Mempool, TxSubmission, UtxoView};
use bgd_network::{NetworkConfig, NetworkEvent, SwarmManager};
use bgd_rpc::{NodeContext, RpcServer};
use bgd_storage::ChainStore;
use tokio::{
    sync::{mpsc, watch},
    time::interval,
};
use tracing::{debug, info, warn};

use crate::{
    config::NodeConfig,
    dashboard::spawn_dashboard,
    genesis::build_genesis,
    miner::{spawn_miner, ChainTip},
};

// ── Node ──────────────────────────────────────────────────────────────────────

pub struct Node {
    config: NodeConfig,
}

impl Node {
    pub fn new(config: NodeConfig) -> anyhow::Result<Self> {
        Ok(Node { config })
    }

    /// Main async entry point — runs until Ctrl-C or a `.stop_node` file appears.
    pub async fn run(self) -> anyhow::Result<()> {
        let start = Instant::now();
        let cfg   = &self.config;

        // ── 1. Storage ────────────────────────────────────────────────────────
        std::fs::create_dir_all(&cfg.storage.db_path)?;
        let store = Arc::new(ChainStore::open(&cfg.storage.db_path)?);

        // ── 2. Genesis block ──────────────────────────────────────────────────
        if store.get_chain_height() == 0 {
            info!("no blocks found — inserting genesis block");
            let genesis = build_genesis([0u8; 20], None);
            store.insert_block(&genesis)?;
            let hash_hex = hex::encode(genesis.hash());
            info!(hash = %hash_hex, "genesis block inserted");
        } else {
            info!(height = store.get_chain_height(), "chain resumed");
        }

        // ── 3. Mempool ────────────────────────────────────────────────────────
        let mempool = Arc::new(Mempool::new());

        // ── 4. P2P network ────────────────────────────────────────────────────
        let net_cfg = build_network_config(cfg);
        let swarm = Arc::new(
            SwarmManager::start(net_cfg).await
                .map_err(|e| anyhow::anyhow!("network start: {e}"))?
        );
        info!(peer_id = %swarm.local_peer_id, "P2P node started");

        // Inform the swarm of our current chain height so remote peers can sync from us.
        swarm.update_local_height(store.get_chain_height()).await.ok();

        // Connect bootstrap peers from config.
        for peer_addr in &cfg.network.bootstrap_peers {
            match peer_addr.parse::<libp2p::Multiaddr>() {
                Ok(addr) => { let _ = swarm.connect(addr).await; }
                Err(e)   => warn!(addr = %peer_addr, "invalid bootstrap addr: {e}"),
            }
        }

        // ── 5. Shutdown channel ───────────────────────────────────────────────
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        // Ctrl-C handler.
        {
            let tx = shutdown_tx.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    info!("Ctrl-C — shutting down");
                    let _ = tx.send(true);
                }
            });
        }

        // ── 6. Tip watch channel (miner restarts on new tip) ──────────────────
        let initial_tip = read_tip(&store);
        let (tip_tx, tip_rx) = watch::channel(initial_tip);

        // ── 7. Mining task ────────────────────────────────────────────────────
        let mut mine_rx: Option<mpsc::Receiver<crate::miner::MinedBlock>> = None;
        if cfg.mining.enabled {
            let threads = cfg.mining_threads();
            info!(threads, coinbase = %hex::encode(cfg.coinbase_hash()), "starting miner");
            let rx = spawn_miner(
                Arc::clone(&store),
                Arc::clone(&mempool),
                cfg.coinbase_hash(),
                threads,
                tip_rx.clone(),
                shutdown_rx.clone(),
            );
            mine_rx = Some(rx);
        }

        // ── 8. RPC server ─────────────────────────────────────────────────────
        if cfg.rpc.enabled {
            let mut ctx = NodeContext::new(
                Arc::clone(&store),
                Arc::clone(&mempool),
            );
            ctx.swarm = Some(Arc::clone(&swarm));
            let rpc_addr = cfg.rpc.listen_addr.clone();
            let mut rpc_shutdown = shutdown_rx.clone();
            tokio::spawn(async move {
                tokio::select! {
                    res = RpcServer::start(&rpc_addr, ctx) => {
                        if let Err(e) = res { warn!("RPC server error: {e}"); }
                    }
                    _ = rpc_shutdown.changed() => {}
                }
            });
        }

        // ── 9. Dashboard ──────────────────────────────────────────────────────
        spawn_dashboard(
            Arc::clone(&store),
            Arc::clone(&mempool),
            cfg.rpc.listen_addr.clone(),
            cfg.testnet,
            cfg.mining.enabled,
            start,
            shutdown_rx.clone(),
        );

        // ── 10. Periodic maintenance ──────────────────────────────────────────
        let mut eviction_ticker  = interval(Duration::from_secs(600)); // 10 min
        let mut stop_file_ticker = interval(Duration::from_secs(2));

        // Stop-file lives one level above the db directory for easy access.
        let stop_file = {
            let parent = cfg.storage.db_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            parent.join(".stop_node")
        };

        info!("Adel node running. Press Ctrl-C to stop.");

        // ── 11. Main event loop ───────────────────────────────────────────────
        loop {
            let mine_event: std::pin::Pin<Box<dyn std::future::Future<Output = Option<crate::miner::MinedBlock>> + Send>> =
                if let Some(ref mut rx) = mine_rx {
                    Box::pin(async move { rx.recv().await })
                } else {
                    Box::pin(std::future::pending())
                };

            tokio::select! {
                // Network event
                Some(event) = swarm.next_event() => {
                    handle_network_event(
                        event, &store, &mempool, &swarm, &tip_tx,
                    ).await;
                }

                // Mined block
                Some(mined) = mine_event => {
                    // Update mempool.
                    let txids: Vec<_> = mined.block.transactions
                        .iter()
                        .map(|tx: &bgd_core::transaction::Transaction| tx.txid())
                        .collect();
                    mempool.on_block_confirmed(&txids);

                    // Update tip watch → miner rebuilds template.
                    let new_tip = read_tip(&store);
                    tip_tx.send(new_tip).ok();

                    // Broadcast to peers and update their view of our height.
                    let swarm2 = Arc::clone(&swarm);
                    let block = mined.block.clone();
                    let h = mined.block.height();
                    tokio::spawn(async move {
                        let _ = swarm2.broadcast_block(block).await;
                        let _ = swarm2.update_local_height(h).await;
                    });

                    info!(
                        height   = mined.block.height(),
                        hashrate = mined.hashrate as u64,
                        "local block confirmed"
                    );
                }

                // TTL eviction
                _ = eviction_ticker.tick() => {
                    let now = unix_now();
                    mempool.evict_expired(now);
                    debug!("mempool TTL eviction pass");
                }

                // Stop-file sentinel
                _ = stop_file_ticker.tick() => {
                    if stop_file.exists() {
                        info!("stop file detected — shutting down");
                        std::fs::remove_file(&stop_file).ok();
                        let _ = shutdown_tx.send(true);
                        break;
                    }
                }

                // Ctrl-C / external shutdown signal
                _ = shutdown_rx.changed() => break,
            }
        }

        info!("node stopped cleanly");
        Ok(())
    }
}

// ── Event handlers ────────────────────────────────────────────────────────────

async fn handle_network_event(
    event:   NetworkEvent,
    store:   &Arc<ChainStore>,
    mempool: &Arc<Mempool>,
    swarm:   &Arc<SwarmManager>,
    tip_tx:  &watch::Sender<ChainTip>,
) {
    match event {
        NetworkEvent::BlockGossip { from, block } => {
            let height = block.height();
            let hash   = block.hash();
            let current_height = store.get_chain_height();

            // Only accept the block that extends our current tip.
            // Reject anything behind or more than one step ahead — those are
            // either stale rebroadcasts or an attempt to replace our chain.
            if height != current_height + 1 {
                debug!(from = %from, height, current = current_height, "ignoring out-of-order gossip block");
                return;
            }

            // Verify the block connects to our best hash (prev_hash linkage).
            if let Ok(Some(best)) = store.best_hash() {
                if block.header.prev_hash != best.0 {
                    warn!(from = %from, height, "gossip block prev_hash mismatch — ignoring");
                    return;
                }
            }

            // Quick structural PoW check (BLAKE3, no RandomX).
            if let Err(e) = verify_pow(&block.header) {
                warn!(from = %from, height, "invalid PoW: {e}");
                return;
            }

            // Skip duplicate.
            if store.get_block_by_height(height).ok().flatten()
                .map(|b| b.hash() == hash).unwrap_or(false)
            {
                return;
            }

            match store.insert_block(&block) {
                Ok(()) => {
                    let txids: Vec<_> = block.transactions
                        .iter()
                        .map(|tx: &bgd_core::transaction::Transaction| tx.txid())
                        .collect();
                    mempool.on_block_confirmed(&txids);

                    let new_tip = read_tip(store);
                    tip_tx.send(new_tip).ok();

                    info!(from = %from, height, hash = %hex::encode(hash), "block accepted");

                    let swarm2 = Arc::clone(swarm);
                    let blk = *block;
                    tokio::spawn(async move {
                        let _ = swarm2.broadcast_block(blk).await;
                        let _ = swarm2.update_local_height(height).await;
                    });
                }
                Err(e) => warn!(from = %from, height, "store block: {e}"),
            }
        }

        NetworkEvent::TxGossip { from, tx, pubkeys } => {
            let txid = tx.txid();
            let utxo_view = StoreUtxoView(Arc::clone(store));
            let now = unix_now();
            match mempool.submit(TxSubmission { tx: tx.clone(), pubkeys: pubkeys.clone() }, now, &utxo_view) {
                Ok(_) => {
                    debug!(from = %from, txid = %txid, "tx gossip accepted into mempool");
                    // Re-broadcast so peers that haven't seen it yet receive it.
                    let swarm2 = Arc::clone(swarm);
                    tokio::spawn(async move { let _ = swarm2.broadcast_tx(tx, pubkeys).await; });
                }
                Err(e) => {
                    debug!(from = %from, txid = %txid, err = %e, "tx gossip rejected");
                }
            }
        }

        NetworkEvent::SyncBlock { block } => {
            if let Err(e) = store.insert_block(&block) {
                warn!(height = block.height(), "IBD insert: {e}");
            } else {
                debug!(height = block.height(), "IBD block stored");
            }
        }

        NetworkEvent::BlocksRequested { peer_id, start_height, max_count, request_id } => {
            let end = start_height + max_count as u64;
            let mut blocks = Vec::with_capacity(max_count as usize);
            for h in start_height..end {
                match store.get_block_by_height(h) {
                    Ok(Some(b)) => blocks.push(b),
                    Ok(None)    => break,
                    Err(e)      => { warn!(h, "serve blocks: {e}"); break; }
                }
            }
            debug!(from = %peer_id, start_height, served = blocks.len(), "serving sync");
            let swarm2 = Arc::clone(swarm);
            tokio::spawn(async move { let _ = swarm2.send_blocks(request_id, blocks).await; });
        }

        NetworkEvent::SyncDone => {
            info!("IBD complete — at chain tip");
            tip_tx.send(read_tip(store)).ok();
        }

        NetworkEvent::PeerConnected    { peer_id, address } => {
            info!(peer = %peer_id, addr = %address, "peer connected");
        }
        NetworkEvent::PeerDisconnected { peer_id } => {
            debug!(peer = %peer_id, "peer disconnected");
        }
        NetworkEvent::PeerBanned       { peer_id } => {
            warn!(peer = %peer_id, "peer banned");
        }
        NetworkEvent::SyncProgress { current, target, percent } => {
            info!(current, target, percent = format!("{percent:.1}%"), "sync progress");
        }
        NetworkEvent::Latency { peer_id, latency_ms } => {
            debug!(peer = %peer_id, latency_ms, "ping");
        }
        NetworkEvent::BftVoteGossip { .. } => { /* handled by consensus */ }
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn read_tip(store: &ChainStore) -> ChainTip {
    let height    = store.get_chain_height();
    let prev_hash = store
        .best_hash()
        .ok()
        .flatten()
        .map(|h| h.0)
        .unwrap_or([0u8; 32]);
    ChainTip { height, prev_hash, difficulty: genesis_difficulty_target() }
}

fn build_network_config(cfg: &NodeConfig) -> NetworkConfig {
    use bgd_core::params::{NETWORK_MAGIC_MAINNET, NETWORK_MAGIC_TESTNET};

    let port = cfg.network.listen_addr
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(30333u16);

    // Persist node identity next to the chain database so the peer ID
    // survives restarts (avoids "unexpected peer ID" errors on reconnect).
    let identity_path = Some(cfg.storage.db_path
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join("node_identity.key"));

    NetworkConfig {
        listen_port:     port,
        network_magic:   if cfg.testnet { NETWORK_MAGIC_TESTNET } else { NETWORK_MAGIC_MAINNET },
        seed_peers:      if cfg.network.bootstrap_peers.is_empty() && !cfg.testnet {
            bgd_network::NetworkConfig::mainnet().seed_peers
        } else {
            cfg.network.bootstrap_peers.clone()
        },
        max_outbound:    cfg.network.max_peers / 2,
        max_inbound:     cfg.network.max_peers / 2,
        min_connections: 4,
        max_connections: cfg.network.max_peers,
        enable_mdns:     true,
        enable_kademlia: true,
        identity_path,
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// ── UTXO view backed by the chain store ──────────────────────────────────────

struct StoreUtxoView(Arc<ChainStore>);

impl UtxoView for StoreUtxoView {
    fn is_unspent(&self, txid: &TxId, output_idx: u16) -> bool {
        self.0.is_utxo_unspent(&txid.0, output_idx as u32)
    }
}
