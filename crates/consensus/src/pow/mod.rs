pub mod difficulty;
pub mod miner;
pub mod randomx;

// ── PoW consensus rules ────────────────────────────────────────────────────────
//
// A PoW block at height `h > 0` is valid only if ALL of the following hold:
//
// 1. `phase == ProofOfWork`.
// 2. `prev_hash` is the hash of the block at `h - 1`.
// 3. `difficulty_target == expected_target(h)` — derived from chain history,
//    never trusted from the block itself.
// 4. `timestamp > median_time_past(h)` (median of the previous 11 blocks) and
//    `timestamp <= local_now + MAX_FUTURE_BLOCK_TIME_MS`.
// 5. `RandomX(seed_hash(h), canonical_bytes) <= difficulty_target`.
//
// The block id (`BlockHeader::hash`, BLAKE3) is unchanged; RandomX is only the
// proof-of-work function, exactly like Monero.

use adel_core::{
    block::{Block, BlockHeader},
    error::{AdelError, AdelResult, ValidationError},
    params::{genesis_difficulty_target, MAX_FUTURE_BLOCK_TIME_MS, MEDIAN_TIME_SPAN},
    Hash256, U256,
};

use difficulty::{adjustment_window, is_adjustment_height, next_target};

/// Read-only access to the headers of the active chain.
///
/// Implemented by storage adapters (node, RPC) and by in-memory test chains.
pub trait ChainView {
    /// Header of the active-chain block at `height`, if present.
    fn header_at(&self, height: u64) -> Option<BlockHeader>;
}

impl ChainView for [BlockHeader] {
    fn header_at(&self, height: u64) -> Option<BlockHeader> {
        self.get(usize::try_from(height).ok()?).cloned()
    }
}

impl ChainView for Vec<BlockHeader> {
    fn header_at(&self, height: u64) -> Option<BlockHeader> {
        self.as_slice().header_at(height)
    }
}

fn missing(height: u64) -> AdelError {
    AdelError::Internal(format!("chain view is missing header at height {height}"))
}

fn hex_target(t: U256) -> String {
    let mut b = [0u8; 32];
    t.to_big_endian(&mut b);
    hex::encode(b)
}

/// Difficulty target a block at `height` must declare.
pub fn expected_target<V: ChainView + ?Sized>(view: &V, height: u64) -> AdelResult<U256> {
    if height == 0 {
        return Ok(genesis_difficulty_target());
    }
    let parent = view.header_at(height - 1).ok_or_else(|| missing(height - 1))?;
    if !is_adjustment_height(height) {
        return Ok(parent.difficulty_target);
    }
    let (first_h, _) = adjustment_window(height);
    let first = view.header_at(first_h).ok_or_else(|| missing(first_h))?;
    Ok(next_target(parent.difficulty_target, first.timestamp, parent.timestamp))
}

/// Median timestamp (ms) of the up-to-11 blocks preceding `height`.
pub fn median_time_past<V: ChainView + ?Sized>(view: &V, height: u64) -> AdelResult<u64> {
    let start = height.saturating_sub(MEDIAN_TIME_SPAN);
    let mut ts = Vec::with_capacity(MEDIAN_TIME_SPAN as usize);
    for h in start..height {
        ts.push(view.header_at(h).ok_or_else(|| missing(h))?.timestamp);
    }
    if ts.is_empty() {
        return Ok(0);
    }
    ts.sort_unstable();
    Ok(ts[ts.len() / 2])
}

/// RandomX seed hash for a block at `height` (hash of the seed block).
pub fn seed_hash<V: ChainView + ?Sized>(view: &V, height: u64) -> AdelResult<Hash256> {
    let sh = randomx::seed_height(height);
    Ok(Hash256(view.header_at(sh).ok_or_else(|| missing(sh))?.hash()))
}

/// Proof-of-work hash of `header` under `seed`.
pub fn pow_hash(header: &BlockHeader, seed: &Hash256) -> Hash256 {
    randomx::pow_hash(seed, &header.canonical_bytes())
}

