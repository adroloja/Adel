//! Block, BlockHeader, ConsensusPhase, and BFT vote types.
//!
//! ## Wire sizes
//!
//! | Field                 | Bytes |
//! |-----------------------|-------|
//! | version (u32)         |     4 |
//! | prev_hash ([u8;32])   |    32 |
//! | merkle_root ([u8;32]) |    32 |
//! | timestamp (u64)       |     8 |
//! | height (u64)          |     8 |
//! | difficulty_target U256|    32 |
//! | nonce (u64)           |     8 |
//! | phase (enum, 1 word)  |     4 |
//! | **Header total**      |  ~128 |
//!
//! The `Block` body adds variable-length transaction and BFT-vote vectors.

use primitive_types::U256;
use serde::{Deserialize, Serialize};

use crate::{
    params::BFT_FINALITY_DEPTH,
    transaction::{Transaction, TxHash},
};

// ── U256 serde helpers ────────────────────────────────────────────────────────
//
// `primitive_types::U256` with serde uses `serialize_bytes` in binary mode,
// which adds a length prefix. To keep the block header a predictable size we
// always encode U256 as exactly 32 little-endian bytes.

mod u256_serde {
    use primitive_types::U256;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(val: &U256, s: S) -> Result<S::Ok, S::Error> {
        let mut bytes = [0u8; 32];
        val.to_little_endian(&mut bytes);
        if s.is_human_readable() {
            // JSON / human-readable → lowercase hex string
            use serde::Serialize;
            hex::encode(bytes).serialize(s)
        } else {
            // bincode → raw [u8; 32], no length prefix
            use serde::Serialize;
            bytes.serialize(s)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<U256, D::Error> {
        if d.is_human_readable() {
            use serde::Deserialize;
            let s = String::deserialize(d)?;
            let bytes =
                hex::decode(&s).map_err(|e| serde::de::Error::custom(e.to_string()))?;
            if bytes.len() != 32 {
                return Err(serde::de::Error::custom(format!(
                    "expected 32 hex bytes for U256, got {}",
                    bytes.len()
                )));
            }
            Ok(U256::from_little_endian(&bytes))
        } else {
            use serde::Deserialize;
            let bytes = <[u8; 32]>::deserialize(d)?;
            Ok(U256::from_little_endian(&bytes))
        }
    }
}

// ── ConsensusPhase ────────────────────────────────────────────────────────────

/// Identifies which consensus algorithm produced a block.
///
/// - `ProofOfWork` — block was mined via RandomX.
/// - `ProofOfStake` — block was proposed and signed by a registered validator
///   after the PoW→PoS transition has completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConsensusPhase {
    /// Mined block (Fase 1). A valid PoW block must satisfy
    /// `BLAKE3(header_bytes) <= difficulty_target`.
    ProofOfWork,
    /// Validated block (Fase 2). `difficulty_target` and `nonce` fields are
    /// unused; authentication is via `Block.validator_signatures`.
    ProofOfStake,
}

impl ConsensusPhase {
    pub fn is_pow(self) -> bool {
        self == ConsensusPhase::ProofOfWork
    }
    pub fn is_pos(self) -> bool {
        self == ConsensusPhase::ProofOfStake
    }
}

impl std::fmt::Display for ConsensusPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConsensusPhase::ProofOfWork  => write!(f, "PoW"),
            ConsensusPhase::ProofOfStake => write!(f, "PoS"),
        }
    }
}

// ── BlockHeader ───────────────────────────────────────────────────────────────

