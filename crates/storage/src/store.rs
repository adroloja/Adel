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
//!   storage crate remains independent of `adel-consensus`.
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

use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use parking_lot::Mutex;
use rocksdb::{
    BlockBasedOptions, ColumnFamilyDescriptor, DBCompressionType, Options, ReadOptions,
    WriteBatch, DB,
};
use tracing::{debug, info, warn};

use adel_consensus::ChainView;
use adel_core::{
    block::{Block, BlockHeader},
    error::{AdelError, AdelResult, ValidationError},
    params::MAX_REORG_DEPTH,
    transaction::{Transaction, TxId, TxOutput},
    Hash256, OutPoint, UtxoEntry, UtxoSource, U256,
};

use crate::schema::{
    addr_utxo_key, height_key, utxo_key, ALL_CFS,
    CF_ADDR_UTXO, CF_BLOCKS, CF_BLOCK_INDEX, CF_CHAIN_INDEX, CF_CHECKPOINTS, CF_METADATA,
    CF_SIDE_BLOCKS, CF_TRANSACTIONS, CF_UNDO, CF_UTXO, CF_VALIDATORS,
    META_KEY_BEST_HASH, META_KEY_CHAIN_HEIGHT,
    META_KEY_GENESIS_HASH, META_KEY_TOTAL_SUPPLY,
};

/// Most outputs returned by one address query.
pub const MAX_ADDRESS_UTXOS: usize = 10_000;

/// What happened to a block given to [`ChainDB::accept_block`].
#[derive(Debug)]
pub enum Accepted {
    /// Already stored; nothing changed.
    Duplicate,
    /// Stored on a branch that does not (yet) have the most work.
    SideChain,
    /// The active tip changed.  `disconnected` is non-empty on a reorg; both
    /// lists are in ascending height order.
    Tip {
        connected: Vec<Block>,
        disconnected: Vec<Block>,
    },
}

/// The spent outputs of one block.
type Undo = Vec<(OutPoint, UtxoEntry)>;

/// UTXO set as it will look once the pending batch is written.
struct Overlay<'a> {
    db: &'a ChainDB,
    /// `None` marks an output that no longer exists.
    changes: HashMap<OutPoint, Option<UtxoEntry>>,
}

impl UtxoSource for Overlay<'_> {
    fn utxo(&self, outpoint: &OutPoint) -> Option<UtxoEntry> {
        match self.changes.get(outpoint) {
            Some(change) => change.clone(),
            None => self.db.utxo(outpoint),
        }
    }
}

/// Headers of a side branch: the active chain up to `fork_height`, then `branch`.
struct BranchView<'a> {
    db: &'a ChainDB,
    fork_height: u64,
    branch: &'a [Block],
}

impl ChainView for BranchView<'_> {
    fn header_at(&self, height: u64) -> Option<BlockHeader> {
        if height <= self.fork_height {
            return self.db.header_at(height);
        }
        let idx = usize::try_from(height - self.fork_height - 1).ok()?;
        self.branch.get(idx).map(|b| b.header.clone())
    }
}

/// Expected number of hashes needed to meet `target`.
fn block_work(target: U256) -> U256 {
    match target.checked_add(U256::one()) {
        Some(next) => (!target / next).saturating_add(U256::one()),
        None => U256::one(),
    }
}

// ── ChainDB ───────────────────────────────────────────────────────────────────

