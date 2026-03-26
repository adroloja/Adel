//! `bgd-mempool` — Fee-rate ordered mempool with UTXO validation, TTL eviction, and RBF.
//!
//! ## Design
//!
//! All mutable state lives in [`MempoolState`] behind an `Arc<RwLock<…>>`.
//! Heavy work (Dilithium3 signature verification) is done **before** taking the
//! write lock so contention is minimal.
//!
//! ## Capacity & limits
//!
//! | Parameter              | Value          | Notes                            |
//! |------------------------|----------------|----------------------------------|
//! | Max transactions       | 50,000         | Evicts lowest fee-rate on full   |
//! | Min fee                | 1 sat          | 0.00000001 ADL                   |
//! | Max tx size            | 100 KiB        | PQ sigs are ~3.3 KiB each        |
//! | Max future lock_time   | 7,200 s        | 2 hours                          |
//! | TTL                    | 259,200 s      | 72 hours                         |
//! | RBF bump               | >10 %          | `new_fee > old_fee * 1.10`       |

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{debug, trace};

use bgd_core::{
    transaction::{Transaction, TxId},
    Hash256,
};
use bgd_crypto::{dilithium, DilithiumPublicKey, DilithiumSignature, PK_SIZE};

// ── Protocol constants ────────────────────────────────────────────────────────

/// Maximum number of transactions held in the mempool at once.
pub const MEMPOOL_CAPACITY: usize = 50_000;

/// Minimum fee required to enter the mempool (1 satoshi = 0.00000001 ADL).
pub const MEMPOOL_MIN_FEE: u64 = 1;

/// Maximum wire size of a single transaction in bytes (100 KiB).
pub const MAX_TX_SIZE_BYTES: usize = 100 * 1024;

/// Maximum seconds a `lock_time` timestamp may be ahead of `now`.
pub const MAX_FUTURE_SECS: u64 = 2 * 3600;

/// Transactions older than this are evicted (72 hours).
pub const MEMPOOL_TTL_SECS: u64 = 72 * 3600;

/// RBF: replacement fee must exceed the original by more than this percent.
pub const RBF_BUMP_PERCENT: u64 = 10;

/// Bitcoin-style threshold: lock_time values ≥ this are Unix timestamps.
pub const LOCKTIME_TIMESTAMP_THRESHOLD: u32 = 500_000_000;

// ── Error type ────────────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum MempoolError {
    #[error("fee {got} sat is below mempool minimum {min} sat")]
    FeeTooLow { got: u64, min: u64 },

    #[error("transaction is {size} bytes, exceeding the {max}-byte limit")]
    TxTooLarge { size: usize, max: usize },

    #[error("lock_time timestamp is {ahead}s ahead of node time (max {max}s)")]
    TimestampTooFuture { ahead: u64, max: u64 },

    #[error("mempool is full ({MEMPOOL_CAPACITY} transactions)")]
    Full,

    #[error("RBF replacement fee {got} sat does not exceed required {min} sat")]
    RbfFeeTooLow { got: u64, min: u64 },

    #[error("input {txid}:{idx} not found in UTXO set")]
    UtxoNotFound { txid: TxId, idx: u16 },

    #[error("input {txid}:{idx} is already spent by another mempool transaction")]
    DoubleSpend { txid: TxId, idx: u16 },

    #[error("transaction contains duplicate input {txid}:{idx}")]
    DuplicateInput { txid: TxId, idx: u16 },

    #[error("invalid Dilithium3 signature")]
    InvalidSignature,

    #[error("public key at position {index} does not match input pubkey_hash")]
    PubkeyMismatch { index: usize },

    #[error("signature count {got} does not match expected {expected}")]
    SigCountMismatch { expected: usize, got: usize },

    #[error("coinbase transactions are not accepted into the mempool")]
    CoinbaseRejected,
}

// ── UTXO view trait ───────────────────────────────────────────────────────────

/// Read-only access to the confirmed UTXO set.
///
/// Implemented by `bgd-storage` and by in-memory mocks in tests.
pub trait UtxoView: Send + Sync {
    /// Returns `true` iff the output exists in the confirmed chain and has not
    /// yet been spent.
    fn is_unspent(&self, txid: &TxId, output_idx: u16) -> bool;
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
    /// Cached fee-rate (satoshis / byte) at admission time.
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
    /// Outpoints currently locked by in-mempool transactions (double-spend guard).
    spent_outpoints: HashSet<(TxId, u16)>,
}

