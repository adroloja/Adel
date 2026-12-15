use std::sync::Arc;

use adel_core::address::Address;
use adel_crypto::{DilithiumPublicKey, KeyPair};
use adel_pool::{config::Config, db::Db, maint, server};
use anyhow::{bail, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use tracing::info;

#[derive(Serialize, Deserialize)]
struct KeypairFile {
    public_key: String,
    secret_key: String,
}

fn load_or_create_keypair(path: &std::path::Path) -> Result<KeyPair> {
    if path.exists() {
        let kf: KeypairFile = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        let kp = KeyPair::from_bytes(&hex::decode(kf.public_key)?, &hex::decode(kf.secret_key)?)
            .map_err(|e| anyhow::anyhow!("bad keypair file: {e}"))?;
        return Ok(kp);
    }
    info!("creating a new pool keypair at {}: BACK IT UP", path.display());
    let kp = KeyPair::generate();
    let json = serde_json::to_string_pretty(&KeypairFile {
        public_key: hex::encode(&kp.public_key),
        secret_key: hex::encode(&kp.secret_key),
    })?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    std::io::Write::write_all(&mut options.open(path)?, json.as_bytes())?;
    Ok(kp)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "adel_pool=info".into()),
        )
        .init();

    let cfg = Config::parse();
    if cfg.fee_bps > 10_000 {
        bail!("--fee-bps cannot exceed 10000");
    }
    if cfg.min_diff == 0 || cfg.initial_diff == 0 || cfg.share_secs == 0 {
        bail!("--min-diff, --initial-diff and --share-secs must be positive");
    }

    let keypair = Arc::new(load_or_create_keypair(&cfg.keypair_file)?);
    let pool_hash = DilithiumPublicKey(keypair.public_key.clone()).address_hash();
    let address = if cfg.mainnet {
        Address::from_pubkey(&keypair.public_key)
    } else {
        Address::from_pubkey_testnet(&keypair.public_key)
    };
    info!("pool address: {address}");
    info!(
        network = if cfg.mainnet { "mainnet" } else { "testnet" },
        fee_bps = cfg.fee_bps,
        pplns_factor = cfg.pplns_factor,
        min_payout = cfg.min_payout,
        "adel-pool starting"
    );

    let db = Db::open(&cfg.db_path)?;
    let shared = server::Shared::new(cfg, db, pool_hash);

    tokio::spawn(server::run_jobs(shared.clone()));
    tokio::spawn(maint::run_maturity(shared.clone()));
    tokio::spawn(maint::run_payouts(shared.clone(), keypair));
    tokio::spawn(maint::run_stats(shared.clone()));
    server::run_listener(shared).await
}
