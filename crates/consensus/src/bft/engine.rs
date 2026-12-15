//! Simplified BFT consensus engine (Tendermint-inspired).
//!
//! ## Round lifecycle
//!
//! ```text
//! PROPOSE → PREVOTE → PRECOMMIT → COMMIT
//! ```
//!
//! Each phase has a [`BFT_PHASE_TIMEOUT_MS`] timeout.  When `>2/3` of the
//! committee has prevoted and then precommitted the same block hash, the engine
//! returns [`BftOutcome::Finalized`] and a [`FinalityCheckpoint`] can be built
//! by calling [`BftEngine::build_checkpoint`].
//!
//! ## Committee filtering
//!
//! When a non-empty committee is set (via [`BftEngine::new_with_committee`]),
//! votes from validators that are not committee members are silently dropped.
//! This prevents Sybil attacks during the PoS phase.  Pre-PoS engines
//! (constructed with [`BftEngine::new`]) accept votes from any source.

use std::collections::{HashMap, HashSet};

use adel_core::{
    params::{BFT_PHASE_TIMEOUT_MS, BFT_QUORUM_DENOMINATOR, BFT_QUORUM_NUMERATOR},
    Hash256,
};
use tracing::{debug, info, warn};

use super::finality::FinalityCheckpoint;
use super::vote::{BftVote, VotePool, VoteType};

// ── Phase enum ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BftPhase {
    Propose,
    Prevote,
    Precommit,
    Commit,
}

// ── Outcome ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BftOutcome {
    /// The checkpoint block was finalized (quorum of precommits reached).
    Finalized(Hash256),
    /// Phase timed out or not enough votes — increment round and retry.
    RoundFailed,
}

// ── Engine ────────────────────────────────────────────────────────────────────

/// BFT state machine for a single checkpoint round.
///
/// Instantiate once per `BFT_FINALITY_DEPTH`-block boundary, feed it votes
/// with [`receive_vote`][Self::receive_vote], and poll
/// [`try_advance`][Self::try_advance] after each vote.
#[derive(Debug)]
pub struct BftEngine {
    /// Block height being finalized (must be a BFT checkpoint height).
    pub checkpoint_height: u64,
    /// Current BFT round (increments on timeout).
    pub round: u32,
    /// Current phase within the round.
    pub phase: BftPhase,
    /// Votes received so far.
    pub vote_pool: VotePool,
    /// Total number of validators (used to compute the quorum threshold).
    pub validator_count: usize,
    /// Timeout per phase (milliseconds).
    pub phase_timeout_ms: u64,
    /// Committee for this checkpoint: `BLAKE3(pubkey)[0..20]` per member.
    ///
    /// Empty = no filtering (used before PoS is active).
    /// Non-empty = votes from non-members are rejected.
    /// Stored as a `HashSet` for O(1) constant-time membership checks,
    /// which prevents timing side-channels that could reveal membership.
    pub committee: HashSet<[u8; 20]>,

    /// Full Dilithium3 public keys for each committee member, keyed by the
    /// 20-byte pubkey hash.  When populated (via
    /// [`new_with_committee_verified`]), every incoming vote has its
    /// signature cryptographically verified before being accepted.
    pub committee_pubkeys: HashMap<[u8; 20], Vec<u8>>,
}

impl BftEngine {
    /// Create an engine without committee filtering (pre-PoS / test mode).
    pub fn new(checkpoint_height: u64, validator_count: usize) -> Self {
        BftEngine {
            checkpoint_height,
            round: 0,
            phase: BftPhase::Propose,
            vote_pool: VotePool::new(),
            validator_count,
            phase_timeout_ms: BFT_PHASE_TIMEOUT_MS,
            committee: HashSet::new(),
            committee_pubkeys: HashMap::new(),
        }
    }

    /// Create an engine that filters by committee membership but does **not**
    /// cryptographically verify vote signatures.
    ///
    /// **Prefer [`new_with_committee_verified`] in production code.**
    /// This constructor is retained for contexts where the caller has not yet
    /// associated full public keys with committee members (e.g. tests).
    pub fn new_with_committee(checkpoint_height: u64, committee: Vec<[u8; 20]>) -> Self {
        let n = committee.len();
        BftEngine {
            checkpoint_height,
            round: 0,
            phase: BftPhase::Propose,
            vote_pool: VotePool::new(),
            validator_count: n,
            phase_timeout_ms: BFT_PHASE_TIMEOUT_MS,
            committee: committee.into_iter().collect(),
            committee_pubkeys: HashMap::new(),
        }
    }