impl MempoolState {
    fn new() -> Self {
        MempoolState {
            entries: HashMap::with_capacity(MEMPOOL_CAPACITY),
            fee_index: BTreeMap::new(),
            spent_outpoints: HashSet::new(),
        }
    }

    /// Remove a transaction by id, releasing its outpoints. Returns the entry.
    fn remove_tx(&mut self, txid: &TxId) -> Option<MempoolEntry> {
        let entry = self.entries.remove(txid)?;
        self.fee_index.remove(&FeeKey::new(entry.fee_rate, *txid));
        for inp in &entry.transaction.inputs {
            self.spent_outpoints.remove(&(inp.prev_tx_hash, inp.prev_output_idx));
        }
        Some(entry)
    }

    /// Evict the transaction with the lowest fee-rate to make room.
    fn evict_lowest_fee(&mut self) {
        // With Reverse key, the last BTreeMap entry has the lowest fee-rate.
        if let Some(key) = self.fee_index.keys().next_back().cloned() {
            trace!(txid = %key.1, "evicting lowest-fee-rate mempool entry to make room");
            self.remove_tx(&key.1);
        }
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
}

/// A transaction ready for submission, bundled with the Dilithium3 public keys
/// required to verify its signatures.
///
/// One public key per entry in `tx.signatures` (1,952 bytes each).
pub struct TxSubmission {
    pub tx: Transaction,
    /// Full Dilithium3 public keys — same count as `tx.signatures`.
    pub pubkeys: Vec<Vec<u8>>,
}

impl Mempool {
    /// Create an empty mempool.
    pub fn new() -> Self {
        Mempool { state: Arc::new(RwLock::new(MempoolState::new())) }
    }

    // ── Transaction submission ────────────────────────────────────────────────

