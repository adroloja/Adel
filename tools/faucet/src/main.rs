//! Adel Testnet Faucet
//! Drips a configurable amount of ADEL to any address, rate-limited per IP.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, State},
    response::IntoResponse,
    routing::{get, post},
    Json as AxumJson, Router,
};
use chrono::{DateTime, Duration, Utc};
use clap::Parser;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use tower_http::cors::CorsLayer;
use tracing::{error, info, warn};

use adel_crypto::{DilithiumPublicKey, KeyPair};
use adel_wallet::{build_tx, Utxo};
use adel_core::Hash256;

// ── CLI ───────────────────────────────────────────────────────────────────────

#[derive(Debug, Parser)]
#[command(name = "adel-faucet", about = "Adel testnet faucet")]
struct Cli {
    /// JSON-RPC URL of the Adel node
    #[arg(long, default_value = "http://127.0.0.1:8001")]
    rpc_url: String,

    /// Address to listen on; put a reverse proxy in front to expose it
    #[arg(long, default_value = "127.0.0.1")]
    bind: std::net::IpAddr,

    /// Sign for mainnet instead of testnet
    #[arg(long)]
    mainnet: bool,

    /// Port to listen on
    #[arg(long, default_value_t = 3030)]
    port: u16,

    /// Path to keypair JSON file {"public_key":"hex","secret_key":"hex"}
    #[arg(long, default_value = "./faucet_keypair.json")]
    keypair_file: PathBuf,

    /// Amount of ADEL to drip per request
    #[arg(long, default_value_t = 10)]
    drip_amount: u64,

    /// Minimum hours between drips to the same IP
    #[arg(long, default_value_t = 1)]
    rate_limit_hours: i64,

    /// Maximum total ADEL the faucet hands out per rolling 24h (all IPs together)
    #[arg(long, default_value_t = 1000)]
    daily_cap: u64,

    /// Origin allowed to call the faucet from a browser (repeatable).
    /// Without it, cross-origin browser requests are denied.
    #[arg(long = "cors-origin")]
    cors_origins: Vec<String>,
}

// ── Keypair file format ───────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct KeypairFile {
    public_key: String,
    secret_key: String,
}

// ── App state ─────────────────────────────────────────────────────────────────

struct FaucetState {
    chain_id: u32,
    pk: Vec<u8>,
    sk: Vec<u8>,
    faucet_address: [u8; 20],
    rpc_url: String,
    drip_sats: u64,
    rate_limiter: DashMap<IpAddr, DateTime<Utc>>,
    rate_limit_hours: i64,
    /// Global cap: max sats per rolling 24h window, and (window start, sats used).
    daily_cap_sats: u64,
    daily_usage: std::sync::Mutex<(DateTime<Utc>, u64)>,
}

// ── RPC helper ────────────────────────────────────────────────────────────────

async fn rpc_call<T: serde::de::DeserializeOwned>(
    url: &str,
    method: &str,
    params: serde_json::Value,
) -> anyhow::Result<T> {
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

// ── Request / response types ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct FaucetRequest {
    address: String,
}

#[derive(Debug, Serialize)]
struct FaucetResponse {
    txid: String,
    amount_adel: u64,
}

#[derive(Debug, Serialize)]
struct StatusResponse {
    status: &'static str,
    address: String,
    drip_amount_adel: u64,
}

#[derive(Debug, Serialize)]
struct ErrorResponse {
    error: String,
}

// ── UTXO entry from RPC ───────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct AddressUtxoEntry {
    txid: Hash256,
    output_idx: u32,
    amount: u64,
}

// ── Handlers ──────────────────────────────────────────────────────────────────

async fn handle_root(State(state): State<Arc<FaucetState>>) -> impl IntoResponse {
    let address_hex = hex::encode(state.faucet_address);
    AxumJson(StatusResponse {
        status: "ok",
        address: address_hex,
        drip_amount_adel: state.drip_sats / 100_000_000,
    })
}

async fn handle_health() -> impl IntoResponse {
    AxumJson(serde_json::json!({"status": "ok"}))
}