    /// Create an engine that filters by committee membership **and** verifies
    /// every vote's Dilithium3 signature against the member's stored public key.
    ///
    /// This is the production constructor.  Each entry is a
    /// `(pubkey_hash: [u8;20], dilithium3_pubkey: Vec<u8>)` pair.
    ///
    /// Votes with invalid, empty, or mismatched signatures are silently
    /// rejected, preventing any node from forging votes on behalf of a
    /// legitimate committee member.
    pub fn new_with_committee_verified(
        checkpoint_height: u64,
        committee: Vec<([u8; 20], Vec<u8>)>,
    ) -> Self {
        let n = committee.len();
        let mut committee_set  = HashSet::with_capacity(n);
        let mut committee_keys = HashMap::with_capacity(n);
        for (hash, pubkey) in committee {
            committee_set.insert(hash);
            committee_keys.insert(hash, pubkey);
        }
        BftEngine {
            checkpoint_height,
            round: 0,
            phase: BftPhase::Propose,
            vote_pool: VotePool::new(),
            validator_count: n,
            phase_timeout_ms: BFT_PHASE_TIMEOUT_MS,
            committee: committee_set,
            committee_pubkeys: committee_keys,
        }
    }

    // ── Quorum ────────────────────────────────────────────────────────────────

    /// Required votes for a quorum: `⌈2/3 × validator_count⌉`.
    pub fn quorum_size(&self) -> usize {
        let n = self.validator_count as u64;
        let q = (n * BFT_QUORUM_NUMERATOR + BFT_QUORUM_DENOMINATOR - 1)
            / BFT_QUORUM_DENOMINATOR;
        q as usize
    }

    // ── Committee helpers ─────────────────────────────────────────────────────

    /// `true` if the committee is configured and `voter` is a member.
    ///
    /// Always `true` when no committee is set (pre-PoS mode).
    ///
    /// Uses a `HashSet` for O(1) lookup, eliminating the timing side-channel
    /// that existed with the previous `Vec::contains` linear scan.
    pub fn is_committee_member(&self, voter_pubkey_hash_32: &[u8; 32]) -> bool {
        if self.committee.is_empty() {
            return true;
        }
        // `Validator::pubkey_hash` is the first 20 bytes of BLAKE3(pubkey).
        // `BftVote::voter_pubkey_hash` is the full 32-byte BLAKE3(pubkey).
        // The overlap means `voter_pubkey_hash_32[..20] == validator.pubkey_hash`.
        let short: [u8; 20] = voter_pubkey_hash_32[..20].try_into().unwrap();
        self.committee.contains(&short)
    }

    // ── Vote processing ───────────────────────────────────────────────────────

    /// Submit a vote to the engine.
    ///
    /// If a committee is configured, votes from non-members are dropped.
    /// When the engine was created via [`new_with_committee_verified`], the
    /// vote's Dilithium3 signature is also verified against the voter's stored
    /// public key — forged or empty signatures are silently rejected.
    /// Duplicate votes from the same voter are silently ignored by the pool.
    pub fn receive_vote(&mut self, vote: BftVote) {
        if !self.is_committee_member(&vote.voter_pubkey_hash) {
            warn!(
                voter = %hex::encode(vote.voter_pubkey_hash),
                height = self.checkpoint_height,
                "vote from non-committee member dropped"
            );
            return;
        }

        // ── Signature verification ────────────────────────────────────────────
        // Only performed when the engine holds full pubkeys (production mode).
        let short: [u8; 20] = vote.voter_pubkey_hash[..20].try_into().unwrap();
        if let Some(pubkey) = self.committee_pubkeys.get(&short) {
            let msg = vote.signing_bytes();
            let sig_ok = adel_crypto::Signature::from_bytes(&vote.signature)
                .map(|sig| adel_crypto::verify(&msg, &sig, pubkey))
                .unwrap_or(false);
            if !sig_ok {
                warn!(
                    voter  = %hex::encode(vote.voter_pubkey_hash),
                    height = self.checkpoint_height,
                    round  = vote.round,
                    "vote dropped: invalid Dilithium3 signature"
                );
                return;
            }
        }
        // ─────────────────────────────────────────────────────────────────────

        match vote.vote_type {
            VoteType::Prevote => {
                debug!(
                    round    = vote.round,
                    voter    = %hex::encode(vote.voter_pubkey_hash),
                    hash     = %vote.block_hash,
                    "prevote received"
                );
                self.vote_pool.add_prevote(vote);
            }
            VoteType::Precommit => {
                debug!(
                    round    = vote.round,
                    voter    = %hex::encode(vote.voter_pubkey_hash),
                    hash     = %vote.block_hash,
                    "precommit received"
                );
                self.vote_pool.add_precommit(vote);
            }
        }
    }