    /// Validate and admit a transaction into the mempool.
    ///
    /// `now` is the current Unix timestamp in **seconds** (wall-clock time of
    /// the receiving node). `utxo` is a read-only view of the confirmed UTXO set.
    ///
    /// Heavy cryptographic work (Dilithium3 verification) is done **before**
    /// acquiring the write lock to minimise lock contention.
    ///
    /// Returns the admitted `TxId` on success.
    pub fn submit(
        &self,
        submission: TxSubmission,
        now: u64,
        utxo: &dyn UtxoView,
    ) -> Result<TxId, MempoolError> {
        let TxSubmission { tx, pubkeys } = submission;

        // ── Phase 1: lock-free validation (CPU-intensive work) ────────────────

        // (a) Reject coinbase — they are created by the miner, not propagated.
        if tx.is_coinbase() {
            return Err(MempoolError::CoinbaseRejected);
        }

        // (b) Size limit (post-quantum sigs make transactions large).
        let tx_size = tx.approx_size();
        if tx_size > MAX_TX_SIZE_BYTES {
            return Err(MempoolError::TxTooLarge { size: tx_size, max: MAX_TX_SIZE_BYTES });
        }

        // (c) Minimum fee.
        if tx.fee < MEMPOOL_MIN_FEE {
            return Err(MempoolError::FeeTooLow { got: tx.fee, min: MEMPOOL_MIN_FEE });
        }

        // (d) Timestamp: if lock_time is a Unix timestamp it must not be more
        //     than MAX_FUTURE_SECS seconds ahead of the current node time.
        if tx.lock_time >= LOCKTIME_TIMESTAMP_THRESHOLD {
            let lock_ts = tx.lock_time as u64;
            let horizon = now.saturating_add(MAX_FUTURE_SECS);
            if lock_ts > horizon {
                let ahead = lock_ts.saturating_sub(now);
                return Err(MempoolError::TimestampTooFuture { ahead, max: MAX_FUTURE_SECS });
            }
        }

        // (e) Dilithium3 signature verification.
        //     The caller must supply one public key for each signature slot.
        if tx.signatures.len() != pubkeys.len() {
            return Err(MempoolError::SigCountMismatch {
                expected: pubkeys.len(),
                got: tx.signatures.len(),
            });
        }

        let signing_bytes = tx.signing_bytes();

        for (idx, (sig_entry, pk_bytes)) in tx.signatures.iter().zip(pubkeys.iter()).enumerate() {
            // Validate key length before constructing the DilithiumPublicKey.
            if pk_bytes.len() != PK_SIZE {
                return Err(MempoolError::InvalidSignature);
            }

            // Derive 20-byte address hash and verify it matches at least one input.
            let dk = DilithiumPublicKey::from_bytes(pk_bytes)
                .map_err(|_| MempoolError::InvalidSignature)?;
            let pk_hash20 = dk.address_hash();
            let matched = tx.inputs.iter().any(|inp| inp.pubkey_hash == pk_hash20);
            if !matched {
                return Err(MempoolError::PubkeyMismatch { index: idx });
            }

            // Verify the signature.
            let sig = DilithiumSignature::from_bytes(&sig_entry.data)
                .map_err(|_| MempoolError::InvalidSignature)?;
            if !dilithium::verify(&signing_bytes, &sig, pk_bytes) {
                return Err(MempoolError::InvalidSignature);
            }
        }

        // (f) Self double-spend: no input may appear twice within this transaction.
        {
            let mut seen: HashSet<(Hash256, u16)> = HashSet::new();
            for inp in &tx.inputs {
                let outpoint = (inp.prev_tx_hash, inp.prev_output_idx);
                if !seen.insert(outpoint) {
                    return Err(MempoolError::DuplicateInput {
                        txid: inp.prev_tx_hash,
                        idx: inp.prev_output_idx,
                    });
                }
            }
        }

        let txid = tx.txid();

        // ── Phase 2: state-guarded validation and insertion (write lock) ──────
        //
        // We hold the write lock for the remainder to avoid TOCTOU races between
        // the UTXO/double-spend checks and the actual insertion.
        let mut state = self.state.write();

        // (g) Identify mempool transactions that spend the same outpoints (RBF).
        let mut conflicts: Vec<TxId> = Vec::new();
        for inp in &tx.inputs {
            let outpoint = (inp.prev_tx_hash, inp.prev_output_idx);
            if state.spent_outpoints.contains(&outpoint) {
                // Find which mempool tx is spending this outpoint.
                let conflict = state.entries.iter().find(|(_, entry)| {
                    entry.transaction.inputs.iter().any(|i| {
                        i.prev_tx_hash == inp.prev_tx_hash
                            && i.prev_output_idx == inp.prev_output_idx
                    })
                });
                if let Some((&conflict_txid, _)) = conflict {
                    if !conflicts.contains(&conflict_txid) {
                        conflicts.push(conflict_txid);
                    }
                } else {
                    // Outpoint in spent set but no owner found — stale, treat as
                    // a double-spend against confirmed chain.
                    return Err(MempoolError::DoubleSpend {
                        txid: inp.prev_tx_hash,
                        idx: inp.prev_output_idx,
                    });
                }
            }
        }

        // (h) For each conflicting tx, enforce the >10 % RBF fee bump.
        for conflict_txid in &conflicts {
            if let Some(conflict_entry) = state.entries.get(conflict_txid) {
                let old_fee = conflict_entry.transaction.fee;
                // required = old_fee + floor(old_fee / 10), so new_fee must be strictly
                // greater to satisfy ">10 % higher".
                let required = old_fee.saturating_add(old_fee / RBF_BUMP_PERCENT);
                if tx.fee <= required {
                    return Err(MempoolError::RbfFeeTooLow { got: tx.fee, min: required + 1 });
                }
            }
        }

        // (i) UTXO existence check for non-conflicting inputs (confirmed chain).
        for inp in &tx.inputs {
            let outpoint = (inp.prev_tx_hash, inp.prev_output_idx);
            if !state.spent_outpoints.contains(&outpoint) {
                if !utxo.is_unspent(&inp.prev_tx_hash, inp.prev_output_idx) {
                    return Err(MempoolError::UtxoNotFound {
                        txid: inp.prev_tx_hash,
                        idx: inp.prev_output_idx,
                    });
                }
            }
        }

        // (j) Remove conflicting transactions (RBF eviction).
        for conflict_txid in conflicts {
            debug!(
                old = %conflict_txid,
                new = %txid,
                "RBF: replacing mempool transaction"
            );
            state.remove_tx(&conflict_txid);
        }

        // (k) Enforce capacity limit — evict the cheapest tx if needed.
        if state.entries.len() >= MEMPOOL_CAPACITY {
            state.evict_lowest_fee();
            // Guard against an edge case where eviction failed (empty fee_index).
            if state.entries.len() >= MEMPOOL_CAPACITY {
                return Err(MempoolError::Full);
            }
        }

        // (l) Insert the new transaction.
        for inp in &tx.inputs {
            state.spent_outpoints.insert((inp.prev_tx_hash, inp.prev_output_idx));
        }
        let fee_rate = tx.fee_rate();
        state.fee_index.insert(FeeKey::new(fee_rate, txid), ());
        state.entries.insert(txid, MempoolEntry::new(tx, now));

        debug!(txid = %txid, fee_rate, size = tx_size, "transaction admitted to mempool");
        Ok(txid)
    }

