//! Finality tracking and committee-based checkpoint finalization.
//!
//! ## Protocol
//!
//! Every [`BFT_FINALITY_DEPTH`] (10) blocks a random committee is drawn from
//! the active validator set using a deterministic seed:
//!
//! ```text
//! seed = BLAKE3(prev_block_hash || checkpoint_height)
//! ```
//!
//! A block is **FINAL** once it accumulates `>2/3` Precommit signatures from
//! its committee.  The resulting [`FinalityCheckpoint`] is persisted on-chain
//! inside the next checkpoint block's `validator_signatures` field.
//!
//! ## Committee selection
//!
//! [`CommitteeSelector`] implements a deterministic partial Fisher-Yates
//! shuffle over the sorted active-validator list.  All honest nodes with the
//! same validator set and `prev_hash` converge on identical committees without
//! any coordination.

use std::collections::HashMap;

use adel_core::Hash256;
use tracing::info;

use super::vote::VotePool;
use crate::pos::staking::ValidatorSet;

// ── Constants ─────────────────────────────────────────────────────────────────

/// Maximum number of validators that form a single BFT committee.
///
/// Capping the committee keeps BFT overhead constant regardless of total
/// validator count.  If fewer validators are active, the whole set is used.
pub const COMMITTEE_SIZE: usize = 50;

// ── FinalityCheckpoint ────────────────────────────────────────────────────────

/// An immutable record of a finalized checkpoint block.
///
/// Created once `>2/3` of the committee has submitted valid Precommit votes
/// for the same block hash.  Stored in the chain state and broadcast to peers
/// as proof-of-finality.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FinalityCheckpoint {
    /// Hash of the finalized block.
    pub block_hash: Hash256,
    /// Height of the finalized block (must be a multiple of `BFT_FINALITY_DEPTH`).
    pub height: u64,
    /// BFT round in which `>2/3` precommits were collected.
    pub round: u32,
    /// Committee for this checkpoint: `BLAKE3(pubkey)[0..20]` per member.
    pub committee: Vec<[u8; 20]>,
    /// Collected Precommit signatures: `(voter_pubkey_hash_32, dilithium_sig)`.
    ///
    /// `voter_pubkey_hash_32` is `BLAKE3(dilithium_pubkey)` (32 bytes);
    /// the first 20 bytes match the corresponding `Validator::pubkey_hash`.
    pub signatures: Vec<([u8; 32], Vec<u8>)>,
}

impl FinalityCheckpoint {
    /// Number of signatures included in this checkpoint.
    pub fn signature_count(&self) -> usize {
        self.signatures.len()
    }

    /// Construct a checkpoint from a vote pool after the round is complete.
    ///
    /// Extracts all Precommit votes for `block_hash` and packages them with
    /// the committee that was used for this round.
    pub fn from_vote_pool(
        block_hash: Hash256,
        height: u64,
        round: u32,
        committee: Vec<[u8; 20]>,
        vote_pool: &VotePool,
    ) -> Self {
        let signatures = vote_pool
            .precommits_for(&block_hash)
            .iter()
            .map(|v| (v.voter_pubkey_hash, v.signature.clone()))
            .collect();
        FinalityCheckpoint { block_hash, height, round, committee, signatures }
    }
}

// ── CommitteeSelector ─────────────────────────────────────────────────────────

/// Deterministic BFT committee selection.
///
/// # Algorithm
///
/// ```text
/// candidates ← active validators, sorted by pubkey_hash (for determinism)
/// seed       ← BLAKE3(prev_block_hash || checkpoint_height_le64)
/// Perform a partial Fisher-Yates shuffle:
///   for i in 0..min(COMMITTEE_SIZE, |candidates|):
///       rnd  ← u64::from_le_bytes(current_seed[0..8])
///       j    ← i + (rnd % (n − i))
///       swap(candidates[i], candidates[j])
///       current_seed ← BLAKE3(current_seed)
/// Return candidates[0..take]
/// ```
///
/// The output is identical for all nodes that agree on the validator set and
/// the previous block hash.
pub struct CommitteeSelector;

