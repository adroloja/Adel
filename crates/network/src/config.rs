use std::path::PathBuf;

use adel_core::params::{
    DEFAULT_P2P_PORT, MAX_INBOUND_PEERS, MAX_OUTBOUND_PEERS,
    NETWORK_MAGIC_MAINNET, TESTNET_P2P_PORT, NETWORK_MAGIC_TESTNET,
};
use serde::{Deserialize, Serialize};

const MAINNET_SEEDS: &[&str] = &[
    "/ip4/217.160.248.238/tcp/30333/p2p/12D3KooWGmH4jnfEUmiE3pwXyWzqYHQCKzfCTe8pXLBQaXYFyVyN",
];

const TESTNET_SEEDS: &[&str] = &[
    "/ip4/51.158.100.10/tcp/30334/p2p/12D3KooWTestNet1aXVBizMqpE5sqjVDh8pGrZ4FgZfZFn3HPLL",
    "/ip4/51.158.101.20/tcp/30334/p2p/12D3KooWTestNet2bYNBEmHNPMSTpkGVBizMqpE5sqjVDh8pGrZ4",
    "/ip4/51.158.102.30/tcp/30334/p2p/12D3KooWTestNet3cEyoppNCUx8Yx66oV9fJnriXwCZXwDxR9hu",
    "/ip4/51.158.103.40/tcp/30334/p2p/12D3KooWTestNet4dPpYAFgMNUHfFpk1KzT4hxFFa3v5J3uD5fJ",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// Local IPv4 address to listen on.
    pub listen_ip: std::net::Ipv4Addr,
    /// Chain id; separates the gossip topics and sync protocol of each network.
    pub chain_id: u32,
    /// Local listen port
    pub listen_port: u16,
    /// 4-byte magic bytes for the handshake
    pub network_magic: [u8; 4],
    /// Static seed peers in multiaddr format
    pub seed_peers: Vec<String>,
    /// Maximum outbound connections
    pub max_outbound: usize,
    /// Maximum inbound connections
    pub max_inbound: usize,
    /// Minimum connections to maintain
    pub min_connections: usize,
    /// Maximum total connections (max_inbound + max_outbound)
    pub max_connections: usize,
    /// Enable mDNS local peer discovery
    pub enable_mdns: bool,
    /// Enable Kademlia DHT peer discovery
    pub enable_kademlia: bool,
    /// Path to persist the node's Ed25519 identity keypair.
    /// If the file exists it is loaded; otherwise a new keypair is generated
    /// and saved so the peer ID stays stable across restarts.
    pub identity_path: Option<PathBuf>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        NetworkConfig {
            listen_ip: std::net::Ipv4Addr::UNSPECIFIED,
            chain_id: adel_core::params::CHAIN_ID_MAINNET,
            listen_port: DEFAULT_P2P_PORT,
            network_magic: NETWORK_MAGIC_MAINNET,
            seed_peers: vec![],
            max_outbound: MAX_OUTBOUND_PEERS,
            max_inbound: MAX_INBOUND_PEERS,
            min_connections: 8,
            max_connections: MAX_OUTBOUND_PEERS + MAX_INBOUND_PEERS,
            enable_mdns: true,
            enable_kademlia: true,
            identity_path: None,
        }
    }
}

impl NetworkConfig {
    pub fn mainnet() -> Self {
        NetworkConfig {
            seed_peers: MAINNET_SEEDS.iter().map(|s| s.to_string()).collect(),
            ..Self::default()
        }
    }

    pub fn testnet() -> Self {
        NetworkConfig {
            listen_port: TESTNET_P2P_PORT,
            chain_id: adel_core::params::CHAIN_ID_TESTNET,
            network_magic: NETWORK_MAGIC_TESTNET,
            seed_peers: TESTNET_SEEDS.iter().map(|s| s.to_string()).collect(),
            ..Self::default()
        }
    }

    /// Set the path where the node identity keypair is persisted.
    pub fn with_identity_path(mut self, path: PathBuf) -> Self {
        self.identity_path = Some(path);
        self
    }

    pub fn bootstrap_addrs(&self) -> &[String] {
        &self.seed_peers
    }
}
