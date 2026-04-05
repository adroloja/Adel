//! `ChainDB` — RocksDB-backed persistent storage for blocks, UTXOs, and state.
//!
//! ## Design principles
//!
//! * Every multi-step operation (block insertion, reorg) is **atomic**: either
//!   the whole `WriteBatch` commits or nothing does.
//! * The UTXO set is the authoritative source of spendable coins — it is kept
//!   up-to-date within the same batch that inserts/removes blocks.
//! * Validators and finality checkpoints are stored as **raw bytes**; the caller
//!   (consensus or node crate) is responsible for serialisation so that the
//!   storage crate remains independent of `bgd-consensus`.
//!
//! ## RocksDB tuning
//!
//! | Setting                          | Value        | Rationale                          |
//! |----------------------------------|--------------|------------------------------------|
//! | Compression                      | Zstd         | ~50 % smaller than raw on SSD      |
//! | DB-level write buffer            | 256 MiB      | Batch writes for fast IBD          |
//! | CF write buffer (blocks / utxo)  | 64 MiB       | High write-rate CFs                |
//! | UTXO bloom filter                | 10 bits/key  | Point-lookup speed, ~1 % FPR      |
//! | Level-compaction dynamic levels  | enabled      | Minimises space amplification      |

use std::{collections::HashSet, path::Path, sync::Arc};

use rocksdb::{
    BlockBasedOptions, ColumnFamilyDescriptor, DBCompressionType, Options, ReadOptions,
    WriteBatch, DB,
};
use tracing::{debug, info, warn};

use bgd_core::{
    block::Block,
    error::{BgdError, BgdResult},
    transaction::{Transaction, TxId, TxOutput},
    Hash256,
};

use crate::schema::{
    addr_utxo_key, height_key, utxo_key, ALL_CFS,
    CF_ADDR_UTXO, CF_BLOCKS, CF_BLOCK_INDEX, CF_TRANSACTIONS, CF_UTXO,
    CF_VALIDATORS, CF_METADATA, CF_CHECKPOINTS,
    META_KEY_BEST_HASH, META_KEY_CHAIN_HEIGHT,
    META_KEY_GENESIS_HASH, META_KEY_TOTAL_SUPPLY,
};

// ── ChainDB ───────────────────────────────────────────────────────────────────

/// Persistent blockchain storage backed by RocksDB.
///
/// All public methods are thread-safe: RocksDB with `multi-threaded-cf` allows
/// concurrent reads. Write operations use a single `WriteBatch` each.
pub struct ChainDB {
    pub(crate) db: DB,
}

impl ChainDB {
    // ── Lifecycle ─────────────────────────────────────────────────────────────

    /// Open (or create) the RocksDB database at `path`.
    ///
    /// All seven column families are created on first open and reopened on
    /// subsequent starts.  The database is tuned for both IBD throughput and
    /// normal operation:
    ///
    /// * 256 MiB global write buffer (IBD: reduces write-amplification)
    /// * Zstd compression on all CFs (good ratio at acceptable CPU cost)
    /// * Bloom filters on the `utxo` CF (cuts disk reads for point-lookups)
    /// * Dynamic level-based compaction (minimises space amplification)
    pub fn open(path: &Path) -> BgdResult<Self> {
        let mut db_opts = Options::default();
        db_opts.create_if_missing(true);
        db_opts.create_missing_column_families(true);

        // ── Global RocksDB knobs ──────────────────────────────────────────────
        // 256 MiB total write buffer — smooths out write bursts during IBD.
        db_opts.set_db_write_buffer_size(256 * 1024 * 1024);
        // Use all available CPUs for background flush/compaction.
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get() as i32)
            .unwrap_or(4)
            .min(8);
        db_opts.increase_parallelism(cpus);
        db_opts.set_max_background_jobs(cpus.min(4));
        // Dynamic level sizing keeps LSM tree compact after IBD.
        db_opts.set_level_compaction_dynamic_level_bytes(true);

        // ── UTXO CF: bloom filter for fast point-lookups ──────────────────────
        let mut utxo_bbo = BlockBasedOptions::default();
        // 10 bits per key ≈ 1 % false-positive rate; ribbon filter is faster
        // than classic Bloom for the same bits/key.
        utxo_bbo.set_bloom_filter(10.0, false);
        let mut utxo_opts = cf_opts(64);
        utxo_opts.set_block_based_table_factory(&utxo_bbo);

        // ── addr_utxo CF: prefix extractor for efficient address scans ──────────
        // Keys are addr(20) ‖ txid(32) ‖ idx(4). A 20-byte fixed prefix extractor
        // lets prefix_iterator_cf correctly enumerate all UTXOs for one address.
        let mut addr_utxo_opts = cf_opts(32);
        addr_utxo_opts.set_prefix_extractor(rocksdb::SliceTransform::create_fixed_prefix(20));

        // ── CF descriptors ────────────────────────────────────────────────────
        let cf_descriptors: Vec<ColumnFamilyDescriptor> = ALL_CFS
            .iter()
            .map(|&name| {
                let opts = match name {
                    CF_UTXO      => utxo_opts.clone(),
                    CF_BLOCKS    => cf_opts(64),
                    CF_ADDR_UTXO => addr_utxo_opts.clone(),
                    _            => cf_opts(32),
                };
                ColumnFamilyDescriptor::new(name, opts)
            })
            .collect();

        let db = DB::open_cf_descriptors(&db_opts, path, cf_descriptors)
            .map_err(|e| BgdError::Storage(e.to_string()))?;

