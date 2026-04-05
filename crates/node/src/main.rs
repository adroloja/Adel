//! Adel node binary entry point.
//!
//! ```
//! adl start          Start the full node (reads node.toml if present)
//! adl status         Print chain stats from a running node's RPC
//! adl stop           Signal a running node to shut down gracefully
//! adl wallet <cmd>   Wallet operations (new, list, balance, send)
//! adl genesis        Print hardcoded genesis block info
//! ```

mod config;
mod dashboard;
mod genesis;
mod miner;
mod node;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use tracing_subscriber::{fmt, EnvFilter};

// ── CLI definition ─────────────────────────────────────────────────────────────

#[derive(Parser)]
#[command(
    name    = "adl",
    version = env!("CARGO_PKG_VERSION"),
    about   = "Adel — Post-Quantum Sound Money",
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Path to TOML configuration file (default: <db-path>/../node.toml)
    #[arg(long, global = true, env = "ADL_CONFIG")]
    config: Option<PathBuf>,

    /// Log level override (trace/debug/info/warn/error)
    #[arg(long, global = true, env = "RUST_LOG", default_value = "info")]
    log_level: String,

    /// Connect to testnet instead of mainnet
    #[arg(long, global = true)]
    testnet: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the full node
    Start {
        /// RocksDB data directory
        #[arg(long, default_value = "./data/chaindb")]
        db_path: PathBuf,

        /// JSON-RPC listen address
        #[arg(long, default_value = "127.0.0.1:8332")]
        rpc_addr: String,

        /// P2P listen address
        #[arg(long, default_value = "0.0.0.0:30333")]
        listen_addr: String,

        /// Bootstrap peer multiaddrs (repeatable)
        #[arg(long)]
        peer: Vec<String>,

        /// Enable CPU miner
        #[arg(long)]
        mine: bool,

        /// Miner threads (0 = all available)
        #[arg(long, default_value = "0")]
        mine_threads: usize,

        /// Coinbase reward address (bech32m)
        #[arg(long, default_value = "")]
        coinbase_address: String,
    },

    /// Alias for `start` (backward-compat)
    Run {
        #[arg(long, default_value = "./data/chaindb")]
        db_path: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8332")]
        rpc_addr: String,
        #[arg(long, default_value = "0.0.0.0:30333")]
        listen_addr: String,
        #[arg(long)]
        peer: Vec<String>,
        #[arg(long)]
        mine: bool,
        #[arg(long, default_value = "0")]
        mine_threads: usize,
        #[arg(long, default_value = "")]
        coinbase_address: String,
    },

    /// Print stats from a running node's RPC endpoint
    Status {
        /// JSON-RPC address of the running node
        #[arg(long, default_value = "http://127.0.0.1:8332")]
        rpc_url: String,
    },

    /// Signal a running node to shut down gracefully
    Stop {
        /// Data directory of the running node (must match `start --db-path`)
        #[arg(long, default_value = "./data/chaindb")]
        db_path: PathBuf,
    },

    /// Wallet operations
    Wallet {
        #[arg(long, default_value = "./data/wallet")]
        data_dir: PathBuf,
        #[command(subcommand)]
        cmd: WalletCommands,
    },

    /// Print genesis block information
    Genesis,

    /// Recompute total_supply by scanning every block (fixes nodes with double-counted supply)
    RepairSupply {
        /// RocksDB data directory (must be stopped first)
        #[arg(long, default_value = "./data/chaindb")]
        db_path: PathBuf,
    },

    /// Rebuild the UTXO index by replaying all stored blocks (fixes duplicate coinbase txids)
    Reindex {
        /// RocksDB data directory (must be stopped first)
        #[arg(long, default_value = "./data/chaindb")]
        db_path: PathBuf,
    },

    /// Staking operations
    Stake {
        #[arg(long, default_value = "http://127.0.0.1:8332")]
        rpc_url: String,
        #[command(subcommand)]
        cmd: StakeCommands,
    },
}

