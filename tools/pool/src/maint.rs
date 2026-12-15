//! Background duties: block maturity, payouts and periodic stats.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use adel_core::params::{CHAIN_ID_MAINNET, CHAIN_ID_TESTNET, COINBASE_MATURITY};
use adel_crypto::KeyPair;
use adel_wallet::{build_multi_tx, Utxo};
use anyhow::{anyhow, Result};
use tracing::{error, info, warn};

use crate::server::{unix_secs, Shared};

// ── Block maturity ────────────────────────────────────────────────────────────

/// Pending blocks become balances once buried `COINBASE_MATURITY` deep, or are
/// dropped if the chain replaced them.
pub async fn run_maturity(shared: Arc<Shared>) {
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        if let Err(e) = check_blocks(&shared).await {
            warn!("maturity check failed: {e}");
        }
    }
}

async fn check_blocks(shared: &Arc<Shared>) -> Result<()> {
    let pending = shared.db.lock().unwrap().pending_blocks()?;
    if pending.is_empty() {
        return Ok(());
    }
    let tip = shared.rpc.block_count().await?;
    for (height, hash) in pending {
        if height > tip {
            continue;
        }
        let on_chain = shared.rpc.block_hash(height).await?;
        if on_chain != hash {
            warn!(height, %hash, "block was orphaned: credits dropped");
            shared.db.lock().unwrap().mark_orphaned(&hash)?;
        } else if tip >= height + COINBASE_MATURITY {
            info!(height, %hash, "block matured: credits are now balances");
            shared.db.lock().unwrap().mature_block(&hash)?;
        }
    }
    Ok(())
}

// ── Payouts ───────────────────────────────────────────────────────────────────

/// Rounds in a row the node must refuse a payout before it is given up.
const MAX_REFUSALS: u32 = 5;

pub async fn run_payouts(shared: Arc<Shared>, keypair: Arc<KeyPair>) {
    loop {
        tokio::time::sleep(Duration::from_secs(shared.cfg.payout_interval)).await;
        if let Err(e) = payout_round(&shared, &keypair).await {
            error!("payout round failed: {e}");
        }
    }
}

