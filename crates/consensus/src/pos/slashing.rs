//! Slashing conditions and penalties.
//!
//! ## Conditions
//!
//! | Condition          | Penalty              | Status after         |
//! |--------------------|----------------------|----------------------|
//! | BFT double-vote    | **50% burned**       | `Removed` (immediate)|
//! | PoW double-sign    | 10% burned           | `Jailed`             |
//! | Downtime           | 1% burned            | Active (warning)     |
//!
//! ## Double-vote detection
//!
//! A double-vote occurs when the same validator casts two Precommit (or
//! Prevote) votes for **different block hashes** in the same BFT round at
//! the same height.  This is the most severe form of misbehaviour because
//! it directly attacks finality guarantees.

use adel_core::{BftSignature, BftVoteType, Hash256};
use tracing::warn;

use super::staking::{ValidatorSet, ValidatorStatus};
use adel_core::params::{DOWNTIME_THRESHOLD, SLASH_DOUBLE_SIGN_PCT, SLASH_DOWNTIME_PCT};

// ── Evidence verification helpers ─────────────────────────────────────────────

/// Construct the canonical bytes that a validator signs for a BFT vote.
fn bft_vote_signing_bytes(block_hash: &Hash256, round: u32, phase: DoubleVotePhase) -> [u8; 32] {
    let vote_type = match phase {
        DoubleVotePhase::Prevote   => BftVoteType::Prevote,
        DoubleVotePhase::Precommit => BftVoteType::Precommit,
    };
    BftSignature::signing_bytes(&block_hash.0, round, vote_type)
}

/// Verify a Dilithium3 signature given raw pubkey bytes.
/// Returns `false` for any invalid signature length or content.
fn verify_sig(pubkey: &[u8], message: &[u8], sig_bytes: &[u8]) -> bool {
    let Ok(sig) = adel_crypto::Signature::from_bytes(sig_bytes) else {
        return false;
    };
    adel_crypto::verify(message, &sig, pubkey)
}

/// Construct the canonical bytes for a double-sign evidence message.
/// Format: `"ADEL_DOUBLE_SIGN" || height_le8 || block_hash_32`
fn double_sign_signing_bytes(block_hash: &Hash256, height: u64) -> [u8; 56] {
    let mut out = [0u8; 56];
    out[..16].copy_from_slice(b"ADEL_DOUBLE_SIGN");
    out[16..24].copy_from_slice(&height.to_le_bytes());
    out[24..56].copy_from_slice(&block_hash.0);
    out
}

// ── Double-vote (BFT finality attack) ────────────────────────────────────────

/// Which BFT phase the double-vote was cast in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubleVotePhase {
    Prevote,
    Precommit,
}

/// Evidence that a validator voted for two different block hashes in the same
/// BFT round and phase at the same height.
///
/// Both signatures must be present for the evidence to be considered valid.
#[derive(Debug, Clone)]
pub struct DoubleVoteEvidence {
    /// Validator identifier: `BLAKE3(pubkey)[0..20]`.
    pub validator_pubkey_hash: [u8; 20],
    /// Chain height where the double-vote occurred.
    pub height: u64,
    /// BFT round where the double-vote occurred.
    pub round: u32,
    /// Phase (Prevote or Precommit) in which the conflict was detected.
    pub phase: DoubleVotePhase,
    /// First of the two conflicting block hashes.
    pub block_hash_a: Hash256,
    /// Second conflicting block hash (must differ from `block_hash_a`).
    pub block_hash_b: Hash256,
    /// Dilithium3 signature over `block_hash_a`.
    pub signature_a: Vec<u8>,
    /// Dilithium3 signature over `block_hash_b`.
    pub signature_b: Vec<u8>,
}

