//! ADEL Wallet: desktop light wallet.
//!
//! Keys are derived from 24 recovery words and live only in this process while
//! unlocked; on disk the words are encrypted with the user's password
//! (Argon2id + AES-256-GCM). Transactions are signed here and only the signed
//! transaction is sent to the node.

mod logic;
mod rpc;

use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::{Duration, Instant}};

use adel_core::{transaction::Transaction, Hash256};
use adel_wallet::{build_tx, seed, Mnemonic, Utxo};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{Manager, State};
use zeroize::Zeroize;

use logic::*;
use rpc::{validate_url, Rpc, DEFAULT_RPC_URL};

const KEY_INDEX: u32 = 0;
/// Inputs we have just spent stay hidden until the node confirms the spend.
const SPENT_HIDE: Duration = Duration::from_secs(30 * 60);

struct App {
    dir: PathBuf,
    rpc: Rpc,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    unlocked: Option<Mnemonic>,
    /// New wallet whose words were shown but not yet saved.
    pending: Option<Mnemonic>,
    spent: HashMap<(String, u32), Instant>,
}

#[derive(Serialize, Deserialize)]
struct Settings {
    rpc_url: String,
}

impl App {
    fn seed_path(&self) -> PathBuf { self.dir.join("wallet-seed.json") }
    fn settings_path(&self) -> PathBuf { self.dir.join("settings.json") }

