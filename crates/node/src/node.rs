//! Node orchestration — wires together every crate in the workspace.
//!
//! ## Startup sequence
//!
//! 1. Open RocksDB (`adel-storage`).
//! 2. If `chain_height == 0`, insert the hardcoded genesis block.
//! 3. Create the `Mempool`.
//! 4. Build and start the libp2p `SwarmManager` (`adel-network`).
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

use adel_consensus::{next_block_params, RANDOMX_ENABLED};
use adel_core::{
    error::{AdelError, ValidationError},
    params::genesis_difficulty_target,
    Block, Hash256,
};
use adel_mempool::{Mempool, MempoolError};
use adel_network::{
    NetworkConfig, NetworkEvent, SwarmManager, Verdict, MAX_SYNC_RESPONSE_BYTES,
};
use adel_rpc::{context::TipChange, NodeContext, RpcServer};
use adel_storage::{Accepted, ChainStore};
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

        // Refuse unsafe or useless settings before touching anything.
        let coinbase_hash = cfg.coinbase_hash()?;
        let auth_token = Some(cfg.rpc.auth_token.clone()).filter(|t| !t.is_empty());
        if cfg.rpc.enabled && auth_token.is_none() {
            let loopback = cfg.rpc.listen_addr
                .parse::<std::net::SocketAddr>()
                .is_ok_and(|a| a.ip().is_loopback());
            anyhow::ensure!(
                loopback,
                "rpc.listen_addr {} is not a loopback address: set rpc.auth_token",
                cfg.rpc.listen_addr
            );
        }

        // ── 1. Storage ────────────────────────────────────────────────────────
        std::fs::create_dir_all(&cfg.storage.db_path)?;
        let mut store = ChainStore::open(&cfg.storage.db_path, cfg.chain_id())?;

        // ── 1b. Consensus build check ─────────────────────────────────────────
        if !RANDOMX_ENABLED {
            anyhow::bail!(
                "this binary was built without RandomX (feature `adel-consensus/pow`); \
                 it cannot validate or mine blocks on the ADEL network. \
                 Rebuild with default features (requires cmake and a C++ compiler)."
            );
        }

        // ── 2. Genesis block ──────────────────────────────────────────────────
        let genesis = build_genesis([0u8; 20], cfg.testnet)?;
        store.init_genesis(&genesis)?;
        store.set_checkpoints(cfg.checkpoints()?)?;
        let store = Arc::new(store);
        info!(height = store.get_chain_height(), genesis = %hex::encode(genesis.hash()), "chain ready");

        // ── 3. Mempool ────────────────────────────────────────────────────────
        let mempool = Arc::new(Mempool::new(cfg.chain_id()));

        // ── 4. P2P network ────────────────────────────────────────────────────
        let net_cfg = build_network_config(cfg)?;
        let swarm = Arc::new(
            SwarmManager::start(net_cfg).await
                .map_err(|e| anyhow::anyhow!("network start: {e}"))?
        );
        info!(peer_id = %swarm.local_peer_id, "P2P node started");

        // Inform the swarm of our current chain height so remote peers can sync from us.
        swarm.update_local_height(store.get_chain_height()).await.ok();

        // Connect bootstrap peers from config.
        for peer_addr in &bootstrap_peers(&cfg) {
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
            info!(threads, coinbase = %hex::encode(coinbase_hash), "starting miner");
            if coinbase_hash == [0u8; 20] {
                warn!("no coinbase address: every mining reward will be burned");
            }
            let rx = spawn_miner(
                Arc::clone(&store),
                Arc::clone(&mempool),
                coinbase_hash,
                threads,
                use_fast_mode(cfg.mining.light),
                tip_rx.clone(),
                shutdown_rx.clone(),
            );
            mine_rx = Some(rx);
        }

        // ── 8. RPC server ─────────────────────────────────────────────────────
        let (tip_change_tx, mut tip_change_rx) = mpsc::channel::<TipChange>(16);
        if cfg.rpc.enabled {
            let mut ctx = NodeContext::new(
                Arc::clone(&store),
                Arc::clone(&mempool),
            );
            ctx.swarm = Some(Arc::clone(&swarm));
            ctx.auth_token = auth_token.clone();
            ctx.testnet = cfg.testnet;
            ctx.tip_changes = Some(tip_change_tx.clone());
            // Mirror the miner's live hashrate into the RPC context.
            {
                let rpc_hashrate = Arc::clone(&ctx.hashrate);
                let mut shutdown = shutdown_rx.clone();
                tokio::spawn(async move {
                    let mut ticker = interval(Duration::from_secs(5));
                    loop {
                        tokio::select! {
                            _ = ticker.tick() => rpc_hashrate.store(
                                crate::miner::HASHRATE.load(std::sync::atomic::Ordering::Relaxed),
                                std::sync::atomic::Ordering::Relaxed,
                            ),
                            _ = shutdown.changed() => break,
                        }
                    }
                });
            }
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
                    info!(
                        height   = mined.block.height(),
                        hashrate = mined.hashrate as u64,
                        hashes   = mined.total_hashes,
                        "local block confirmed"
                    );
                    let change = TipChange {
                        connected: mined.connected,
                        disconnected: mined.disconnected,
                    };
                    apply_tip_change(change, true, &store, &mempool, &swarm, &tip_tx);
                }

                // Block submitted over RPC
                Some(change) = tip_change_rx.recv() => {
                    apply_tip_change(change, true, &store, &mempool, &swarm, &tip_tx);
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

/// Free memory needed before mining picks RandomX fast mode by itself: the
/// 2 GiB dataset plus room for the node.
const FAST_MODE_MIN_AVAILABLE: u64 = 3 * 1024 * 1024 * 1024;

fn use_fast_mode(light_requested: bool) -> bool {
    if light_requested {
        info!("mining in RandomX light mode, as configured");
        return false;
    }
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let available = system.available_memory();
    let fast = available >= FAST_MODE_MIN_AVAILABLE;
    if fast {
        info!("mining in RandomX fast mode (2 GiB); building the dataset takes a minute");
    } else {
        warn!(
            available_mib = available / (1024 * 1024),
            "not enough free memory for RandomX fast mode: mining in light mode, much slower"
        );
    }
    fast
}

// ── Event handlers ────────────────────────────────────────────────────────────

/// Replaced blocks from which a reorganisation is worth an alarm.
const DEEP_REORG_BLOCKS: usize = 3;

/// Bring the mempool, miner and peers up to date after the tip moved.  Every
/// source of blocks ends up here.
fn apply_tip_change(
    change:    TipChange,
    broadcast: bool,
    store:     &Arc<ChainStore>,
    mempool:   &Arc<Mempool>,
    swarm:     &Arc<SwarmManager>,
    tip_tx:    &watch::Sender<ChainTip>,
) {
    let height = store.get_chain_height();
    // Honest competition rarely replaces more than a block or two.
    if change.disconnected.len() >= DEEP_REORG_BLOCKS {
        warn!(
            depth = change.disconnected.len(),
            height,
            "DEEP REORGANISATION: possible majority attack; wait for more confirmations"
        );
    }
    // Transactions from abandoned blocks go back to the pool if still valid.
    let now = unix_now();
    for block in &change.disconnected {
        for tx in block.transactions.iter().skip(1) {
            let _ = mempool.submit(tx.clone(), now, height + 1, &**store);
        }
    }
    mempool.revalidate(height + 1, &**store);
    tip_tx.send(read_tip(store)).ok();

    let tip_block: Option<Block> = change.connected.into_iter().next_back().filter(|_| broadcast);
    let swarm = Arc::clone(swarm);
    tokio::spawn(async move {
        if let Some(block) = tip_block {
            let _ = swarm.broadcast_block(block).await;
        }
        let _ = swarm.update_local_height(height).await;
    });
}

/// Tell gossipsub what to do with a message, without blocking the event loop.
fn report(
    swarm: &Arc<SwarmManager>,
    from: libp2p::PeerId,
    id: adel_network::GossipId,
    verdict: Verdict,
) {
    let swarm = Arc::clone(swarm);
    tokio::spawn(async move {
        let _ = swarm.report_validation(from, id, verdict).await;
    });
}

async fn handle_network_event(
    event:   NetworkEvent,
    store:   &Arc<ChainStore>,
    mempool: &Arc<Mempool>,
    swarm:   &Arc<SwarmManager>,
    tip_tx:  &watch::Sender<ChainTip>,
) {
    match event {
        NetworkEvent::BlockGossip { from, message_id, block } => {
            let height = block.height();
            let accepted = tokio::task::block_in_place(|| store.accept_block(&block, unix_now_ms()));
            let verdict = match accepted {
                Ok(Accepted::Tip { connected, disconnected }) => {
                    info!(from = %from, height, hash = %hex::encode(block.hash()), "block accepted");
                    let change = TipChange { connected, disconnected };
                    // Gossipsub relays it once accepted; no re-publish needed.
                    apply_tip_change(change, false, store, mempool, swarm, tip_tx);
                    Verdict::Accept
                }
                Ok(Accepted::SideChain) => Verdict::Accept,
                Ok(Accepted::Duplicate) => Verdict::Ignore,
                Err(AdelError::UnknownParent) => {
                    debug!(from = %from, height, "orphan block, syncing from sender");
                    let swarm = Arc::clone(swarm);
                    tokio::spawn(async move { let _ = swarm.sync_from(from).await; });
                    Verdict::Ignore
                }
                // Clocks differ between honest nodes.
                Err(AdelError::Validation(ValidationError::InvalidTimestamp(e))) => {
                    debug!(from = %from, height, "block timestamp: {e}");
                    Verdict::Ignore
                }
                Err(AdelError::Validation(e)) => {
                    warn!(from = %from, height, "invalid block: {e}");
                    Verdict::Reject
                }
                Err(e) => {
                    debug!(from = %from, height, "block not stored: {e}");
                    Verdict::Ignore
                }
            };
            report(swarm, from, message_id, verdict);
        }

        NetworkEvent::TxGossip { from, message_id, tx } => {
            let next_height = store.get_chain_height() + 1;
            let verdict = match mempool.submit(tx, unix_now(), next_height, &**store) {
                Ok(txid) => {
                    debug!(from = %from, txid = %txid, "tx gossip accepted into mempool");
                    Verdict::Accept
                }
                // Penalise only what no honest node could have relayed.
                Err(MempoolError::Invalid(AdelError::Validation(
                    e @ (ValidationError::InvalidSignature
                    | ValidationError::RecipientMismatch
                    | ValidationError::SignatureCountMismatch { .. }),
                ))) => {
                    debug!(from = %from, "invalid tx: {e}");
                    Verdict::Reject
                }
                Err(e) => {
                    debug!(from = %from, err = %e, "tx gossip rejected");
                    Verdict::Ignore
                }
            };
            report(swarm, from, message_id, verdict);
        }

        NetworkEvent::SyncBlock { from, block } => {
            let height = block.height();
            let accepted = tokio::task::block_in_place(|| store.accept_block(&block, unix_now_ms()));
            match accepted {
                Ok(Accepted::Tip { connected, disconnected }) => {
                    let change = TipChange { connected, disconnected };
                    apply_tip_change(change, false, store, mempool, swarm, tip_tx);
                }
                Ok(_) => {}
                Err(e @ AdelError::Validation(_)) => {
                    warn!(from = %from, height, "IBD block rejected: {e}");
                    let swarm = Arc::clone(swarm);
                    tokio::spawn(async move { let _ = swarm.penalize(from).await; });
                }
                Err(e) => debug!(height, "IBD block not stored: {e}"),
            }
        }

        NetworkEvent::BlocksRequested { peer_id, start_height, max_count, request_id } => {
            const MAX_SERVE: u16 = 200;
            let end = start_height.saturating_add(u64::from(max_count.min(MAX_SERVE)));
            let mut blocks = Vec::new();
            let mut bytes = 0usize;
            for h in start_height..end {
                match store.get_block_by_height(h) {
                    Ok(Some(b)) => {
                        bytes = bytes.saturating_add(b.approx_size());
                        if bytes > MAX_SYNC_RESPONSE_BYTES {
                            break;
                        }
                        blocks.push(b);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        warn!(h, "serve blocks: {e}");
                        break;
                    }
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

pub(crate) fn read_tip(store: &ChainStore) -> ChainTip {
    let height = store.get_chain_height();
    match next_block_params(store, height) {
        Ok(p) => ChainTip {
            height,
            prev_hash:        p.prev_hash,
            difficulty:       p.difficulty_target,
            seed_hash:        p.seed_hash,
            median_time_past: p.median_time_past,
        },
        Err(e) => {
            // Only reachable with a corrupt/incomplete DB.  Mined blocks will
            // be rejected by the self-check in the miner, never broadcast.
            warn!(height, "cannot derive next-block params: {e}");
            ChainTip {
                height,
                prev_hash:        store.best_hash().ok().flatten().map(|h| h.0).unwrap_or([0u8; 32]),
                difficulty:       genesis_difficulty_target(),
                seed_hash:        Hash256::ZERO,
                median_time_past: 0,
            }
        }
    }
}

/// Legacy identity file name, shared by every node whose database lived in
/// the same parent directory (which gave them all the same peer ID).
const LEGACY_IDENTITY_FILE: &str = "node_identity.key";

/// Path of the P2P identity key for a node whose chain DB is at `db_path`:
/// `<parent>/<db-dir-name>.node_identity.key`, e.g. `data/chaindb.node_identity.key`.
///
/// It sits next to (not inside) the database so wiping the DB to resync keeps
/// the peer ID.  If only the legacy `<parent>/node_identity.key` exists, the
/// first node to start adopts it (so seed nodes keep their pinned peer ID)
/// and the legacy file is renamed to `*.migrated` so no other node reuses it.
fn identity_path_for(db_path: &std::path::Path) -> PathBuf {
    let parent = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let db_name = db_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "chaindb".into());
    let path = parent.join(format!("{db_name}.node_identity.key"));

    let legacy = parent.join(LEGACY_IDENTITY_FILE);
    if !path.exists() && legacy.is_file() {
        let migrated = parent.join(format!("{LEGACY_IDENTITY_FILE}.migrated"));
        match std::fs::copy(&legacy, &path).and_then(|_| std::fs::rename(&legacy, &migrated)) {
            Ok(()) => info!(
                from = %legacy.display(), to = %path.display(),
                "migrated legacy node identity (peer ID unchanged)"
            ),
            Err(e) => warn!(from = %legacy.display(), "could not migrate legacy node identity: {e}"),
        }
    }
    path
}

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Peers to join the network through: the configured ones, or the built-in seeds
/// of the selected network when none are configured (unless `--no-seeds`).
fn bootstrap_peers(cfg: &NodeConfig) -> Vec<String> {
    if !cfg.network.bootstrap_peers.is_empty() || cfg.no_default_seeds {
        return cfg.network.bootstrap_peers.clone();
    }
    if cfg.testnet {
        adel_network::NetworkConfig::testnet().seed_peers
    } else {
        adel_network::NetworkConfig::mainnet().seed_peers
    }
}

fn build_network_config(cfg: &NodeConfig) -> anyhow::Result<NetworkConfig> {
    use adel_core::params::{NETWORK_MAGIC_MAINNET, NETWORK_MAGIC_TESTNET};

    let listen: std::net::SocketAddrV4 = cfg.network.listen_addr.parse().map_err(|_| {
        anyhow::anyhow!("network.listen_addr '{}' is not IPv4:port", cfg.network.listen_addr)
    })?;

    // Persist the node identity so the peer ID survives restarts (and
    // database wipes), unique per database directory.
    let identity_path = Some(identity_path_for(&cfg.storage.db_path));

    Ok(NetworkConfig {
        listen_ip:       *listen.ip(),
        chain_id:        cfg.chain_id(),
        listen_port:     listen.port(),
        network_magic:   if cfg.testnet { NETWORK_MAGIC_TESTNET } else { NETWORK_MAGIC_MAINNET },
        seed_peers:      bootstrap_peers(cfg),
        max_outbound:    cfg.network.max_peers / 2,
        max_inbound:     cfg.network.max_peers / 2,
        min_connections: 4,
        max_connections: cfg.network.max_peers,
        enable_mdns:     true,
        enable_kademlia: true,
        identity_path,
    })
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "adel-identity-{tag}-{}-{}",
            std::process::id(),
            unix_now_ms()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sibling_databases_get_distinct_identity_files() {
        let root = tmpdir("distinct");
        let a = identity_path_for(&root.join("node0"));
        let b = identity_path_for(&root.join("node1"));
        assert_ne!(a, b);
        assert_eq!(a, root.join("node0.node_identity.key"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn legacy_identity_is_adopted_by_exactly_one_node() {
        let root = tmpdir("legacy");
        std::fs::write(root.join(LEGACY_IDENTITY_FILE), b"legacy-key").unwrap();

        let first = identity_path_for(&root.join("chaindb"));
        assert_eq!(std::fs::read(&first).unwrap(), b"legacy-key");
        assert!(!root.join(LEGACY_IDENTITY_FILE).exists());
        assert!(root.join("node_identity.key.migrated").exists());

        // A second node in the same directory must not inherit the same key.
        let second = identity_path_for(&root.join("node1"));
        assert!(!second.exists());

        // Restarting the first node keeps its (migrated) key.
        assert_eq!(identity_path_for(&root.join("chaindb")), first);
        assert_eq!(std::fs::read(&first).unwrap(), b"legacy-key");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn bare_relative_db_path_uses_current_dir() {
        assert_eq!(
            identity_path_for(std::path::Path::new("chaindb")),
            PathBuf::from("./chaindb.node_identity.key")
        );
    }
}
