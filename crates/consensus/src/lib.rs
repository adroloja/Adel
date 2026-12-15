pub mod bft;
pub mod pos;
pub mod pow;
pub mod transition;
pub mod tx_check;
pub mod validation;

// ── BFT ───────────────────────────────────────────────────────────────────────

pub use bft::engine::{BftEngine, BftOutcome, BftPhase};
pub use bft::finality::{CommitteeSelector, FinalityCheckpoint, FinalityTracker, COMMITTEE_SIZE};
pub use bft::vote::{BftVote, VotePool, VoteType};

// ── PoS ───────────────────────────────────────────────────────────────────────

pub use pos::rewards::{compute_reward_split, distribute_rewards, ValidatorReward};
pub use pos::selection::{height_to_epoch_slot, select_proposer};
pub use pos::slashing::{
    slash_double_sign, slash_double_vote, slash_downtime, DoubleSignEvidence,
    DoubleVoteEvidence, DoubleVotePhase,
};
pub use pos::staking::{
    RegisterStakeRequest, StakingError, Validator, ValidatorSet, ValidatorStatus,
};

// ── PoW ───────────────────────────────────────────────────────────────────────

pub use pow::difficulty::DifficultyAdjuster;
pub use pow::miner::{
    mine_block, mine_block_async, mine_block_parallel, MineResult, MinerConfig, MiningMetrics,
};
pub use pow::randomx::{
    key_block_height, seed_height, RandomXContext, KEY_BLOCK_INTERVAL, RANDOMX_ENABLED,
};
pub use pow::{
    expected_target, median_time_past, next_block_params, seed_hash, validate_pow_block, validate_pow_header,
    verify_pow_with_key, ChainView, NextBlockParams,
};

// ── Transition ────────────────────────────────────────────────────────────────

pub use transition::{check_phase_transition, ChainPhase, TransitionState, OVERLAP_PERIOD};

// ── Validation ────────────────────────────────────────────────────────────────

pub use tx_check::{check_transaction, check_transaction_shape};
pub use validation::BlockValidator;