/// The canonical block header.
///
/// `block_hash = BLAKE3(canonical_bytes())` — the hash that PoW must beat and
/// that is stored as `prev_hash` in the next block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockHeader {
    /// Protocol version. Increment when introducing consensus-breaking changes.
    pub version: u32,

    /// BLAKE3 hash of the previous block's header.
    /// All zeros for the genesis block.
    pub prev_hash: [u8; 32],

    /// BLAKE3 Merkle root of all transactions in the block body.
    pub merkle_root: [u8; 32],

    /// Unix epoch timestamp in **milliseconds** when mining/proposing started.
    pub timestamp: u64,

    /// Block height (genesis = 0).
    pub height: u64,

    /// Proof-of-Work target. A block is valid iff its hash, interpreted as a
    /// 256-bit big-endian integer, is ≤ this value.
    /// Unused (set to U256::MAX) in PoS blocks.
    #[serde(with = "u256_serde")]
    pub difficulty_target: U256,

    /// Nonce iterated by the miner.
    /// Unused (set to 0) in PoS blocks.
    pub nonce: u64,

    /// Which consensus algorithm produced this block.
    pub phase: ConsensusPhase,
}

impl BlockHeader {
    pub const VERSION: u32 = 1;

    // ── Hash ─────────────────────────────────────────────────────────────────

    /// Compute `BLAKE3(canonical_bytes())`.
    ///
    /// For PoW blocks this is what must satisfy `hash <= difficulty_target`.
    /// For PoS blocks this is still the unique block identifier stored by peers.
    pub fn hash(&self) -> [u8; 32] {
        let bytes = self.canonical_bytes();
        *blake3::hash(&bytes).as_bytes()
    }

    /// Deterministic byte representation committed to by the hash.
    ///
    /// Field order (fixed):
    /// `version(4) | prev_hash(32) | merkle_root(32) | timestamp(8) |
    ///  height(8) | difficulty_target(32 LE) | nonce(8) | phase(1)`
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(125);
        buf.extend_from_slice(&self.version.to_le_bytes());
        buf.extend_from_slice(&self.prev_hash);
        buf.extend_from_slice(&self.merkle_root);
        buf.extend_from_slice(&self.timestamp.to_le_bytes());
        buf.extend_from_slice(&self.height.to_le_bytes());

        let mut diff = [0u8; 32];
        self.difficulty_target.to_little_endian(&mut diff);
        buf.extend_from_slice(&diff);

        buf.extend_from_slice(&self.nonce.to_le_bytes());
        buf.push(self.phase as u8);
        buf
    }

    // ── Predicates ───────────────────────────────────────────────────────────

    pub fn is_genesis(&self) -> bool {
        self.height == 0 && self.prev_hash == [0u8; 32]
    }

    pub fn is_checkpoint(&self) -> bool {
        self.height > 0 && self.height % BFT_FINALITY_DEPTH == 0
    }

    // ── PoW helpers ───────────────────────────────────────────────────────────

    /// True if the block hash satisfies the PoW difficulty target.
    pub fn meets_pow_target(&self) -> bool {
        if self.phase != ConsensusPhase::ProofOfWork {
            return false;
        }
        let hash = self.hash();
        let hash_as_u256 = U256::from_big_endian(&hash);
        hash_as_u256 <= self.difficulty_target
    }

    /// Build a PoW block template ready for nonce iteration.
    pub fn new_pow(
        prev_hash: [u8; 32],
        merkle_root: [u8; 32],
        timestamp: u64,
        height: u64,
        difficulty_target: U256,
    ) -> Self {
        BlockHeader {
            version: Self::VERSION,
            prev_hash,
            merkle_root,
            timestamp,
            height,
            difficulty_target,
            nonce: 0,
            phase: ConsensusPhase::ProofOfWork,
        }
    }

    /// Build a PoS block template.
    pub fn new_pos(
        prev_hash: [u8; 32],
        merkle_root: [u8; 32],
        timestamp: u64,
        height: u64,
    ) -> Self {
        BlockHeader {
            version: Self::VERSION,
            prev_hash,
            merkle_root,
            timestamp,
            height,
            difficulty_target: U256::MAX,
            nonce: 0,
            phase: ConsensusPhase::ProofOfStake,
        }
    }
}

// ── BFT vote types ────────────────────────────────────────────────────────────

/// Discriminant for a BFT vote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum BftVoteType {
    Prevote   = 0x01,
    Precommit = 0x02,
}

