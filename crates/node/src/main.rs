//! Adel node binary entry point.
//!
//! ```
//! adel start          Start the full node (reads node.toml if present)
//! adel status         Print chain stats from a running node's RPC
//! adel stop           Signal a running node to shut down gracefully
//! adel wallet <cmd>   Wallet operations (new, list, balance, send)
//! adel genesis        Print hardcoded genesis block info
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
    name    = "adel",
    version = env!("CARGO_PKG_VERSION"),
    about   = "Adel — Post-Quantum Sound Money",
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Path to TOML configuration file (default: <db-path>/../node.toml)
    #[arg(long, global = true, env = "ADEL_CONFIG")]
    config: Option<PathBuf>,

    /// Log level override (trace/debug/info/warn/error)
    #[arg(long, global = true, env = "RUST_LOG", default_value = "info")]
    log_level: String,

    /// Use testnet instead of mainnet (node, genesis and wallet signing)
    #[arg(long, global = true)]
    testnet: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the full node
    #[command(alias = "run")]
    Start {
        /// RocksDB data directory [default: ./data/chaindb]
        #[arg(long)]
        db_path: Option<PathBuf>,

        /// JSON-RPC listen address [default: 127.0.0.1:8332]
        #[arg(long)]
        rpc_addr: Option<String>,

        /// P2P listen address [default: 0.0.0.0:30333]
        #[arg(long)]
        listen_addr: Option<String>,

        /// Bootstrap peer multiaddrs (repeatable)
        #[arg(long)]
        peer: Vec<String>,

        /// Do not connect to the built-in seed nodes (private/isolated network or tests)
        #[arg(long)]
        no_seeds: bool,

        /// Enable CPU miner
        #[arg(long)]
        mine: bool,

        /// Miner threads (0 = all available)
        #[arg(long, default_value = "0")]
        mine_threads: usize,

        /// Coinbase reward address (bech32m)
        #[arg(long, default_value = "")]
        coinbase_address: String,

        /// Mine in RandomX light mode (256 MiB instead of 2 GiB, much slower)
        #[arg(long)]
        light_mining: bool,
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
    /// Open a wallet with its 24-word mnemonic seed (requires wallet.dat);
    /// the words are asked for, never taken from the command line
    Restore,
    /// List all addresses stored in the wallet
    List,
    /// Query confirmed balance for an address (hex address hash)
    Balance {
        /// 20-byte address hash as 40 hex chars, OR adel1… address
        address: String,
        /// JSON-RPC address of the running node
        #[arg(long, default_value = "http://127.0.0.1:8332")]
        rpc_url: String,
    },
    /// Send ADEL to a recipient address
    Send {
        /// Recipient: adel1… address, or 40 hex chars
        #[arg(long)]
        to: String,
        /// Amount in ADEL (e.g. 1.5)
        #[arg(long, value_parser = parse_adel)]
        amount: u64,
        /// Fixed fee in ADEL (default 0.0001)
        #[arg(long, default_value = "0.0001", value_parser = parse_adel)]
        fee: u64,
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
            db_path, rpc_addr, listen_addr, peer, no_seeds,
            mine, mine_threads, coinbase_address, light_mining,
        } => {
            let default_db = PathBuf::from("./data/chaindb");
            let mut cfg = load_config(cli.config.as_deref(), db_path.as_ref().unwrap_or(&default_db))?;

            // Only flags actually given override the TOML file.
            if let Some(path) = db_path {
                cfg.storage.db_path = path;
            }
            if let Some(addr) = rpc_addr {
                cfg.rpc.listen_addr = addr;
            }
            if let Some(addr) = listen_addr {
                cfg.network.listen_addr = addr;
            }
            cfg.testnet = cli.testnet;
            cfg.no_default_seeds = no_seeds;
            if !peer.is_empty() {
                cfg.network.bootstrap_peers = peer;
            }
            if mine {
                cfg.mining.enabled = true;
            }
            if light_mining {
                cfg.mining.light = true;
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
            let chain_id = if cli.testnet {
                adel_core::params::CHAIN_ID_TESTNET
            } else {
                adel_core::params::CHAIN_ID_MAINNET
            };
            run_wallet_command(data_dir, cmd, chain_id).await?;
        }

        Commands::Genesis => {
            let block = genesis::build_genesis([0u8; 20], cli.testnet)?;
            genesis::print_genesis_info(&block);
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
    let mut request = client.post(url);
    if let Ok(token) = std::env::var("ADEL_RPC_TOKEN") {
        request = request.bearer_auth(token);
    }
    let resp = request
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
    use adel_rpc::types::{ChainInfo, MempoolInfoRpc};

    let info: ChainInfo      = rpc_call(rpc_url, "getchaininfo",  serde_json::json!([])).await?;
    let mp:   MempoolInfoRpc = rpc_call(rpc_url, "getmempoolinfo", serde_json::json!([])).await?;

    println!("=== Adel Node Status ===");
    println!("  Height:    {}", info.blocks);
    println!("  Best hash: {}", info.best_block_hash);
    println!("  Phase:     {}", info.phase);
    println!("  Mempool:   {} txs ({} bytes)", mp.tx_count, mp.total_bytes);
    println!("  Min fee:   {} sat/kB", mp.min_fee_rate);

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

const SATS_PER_ADEL: f64 = 100_000_000.0;

async fn run_wallet_command(
    data_dir: PathBuf,
    cmd: WalletCommands,
    chain_id: u32,
) -> anyhow::Result<()> {
    use adel_crypto::DilithiumPublicKey;
    use adel_wallet::{build_tx, Keystore, Mnemonic, Utxo};
    use adel_core::Hash256;
    use adel_rpc::types::{AddressUtxoEntry, BalanceInfo, TxHistoryEntry};

    // Keystore addresses are mainnet ones; show the selected network's prefix.
    let shown = |ks: &Keystore, label: &str| -> String {
        let testnet = chain_id == adel_core::params::CHAIN_ID_TESTNET;
        match ks.get_keypair(label) {
            Some(kp) if testnet => adel_core::Address::from_pubkey_testnet(&kp.public_key).to_bech32(),
            Some(kp) => adel_core::Address::from_pubkey(&kp.public_key).to_bech32(),
            None => String::new(),
        }
    };

    std::fs::create_dir_all(&data_dir)?;
    let wallet_path = data_dir.join("wallet.dat");

    match cmd {
        // ── wallet new ────────────────────────────────────────────────────────
        WalletCommands::New { label } => {
            // A seed is only shown when it really is the new wallet's seed.
            let (mut ks, password) = if wallet_path.exists() {
                println!("Loading existing wallet to add key '{label}'…");
                let phrase = rpassword_prompt("Existing wallet mnemonic: ")?;
                let mnemonic = Mnemonic::from_phrase(&phrase)
                    .map_err(|e| anyhow::anyhow!("invalid mnemonic: {e}"))?;
                let password = rpassword_prompt("Existing wallet password: ")?;
                let ks = Keystore::load(&wallet_path, &password, Some(&mnemonic))
                    .map_err(|e| anyhow::anyhow!("failed to open existing wallet: {e}"))?;
                (ks, password)
            } else {
                let mnemonic = Mnemonic::generate();
                print_seed(&mnemonic.to_phrase());
                let password = rpassword_prompt("Choose wallet password: ")?;
                if password != rpassword_prompt("Confirm password: ")? {
                    anyhow::bail!("passwords do not match");
                }
                (Keystore::new_with_mnemonic(&mnemonic), password)
            };

            ks.generate_key(&label)?;
            ks.save(&wallet_path, &password)
                .map_err(|e| anyhow::anyhow!("failed to save wallet: {e}"))?;

            let pk = ks.get_keypair(&label)
                .map(|kp| DilithiumPublicKey(kp.public_key.clone()))
                .ok_or_else(|| anyhow::anyhow!("key '{label}' was not stored"))?;
            let hash20 = pk.address_hash();

            println!();
            println!("  Label:        {label}");
            println!("  Address:      {}", shown(&ks, &label));
            println!("  Hash (20 B):  {}", hex::encode(hash20));
            println!("  Wallet file:  {}", wallet_path.display());
            println!();
            println!("⚠  Backup wallet.dat + the 24 seed words. Both are required.");
        }

        // ── wallet restore ────────────────────────────────────────────────────
        WalletCommands::Restore => {
            if !wallet_path.exists() {
                anyhow::bail!(
                    "wallet.dat not found at {}. Restore requires the encrypted wallet \
                     file — the seed words alone cannot recreate your keys.",
                    wallet_path.display()
                );
            }
            // Never an argument: it would stay in the shell history (audit M-07).
            let phrase = rpassword_prompt("Wallet mnemonic (24 words): ")?;
            let mnemonic = Mnemonic::from_phrase(&phrase)
                .map_err(|e| anyhow::anyhow!("invalid seed: {e}"))?;
            let password = rpassword_prompt("Wallet password: ")?;
            let ks = Keystore::load(&wallet_path, &password, Some(&mnemonic))
                .map_err(|e| anyhow::anyhow!("failed to open wallet: {e}"))?;
            println!("Wallet unlocked. Keys found:");
            for (label, _) in ks.list() {
                println!("  {label:24}  {}", shown(&ks, &label));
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
                for (label, _) in ks.list() {
                    println!("{label:24}  {}", shown(&ks, &label));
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
            let adel = info.confirmed   as f64 / SATS_PER_ADEL;
            let unc = info.unconfirmed as f64 / SATS_PER_ADEL;
            println!("Address:     {}", info.address);
            println!("Confirmed:   {adel:.8} ADEL");
            println!("Unconfirmed: {unc:.8} ADEL");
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

            let tx = build_tx(kp, to_bytes, amount, fee, utxos, chain_id)
                .map_err(|e| anyhow::anyhow!("build_tx: {e}"))?;

            let raw_hex = hex::encode(bincode::serialize(&tx)?);

            let txid_hex: String = rpc_call(
                &rpc_url,
                "sendrawtransaction",
                serde_json::json!([raw_hex]),
            ).await?;

            println!("Transaction submitted!");
            println!("  txid:   {txid_hex}");
            println!("  amount: {:.8} ADEL", amount as f64 / SATS_PER_ADEL);
            println!("  fee:    {:.8} ADEL", fee as f64 / SATS_PER_ADEL);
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
                println!("{:>8}  {:>12}  {}", "Height", "Amount (ADEL)", "Txid");
                println!("{}", "-".repeat(76));
                for entry in &history {
                    let adel  = entry.amount_delta as f64 / SATS_PER_ADEL;
                    let sign = if adel >= 0.0 { "+" } else { "" };
                    println!("{:>8}  {sign}{adel:>11.8}  {}", entry.block_height, entry.txid);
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
    Ok(hex::encode(config::parse_address(addr)?))
}

/// Parse a decimal ADEL amount into satoshis, exactly (no floating point).
fn parse_adel(text: &str) -> Result<u64, String> {
    let bad = || format!("'{text}' is not an ADEL amount with at most 8 decimals");
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || frac.len() > 8 || !digits(whole) || !digits(frac) {
        return Err(bad());
    }
    let whole: u64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| bad())? };
    let frac: u64 = format!("{frac:0<8}").parse().map_err(|_| bad())?;
    whole
        .checked_mul(100_000_000)
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(bad)
}

fn print_seed(phrase: &str) {
    println!();
    println!("╔══════════════════════════════════════════════════════════════╗");
    println!("║              ⚠  WRITE DOWN YOUR RECOVERY SEED  ⚠            ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║                                                              ║");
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
}

#[cfg(test)]
mod tests {
    use super::parse_adel;

    #[test]
    fn amounts_are_parsed_exactly() {
        assert_eq!(parse_adel("1"), Ok(100_000_000));
        assert_eq!(parse_adel("0.0001"), Ok(10_000));
        assert_eq!(parse_adel("0.29"), Ok(29_000_000));
        assert!(parse_adel("-1").is_err());
        assert!(parse_adel("1.000000001").is_err());
        assert!(parse_adel("1e9").is_err());
        assert!(parse_adel("999999999999999").is_err());
    }
}

fn rpassword_prompt(prompt: &str) -> anyhow::Result<String> {
    eprint!("{prompt}");
    Ok(rpassword::read_password()?)
}
