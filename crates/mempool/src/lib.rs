//! `adel-mempool` — Fee-rate ordered mempool with UTXO validation, TTL eviction, and RBF.
//!
//! ## Design
//!
//! All mutable state lives in [`MempoolState`] behind an `Arc<RwLock<…>>`.
//! Admission uses the same [`check_transaction`] as block connection, against
//! the confirmed UTXO set, and signature verification happens outside the
//! write lock.
//!
//! ## Capacity & limits
//!
//! | Parameter        | Value            | Notes                               |
//! |------------------|------------------|-------------------------------------|
//! | Max transactions | 50,000           | A better-paying tx evicts the worst |
//! | Max total size   | 64 MiB           |                                     |
//! | Min relay fee    | 100 sat / kB     |                                     |
//! | Max tx size      | 100 KiB          |                                     |
//! | TTL              | 259,200 s        | 72 hours                            |
//! | RBF bump         | >10 %            | over all replaced transactions      |

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{debug, trace};

use adel_consensus::{check_transaction, check_transaction_shape};
use adel_core::{
    error::AdelError,
    params::{COINBASE_MATURITY, MAX_TX_SIZE},
    transaction::{Transaction, TxId},
    OutPoint, UtxoSource,
};

// ── Policy constants ──────────────────────────────────────────────────────────

/// Maximum number of transactions held in the mempool at once.
pub const MEMPOOL_CAPACITY: usize = 50_000;

/// Maximum total serialized size of all mempool transactions.
pub const MEMPOOL_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Minimum fee to be relayed, in satoshis per 1,000 bytes.
pub const MIN_RELAY_FEE_PER_KB: u64 = 100;

/// Transactions older than this are evicted (72 hours).
pub const MEMPOOL_TTL_SECS: u64 = 72 * 3600;

/// RBF: replacement fee must exceed the original by more than this percent.
pub const RBF_BUMP_PERCENT: u64 = 10;

/// Smallest fee accepted for a transaction of `size` bytes.
pub fn min_relay_fee(size: usize) -> u64 {
    (size as u64).saturating_mul(MIN_RELAY_FEE_PER_KB).div_ceil(1_000)
}

// ── Error type ────────────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum MempoolError {
    #[error("fee {got} sat is below the relay minimum of {min} sat for this size")]
    FeeTooLow { got: u64, min: u64 },

    #[error("transaction is {size} bytes, exceeding the {max}-byte limit")]
    TxTooLarge { size: usize, max: usize },

    #[error("mempool is full and the fee rate does not beat the cheapest entry")]
    Full,

    #[error("RBF replacement fee {got} sat does not exceed required {min} sat")]
    RbfFeeTooLow { got: u64, min: u64 },

    #[error("transaction is already in the mempool")]
    AlreadyKnown,

    #[error("coinbase transactions are not accepted into the mempool")]
    CoinbaseRejected,

    /// The transaction breaks a consensus rule.
    #[error(transparent)]
    Invalid(#[from] AdelError),
}

// ── Internal BTreeMap key ─────────────────────────────────────────────────────

/// BTreeMap key that produces **descending** fee-rate ordering.
///
/// `Reverse(fee_rate)` inverts the natural `u64` ordering so that
/// `BTreeMap::iter()` (ascending by key) visits highest-fee-rate entries first.
/// The `TxId` tiebreaker guarantees uniqueness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FeeKey(Reverse<u64>, TxId);

impl FeeKey {
    fn new(fee_rate: u64, txid: TxId) -> Self {
        FeeKey(Reverse(fee_rate), txid)
    }
}

// ── Per-entry data ────────────────────────────────────────────────────────────

/// A mempool slot: the transaction plus admission metadata.
#[derive(Debug, Clone)]
pub struct MempoolEntry {
    pub transaction: Transaction,
    /// Unix timestamp (seconds) when this entry was admitted.
    pub added_at: u64,
    /// Cached fee-rate (satoshis / kB) at admission time.
    pub fee_rate: u64,
}

impl MempoolEntry {
    fn new(tx: Transaction, now: u64) -> Self {
        let fee_rate = tx.fee_rate();
        MempoolEntry { transaction: tx, added_at: now, fee_rate }
    }
}

// ── Mutable state ─────────────────────────────────────────────────────────────

/// All mutable mempool data in one struct — protected by a single `RwLock`.
pub struct MempoolState {
    /// Primary store: O(1) lookup by txid.
    entries: HashMap<TxId, MempoolEntry>,
    /// Fee-rate index: ascending BTreeMap with `Reverse(fee_rate)` → highest fee first.
    fee_index: BTreeMap<FeeKey, ()>,
    /// Outpoint → the mempool transaction spending it.
    spenders: HashMap<OutPoint, TxId>,
    /// Sum of the serialized sizes of all entries.
    total_bytes: usize,
}

