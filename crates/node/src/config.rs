//! Node configuration loaded from a TOML file with per-section defaults.
//!
//! ## File format (`node.toml`)
//!
//! ```toml
//! [network]
//! listen_addr     = "0.0.0.0:30333"
//! bootstrap_peers = []
//! max_peers       = 128
//!
//! [storage]
//! db_path = "./data/chaindb"
//!
//! [mining]
//! enabled          = false
//! threads          = 0          # 0 = all available CPUs
//! coinbase_address = ""         # bech32m address; empty = burn address
//!
//! [rpc]
//! enabled     = true
//! listen_addr = "127.0.0.1:8332"
//! auth_token  = ""
//!
//! [consensus]
//! min_validator_stake = 100000000000  # 1 000 ADEL in satoshis
//! ```

use std::path::{Path, PathBuf};
use anyhow::Context as _;
use serde::{Deserialize, Serialize};

// ── Top-level config ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodeConfig {
    pub network:   NetworkSection,
    pub storage:   StorageSection,
    pub mining:    MiningSection,
    pub rpc:       RpcSection,
    pub consensus: ConsensusSection,

    /// Set at runtime via `--testnet`; never written to TOML.
    #[serde(skip)]
    pub testnet: bool,

    /// Set at runtime via `--no-seeds`: do not fall back to the built-in seed nodes.
    #[serde(skip)]
    pub no_default_seeds: bool,
}

// ── Sections ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSection {
    /// Local TCP listen address for P2P (e.g. "0.0.0.0:30333").
    pub listen_addr: String,
    /// Multiaddr-format bootstrap peers to connect to on start.
    pub bootstrap_peers: Vec<String>,
    /// Maximum total peer connections.
    pub max_peers: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageSection {
    /// Path to the RocksDB directory.
    pub db_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MiningSection {
    /// Whether to run the CPU miner in the background.
    pub enabled: bool,
    /// Number of rayon worker threads (0 = all available CPUs).
    pub threads: usize,
    /// Bech32m address that receives block rewards.
    /// Empty string defaults to the all-zero burn address.
    pub coinbase_address: String,
    /// Mine in RandomX light mode even when there is memory for fast mode.
    pub light: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RpcSection {
    /// Whether the JSON-RPC HTTP server is enabled.
    pub enabled: bool,
    /// Address and port for the JSON-RPC server (e.g. "127.0.0.1:8332").
    pub listen_addr: String,
    /// Optional bearer token for authenticated endpoints (empty = disabled).
    pub auth_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ConsensusSection {
    /// Minimum stake (satoshis) required to register as a validator.
    pub min_validator_stake: u64,
    /// Extra checkpoints, as "height:block hash", on top of the built-in ones.
    pub checkpoints: Vec<String>,
}

// ── Default implementations ───────────────────────────────────────────────────

impl Default for NetworkSection {
    fn default() -> Self {
        NetworkSection {
            listen_addr:     "0.0.0.0:30333".into(),
            bootstrap_peers: vec![],
            max_peers:       128,
        }
    }
}

impl Default for StorageSection {
    fn default() -> Self {
        StorageSection { db_path: PathBuf::from("./data/chaindb") }
    }
}

impl Default for MiningSection {
    fn default() -> Self {
        MiningSection {
            enabled: false,
            threads: 0,
            coinbase_address: String::new(),
            light: false,
        }
    }
}

impl Default for RpcSection {
    fn default() -> Self {
        RpcSection {
            enabled:     true,
            listen_addr: "127.0.0.1:8332".into(),
            auth_token:  String::new(),
        }
    }
}

impl Default for ConsensusSection {
    fn default() -> Self {
        use adel_core::params::MIN_STAKE;
        ConsensusSection { min_validator_stake: MIN_STAKE, checkpoints: vec![] }
    }
}

// ── Loader ────────────────────────────────────────────────────────────────────

impl NodeConfig {
    /// Load configuration from a TOML file, merging over defaults.
    pub fn from_file(path: &Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("reading config '{}'", path.display()))?;
        toml::from_str(&content)
            .with_context(|| format!("parsing config '{}'", path.display()))
    }

    /// Effective number of mining threads (resolves 0 → available CPUs).
    pub fn mining_threads(&self) -> usize {
        if self.mining.threads == 0 {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
        } else {
            self.mining.threads
        }
    }

    /// Chain id of the selected network.
    pub fn chain_id(&self) -> u32 {
        if self.testnet {
            adel_core::params::CHAIN_ID_TESTNET
        } else {
            adel_core::params::CHAIN_ID_MAINNET
        }
    }

    /// Built-in checkpoints of the selected network plus the configured ones.
    pub fn checkpoints(&self) -> anyhow::Result<Vec<(u64, [u8; 32])>> {
        use adel_core::params::{CHECKPOINTS_MAINNET, CHECKPOINTS_TESTNET};
        let built_in = if self.testnet { CHECKPOINTS_TESTNET } else { CHECKPOINTS_MAINNET };
        built_in
            .iter()
            .map(|(height, hash)| format!("{height}:{hash}"))
            .chain(self.consensus.checkpoints.iter().cloned())
            .map(|text| parse_checkpoint(&text))
            .collect()
    }

    /// Parse the coinbase address into a 20-byte hash.
    ///
    /// Accepts two formats:
    /// - Bech32m (`adel1…`): produced by `adel_core::address::Address::to_bech32()`
    /// - Base58check (`3…`): legacy, printed by `adel wallet new` up to 0.3.0
    ///
    /// Empty means the all-zero burn address.  Anything else unparseable is an
    /// error: mining to it would destroy every reward.
    pub fn coinbase_hash(&self) -> anyhow::Result<[u8; 20]> {
        if self.mining.coinbase_address.is_empty() {
            return Ok([0u8; 20]);
        }
        parse_address(&self.mining.coinbase_address).context("invalid mining.coinbase_address")
    }
}

fn parse_checkpoint(text: &str) -> anyhow::Result<(u64, [u8; 32])> {
    let bad = || format!("invalid checkpoint '{text}': expected height:hash (64 hex chars)");
    let (height, hash) = text.split_once(':').with_context(bad)?;
    let mut bytes = [0u8; 32];
    hex::decode_to_slice(hash.trim(), &mut bytes).ok().with_context(bad)?;
    Ok((height.trim().parse().ok().with_context(bad)?, bytes))
}

/// The 20-byte hash of a bech32m (or legacy base58check) address.
pub fn parse_address(text: &str) -> anyhow::Result<[u8; 20]> {
    if let Ok(addr) = adel_core::address::Address::from_bech32(text) {
        return Ok(addr.hash);
    }
    // Wallet format: version || blake3[32] || checksum.  The first 20 bytes are
    // the same hash that `adel_core::address::Address` uses.
    let addr = adel_crypto::Address::from_base58check(text)
        .map_err(|_| anyhow::anyhow!("'{text}' is not a valid Adel address"))?;
    let mut hash = [0u8; 20];
    hash.copy_from_slice(&addr.0[..20]);
    Ok(hash)
}