async fn handle_faucet(
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<FaucetState>>,
    AxumJson(req): AxumJson<FaucetRequest>,
) -> impl IntoResponse {
    let ip = peer_addr.ip();

    // Validate address (must be 40 hex chars = 20 bytes)
    if req.address.len() != 40 {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            AxumJson(serde_json::json!({"error": "address must be 40 hex characters (20 bytes)"})),
        );
    }
    let to_bytes: [u8; 20] = match hex::decode(&req.address) {
        Ok(b) if b.len() == 20 => b.try_into().unwrap(),
        _ => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                AxumJson(serde_json::json!({"error": "invalid hex address"})),
            );
        }
    };

    // Rate limit by source IP.  The slot is taken here, atomically, so
    // concurrent requests cannot all pass the check.
    let now = Utc::now();
    let limit = Duration::hours(state.rate_limit_hours);
    match state.rate_limiter.entry(ip) {
        dashmap::mapref::entry::Entry::Occupied(mut slot) => {
            let elapsed = now - *slot.get();
            if elapsed < limit {
                let remaining_secs = (limit - elapsed).num_seconds();
                warn!("Rate limit hit for IP {ip}; retry in {remaining_secs}s");
                return (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    AxumJson(serde_json::json!({
                        "error": format!("rate limited; try again in {remaining_secs}s")
                    })),
                );
            }
            slot.insert(now);
        }
        dashmap::mapref::entry::Entry::Vacant(slot) => {
            slot.insert(now);
        }
    }

    // Global daily cap, reserved atomically like the per-IP slot.
    {
        let mut usage = state.daily_usage.lock().unwrap();
        if now - usage.0 >= Duration::hours(24) {
            *usage = (now, 0);
        }
        if usage.1.saturating_add(state.drip_sats) > state.daily_cap_sats {
            let remaining_secs = (Duration::hours(24) - (now - usage.0)).num_seconds();
            drop(usage);
            // Give the IP slot back: this request was not served.
            state.rate_limiter.remove(&ip);
            warn!("Global daily cap reached; resets in {remaining_secs}s");
            return (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                AxumJson(serde_json::json!({
                    "error": format!("daily faucet cap reached; try again in {remaining_secs}s")
                })),
            );
        }
        usage.1 += state.drip_sats;
    }

    // Fetch faucet UTXOs
    let faucet_addr_hex = hex::encode(state.faucet_address);
    let utxo_entries: Vec<AddressUtxoEntry> = match rpc_call(
        &state.rpc_url,
        "getaddressutxos",
        serde_json::json!([faucet_addr_hex]),
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            error!("Failed to fetch UTXOs: {e}");
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                AxumJson(serde_json::json!({"error": "failed to fetch faucet UTXOs"})),
            );
        }
    };

    if utxo_entries.is_empty() {
        warn!("Faucet is empty — no UTXOs available");
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            AxumJson(serde_json::json!({"error": "faucet empty"})),
        );
    }

    // Convert to wallet UTXOs
    let utxos: Vec<Utxo> = utxo_entries
        .into_iter()
        .map(|u| Utxo {
            txid: u.txid,
            output_idx: u.output_idx as u16,
            amount: u.amount,
            pubkey_hash: state.faucet_address,
        })
        .collect();

    // Build keypair and transaction
    let keypair = match KeyPair::from_bytes(&state.pk, &state.sk) {
        Ok(kp) => kp,
        Err(e) => {
            error!("Failed to reconstruct keypair: {e}");
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                AxumJson(serde_json::json!({"error": "keypair error"})),
            );
        }
    };

    const FEE_SATS: u64 = 10_000;
    let tx = match build_tx(&keypair, to_bytes, state.drip_sats, FEE_SATS, utxos, state.chain_id) {
        Ok(t) => t,
        Err(e) => {
            error!("Failed to build transaction: {e}");
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                AxumJson(serde_json::json!({"error": format!("failed to build tx: {e}")})),
            );
        }
    };

    let txid = tx.txid();

    // Serialize and submit
    let raw_bytes = match bincode::serialize(&tx) {
        Ok(b) => b,
        Err(e) => {
            error!("Failed to serialize transaction: {e}");
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                AxumJson(serde_json::json!({"error": "serialization error"})),
            );
        }
    };
    let raw_hex = hex::encode(&raw_bytes);

    let submit_result: serde_json::Value = match rpc_call(
        &state.rpc_url,
        "sendrawtransaction",
        serde_json::json!([raw_hex]),
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            error!("Failed to submit transaction: {e}");
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                AxumJson(serde_json::json!({"error": format!("failed to submit tx: {e}")})),
            );
        }
    };

    info!(
        "Dripped {} ADEL to {} (txid: {txid})",
        state.drip_sats / 100_000_000,
        req.address,
    );

    let txid_str = submit_result
        .get("txid")
        .and_then(|v| v.as_str())
        .unwrap_or(&txid.to_string())
        .to_string();

    (
        axum::http::StatusCode::OK,
        AxumJson(serde_json::json!({
            "txid": txid_str,
            "amount_adel": state.drip_sats / 100_000_000,
        })),
    )
}

