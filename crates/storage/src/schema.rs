//! RocksDB column family names and key/value encoding helpers.
//!
//! ## Column family layout
//!
//! | CF            | Key                                          | Value                      |
//! |---------------|----------------------------------------------|----------------------------|
//! | `blocks`      | height(8 B, big-endian)                      | `Block` (bincode)          |
//! | `block_index` | block_hash(32 B)                             | height(8 B, big-endian)    |
//! | `transactions`| txid(32 B)                                   | `Transaction` (bincode)    |
//! | `utxo`        | txid(32 B) ‖ output_idx(4 B LE)              | `UtxoEntry` (bincode)      |
//! | `addr_utxo`   | addr_hash(20 B) ‖ txid(32 B) ‖ idx(4 B LE)  | amount(8 B LE)             |
//! | `validators`  | pubkey_hash(20 B)                            | raw bytes (caller-encoded) |
//! | `metadata`    | arbitrary string key                         | raw bytes                  |
//! | `checkpoints` | height(8 B, big-endian)                      | raw bytes (caller-encoded) |

// ── Column family names ───────────────────────────────────────────────────────

pub const CF_BLOCKS:       &str = "blocks";
pub const CF_BLOCK_INDEX:  &str = "block_index";
pub const CF_TRANSACTIONS: &str = "transactions";
pub const CF_UTXO:         &str = "utxo";
/// Address-to-UTXO index: fast lookup of all UTXOs owned by an address.
pub const CF_ADDR_UTXO:    &str = "addr_utxo";
pub const CF_VALIDATORS:   &str = "validators";
pub const CF_METADATA:     &str = "metadata";
pub const CF_CHECKPOINTS:  &str = "checkpoints";

/// Blocks known to be valid-looking (PoW checked) but not on the active chain.
pub const CF_SIDE_BLOCKS:  &str = "side_blocks";
/// block_hash → (height, cumulative work) for every stored block.
pub const CF_CHAIN_INDEX:  &str = "chain_index";
/// block_hash → outputs the block spent, needed to disconnect it.
pub const CF_UNDO:         &str = "undo";

/// All column families that must be opened on DB start.
pub const ALL_CFS: &[&str] = &[
    CF_BLOCKS,
    CF_BLOCK_INDEX,
    CF_TRANSACTIONS,
    CF_UTXO,
    CF_ADDR_UTXO,
    CF_VALIDATORS,
    CF_METADATA,
    CF_CHECKPOINTS,
    CF_SIDE_BLOCKS,
    CF_CHAIN_INDEX,
    CF_UNDO,
];

// ── Key encoding helpers ──────────────────────────────────────────────────────

/// Encode a block height as an 8-byte **big-endian** key.
///
/// Big-endian ensures that `BTreeMap`-style iteration over RocksDB returns
/// blocks in ascending height order.
#[inline]
pub fn height_key(height: u64) -> [u8; 8] {
    height.to_be_bytes()
}

/// Encode a UTXO key: `txid(32 B) ‖ output_idx(4 B little-endian)` = 36 bytes.
///
/// `output_idx` is stored as `u32 LE` to allow indices up to 4 billion.
/// The `TxInput::prev_output_idx` field is `u16`; callers widen it before
/// passing it here.
#[inline]
pub fn utxo_key(txid: &[u8; 32], output_idx: u32) -> [u8; 36] {
    let mut key = [0u8; 36];
    key[..32].copy_from_slice(txid);
    key[32..].copy_from_slice(&output_idx.to_le_bytes());
    key
}

/// Encode an address-UTXO index key:
/// `addr_hash(20 B) ‖ txid(32 B) ‖ output_idx(4 B LE)` = 56 bytes.
///
/// The 20-byte address prefix enables efficient `prefix_iterator` scans to
/// retrieve all UTXOs owned by a given address.
#[inline]
pub fn addr_utxo_key(addr: &[u8; 20], txid: &[u8; 32], output_idx: u32) -> [u8; 56] {
    let mut key = [0u8; 56];
    key[..20].copy_from_slice(addr);
    key[20..52].copy_from_slice(txid);
    key[52..].copy_from_slice(&output_idx.to_le_bytes());
    key
}

// ── Well-known metadata keys ──────────────────────────────────────────────────

/// Best (highest) block height confirmed in the DB.
pub const META_KEY_CHAIN_HEIGHT: &[u8] = b"chain_height";

/// Hash of the best block (32 raw bytes).
pub const META_KEY_BEST_HASH:    &[u8] = b"best_hash";

/// Hash of the genesis block (32 raw bytes).
pub const META_KEY_GENESIS_HASH: &[u8] = b"genesis_hash";

/// Total coinbase supply minted (satoshis, u64 LE).
pub const META_KEY_TOTAL_SUPPLY: &[u8] = b"total_supply";

/// Current consensus phase discriminant (u8: 0=PoW, 1=PoS).
pub const META_KEY_CHAIN_PHASE:  &[u8] = b"chain_phase";