    // ── State machine ─────────────────────────────────────────────────────────

    /// Try to advance the state machine based on accumulated votes.
    ///
    /// Returns `Some(BftOutcome::Finalized(hash))` when `>2/3` precommits have
    /// been collected for the same block hash, or `None` if more votes are
    /// needed.
    pub fn try_advance(&mut self) -> Option<BftOutcome> {
        let quorum = self.quorum_size();

        match self.phase {
            BftPhase::Propose => {
                // The proposal comes from the network; advance to Prevote immediately.
                self.phase = BftPhase::Prevote;
                None
            }
            BftPhase::Prevote => {
                if let Some(hash) = self.vote_pool.prevote_quorum(quorum) {
                    info!(
                        hash  = %hash,
                        round = self.round,
                        "prevote quorum reached — advancing to Precommit"
                    );
                    self.phase = BftPhase::Precommit;
                }
                None
            }
            BftPhase::Precommit => {
                if let Some(hash) = self.vote_pool.precommit_quorum(quorum) {
                    info!(
                        hash   = %hash,
                        round  = self.round,
                        height = self.checkpoint_height,
                        "precommit quorum reached — FINALIZED"
                    );
                    self.phase = BftPhase::Commit;
                    return Some(BftOutcome::Finalized(hash));
                }
                None
            }
            BftPhase::Commit => None, // Already committed; engine should be replaced.
        }
    }

    /// Called when a phase timeout fires.
    ///
    /// Increments the round counter, resets to `Propose`, and clears the vote
    /// pool.  Returns [`BftOutcome::RoundFailed`] so callers can propagate the
    /// timeout event.
    pub fn on_timeout(&mut self) -> BftOutcome {
        warn!(
            height = self.checkpoint_height,
            round  = self.round,
            phase  = ?self.phase,
            "BFT phase timed out"
        );
        self.round += 1;
        self.phase = BftPhase::Propose;
        self.vote_pool = VotePool::new();
        BftOutcome::RoundFailed
    }

    // ── Checkpoint building ───────────────────────────────────────────────────

