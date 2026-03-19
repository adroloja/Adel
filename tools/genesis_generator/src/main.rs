//! BITGOLD Genesis Block Generator
//!
//! Builds a deterministic genesis block and writes it as both binary (bincode)
//! and JSON to the specified output directory.

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

use bgd_core::{
    block::{Block, BlockHeader},
    merkle::compute_merkle_root,
    params::{genesis_difficulty_target, INITIAL_BLOCK_REWARD},
    transaction::{CoinbaseData, Transaction, TxFlags},
    U256,
};

// ── CLI ───────────────────────────────────────────────────────────────────────

#[derive(Debug, Parser)]
#[command(name = "bgd-genesis-gen", about = "BITGOLD genesis block generator")]
struct Cli {
    /// Timestamp in milliseconds (default: current time)
    #[arg(long)]
    timestamp_ms: Option<u64>,

    /// Arbitrary miner message embedded in the coinbase
    #[arg(long, default_value = "BITGOLD Genesis Block - Post-Quantum Sound Money")]
    message: String,

    /// Miner address as 40-char hex (20 bytes). Default: burn address (all zeros)
    #[arg(long)]
    miner_address: Option<String>,

    /// Directory to write output files into
    #[arg(long, default_value = ".")]
    output_dir: PathBuf,

    /// Generate a testnet genesis block
    #[arg(long)]
    testnet: bool,

    /// Print genesis info without writing files
    #[arg(long)]
    show_only: bool,
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn parse_miner_address(hex_opt: Option<&str>) -> Result<[u8; 20]> {
    match hex_opt {
        None => Ok([0u8; 20]),
        Some(s) => {
            if s.len() != 40 {
                anyhow::bail!("--miner-address must be exactly 40 hex characters");
            }
            let bytes = hex::decode(s)?;
            let mut arr = [0u8; 20];
            arr.copy_from_slice(&bytes);
            Ok(arr)
        }
    }
}

fn fmt_timestamp_rfc3339(ts_ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ts_ms as i64)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| ts_ms.to_string())
}

// ── Genesis builder ───────────────────────────────────────────────────────────

fn build_genesis_block(
    timestamp_ms: u64,
    message: &str,
    miner_hash: [u8; 20],
    _testnet: bool,
) -> Block {
    // Coinbase transaction: height=0, full initial reward
    let coinbase = Transaction {
        version: Transaction::VERSION,
        flags: TxFlags::COINBASE,
        inputs: vec![bgd_core::transaction::TxInput::coinbase()],
        outputs: vec![bgd_core::transaction::TxOutput::new(INITIAL_BLOCK_REWARD, miner_hash)],
        lock_time: 0,
        fee: 0,
        signatures: vec![],
        coinbase_data: Some(CoinbaseData {
            height: 0,
            message: message.as_bytes().to_vec(),
        }),
    };

    // For testnet we use the same genesis difficulty (both are easy to mine)
    let difficulty_target: U256 = genesis_difficulty_target();

    // Compute merkle root from the single coinbase tx
    let tx_ids = vec![coinbase.txid()];
    let merkle_root_hash = compute_merkle_root(&tx_ids);
    let merkle_root: [u8; 32] = merkle_root_hash.0;

    let header = BlockHeader::new_pow(
        [0u8; 32],        // prev_hash (genesis has no parent)
        merkle_root,
        timestamp_ms,
        0,                // height = 0
        difficulty_target,
    );

    Block {
        header,
        transactions: vec![coinbase],
        validator_signatures: vec![],
    }
}

// ── Main ──────────────────────────────────────────────────────────────────────

fn main() -> Result<()> {
    let cli = Cli::parse();

    // Resolve timestamp
    let timestamp_ms = cli
        .timestamp_ms
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() as u64);

    // Resolve miner address
    let miner_hash = parse_miner_address(cli.miner_address.as_deref())?;
    let miner_hex = hex::encode(miner_hash);

    let network_name = if cli.testnet { "testnet" } else { "mainnet" };

    // Build the genesis block
    let block = build_genesis_block(timestamp_ms, &cli.message, miner_hash, cli.testnet);
    let block_hash = block.hash();
    let block_hash_hex = hex::encode(block_hash);
    let timestamp_str = fmt_timestamp_rfc3339(timestamp_ms);

    // Print summary
    println!("=== BITGOLD Genesis Block ===");
    println!("  {:<16} {}", "Network:", network_name);
    println!("  {:<16} {}", "Hash:", block_hash_hex);
    println!("  {:<16} {}", "Timestamp:", timestamp_str);
    println!("  {:<16} {}", "Message:", cli.message);
    println!("  {:<16} {}", "Miner:", miner_hex);
    println!(
        "  {:<16} {:.8} BGD",
        "Reward:",
        INITIAL_BLOCK_REWARD as f64 / 100_000_000.0
    );
    println!("  {:<16} {}", "Nonce:", block.header.nonce);

    if cli.show_only {
        return Ok(());
    }

    // Serialize to bincode
    let bin_bytes = bincode::serialize(&block)?;
    let json_str = serde_json::to_string_pretty(&block)?;

    // Write files
    std::fs::create_dir_all(&cli.output_dir)?;

    let bin_path = cli.output_dir.join("genesis.bin");
    let json_path = cli.output_dir.join("genesis.json");

    std::fs::write(&bin_path, &bin_bytes)?;
    std::fs::write(&json_path, json_str.as_bytes())?;

    println!("Files written:");
    println!(
        "  {:<14} ({} bytes)",
        bin_path.display(),
        bin_bytes.len()
    );
    println!(
        "  {:<14} ({} bytes)",
        json_path.display(),
        json_str.len()
    );

    Ok(())
}