#[derive(Subcommand)]
enum WalletCommands {
    /// Generate a new wallet and keypair; displays 24-word mnemonic seed
    New {
        /// Friendly label for this key (e.g. "main", "savings")
        label: String,
    },
    /// Restore a wallet from its 24-word mnemonic seed (requires wallet.dat)
    Restore {
        /// 24-word mnemonic phrase (space-separated, in quotes)
        #[arg(long)]
        seed: String,
    },
    /// List all addresses stored in the wallet
    List,
    /// Query confirmed balance for an address (hex address hash)
    Balance {
        /// 20-byte address hash as 40 hex chars, OR base58check Adel address
        address: String,
        /// JSON-RPC address of the running node
        #[arg(long, default_value = "http://127.0.0.1:8332")]
        rpc_url: String,
    },
    /// Send ADL to a recipient address
    Send {
        /// Recipient 20-byte address hash (40 hex chars)
        #[arg(long)]
        to: String,
        /// Amount in ADL (e.g. 1.5)
        #[arg(long)]
        amount: f64,
        /// Fixed fee in ADL (default 0.0001)
        #[arg(long, default_value = "0.0001")]
        fee: f64,
        /// Label of the sending key stored in this wallet
        #[arg(long, default_value = "default")]
        from_label: String,
        /// JSON-RPC address of the running node
        #[arg(long, default_value = "http://127.0.0.1:8332")]
        rpc_url: String,
    },
    /// Show transaction history for an address
    History {
        /// 20-byte address hash (40 hex chars)
        address: String,
        /// How many recent blocks to scan
        #[arg(long, default_value = "100")]
        limit: u64,
        /// JSON-RPC address of the running node
        #[arg(long, default_value = "http://127.0.0.1:8332")]
        rpc_url: String,
    },
}

#[derive(Subcommand)]
enum StakeCommands {
    /// Register as a validator
    Register {
        #[arg(long)]
        amount: f64,
        #[arg(long)]
        reward_address: Option<String>,
    },
    /// Begin the unstaking process
    Unregister,
    /// Show current staking status
    Status,
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new(&cli.log_level)),
        )
        .with_target(true)
        .init();

    match cli.command {
        Commands::Start {
            db_path, rpc_addr, listen_addr, peer,
            mine, mine_threads, coinbase_address,
        } |
        Commands::Run {
            db_path, rpc_addr, listen_addr, peer,
            mine, mine_threads, coinbase_address,
        } => {
            let mut cfg = load_config(cli.config.as_deref(), &db_path)?;

            // CLI flags override TOML values.
            cfg.storage.db_path        = db_path;
            cfg.rpc.listen_addr        = rpc_addr;
            cfg.network.listen_addr    = listen_addr;
            cfg.testnet                = cli.testnet;
            if !peer.is_empty() {
                cfg.network.bootstrap_peers = peer;
            }
            if mine {
                cfg.mining.enabled = true;
            }
            if mine_threads > 0 {
                cfg.mining.threads = mine_threads;
            }
            if !coinbase_address.is_empty() {
                cfg.mining.coinbase_address = coinbase_address;
            }

            node::Node::new(cfg)?.run().await?;
        }

        Commands::Status { rpc_url } => {
            run_status(&rpc_url).await?;
        }

        Commands::Stop { db_path } => {
            run_stop(&db_path)?;
        }

        Commands::Wallet { data_dir, cmd } => {
            run_wallet_command(data_dir, cmd).await?;
        }

        Commands::Genesis => {
            let block = genesis::build_genesis([0u8; 20], None);
            genesis::print_genesis_info(&block);
        }

        Commands::RepairSupply { db_path } => {
            use bgd_storage::ChainDB;
            let store = ChainDB::open(&db_path)?;
            let supply = store.repair_total_supply()?;
            let adl = supply as f64 / 100_000_000.0;
            println!("Supply repaired: {supply} sats ({adl:.8} ADL)");
        }

        Commands::Reindex { db_path } => {
            use bgd_storage::ChainDB;
            let store = ChainDB::open(&db_path)?;
            let count = store.reindex_utxos()?;
            println!("UTXO index rebuilt: {count} unspent outputs");
        }

        Commands::Stake { rpc_url, cmd: _ } => {
            println!("Stake via {rpc_url} — not yet implemented.");
        }
    }

    Ok(())
}

