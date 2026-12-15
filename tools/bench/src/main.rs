//! Adel transaction throughput benchmark.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use adel_core::Hash256;
use adel_crypto::{DilithiumPublicKey, KeyPair};
use adel_wallet::{build_tx, Utxo};

// ── CLI ───────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, ValueEnum)]
enum BenchMode {
    /// Generate and submit synthetic transactions (UTXOs will fail UTXO check)
    Synthetic,
    /// Use real UTXOs from the node — requires --keypair-file
    Real,
}

#[derive(Debug, Parser)]
#[command(name = "adel-bench", about = "Adel transaction throughput benchmark")]
struct Cli {
    /// JSON-RPC URL of the Adel node
    #[arg(long, default_value = "http://127.0.0.1:8332")]
    rpc_url: String,

    /// Number of transactions to submit
    #[arg(long, default_value_t = 1000)]
    count: usize,

    /// Number of concurrent submissions
    #[arg(long, default_value_t = 10)]
    concurrent: usize,

    /// CSV output file path
    #[arg(long, default_value = "bench_results.csv")]
    output: PathBuf,

    /// Benchmark mode
    #[arg(long, value_enum, default_value_t = BenchMode::Synthetic)]
    mode: BenchMode,

    /// Sign for mainnet instead of testnet
    #[arg(long)]
    mainnet: bool,

    /// Path to keypair JSON file (required for real mode)
    #[arg(long)]
    keypair_file: Option<PathBuf>,
}

// ── Keypair file format ───────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct KeypairFile {
    public_key: String,
    secret_key: String,
}

// ── Result record ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct TxRecord {
    seq_num: usize,
    timestamp_ms: i64,
    latency_ms: u64,
    accepted: bool,
    error: String,
}

// ── RPC helper ────────────────────────────────────────────────────────────────

async fn rpc_call<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<T> {
    let resp = client
        .post(url)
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

// ── Deterministic fake txid from sequence number ──────────────────────────────

fn fake_txid(seq: usize) -> Hash256 {
    let mut txid = [0u8; 32];
    txid[0..8].copy_from_slice(&(seq as u64).to_le_bytes());
    // mix the upper bytes with a simple transform to avoid all-zero collisions
    txid[8..16].copy_from_slice(&(seq as u64 ^ 0xDEAD_BEEF_CAFE_1234u64).to_le_bytes());
    Hash256(txid)
}

// ── Synthetic benchmark ───────────────────────────────────────────────────────

async fn run_synthetic(
    chain_id: u32,
    rpc_url: String,
    count: usize,
    concurrent: usize,
) -> Result<Vec<TxRecord>> {
    let keypair = KeyPair::generate();
    let sender_hash = DilithiumPublicKey(keypair.public_key.clone()).address_hash();
    // Deterministic recipient: all 0xAB bytes
    let to: [u8; 20] = [0xABu8; 20];

    let client = Arc::new(reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?);
    let keypair = Arc::new(keypair);
    let sender_hash = Arc::new(sender_hash);

    let mut records: Vec<TxRecord> = Vec::with_capacity(count);
    let mut seq = 0usize;

    while seq < count {
        let batch_size = concurrent.min(count - seq);
        let mut set: JoinSet<TxRecord> = JoinSet::new();

        for i in 0..batch_size {
            let seq_num = seq + i;
            let client = Arc::clone(&client);
            let rpc_url = rpc_url.clone();
            let keypair = Arc::clone(&keypair);
            let sender_hash = *sender_hash;
            let to = to;

            set.spawn(async move {
                let timestamp_ms = chrono::Utc::now().timestamp_millis();
                let start = Instant::now();

                // Build tx with a fake UTXO
                let fake_utxo = Utxo {
                    txid: fake_txid(seq_num),
                    output_idx: 0,
                    amount: 1_000_000_000,
                    pubkey_hash: sender_hash,
                };

                let build_result =
                    build_tx(&keypair, to, 100_000_000, 10_000, vec![fake_utxo], chain_id);

                let (accepted, error) = match build_result {
                    Err(e) => (false, format!("build error: {e}")),
                    Ok(tx) => {
                        let raw = match bincode::serialize(&tx) {
                            Ok(b) => b,
                            Err(e) => {
                                let latency_ms = start.elapsed().as_millis() as u64;
                                return TxRecord {
                                    seq_num,
                                    timestamp_ms,
                                    latency_ms,
                                    accepted: false,
                                    error: format!("serialize error: {e}"),
                                };
                            }
                        };
                        let raw_hex = hex::encode(&raw);
                        match rpc_call::<serde_json::Value>(
                            &client,
                            &rpc_url,
                            "sendrawtransaction",
                            serde_json::json!([raw_hex]),
                        )
                        .await
                        {
                            Ok(_) => (true, String::new()),
                            Err(e) => (false, e.to_string()),
                        }
                    }
                };

                let latency_ms = start.elapsed().as_millis() as u64;
                TxRecord { seq_num, timestamp_ms, latency_ms, accepted, error }
            });
        }

        while let Some(res) = set.join_next().await {
            match res {
                Ok(record) => records.push(record),
                Err(e) => records.push(TxRecord {
                    seq_num: seq,
                    timestamp_ms: chrono::Utc::now().timestamp_millis(),
                    latency_ms: 0,
                    accepted: false,
                    error: format!("task panic: {e}"),
                }),
            }
        }

        seq += batch_size;
    }

    Ok(records)
}

// ── Real benchmark ────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct AddressUtxoEntry {
    txid: Hash256,
    output_idx: u32,
    amount: u64,
}