/// Apply double-vote slashing: burn **50%** of the validator's stake and
/// immediately remove them from the active set.
///
/// Both signatures in `evidence` are cryptographically verified against the
/// validator's stored Dilithium3 public key before any penalty is applied.
/// Evidence with invalid or absent signatures is silently rejected, preventing
/// anyone from framing an honest validator with fabricated evidence.
///
/// Returns the amount slashed (satoshis), or `0` if the validator is unknown
/// or the evidence fails cryptographic verification.
pub fn slash_double_vote(
    validators: &mut ValidatorSet,
    evidence: &DoubleVoteEvidence,
) -> u64 {
    let Some(v) = validators.get_mut(&evidence.validator_pubkey_hash) else {
        return 0;
    };

    // ── Cryptographic verification ────────────────────────────────────────────
    // Both signatures must be valid under the validator's public key over the
    // *different* block hashes.  Rejecting empty / forged signatures prevents
    // a griefing attack where anyone removes a validator by fabricating evidence
    // with the target's pubkey_hash but fake/empty signatures.
    if v.pubkey.is_empty() {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-vote evidence rejected: validator has no stored pubkey"
        );
        return 0;
    }
    let msg_a = bft_vote_signing_bytes(&evidence.block_hash_a, evidence.round, evidence.phase);
    let msg_b = bft_vote_signing_bytes(&evidence.block_hash_b, evidence.round, evidence.phase);
    if !verify_sig(&v.pubkey, &msg_a, &evidence.signature_a) {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-vote evidence rejected: signature_a invalid"
        );
        return 0;
    }
    if !verify_sig(&v.pubkey, &msg_b, &evidence.signature_b) {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-vote evidence rejected: signature_b invalid"
        );
        return 0;
    }
    // Also reject evidence where both hashes are the same — that isn't a conflict.
    if evidence.block_hash_a == evidence.block_hash_b {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-vote evidence rejected: block_hash_a == block_hash_b"
        );
        return 0;
    }
    // ─────────────────────────────────────────────────────────────────────────

    // Burn exactly half the current stake.
    let penalty = v.stake / 2;
    v.stake = v.stake.saturating_sub(penalty);
    v.status = ValidatorStatus::Removed;

    warn!(
        validator  = %hex::encode(evidence.validator_pubkey_hash),
        height     = evidence.height,
        round      = evidence.round,
        phase      = ?evidence.phase,
        penalty,
        "double-vote slash: 50% burned, validator permanently removed"
    );
    penalty
}

// ── Double-sign (PoW block signing conflict) ──────────────────────────────────

/// Evidence that a validator signed two different PoW blocks at the same height.
#[derive(Debug, Clone)]
pub struct DoubleSignEvidence {
    /// Validator identifier: `BLAKE3(pubkey)[0..20]`.
    pub validator_pubkey_hash: [u8; 20],
    /// Chain height of the conflicting blocks.
    pub height: u64,
    pub block_hash_a: Hash256,
    pub block_hash_b: Hash256,
    pub signature_a: Vec<u8>,
    pub signature_b: Vec<u8>,
}

/// Apply double-sign slashing: burn **10%** of stake and jail the validator.
///
/// Both signatures are cryptographically verified before any penalty is applied,
/// preventing fabricated evidence from framing honest validators.
///
/// Jailed validators can be unjailed after a governance vote (not yet
/// implemented).  Jailing is softer than removal because double-signing a PoW
/// block may be accidental (e.g. orphaned block race).
///
/// Returns the amount slashed (satoshis), or `0` if evidence is invalid.
pub fn slash_double_sign(
    validators: &mut ValidatorSet,
    evidence: &DoubleSignEvidence,
) -> u64 {
    let Some(v) = validators.get_mut(&evidence.validator_pubkey_hash) else {
        return 0;
    };

    // ── Cryptographic verification ────────────────────────────────────────────
    if v.pubkey.is_empty() {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-sign evidence rejected: validator has no stored pubkey"
        );
        return 0;
    }
    if evidence.block_hash_a == evidence.block_hash_b {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-sign evidence rejected: block_hash_a == block_hash_b"
        );
        return 0;
    }
    let msg_a = double_sign_signing_bytes(&evidence.block_hash_a, evidence.height);
    let msg_b = double_sign_signing_bytes(&evidence.block_hash_b, evidence.height);
    if !verify_sig(&v.pubkey, &msg_a, &evidence.signature_a) {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-sign evidence rejected: signature_a invalid"
        );
        return 0;
    }
    if !verify_sig(&v.pubkey, &msg_b, &evidence.signature_b) {
        warn!(
            validator = %hex::encode(evidence.validator_pubkey_hash),
            "double-sign evidence rejected: signature_b invalid"
        );
        return 0;
    }
    // ─────────────────────────────────────────────────────────────────────────

    // Use checked arithmetic to avoid overflow: stake * 10 can overflow u64
    // for very large stakes near u64::MAX.  Divide first, then multiply.
    let penalty = (v.stake / 100).saturating_mul(SLASH_DOUBLE_SIGN_PCT);
    v.stake = v.stake.saturating_sub(penalty);
    v.status = ValidatorStatus::Jailed;
    warn!(
        validator = %hex::encode(evidence.validator_pubkey_hash),
        penalty,
        "double-sign slash: 10% burned, validator jailed"
    );
    penalty
}