/// Everything a miner needs to build a valid header for the next block.
#[derive(Debug, Clone)]
pub struct NextBlockParams {
    pub height: u64,
    pub prev_hash: [u8; 32],
    pub difficulty_target: U256,
    pub seed_hash: Hash256,
    /// The block timestamp must be strictly greater than this.
    pub median_time_past: u64,
}

/// Compute [`NextBlockParams`] for the block after `tip_height`.
pub fn next_block_params<V: ChainView + ?Sized>(
    view: &V,
    tip_height: u64,
) -> AdelResult<NextBlockParams> {
    let height = tip_height + 1;
    let tip = view.header_at(tip_height).ok_or_else(|| missing(tip_height))?;
    Ok(NextBlockParams {
        height,
        prev_hash: tip.hash(),
        difficulty_target: expected_target(view, height)?,
        seed_hash: seed_hash(view, height)?,
        median_time_past: median_time_past(view, height)?,
    })
}

/// Check that `header` meets its declared target under RandomX `seed`.
///
/// This only checks the work itself; use [`validate_pow_header`] to also
/// check that the declared target is the one the chain requires.
pub fn verify_pow_with_key(header: &BlockHeader, seed: &Hash256) -> AdelResult<()> {
    if !header.phase.is_pow() {
        return Err(ValidationError::WrongConsensusPhase.into());
    }
    let hash_val = U256::from_big_endian(&pow_hash(header, seed).0);
    if hash_val > header.difficulty_target {
        return Err(ValidationError::InsufficientWork.into());
    }
    Ok(())
}

/// Full consensus validation of a PoW header extending `view`.
///
/// `view` must contain every block below `header.height`; `now_ms` is the
/// local wall clock (used only for the future-timestamp limit).
pub fn validate_pow_header<V: ChainView + ?Sized>(
    view: &V,
    header: &BlockHeader,
    now_ms: u64,
) -> AdelResult<()> {
    if !header.phase.is_pow() {
        return Err(ValidationError::WrongConsensusPhase.into());
    }
    let height = header.height;
    if height == 0 {
        return Err(ValidationError::InvalidPrevHash.into());
    }

    // 2. Links to the parent.
    let parent = view.header_at(height - 1).ok_or(ValidationError::InvalidPrevHash)?;
    if header.prev_hash != parent.hash() {
        return Err(ValidationError::InvalidPrevHash.into());
    }

    // 3. Difficulty target dictated by the chain.
    let expected = expected_target(view, height)?;
    if header.difficulty_target != expected {
        return Err(ValidationError::WrongDifficultyTarget {
            expected: hex_target(expected),
            got: hex_target(header.difficulty_target),
        }
        .into());
    }

    // 4. Timestamp window.
    let mtp = median_time_past(view, height)?;
    if header.timestamp <= mtp {
        return Err(ValidationError::InvalidTimestamp(format!(
            "{} is not after median time past {mtp}",
            header.timestamp
        ))
        .into());
    }
    if header.timestamp > now_ms.saturating_add(MAX_FUTURE_BLOCK_TIME_MS) {
        return Err(ValidationError::InvalidTimestamp(format!(
            "{} is more than {} ms in the future",
            header.timestamp, MAX_FUTURE_BLOCK_TIME_MS
        ))
        .into());
    }

    // 5. RandomX proof of work (most expensive check last).
    verify_pow_with_key(header, &seed_hash(view, height)?)
}

