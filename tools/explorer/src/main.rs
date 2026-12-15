//! Adel CLI blockchain explorer

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde::de::DeserializeOwned;

use adel_core::transaction::Transaction;
use adel_rpc::types::{
    BalanceInfo, BlockInfo, ChainInfo, MempoolInfoRpc, TxHistoryEntry, WorkTemplate,
};

// ── CLI ───────────────────────────────────────────────────────────────────────

#[derive(Debug, Parser)]
#[command(name = "adel-explorer", about = "Adel CLI blockchain explorer")]
struct Cli {
    /// JSON-RPC URL of the Adel node
    #[arg(long, global = true, default_value = "http://127.0.0.1:8332")]
    rpc_url: String,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show information about a block (by height or hash)
    Block {
        /// Block height (integer) or block hash (hex)
        height_or_hash: String,
    },
    /// Decode and display a transaction
    Tx {
        /// Transaction hash (64 hex chars)
        txhash: String,
    },
    /// Show address balance and transaction history
    Address {
        /// Address (40 hex chars)
        addr: String,
    },
    /// Show mempool statistics and pending transactions
    Mempool,
    /// Show chain summary
    Chain,
}

// ── RPC helper ────────────────────────────────────────────────────────────────

async fn rpc_call<T: DeserializeOwned>(
    url: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<T> {
    let client = reqwest::Client::new();
    let mut request = client.post(url);
    if let Ok(token) = std::env::var("ADEL_RPC_TOKEN") {
        request = request.bearer_auth(token);
    }
    let resp = request
        .json(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        }))
        .send()
        .await?;
    let json: serde_json::Value = resp.json().await?;
    if let Some(err) = json.get("error") {
        anyhow::bail!("RPC error: {err}");
    }
    Ok(serde_json::from_value(json["result"].clone())?)
}

// ── Formatting helpers ────────────────────────────────────────────────────────

fn fmt_timestamp(ts: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ts as i64)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| ts.to_string())
}

fn fmt_adel(sats: u64) -> String {
    let whole = sats / 100_000_000;
    let frac = sats % 100_000_000;
    format!("{whole}.{frac:08}")
}

fn fmt_adel_signed(sats: i64) -> String {
    let sign = if sats >= 0 { "+" } else { "-" };
    let abs = sats.unsigned_abs();
    format!("{sign}{}", fmt_adel(abs))
}

fn truncate_hex(s: &str, chars: usize) -> String {
    if s.len() <= chars {
        s.to_string()
    } else {
        format!("{}…", &s[..chars])
    }
}

fn print_separator(width: usize) {
    println!("{}", "-".repeat(width));
}

// ── Command handlers ──────────────────────────────────────────────────────────

async fn cmd_chain(rpc_url: &str) -> Result<()> {
    let info: ChainInfo = rpc_call(rpc_url, "getchaininfo", serde_json::json!([])).await?;

    println!("=== Chain Info ===");
    println!("  {:<20} {}", "Network:", info.chain);
    println!("  {:<20} {}", "Height:", info.blocks);
    println!("  {:<20} {}", "Best block:", info.best_block_hash);
    println!("  {:<20} {}", "Phase:", info.phase);
    println!("  {:<20} {}", "Difficulty:", info.difficulty);
    println!("  {:<20} {}", "Median time:", fmt_timestamp(info.median_time));
    println!("  {:<20} {}", "Chain work:", info.chain_work);
    Ok(())
}

async fn cmd_block(rpc_url: &str, height_or_hash: &str) -> Result<()> {
    let param = if height_or_hash.len() == 64 {
        // looks like a hash
        serde_json::json!([height_or_hash])
    } else {
        let height: u64 = height_or_hash
            .parse()
            .map_err(|_| anyhow::anyhow!("Expected a block height (integer) or 64-char hash"))?;
        serde_json::json!([height])
    };

    let block: BlockInfo = rpc_call(rpc_url, "getblock", param).await?;

    println!("=== Block #{} ===", block.height);
    print_separator(60);
    println!("  {:<20} {}", "Hash:", block.hash);
    println!("  {:<20} {}", "Height:", block.height);
    println!("  {:<20} {}", "Timestamp:", fmt_timestamp(block.timestamp));
    println!("  {:<20} {}", "Transactions:", block.tx_count);
    println!("  {:<20} {:.3} KB", "Size:", block.size as f64 / 1024.0);
    println!("  {:<20} {}", "Miner:", block.miner);
    println!("  {:<20} {}", "Prev hash:", block.prev_hash);
    println!("  {:<20} {}", "Merkle root:", block.merkle_root);
    println!("  {:<20} {}", "Confirmations:", block.confirmations);
    Ok(())
}