impl MempoolState {
    fn new() -> Self {
        MempoolState {
            entries: HashMap::new(),
            fee_index: BTreeMap::new(),
            spenders: HashMap::new(),
            total_bytes: 0,
        }
    }

    /// Remove a transaction by id, releasing its outpoints. Returns the entry.
    fn remove_tx(&mut self, txid: &TxId) -> Option<MempoolEntry> {
        let entry = self.entries.remove(txid)?;
        self.fee_index.remove(&FeeKey::new(entry.fee_rate, *txid));
        for inp in &entry.transaction.inputs {
            self.spenders.remove(&(inp.prev_tx_hash, inp.prev_output_idx));
        }
        self.total_bytes = self.total_bytes.saturating_sub(entry.transaction.approx_size());
        Some(entry)
    }

    /// Transactions that `tx` would have to replace, after checking that it
    /// pays enough more than all of them together.
    fn conflicts(&self, tx: &Transaction) -> Result<HashSet<TxId>, MempoolError> {
        let conflicts: HashSet<TxId> = tx
            .inputs
            .iter()
            .filter_map(|i| self.spenders.get(&(i.prev_tx_hash, i.prev_output_idx)).copied())
            .collect();
        if !conflicts.is_empty() {
            let old_fee = conflicts
                .iter()
                .filter_map(|id| self.entries.get(id))
                .fold(0u64, |acc, e| acc.saturating_add(e.transaction.fee));
            let required = old_fee.saturating_add(old_fee / RBF_BUMP_PERCENT);
            if tx.fee <= required {
                return Err(MempoolError::RbfFeeTooLow { got: tx.fee, min: required.saturating_add(1) });
            }
        }
        Ok(conflicts)
    }
}

// ── Public mempool handle ─────────────────────────────────────────────────────

/// Thread-safe transaction mempool.
///
/// Cheap to clone — all clones share the same underlying state.
/// Safe to use from multiple async tasks or threads simultaneously.
#[derive(Clone)]
pub struct Mempool {
    state: Arc<RwLock<MempoolState>>,
    chain_id: u32,
}

impl Mempool {
    /// Create an empty mempool for the network identified by `chain_id`.
    pub fn new(chain_id: u32) -> Self {
        Mempool { state: Arc::new(RwLock::new(MempoolState::new())), chain_id }
    }

    // ── Transaction submission ────────────────────────────────────────────────

    /// Validate and admit a transaction.
    ///
    /// `now` is the current Unix time in seconds, `next_height` the height of
    /// the next block and `utxo` the confirmed UTXO set.
    pub fn submit(
        &self,
        tx: Transaction,
        now: u64,
        next_height: u64,
        utxo: &dyn UtxoSource,
    ) -> Result<TxId, MempoolError> {
        // Cheapest checks first.
        if tx.is_coinbase() {
            return Err(MempoolError::CoinbaseRejected);
        }
        let size = tx.approx_size();
        if size > MAX_TX_SIZE {
            return Err(MempoolError::TxTooLarge { size, max: MAX_TX_SIZE });
        }
        let min = min_relay_fee(size);
        if tx.fee < min {
            return Err(MempoolError::FeeTooLow { got: tx.fee, min });
        }
        check_transaction_shape(&tx)?;
        let txid = tx.txid();
        {
            let state = self.state.read();
            if state.entries.contains_key(&txid) {
                return Err(MempoolError::AlreadyKnown);
            }
            state.conflicts(&tx)?;
        }

        // Ownership, amounts and signatures: the same code blocks go through.
        check_transaction(&tx, next_height, self.chain_id, utxo, &mut HashSet::new())?;

        let mut state = self.state.write();
        if state.entries.contains_key(&txid) {
            return Err(MempoolError::AlreadyKnown);
        }
        let fee_rate = tx.fee_rate();
        for old in state.conflicts(&tx)? {
            debug!(old = %old, new = %txid, "RBF: replacing mempool transaction");
            state.remove_tx(&old);
        }
        while state.entries.len() >= MEMPOOL_CAPACITY
            || state.total_bytes.saturating_add(size) > MEMPOOL_MAX_BYTES
        {
            let Some(FeeKey(Reverse(worst), id)) = state.fee_index.keys().next_back().copied() else {
                return Err(MempoolError::Full);
            };
            if fee_rate <= worst {
                return Err(MempoolError::Full);
            }
            trace!(txid = %id, "evicting lowest-fee-rate mempool entry to make room");
            state.remove_tx(&id);
        }

        for inp in &tx.inputs {
            state.spenders.insert((inp.prev_tx_hash, inp.prev_output_idx), txid);
        }
        state.total_bytes += size;
        state.fee_index.insert(FeeKey::new(fee_rate, txid), ());
        state.entries.insert(txid, MempoolEntry::new(tx, now));

        debug!(txid = %txid, fee_rate, size, "transaction admitted to mempool");
        Ok(txid)
    }

    // ── Chain tip changes ─────────────────────────────────────────────────────