    fn rpc_url(&self) -> String {
        std::fs::read(self.settings_path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .map(|s| s.rpc_url)
            .filter(|u| validate_url(u).is_ok())
            .unwrap_or_else(|| DEFAULT_RPC_URL.to_string())
    }

    fn address(&self) -> Result<(String, [u8; 20]), String> {
        let g = self.inner.lock().unwrap();
        let m = g.unlocked.as_ref().ok_or("The wallet is locked")?;
        let a = seed::derive_address(m, KEY_INDEX, true);
        Ok((a.to_bech32(), a.hash))
    }
}

// ── Wallet lifecycle ──────────────────────────────────────────────────────────

#[derive(Serialize)]
struct WalletState { exists: bool, unlocked: bool, rpc_url: String, version: &'static str }

#[tauri::command]
fn wallet_state(app: State<App>) -> WalletState {
    WalletState {
        exists: app.seed_path().exists(),
        unlocked: app.inner.lock().unwrap().unlocked.is_some(),
        rpc_url: app.rpc_url(),
        version: env!("CARGO_PKG_VERSION"),
    }
}

/// Generate recovery words. Nothing is saved until [`create_confirm`].
#[tauri::command]
fn create_start(app: State<App>) -> Result<Vec<String>, String> {
    if app.seed_path().exists() {
        return Err("A wallet already exists on this computer".into());
    }
    let m = Mnemonic::generate();
    let words = m.to_phrase().split(' ').map(str::to_string).collect();
    app.inner.lock().unwrap().pending = Some(m);
    Ok(words)
}

/// Save the pending wallet, encrypted with `password`, and unlock it.
#[tauri::command]
fn create_confirm(app: State<App>, mut password: String) -> Result<(), String> {
    let r = (|| {
        let mut g = app.inner.lock().unwrap();
        let m = g.pending.take().ok_or("Start the wallet creation again")?;
        seed::save(&app.seed_path(), &m, &password).map_err(|e| e.to_string())?;
        g.unlocked = Some(m);
        Ok(())
    })();
    password.zeroize();
    r
}

#[tauri::command]
fn restore_wallet(app: State<App>, mut phrase: String, mut password: String) -> Result<(), String> {
    let r = (|| {
        if app.seed_path().exists() {
            return Err("A wallet already exists on this computer. Delete it first to restore another.".to_string());
        }
        let m = Mnemonic::from_phrase(&phrase.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
            .map_err(|_| "The recovery words are not valid. Check the 24 words and their order.".to_string())?;
        seed::save(&app.seed_path(), &m, &password).map_err(|e| e.to_string())?;
        app.inner.lock().unwrap().unlocked = Some(m);
        Ok(())
    })();
    phrase.zeroize();
    password.zeroize();
    r
}

#[tauri::command]
async fn unlock(app: State<'_, App>, mut password: String) -> Result<(), String> {
    let path = app.seed_path();
    let pw = password.clone();
    password.zeroize();
    // Argon2 is deliberately slow: keep it off the UI thread.
    let m = tokio::task::spawn_blocking(move || {
        let r = seed::load(&path, &pw);
        let mut pw = pw;
        pw.zeroize();
        r
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    app.inner.lock().unwrap().unlocked = Some(m);
    Ok(())
}

#[tauri::command]
fn lock(app: State<App>) {
    let mut g = app.inner.lock().unwrap();
    g.unlocked = None;
    g.pending = None;
}

/// Show the recovery words again (password required).
#[tauri::command]
async fn reveal_phrase(app: State<'_, App>, password: String) -> Result<Vec<String>, String> {
    let path = app.seed_path();
    let m = tokio::task::spawn_blocking(move || seed::load(&path, &password))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(m.to_phrase().split(' ').map(str::to_string).collect())
}

/// Forget the wallet on this computer (funds stay on the network; the words restore them).
#[tauri::command]
async fn delete_wallet(app: State<'_, App>, password: String) -> Result<(), String> {
    let path = app.seed_path();
    let p2 = path.clone();
    tokio::task::spawn_blocking(move || seed::load(&p2, &password))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    let mut g = app.inner.lock().unwrap();
    g.unlocked = None;
    g.spent.clear();
    Ok(())
}

#[tauri::command]
fn set_rpc_url(app: State<App>, url: String) -> Result<String, String> {
    let url = url.trim().to_string();
    let url = if url.is_empty() { DEFAULT_RPC_URL.to_string() } else { url };
    validate_url(&url)?;
    let s = serde_json::to_vec(&Settings { rpc_url: url.clone() }).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&app.dir).map_err(|e| e.to_string())?;
    std::fs::write(app.settings_path(), s).map_err(|e| e.to_string())?;
    Ok(url)
}

// ── Reading the chain ─────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Balance { confirmed: u64 }
#[derive(Deserialize)]
struct UtxoEntry { txid: Hash256, output_idx: u32, amount: u64 }
#[derive(Deserialize)]
struct ChainInfo { blocks: u64 }
#[derive(Deserialize)]
struct MempoolInfo { min_fee_rate: u64 }
#[derive(Deserialize)]
struct HistoryEntry { txid: Hash256, block_height: u64, amount_delta: i64 }

#[derive(Serialize)]
struct Overview {
    address: String,
    total: String,
    spendable: String,
    locked: String,
    height: u64,
    network: &'static str,
}

#[tauri::command]
async fn overview(app: State<'_, App>) -> Result<Overview, String> {
    let (addr, hash) = app.address()?;
    let url = app.rpc_url();
    let h = hex::encode(hash);
    let rpc = app.rpc.clone();
    let (bal, utxos, info) = tokio::try_join!(
        rpc.call::<Balance>(&url, "getaddressbalance", json!([h])),
        rpc.call::<Vec<UtxoEntry>>(&url, "getaddressutxos", json!([h])),
        rpc.call::<ChainInfo>(&url, "getchaininfo", json!([])),
    )?;
    let hidden = hidden_inputs(&app);
    let spendable: u64 = utxos
        .iter()
        .filter(|u| !hidden.contains(&(u.txid.to_string(), u.output_idx)))
        .map(|u| u.amount)
        .sum();
    Ok(Overview {
        address: addr,
        total: format_adel(bal.confirmed),
        spendable: format_adel(spendable),
        locked: format_adel(bal.confirmed.saturating_sub(spendable)),
        height: info.blocks,
        network: "testnet",
    })
}

fn hidden_inputs(app: &App) -> Vec<(String, u32)> {
    let mut g = app.inner.lock().unwrap();
    g.spent.retain(|_, t| t.elapsed() < SPENT_HIDE);
    g.spent.keys().cloned().collect()
}

#[derive(Serialize)]
struct HistoryItem { txid: String, height: u64, amount: String, incoming: bool }

#[tauri::command]
async fn history(app: State<'_, App>) -> Result<Vec<HistoryItem>, String> {
    let (_, hash) = app.address()?;
    let entries: Vec<HistoryEntry> = app
        .rpc
        .call(&app.rpc_url(), "getaddresstxs", json!([hex::encode(hash), 500]))
        .await?;
    let mut items: Vec<HistoryItem> = entries
        .into_iter()
        .map(|e| HistoryItem {
            txid: e.txid.to_string(),
            height: e.block_height,
            incoming: e.amount_delta >= 0,
            amount: format_adel(e.amount_delta.unsigned_abs()),
        })
        .collect();
    items.sort_by(|a, b| b.height.cmp(&a.height));
    Ok(items)
}

#[tauri::command]
fn address_qr(app: State<App>) -> Result<String, String> {
    let (addr, _) = app.address()?;
    let code = qrcode::QrCode::new(addr.as_bytes()).map_err(|e| e.to_string())?;
    Ok(code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .dark_color(qrcode::render::svg::Color("#0b0914"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build())
}

// ── Sending ───────────────────────────────────────────────────────────────────

#[derive(Serialize)]
struct SendPreview { to: String, amount: String, fee: String, total: String, inputs: usize }

struct Built { tx: Transaction, spent: Vec<(String, u32)>, preview: SendPreview }

async fn build(app: &App, to: &str, amount_text: &str) -> Result<Built, String> {
    let amount = parse_adel(amount_text)?;
    if amount == 0 {
        return Err("Enter an amount greater than zero".into());
    }
    let to_hash = parse_recipient(to)?;
    let kp = {
        let g = app.inner.lock().unwrap();
        seed::derive_keypair(g.unlocked.as_ref().ok_or("The wallet is locked")?, KEY_INDEX)
    };
    let (own_addr, own_hash) = app.address()?;
    if to.trim() == own_addr {
        return Err("That is your own address".into());
    }
    let url = app.rpc_url();
    let (entries, pool): (Vec<UtxoEntry>, MempoolInfo) = tokio::try_join!(
        app.rpc.call(&url, "getaddressutxos", json!([hex::encode(own_hash)])),
        app.rpc.call(&url, "getmempoolinfo", json!([])),
    )?;
    let hidden = hidden_inputs(app);
    let mut utxos: Vec<UtxoEntry> = entries
        .into_iter()
        .filter(|u| !hidden.contains(&(u.txid.to_string(), u.output_idx)))
        .collect();
    utxos.sort_by(|a, b| b.amount.cmp(&a.amount));
    let spendable: u64 = utxos.iter().map(|u| u.amount).sum();
    if spendable == 0 {
        return Err("No spendable funds yet. Mined coins need 20 confirmations.".into());
    }

    // Pick the fewest inputs that cover amount + fee (fee depends on the count).
    let (mut picked, mut sum, mut fee) = (0usize, 0u64, 0u64);
    for u in &utxos {
        picked += 1;
        sum += u.amount;
        fee = estimate_fee(picked, pool.min_fee_rate);
        if sum >= amount.saturating_add(fee) {
            break;
        }
    }
    if sum < amount.saturating_add(fee) {
        return Err(format!(
            "Not enough funds: you can spend {} ADEL including the network fee of {} ADEL",
            format_adel(spendable.saturating_sub(fee)),
            format_adel(fee)
        ));
    }
    let chosen = &utxos[..picked];
    let spent = chosen.iter().map(|u| (u.txid.to_string(), u.output_idx)).collect();
    let inputs: Vec<Utxo> = chosen
        .iter()
        .map(|u| Utxo { txid: u.txid, output_idx: u.output_idx as u16, amount: u.amount, pubkey_hash: own_hash })
        .collect();
    let tx = build_tx(&kp, to_hash, amount, fee, inputs, CHAIN_ID).map_err(|e| format!("Could not build the transaction: {e}"))?;
    Ok(Built {
        tx,
        spent,
        preview: SendPreview {
            to: to.trim().to_string(),
            amount: format_adel(amount),
            fee: format_adel(fee),
            total: format_adel(amount + fee),
            inputs: picked,
        },
    })
}

#[tauri::command]
async fn send_preview(app: State<'_, App>, to: String, amount: String) -> Result<SendPreview, String> {
    Ok(build(&app, &to, &amount).await?.preview)
}

#[tauri::command]
async fn send_confirm(app: State<'_, App>, to: String, amount: String) -> Result<String, String> {
    let b = build(&app, &to, &amount).await?;
    let raw = hex::encode(bincode::serialize(&b.tx).map_err(|e| e.to_string())?);
    let txid: String = app.rpc.call(&app.rpc_url(), "sendrawtransaction", json!([raw])).await?;
    let mut g = app.inner.lock().unwrap();
    for k in b.spent {
        g.spent.insert(k, Instant::now());
    }
    Ok(txid)
}

// ── Entry point ───────────────────────────────────────────────────────────────

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // ADEL_WALLET_DIR lets power users keep the wallet elsewhere (portable use, tests).
            let dir = match std::env::var_os("ADEL_WALLET_DIR") {
                Some(d) if !d.is_empty() => PathBuf::from(d),
                _ => app.path().app_data_dir()?,
            };
            app.manage(App { dir, rpc: Rpc::new(), inner: Mutex::new(Inner::default()) });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            wallet_state, create_start, create_confirm, restore_wallet, unlock, lock,
            reveal_phrase, delete_wallet, set_rpc_url, overview, history, address_qr,
            send_preview, send_confirm
        ])
        .run(tauri::generate_context!())
        .expect("error while running the ADEL wallet");
}
