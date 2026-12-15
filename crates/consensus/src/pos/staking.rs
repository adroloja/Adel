//! Validator registry and staking state.

use std::collections::HashMap;
use serde::{Deserialize, Serialize};
use adel_core::{Hash256, params::{MAX_VALIDATORS, MIN_STAKE, UNSTAKING_PERIOD}};

/// Current state of a registered validator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValidatorStatus {
    Active,
    Jailed,
    Unstaking { release_height: u64 },
    Removed,
}

/// Full validator record stored in the state trie.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Validator {
    /// BLAKE3(dilithium_pubkey)[0..20]
    pub pubkey_hash: [u8; 20],
    /// Full Dilithium3 public key (1,952 bytes) — needed to verify block sigs
    pub pubkey: Vec<u8>,
    /// Staked amount in satoshis
    pub stake: u64,
    /// Address that receives staking rewards
    pub reward_address: [u8; 20],
    /// Block height at which this validator registered
    pub registered_at: u64,
    /// Block height at which this validator last proposed a block
    pub last_active: u64,
    /// Total blocks proposed
    pub blocks_proposed: u64,
    /// Current status
    pub status: ValidatorStatus,
}

impl Validator {
    pub fn is_active(&self) -> bool {
        self.status == ValidatorStatus::Active
    }

    pub fn effective_stake(&self) -> u64 {
        if self.is_active() { self.stake } else { 0 }
    }
}

/// The complete set of validators for an epoch.
#[derive(Debug, Default, Clone)]
pub struct ValidatorSet {
    /// Keyed by pubkey_hash
    validators: HashMap<[u8; 20], Validator>,
    /// Sorted list of active validators by stake (descending) for selection
    active_sorted: Vec<[u8; 20]>,
    /// Sum of all active stakes
    total_stake: u64,
}

impl ValidatorSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new validator (or update an existing one).
    pub fn register(&mut self, validator: Validator) -> Result<(), StakingError> {
        if validator.stake < MIN_STAKE {
            return Err(StakingError::InsufficientStake {
                need: MIN_STAKE,
                have: validator.stake,
            });
        }
        if self.active_count() >= MAX_VALIDATORS
            && !self.validators.contains_key(&validator.pubkey_hash)
        {
            return Err(StakingError::ValidatorSetFull);
        }
        self.validators.insert(validator.pubkey_hash, validator);
        self.rebuild_sorted();
        Ok(())
    }

    /// Begin unstaking process for a validator.
    pub fn begin_unstaking(
        &mut self,
        pubkey_hash: &[u8; 20],
        release_height: u64,
    ) -> Result<(), StakingError> {
        let v = self.validators.get_mut(pubkey_hash)
            .ok_or(StakingError::NotFound(*pubkey_hash))?;
        v.status = ValidatorStatus::Unstaking { release_height };
        self.rebuild_sorted();
        Ok(())
    }

    /// Remove a fully unstaked or jailed validator.
    pub fn remove(&mut self, pubkey_hash: &[u8; 20]) {
        self.validators.remove(pubkey_hash);
        self.rebuild_sorted();
    }

    pub fn get(&self, pubkey_hash: &[u8; 20]) -> Option<&Validator> {
        self.validators.get(pubkey_hash)
    }

    pub fn get_mut(&mut self, pubkey_hash: &[u8; 20]) -> Option<&mut Validator> {
        self.validators.get_mut(pubkey_hash)
    }

    pub fn active_count(&self) -> usize {
        self.active_sorted.len()
    }

    pub fn total_stake(&self) -> u64 {
        self.total_stake
    }

    pub fn active_validators(&self) -> Vec<&Validator> {
        self.active_sorted
            .iter()
            .filter_map(|h| self.validators.get(h))
            .collect()
    }

    fn rebuild_sorted(&mut self) {
        self.active_sorted = self
            .validators
            .values()
            .filter(|v| v.is_active())
            .map(|v| v.pubkey_hash)
            .collect();
        self.active_sorted.sort_by(|a, b| {
            let sa = self.validators[a].stake;
            let sb = self.validators[b].stake;
            sb.cmp(&sa) // descending by stake
        });
        // Use checked fold to detect overflow; saturate at u64::MAX rather
        // than wrapping (wrap would undercount total stake and corrupt selection).
        self.total_stake = self
            .active_sorted
            .iter()
            .fold(0u64, |acc, h| {
                acc.saturating_add(self.validators[h].stake)
            });
    }
}

// ── RegisterStakeRequest ──────────────────────────────────────────────────────