    /// Build a [`FinalityCheckpoint`] from the current vote pool.
    ///
    /// **Call only after [`try_advance`][Self::try_advance] has returned
    /// `BftOutcome::Finalized(hash)`.**  Collects all Precommit votes for
    /// `block_hash` and packages them with the committee metadata.
    pub fn build_checkpoint(&self, block_hash: Hash256) -> FinalityCheckpoint {
        // Collect the HashSet to a sorted Vec for deterministic on-chain storage.
        let mut committee_vec: Vec<[u8; 20]> = self.committee.iter().copied().collect();
        committee_vec.sort_unstable();
        FinalityCheckpoint::from_vote_pool(
            block_hash,
            self.checkpoint_height,
            self.round,
            committee_vec,
            &self.vote_pool,
        )
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_vote(block_hash: Hash256, voter: [u8; 32], vtype: VoteType) -> BftVote {
        BftVote {
            block_hash,
            voter_pubkey_hash: voter,
            round: 0,
            vote_type: vtype,
            signature: vec![],
        }
    }

    // ── Quorum ────────────────────────────────────────────────────────────────

    #[test]
    fn quorum_size_three_validators() {
        assert_eq!(BftEngine::new(10, 3).quorum_size(), 2); // ⌈2/3 × 3⌉ = 2
    }

    #[test]
    fn quorum_size_100_validators() {
        assert_eq!(BftEngine::new(10, 100).quorum_size(), 67); // ⌈2/3 × 100⌉ = 67
    }

    // ── Finalization ──────────────────────────────────────────────────────────

    #[test]
    fn finalization_on_precommit_quorum() {
        let hash = Hash256([0xAB; 32]);
        let mut engine = BftEngine::new(10, 3);

        engine.try_advance(); // Propose → Prevote

        engine.receive_vote(make_vote(hash, [0x01; 32], VoteType::Prevote));
        engine.receive_vote(make_vote(hash, [0x02; 32], VoteType::Prevote));
        engine.try_advance(); // quorum → Prevote → Precommit

        engine.receive_vote(make_vote(hash, [0x01; 32], VoteType::Precommit));
        engine.receive_vote(make_vote(hash, [0x02; 32], VoteType::Precommit));

        assert_eq!(engine.try_advance(), Some(BftOutcome::Finalized(hash)));
        assert_eq!(engine.phase, BftPhase::Commit);
    }

    #[test]
    fn no_finalization_without_quorum() {
        let hash = Hash256([0xAB; 32]);
        let mut engine = BftEngine::new(10, 4); // quorum = 3

        engine.try_advance(); // → Prevote

        engine.receive_vote(make_vote(hash, [0x01; 32], VoteType::Prevote));
        engine.receive_vote(make_vote(hash, [0x02; 32], VoteType::Prevote));
        engine.receive_vote(make_vote(hash, [0x03; 32], VoteType::Prevote));
        engine.try_advance(); // → Precommit

        // Only 2 precommits — not enough for quorum of 3
        engine.receive_vote(make_vote(hash, [0x01; 32], VoteType::Precommit));
        engine.receive_vote(make_vote(hash, [0x02; 32], VoteType::Precommit));

        assert_eq!(engine.try_advance(), None);
        assert_eq!(engine.phase, BftPhase::Precommit);
    }

    // ── Timeout ───────────────────────────────────────────────────────────────

    #[test]
    fn timeout_increments_round_and_resets_phase() {
        let mut engine = BftEngine::new(10, 4);
        assert_eq!(engine.round, 0);
        engine.on_timeout();
        assert_eq!(engine.round, 1);
        assert_eq!(engine.phase, BftPhase::Propose);
    }

    // ── Committee filtering ───────────────────────────────────────────────────

    #[test]
    fn committee_engine_rejects_non_members() {
        let hash = Hash256([0xCD; 32]);
        // Committee: only voter [0x01; 20]
        let mut member = [0u8; 20];
        member[0] = 0x01;
        let mut engine = BftEngine::new_with_committee(10, vec![member]);

        // Voter whose first 20 bytes of 32-byte hash match the committee member
        let member_voter: [u8; 32] = {
            let mut v = [0u8; 32];
            v[0] = 0x01;
            v
        };
        let outsider_voter: [u8; 32] = [0x99; 32]; // not in committee

        engine.try_advance(); // → Prevote
        engine.receive_vote(make_vote(hash, outsider_voter, VoteType::Prevote));
        // Pool should be empty — outsider rejected
        assert_eq!(engine.vote_pool.prevote_count(&hash), 0);

        engine.receive_vote(make_vote(hash, member_voter, VoteType::Prevote));
        assert_eq!(engine.vote_pool.prevote_count(&hash), 1);
    }

    #[test]
    fn no_committee_accepts_all_voters() {
        let hash = Hash256([0xCD; 32]);
        let mut engine = BftEngine::new(10, 3); // no committee

        engine.try_advance(); // → Prevote
        engine.receive_vote(make_vote(hash, [0xAA; 32], VoteType::Prevote));
        engine.receive_vote(make_vote(hash, [0xBB; 32], VoteType::Prevote));
        assert_eq!(engine.vote_pool.prevote_count(&hash), 2);
    }

    // ── Checkpoint building ───────────────────────────────────────────────────

    #[test]
    fn build_checkpoint_after_finalization() {
        let hash = Hash256([0xAB; 32]);
        let mut member_a = [0u8; 20];
        member_a[0] = 0x01;
        let mut member_b = [0u8; 20];
        member_b[0] = 0x02;
        let committee = vec![member_a, member_b];

        let mut engine = BftEngine::new_with_committee(10, committee.clone());
        engine.try_advance(); // → Prevote

        let voter_a: [u8; 32] = { let mut v = [0u8; 32]; v[0] = 0x01; v };
        let voter_b: [u8; 32] = { let mut v = [0u8; 32]; v[0] = 0x02; v };

        engine.receive_vote(make_vote(hash, voter_a, VoteType::Prevote));
        engine.receive_vote(make_vote(hash, voter_b, VoteType::Prevote));
        engine.try_advance(); // → Precommit

        engine.receive_vote(BftVote {
            block_hash: hash,
            voter_pubkey_hash: voter_a,
            round: 0,
            vote_type: VoteType::Precommit,
            signature: b"sig_a".to_vec(),
        });
        engine.receive_vote(BftVote {
            block_hash: hash,
            voter_pubkey_hash: voter_b,
            round: 0,
            vote_type: VoteType::Precommit,
            signature: b"sig_b".to_vec(),
        });

        assert_eq!(engine.try_advance(), Some(BftOutcome::Finalized(hash)));

        let cp = engine.build_checkpoint(hash);
        assert_eq!(cp.block_hash, hash);
        assert_eq!(cp.height, 10);
        assert_eq!(cp.signature_count(), 2);
        // build_checkpoint sorts the committee for deterministic on-chain storage.
        let mut expected_committee = committee.clone();
        expected_committee.sort_unstable();
        assert_eq!(cp.committee, expected_committee);
    }
}