        info!(path = %path.display(), "ChainDB opened");
        Ok(ChainDB { db })
    }

    // ── Block insertion ───────────────────────────────────────────────────────

    /// Persist a block and update every index in a single atomic `WriteBatch`.
    ///
    /// What the batch contains:
    /// 1. `blocks`        ← serialised `Block` keyed by height
    /// 2. `block_index`   ← block_hash → height
    /// 3. `transactions`  ← every tx in the block, keyed by txid
    /// 4. `utxo`          ← new outputs created by each tx
    /// 5. `utxo` deletes  ← outputs consumed by non-coinbase inputs
    /// 6. `metadata`      ← updated `chain_height`, `best_hash`, `total_supply`
    pub fn insert_block(&self, block: &Block) -> BgdResult<()> {
        let height = block.height();
        let hash   = block.hash();

        // Idempotency guard: skip if this exact block is already stored.
        if let Ok(Some(existing)) = self.get_block_by_height(height) {
            if existing.hash() == hash {
                return Ok(());
            }
        }

        // Read metadata that must be updated but cannot be read inside a batch.
        let current_height = self.get_chain_height();
        let prev_supply = self.get_total_supply_mined();
        let coinbase_reward: u64 = block
            .coinbase()
            .map(|cb| cb.outputs.iter().map(|o| o.amount).sum())
            .unwrap_or(0);
        let new_supply = prev_supply.saturating_add(coinbase_reward);

        let mut batch = WriteBatch::default();

        // Block record
        let block_bytes = ser(block)?;
        batch.put_cf(&self.cf(CF_BLOCKS),      height_key(height), &block_bytes);
        batch.put_cf(&self.cf(CF_BLOCK_INDEX), &hash,               height_key(height));

        // If this is the genesis block, record the genesis hash.
        if block.is_genesis() {
            batch.put_cf(&self.cf(CF_METADATA), META_KEY_GENESIS_HASH, &hash);
        }

        // Transactions and UTXO set
        for tx in &block.transactions {
            let txid     = tx.txid();
            let tx_bytes = ser(tx)?;
            batch.put_cf(&self.cf(CF_TRANSACTIONS), &txid.0, &tx_bytes);

            // Create new UTXOs for every output + update address index.
            for (idx, output) in tx.outputs.iter().enumerate() {
                let key = utxo_key(&txid.0, idx as u32);
                batch.put_cf(&self.cf(CF_UTXO), key, ser(output)?);
                // Address-UTXO index: addr_hash → (txid, idx) → amount
                let akey = addr_utxo_key(&output.recipient_hash, &txid.0, idx as u32);
                batch.put_cf(&self.cf(CF_ADDR_UTXO), akey, output.amount.to_le_bytes());
            }

            // Consume spent UTXOs (skip coinbase — its input is synthetic).
            if !tx.is_coinbase() {
                for input in &tx.inputs {
                    let key = utxo_key(&input.prev_tx_hash.0, input.prev_output_idx as u32);
                    batch.delete_cf(&self.cf(CF_UTXO), key);
                    // Remove from address-UTXO index (pubkey_hash is the spender's address).
                    let akey = addr_utxo_key(
                        &input.pubkey_hash,
                        &input.prev_tx_hash.0,
                        input.prev_output_idx as u32,
                    );
                    batch.delete_cf(&self.cf(CF_ADDR_UTXO), akey);
                }
            }
        }

        // Metadata — only advance the chain tip forward, never roll it back.
        // This prevents a peer broadcasting a lower-height block from resetting
        // META_KEY_CHAIN_HEIGHT and making the node appear to lose its history.
        // Supply follows the same rule: only update when extending the tip.
        if height >= current_height {
            batch.put_cf(&self.cf(CF_METADATA), META_KEY_CHAIN_HEIGHT, height_key(height));
            batch.put_cf(&self.cf(CF_METADATA), META_KEY_BEST_HASH,    &hash);
            batch.put_cf(&self.cf(CF_METADATA), META_KEY_TOTAL_SUPPLY, new_supply.to_le_bytes());
        }

        self.db.write(batch).map_err(|e| BgdError::Storage(e.to_string()))?;
        debug!(height, hash = %hex::encode(hash), txs = block.transactions.len(), "block written");
        Ok(())
    }

    // ── Block retrieval ───────────────────────────────────────────────────────

    /// Retrieve a full block by **chain height**.
    pub fn get_block_by_height(&self, height: u64) -> BgdResult<Option<Block>> {
        let raw = self.db
            .get_cf(&self.cf(CF_BLOCKS), height_key(height))
            .map_err(|e| BgdError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
    }

    /// Retrieve a full block by its **header hash**.
    ///
    /// Resolves hash → height via `block_index`, then reads from `blocks`.
    pub fn get_block_by_hash(&self, hash: &[u8; 32]) -> BgdResult<Option<Block>> {
        let Some(height) = self.hash_to_height(hash)? else { return Ok(None) };
        self.get_block_by_height(height)
    }

    // ── UTXO set ──────────────────────────────────────────────────────────────

    /// Look up an unspent transaction output.
    ///
    /// Returns `None` if the output has been spent or never existed.
    pub fn get_utxo(&self, tx_hash: &[u8; 32], index: u32) -> BgdResult<Option<TxOutput>> {
        let key = utxo_key(tx_hash, index);
        let raw = self.db
            .get_cf(&self.cf(CF_UTXO), key)
            .map_err(|e| BgdError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
    }

    /// Mark an output as spent by deleting it from the UTXO set.
    ///
    /// Called by the mempool's UTXO view adapter when a transaction is
    /// broadcast (optimistic spend) or by `insert_block`.
    pub fn spend_utxo(&self, tx_hash: &[u8; 32], index: u32) -> BgdResult<()> {
        let key = utxo_key(tx_hash, index);
        self.db
            .delete_cf(&self.cf(CF_UTXO), key)
            .map_err(|e| BgdError::Storage(e.to_string()))
    }

    // ── Chain state metadata ──────────────────────────────────────────────────

    /// Return the height of the current chain tip.
    ///
    /// Returns `0` if the database is empty (no genesis block yet).
    pub fn get_chain_height(&self) -> u64 {
        self.read_u64_be(CF_METADATA, META_KEY_CHAIN_HEIGHT)
            .unwrap_or_else(|e| { warn!("read chain_height: {e}"); 0 })
    }

    /// Return the total number of satoshis minted by coinbase transactions.
    ///
    /// Returns `0` if the database is empty.
    pub fn get_total_supply_mined(&self) -> u64 {
        self.read_u64_le(CF_METADATA, META_KEY_TOTAL_SUPPLY)
            .unwrap_or_else(|e| { warn!("read total_supply: {e}"); 0 })
    }

    /// Recompute `total_supply` by summing every coinbase output in the chain.
    ///
    /// Call this once after upgrading nodes that had the double-count bug.
    /// Safe to call at any time; the result is written atomically.
    pub fn repair_total_supply(&self) -> BgdResult<u64> {
        let tip = self.get_chain_height();
        let mut supply: u64 = 0;
        for h in 0..=tip {
            if let Some(block) = self.get_block_by_height(h)? {
                if let Some(cb) = block.coinbase() {
                    supply = supply.saturating_add(cb.outputs.iter().map(|o| o.amount).sum::<u64>());
                }
            }
        }
        let mut batch = WriteBatch::default();
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_TOTAL_SUPPLY, supply.to_le_bytes());
        self.db.write(batch).map_err(|e| BgdError::Storage(e.to_string()))?;
        info!(supply, tip, "total_supply repaired by scanning chain");
        Ok(supply)
    }

    /// Rebuild `CF_UTXO` and `CF_ADDR_UTXO` from scratch by replaying every
    /// stored block.
    ///
    /// Required after upgrading from a version where coinbase txids were not
    /// unique (duplicate txids overwrote each other in the UTXO set).
    /// Run with the node **stopped**.  Returns the number of unspent outputs.
    pub fn reindex_utxos(&self) -> BgdResult<u64> {
        let tip = self.get_chain_height();
        let mut batch = WriteBatch::default();

        // ── Step 1: clear existing UTXO entries ──────────────────────────────
        for cf_name in [CF_UTXO, CF_ADDR_UTXO] {
            let cf = self.cf(cf_name);
            let mut raw = self.db.raw_iterator_cf_opt(&cf, ReadOptions::default());
            raw.seek_to_first();
            let mut keys: Vec<Vec<u8>> = Vec::new();
            loop {
                if !raw.valid() { break; }
                if let Some(k) = raw.key() { keys.push(k.to_vec()); }
                raw.next();
            }
            for k in keys {
                batch.delete_cf(&self.cf(cf_name), k);
            }
        }

        // ── Step 2: replay all blocks ─────────────────────────────────────────
        let mut utxo_count: u64 = 0;
        for h in 0..=tip {
            if let Some(block) = self.get_block_by_height(h)? {
                for tx in &block.transactions {
                    let txid = tx.txid();
                    for (idx, output) in tx.outputs.iter().enumerate() {
                        let key  = utxo_key(&txid.0, idx as u32);
                        let akey = addr_utxo_key(&output.recipient_hash, &txid.0, idx as u32);
                        batch.put_cf(&self.cf(CF_UTXO),      key,  ser(output)?);
                        batch.put_cf(&self.cf(CF_ADDR_UTXO), akey, output.amount.to_le_bytes());
                        utxo_count += 1;
                    }
                    if !tx.is_coinbase() {
                        for input in &tx.inputs {
                            let key  = utxo_key(&input.prev_tx_hash.0, input.prev_output_idx as u32);
                            let akey = addr_utxo_key(&input.pubkey_hash, &input.prev_tx_hash.0, input.prev_output_idx as u32);
                            batch.delete_cf(&self.cf(CF_UTXO),      key);
                            batch.delete_cf(&self.cf(CF_ADDR_UTXO), akey);
                            utxo_count = utxo_count.saturating_sub(1);
                        }
                    }
                }
            }
        }

        self.db.write(batch).map_err(|e| BgdError::Storage(e.to_string()))?;
        info!(utxo_count, tip, "UTXO index rebuilt");
        Ok(utxo_count)
    }

    // ── Chain reorganisation ──────────────────────────────────────────────────

    /// Replace all blocks above `fork_point` with `new_blocks`.
    ///
    /// The entire operation — rollback of old blocks **and** application of new
    /// ones — is committed as a single `WriteBatch`, so the database is never
    /// left in an intermediate state.
    ///
    /// ## Rollback
    ///
    /// For every block being removed (heights `fork_point+1` to
    /// `current_height`, newest first):
    /// * The block and its `block_index` entry are deleted.
    /// * All transactions in the block are removed from the `transactions` CF.
    /// * All outputs created by those transactions are deleted from `utxo`.
    /// * Outputs **spent** by those transactions are restored to `utxo`,
    ///   **provided** the source transaction is not itself part of the rollback
    ///   range (intra-fork UTXOs are simply removed).
    ///
    /// ## Application
    ///
    /// New blocks are appended exactly as in `insert_block`.
    pub fn reorganize_chain(&self, fork_point: u64, new_blocks: Vec<Block>) -> BgdResult<()> {
        let current_height = self.get_chain_height();

        // Nothing to do if the fork is at or beyond the current tip and no
        // new blocks are provided.
        if fork_point >= current_height && new_blocks.is_empty() {
            debug!(fork_point, "reorganize_chain: no-op");
            return Ok(());
        }

        // ── Phase 1: collect old blocks to roll back (read-only) ──────────────
        let mut old_blocks: Vec<Block> = Vec::new();
        for h in (fork_point + 1)..=current_height {
            match self.get_block_by_height(h)? {
                Some(b) => old_blocks.push(b),
                None    => {
                    warn!(height = h, "reorganize_chain: gap in chain, stopping rollback collection");
                    break;
                }
            }
        }

        // ── Phase 2: identify intra-fork txids ───────────────────────────────
        // UTXOs whose source transaction lives in the rollback range must NOT
        // be restored (they were created within the fork and must be deleted
        // along with everything else above the fork point).
        let fork_txids: HashSet<[u8; 32]> = old_blocks
            .iter()
            .flat_map(|b| b.transactions.iter().map(|tx| tx.txid().0))
            .collect();

        // ── Phase 3: pre-read UTXOs that need to be restored ─────────────────
        // We read from the DB before touching it so that the WriteBatch can
        // restore the correct bytes.
        let mut utxos_to_restore: Vec<([u8; 36], Vec<u8>)> = Vec::new();

        for block in &old_blocks {
            for tx in &block.transactions {
                if tx.is_coinbase() { continue; }
                for input in &tx.inputs {
                    let src_txid = input.prev_tx_hash.0;
                    // Skip if the source tx is also being rolled back.
                    if fork_txids.contains(&src_txid) { continue; }

                    let key = utxo_key(&src_txid, input.prev_output_idx as u32);
                    // Source tx is from before the fork — look it up.
                    match self.get_transaction(&input.prev_tx_hash)? {
                        Some(orig_tx) => {
                            let idx = input.prev_output_idx as usize;
                            if let Some(output) = orig_tx.outputs.get(idx) {
                                utxos_to_restore.push((key, ser(output)?));
                            } else {
                                warn!(
                                    txid = %hex::encode(src_txid),
                                    idx,
                                    "reorg: output index out of range during rollback"
                                );
                            }
                        }
                        None => {
                            warn!(
                                txid = %hex::encode(src_txid),
                                "reorg: source tx not found in transactions CF"
                            );
                        }
                    }
                }
            }
        }

        // ── Phase 4: compute supply delta ────────────────────────────────────
        let old_coinbase_sum: u64 = old_blocks
            .iter()
            .filter_map(|b| b.coinbase())
            .flat_map(|cb| cb.outputs.iter())
            .map(|o| o.amount)
            .sum();
        let new_coinbase_sum: u64 = new_blocks
            .iter()
            .filter_map(|b| b.coinbase())
            .flat_map(|cb| cb.outputs.iter())
            .map(|o| o.amount)
            .sum();
        let new_supply = self.get_total_supply_mined()
            .saturating_sub(old_coinbase_sum)
            .saturating_add(new_coinbase_sum);

        // ── Phase 5: build the atomic WriteBatch ──────────────────────────────
        let mut batch = WriteBatch::default();

        // Roll back old blocks (process newest-first for clarity, order doesn't
        // matter for WriteBatch atomicity).
        for block in old_blocks.iter().rev() {
            let height = block.height();
            let hash   = block.hash();

            batch.delete_cf(&self.cf(CF_BLOCKS),      height_key(height));
            batch.delete_cf(&self.cf(CF_BLOCK_INDEX), &hash);

            // If there was a checkpoint at this height, remove it too.
            if block.is_checkpoint() {
                batch.delete_cf(&self.cf(CF_CHECKPOINTS), height_key(height));
            }

            for tx in &block.transactions {
                let txid = tx.txid();
                batch.delete_cf(&self.cf(CF_TRANSACTIONS), &txid.0);
                // Delete all outputs that were created by this tx.
                for idx in 0..tx.outputs.len() {
                    batch.delete_cf(&self.cf(CF_UTXO), utxo_key(&txid.0, idx as u32));
                }
            }
        }

        // Restore UTXOs that were spent by the rolled-back blocks.
        for (key, val) in utxos_to_restore {
            batch.put_cf(&self.cf(CF_UTXO), key, val);
        }

        // Apply new blocks.
        for block in &new_blocks {
            self.batch_write_block(&mut batch, block)?;
        }

        // Update chain-tip metadata.
        let new_tip = new_blocks.last().map(|b| b.height()).unwrap_or(fork_point);
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_CHAIN_HEIGHT, height_key(new_tip));
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_TOTAL_SUPPLY, new_supply.to_le_bytes());
        if let Some(tip_hash) = new_blocks.last().map(|b| b.hash()) {
            batch.put_cf(&self.cf(CF_METADATA), META_KEY_BEST_HASH, &tip_hash);
        }

        self.db.write(batch).map_err(|e| BgdError::Storage(e.to_string()))?;

        info!(
            fork_point,
            rolled_back = old_blocks.len(),
            applied     = new_blocks.len(),
            new_tip,
            "chain reorganisation committed"
        );
        Ok(())
    }

    // ── Transaction retrieval ─────────────────────────────────────────────────

    /// Look up a transaction by its id.
    pub fn get_transaction(&self, txid: &TxId) -> BgdResult<Option<Transaction>> {
        let raw = self.db
            .get_cf(&self.cf(CF_TRANSACTIONS), &txid.0)
            .map_err(|e| BgdError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
    }

    // ── Validators (raw bytes API) ────────────────────────────────────────────

    /// Store a serialised validator record.
    ///
    /// The caller (consensus / node) is responsible for serialising the
    /// `Validator` struct into `data` before calling this method.
    pub fn write_validator(&self, pubkey_hash: &[u8; 20], data: &[u8]) -> BgdResult<()> {
        self.db
            .put_cf(&self.cf(CF_VALIDATORS), pubkey_hash, data)
            .map_err(|e| BgdError::Storage(e.to_string()))
    }

    /// Retrieve a raw serialised validator record.
    pub fn get_validator(&self, pubkey_hash: &[u8; 20]) -> BgdResult<Option<Vec<u8>>> {
        self.db
            .get_cf(&self.cf(CF_VALIDATORS), pubkey_hash)
            .map_err(|e| BgdError::Storage(e.to_string()))
    }

    /// Iterate all validator records, returning raw `(pubkey_hash, data)` pairs.
    ///
    /// The caller is responsible for deserialising `data` (typically bincode).
    pub fn list_validators(&self) -> BgdResult<Vec<([u8; 20], Vec<u8>)>> {
        let cf = self.cf(CF_VALIDATORS);
        let iter = self.db.iterator_cf(&cf, rocksdb::IteratorMode::Start);
        let mut out = Vec::new();
        for item in iter {
            let (k, v) = item.map_err(|e| BgdError::Storage(e.to_string()))?;
            if k.len() == 20 {
                let mut key = [0u8; 20];
                key.copy_from_slice(&k);
                out.push((key, v.to_vec()));
            }
        }
        Ok(out)
    }

    // ── Finality checkpoints (raw bytes API) ──────────────────────────────────

    /// Persist a serialised `FinalityCheckpoint` for the given height.
    ///
    /// The caller serialises the checkpoint (e.g. with `bincode`) before
    /// calling this; the storage crate is independent of `bgd-consensus`.
    pub fn write_checkpoint(&self, height: u64, data: &[u8]) -> BgdResult<()> {
        self.db
            .put_cf(&self.cf(CF_CHECKPOINTS), height_key(height), data)
            .map_err(|e| BgdError::Storage(e.to_string()))
    }

    /// Retrieve the raw bytes of a stored `FinalityCheckpoint`.
    pub fn get_checkpoint(&self, height: u64) -> BgdResult<Option<Vec<u8>>> {
        self.db
            .get_cf(&self.cf(CF_CHECKPOINTS), height_key(height))
            .map_err(|e| BgdError::Storage(e.to_string()))
    }

    // ── Metadata helpers ──────────────────────────────────────────────────────

    /// Height of the chain tip.  Wraps `get_chain_height` in a `BgdResult`
    /// for uniform `?`-chaining in callers.
    pub fn best_height(&self) -> BgdResult<u64> {
        Ok(self.get_chain_height())
    }

    /// Hash of the block at `height`, or `None` if the height is not yet mined.
    pub fn get_hash_at_height(&self, height: u64) -> BgdResult<Option<Hash256>> {
        let block = self.get_block_by_height(height)?;
        Ok(block.map(|b| Hash256(b.hash())))
    }

    /// Look up a block by its header hash (thin wrapper over `get_block_by_hash`).
    pub fn get_block(&self, hash: &Hash256) -> BgdResult<Option<Block>> {
        self.get_block_by_hash(&hash.0)
    }

    /// Hash of the best (highest confirmed) block.
    pub fn best_hash(&self) -> BgdResult<Option<Hash256>> {
        let Some(bytes) = self.db
            .get_cf(&self.cf(CF_METADATA), META_KEY_BEST_HASH)
            .map_err(|e| BgdError::Storage(e.to_string()))? else { return Ok(None) };

        if bytes.len() != 32 {
            return Err(BgdError::Storage("best_hash: corrupt value".into()));
        }
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&bytes);
        Ok(Some(Hash256(arr)))
    }

    /// Write an arbitrary metadata value.
    pub fn set_metadata(&self, key: &[u8], value: &[u8]) -> BgdResult<()> {
        self.db
            .put_cf(&self.cf(CF_METADATA), key, value)
            .map_err(|e| BgdError::Storage(e.to_string()))
    }

    /// Read an arbitrary metadata value.
    pub fn get_metadata(&self, key: &[u8]) -> BgdResult<Option<Vec<u8>>> {
        self.db
            .get_cf(&self.cf(CF_METADATA), key)
            .map_err(|e| BgdError::Storage(e.to_string()))
    }

    // ── UtxoView bridge ───────────────────────────────────────────────────────

    /// Returns `true` iff the output exists in the UTXO set (not yet spent).
    ///
    /// Used by the mempool's `UtxoView` adapter; the node crate wraps
    /// `ChainDB` in a thin struct that implements `bgd_mempool::UtxoView`.
    pub fn is_utxo_unspent(&self, tx_hash: &[u8; 32], output_idx: u32) -> bool {
        let key = utxo_key(tx_hash, output_idx);
        matches!(
            self.db.get_cf(&self.cf(CF_UTXO), key),
            Ok(Some(_))
        )
    }

    /// Return all unspent outputs for a given 20-byte address hash.
    ///
    /// Returns `(txid, output_idx, amount)` triples for all unspent outputs
    /// owned by `addr`.
    ///
    /// Scans `CF_UTXO` directly (the authoritative unspent-output set) instead
    /// of the `CF_ADDR_UTXO` secondary index, which has had persistent issues
    /// with RocksDB prefix-extractor interaction returning only the first entry.
    /// For a testnet with thousands of blocks this full scan is fast enough.
    pub fn get_utxos_for_address(&self, addr: &[u8; 20]) -> BgdResult<Vec<(Hash256, u32, u64)>> {
        let cf = self.cf(CF_UTXO);
        let mut results = Vec::new();
        let mut raw = self.db.raw_iterator_cf_opt(&cf, ReadOptions::default());
        raw.seek_to_first();
        loop {
            if !raw.valid() { break; }
            let key = match raw.key() { Some(k) => k, None => break };
            if key.len() >= 36 {
                if let Some(val) = raw.value() {
                    if let Ok(output) = de::<TxOutput>(val) {
                        if &output.recipient_hash == addr {
                            let txid = Hash256(key[..32].try_into().unwrap());
                            let idx  = u32::from_le_bytes(key[32..36].try_into().unwrap());
                            results.push((txid, idx, output.amount));
                        }
                    }
                }
            }
            raw.next();
        }
        if let Err(e) = raw.status() {
            return Err(BgdError::Storage(e.to_string()));
        }
        Ok(results)
    }

    /// Sum of all unspent output amounts for a given 20-byte address hash.
    pub fn get_balance_for_address(&self, addr: &[u8; 20]) -> BgdResult<u64> {
        Ok(self.get_utxos_for_address(addr)?.iter().map(|(_, _, a)| a).sum())
    }

    // ── Internal helpers ──────────────────────────────────────────────────────

    /// Resolve a block hash to its chain height via the `block_index` CF.
    fn hash_to_height(&self, hash: &[u8; 32]) -> BgdResult<Option<u64>> {
        let Some(bytes) = self.db
            .get_cf(&self.cf(CF_BLOCK_INDEX), hash)
            .map_err(|e| BgdError::Storage(e.to_string()))? else { return Ok(None) };

        if bytes.len() != 8 {
            return Err(BgdError::Storage("block_index: corrupt height value".into()));
        }
        let arr: [u8; 8] = bytes[..8].try_into().unwrap();
        Ok(Some(u64::from_be_bytes(arr)))
    }

    /// Write a block and all its sub-records into an existing `WriteBatch`.
    ///
    /// Extracted so that both `insert_block` and `reorganize_chain` share the
    /// same logic without duplicating code.
    fn batch_write_block(&self, batch: &mut WriteBatch, block: &Block) -> BgdResult<()> {
        let height = block.height();
        let hash   = block.hash();

        batch.put_cf(&self.cf(CF_BLOCKS),      height_key(height), ser(block)?);
        batch.put_cf(&self.cf(CF_BLOCK_INDEX), &hash,               height_key(height));

        if block.is_genesis() {
            batch.put_cf(&self.cf(CF_METADATA), META_KEY_GENESIS_HASH, &hash);
        }

        for tx in &block.transactions {
            let txid = tx.txid();
            batch.put_cf(&self.cf(CF_TRANSACTIONS), &txid.0, ser(tx)?);

            for (idx, output) in tx.outputs.iter().enumerate() {
                batch.put_cf(&self.cf(CF_UTXO), utxo_key(&txid.0, idx as u32), ser(output)?);
                let akey = addr_utxo_key(&output.recipient_hash, &txid.0, idx as u32);
                batch.put_cf(&self.cf(CF_ADDR_UTXO), akey, output.amount.to_le_bytes());
            }

            if !tx.is_coinbase() {
                for input in &tx.inputs {
                    batch.delete_cf(
                        &self.cf(CF_UTXO),
                        utxo_key(&input.prev_tx_hash.0, input.prev_output_idx as u32),
                    );
                    batch.delete_cf(
                        &self.cf(CF_ADDR_UTXO),
                        addr_utxo_key(
                            &input.pubkey_hash,
                            &input.prev_tx_hash.0,
                            input.prev_output_idx as u32,
                        ),
                    );
                }
            }
        }

        Ok(())
    }

    /// Get a named column family handle, panicking if it was not opened.
    fn cf(&self, name: &str) -> Arc<rocksdb::BoundColumnFamily<'_>> {
        self.db
            .cf_handle(name)
            .unwrap_or_else(|| panic!("column family '{name}' not found — DB not initialised correctly"))
    }

    /// Read a u64 stored as 8-byte **big-endian** from a metadata CF.
    fn read_u64_be(&self, cf_name: &str, key: &[u8]) -> BgdResult<u64> {
        match self.db.get_cf(&self.cf(cf_name), key)
            .map_err(|e| BgdError::Storage(e.to_string()))?
        {
            Some(bytes) if bytes.len() == 8 => {
                let arr: [u8; 8] = bytes[..8].try_into().unwrap();
                Ok(u64::from_be_bytes(arr))
            }
            Some(_) => Err(BgdError::Storage(format!("{}: corrupt 8-byte value", hex::encode(key)))),
            None    => Ok(0),
        }
    }

    /// Read a u64 stored as 8-byte **little-endian** from a metadata CF.
    fn read_u64_le(&self, cf_name: &str, key: &[u8]) -> BgdResult<u64> {
        match self.db.get_cf(&self.cf(cf_name), key)
            .map_err(|e| BgdError::Storage(e.to_string()))?
        {
            Some(bytes) if bytes.len() == 8 => {
                let arr: [u8; 8] = bytes[..8].try_into().unwrap();
                Ok(u64::from_le_bytes(arr))
            }
            Some(_) => Err(BgdError::Storage(format!("{}: corrupt 8-byte value", hex::encode(key)))),
            None    => Ok(0),
        }
    }
}