// ── Downtime ──────────────────────────────────────────────────────────────────

/// Apply downtime slashing: burn **1%** of stake after
/// [`DOWNTIME_THRESHOLD`] consecutive missed blocks.
///
/// Returns the amount slashed, or `0` if the validator has not yet hit the
/// downtime threshold.
pub fn slash_downtime(
    validators: &mut ValidatorSet,
    pubkey_hash: &[u8; 20],
    current_height: u64,
) -> u64 {
    let Some(v) = validators.get_mut(pubkey_hash) else {
        return 0;
    };
    if current_height.saturating_sub(v.last_active) < DOWNTIME_THRESHOLD {
        return 0;
    }
    let penalty = (v.stake / 100).saturating_mul(SLASH_DOWNTIME_PCT);
    v.stake = v.stake.saturating_sub(penalty);
    warn!(
        validator = %hex::encode(pubkey_hash),
        penalty,
        missed = current_height.saturating_sub(v.last_active),
        "downtime slash: 1% burned"
    );
    penalty
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pos::staking::{Validator, ValidatorSet, ValidatorStatus};

    const STAKE: u64 = 100_000_000_000; // 1,000 ADEL (= MIN_STAKE)

    /// Create a validator backed by a real Dilithium3 keypair.
    /// Returns (ValidatorSet, pubkey_hash, keypair).
    fn one_validator_with_key() -> (ValidatorSet, [u8; 20], adel_crypto::KeyPair) {
        let kp = adel_crypto::KeyPair::generate();
        let full_hash = adel_core::Hash256::digest(&kp.public_key);
        let mut pubkey_hash = [0u8; 20];
        pubkey_hash.copy_from_slice(&full_hash.0[..20]);

        let validator = Validator {
            pubkey_hash,
            pubkey: kp.public_key.clone(),
            stake: STAKE,
            reward_address: [0u8; 20],
            registered_at: 0,
            last_active: 0,
            blocks_proposed: 0,
            status: ValidatorStatus::Active,
        };
        let mut vs = ValidatorSet::new();
        vs.register(validator).unwrap();
        (vs, pubkey_hash, kp)
    }

    // ── double-vote ───────────────────────────────────────────────────────────

    #[test]
    fn double_vote_burns_fifty_percent() {
        let (mut vs, pubkey_hash, kp) = one_validator_with_key();

        let hash_a = Hash256([0xAA; 32]);
        let hash_b = Hash256([0xBB; 32]);
        let round  = 0u32;
        let phase  = DoubleVotePhase::Precommit;

        // Produce real Dilithium3 signatures over the canonical vote bytes.
        let msg_a = bft_vote_signing_bytes(&hash_a, round, phase);
        let msg_b = bft_vote_signing_bytes(&hash_b, round, phase);
        let sig_a = adel_crypto::sign(&msg_a, &kp.secret_key);
        let sig_b = adel_crypto::sign(&msg_b, &kp.secret_key);

        let evidence = DoubleVoteEvidence {
            validator_pubkey_hash: pubkey_hash,
            height: 100,
            round,
            phase,
            block_hash_a: hash_a,
            block_hash_b: hash_b,
            signature_a: sig_a.as_bytes().to_vec(),
            signature_b: sig_b.as_bytes().to_vec(),
        };

        let slashed = slash_double_vote(&mut vs, &evidence);

        assert_eq!(slashed, STAKE / 2, "double-vote must slash exactly 50%");
        let v = vs.get(&pubkey_hash).unwrap();
        assert_eq!(v.stake, STAKE - STAKE / 2);
        assert_eq!(v.status, ValidatorStatus::Removed, "must be permanently removed");
    }

    #[test]
    fn double_vote_rejects_fake_signatures() {
        let (mut vs, pubkey_hash, _kp) = one_validator_with_key();
        let evidence = DoubleVoteEvidence {
            validator_pubkey_hash: pubkey_hash,
            height: 100,
            round: 0,
            phase: DoubleVotePhase::Precommit,
            block_hash_a: Hash256([0xAA; 32]),
            block_hash_b: Hash256([0xBB; 32]),
            signature_a: vec![0u8; adel_crypto::SIG_SIZE], // wrong bytes
            signature_b: vec![0u8; adel_crypto::SIG_SIZE],
        };
        // Fabricated evidence must be rejected — no slash applied.
        assert_eq!(slash_double_vote(&mut vs, &evidence), 0);
        assert_eq!(vs.get(&pubkey_hash).unwrap().status, ValidatorStatus::Active);
    }

    #[test]
    fn double_vote_unknown_validator_returns_zero() {
        let mut vs = ValidatorSet::new();
        let evidence = DoubleVoteEvidence {
            validator_pubkey_hash: [0xFF; 20],
            height: 1,
            round: 0,
            phase: DoubleVotePhase::Prevote,
            block_hash_a: Hash256([0xAA; 32]),
            block_hash_b: Hash256([0xBB; 32]),
            signature_a: vec![],
            signature_b: vec![],
        };
        assert_eq!(slash_double_vote(&mut vs, &evidence), 0);
    }

    #[test]
    fn double_vote_slash_is_harder_than_double_sign() {
        // Double-vote (50%) > double-sign (10%)
        let vote_penalty = STAKE / 2;
        let sign_penalty = (STAKE / 100).saturating_mul(SLASH_DOUBLE_SIGN_PCT);
        assert!(
            vote_penalty > sign_penalty,
            "BFT double-vote penalty must exceed PoW double-sign penalty"
        );
    }

    // ── double-sign ───────────────────────────────────────────────────────────

    #[test]
    fn double_sign_burns_ten_percent_and_jails() {
        let (mut vs, pubkey_hash, kp) = one_validator_with_key();

        let hash_a  = Hash256([0xAA; 32]);
        let hash_b  = Hash256([0xBB; 32]);
        let height  = 50u64;

        // Produce real Dilithium3 signatures over the canonical double-sign bytes.
        let msg_a = double_sign_signing_bytes(&hash_a, height);
        let msg_b = double_sign_signing_bytes(&hash_b, height);
        let sig_a = adel_crypto::sign(&msg_a, &kp.secret_key);
        let sig_b = adel_crypto::sign(&msg_b, &kp.secret_key);

        let evidence = DoubleSignEvidence {
            validator_pubkey_hash: pubkey_hash,
            height,
            block_hash_a: hash_a,
            block_hash_b: hash_b,
            signature_a: sig_a.as_bytes().to_vec(),
            signature_b: sig_b.as_bytes().to_vec(),
        };

        let slashed = slash_double_sign(&mut vs, &evidence);

        assert_eq!(slashed, (STAKE / 100).saturating_mul(SLASH_DOUBLE_SIGN_PCT));
        assert_eq!(vs.get(&pubkey_hash).unwrap().status, ValidatorStatus::Jailed);
    }

    #[test]
    fn double_sign_rejects_fake_signatures() {
        let (mut vs, pubkey_hash, _kp) = one_validator_with_key();
        let evidence = DoubleSignEvidence {
            validator_pubkey_hash: pubkey_hash,
            height: 50,
            block_hash_a: Hash256([0xAA; 32]),
            block_hash_b: Hash256([0xBB; 32]),
            signature_a: vec![0u8; adel_crypto::SIG_SIZE],
            signature_b: vec![0u8; adel_crypto::SIG_SIZE],
        };
        assert_eq!(slash_double_sign(&mut vs, &evidence), 0);
        assert_eq!(vs.get(&pubkey_hash).unwrap().status, ValidatorStatus::Active);
    }

    // ── downtime ──────────────────────────────────────────────────────────────
    // Downtime slashing does not require signatures — only the validator's
    // absence from the chain is needed, so these tests keep a simple helper.

    fn one_validator_simple(id: u8) -> (ValidatorSet, [u8; 20]) {
        let hash = [id; 20];
        let validator = Validator {
            pubkey_hash: hash,
            pubkey: vec![], // pubkey not needed for downtime checks
            stake: STAKE,
            reward_address: [0u8; 20],
            registered_at: 0,
            last_active: 0,
            blocks_proposed: 0,
            status: ValidatorStatus::Active,
        };
        let mut vs = ValidatorSet::new();
        vs.register(validator).unwrap();
        (vs, hash)
    }

    #[test]
    fn downtime_no_slash_before_threshold() {
        let (mut vs, hash) = one_validator_simple(0x03);
        // last_active = 0, current = threshold - 1
        let slashed = slash_downtime(&mut vs, &hash, DOWNTIME_THRESHOLD - 1);
        assert_eq!(slashed, 0);
    }

    #[test]
    fn downtime_slash_at_threshold() {
        let (mut vs, hash) = one_validator_simple(0x04);
        // last_active = 0, current = threshold
        let slashed = slash_downtime(&mut vs, &hash, DOWNTIME_THRESHOLD);
        assert_eq!(slashed, (STAKE / 100).saturating_mul(SLASH_DOWNTIME_PCT));
    }
}
