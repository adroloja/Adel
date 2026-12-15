//! BFT vote types and aggregation.
//!
//! `BftVote` is the in-protocol message exchanged during a BFT round.
//! `BftSignature` (in adel-core) is the on-chain finality record written
//! into checkpoint blocks after a round completes.

use adel_core::Hash256;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ── Vote types ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VoteType {
    Prevote   = 0x01,
    Precommit = 0x02,
}

/// A single in-protocol BFT vote from a validator.
///
/// After 2/3+ precommits are collected, the block is finalized and the votes
/// are persisted as `BftSignature`s in the next checkpoint block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BftVote {
    /// Hash of the block being voted on.
    pub block_hash: Hash256,
    /// `BLAKE3(validator_public_key)` — identifies the voter.
    pub voter_pubkey_hash: [u8; 32],
    /// BFT round this vote was cast in.
    pub round: u32,
    /// Prevote or Precommit.
    pub vote_type: VoteType,
    /// Dilithium3 signature over `BftVote::signing_bytes()`.
    pub signature: Vec<u8>,
}

impl BftVote {
    /// Canonical bytes over which the validator's signature is made.
    pub fn signing_bytes(&self) -> [u8; 32] {
        adel_core::block::BftSignature::signing_bytes(
            &self.block_hash.0,
            self.round,
            match self.vote_type {
                VoteType::Prevote   => adel_core::block::BftVoteType::Prevote,
                VoteType::Precommit => adel_core::block::BftVoteType::Precommit,
            },
        )
    }
}

// ── VotePool ──────────────────────────────────────────────────────────────────

/// Accumulated votes for a single BFT round, keyed by block hash.
#[derive(Debug, Default)]
pub struct VotePool {
    prevotes:   HashMap<Hash256, Vec<BftVote>>,
    precommits: HashMap<Hash256, Vec<BftVote>>,
}

impl VotePool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_prevote(&mut self, vote: BftVote) {
        self.prevotes.entry(vote.block_hash).or_default().push(vote);
    }

    pub fn add_precommit(&mut self, vote: BftVote) {
        self.precommits.entry(vote.block_hash).or_default().push(vote);
    }

    /// Returns the block hash that has ≥ `quorum` prevotes, if any.
    pub fn prevote_quorum(&self, quorum: usize) -> Option<Hash256> {
        self.prevotes
            .iter()
            .find(|(_, votes)| votes.len() >= quorum)
            .map(|(hash, _)| *hash)
    }

    /// Returns the block hash that has ≥ `quorum` precommits, if any.
    pub fn precommit_quorum(&self, quorum: usize) -> Option<Hash256> {
        self.precommits
            .iter()
            .find(|(_, votes)| votes.len() >= quorum)
            .map(|(hash, _)| *hash)
    }

    pub fn prevote_count(&self, hash: &Hash256) -> usize {
        self.prevotes.get(hash).map_or(0, |v| v.len())
    }

    pub fn precommit_count(&self, hash: &Hash256) -> usize {
        self.precommits.get(hash).map_or(0, |v| v.len())
    }

    /// All precommit votes for a given block hash (for persisting to chain).
    pub fn precommits_for(&self, hash: &Hash256) -> &[BftVote] {
        self.precommits.get(hash).map(|v| v.as_slice()).unwrap_or(&[])
    }
}