    /// Drop every transaction the new chain state no longer allows: already
    /// confirmed, double-spent by a confirmed block, or (after a reorg) with
    /// missing or immature inputs.  Call after **every** tip change.
    pub fn revalidate(&self, next_height: u64, utxo: &dyn UtxoSource) {
        let mut state = self.state.write();
        let dead: Vec<TxId> = state
            .entries
            .iter()
            .filter(|(_, e)| {
                e.transaction.inputs.iter().any(|i| {
                    match utxo.utxo(&(i.prev_tx_hash, i.prev_output_idx)) {
                        None => true,
                        Some(u) => u.coinbase && next_height.saturating_sub(u.height) < COINBASE_MATURITY,
                    }
                })
            })
            .map(|(id, _)| *id)
            .collect();
        for txid in dead {
            state.remove_tx(&txid);
        }
    }

    // ── TTL eviction ──────────────────────────────────────────────────────────

    /// Discard transactions that have been in the mempool for more than
    /// [`MEMPOOL_TTL_SECS`] (72 hours).
    ///
    /// Should be called periodically, e.g. every 10 minutes.
    pub fn evict_expired(&self, now: u64) {
        // Collect stale ids under a read lock, then remove under a write lock.
        let stale: Vec<TxId> = {
            let state = self.state.read();
            state
                .entries
                .iter()
                .filter(|(_, e)| now.saturating_sub(e.added_at) > MEMPOOL_TTL_SECS)
                .map(|(id, _)| *id)
                .collect()
        };
        if !stale.is_empty() {
            let mut state = self.state.write();
            for txid in stale {
                trace!(txid = %txid, "evicting expired mempool transaction");
                state.remove_tx(&txid);
            }
        }
    }

    // ── Block template selection ──────────────────────────────────────────────

    /// Select transactions for a block template.
    ///
    /// Transactions are ordered by **descending fee-rate** (satoshis / kB).
    /// Selection stops when adding the next transaction would exceed
    /// `max_block_size` bytes; smaller transactions that fit are still
    /// considered (greedy knapsack approximation).
    ///
    /// If `coinbase` is provided it is inserted at position 0 and its size is
    /// counted against `max_block_size`.
    pub fn select_transactions(
        &self,
        max_block_size: usize,
        coinbase: Option<Transaction>,
    ) -> Vec<Transaction> {
        let state = self.state.read();
        let mut result: Vec<Transaction> = Vec::new();
        let mut bytes_used: usize = 0;

        if let Some(cb) = coinbase {
            bytes_used = bytes_used.saturating_add(cb.approx_size());
            result.push(cb);
        }

        // BTreeMap with Reverse(fee_rate) key: ascending iteration = highest fee first.
        for (FeeKey(_, txid), _) in &state.fee_index {
            if let Some(entry) = state.entries.get(txid) {
                let tx_size = entry.transaction.approx_size();
                if bytes_used.saturating_add(tx_size) <= max_block_size {
                    bytes_used += tx_size;
                    result.push(entry.transaction.clone());
                }
                // Do not break on overflow — a later, smaller tx might still fit.
            }
        }

        result
    }

    // ── Explicit removal ──────────────────────────────────────────────────────

    /// Remove a single transaction by id. Returns `true` if it was present.
    pub fn remove(&self, txid: &TxId) -> bool {
        self.state.write().remove_tx(txid).is_some()
    }

    // ── Read-only queries ─────────────────────────────────────────────────────

    /// Look up a transaction by id.
    pub fn get(&self, txid: &TxId) -> Option<Transaction> {
        self.state.read().entries.get(txid).map(|e| e.transaction.clone())
    }

    /// Check whether the mempool contains a transaction with the given id.
    pub fn contains(&self, txid: &TxId) -> bool {
        self.state.read().entries.contains_key(txid)
    }

    /// Number of transactions currently in the mempool.
    pub fn len(&self) -> usize {
        self.state.read().entries.len()
    }

    /// `true` iff the mempool is empty.
    pub fn is_empty(&self) -> bool {
        self.state.read().entries.is_empty()
    }

    /// Aggregate stats for the `mempool_info` RPC endpoint.
    pub fn info(&self) -> MempoolInfo {
        let state = self.state.read();
        let total_bytes = state.total_bytes;
        // With Reverse key, next_back() has the *lowest* fee-rate.
        let min_fee_rate = state
            .fee_index
            .keys()
            .next_back()
            .map(|FeeKey(Reverse(r), _)| *r)
            .unwrap_or(0);
        MempoolInfo { tx_count: state.entries.len(), total_bytes, min_fee_rate }
    }
}

// ── RPC info struct ───────────────────────────────────────────────────────────

/// Mempool summary returned by `mempool_info`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MempoolInfo {
    pub tx_count: usize,
    pub total_bytes: usize,
    /// Lowest fee-rate among all current mempool entries (satoshis / kB).
    pub min_fee_rate: u64,
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