impl CommitteeSelector {
    /// Select up to `size` committee members from `validators`.
    ///
    /// Returns an empty `Vec` if there are no active validators.
    pub fn select(
        validators: &ValidatorSet,
        prev_hash: &Hash256,
        checkpoint_height: u64,
        size: usize,
    ) -> Vec<[u8; 20]> {
        let active = validators.active_validators();
        if active.is_empty() {
            return vec![];
        }

        // Build a canonical sorted list for determinism across all nodes.
        let mut candidates: Vec<[u8; 20]> =
            active.iter().map(|v| v.pubkey_hash).collect();
        candidates.sort_unstable();

        let n = candidates.len();
        let take = size.min(n);

        // Partial Fisher-Yates shuffle seeded from prev_hash + height.
        let mut current_seed = Self::derive_seed(prev_hash, checkpoint_height);
        for i in 0..take {
            let rnd = u64::from_le_bytes(current_seed.0[..8].try_into().unwrap());
            let j = i + (rnd as usize % (n - i));
            candidates.swap(i, j);
            // Advance the seed for the next iteration.
            current_seed = Hash256::digest(&current_seed.0);
        }

        candidates[..take].to_vec()
    }

    fn derive_seed(prev_hash: &Hash256, height: u64) -> Hash256 {
        let mut buf = [0u8; 40];
        buf[..32].copy_from_slice(&prev_hash.0);
        buf[32..].copy_from_slice(&height.to_le_bytes());
        Hash256::digest(&buf)
    }
}

// ── FinalityTracker ───────────────────────────────────────────────────────────

/// Stores finalized checkpoints and answers finality queries.
#[derive(Debug, Default)]
pub struct FinalityTracker {
    /// height → FinalityCheckpoint
    checkpoints: HashMap<u64, FinalityCheckpoint>,
    /// Highest finalized height seen so far.
    highest_finalized: u64,
}