async fn cmd_tx(rpc_url: &str, txhash: &str) -> Result<()> {
    let hex_str: String = rpc_call(rpc_url, "getrawtransaction", serde_json::json!([txhash])).await?;

    let raw = hex::decode(&hex_str)?;
    let tx: Transaction = bincode::deserialize(&raw)?;

    let txid = tx.txid();
    let size_bytes = tx.approx_size();

    println!("=== Transaction ===");
    print_separator(60);
    println!("  {:<20} {}", "TxID:", txid);
    println!("  {:<20} {}", "Version:", tx.version);
    println!("  {:<20} {}", "Inputs:", tx.inputs.len());
    println!("  {:<20} {}", "Outputs:", tx.outputs.len());
    println!("  {:<20} {} ADEL", "Fee:", fmt_adel(tx.fee));
    println!("  {:<20} {} ADEL", "Fee burned:", fmt_adel(tx.fee_burned()));
    println!("  {:<20} {:.3} KB", "Size:", size_bytes as f64 / 1024.0);

    // Inputs table
    println!();
    println!("  Inputs:");
    println!("  {:<4} {:<18} {:<6}", "#", "PREV TXID", "IDX");
    print_separator(40);
    for (i, inp) in tx.inputs.iter().enumerate() {
        let prev_hex = inp.prev_tx_hash.to_string();
        println!(
            "  {:<4} {:<18} {:<6}",
            i,
            truncate_hex(&prev_hex, 16),
            inp.prev_output_idx,
        );
    }

    // Outputs table
    println!();
    println!("  Outputs:");
    println!("  {:<4} {:<42} {}", "#", "RECIPIENT", "AMOUNT (ADEL)");
    print_separator(60);
    for (i, out) in tx.outputs.iter().enumerate() {
        let recipient_hex = hex::encode(out.recipient_hash);
        println!(
            "  {:<4} {:<42} {}",
            i,
            recipient_hex,
            fmt_adel(out.amount),
        );
    }

    Ok(())
}

async fn cmd_address(rpc_url: &str, addr: &str) -> Result<()> {
    if addr.len() != 40 {
        anyhow::bail!("Address must be 40 hex characters (20 bytes)");
    }

    let balance: BalanceInfo =
        rpc_call(rpc_url, "getaddressbalance", serde_json::json!([addr])).await?;
    let history: Vec<TxHistoryEntry> =
        rpc_call(rpc_url, "getaddresstxs", serde_json::json!([addr, 20])).await?;

    println!("=== Address {} ===", addr);
    print_separator(60);
    println!("  {:<26} {} ADEL", "Confirmed balance:", fmt_adel(balance.confirmed));
    println!("  {:<26} {} ADEL", "Unconfirmed balance:", fmt_adel(balance.unconfirmed));

    if history.is_empty() {
        println!();
        println!("  No transaction history.");
        return Ok(());
    }

    println!();
    println!("  Transaction History (last {}):", history.len());
    println!("  {:<8} {:<20} {}", "HEIGHT", "TXID", "AMOUNT DELTA (ADEL)");
    print_separator(60);
    for entry in &history {
        let txid_str = entry.txid.to_string();
        println!(
            "  {:<8} {:<20} {}",
            entry.block_height,
            truncate_hex(&txid_str, 18),
            fmt_adel_signed(entry.amount_delta),
        );
    }

    Ok(())
}

async fn cmd_mempool(rpc_url: &str) -> Result<()> {
    let info: MempoolInfoRpc =
        rpc_call(rpc_url, "getmempoolinfo", serde_json::json!([])).await?;
    let template: WorkTemplate = rpc_call(
        rpc_url,
        "getworktemplate",
        serde_json::json!(["", ""]),
    )
    .await?;

    println!("=== Mempool ===");
    print_separator(50);
    println!("  {:<26} {}", "Transactions:", info.tx_count);
    println!("  {:<26} {:.2} KB", "Total size:", info.total_bytes as f64 / 1024.0);
    println!("  {:<26} {} sat/byte", "Min fee rate:", info.min_fee_rate);

    let show_count = template.transactions.len().min(10);
    if show_count == 0 {
        println!();
        println!("  No transactions in template.");
        return Ok(());
    }

    println!();
    println!("  Next Block Transactions (showing {show_count}):");
    println!("  {:<4} {:<20} {:<12} {}", "#", "TXID", "FEE (sat)", "SIZE (B)");
    print_separator(56);

    for (i, raw_hex) in template.transactions.iter().take(10).enumerate() {
        let decode_result: Result<Transaction> = (|| {
            let raw = hex::decode(raw_hex)?;
            let tx: Transaction = bincode::deserialize(&raw)?;
            Ok(tx)
        })();
        match decode_result {
            Ok(tx) => {
                let txid_str = tx.txid().to_string();
                println!(
                    "  {:<4} {:<20} {:<12} {}",
                    i,
                    truncate_hex(&txid_str, 18),
                    tx.fee,
                    tx.approx_size(),
                );
            }
            Err(_) => {
                println!("  {i:<4} (decode error)");
            }
        }
    }

    Ok(())
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match &cli.command {
        Commands::Chain => cmd_chain(&cli.rpc_url).await?,
        Commands::Block { height_or_hash } => cmd_block(&cli.rpc_url, height_or_hash).await?,
        Commands::Tx { txhash } => cmd_tx(&cli.rpc_url, txhash).await?,
        Commands::Address { addr } => cmd_address(&cli.rpc_url, addr).await?,
        Commands::Mempool => cmd_mempool(&cli.rpc_url).await?,
    }

    Ok(())
}
