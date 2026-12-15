//! Weighted-random validator selection using stake as weight.
//!
//! Algorithm:
//!   seed  = BLAKE3(prev_block_hash || epoch || slot)
//!   index = u64::from_le_bytes(seed[0..8]) % total_staked
//!   Walk validators sorted by stake until cumulative stake ≥ index.

use adel_core::{Hash256, params::EPOCH_LENGTH};
use super::staking::{Validator, ValidatorSet};

/// Select the block proposer for a given slot.
///
/// Returns a reference to the selected validator, or `None` if the set is empty.
pub fn select_proposer<'a>(
    validator_set: &'a ValidatorSet,
    prev_block_hash: &Hash256,
    epoch: u64,
    slot: u64,
) -> Option<&'a Validator> {
    let active = validator_set.active_validators();
    if active.is_empty() {
        return None;
    }

    let total = validator_set.total_stake();
    if total == 0 {
        return None;
    }

    // Deterministic seed
    let mut seed_input = Vec::with_capacity(48);
    seed_input.extend_from_slice(&prev_block_hash.0);
    seed_input.extend_from_slice(&epoch.to_le_bytes());
    seed_input.extend_from_slice(&slot.to_le_bytes());
    let seed = Hash256::digest(&seed_input);

    // Weighted index
    let index = u64::from_le_bytes(seed.0[..8].try_into().unwrap()) % total;

    // Use u128 to avoid overflow when summing stakes:
    // up to MAX_VALIDATORS (1024) × MAX stake each could overflow u64.
    let mut cumulative: u128 = 0;
    let index_wide = index as u128;
    for validator in &active {
        cumulative = cumulative.saturating_add(validator.stake as u128);
        if cumulative > index_wide {
            return Some(validator);
        }
    }

    // Fallback: return last validator (rounding edge)
    active.last().copied()
}

/// Compute the current epoch and slot from a block height.
pub fn height_to_epoch_slot(height: u64) -> (u64, u64) {
    let epoch = height / EPOCH_LENGTH;
    let slot  = height % EPOCH_LENGTH;
    (epoch, slot)
}