/// Input to [`ValidatorSet::register_validator`].
///
/// The caller provides the raw Dilithium3 public key; the `pubkey_hash`
/// (`BLAKE3(pubkey)[0..20]`) is derived automatically.
#[derive(Debug, Clone)]
pub struct RegisterStakeRequest {
    /// Full Dilithium3 public key (1,952 bytes).
    pub pubkey: Vec<u8>,
    /// Amount of ADEL to stake, in satoshis.
    pub stake: u64,
    /// Address that will receive staking rewards.
    pub reward_address: [u8; 20],
    /// Block height at which this request is being processed.
    pub registered_at: u64,
}

impl ValidatorSet {
    /// Register a validator from a [`RegisterStakeRequest`].
    ///
    /// Computes `pubkey_hash = BLAKE3(pubkey)[0..20]` and delegates to
    /// [`register`][Self::register].
    pub fn register_validator(&mut self, req: RegisterStakeRequest) -> Result<[u8; 20], StakingError> {
        let full_hash = Hash256::digest(&req.pubkey);
        let mut pubkey_hash = [0u8; 20];
        pubkey_hash.copy_from_slice(&full_hash.0[..20]);

        let validator = Validator {
            pubkey_hash,
            pubkey: req.pubkey,
            stake: req.stake,
            reward_address: req.reward_address,
            registered_at: req.registered_at,
            last_active: req.registered_at,
            blocks_proposed: 0,
            status: ValidatorStatus::Active,
        };
        self.register(validator)?;
        Ok(pubkey_hash)
    }

    /// Begin the unbonding process for a validator.
    ///
    /// Sets status to `Unstaking { release_height }` where
    /// `release_height = current_height + UNSTAKING_PERIOD`.
    /// The validator's stake is released once the release height is reached.
    ///
    /// Returns `Err(StakingError::NotFound)` if the pubkey_hash is unknown.
    pub fn unregister_validator(
        &mut self,
        pubkey_hash: &[u8; 20],
        current_height: u64,
    ) -> Result<u64, StakingError> {
        // Saturate at u64::MAX rather than wrapping; a saturated release height
        // will simply never be reached, keeping the validator in Unstaking state
        // (safe) rather than releasing funds immediately.
        let release_height = current_height.saturating_add(UNSTAKING_PERIOD);
        self.begin_unstaking(pubkey_hash, release_height)?;
        Ok(release_height)
    }
}

// ── Errors ────────────────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum StakingError {
    #[error("insufficient stake: need {need}, have {have}")]
    InsufficientStake { need: u64, have: u64 },
    #[error("validator set is full ({MAX_VALIDATORS} validators)")]
    ValidatorSetFull,
    #[error("validator not found")]
    NotFound([u8; 20]),
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use adel_core::params::UNSTAKING_PERIOD;

    fn dummy_pubkey(id: u8) -> Vec<u8> {
        // 1952-byte Dilithium3 pubkey placeholder — use 32 bytes for test speed.
        vec![id; 32]
    }

    #[test]
    fn register_validator_derives_pubkey_hash() {
        let mut vs = ValidatorSet::new();
        let pubkey = dummy_pubkey(0xAB);
        let hash = vs
            .register_validator(RegisterStakeRequest {
                pubkey: pubkey.clone(),
                stake: MIN_STAKE,
                reward_address: [0xAB; 20],
                registered_at: 0,
            })
            .unwrap();

        // Hash must be BLAKE3(pubkey)[0..20]
        let expected_full = Hash256::digest(&pubkey);
        let mut expected: [u8; 20] = [0u8; 20];
        expected.copy_from_slice(&expected_full.0[..20]);
        assert_eq!(hash, expected);
        assert!(vs.get(&hash).is_some());
    }

    #[test]
    fn register_validator_rejects_low_stake() {
        let mut vs = ValidatorSet::new();
        let result = vs.register_validator(RegisterStakeRequest {
            pubkey: dummy_pubkey(0x01),
            stake: MIN_STAKE - 1,
            reward_address: [0u8; 20],
            registered_at: 0,
        });
        assert!(matches!(result, Err(StakingError::InsufficientStake { .. })));
    }

    #[test]
    fn unregister_validator_sets_unstaking_status() {
        let mut vs = ValidatorSet::new();
        let hash = vs
            .register_validator(RegisterStakeRequest {
                pubkey: dummy_pubkey(0x01),
                stake: MIN_STAKE,
                reward_address: [0u8; 20],
                registered_at: 0,
            })
            .unwrap();

        let release = vs.unregister_validator(&hash, 100).unwrap();
        assert_eq!(release, 100 + UNSTAKING_PERIOD);

        let v = vs.get(&hash).unwrap();
        assert_eq!(v.status, ValidatorStatus::Unstaking { release_height: release });
        // Unstaking validators are no longer in the active set
        assert_eq!(vs.active_count(), 0);
    }

    #[test]
    fn unregister_unknown_returns_error() {
        let mut vs = ValidatorSet::new();
        let result = vs.unregister_validator(&[0xFF; 20], 0);
        assert!(matches!(result, Err(StakingError::NotFound(_))));
    }
}