// ── Keypair loading ───────────────────────────────────────────────────────────

fn load_or_generate_keypair(path: &PathBuf) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    if path.exists() {
        let content = std::fs::read_to_string(path)?;
        let kf: KeypairFile = serde_json::from_str(&content)?;
        let pk = hex::decode(&kf.public_key)?;
        let sk = hex::decode(&kf.secret_key)?;
        info!("Loaded keypair from {}", path.display());
        Ok((pk, sk))
    } else {
        info!("Generating new keypair and saving to {}", path.display());
        let kp = KeyPair::generate();
        let kf = KeypairFile {
            public_key: hex::encode(&kp.public_key),
            secret_key: hex::encode(&kp.secret_key),
        };
        let json = serde_json::to_string_pretty(&kf)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        std::io::Write::write_all(&mut options.open(path)?, json.as_bytes())?;
        Ok((kp.public_key.clone(), kp.secret_key.clone()))
    }
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "adel_faucet=info,tower_http=info".into()),
        )
        .init();

    let cli = Cli::parse();

    // Load or generate keypair
    let (pk, sk) = load_or_generate_keypair(&cli.keypair_file)?;

    // Compute faucet address
    let faucet_address = DilithiumPublicKey(pk.clone()).address_hash();
    let faucet_addr_hex = hex::encode(faucet_address);
    info!("Faucet address: {faucet_addr_hex}");

    let drip_sats = cli.drip_amount * 100_000_000; // ADEL → satoshis

    let state = Arc::new(FaucetState {
        chain_id: if cli.mainnet {
            adel_core::params::CHAIN_ID_MAINNET
        } else {
            adel_core::params::CHAIN_ID_TESTNET
        },
        pk,
        sk,
        faucet_address,
        rpc_url: cli.rpc_url.clone(),
        drip_sats,
        rate_limiter: DashMap::new(),
        rate_limit_hours: cli.rate_limit_hours,
        daily_cap_sats: cli.daily_cap.saturating_mul(100_000_000),
        daily_usage: std::sync::Mutex::new((Utc::now(), 0)),
    });

    let origins: Vec<axum::http::HeaderValue> = cli
        .cors_origins
        .iter()
        .map(|o| o.parse())
        .collect::<Result<_, _>>()
        .map_err(|e| anyhow::anyhow!("invalid --cors-origin: {e}"))?;
    let cors = CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([axum::http::Method::GET, axum::http::Method::POST])
        .allow_headers([axum::http::header::CONTENT_TYPE]);

    let app = Router::new()
        .route("/", get(handle_root))
        .route("/faucet", post(handle_faucet))
        .route("/health", get(handle_health))
        .layer(cors)
        .with_state(state)
        .into_make_service_with_connect_info::<SocketAddr>();

    let bind_addr = SocketAddr::new(cli.bind, cli.port);
    info!("Adel Faucet listening on http://{bind_addr}");
    info!("  RPC URL:       {}", cli.rpc_url);
    info!("  Drip amount:   {} ADEL ({drip_sats} sats)", cli.drip_amount);
    info!("  Rate limit:    {}h per IP", cli.rate_limit_hours);
    info!("  Daily cap:     {} ADEL total", cli.daily_cap);

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