impl FinalityTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a newly finalized checkpoint.
    pub fn mark_finalized(&mut self, checkpoint: FinalityCheckpoint) {
        let h = checkpoint.height;
        if h > self.highest_finalized {
            self.highest_finalized = h;
        }
        info!(
            height = h,
            hash = %checkpoint.block_hash,
            sigs  = checkpoint.signature_count(),
            round = checkpoint.round,
            "checkpoint finalized"
        );
        self.checkpoints.insert(h, checkpoint);
    }

    /// `true` if `block_hash` has been recorded as finalized at `height`.
    pub fn is_finalized(&self, height: u64, block_hash: &Hash256) -> bool {
        self.checkpoints
            .get(&height)
            .map(|cp| &cp.block_hash == block_hash)
            .unwrap_or(false)
    }

    /// Height of the most recently finalized checkpoint (0 if none).
    pub fn highest_finalized_height(&self) -> u64 {
        self.highest_finalized
    }

    /// Full checkpoint record for `height`, or `None` if not yet finalized.
    pub fn get_checkpoint(&self, height: u64) -> Option<&FinalityCheckpoint> {
        self.checkpoints.get(&height)
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pos::staking::{Validator, ValidatorStatus};

    // ── Helpers ──────────────────────────────────────────────────────────────

    fn make_validator(id: u8, stake: u64) -> Validator {
        let mut hash = [0u8; 20];
        hash[0] = id;
        Validator {
            pubkey_hash: hash,
            pubkey: vec![id; 32],
            stake,
            reward_address: [0u8; 20],
            registered_at: 0,
            last_active: 0,
            blocks_proposed: 0,
            status: ValidatorStatus::Active,
        }
    }

    fn validator_set(count: usize) -> ValidatorSet {
        use adel_core::params::MIN_STAKE;
        let mut vs = ValidatorSet::new();
        for i in 0..count {
            vs.register(make_validator(i as u8, MIN_STAKE + i as u64)).unwrap();
        }
        vs
    }

    // ── CommitteeSelector ─────────────────────────────────────────────────────

    #[test]
    fn committee_capped_when_fewer_validators_than_size() {
        let vs = validator_set(5);
        let c = CommitteeSelector::select(&vs, &Hash256::ZERO, 10, COMMITTEE_SIZE);
        assert_eq!(c.len(), 5, "committee must equal the number of active validators");
    }

    #[test]
    fn committee_capped_at_requested_size() {
        let vs = validator_set(100);
        let c = CommitteeSelector::select(&vs, &Hash256::ZERO, 10, 10);
        assert_eq!(c.len(), 10);
    }

    #[test]
    fn committee_selection_is_deterministic() {
        let vs = validator_set(30);
        let c1 = CommitteeSelector::select(&vs, &Hash256::ZERO, 100, 20);
        let c2 = CommitteeSelector::select(&vs, &Hash256::ZERO, 100, 20);
        assert_eq!(c1, c2);
    }

    #[test]
    fn different_heights_produce_different_committees() {
        let vs = validator_set(30);
        let c1 = CommitteeSelector::select(&vs, &Hash256::ZERO, 10, 10);
        let c2 = CommitteeSelector::select(&vs, &Hash256::ZERO, 20, 10);
        assert_ne!(c1, c2, "different checkpoint heights must yield different committees");
    }

    #[test]
    fn different_prev_hashes_produce_different_committees() {
        let vs = validator_set(30);
        let h1 = Hash256([0x01; 32]);
        let h2 = Hash256([0x02; 32]);
        let c1 = CommitteeSelector::select(&vs, &h1, 10, 10);
        let c2 = CommitteeSelector::select(&vs, &h2, 10, 10);
        assert_ne!(c1, c2);
    }

    #[test]
    fn committee_members_are_all_known_validators() {
        let vs = validator_set(20);
        let known: std::collections::HashSet<[u8; 20]> =
            vs.active_validators().iter().map(|v| v.pubkey_hash).collect();
        let committee = CommitteeSelector::select(&vs, &Hash256::ZERO, 10, 15);
        for member in &committee {
            assert!(known.contains(member), "committee member {:?} unknown", member);
        }
    }

    #[test]
    fn committee_has_no_duplicates() {
        let vs = validator_set(20);
        let committee = CommitteeSelector::select(&vs, &Hash256::ZERO, 10, 15);
        let unique: std::collections::HashSet<[u8; 20]> = committee.iter().cloned().collect();
        assert_eq!(unique.len(), committee.len(), "committee must have no duplicate members");
    }

    #[test]
    fn empty_validator_set_gives_empty_committee() {
        let vs = ValidatorSet::new();
        let c = CommitteeSelector::select(&vs, &Hash256::ZERO, 10, 10);
        assert!(c.is_empty());
    }

    // ── FinalityCheckpoint ────────────────────────────────────────────────────

    #[test]
    fn checkpoint_from_vote_pool_collects_precommits() {
        use super::super::vote::{BftVote, VotePool, VoteType};

        let hash = Hash256([0xAB; 32]);
        let mut pool = VotePool::new();
        pool.add_precommit(BftVote {
            block_hash: hash,
            voter_pubkey_hash: [0x01; 32],
            round: 0,
            vote_type: VoteType::Precommit,
            signature: b"sig_a".to_vec(),
        });
        pool.add_precommit(BftVote {
            block_hash: hash,
            voter_pubkey_hash: [0x02; 32],
            round: 0,
            vote_type: VoteType::Precommit,
            signature: b"sig_b".to_vec(),
        });

        let cp = FinalityCheckpoint::from_vote_pool(hash, 10, 0, vec![], &pool);
        assert_eq!(cp.height, 10);
        assert_eq!(cp.block_hash, hash);
        assert_eq!(cp.signature_count(), 2);
    }

    // ── FinalityTracker ───────────────────────────────────────────────────────

    #[test]
    fn tracker_records_checkpoint_and_answers_queries() {
        let mut tracker = FinalityTracker::new();
        let hash = Hash256([0xAB; 32]);
        let cp = FinalityCheckpoint {
            block_hash: hash,
            height: 10,
            round: 0,
            committee: vec![],
            signatures: vec![],
        };
        tracker.mark_finalized(cp);
        assert!(tracker.is_finalized(10, &hash));
        assert!(!tracker.is_finalized(10, &Hash256([0x00; 32])));
        assert!(!tracker.is_finalized(20, &hash));
        assert_eq!(tracker.highest_finalized_height(), 10);
    }

    #[test]
    fn tracker_updates_highest_height() {
        let mut tracker = FinalityTracker::new();
        for &h in &[10u64, 30, 20] {
            tracker.mark_finalized(FinalityCheckpoint {
                block_hash: Hash256([h as u8; 32]),
                height: h,
                round: 0,
                committee: vec![],
                signatures: vec![],
            });
        }
        assert_eq!(tracker.highest_finalized_height(), 30);
    }
}
