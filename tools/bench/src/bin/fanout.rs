//! Fills the mempool with many independent transactions to build a large block.
//!
//! Two steps, run with the same keypair:
//!
//! 1. `split`: spends the largest UTXO into `--outputs` equal outputs to self.
//!    Mine a block so they confirm.
//! 2. `spend`: for every UTXO of at most `--max-amount` satoshis, sends one
//!    transaction (one input, one output to self). Each carries a full ML-DSA
//!    witness (~5.4 KB), so 150 of them make a block of about 800 KB.
//!
//! Testnet tool: it signs for testnet unless `--mainnet` is given.

use std::path::PathBuf;
use std::time::Duration;

use adel_core::Hash256;
use adel_crypto::{DilithiumPublicKey, KeyPair};
use adel_wallet::{build_multi_tx, Utxo};
use anyhow::{bail, Result};
use clap::{Parser, ValueEnum};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::task::JoinSet;

#[derive(Clone, ValueEnum)]
enum Step {
    Split,
    Spend,
}

#[derive(Parser)]
struct Cli {
    #[arg(long, default_value = "http://127.0.0.1:8332")]
    rpc_url: String,
    #[arg(long)]
    keypair_file: PathBuf,
    #[arg(long, value_enum)]
    step: Step,
    /// split: number of outputs
    #[arg(long, default_value_t = 150)]
    outputs: usize,
    /// spend: only spend UTXOs of at most this many satoshis
    #[arg(long, default_value_t = 20_000_000)]
    max_amount: u64,
    /// spend: at most this many transactions
    #[arg(long, default_value_t = 1000)]
    limit: usize,
    #[arg(long, default_value_t = 20_000)]
    fee: u64,
    #[arg(long)]
    mainnet: bool,
}

#[derive(Deserialize)]
struct KeypairFile {
    public_key: String,
    secret_key: String,
}

#[derive(Deserialize)]
struct Entry {
    txid: Hash256,
    output_idx: u32,
    amount: u64,
}

async fn rpc(client: &reqwest::Client, url: &str, method: &str, params: Value) -> Result<Value> {
    let mut req = client.post(url);
    if let Ok(t) = std::env::var("ADEL_RPC_TOKEN") {
        req = req.bearer_auth(t);
    }
    let resp: Value = req
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
        .send()
        .await?
        .json()
        .await?;
    if let Some(e) = resp.get("error").filter(|e| !e.is_null()) {
        bail!("{method}: {e}");
    }
    Ok(resp["result"].clone())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let kf: KeypairFile = serde_json::from_str(&std::fs::read_to_string(&cli.keypair_file)?)?;
    let kp = KeyPair::from_bytes(&hex::decode(kf.public_key)?, &hex::decode(kf.secret_key)?)?;
    let me = DilithiumPublicKey(kp.public_key.clone()).address_hash();
    let chain_id = if cli.mainnet { adel_core::params::CHAIN_ID_MAINNET } else { adel_core::params::CHAIN_ID_TESTNET };

    let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?;
    let entries: Vec<Entry> =
        serde_json::from_value(rpc(&client, &cli.rpc_url, "getaddressutxos", json!([hex::encode(me)])).await?)?;
    let utxos: Vec<Utxo> = entries
        .into_iter()
        .map(|u| Utxo { txid: u.txid, output_idx: u.output_idx as u16, amount: u.amount, pubkey_hash: me })
        .collect();
    println!("{} spendable UTXOs for {}", utxos.len(), hex::encode(me));

    match cli.step {
        Step::Split => {
            let Some(big) = utxos.iter().max_by_key(|u| u.amount).cloned() else { bail!("no UTXOs") };
            let each = (big.amount - cli.fee) / cli.outputs as u64;
            let recipients = vec![(me, each); cli.outputs];
            let tx = build_multi_tx(&kp, &recipients, cli.fee, vec![big.clone()], chain_id)?;
            println!("split {} sat into {} outputs of {each} sat (tx {} bytes)", big.amount, cli.outputs, tx.approx_size());
            let r = rpc(&client, &cli.rpc_url, "sendrawtransaction", json!([hex::encode(bincode::serialize(&tx)?)])).await?;
            println!("accepted: {r}");
        }
        Step::Spend => {
            let picks: Vec<Utxo> = utxos.into_iter().filter(|u| u.amount <= cli.max_amount && u.amount > cli.fee * 2).take(cli.limit).collect();
            println!("spending {} UTXOs, one transaction each", picks.len());
            let (mut ok, mut failed) = (0usize, 0usize);
            let mut set = JoinSet::new();
            for u in picks {
                // Sign here (CPU), submit in the background.
                let tx = build_multi_tx(&kp, &[(me, u.amount - cli.fee)], cli.fee, vec![u], chain_id)?;
                let (client, url) = (client.clone(), cli.rpc_url.clone());
                set.spawn(async move {
                    rpc(&client, &url, "sendrawtransaction", json!([hex::encode(bincode::serialize(&tx).unwrap())])).await
                });
                if set.len() >= 16 {
                    if let Some(r) = set.join_next().await {
                        match r? { Ok(_) => ok += 1, Err(e) => { failed += 1; eprintln!("rejected: {e}") } }
                    }
                }
            }
            while let Some(r) = set.join_next().await {
                match r? { Ok(_) => ok += 1, Err(e) => { failed += 1; eprintln!("rejected: {e}") } }
            }
            println!("submitted: {ok} accepted, {failed} rejected");
        }
    }
    Ok(())
}