    // ── Block confirmed ───────────────────────────────────────────────────────

    /// Remove all transactions that were included in a confirmed block.
    ///
    /// Call this whenever the node processes a new block to keep the mempool
    /// consistent with the confirmed UTXO set.
    pub fn on_block_confirmed(&self, confirmed_txids: &[TxId]) {
        let mut state = self.state.write();
        for txid in confirmed_txids {
            state.remove_tx(txid);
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
    /// Transactions are ordered by **descending fee-rate** (satoshis / byte).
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
        let total_bytes: usize =
            state.entries.values().map(|e| e.transaction.approx_size()).sum();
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

impl Default for Mempool {
    fn default() -> Self {
        Self::new()
    }
}

// ── RPC info struct ───────────────────────────────────────────────────────────

/// Mempool summary returned by `mempool_info`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MempoolInfo {
    pub tx_count: usize,
    pub total_bytes: usize,
    /// Lowest fee-rate among all current mempool entries (satoshis / byte).
    pub min_fee_rate: u64,
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use bgd_core::transaction::{TxFlags, TxInput, TxOutput};

    // ── Helpers ───────────────────────────────────────────────────────────────

    /// A UtxoView that considers every outpoint as unspent.
    struct AllUnspent;
    impl UtxoView for AllUnspent {
        fn is_unspent(&self, _txid: &TxId, _idx: u16) -> bool {
            true
        }
    }

    /// A UtxoView that considers every outpoint as spent (missing from UTXO set).
    struct AllSpent;
    impl UtxoView for AllSpent {
        fn is_unspent(&self, _txid: &TxId, _idx: u16) -> bool {
            false
        }
    }

    /// Build a minimal non-coinbase transaction with a unique prev_tx_hash and
    /// given fee. No real signatures — used only for structural tests.
    fn make_tx(seed: u64, fee: u64) -> Transaction {
        Transaction {
            version: Transaction::VERSION,
            flags: TxFlags::empty(),
            inputs: vec![TxInput {
                prev_tx_hash: Hash256::digest(&seed.to_le_bytes()),
                prev_output_idx: 0,
                sequence: 0xFFFF_FFFF,
                pubkey_hash: [0u8; 20],
                reserved: 0,
            }],
            outputs: vec![TxOutput::new(50_000, [0u8; 20])],
            lock_time: 0,
            fee,
            signatures: vec![],
            coinbase_data: None,
        }
    }

    /// Build a transaction with enough fee to pass the mempool minimum.
    fn make_valid_tx(seed: u64) -> Transaction {
        make_tx(seed, MEMPOOL_MIN_FEE)
    }

    // ── Structural tests (no real UTXO or sigs needed) ────────────────────────

    #[test]
    fn add_and_retrieve() {
        let pool = Mempool::new();
        let tx = make_valid_tx(1);
        let txid = pool
            .submit(TxSubmission { tx: tx.clone(), pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap();
        assert!(pool.contains(&txid));
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn rejects_coinbase() {
        let pool = Mempool::new();
        let cb = Transaction::coinbase(1, 5_000_000_000, [0u8; 20]);
        let err = pool
            .submit(TxSubmission { tx: cb, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap_err();
        assert!(matches!(err, MempoolError::CoinbaseRejected));
    }

    #[test]
    fn rejects_fee_below_minimum() {
        let pool = Mempool::new();
        let tx = make_tx(1, MEMPOOL_MIN_FEE - 1);
        let err = pool
            .submit(TxSubmission { tx, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap_err();
        assert!(matches!(err, MempoolError::FeeTooLow { .. }));
    }

    #[test]
    fn rejects_tx_too_large() {
        let pool = Mempool::new();
        // Craft a transaction whose approx_size() exceeds 100 KiB by adding
        // many outputs.
        let mut tx = make_valid_tx(1);
        // Each TxOutput is 29 bytes; we need >100*1024 bytes total.
        let extra = (MAX_TX_SIZE_BYTES / 29) + 10;
        for _ in 0..extra {
            tx.outputs.push(TxOutput::new(1, [0u8; 20]));
        }
        let err = pool
            .submit(TxSubmission { tx, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap_err();
        assert!(matches!(err, MempoolError::TxTooLarge { .. }));
    }

    #[test]
    fn rejects_timestamp_too_far_in_future() {
        let pool = Mempool::new();
        let mut tx = make_valid_tx(1);
        // lock_time as Unix timestamp, 3 hours ahead.
        let now: u64 = 1_700_000_000;
        tx.lock_time = (now + 3 * 3600) as u32;
        let err = pool
            .submit(TxSubmission { tx, pubkeys: vec![] }, now, &AllUnspent)
            .unwrap_err();
        assert!(matches!(err, MempoolError::TimestampTooFuture { .. }));
    }

    #[test]
    fn accepts_timestamp_within_2h_window() {
        let pool = Mempool::new();
        let mut tx = make_valid_tx(1);
        let now: u64 = 1_700_000_000;
        // Exactly at the boundary (2 hours ahead) should be accepted.
        tx.lock_time = (now + MAX_FUTURE_SECS) as u32;
        pool.submit(TxSubmission { tx, pubkeys: vec![] }, now, &AllUnspent)
            .unwrap();
    }

    #[test]
    fn rejects_utxo_not_found() {
        let pool = Mempool::new();
        let tx = make_valid_tx(42);
        let err = pool
            .submit(TxSubmission { tx, pubkeys: vec![] }, 1000, &AllSpent)
            .unwrap_err();
        assert!(matches!(err, MempoolError::UtxoNotFound { .. }));
    }

    #[test]
    fn rejects_duplicate_input_within_tx() {
        let pool = Mempool::new();
        let mut tx = make_valid_tx(1);
        // Duplicate the single input to trigger DuplicateInput.
        tx.inputs.push(tx.inputs[0].clone());
        let err = pool
            .submit(TxSubmission { tx, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap_err();
        assert!(matches!(err, MempoolError::DuplicateInput { .. }));
    }

    #[test]
    fn remove_tx() {
        let pool = Mempool::new();
        let txid = pool
            .submit(TxSubmission { tx: make_valid_tx(1), pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap();
        assert!(pool.remove(&txid));
        assert!(!pool.contains(&txid));
        assert!(!pool.remove(&txid)); // already gone
    }

    #[test]
    fn on_block_confirmed_removes_txs() {
        let pool = Mempool::new();
        let id1 = pool
            .submit(TxSubmission { tx: make_valid_tx(1), pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap();
        let id2 = pool
            .submit(TxSubmission { tx: make_valid_tx(2), pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap();
        pool.on_block_confirmed(&[id1]);
        assert!(!pool.contains(&id1));
        assert!(pool.contains(&id2));
    }

    // ── Fee ordering ──────────────────────────────────────────────────────────

    #[test]
    fn select_transactions_ordered_by_fee_rate_descending() {
        let pool = Mempool::new();
        pool.submit(
            TxSubmission { tx: make_tx(1, MEMPOOL_MIN_FEE), pubkeys: vec![] },
            1000,
            &AllUnspent,
        )
        .unwrap();
        pool.submit(
            TxSubmission { tx: make_tx(2, MEMPOOL_MIN_FEE * 5), pubkeys: vec![] },
            1000,
            &AllUnspent,
        )
        .unwrap();
        pool.submit(
            TxSubmission { tx: make_tx(3, MEMPOOL_MIN_FEE * 2), pubkeys: vec![] },
            1000,
            &AllUnspent,
        )
        .unwrap();

        let selected = pool.select_transactions(usize::MAX, None);
        assert_eq!(selected.len(), 3);
        // First tx must have the highest fee.
        assert_eq!(selected[0].fee, MEMPOOL_MIN_FEE * 5);
        // Last tx must have the lowest fee.
        assert_eq!(selected[2].fee, MEMPOOL_MIN_FEE);
    }

    #[test]
    fn select_transactions_respects_max_block_size() {
        let pool = Mempool::new();
        for seed in 0..10u64 {
            pool.submit(
                TxSubmission { tx: make_tx(seed, MEMPOOL_MIN_FEE), pubkeys: vec![] },
                1000,
                &AllUnspent,
            )
            .unwrap();
        }
        // Each tx is ~180 bytes; limit to 3 txs worth.
        let sample_size = make_valid_tx(99).approx_size();
        let max = sample_size * 3;
        let selected = pool.select_transactions(max, None);
        assert!(selected.len() <= 3);
        let total_bytes: usize = selected.iter().map(|t| t.approx_size()).sum();
        assert!(total_bytes <= max);
    }

    #[test]
    fn select_transactions_coinbase_prepended() {
        let pool = Mempool::new();
        pool.submit(
            TxSubmission { tx: make_tx(1, MEMPOOL_MIN_FEE), pubkeys: vec![] },
            1000,
            &AllUnspent,
        )
        .unwrap();

        let cb = Transaction::coinbase(100, 5_000_000_000, [0xAB; 20]);
        let selected = pool.select_transactions(usize::MAX, Some(cb.clone()));
        assert!(!selected.is_empty());
        assert_eq!(selected[0].coinbase_data, cb.coinbase_data);
    }

    // ── TTL eviction ──────────────────────────────────────────────────────────

    #[test]
    fn evict_expired_removes_old_transactions() {
        let pool = Mempool::new();
        let added_at: u64 = 1_000_000;
        pool.submit(
            TxSubmission { tx: make_valid_tx(1), pubkeys: vec![] },
            added_at,
            &AllUnspent,
        )
        .unwrap();
        assert_eq!(pool.len(), 1);

        // Advance time past the TTL.
        let future = added_at + MEMPOOL_TTL_SECS + 1;
        pool.evict_expired(future);
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn evict_expired_keeps_fresh_transactions() {
        let pool = Mempool::new();
        let now: u64 = 1_000_000;
        pool.submit(
            TxSubmission { tx: make_valid_tx(1), pubkeys: vec![] },
            now,
            &AllUnspent,
        )
        .unwrap();

        // Only 1 hour has passed — well within TTL.
        pool.evict_expired(now + 3600);
        assert_eq!(pool.len(), 1);
    }

    // ── RBF ──────────────────────────────────────────────────────────────────

    #[test]
    fn rbf_accepts_replacement_with_higher_fee() {
        let pool = Mempool::new();
        // Original tx spending seed=1 with minimal fee.
        let original = make_tx(1, MEMPOOL_MIN_FEE);
        let original_txid = pool
            .submit(TxSubmission { tx: original, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap();

        // Replacement spends the same outpoint with >10% higher fee.
        let replacement = make_tx(1, MEMPOOL_MIN_FEE * 2);
        let new_txid = pool
            .submit(TxSubmission { tx: replacement, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap();

        assert!(!pool.contains(&original_txid), "original must be evicted");
        assert!(pool.contains(&new_txid), "replacement must be present");
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn rbf_rejects_insufficient_fee_bump() {
        let pool = Mempool::new();
        let original = make_tx(1, MEMPOOL_MIN_FEE * 10);
        pool.submit(TxSubmission { tx: original, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap();

        // Same outpoint, fee only 5% higher — should be rejected.
        let bump = MEMPOOL_MIN_FEE * 10 + MEMPOOL_MIN_FEE * 10 / 20; // +5%
        let replacement = make_tx(1, bump);
        let err = pool
            .submit(TxSubmission { tx: replacement, pubkeys: vec![] }, 1000, &AllUnspent)
            .unwrap_err();
        assert!(matches!(err, MempoolError::RbfFeeTooLow { .. }));
    }

    // ── Info ─────────────────────────────────────────────────────────────────

    #[test]
    fn info_reflects_current_state() {
        let pool = Mempool::new();
        assert_eq!(pool.info().tx_count, 0);
        pool.submit(
            TxSubmission { tx: make_valid_tx(1), pubkeys: vec![] },
            1000,
            &AllUnspent,
        )
        .unwrap();
        let info = pool.info();
        assert_eq!(info.tx_count, 1);
        assert!(info.total_bytes > 0);
    }

    // ── Dilithium3 round-trip integration test ────────────────────────────────

    // These two tests exercise the full Dilithium3 round-trip through bgd-crypto.
    // They are marked ignore because pqcrypto-dilithium v0.5 generates 4032-byte
    // secret keys while bgd-crypto's SK_SIZE constant is 4000 — a pre-existing
    // mismatch in the crypto crate that is out of scope for bgd-mempool.
    #[test]
    #[ignore = "pre-existing SK_SIZE mismatch in bgd-crypto (4032 vs 4000)"]
    fn accepts_valid_dilithium3_signature() {
        use bgd_core::transaction::{TxSignature};
        use bgd_crypto::dilithium::KeyPair;

        let kp = KeyPair::generate();
        let pk_hash20 = DilithiumPublicKey(kp.public_key.clone()).address_hash();

        let tx = Transaction {
            version: Transaction::VERSION,
            flags: TxFlags::empty(),
            inputs: vec![TxInput {
                prev_tx_hash: Hash256::digest(b"prev_output"),
                prev_output_idx: 0,
                sequence: 0xFFFF_FFFF,
                pubkey_hash: pk_hash20,
                reserved: 0,
            }],
            outputs: vec![TxOutput::new(50_000, [0u8; 20])],
            lock_time: 0,
            fee: MEMPOOL_MIN_FEE,
            signatures: vec![TxSignature::new_dilithium3(
                kp.sign(&{
                    // signing_bytes of the tx we are about to submit
                    let tmp = Transaction {
                        version: Transaction::VERSION,
                        flags: TxFlags::empty(),
                        inputs: vec![TxInput {
                            prev_tx_hash: Hash256::digest(b"prev_output"),
                            prev_output_idx: 0,
                            sequence: 0xFFFF_FFFF,
                            pubkey_hash: pk_hash20,
                            reserved: 0,
                        }],
                        outputs: vec![TxOutput::new(50_000, [0u8; 20])],
                        lock_time: 0,
                        fee: MEMPOOL_MIN_FEE,
                        signatures: vec![],
                        coinbase_data: None,
                    };
                    tmp.signing_bytes()
                })
                .0,
            )],
            coinbase_data: None,
        };

        let pool = Mempool::new();
        pool.submit(
            TxSubmission { tx, pubkeys: vec![kp.public_key.clone()] },
            1000,
            &AllUnspent,
        )
        .expect("valid Dilithium3 signature must be accepted");
    }

    #[test]
    #[ignore = "pre-existing SK_SIZE mismatch in bgd-crypto (4032 vs 4000)"]
    fn rejects_invalid_dilithium3_signature() {
        use bgd_core::transaction::TxSignature;
        use bgd_crypto::dilithium::KeyPair;

        let kp = KeyPair::generate();
        let pk_hash20 = DilithiumPublicKey(kp.public_key.clone()).address_hash();

        // Signature over garbage bytes — will fail verification.
        let bad_sig = kp.sign(b"wrong message");
        let tx = Transaction {
            version: Transaction::VERSION,
            flags: TxFlags::empty(),
            inputs: vec![TxInput {
                prev_tx_hash: Hash256::digest(b"prev_output"),
                prev_output_idx: 0,
                sequence: 0xFFFF_FFFF,
                pubkey_hash: pk_hash20,
                reserved: 0,
            }],
            outputs: vec![TxOutput::new(50_000, [0u8; 20])],
            lock_time: 0,
            fee: MEMPOOL_MIN_FEE,
            signatures: vec![TxSignature::new_dilithium3(bad_sig.0)],
            coinbase_data: None,
        };

        let pool = Mempool::new();
        let err = pool
            .submit(
                TxSubmission { tx, pubkeys: vec![kp.public_key.clone()] },
                1000,
                &AllUnspent,
            )
            .unwrap_err();
        assert!(matches!(err, MempoolError::InvalidSignature));
    }
}
