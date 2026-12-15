//! Fee distribution to validators in Phase 2 (PoS).
//!
//! ## Reward model
//!
//! No new coins are minted in PoS.  Of the total fees collected in a block:
//!
//! * **30%** is permanently burned (deflation mechanism).
//! * **70%** is distributed among active validators **proportional to their stake**.
//!
//! Rounding dust (from integer division) is accumulated in `undistributed` and
//! can be burned or rolled forward by the caller.

use adel_core::params::FEE_BURN_PERCENT;

use super::staking::ValidatorSet;

// ── Reward record ─────────────────────────────────────────────────────────────

/// A per-validator reward entry produced by [`distribute_rewards`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatorReward {
    /// `BLAKE3(pubkey)[0..20]` of the recipient validator.
    pub pubkey_hash: [u8; 20],
    /// Reward address (`Validator::reward_address`).
    pub reward_address: [u8; 20],
    /// Amount awarded in satoshis.
    pub amount: u64,
}

// ── Core helpers ──────────────────────────────────────────────────────────────

/// Compute the amounts to distribute from a total fee pool.
///
/// Returns `(validator_pool, burned_amount)` where
/// `validator_pool + burned_amount <= total_fees` (dust may be lost to
/// integer rounding).
pub fn compute_reward_split(total_fees: u64) -> (u64, u64) {
    let burned = total_fees * FEE_BURN_PERCENT / 100;
    let validator_reward = total_fees - burned;
    (validator_reward, burned)
}

// ── Stake-proportional distribution ──────────────────────────────────────────

/// Distribute `total_fees` among the active validators proportional to stake.
///
/// ## Returns
///
/// `(rewards, burned)` where:
/// * `rewards` — one entry per active validator with a non-zero allocation.
/// * `burned` — the 30% fee burn **plus** any satoshi dust lost to integer
///   rounding so that callers can account for it cleanly.
///
/// Returns an empty `rewards` vec and burns everything if there are no active
/// validators.
pub fn distribute_rewards(
    validators: &ValidatorSet,
    total_fees: u64,
) -> (Vec<ValidatorReward>, u64) {
    let (validator_pool, base_burned) = compute_reward_split(total_fees);

    let active = validators.active_validators();
    let total_stake = validators.total_stake();

    if active.is_empty() || total_stake == 0 {
        // No validators — burn the whole amount.
        return (vec![], total_fees);
    }

    let mut rewards: Vec<ValidatorReward> = Vec::with_capacity(active.len());
    let mut distributed: u64 = 0;

    for v in &active {
        // Use u128 intermediate to prevent overflow when validator_pool * stake
        // exceeds u64::MAX (possible with large stakes near the 17M ADEL cap).
        // `saturating_mul` would silently cap at u64::MAX and lose proportionality.
        let share = ((validator_pool as u128)
            .saturating_mul(v.stake as u128)
            / (total_stake as u128)) as u64;
        if share > 0 {
            rewards.push(ValidatorReward {
                pubkey_hash: v.pubkey_hash,
                reward_address: v.reward_address,
                amount: share,
            });
        }
        distributed = distributed.saturating_add(share);
    }

    // Any satoshi dust from rounding is added to the burned total.
    let dust = validator_pool.saturating_sub(distributed);
    let total_burned = base_burned.saturating_add(dust);

    (rewards, total_burned)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pos::staking::{Validator, ValidatorSet, ValidatorStatus};

    fn make_validator(id: u8, stake: u64) -> Validator {
        let mut hash = [0u8; 20];
        hash[0] = id;
        Validator {
            pubkey_hash: hash,
            pubkey: vec![],
            stake,
            reward_address: hash,
            registered_at: 0,
            last_active: 0,
            blocks_proposed: 0,
            status: ValidatorStatus::Active,
        }
    }

    // ── compute_reward_split ──────────────────────────────────────────────────

    #[test]
    fn split_adds_up() {
        let total = 10_000u64;
        let (reward, burned) = compute_reward_split(total);
        assert_eq!(reward + burned, total);
    }

    #[test]
    fn thirty_percent_burned() {
        let (_, burned) = compute_reward_split(1000);
        assert_eq!(burned, 300);
    }

    // ── distribute_rewards ────────────────────────────────────────────────────

    #[test]
    fn no_validators_burns_everything() {
        let vs = ValidatorSet::new();
        let (rewards, burned) = distribute_rewards(&vs, 10_000);
        assert!(rewards.is_empty());
        assert_eq!(burned, 10_000);
    }

    #[test]
    fn equal_stake_splits_equally() {
        use adel_core::params::MIN_STAKE;
        let mut vs = ValidatorSet::new();
        vs.register(make_validator(0x01, MIN_STAKE)).unwrap();
        vs.register(make_validator(0x02, MIN_STAKE)).unwrap();

        // 10_000 total: 30% burned = 3_000; 7_000 split 50/50 = 3_500 each
        let (rewards, burned) = distribute_rewards(&vs, 10_000);
        assert_eq!(rewards.len(), 2);
        let total_reward: u64 = rewards.iter().map(|r| r.amount).sum();
        assert_eq!(total_reward + burned, 10_000);
        for r in &rewards {
            assert_eq!(r.amount, 3_500);
        }
    }

    #[test]
    fn proportional_to_stake() {
        use adel_core::params::MIN_STAKE;
        let mut vs = ValidatorSet::new();
        // Validator A has 3× the stake of B
        vs.register(make_validator(0x01, MIN_STAKE * 3)).unwrap();
        vs.register(make_validator(0x02, MIN_STAKE)).unwrap();

        let (rewards, burned) = distribute_rewards(&vs, 10_000);
        let total_reward: u64 = rewards.iter().map(|r| r.amount).sum();
        assert_eq!(total_reward + burned, 10_000);

        let a = rewards.iter().find(|r| r.pubkey_hash[0] == 0x01).unwrap();
        let b = rewards.iter().find(|r| r.pubkey_hash[0] == 0x02).unwrap();
        assert_eq!(a.amount, b.amount * 3, "3:1 stake ratio must yield 3:1 rewards");
    }

    #[test]
    fn reward_addresses_match_validators() {
        use adel_core::params::MIN_STAKE;
        let mut vs = ValidatorSet::new();
        vs.register(make_validator(0x42, MIN_STAKE)).unwrap();
        let (rewards, _) = distribute_rewards(&vs, 1_000);
        let expected_addr: [u8; 20] = {
            let mut a = [0u8; 20];
            a[0] = 0x42;
            a
        };
        assert_eq!(rewards[0].reward_address, expected_addr);
    }
}