// ── JSON-RPC client helper ─────────────────────────────────────────────────────

/// Make a JSON-RPC 2.0 call and deserialise the `result` field.
async fn rpc_call<T>(url: &str, method: &str, params: serde_json::Value) -> anyhow::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    let resp = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("HTTP error: {e}"))?;

    let json: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| anyhow::anyhow!("response decode: {e}"))?;

    if let Some(err) = json.get("error") {
        anyhow::bail!("RPC error: {err}");
    }

    serde_json::from_value(json["result"].clone())
        .map_err(|e| anyhow::anyhow!("result decode: {e}"))
}

// ── Status command ────────────────────────────────────────────────────────────

async fn run_status(rpc_url: &str) -> anyhow::Result<()> {
    use bgd_rpc::types::{ChainInfo, MempoolInfoRpc};

    let info: ChainInfo      = rpc_call(rpc_url, "getchaininfo",  serde_json::json!([])).await?;
    let mp:   MempoolInfoRpc = rpc_call(rpc_url, "getmempoolinfo", serde_json::json!([])).await?;

    println!("=== Adel Node Status ===");
    println!("  Height:    {}", info.blocks);
    println!("  Best hash: {}", info.best_block_hash);
    println!("  Phase:     {}", info.phase);
    println!("  Mempool:   {} txs ({} bytes)", mp.tx_count, mp.total_bytes);
    println!("  Min fee:   {} sat/byte", mp.min_fee_rate);

    Ok(())
}

// ── Stop command ──────────────────────────────────────────────────────────────

fn run_stop(db_path: &std::path::Path) -> anyhow::Result<()> {
    let stop_file = db_path.join("..").join(".stop_node");
    std::fs::write(&stop_file, b"stop")
        .map_err(|e| anyhow::anyhow!("failed to create stop file: {e}"))?;
    println!("Stop signal sent. The node will shut down within 2 seconds.");
    Ok(())
}

// ── Config loader ─────────────────────────────────────────────────────────────

fn load_config(
    explicit: Option<&std::path::Path>,
    db_path:  &std::path::Path,
) -> anyhow::Result<config::NodeConfig> {
    if let Some(path) = explicit {
        return config::NodeConfig::from_file(path);
    }
    let auto = db_path.join("..").join("node.toml");
    if auto.exists() {
        if let Ok(canonical) = auto.canonicalize() {
            return config::NodeConfig::from_file(&canonical);
        }
    }
    Ok(config::NodeConfig::default())
}

// ── Wallet command handler ────────────────────────────────────────────────────

const SATS_PER_ADL: f64 = 100_000_000.0;