/// A single BFT signature included in every checkpoint block.
///
/// Wire size: 32 + ~3,293 + 4 + 1 ≈ **3,330 bytes**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BftSignature {
    /// `BLAKE3(dilithium3_pk)` — 32 bytes, identifies the voting validator.
    pub validator_pubkey_hash: [u8; 32],
    /// Dilithium3 detached signature (~3,293 bytes) over the checkpoint block hash.
    pub signature: Vec<u8>,
    /// BFT round in which this vote was cast.
    pub round: u32,
    /// Whether this is a prevote or precommit.
    pub vote_type: BftVoteType,
}

impl BftSignature {
    /// Bytes the validator signs: `BLAKE3(block_hash || round || vote_type)`.
    pub fn signing_bytes(block_hash: &[u8; 32], round: u32, vote_type: BftVoteType) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(block_hash);
        h.update(&round.to_le_bytes());
        h.update(&[vote_type as u8]);
        *h.finalize().as_bytes()
    }
}

// ── Block ─────────────────────────────────────────────────────────────────────

/// A complete block: header + transactions + BFT checkpoint votes.
///
/// BFT signatures are only present on checkpoint blocks
/// (`height % BFT_FINALITY_DEPTH == 0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub header: BlockHeader,
    pub transactions: Vec<Transaction>,
    /// BFT committee signatures for finality (non-empty on checkpoint blocks).
    pub validator_signatures: Vec<BftSignature>,
}

impl Block {
    /// BLAKE3 hash of the block header.
    pub fn hash(&self) -> [u8; 32] {
        self.header.hash()
    }

    pub fn height(&self) -> u64 {
        self.header.height
    }

    pub fn is_genesis(&self) -> bool {
        self.header.is_genesis()
    }

    pub fn is_checkpoint(&self) -> bool {
        self.header.is_checkpoint()
    }

    /// Recompute the Merkle root from this block's transactions and compare
    /// it against `header.merkle_root`. Returns `true` if they match.
    pub fn verify_merkle_root(&self) -> bool {
        let tx_hashes: Vec<TxHash> =
            self.transactions.iter().map(|tx| tx.wtxid()).collect();
        let computed = crate::merkle::compute_merkle_root(&tx_hashes);
        self.header.merkle_root == computed.0
    }

    /// Merkle root a header must declare for `transactions`.
    pub fn merkle_root_of(transactions: &[Transaction]) -> [u8; 32] {
        let leaves: Vec<TxHash> = transactions.iter().map(|tx| tx.wtxid()).collect();
        crate::merkle::compute_merkle_root(&leaves).0
    }

    /// Serialized (bincode) size in bytes, for block-size enforcement.
    pub fn approx_size(&self) -> usize {
        bincode::serialized_size(self).map_or(usize::MAX, |n| n as usize)
    }

    // ── Coinbase helpers ──────────────────────────────────────────────────────

    /// The coinbase transaction (always the first transaction, if present).
    pub fn coinbase(&self) -> Option<&Transaction> {
        self.transactions.first().filter(|tx| tx.is_coinbase())
    }

