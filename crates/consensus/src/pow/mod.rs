pub mod difficulty;
pub mod miner;
pub mod randomx; // available in all builds; uses BLAKE3 fallback without `pow` feature

// ── PoW block verification ─────────────────────────────────────────────────────

use bgd_core::{
    block::BlockHeader,
    error::{BgdError, BgdResult, ValidationError},
    Hash256, U256,
};

/// Verify that `header` meets its declared PoW difficulty target using the
/// **RandomX** hasher (or BLAKE3 when the `pow` feature is disabled).
///
/// This is the production validation path.  The `key_hash` must be the hash of
/// the key block for the current epoch (see
/// [`randomx::key_block_height`][randomx::key_block_height]).
///
/// # Errors
///
/// - [`BgdError::Internal`] — header is not a PoW block.
/// - [`BgdError::Validation(InsufficientWork)`] — hash does not satisfy target.
pub fn verify_pow_with_key(header: &BlockHeader, key_hash: &Hash256) -> BgdResult<()> {
    if !header.phase.is_pow() {
        return Err(BgdError::Internal("expected PoW block".into()));
    }
    let ctx = randomx::RandomXContext::new_light(key_hash);
    let hash = ctx.hash(&header.canonical_bytes());
    let hash_val = U256::from_big_endian(&hash.0);
    if hash_val > header.difficulty_target {
        return Err(ValidationError::InsufficientWork.into());
    }
    Ok(())
}

/// Quick PoW check using the **BLAKE3** hasher (no RandomX).
///
/// Suitable for:
/// - Non-mining nodes that have not compiled the `pow` feature, and
/// - Internal structural checks where RandomX is unavailable.
///
/// For full production validation use [`verify_pow_with_key`].
pub fn verify_pow(header: &BlockHeader) -> BgdResult<()> {
    if !header.phase.is_pow() {
        return Err(BgdError::Internal("expected PoW block".into()));
    }
    if !header.meets_pow_target() {
        return Err(ValidationError::InsufficientWork.into());
    }
    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use bgd_core::ConsensusPhase;

    fn pow_header_max_target() -> BlockHeader {
        BlockHeader {
            version: BlockHeader::VERSION,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: 1_742_000_000_000,
            height: 1,
            difficulty_target: U256::MAX,
            nonce: 0,
            phase: ConsensusPhase::ProofOfWork,
        }
    }

    #[test]
    fn verify_pow_passes_on_max_target() {
        let header = pow_header_max_target();
        assert!(verify_pow(&header).is_ok());
    }

    #[test]
    fn verify_pow_rejects_pos_header() {
        let mut header = pow_header_max_target();
        header.phase = ConsensusPhase::ProofOfStake;
        assert!(matches!(verify_pow(&header), Err(BgdError::Internal(_))));
    }

    #[test]
    fn verify_pow_with_key_passes_on_max_target() {
        let header = pow_header_max_target();
        assert!(verify_pow_with_key(&header, &Hash256::ZERO).is_ok());
    }

    #[test]
    fn verify_pow_with_key_rejects_impossible_target() {
        let mut header = pow_header_max_target();
        // Zero target is impossible — no hash can be ≤ 0
        header.difficulty_target = U256::zero();
        assert!(matches!(
            verify_pow_with_key(&header, &Hash256::ZERO),
            Err(BgdError::Validation(ValidationError::InsufficientWork))
        ));
    }

    #[test]
    fn verify_pow_with_key_rejects_pos_header() {
        let mut header = pow_header_max_target();
        header.phase = ConsensusPhase::ProofOfStake;
        assert!(matches!(
            verify_pow_with_key(&header, &Hash256::ZERO),
            Err(BgdError::Internal(_))
        ));
    }
}