// ── Backward-compat alias ─────────────────────────────────────────────────────

/// Backward-compatible alias — prefer [`ChainDB`] in new code.
pub type ChainStore = ChainDB;

// ── Per-CF option builder ─────────────────────────────────────────────────────

/// Build `Options` suitable for a single column family.
///
/// `write_buffer_mb` controls the per-CF write buffer size in MiB.
fn cf_opts(write_buffer_mb: usize) -> Options {
    let mut opts = Options::default();
    // Zstd offers the best compression ratio at reasonable CPU cost.
    // Falls back to Lz4 if the RocksDB build does not include Zstd.
    opts.set_compression_type(DBCompressionType::Zstd);
    opts.set_bottommost_compression_type(DBCompressionType::Zstd);
    opts.set_write_buffer_size(write_buffer_mb * 1024 * 1024);
    // Two write buffers in memory; the second can be filled while the first flushes.
    opts.set_max_write_buffer_number(2);
    opts
}

// ── Serialisation helpers ─────────────────────────────────────────────────────

fn ser<T: serde::Serialize>(value: &T) -> BgdResult<Vec<u8>> {
    bincode::serialize(value).map_err(|e| BgdError::Storage(e.to_string()))
}

fn de<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> BgdResult<T> {
    bincode::deserialize(bytes).map_err(|e| BgdError::Storage(e.to_string()))
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use bgd_core::{
        block::{Block, BlockHeader, ConsensusPhase},
        params::genesis_difficulty_target,
        transaction::{Transaction, TxFlags, TxInput, TxOutput},
        Hash256,
    };
    use tempfile::TempDir;

    // ── Helpers ───────────────────────────────────────────────────────────────

    fn open_tmp() -> (TempDir, ChainDB) {
        let dir = TempDir::new().unwrap();
        let db  = ChainDB::open(dir.path()).unwrap();
        (dir, db)
    }

    fn make_header(height: u64, prev_hash: [u8; 32]) -> BlockHeader {
        BlockHeader {
            version:          BlockHeader::VERSION,
            prev_hash,
            merkle_root:      [0u8; 32],
            timestamp:        1_742_000_000_000 + height * 30_000,
            height,
            difficulty_target: genesis_difficulty_target(),
            nonce:            0,
            phase:            ConsensusPhase::ProofOfWork,
        }
    }

    fn make_coinbase(height: u32, amount: u64) -> Transaction {
        Transaction::coinbase(height, amount, [0xAB; 20])
    }

    fn make_block(height: u64, prev_hash: [u8; 32], coinbase_amount: u64) -> Block {
        let cb = make_coinbase(height as u32, coinbase_amount);
        Block {
            header: make_header(height, prev_hash),
            transactions: vec![cb],
            validator_signatures: vec![],
        }
    }

    fn make_spend_tx(prev_txid: Hash256, prev_idx: u16, fee: u64) -> Transaction {
        Transaction {
            version:      Transaction::VERSION,
            flags:        TxFlags::empty(),
            inputs:       vec![TxInput {
                prev_tx_hash:    prev_txid,
                prev_output_idx: prev_idx,
                sequence:        0xFFFF_FFFF,
                pubkey_hash:     [0u8; 20],
                reserved:        0,
            }],
            outputs:      vec![TxOutput::new(1000, [0u8; 20])],
            lock_time:    0,
            fee,
            signatures:   vec![],
            coinbase_data: None,
        }
    }

    // ── open ──────────────────────────────────────────────────────────────────

    // ── Bincode diagnostics (run these first to isolate serialisation vs storage) ─

    #[test]
    fn bincode_block_roundtrip_no_rocksdb() {
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let bytes = bincode::serialize(&b0).unwrap();
        eprintln!("Block serialised to {} bytes", bytes.len());
        let decoded: Block = bincode::deserialize(&bytes).unwrap();
        assert_eq!(decoded.height(), 0);
        assert_eq!(decoded.hash(), b0.hash());
    }

    #[test]
    fn raw_put_get_large_value() {
        let (_dir, db) = open_tmp();
        let b0  = make_block(0, [0u8; 32], 5_000_000_000);
        let key = height_key(0);
        let val = bincode::serialize(&b0).unwrap();
        eprintln!("Storing {} bytes under key {:?}", val.len(), key);

        // Direct put (bypass WriteBatch to isolate).
        let cf = db.db.cf_handle(CF_BLOCKS).unwrap();
        db.db.put_cf(&cf, key, &val).unwrap();

        let got_cf = db.db.cf_handle(CF_BLOCKS).unwrap();
        let retrieved = db.db.get_cf(&got_cf, key).unwrap().unwrap();
        eprintln!("Retrieved {} bytes", retrieved.len());
        assert_eq!(val, retrieved, "raw put/get must be a lossless roundtrip");

        let decoded: Block = bincode::deserialize(&retrieved).unwrap();
        assert_eq!(decoded.height(), 0);
    }

    // ── open ──────────────────────────────────────────────────────────────────

    #[test]
    fn open_creates_db() {
        let (_dir, db) = open_tmp();
        assert_eq!(db.get_chain_height(), 0);
        assert_eq!(db.get_total_supply_mined(), 0);
    }

    #[test]
    fn reopen_restores_state() {
        let dir = TempDir::new().unwrap();
        {
            let db = ChainDB::open(dir.path()).unwrap();
            let b0 = make_block(0, [0u8; 32], 5_000_000_000);
            db.insert_block(&b0).unwrap();
        }
        // Reopen and verify state persisted.
        let db = ChainDB::open(dir.path()).unwrap();
        assert_eq!(db.get_chain_height(), 0); // genesis height is 0
        assert_eq!(db.get_total_supply_mined(), 5_000_000_000);
    }

    // ── insert_block ──────────────────────────────────────────────────────────

    #[test]
    fn insert_block_updates_metadata() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let b1 = make_block(1, b0.hash(), 5_000_000_000);
        db.insert_block(&b0).unwrap();
        db.insert_block(&b1).unwrap();
        assert_eq!(db.get_chain_height(), 1);
        assert_eq!(db.get_total_supply_mined(), 10_000_000_000);
    }

    #[test]
    fn insert_block_creates_utxos() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let cb_txid = b0.transactions[0].txid();
        db.insert_block(&b0).unwrap();

        let utxo = db.get_utxo(&cb_txid.0, 0).unwrap();
        assert!(utxo.is_some(), "coinbase UTXO must be created");
        assert_eq!(utxo.unwrap().amount, 5_000_000_000);
    }

    #[test]
    fn insert_block_spends_utxos() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let cb_txid = b0.transactions[0].txid();
        db.insert_block(&b0).unwrap();

        // Build a second block that spends the coinbase output.
        let spend = make_spend_tx(cb_txid, 0, 1_000);
        let b1 = Block {
            header:              make_header(1, b0.hash()),
            transactions:        vec![make_coinbase(1, 5_000_000_000), spend],
            validator_signatures: vec![],
        };
        db.insert_block(&b1).unwrap();

        assert!(db.get_utxo(&cb_txid.0, 0).unwrap().is_none(), "coinbase UTXO must be spent");
    }

    // ── get_block_by_height / get_block_by_hash ───────────────────────────────

    #[test]
    fn get_block_by_height_roundtrip() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        db.insert_block(&b0).unwrap();
        let fetched = db.get_block_by_height(0).unwrap().unwrap();
        assert_eq!(fetched.hash(), b0.hash());
    }

    #[test]
    fn get_block_by_height_missing() {
        let (_dir, db) = open_tmp();
        assert!(db.get_block_by_height(99).unwrap().is_none());
    }

    #[test]
    fn get_block_by_hash_roundtrip() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        db.insert_block(&b0).unwrap();
        let fetched = db.get_block_by_hash(&b0.hash()).unwrap().unwrap();
        assert_eq!(fetched.height(), 0);
    }

    #[test]
    fn get_block_by_hash_missing() {
        let (_dir, db) = open_tmp();
        assert!(db.get_block_by_hash(&[0xFF; 32]).unwrap().is_none());
    }

    // ── get_utxo / spend_utxo ─────────────────────────────────────────────────

    #[test]
    fn spend_utxo_removes_entry() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let cb_txid = b0.transactions[0].txid();
        db.insert_block(&b0).unwrap();

        db.spend_utxo(&cb_txid.0, 0).unwrap();
        assert!(db.get_utxo(&cb_txid.0, 0).unwrap().is_none());
    }

    #[test]
    fn is_utxo_unspent_reflects_state() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let cb_txid = b0.transactions[0].txid();
        db.insert_block(&b0).unwrap();

        assert!(db.is_utxo_unspent(&cb_txid.0, 0));
        db.spend_utxo(&cb_txid.0, 0).unwrap();
        assert!(!db.is_utxo_unspent(&cb_txid.0, 0));
    }

    // ── reorganize_chain ──────────────────────────────────────────────────────

    #[test]
    fn reorg_rolls_back_and_applies_new_chain() {
        let (_dir, db) = open_tmp();

        // Main chain: genesis → b1 → b2
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let b1_main = make_block(1, b0.hash(), 5_000_000_000);
        let b2_main = make_block(2, b1_main.hash(), 5_000_000_000);
        db.insert_block(&b0).unwrap();
        db.insert_block(&b1_main).unwrap();
        db.insert_block(&b2_main).unwrap();
        assert_eq!(db.get_chain_height(), 2);

        // Fork chain: genesis → b1' → b2' (different nonces → different hashes)
        let mut b1_fork_header = make_header(1, b0.hash());
        b1_fork_header.nonce = 999;
        let b1_fork = Block {
            header: b1_fork_header,
            transactions: vec![make_coinbase(1, 3_000_000_000)],
            validator_signatures: vec![],
        };
        let b2_fork = make_block(2, b1_fork.hash(), 3_000_000_000);

        // Reorg from fork_point = 0 (genesis).
        db.reorganize_chain(0, vec![b1_fork.clone(), b2_fork.clone()]).unwrap();

        assert_eq!(db.get_chain_height(), 2);
        // New tip is b2_fork.
        assert_eq!(db.best_hash().unwrap().unwrap().0, b2_fork.hash());

        // Old main-chain blocks must be gone.
        assert!(db.get_block_by_hash(&b1_main.hash()).unwrap().is_none());
        assert!(db.get_block_by_hash(&b2_main.hash()).unwrap().is_none());

        // New fork blocks must be present.
        let fetched = db.get_block_by_height(1).unwrap().unwrap();
        assert_eq!(fetched.hash(), b1_fork.hash());

        // Supply should reflect the fork coinbases (5G genesis + 3G + 3G).
        assert_eq!(db.get_total_supply_mined(), 5_000_000_000 + 3_000_000_000 * 2);
    }

    #[test]
    fn reorg_restores_spent_utxos() {
        let (_dir, db) = open_tmp();

        // b0: coinbase output A
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        let cb0_txid = b0.transactions[0].txid();
        db.insert_block(&b0).unwrap();

        // b1_main: spends output A
        let spend_a = make_spend_tx(cb0_txid, 0, 1_000);
        let b1_main = Block {
            header:              make_header(1, b0.hash()),
            transactions:        vec![make_coinbase(1, 5_000_000_000), spend_a],
            validator_signatures: vec![],
        };
        db.insert_block(&b1_main).unwrap();
        // Output A is spent on main chain.
        assert!(db.get_utxo(&cb0_txid.0, 0).unwrap().is_none());

        // Reorg: replace b1_main with b1_fork (does NOT spend output A).
        let mut b1_fork_header = make_header(1, b0.hash());
        b1_fork_header.nonce = 42;
        let b1_fork = Block {
            header:              b1_fork_header,
            transactions:        vec![make_coinbase(1, 5_000_000_000)],
            validator_signatures: vec![],
        };
        db.reorganize_chain(0, vec![b1_fork]).unwrap();

        // Output A must be restored since b1_main (which spent it) was rolled back.
        let restored = db.get_utxo(&cb0_txid.0, 0).unwrap();
        assert!(restored.is_some(), "UTXO A must be restored after reorg");
        assert_eq!(restored.unwrap().amount, 5_000_000_000);
    }

    #[test]
    fn reorg_noop_when_fork_at_tip() {
        let (_dir, db) = open_tmp();
        let b0 = make_block(0, [0u8; 32], 5_000_000_000);
        db.insert_block(&b0).unwrap();

        // fork_point == current_height, no new blocks → no-op
        db.reorganize_chain(0, vec![]).unwrap();
        assert_eq!(db.get_chain_height(), 0);
    }

    // ── Validators and checkpoints (raw bytes) ────────────────────────────────

    #[test]
    fn validator_write_read_roundtrip() {
        let (_dir, db) = open_tmp();
        let key  = [0x01u8; 20];
        let data = b"serialised_validator_bytes";
        db.write_validator(&key, data).unwrap();
        assert_eq!(db.get_validator(&key).unwrap().unwrap(), data);
    }

    #[test]
    fn checkpoint_write_read_roundtrip() {
        let (_dir, db) = open_tmp();
        let data = b"serialised_checkpoint_bytes";
        db.write_checkpoint(10, data).unwrap();
        assert_eq!(db.get_checkpoint(10).unwrap().unwrap(), data);
    }

    #[test]
    fn checkpoint_missing() {
        let (_dir, db) = open_tmp();
        assert!(db.get_checkpoint(999).unwrap().is_none());
    }

    // ── Metadata passthrough ──────────────────────────────────────────────────

    #[test]
    fn metadata_set_get_roundtrip() {
        let (_dir, db) = open_tmp();
        db.set_metadata(b"my_key", b"my_value").unwrap();
        assert_eq!(
            db.get_metadata(b"my_key").unwrap().unwrap(),
            b"my_value"
        );
    }
}