    /// Total fees collected from non-coinbase transactions.
    pub fn total_fees(&self) -> u64 {
        self.transactions.iter().skip(1).fold(0, |acc, tx| acc.saturating_add(tx.fee))
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::genesis_difficulty_target;

    fn dummy_header(height: u64, phase: ConsensusPhase) -> BlockHeader {
        BlockHeader {
            version: BlockHeader::VERSION,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: 1_742_000_000_000,
            height,
            difficulty_target: genesis_difficulty_target(),
            nonce: 0,
            phase,
        }
    }

    // ── ConsensusPhase ─────────────────────────────────────────────────────

    #[test]
    fn consensus_phase_predicates() {
        assert!(ConsensusPhase::ProofOfWork.is_pow());
        assert!(!ConsensusPhase::ProofOfWork.is_pos());
        assert!(ConsensusPhase::ProofOfStake.is_pos());
        assert!(!ConsensusPhase::ProofOfStake.is_pow());
    }

    #[test]
    fn consensus_phase_display() {
        assert_eq!(ConsensusPhase::ProofOfWork.to_string(),  "PoW");
        assert_eq!(ConsensusPhase::ProofOfStake.to_string(), "PoS");
    }

    // ── BlockHeader ────────────────────────────────────────────────────────

    #[test]
    fn header_hash_deterministic() {
        let h = dummy_header(0, ConsensusPhase::ProofOfWork);
        assert_eq!(h.hash(), h.hash());
    }

    #[test]
    fn header_hash_changes_with_nonce() {
        let mut h = dummy_header(1, ConsensusPhase::ProofOfWork);
        let hash0 = h.hash();
        h.nonce = 1;
        let hash1 = h.hash();
        assert_ne!(hash0, hash1);
    }

    #[test]
    fn header_hash_changes_with_phase() {
        let h_pow = dummy_header(1, ConsensusPhase::ProofOfWork);
        let h_pos = dummy_header(1, ConsensusPhase::ProofOfStake);
        assert_ne!(h_pow.hash(), h_pos.hash());
    }

    #[test]
    fn genesis_detection() {
        let h = dummy_header(0, ConsensusPhase::ProofOfWork);
        assert!(h.is_genesis());
        let h2 = dummy_header(1, ConsensusPhase::ProofOfWork);
        assert!(!h2.is_genesis());
    }

    #[test]
    fn checkpoint_detection() {
        assert!(!dummy_header(0,  ConsensusPhase::ProofOfWork).is_checkpoint());
        assert!(!dummy_header(1,  ConsensusPhase::ProofOfWork).is_checkpoint());
        assert!( dummy_header(10, ConsensusPhase::ProofOfWork).is_checkpoint());
        assert!(!dummy_header(11, ConsensusPhase::ProofOfWork).is_checkpoint());
        assert!( dummy_header(20, ConsensusPhase::ProofOfWork).is_checkpoint());
    }

    #[test]
    fn canonical_bytes_length() {
        // version(4) + prev_hash(32) + merkle_root(32) + timestamp(8)
        // + height(8) + difficulty(32) + nonce(8) + phase(1) = 125 bytes
        let h = dummy_header(0, ConsensusPhase::ProofOfWork);
        assert_eq!(h.canonical_bytes().len(), 125);
    }

    // ── U256 serde roundtrip ───────────────────────────────────────────────

    #[test]
    fn u256_bincode_roundtrip() {
        let h = dummy_header(42, ConsensusPhase::ProofOfWork);
        let encoded = bincode::serialize(&h).unwrap();
        let decoded: BlockHeader = bincode::deserialize(&encoded).unwrap();
        assert_eq!(h, decoded);
    }

    #[test]
    fn u256_json_roundtrip() {
        let h = dummy_header(42, ConsensusPhase::ProofOfWork);
        let json = serde_json::to_string(&h).unwrap();
        let decoded: BlockHeader = serde_json::from_str(&json).unwrap();
        assert_eq!(h.difficulty_target, decoded.difficulty_target);
    }

    // ── PoW target check ──────────────────────────────────────────────────

    #[test]
    fn easy_target_is_met() {
        // With difficulty_target = U256::MAX everything passes
        let mut h = dummy_header(1, ConsensusPhase::ProofOfWork);
        h.difficulty_target = U256::MAX;
        assert!(h.meets_pow_target());
    }

    #[test]
    fn pos_header_never_meets_pow_target() {
        let h = dummy_header(1, ConsensusPhase::ProofOfStake);
        assert!(!h.meets_pow_target());
    }

    // ── Block helpers ──────────────────────────────────────────────────────

    #[test]
    fn block_coinbase_fee_totals() {
        use crate::transaction::Transaction;
        let cb = Transaction::coinbase(0, 5_000_000_000, [0xAB; 20]);
        let block = Block {
            header: dummy_header(0, ConsensusPhase::ProofOfWork),
            transactions: vec![cb],
            validator_signatures: vec![],
        };
        assert!(block.coinbase().is_some());
        assert_eq!(block.total_fees(), 0);
    }
}