/// Full consensus validation of a PoW block extending `view`: block structure
/// (size, coinbase, reward, merkle root, tx structure) plus [`validate_pow_header`].
///
/// Does not check spends or signatures: `adel_storage::ChainDB::accept_block`
/// does that with [`crate::tx_check::check_transaction`] when connecting.
pub fn validate_pow_block<V: ChainView + ?Sized>(
    view: &V,
    block: &Block,
    now_ms: u64,
) -> AdelResult<()> {
    crate::validation::BlockValidator::validate_block(block, block.header.height)?;
    validate_pow_header(view, &block.header, now_ms)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pow::miner::{mine_block, MinerConfig};
    use adel_core::{params::{DIFFICULTY_ADJUSTMENT_INTERVAL, TARGET_BLOCK_TIME_MS}, ConsensusPhase};
    use tokio::sync::watch;

    /// Easy target so RandomX tests solve in a handful of hashes.
    fn easy() -> U256 {
        U256::MAX >> 2
    }

    const T0: u64 = 1_765_000_000_000;

    fn genesis(target: U256) -> BlockHeader {
        BlockHeader {
            version: BlockHeader::VERSION,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: T0,
            height: 0,
            difficulty_target: target,
            nonce: 0,
            phase: ConsensusPhase::ProofOfWork,
        }
    }

    /// Build and mine the next header on `chain` with the correct params.
    fn mine_next(chain: &Vec<BlockHeader>, ts: u64) -> BlockHeader {
        let p = next_block_params(chain, chain.len() as u64 - 1).unwrap();
        let mut h = BlockHeader {
            version: BlockHeader::VERSION,
            prev_hash: p.prev_hash,
            merkle_root: [7u8; 32],
            timestamp: ts,
            height: p.height,
            difficulty_target: p.difficulty_target,
            nonce: 0,
            phase: ConsensusPhase::ProofOfWork,
        };
        let (_tx, rx) = watch::channel(false);
        let cfg = MinerConfig { num_threads: 1, key_block_hash: p.seed_hash };
        mine_block(&mut h, &cfg, &rx).expect("solution");
        h
    }

    fn now() -> u64 {
        T0 + 1_000_000
    }

    #[test]
    fn mined_block_is_valid() {
        let chain = vec![genesis(easy())];
        let h = mine_next(&chain, T0 + 30_000);
        validate_pow_header(&chain, &h, now()).unwrap();
    }

    #[test]
    fn rejects_self_declared_easy_target() {
        // The attack: declare U256::MAX so any hash passes.
        let chain = vec![genesis(U256::MAX >> 40)];
        let mut h = genesis(U256::MAX);
        h.height = 1;
        h.prev_hash = chain[0].hash();
        h.timestamp = T0 + 30_000;
        assert!(matches!(
            validate_pow_header(&chain, &h, now()),
            Err(AdelError::Validation(ValidationError::WrongDifficultyTarget { .. }))
        ));
    }

    #[test]
    fn rejects_insufficient_work() {
        let chain = vec![genesis(U256::MAX >> 40)];
        let p = next_block_params(&chain, 0).unwrap();
        let mut h = genesis(p.difficulty_target);
        h.height = 1;
        h.prev_hash = p.prev_hash;
        h.timestamp = T0 + 30_000;
        // 2^-40 chance per nonce: nonce 0 is practically never a solution.
        assert!(matches!(
            validate_pow_header(&chain, &h, now()),
            Err(AdelError::Validation(ValidationError::InsufficientWork))
        ));
    }

    #[test]
    fn rejects_wrong_parent() {
        let chain = vec![genesis(easy())];
        let mut h = mine_next(&chain, T0 + 30_000);
        h.prev_hash = [9u8; 32];
        assert!(matches!(
            validate_pow_header(&chain, &h, now()),
            Err(AdelError::Validation(ValidationError::InvalidPrevHash))
        ));
    }

    #[test]
    fn rejects_timestamp_not_after_median() {
        let chain = vec![genesis(easy())];
        let h = mine_next(&chain, T0); // equal to parent, not greater
        assert!(matches!(
            validate_pow_header(&chain, &h, now()),
            Err(AdelError::Validation(ValidationError::InvalidTimestamp(_)))
        ));
    }

    #[test]
    fn rejects_future_timestamp() {
        let chain = vec![genesis(easy())];
        let h = mine_next(&chain, now() + MAX_FUTURE_BLOCK_TIME_MS + 1);
        assert!(matches!(
            validate_pow_header(&chain, &h, now()),
            Err(AdelError::Validation(ValidationError::InvalidTimestamp(_)))
        ));
    }

    #[test]
    fn rejects_pos_header() {
        let chain = vec![genesis(easy())];
        let mut h = mine_next(&chain, T0 + 30_000);
        h.phase = ConsensusPhase::ProofOfStake;
        assert!(validate_pow_header(&chain, &h, now()).is_err());
    }

    /// Build a chain of headers with fixed spacing (no real PoW) to test the
    /// target schedule.  Targets are filled in from `expected_target`.
    fn synthetic_chain(len: u64, spacing_ms: u64) -> Vec<BlockHeader> {
        let mut chain = vec![genesis(genesis_difficulty_target())];
        for h in 1..len {
            let target = expected_target(&chain, h).unwrap();
            let mut hdr = genesis(target);
            hdr.height = h;
            hdr.prev_hash = chain[h as usize - 1].hash();
            hdr.timestamp = T0 + h * spacing_ms;
            chain.push(hdr);
        }
        chain
    }

    #[test]
    fn target_constant_within_window() {
        let chain = synthetic_chain(DIFFICULTY_ADJUSTMENT_INTERVAL, 1_000);
        for h in &chain {
            assert_eq!(h.difficulty_target, genesis_difficulty_target());
        }
    }

    #[test]
    fn fast_blocks_raise_difficulty_at_retarget() {
        // Blocks every 10 s instead of 30 s → target must shrink.
        let chain = synthetic_chain(DIFFICULTY_ADJUSTMENT_INTERVAL + 1, 10_000);
        let t = chain[DIFFICULTY_ADJUSTMENT_INTERVAL as usize].difficulty_target;
        assert!(t < genesis_difficulty_target());
    }

    #[test]
    fn slow_blocks_lower_difficulty_at_retarget() {
        let chain = synthetic_chain(DIFFICULTY_ADJUSTMENT_INTERVAL + 1, 3 * TARGET_BLOCK_TIME_MS);
        let t = chain[DIFFICULTY_ADJUSTMENT_INTERVAL as usize].difficulty_target;
        assert!(t > genesis_difficulty_target());
    }

    #[test]
    fn stale_genesis_timestamp_does_not_skew_first_retarget() {
        // Genesis fixed a year before launch; blocks then arrive on schedule.
        let mut chain = vec![genesis(genesis_difficulty_target())];
        chain[0].timestamp = T0 - 365 * 86_400_000;
        for h in 1..=DIFFICULTY_ADJUSTMENT_INTERVAL {
            let target = expected_target(&chain, h).unwrap();
            let mut hdr = genesis(target);
            hdr.height = h;
            hdr.prev_hash = chain[h as usize - 1].hash();
            hdr.timestamp = T0 + h * TARGET_BLOCK_TIME_MS;
            chain.push(hdr);
        }
        let t = chain[DIFFICULTY_ADJUSTMENT_INTERVAL as usize].difficulty_target;
        let g = genesis_difficulty_target();
        // Within ~2 % of genesis, not 4× easier.
        assert!(t <= g && t > g / 100 * 97, "target drifted: {t} vs {g}");
    }

    #[test]
    fn median_time_past_uses_last_eleven() {
        let chain = synthetic_chain(20, 1_000);
        // Blocks 9..=19 → median is block 14.
        assert_eq!(median_time_past(&chain, 20).unwrap(), T0 + 14_000);
        // Only genesis available.
        assert_eq!(median_time_past(&chain, 1).unwrap(), T0);
    }

    #[test]
    fn seed_is_genesis_for_first_epoch() {
        let chain = synthetic_chain(3, 1_000);
        assert_eq!(seed_hash(&chain, 2).unwrap(), Hash256(chain[0].hash()));
    }
}
