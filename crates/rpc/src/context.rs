//! Shared node state passed to every RPC handler.

use std::sync::{Arc, atomic::AtomicU64};
use adel_core::Block;
use adel_mempool::Mempool;
use adel_network::SwarmManager;
use adel_storage::ChainStore;

/// Everything an RPC handler may need from the running node.
///
/// Cheap to clone (all fields are `Arc` or `Option<String>`).
#[derive(Clone)]
pub struct NodeContext {
    pub store:      Arc<ChainStore>,
    pub mempool:    Arc<Mempool>,
    /// Network swarm — used to propagate accepted transactions to peers.
    pub swarm:      Option<Arc<SwarmManager>>,
    /// Rolling hashrate estimate in hashes-per-second (updated by the miner).
    pub hashrate:   Arc<AtomicU64>,
    /// Current connected peer count (updated by the network layer).
    pub peer_count: Arc<AtomicU64>,
    /// Optional Bearer token required in the `Authorization` header.
    pub auth_token: Option<String>,
    /// True on testnet; only reported by `GET /status`.
    pub testnet: bool,
    /// Where to report tip changes caused by `submitblock`, so the node can
    /// update the mempool and miner and relay the blocks.
    pub tip_changes: Option<tokio::sync::mpsc::Sender<TipChange>>,
}

/// Blocks that joined and left the active chain, oldest first.
pub struct TipChange {
    pub connected: Vec<Block>,
    pub disconnected: Vec<Block>,
}

impl NodeContext {
    /// Create a context with the two mandatory dependencies and sensible defaults.
    pub fn new(store: Arc<ChainStore>, mempool: Arc<Mempool>) -> Self {
        NodeContext {
            store,
            mempool,
            swarm:      None,
            hashrate:   Arc::new(AtomicU64::new(0)),
            peer_count: Arc::new(AtomicU64::new(0)),
            auth_token: None,
            testnet: false,
            tip_changes: None,
        }
    }
}