async fn run_wallet_command(data_dir: PathBuf, cmd: WalletCommands) -> anyhow::Result<()> {
    use bgd_crypto::DilithiumPublicKey;
    use bgd_wallet::{build_tx, Keystore, Mnemonic, Utxo};
    use bgd_core::Hash256;
    use bgd_rpc::types::{AddressUtxoEntry, BalanceInfo, TxHistoryEntry};

    std::fs::create_dir_all(&data_dir)?;
    let wallet_path = data_dir.join("wallet.dat");

    match cmd {
        // ── wallet new ────────────────────────────────────────────────────────
        WalletCommands::New { label } => {
            let mnemonic = Mnemonic::generate();

            println!();
            println!("╔══════════════════════════════════════════════════════════════╗");
            println!("║              ⚠  WRITE DOWN YOUR RECOVERY SEED  ⚠            ║");
            println!("╠══════════════════════════════════════════════════════════════╣");
            println!("║                                                              ║");
            let phrase = mnemonic.to_phrase();
            let words: Vec<&str> = phrase.split_whitespace().collect();
            for (chunk_idx, row) in words.chunks(4).enumerate() {
                let base = chunk_idx * 4;
                let line = row.iter()
                    .enumerate()
                    .map(|(i, w)| format!("{:2}. {:12}", base + i + 1, w))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("║  {line:<60}║");
            }
            println!("║                                                              ║");
            println!("╠══════════════════════════════════════════════════════════════╣");
            println!("║  You need BOTH this seed AND your password to open wallet.   ║");
            println!("║  Losing either means PERMANENT loss of funds.               ║");
            println!("╚══════════════════════════════════════════════════════════════╝");
            println!();

            let password = rpassword_prompt("Choose wallet password: ")?;
            let confirm  = rpassword_prompt("Confirm password: ")?;
            if password != confirm {
                anyhow::bail!("passwords do not match");
            }

            let mut ks = if wallet_path.exists() {
                println!("Loading existing wallet to add key '{label}'…");
                let existing_mnemonic_phrase = rpassword_prompt("Existing wallet mnemonic: ")?;
                let existing_mnemonic = Mnemonic::from_phrase(&existing_mnemonic_phrase)
                    .map_err(|e| anyhow::anyhow!("invalid mnemonic: {e}"))?;
                let existing_pw = rpassword_prompt("Existing wallet password: ")?;
                Keystore::load(&wallet_path, &existing_pw, Some(&existing_mnemonic))
                    .map_err(|e| anyhow::anyhow!("failed to open existing wallet: {e}"))?
            } else {
                Keystore::new_with_mnemonic(&mnemonic)
            };

            let addr = ks.generate_key(&label);
            ks.save(&wallet_path, &password)
                .map_err(|e| anyhow::anyhow!("failed to save wallet: {e}"))?;

            let pk = ks.get_keypair(&label)
                .map(|kp| DilithiumPublicKey(kp.public_key.clone()))
                .unwrap();
            let hash20 = pk.address_hash();

            println!();
            println!("  Label:        {label}");
            println!("  Address:      {addr}");
            println!("  Hash (20 B):  {}", hex::encode(hash20));
            println!("  Wallet file:  {}", wallet_path.display());
            println!();
            println!("⚠  Backup wallet.dat + the 24 seed words. Both are required.");
        }

        // ── wallet restore ────────────────────────────────────────────────────
        WalletCommands::Restore { seed } => {
            if !wallet_path.exists() {
                anyhow::bail!(
                    "wallet.dat not found at {}. Restore requires the encrypted wallet \
                     file — the seed words alone cannot recreate your keys.",
                    wallet_path.display()
                );
            }
            let mnemonic = Mnemonic::from_phrase(&seed)
                .map_err(|e| anyhow::anyhow!("invalid seed: {e}"))?;
            let password = rpassword_prompt("Wallet password: ")?;
            let ks = Keystore::load(&wallet_path, &password, Some(&mnemonic))
                .map_err(|e| anyhow::anyhow!("failed to open wallet: {e}"))?;
            println!("Wallet unlocked. Keys found:");
            for (label, addr) in ks.list() {
                println!("  {label:24}  {addr}");
            }
        }

        // ── wallet list ───────────────────────────────────────────────────────
        WalletCommands::List => {
            let phrase   = rpassword_prompt("Wallet mnemonic (24 words): ")?;
            let mnemonic = Mnemonic::from_phrase(&phrase)
                .map_err(|e| anyhow::anyhow!("invalid mnemonic: {e}"))?;
            let password = rpassword_prompt("Wallet password: ")?;
            let ks = Keystore::load(&wallet_path, &password, Some(&mnemonic))
                .map_err(|e| anyhow::anyhow!("failed to open wallet: {e}"))?;
            if ks.list().is_empty() {
                println!("(no keys stored)");
            } else {
                println!("{:24}  {}", "Label", "Address");
                println!("{}", "-".repeat(70));
                for (label, addr) in ks.list() {
                    println!("{label:24}  {addr}");
                }
            }
        }

        // ── wallet balance ────────────────────────────────────────────────────
        WalletCommands::Balance { address, rpc_url } => {
            let addr_hex = resolve_address_hex(&address)?;
            let info: BalanceInfo = rpc_call(
                &rpc_url,
                "getaddressbalance",
                serde_json::json!([addr_hex]),
            ).await?;
            let adl = info.confirmed   as f64 / SATS_PER_ADL;
            let unc = info.unconfirmed as f64 / SATS_PER_ADL;
            println!("Address:     {}", info.address);
            println!("Confirmed:   {adl:.8} ADL");
            println!("Unconfirmed: {unc:.8} ADL");
        }

        // ── wallet send ───────────────────────────────────────────────────────
        WalletCommands::Send { to, amount, fee, from_label, rpc_url } => {

            let phrase   = rpassword_prompt("Wallet mnemonic (24 words): ")?;
            let mnemonic = Mnemonic::from_phrase(&phrase)
                .map_err(|e| anyhow::anyhow!("invalid mnemonic: {e}"))?;
            let password = rpassword_prompt("Wallet password: ")?;
            let ks = Keystore::load(&wallet_path, &password, Some(&mnemonic))
                .map_err(|e| anyhow::anyhow!("failed to open wallet: {e}"))?;
            let kp = ks.get_keypair(&from_label)
                .ok_or_else(|| anyhow::anyhow!("key '{from_label}' not found in wallet"))?;

            let sender_hash20 = DilithiumPublicKey(kp.public_key.clone()).address_hash();
            let to_hex = resolve_address_hex(&to)?;
            let mut to_bytes = [0u8; 20];
            to_bytes.copy_from_slice(&hex::decode(&to_hex)?);

            let amount_sats = (amount * SATS_PER_ADL) as u64;
            let fee_sats    = (fee    * SATS_PER_ADL) as u64;

            let utxo_entries: Vec<AddressUtxoEntry> = rpc_call(
                &rpc_url,
                "getaddressutxos",
                serde_json::json!([hex::encode(sender_hash20)]),
            ).await?;

            if utxo_entries.is_empty() {
                anyhow::bail!("no UTXOs found for the sender address");
            }

            let utxos: Vec<Utxo> = utxo_entries
                .into_iter()
                .map(|u| Utxo {
                    txid:        Hash256(u.txid.0),
                    output_idx:  u.output_idx as u16,
                    amount:      u.amount,
                    pubkey_hash: sender_hash20,
                })
                .collect();

            let tx = build_tx(kp, to_bytes, amount_sats, fee_sats, utxos)
                .map_err(|e| anyhow::anyhow!("build_tx: {e}"))?;

            let raw_hex = hex::encode(bincode::serialize(&tx)?);
            let pk_hex  = hex::encode(&kp.public_key);

            // sendrawtransaction params: [raw_tx, pubkeys]
            let txid_hex: String = rpc_call(
                &rpc_url,
                "sendrawtransaction",
                serde_json::json!([raw_hex, [pk_hex]]),
            ).await?;

            println!("Transaction submitted!");
            println!("  txid:   {txid_hex}");
            println!("  amount: {amount:.8} ADL");
            println!("  fee:    {fee:.8} ADL");
        }

        // ── wallet history ────────────────────────────────────────────────────
        WalletCommands::History { address, limit, rpc_url } => {
            let addr_hex = resolve_address_hex(&address)?;
            let history: Vec<TxHistoryEntry> = rpc_call(
                &rpc_url,
                "getaddresstxs",
                serde_json::json!([addr_hex, limit]),
            ).await?;

            if history.is_empty() {
                println!("No transactions found in the last {limit} blocks.");
            } else {
                println!("{:>8}  {:>12}  {}", "Height", "Amount (ADL)", "Txid");
                println!("{}", "-".repeat(76));
                for entry in &history {
                    let adl  = entry.amount_delta as f64 / SATS_PER_ADL;
                    let sign = if adl >= 0.0 { "+" } else { "" };
                    println!("{:>8}  {sign}{adl:>11.8}  {}", entry.block_height, entry.txid);
                }
            }
        }
    }
    Ok(())
}

/// Resolve an address to a 40-char hex string of the 20-byte pubkey hash.
fn resolve_address_hex(addr: &str) -> anyhow::Result<String> {
    if addr.len() == 40 && addr.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(addr.to_lowercase());
    }
    match bgd_crypto::Address::from_base58check(addr) {
        Ok(a) => Ok(hex::encode(&a.0[..20])),
        Err(_) => anyhow::bail!(
            "invalid address '{addr}': expected 40-char hex (pubkey hash) \
             or base58check Adel address"
        ),
    }
}

fn rpassword_prompt(prompt: &str) -> anyhow::Result<String> {
    eprint!("{prompt}");
    Ok(rpassword::read_password()?)
}