async fn run_real(chain_id: u32, rpc_url: String, keypair_path: PathBuf) -> Result<Vec<TxRecord>> {
    let content = std::fs::read_to_string(&keypair_path)?;
    let kf: KeypairFile = serde_json::from_str(&content)?;
    let pk = hex::decode(&kf.public_key)?;
    let sk = hex::decode(&kf.secret_key)?;
    let keypair = KeyPair::from_bytes(&pk, &sk)?;

    let sender_hash = DilithiumPublicKey(keypair.public_key.clone()).address_hash();
    let addr_hex = hex::encode(sender_hash);

    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;

    // Fetch UTXOs
    let utxo_entries: Vec<AddressUtxoEntry> =
        rpc_call(&client, &rpc_url, "getaddressutxos", serde_json::json!([addr_hex])).await?;

    if utxo_entries.is_empty() {
        anyhow::bail!("No UTXOs found for address {addr_hex}");
    }

    println!("Found {} UTXOs for {addr_hex}", utxo_entries.len());

    let mut utxos: Vec<Utxo> = utxo_entries
        .into_iter()
        .map(|u| Utxo {
            txid: u.txid,
            output_idx: u.output_idx as u16,
            amount: u.amount,
            pubkey_hash: sender_hash,
        })
        .collect();

    let mut records: Vec<TxRecord> = Vec::new();
    let mut seq_num = 0usize;
    const FEE_SATS: u64 = 10_000;
    const SEND_SATS: u64 = 100_000;

    loop {
        let total_avail: u64 = utxos.iter().map(|u| u.amount).sum();
        if total_avail < SEND_SATS + FEE_SATS {
            println!("Insufficient funds remaining; stopping after {seq_num} transactions.");
            break;
        }

        let timestamp_ms = chrono::Utc::now().timestamp_millis();
        let start = Instant::now();

        let tx = build_tx(&keypair, sender_hash, SEND_SATS, FEE_SATS, utxos.clone(), chain_id)?;
        let txid = tx.txid();

        let raw = bincode::serialize(&tx)?;
        let raw_hex = hex::encode(&raw);
        let (accepted, error) = match rpc_call::<serde_json::Value>(
            &client,
            &rpc_url,
            "sendrawtransaction",
            serde_json::json!([raw_hex]),
        )
        .await
        {
            Ok(_) => (true, String::new()),
            Err(e) => (false, e.to_string()),
        };

        let latency_ms = start.elapsed().as_millis() as u64;

        records.push(TxRecord {
            seq_num,
            timestamp_ms,
            latency_ms,
            accepted,
            error: error.clone(),
        });

        if accepted {
            // Wait for tx to appear in mempool before sending next
            let txid_hex = txid.to_string();
            let mut found = false;
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let mempool: serde_json::Value = rpc_call(
                    &client,
                    &rpc_url,
                    "getmempool",
                    serde_json::json!([]),
                )
                .await
                .unwrap_or(serde_json::Value::Array(vec![]));

                if let Some(arr) = mempool.as_array() {
                    if arr.iter().any(|v| v.as_str() == Some(&txid_hex)) {
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                println!("  Warning: tx {txid_hex} not seen in mempool after 10s");
            }

            // Build next UTXO set from change output (last output = change)
            if let Some(change_out) = tx.outputs.last() {
                let new_utxo = Utxo {
                    txid,
                    output_idx: (tx.outputs.len() - 1) as u16,
                    amount: change_out.amount,
                    pubkey_hash: sender_hash,
                };
                utxos = vec![new_utxo];
            } else {
                break;
            }
        } else {
            eprintln!("  tx rejected: {error}");
            break;
        }

        seq_num += 1;
    }

    Ok(records)
}

// ── Statistics ────────────────────────────────────────────────────────────────

fn percentile(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * pct / 100.0).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn print_summary(records: &[TxRecord], elapsed: Duration) {
    let total = records.len();
    let accepted = records.iter().filter(|r| r.accepted).count();
    let errors = total - accepted;
    let elapsed_secs = elapsed.as_secs_f64();
    let tps = total as f64 / elapsed_secs.max(0.001);

    let avg_latency = if total > 0 {
        records.iter().map(|r| r.latency_ms).sum::<u64>() as f64 / total as f64
    } else {
        0.0
    };

    let mut latencies: Vec<u64> = records.iter().map(|r| r.latency_ms).collect();
    latencies.sort_unstable();
    let p50 = percentile(&latencies, 50.0);
    let p95 = percentile(&latencies, 95.0);
    let p99 = percentile(&latencies, 99.0);

    println!();
    println!("=== Benchmark Results ===");
    println!("  {:<20} {}", "Total txs:", total);
    println!("  {:<20} {:.1}s", "Elapsed:", elapsed_secs);
    println!("  {:<20} {:.1}", "TPS:", tps);
    println!("  {:<20} {:.1}ms", "Avg latency:", avg_latency);
    println!("  {:<20} {}ms", "P50 latency:", p50);
    println!("  {:<20} {}ms", "P95 latency:", p95);
    println!("  {:<20} {}ms", "P99 latency:", p99);
    println!("  {:<20} {}", "Accepted:", accepted);
    println!("  {:<20} {}", "Errors:", errors);
}

fn write_csv(records: &[TxRecord], path: &PathBuf) -> Result<()> {
    let mut wtr = csv::Writer::from_path(path)?;
    wtr.write_record(["seq_num", "timestamp_ms", "latency_ms", "accepted", "error"])?;
    for r in records {
        wtr.write_record([
            r.seq_num.to_string(),
            r.timestamp_ms.to_string(),
            r.latency_ms.to_string(),
            r.accepted.to_string(),
            r.error.clone(),
        ])?;
    }
    wtr.flush()?;
    Ok(())
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    println!("Adel Transaction Benchmark");
    println!("  Mode:       {:?}", cli.mode);
    println!("  RPC URL:    {}", cli.rpc_url);
    println!("  Count:      {}", cli.count);
    println!("  Concurrent: {}", cli.concurrent);
    println!("  Output:     {}", cli.output.display());
    println!();

    let start = Instant::now();
    let chain_id = if cli.mainnet {
        adel_core::params::CHAIN_ID_MAINNET
    } else {
        adel_core::params::CHAIN_ID_TESTNET
    };

    let records = match cli.mode {
        BenchMode::Synthetic => {
            println!("Running synthetic benchmark ({} txs, {} concurrent)...", cli.count, cli.concurrent);
            run_synthetic(chain_id, cli.rpc_url.clone(), cli.count, cli.concurrent).await?
        }
        BenchMode::Real => {
            let path = cli.keypair_file.as_ref().ok_or_else(|| {
                anyhow::anyhow!("--keypair-file is required for real mode")
            })?;
            println!("Running real benchmark...");
            run_real(chain_id, cli.rpc_url.clone(), path.clone()).await?
        }
    };

    let elapsed = start.elapsed();

    print_summary(&records, elapsed);

    write_csv(&records, &cli.output)?;
    println!();
    println!("Results written to: {}", cli.output.display());

    Ok(())
}