/// One round: settle the payout in flight, then start a new one.
///
/// At most one payout is in flight, so a round never spends outputs that an
/// earlier, still unconfirmed payout already uses.
pub async fn payout_round(shared: &Arc<Shared>, keypair: &KeyPair) -> Result<()> {
    // 1. Settle what is already out there.
    let open = shared.db.lock().unwrap().payouts_not_confirmed()?;
    for row in &open {
        match shared.rpc.tx_confirmed(&row.txid).await {
            Ok(true) => {
                shared.db.lock().unwrap().set_payout_status(row.id, "confirmed")?;
                shared.send_refusals.lock().unwrap().remove(&row.id);
                info!(txid = %row.txid, "payout confirmed");
                continue;
            }
            Ok(false) => {}
            Err(e) => {
                // Cannot tell: do nothing this round, in particular never refund.
                warn!(txid = %row.txid, "node unreachable, payout left as is: {e}");
                return Ok(());
            }
        }
        // Not in a block: (re)broadcast. "Already known" errors are harmless.
        match shared.rpc.send_raw(&row.raw_hex).await {
            Ok(_) => {
                shared.send_refusals.lock().unwrap().remove(&row.id);
                if row.status == "pending" {
                    shared.db.lock().unwrap().set_payout_status(row.id, "sent")?;
                    info!(txid = %row.txid, "payout broadcast");
                }
            }
            // The node already has it: that is the expected state while it waits for a block.
            Err(e) if e.to_string().contains("already in the mempool") => {
                if row.status == "pending" {
                    shared.db.lock().unwrap().set_payout_status(row.id, "sent")?;
                }
            }
            Err(e) if crate::rpc::is_rejection(&e) => {
                let n = {
                    let mut m = shared.send_refusals.lock().unwrap();
                    let c = m.entry(row.id).or_insert(0);
                    *c += 1;
                    *c
                };
                warn!(txid = %row.txid, refusals = n, "node refused the payout: {e}");
                // A payout the node keeps refusing would block all later ones
                // and hold the miners' money. Only a refusal is a verdict (a
                // network error is not), and it is re-checked that the
                // transaction is not in a block, so this cannot pay twice.
                if n >= MAX_REFUSALS && matches!(shared.rpc.tx_confirmed(&row.txid).await, Ok(false)) {
                    if shared.db.lock().unwrap().fail_payout(row.id)? {
                        shared.send_refusals.lock().unwrap().remove(&row.id);
                        error!(txid = %row.txid, "payout failed for good: balances restored");
                    }
                }
            }
            Err(e) => warn!(txid = %row.txid, "payout rebroadcast: {e}"),
        }
    }
    if shared.db.lock().unwrap().payouts_not_confirmed()?.len() > 0 {
        return Ok(()); // wait for confirmation before the next batch
    }

    // 2. Start a new payout.
    let cfg = &shared.cfg;
    let mut payable = shared.db.lock().unwrap().payable(cfg.min_payout, cfg.payout_batch)?;
    if payable.is_empty() {
        return Ok(());
    }

    let pool_hex = hex::encode(shared.pool_hash);
    let entries = shared.rpc.address_utxos(&pool_hex).await?;
    let utxos: Vec<Utxo> = entries
        .into_iter()
        .map(|u| Utxo { txid: u.txid, output_idx: u.output_idx as u16, amount: u.amount, pubkey_hash: shared.pool_hash })
        .collect();
    let available: u64 = utxos.iter().map(|u| u.amount).sum();
    let chain_id = if cfg.mainnet { CHAIN_ID_MAINNET } else { CHAIN_ID_TESTNET };

    // Pay as many as the spendable funds and the size limit allow: drop the
    // smallest balances first, they simply wait for the next round.
    let tx = loop {
        let total: u64 = payable.iter().map(|(_, a)| a).sum();
        if payable.is_empty() {
            info!(available, "nothing payable yet: pool funds are not spendable (coinbase maturity?)");
            return Ok(());
        }
        if total.saturating_add(cfg.payout_fee) > available {
            payable.pop();
            continue;
        }
        let recipients: Vec<([u8; 20], u64)> = payable
            .iter()
            .map(|(a, amt)| Ok((parse_hash(a)?, *amt)))
            .collect::<Result<_>>()?;
        match build_multi_tx(keypair, &recipients, cfg.payout_fee, utxos.clone(), chain_id) {
            Ok(tx) if tx.approx_size() <= adel_core::params::MAX_TX_SIZE => break tx,
            Ok(_) | Err(_) => {
                let keep = payable.len() / 2;
                if keep == 0 {
                    warn!("cannot build a payout transaction within the size limit");
                    return Ok(());
                }
                payable.truncate(keep);
            }
        }
    };

    let raw = hex::encode(bincode::serialize(&tx)?);
    let txid = tx.txid().to_hex();
    // Debit first, then broadcast: a crash in between leaves a 'pending'
    // payout that the next round rebroadcasts, never a double payment.
    let id = shared.db.lock().unwrap().create_payout(&txid, &raw, &payable, unix_secs())?;
    info!(%txid, recipients = payable.len(), "payout created");
    match shared.rpc.send_raw(&raw).await {
        Ok(_) => {
            shared.db.lock().unwrap().set_payout_status(id, "sent")?;
        }
        Err(e) => warn!(%txid, "payout not accepted yet, will retry: {e}"),
    }
    Ok(())
}

fn parse_hash(hex_addr: &str) -> Result<[u8; 20]> {
    hex::decode(hex_addr)?.try_into().map_err(|_| anyhow!("bad stored address {hex_addr}"))
}

// ── Stats ─────────────────────────────────────────────────────────────────────

pub async fn run_stats(shared: Arc<Shared>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let stats = shared.db.lock().unwrap().stats();
        match stats {
            Ok(s) => info!(
                shares_ok = shared.shares_ok.load(Ordering::Relaxed),
                shares_bad = shared.shares_bad.load(Ordering::Relaxed),
                blocks_found = shared.blocks_found.load(Ordering::Relaxed),
                window_rows = s.shares,
                blocks_pending = s.blocks_pending,
                blocks_matured = s.blocks_matured,
                blocks_orphaned = s.blocks_orphaned,
                owed_sat = s.owed_sat,
                paid_sat = s.paid_sat,
                "pool stats"
            ),
            Err(e) => warn!("stats: {e}"),
        }
    }
}