/// Persistent blockchain storage backed by RocksDB.
///
/// Reads are concurrent.  Every change to the chain goes through `tip_lock`
/// and is committed as a single `WriteBatch`.
pub struct ChainDB {
    pub(crate) db: DB,
    chain_id: u32,
    tip_lock: Mutex<()>,
    /// Blocks that failed to connect, so they are not retried.
    invalid: Mutex<HashSet<[u8; 32]>>,
    /// Height → hash that the chain must have there.
    checkpoints: HashMap<u64, [u8; 32]>,
    /// Most blocks replaced by one reorganisation since the database was opened.
    max_reorg_depth: AtomicU64,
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
    ///
    /// `chain_id` is the network whose signatures this chain accepts.
    pub fn open(path: &Path, chain_id: u32) -> AdelResult<Self> {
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
                    CF_BLOCKS | CF_SIDE_BLOCKS => cf_opts(64),
                    CF_ADDR_UTXO => addr_utxo_opts.clone(),
                    _            => cf_opts(32),
                };
                ColumnFamilyDescriptor::new(name, opts)
            })
            .collect();

        let db = DB::open_cf_descriptors(&db_opts, path, cf_descriptors)
            .map_err(|e| AdelError::Storage(e.to_string()))?;

        info!(path = %path.display(), "ChainDB opened");
        Ok(ChainDB {
            db,
            chain_id,
            tip_lock: Mutex::new(()),
            invalid: Mutex::new(HashSet::new()),
            checkpoints: HashMap::new(),
            max_reorg_depth: AtomicU64::new(0),
        })
    }

    pub fn chain_id(&self) -> u32 {
        self.chain_id
    }

    /// Most blocks replaced by one reorganisation since the database was opened.
    pub fn max_reorg_depth(&self) -> u64 {
        self.max_reorg_depth.load(Ordering::Relaxed)
    }

    /// Require these blocks at these heights from now on.  Fails if the stored
    /// chain already contradicts one.
    pub fn set_checkpoints(&mut self, checkpoints: Vec<(u64, [u8; 32])>) -> AdelResult<()> {
        for &(height, hash) in &checkpoints {
            if let Some(stored) = self.get_block_by_height(height)? {
                if stored.hash() != hash {
                    return Err(AdelError::Storage(format!(
                        "the stored chain contradicts the checkpoint at height {height}; \
                         delete the database and resync"
                    )));
                }
            }
        }
        self.checkpoints = checkpoints.into_iter().collect();
        Ok(())
    }

    // ── Genesis ───────────────────────────────────────────────────────────────

    /// Write the genesis block into an empty database, or check that the
    /// database already holds this very genesis (and not another network's).
    pub fn init_genesis(&self, genesis: &Block) -> AdelResult<()> {
        let _guard = self.tip_lock.lock();
        if genesis.height() != 0 {
            return Err(AdelError::Storage("genesis must have height 0".into()));
        }
        let hash = genesis.hash();
        if let Some(stored) = self.get_block_by_height(0)? {
            if stored.hash() != hash {
                return Err(AdelError::Storage(
                    "this database belongs to another network or an older, incompatible \
                     format; delete it (or use another --db-path) and resync"
                        .into(),
                ));
            }
            return Ok(());
        }

        let mut batch = WriteBatch::default();
        let mut overlay = Overlay { db: self, changes: HashMap::new() };
        let mut supply = 0u64;
        for tx in &genesis.transactions {
            let txid = tx.txid();
            for (idx, output) in tx.outputs.iter().enumerate() {
                supply = supply.saturating_add(output.amount);
                overlay.changes.insert(
                    (txid, idx as u16),
                    Some(UtxoEntry { output: output.clone(), height: 0, coinbase: true }),
                );
            }
        }
        let work = block_work(genesis.header.difficulty_target);
        self.batch_put_active(&mut batch, genesis, &Vec::new())?;
        self.batch_put_chain_entry(&mut batch, &hash, 0, work)?;
        self.batch_put_utxos(&mut batch, &overlay)?;
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_GENESIS_HASH, hash);
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_CHAIN_HEIGHT, height_key(0));
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_BEST_HASH, hash);
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_TOTAL_SUPPLY, supply.to_le_bytes());
        self.commit(batch)
    }

    // ── Block acceptance and fork choice ──────────────────────────────────────

    /// Validate a block from any source and, if its branch now has the most
    /// accumulated work, make it the tip (reorganising if necessary).
    ///
    /// This is the only way a non-genesis block enters the database.
    pub fn accept_block(&self, block: &Block, now_ms: u64) -> AdelResult<Accepted> {
        let _guard = self.tip_lock.lock();
        let hash = block.hash();

        if self.chain_entry(&hash)?.is_some() {
            return Ok(Accepted::Duplicate);
        }
        if self.invalid.lock().contains(&hash) {
            return Err(ValidationError::Malformed("block already failed validation").into());
        }
        let (parent_height, parent_work) = self
            .chain_entry(&block.header.prev_hash)?
            .ok_or(AdelError::UnknownParent)?;
        let height = parent_height + 1;
        if block.header.height != height {
            return Err(ValidationError::BlockHeightMismatch {
                expected: height,
                got: block.header.height,
            }
            .into());
        }
        if self.checkpoints.get(&height).is_some_and(|&required| required != hash) {
            return Err(ValidationError::Malformed("block contradicts a checkpoint").into());
        }
        let tip_height = self.get_chain_height();
        if height.saturating_add(MAX_REORG_DEPTH) <= tip_height {
            return Err(AdelError::ReorgLimit);
        }

        // Header rules (difficulty, time, PoW) against this block's own branch.
        let (fork_height, mut branch) = self.branch_to(block.header.prev_hash)?;
        let view = BranchView { db: self, fork_height, branch: &branch };
        adel_consensus::validate_pow_block(&view, block, now_ms)?;

        let work = parent_work.saturating_add(block_work(block.header.difficulty_target));
        let tip_hash = self
            .best_hash()?
            .ok_or_else(|| AdelError::Storage("no genesis block".into()))?;
        let tip_work = self
            .chain_entry(&tip_hash.0)?
            .ok_or_else(|| AdelError::Storage("tip missing from chain index".into()))?
            .1;

        // Strictly more work wins; on a tie the block seen first stays.
        if work <= tip_work {
            let mut batch = WriteBatch::default();
            batch.put_cf(&self.cf(CF_SIDE_BLOCKS), hash, ser(block)?);
            self.batch_put_chain_entry(&mut batch, &hash, height, work)?;
            self.commit(batch)?;
            debug!(height, hash = %hex::encode(hash), "side-chain block stored");
            return Ok(Accepted::SideChain);
        }

        if tip_height.saturating_sub(fork_height) > MAX_REORG_DEPTH {
            return Err(AdelError::ReorgLimit);
        }
        branch.push(block.clone());
        self.switch_to(fork_height, branch, (hash, height, work))
    }

    /// Blocks from the active chain up to and including `hash`: the height of
    /// the fork point and the side blocks above it, oldest first.
    fn branch_to(&self, mut hash: [u8; 32]) -> AdelResult<(u64, Vec<Block>)> {
        let mut branch = Vec::new();
        loop {
            if let Some(height) = self.hash_to_height(&hash)? {
                branch.reverse();
                return Ok((height, branch));
            }
            let block = self
                .get_side_block(&hash)?
                .ok_or(AdelError::UnknownParent)?;
            hash = block.header.prev_hash;
            branch.push(block);
            if branch.len() as u64 > 2 * MAX_REORG_DEPTH {
                return Err(ValidationError::Malformed("side branch too long").into());
            }
        }
    }

    /// Disconnect every block above `fork_height`, connect `connect`, and
    /// commit everything at once.  Nothing is written if any block is invalid.
    fn switch_to(
        &self,
        fork_height: u64,
        connect: Vec<Block>,
        new_entry: ([u8; 32], u64, U256),
    ) -> AdelResult<Accepted> {
        let tip_height = self.get_chain_height();
        let mut batch = WriteBatch::default();
        let mut overlay = Overlay { db: self, changes: HashMap::new() };
        let mut supply = self.get_total_supply_mined();
        let mut disconnected = Vec::new();

        // Newest first, so outputs created and spent above the fork vanish.
        for height in (fork_height + 1..=tip_height).rev() {
            let block = self
                .get_block_by_height(height)?
                .ok_or_else(|| AdelError::Storage(format!("missing block {height}")))?;
            let hash = block.hash();
            let undo = self
                .get_undo(&hash)?
                .ok_or_else(|| AdelError::Storage(format!("missing undo data {height}")))?;
            for (outpoint, entry) in undo {
                overlay.changes.insert(outpoint, Some(entry));
            }
            for tx in &block.transactions {
                let txid = tx.txid();
                for idx in 0..tx.outputs.len() {
                    overlay.changes.insert((txid, idx as u16), None);
                }
                batch.delete_cf(&self.cf(CF_TRANSACTIONS), txid.0);
            }
            supply = supply.wrapping_sub(minted(&block));
            batch.delete_cf(&self.cf(CF_BLOCKS), height_key(height));
            batch.delete_cf(&self.cf(CF_BLOCK_INDEX), hash);
            batch.delete_cf(&self.cf(CF_UNDO), hash);
            batch.delete_cf(&self.cf(CF_CHECKPOINTS), height_key(height));
            batch.put_cf(&self.cf(CF_SIDE_BLOCKS), hash, ser(&block)?);
            disconnected.push(block);
        }
        disconnected.reverse();

        for block in &connect {
            let undo = match self.connect_to_overlay(block, &mut overlay) {
                Ok(undo) => undo,
                Err(e) => {
                    self.invalid.lock().insert(block.hash());
                    return Err(e);
                }
            };
            supply = supply.wrapping_add(minted(block));
            batch.delete_cf(&self.cf(CF_SIDE_BLOCKS), block.hash());
            self.batch_put_active(&mut batch, block, &undo)?;
        }

        let (hash, height, work) = new_entry;
        self.batch_put_chain_entry(&mut batch, &hash, height, work)?;
        self.batch_put_utxos(&mut batch, &overlay)?;
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_CHAIN_HEIGHT, height_key(height));
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_BEST_HASH, hash);
        batch.put_cf(&self.cf(CF_METADATA), META_KEY_TOTAL_SUPPLY, supply.to_le_bytes());
        self.commit(batch)?;

        self.max_reorg_depth.fetch_max(disconnected.len() as u64, Ordering::Relaxed);
        if !disconnected.is_empty() {
            info!(
                fork_height,
                rolled_back = disconnected.len(),
                applied = connect.len(),
                new_tip = height,
                "chain reorganisation committed"
            );
        }
        Ok(Accepted::Tip { connected: connect, disconnected })
    }

    /// Check every spend of `block` and apply it to `overlay`.
    fn connect_to_overlay(&self, block: &Block, overlay: &mut Overlay<'_>) -> AdelResult<Undo> {
        let height = block.height();
        let mut undo = Undo::new();
        let mut spent = HashSet::new();

        for tx in &block.transactions {
            if !tx.is_coinbase() {
                adel_consensus::check_transaction(tx, height, self.chain_id, overlay, &mut spent)?;
                for input in &tx.inputs {
                    let outpoint = (input.prev_tx_hash, input.prev_output_idx);
                    let entry = overlay
                        .utxo(&outpoint)
                        .ok_or_else(|| AdelError::Storage("spent output vanished".into()))?;
                    undo.push((outpoint, entry));
                    overlay.changes.insert(outpoint, None);
                }
            }
            let txid = tx.txid();
            for (idx, output) in tx.outputs.iter().enumerate() {
                let outpoint = (txid, idx as u16);
                if overlay.utxo(&outpoint).is_some() {
                    return Err(ValidationError::Malformed("duplicate transaction id").into());
                }
                overlay.changes.insert(
                    outpoint,
                    Some(UtxoEntry {
                        output: output.clone(),
                        height,
                        coinbase: tx.is_coinbase(),
                    }),
                );
            }
        }
        Ok(undo)
    }

    /// Write a batch and fsync the WAL: a power cut must not lose blocks the
    /// node already acknowledged to its peers (audit B-04).
    fn commit(&self, batch: WriteBatch) -> AdelResult<()> {
        let mut opts = rocksdb::WriteOptions::default();
        opts.set_sync(true);
        self.db
            .write_opt(batch, &opts)
            .map_err(|e| AdelError::Storage(e.to_string()))
    }

    fn batch_put_active(&self, batch: &mut WriteBatch, block: &Block, undo: &Undo) -> AdelResult<()> {
        let height = block.height();
        let hash = block.hash();
        batch.put_cf(&self.cf(CF_BLOCKS), height_key(height), ser(block)?);
        batch.put_cf(&self.cf(CF_BLOCK_INDEX), hash, height_key(height));
        batch.put_cf(&self.cf(CF_UNDO), hash, ser(undo)?);
        for tx in &block.transactions {
            batch.put_cf(&self.cf(CF_TRANSACTIONS), tx.txid().0, ser(tx)?);
        }
        Ok(())
    }

    fn batch_put_utxos(&self, batch: &mut WriteBatch, overlay: &Overlay<'_>) -> AdelResult<()> {
        for ((txid, idx), change) in &overlay.changes {
            let key = utxo_key(&txid.0, u32::from(*idx));
            match change {
                Some(entry) => {
                    batch.put_cf(&self.cf(CF_UTXO), key, ser(entry)?);
                    let akey = addr_utxo_key(&entry.output.recipient_hash, &txid.0, u32::from(*idx));
                    batch.put_cf(&self.cf(CF_ADDR_UTXO), akey, entry.output.amount.to_le_bytes());
                }
                None => {
                    // Outputs created and spent inside this batch are not on disk.
                    if let Some(old) = self.utxo(&(*txid, *idx)) {
                        let akey = addr_utxo_key(&old.output.recipient_hash, &txid.0, u32::from(*idx));
                        batch.delete_cf(&self.cf(CF_UTXO), key);
                        batch.delete_cf(&self.cf(CF_ADDR_UTXO), akey);
                    }
                }
            }
        }
        Ok(())
    }

    fn batch_put_chain_entry(
        &self,
        batch: &mut WriteBatch,
        hash: &[u8; 32],
        height: u64,
        work: U256,
    ) -> AdelResult<()> {
        let mut bytes = [0u8; 32];
        work.to_big_endian(&mut bytes);
        batch.put_cf(&self.cf(CF_CHAIN_INDEX), hash, ser(&(height, bytes))?);
        Ok(())
    }

    /// Height and cumulative work of any stored block.
    fn chain_entry(&self, hash: &[u8; 32]) -> AdelResult<Option<(u64, U256)>> {
        let raw = self.db
            .get_cf(&self.cf(CF_CHAIN_INDEX), hash)
            .map_err(|e| AdelError::Storage(e.to_string()))?;
        raw.map(|b| {
            let (height, work): (u64, [u8; 32]) = de(&b)?;
            Ok((height, U256::from_big_endian(&work)))
        })
        .transpose()
    }

    /// Cumulative proof of work of the active chain.
    pub fn get_chain_work(&self) -> AdelResult<U256> {
        match self.best_hash()? {
            Some(h) => Ok(self.chain_entry(&h.0)?.map(|e| e.1).unwrap_or_default()),
            None => Ok(U256::zero()),
        }
    }

    fn get_side_block(&self, hash: &[u8; 32]) -> AdelResult<Option<Block>> {
        let raw = self.db
            .get_cf(&self.cf(CF_SIDE_BLOCKS), hash)
            .map_err(|e| AdelError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
    }

    fn get_undo(&self, hash: &[u8; 32]) -> AdelResult<Option<Undo>> {
        let raw = self.db
            .get_cf(&self.cf(CF_UNDO), hash)
            .map_err(|e| AdelError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
    }

    /// Outputs that the active-chain block with this hash consumed.
    pub fn get_spent_outputs(&self, hash: &[u8; 32]) -> AdelResult<HashMap<OutPoint, UtxoEntry>> {
        Ok(self.get_undo(hash)?.unwrap_or_default().into_iter().collect())
    }

    // ── Block retrieval ───────────────────────────────────────────────────────

    /// Retrieve a full block by **chain height**.
    pub fn get_block_by_height(&self, height: u64) -> AdelResult<Option<Block>> {
        let raw = self.db
            .get_cf(&self.cf(CF_BLOCKS), height_key(height))
            .map_err(|e| AdelError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
    }

    /// Retrieve a full block by its **header hash**.
    ///
    /// Resolves hash → height via `block_index`, then reads from `blocks`.
    pub fn get_block_by_hash(&self, hash: &[u8; 32]) -> AdelResult<Option<Block>> {
        let Some(height) = self.hash_to_height(hash)? else { return Ok(None) };
        self.get_block_by_height(height)
    }

    // ── UTXO set ──────────────────────────────────────────────────────────────

    /// Look up an unspent transaction output.
    ///
    /// Returns `None` if the output has been spent or never existed.
    pub fn get_utxo(&self, tx_hash: &[u8; 32], index: u32) -> AdelResult<Option<TxOutput>> {
        Ok(self.get_utxo_entry(tx_hash, index)?.map(|e| e.output))
    }

    /// Like [`Self::get_utxo`], with the creation height and coinbase flag.
    pub fn get_utxo_entry(&self, tx_hash: &[u8; 32], index: u32) -> AdelResult<Option<UtxoEntry>> {
        let raw = self.db
            .get_cf(&self.cf(CF_UTXO), utxo_key(tx_hash, index))
            .map_err(|e| AdelError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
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

    // ── Transaction retrieval ─────────────────────────────────────────────────

    /// Look up a transaction by its id.
    pub fn get_transaction(&self, txid: &TxId) -> AdelResult<Option<Transaction>> {
        let raw = self.db
            .get_cf(&self.cf(CF_TRANSACTIONS), &txid.0)
            .map_err(|e| AdelError::Storage(e.to_string()))?;
        raw.map(|bytes| de(&bytes)).transpose()
    }

    // ── Validators (raw bytes API) ────────────────────────────────────────────

    /// Store a serialised validator record.
    ///
    /// The caller (consensus / node) is responsible for serialising the
    /// `Validator` struct into `data` before calling this method.
    pub fn write_validator(&self, pubkey_hash: &[u8; 20], data: &[u8]) -> AdelResult<()> {
        self.db
            .put_cf(&self.cf(CF_VALIDATORS), pubkey_hash, data)
            .map_err(|e| AdelError::Storage(e.to_string()))
    }

    /// Retrieve a raw serialised validator record.
    pub fn get_validator(&self, pubkey_hash: &[u8; 20]) -> AdelResult<Option<Vec<u8>>> {
        self.db
            .get_cf(&self.cf(CF_VALIDATORS), pubkey_hash)
            .map_err(|e| AdelError::Storage(e.to_string()))
    }

    /// Iterate all validator records, returning raw `(pubkey_hash, data)` pairs.
    ///
    /// The caller is responsible for deserialising `data` (typically bincode).
    pub fn list_validators(&self) -> AdelResult<Vec<([u8; 20], Vec<u8>)>> {
        let cf = self.cf(CF_VALIDATORS);
        let iter = self.db.iterator_cf(&cf, rocksdb::IteratorMode::Start);
        let mut out = Vec::new();
        for item in iter {
            let (k, v) = item.map_err(|e| AdelError::Storage(e.to_string()))?;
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
    /// calling this; the storage crate is independent of `adel-consensus`.
    pub fn write_checkpoint(&self, height: u64, data: &[u8]) -> AdelResult<()> {
        self.db
            .put_cf(&self.cf(CF_CHECKPOINTS), height_key(height), data)
            .map_err(|e| AdelError::Storage(e.to_string()))
    }

    /// Retrieve the raw bytes of a stored `FinalityCheckpoint`.
    pub fn get_checkpoint(&self, height: u64) -> AdelResult<Option<Vec<u8>>> {
        self.db
            .get_cf(&self.cf(CF_CHECKPOINTS), height_key(height))
            .map_err(|e| AdelError::Storage(e.to_string()))
    }

    // ── Metadata helpers ──────────────────────────────────────────────────────

    /// Height of the chain tip.  Wraps `get_chain_height` in a `AdelResult`
    /// for uniform `?`-chaining in callers.
    pub fn best_height(&self) -> AdelResult<u64> {
        Ok(self.get_chain_height())
    }

    /// Hash of the block at `height`, or `None` if the height is not yet mined.
    pub fn get_hash_at_height(&self, height: u64) -> AdelResult<Option<Hash256>> {
        let block = self.get_block_by_height(height)?;
        Ok(block.map(|b| Hash256(b.hash())))
    }

    /// Look up a block by its header hash (thin wrapper over `get_block_by_hash`).
    pub fn get_block(&self, hash: &Hash256) -> AdelResult<Option<Block>> {
        self.get_block_by_hash(&hash.0)
    }

    /// Hash of the best (highest confirmed) block.
    pub fn best_hash(&self) -> AdelResult<Option<Hash256>> {
        let Some(bytes) = self.db
            .get_cf(&self.cf(CF_METADATA), META_KEY_BEST_HASH)
            .map_err(|e| AdelError::Storage(e.to_string()))? else { return Ok(None) };

        if bytes.len() != 32 {
            return Err(AdelError::Storage("best_hash: corrupt value".into()));
        }
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&bytes);
        Ok(Some(Hash256(arr)))
    }

    /// Write an arbitrary metadata value.
    pub fn set_metadata(&self, key: &[u8], value: &[u8]) -> AdelResult<()> {
        self.db
            .put_cf(&self.cf(CF_METADATA), key, value)
            .map_err(|e| AdelError::Storage(e.to_string()))
    }

    /// Read an arbitrary metadata value.
    pub fn get_metadata(&self, key: &[u8]) -> AdelResult<Option<Vec<u8>>> {
        self.db
            .get_cf(&self.cf(CF_METADATA), key)
            .map_err(|e| AdelError::Storage(e.to_string()))
    }

    // ── UtxoView bridge ───────────────────────────────────────────────────────

    /// Returns `true` iff the output exists in the UTXO set (not yet spent).
    ///
    /// Used by the mempool's `UtxoView` adapter; the node crate wraps
    /// `ChainDB` in a thin struct that implements `adel_mempool::UtxoView`.
    pub fn is_utxo_unspent(&self, tx_hash: &[u8; 32], output_idx: u32) -> bool {
        let key = utxo_key(tx_hash, output_idx);
        matches!(
            self.db.get_cf(&self.cf(CF_UTXO), key),
            Ok(Some(_))
        )
    }

    /// Return up to [`MAX_ADDRESS_UTXOS`] unspent outputs of an address as
    /// `(txid, output_idx, amount)`.
    pub fn get_utxos_for_address(&self, addr: &[u8; 20]) -> AdelResult<Vec<(Hash256, u32, u64)>> {
        let mut results = Vec::new();
        self.for_each_address_utxo(addr, |txid, idx, amount| {
            results.push((txid, idx, amount));
            results.len() < MAX_ADDRESS_UTXOS
        })?;
        Ok(results)
    }

    /// Sum of all unspent output amounts for a given 20-byte address hash.
    pub fn get_balance_for_address(&self, addr: &[u8; 20]) -> AdelResult<u64> {
        let mut total = 0u64;
        self.for_each_address_utxo(addr, |_, _, amount| {
            total = total.saturating_add(amount);
            true
        })?;
        Ok(total)
    }

    /// Walk the address index, touching only this address's keys.
    fn for_each_address_utxo(
        &self,
        addr: &[u8; 20],
        mut visit: impl FnMut(Hash256, u32, u64) -> bool,
    ) -> AdelResult<()> {
        let cf = self.cf(CF_ADDR_UTXO);
        let mut opts = ReadOptions::default();
        // The CF has a prefix extractor; total-order seek plus an explicit
        // prefix check is correct regardless of it.
        opts.set_total_order_seek(true);
        let mut raw = self.db.raw_iterator_cf_opt(&cf, opts);
        raw.seek(addr);
        while let (Some(key), Some(value)) = (raw.key(), raw.value()) {
            if key.len() != 56 || !key.starts_with(addr) {
                break;
            }
            let mut txid = [0u8; 32];
            txid.copy_from_slice(&key[20..52]);
            let mut idx = [0u8; 4];
            idx.copy_from_slice(&key[52..]);
            let amount = <[u8; 8]>::try_from(value)
                .map_err(|_| AdelError::Storage("corrupt address index".into()))?;
            if !visit(Hash256(txid), u32::from_le_bytes(idx), u64::from_le_bytes(amount)) {
                break;
            }
            raw.next();
        }
        raw.status().map_err(|e| AdelError::Storage(e.to_string()))
    }

    // ── Internal helpers ──────────────────────────────────────────────────────

    /// Resolve a block hash to its chain height via the `block_index` CF.
    fn hash_to_height(&self, hash: &[u8; 32]) -> AdelResult<Option<u64>> {
        let Some(bytes) = self.db
            .get_cf(&self.cf(CF_BLOCK_INDEX), hash)
            .map_err(|e| AdelError::Storage(e.to_string()))? else { return Ok(None) };

        if bytes.len() != 8 {
            return Err(AdelError::Storage("block_index: corrupt height value".into()));
        }
        let arr: [u8; 8] = bytes[..8].try_into().unwrap();
        Ok(Some(u64::from_be_bytes(arr)))
    }

    /// Get a named column family handle, panicking if it was not opened.
    fn cf(&self, name: &str) -> Arc<rocksdb::BoundColumnFamily<'_>> {
        self.db
            .cf_handle(name)
            .unwrap_or_else(|| panic!("column family '{name}' not found — DB not initialised correctly"))
    }

    /// Read a u64 stored as 8-byte **big-endian** from a metadata CF.
    fn read_u64_be(&self, cf_name: &str, key: &[u8]) -> AdelResult<u64> {
        match self.db.get_cf(&self.cf(cf_name), key)
            .map_err(|e| AdelError::Storage(e.to_string()))?
        {
            Some(bytes) if bytes.len() == 8 => {
                let arr: [u8; 8] = bytes[..8].try_into().unwrap();
                Ok(u64::from_be_bytes(arr))
            }
            Some(_) => Err(AdelError::Storage(format!("{}: corrupt 8-byte value", hex::encode(key)))),
            None    => Ok(0),
        }
    }

    /// Read a u64 stored as 8-byte **little-endian** from a metadata CF.
    fn read_u64_le(&self, cf_name: &str, key: &[u8]) -> AdelResult<u64> {
        match self.db.get_cf(&self.cf(cf_name), key)
            .map_err(|e| AdelError::Storage(e.to_string()))?
        {
            Some(bytes) if bytes.len() == 8 => {
                let arr: [u8; 8] = bytes[..8].try_into().unwrap();
                Ok(u64::from_le_bytes(arr))
            }
            Some(_) => Err(AdelError::Storage(format!("{}: corrupt 8-byte value", hex::encode(key)))),
            None    => Ok(0),
        }
    }
}

// ── Backward-compat alias ─────────────────────────────────────────────────────

/// Backward-compatible alias — prefer [`ChainDB`] in new code.
pub type ChainStore = ChainDB;

/// Coins a block adds to circulation: coinbase outputs minus the fees it
/// recycles (the difference is the burned share).
fn minted(block: &Block) -> u64 {
    let coinbase = block.coinbase().map_or(0, |cb| {
        cb.outputs.iter().fold(0u64, |a, o| a.saturating_add(o.amount))
    });
    coinbase.wrapping_sub(block.total_fees())
}

impl UtxoSource for ChainDB {
    fn utxo(&self, outpoint: &OutPoint) -> Option<UtxoEntry> {
        match self.get_utxo_entry(&outpoint.0 .0, u32::from(outpoint.1)) {
            Ok(entry) => entry,
            Err(e) => {
                warn!("utxo view: {e}");
                None
            }
        }
    }
}

/// Headers of the active chain, for consensus rules (difficulty, MTP, seed).
impl adel_consensus::ChainView for ChainDB {
    fn header_at(&self, height: u64) -> Option<adel_core::block::BlockHeader> {
        match self.get_block_by_height(height) {
            Ok(b) => b.map(|b| b.header),
            Err(e) => {
                warn!(height, "chain view: read block: {e}");
                None
            }
        }
    }
}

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

fn ser<T: serde::Serialize>(value: &T) -> AdelResult<Vec<u8>> {
    bincode::serialize(value).map_err(|e| AdelError::Storage(e.to_string()))
}

fn de<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> AdelResult<T> {
    adel_core::codec::decode(bytes).map_err(|e| AdelError::Storage(e.to_string()))
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
