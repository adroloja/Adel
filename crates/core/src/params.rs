//! Protocol constants — single authoritative source for the entire workspace.

use primitive_types::U256;

// ── Supply & emission ────────────────────────────────────────────────────────

/// Hard cap: 17,000,000 ADEL expressed in satoshis (1 ADEL = 10^8 sat).
///
/// Emission is engineered to hit this value *exactly* (see
/// [`FINAL_BLOCK_BONUS`]), so the cap is both a ceiling and the final supply.
pub const MAX_SUPPLY: u64 = 1_700_000_000_000_000;

/// Alias for `MAX_SUPPLY` (backward-compat name).
pub const SUPPLY_CAP: u64 = MAX_SUPPLY;

/// Blocks produced per day at the target block time (2,880 @ 30 s).
pub const BLOCKS_PER_DAY: u64 = 86_400_000 / TARGET_BLOCK_TIME_MS;

/// Block reward halves every N blocks: 730 days ≈ 2 years (2,102,400 blocks).
pub const HALVING_INTERVAL: u64 = 730 * BLOCKS_PER_DAY;

/// Number of reward eras. Era `i` pays `INITIAL_BLOCK_REWARD >> i`.
/// 4 eras × 2 years ⇒ PoW emission ends after ~8 years.
pub const EMISSION_ERAS: u64 = 4;

/// First height with zero block subsidy (8,409,600 ≈ 8 years).
/// From here on miners earn only fees and the PoW→PoS transition window opens.
pub const EMISSION_END_HEIGHT: u64 = HALVING_INTERVAL * EMISSION_ERAS;

/// Genesis block reward: 4.31253168 ADEL in satoshis.
///
/// The largest multiple of 8 (so every halving divides exactly) for which
/// `HALVING_INTERVAL × R × (1 + ½ + ¼ + ⅛) ≤ MAX_SUPPLY`.
///
/// | Era | Years | Reward / block  | Era emission     | Cumulative |
/// |-----|-------|-----------------|------------------|------------|
/// | 0   | 0–2   | 4.31253168 ADEL | ~9,066,666 ADEL  | 53.3 %     |
/// | 1   | 2–4   | 2.15626584 ADEL | ~4,533,333 ADEL  | 80.0 %     |
/// | 2   | 4–6   | 1.07813292 ADEL | ~2,266,666 ADEL  | 93.3 %     |
/// | 3   | 6–8   | 0.53906646 ADEL | ~1,133,333 ADEL  | 100 %      |
pub const INITIAL_BLOCK_REWARD: u64 = 431_253_168;

/// Sum of the regular per-block subsidies over all eras (without the bonus).
const fn scheduled_emission() -> u64 {
    let mut total = 0u64;
    let mut era = 0u64;
    while era < EMISSION_ERAS {
        total += (INITIAL_BLOCK_REWARD >> era) * HALVING_INTERVAL;
        era += 1;
    }
    total
}

/// Rounding remainder (0.11744 ADEL) paid on top of the subsidy of the very
/// last emission block (`EMISSION_END_HEIGHT - 1`), so that total emission is
/// exactly `MAX_SUPPLY`.
pub const FINAL_BLOCK_BONUS: u64 = MAX_SUPPLY - scheduled_emission();

// Compile-time guarantees on the emission schedule.
const _: () = assert!(INITIAL_BLOCK_REWARD % (1 << (EMISSION_ERAS - 1)) == 0);
const _: () = assert!(scheduled_emission() <= MAX_SUPPLY);
const _: () = assert!(FINAL_BLOCK_BONUS < INITIAL_BLOCK_REWARD >> (EMISSION_ERAS - 1));

/// Coinbase outputs are spendable only after this many confirmations.
pub const COINBASE_MATURITY: u64 = 20;

/// Minimum fee per transaction in satoshis (1 satoshi = 0.00000001 ADEL).
pub const MIN_TX_FEE: u64 = 1; // absolute minimum

/// Percentage of the fee permanently burned (sent to address zero).
pub const FEE_BURN_PERCENT: u64 = 30;

// ── Block timing ─────────────────────────────────────────────────────────────

/// Target block interval in milliseconds (30 seconds).
pub const TARGET_BLOCK_TIME_MS: u64 = 30_000;

/// Difficulty re-targets every N blocks (144 blocks × 30 s ≈ 72 minutes).
/// Shorter than Bitcoin's 2016-block window so the network self-corrects
/// quickly during the bootstrap phase when hashrate is volatile.
pub const DIFFICULTY_ADJUSTMENT_INTERVAL: u64 = 144;

/// Maximum factor by which the target may change in one adjustment
/// (the measured window time is clamped to `[expected / 4, expected × 4]`).
pub const DIFF_MAX_ADJUST_FACTOR: u64 = 4;

/// Number of previous blocks whose median timestamp a new block must exceed.
pub const MEDIAN_TIME_SPAN: u64 = 11;

/// A block timestamp may be at most this far ahead of the local clock (10 min).
pub const MAX_FUTURE_BLOCK_TIME_MS: u64 = 10 * 60 * 1_000;

// ── Block limits ─────────────────────────────────────────────────────────────

/// Maximum serialized block size (2 MiB).  Must stay below the gossip message
/// limit in `adel-network`, or full blocks cannot propagate.
pub const MAX_BLOCK_SIZE: usize = 2 * 1024 * 1024;

/// Maximum serialized size of one non-coinbase transaction.
pub const MAX_TX_SIZE: usize = 100 * 1024;

/// Maximum length of the free-form coinbase message.
pub const MAX_COINBASE_MESSAGE: usize = 100;

/// Deepest reorganisation a node will follow.
pub const MAX_REORG_DEPTH: u64 = 100;

/// Maximum transactions per block (theoretical ceiling for ~5 k TPS @ 30 s).
pub const MAX_TX_PER_BLOCK: usize = 150_000;

// ── BFT finality ─────────────────────────────────────────────────────────────

/// A BFT checkpoint is produced every N blocks (~2.5 minutes @ 30 s).
pub const BFT_FINALITY_DEPTH: u64 = 5;

/// Timeout per BFT voting phase in milliseconds.
pub const BFT_PHASE_TIMEOUT_MS: u64 = 5_000;

/// BFT supermajority: ⌈2/3 × N⌉ votes needed.
pub const BFT_QUORUM_NUMERATOR: u64 = 2;
pub const BFT_QUORUM_DENOMINATOR: u64 = 3;

// ── PoS parameters ───────────────────────────────────────────────────────────

/// Minimum stake to become a validator: 1,000 ADEL in satoshis.
pub const MIN_STAKE: u64 = 100_000_000_000;

/// Maximum number of active validators.
pub const MAX_VALIDATORS: usize = 1_024;

/// Epoch length in blocks (~60 hours @ 30 s).
pub const EPOCH_LENGTH: u64 = 7_200;

/// Blocks a validator must wait after initiating unstaking.
pub const UNSTAKING_PERIOD: u64 = 14_400;

/// Double-sign slashing penalty (10% of stake).
pub const SLASH_DOUBLE_SIGN_PCT: u64 = 10;

/// Downtime slashing penalty (1% of stake).
pub const SLASH_DOWNTIME_PCT: u64 = 1;

/// Consecutive missed blocks before a downtime slash fires.
pub const DOWNTIME_THRESHOLD: u64 = 100;

/// Minimum validators required to activate PoS.
pub const MIN_VALIDATORS_FOR_POS: usize = 100;

/// Registration window during the PoW→PoS transition (blocks).
pub const TRANSITION_WINDOW: u64 = 100;

// ── Cryptographic sizes ───────────────────────────────────────────────────────

/// Dilithium3 signature size in bytes (FIPS 204 ML-DSA-65).
pub const DILITHIUM3_SIG_SIZE: usize = 3_309;

/// Dilithium3 public key size in bytes.
pub const DILITHIUM3_PK_SIZE: usize = 1_952;

/// BLAKE3 digest size (= address hash input size).
pub const HASH_SIZE: usize = 32;

// ── Address encoding ─────────────────────────────────────────────────────────

/// Mainnet address version byte (Bech32m HRP "adel").
pub const ADDR_VERSION_MAINNET: u8 = 0x00;

/// Testnet address version byte (Bech32m HRP "tadel").
pub const ADDR_VERSION_TESTNET: u8 = 0x6F;

/// Address checksum size in bytes (first 4 bytes of double-BLAKE3).
pub const CHECKSUM_SIZE: usize = 4;

// ── Network ───────────────────────────────────────────────────────────────────

pub const DEFAULT_P2P_PORT: u16 = 30_333;
pub const TESTNET_P2P_PORT: u16 = 30_334;
pub const DEFAULT_RPC_PORT: u16 = 8_332;

pub const MAX_OUTBOUND_PEERS: usize = 128;
pub const MAX_INBOUND_PEERS: usize = 64;

pub const CHAIN_ID_MAINNET: u32 = 0x4144_454C; // "ADEL"
pub const CHAIN_ID_TESTNET: u32 = 0x5441_444C; // "TADL" (testnet)

pub const NETWORK_MAGIC_MAINNET: [u8; 4] = [0xB1, 0x7C, 0x01, 0xD0];
pub const NETWORK_MAGIC_TESTNET: [u8; 4] = [0x54, 0xE5, 0x7C, 0xAB];

pub const ADDR_HRP_MAINNET: &str = "adel";
pub const ADDR_HRP_TESTNET: &str = "tadel";

// ── Computed helpers ─────────────────────────────────────────────────────────

/// Block subsidy at a given height (in satoshis), excluding fees.
///
/// Returns 0 for `height >= EMISSION_END_HEIGHT` — the signal that all
/// minable coins have been emitted and the chain should switch to PoS.
#[must_use]
pub fn block_reward(height: u64) -> u64 {
    if height >= EMISSION_END_HEIGHT {
        return 0;
    }
    let base = INITIAL_BLOCK_REWARD >> (height / HALVING_INTERVAL);
    if height == EMISSION_END_HEIGHT - 1 {
        base + FINAL_BLOCK_BONUS
    } else {
        base
    }
}

/// Cumulative subsidy emitted by blocks `0..height` (excludes fees).
#[must_use]
pub fn cumulative_supply(height: u64) -> u64 {
    let capped = height.min(EMISSION_END_HEIGHT);
    let mut total: u64 = 0;
    let mut era: u64 = 0;
    while era < EMISSION_ERAS {
        let era_start = era * HALVING_INTERVAL;
        if era_start >= capped {
            break;
        }
        let blocks = (era_start + HALVING_INTERVAL).min(capped) - era_start;
        total += (INITIAL_BLOCK_REWARD >> era) * blocks;
        era += 1;
    }
    if height >= EMISSION_END_HEIGHT {
        total += FINAL_BLOCK_BONUS;
    }
    total
}

/// True once block subsidy emission has ended at `height`, i.e. the chain
/// MUST begin the PoW→PoS transition.
///
/// Height-based on purpose: the stored "total supply mined" also counts fees
/// paid to miners (and miners may under-claim), so it cannot be compared
/// against `MAX_SUPPLY` reliably.
#[must_use]
#[inline]
pub fn should_transition_to_pos(height: u64) -> bool {
    height >= EMISSION_END_HEIGHT
}

/// Expected total window time for one difficulty adjustment interval (ms).
#[must_use]
#[inline]
pub fn expected_adjustment_window_ms() -> u64 {
    DIFFICULTY_ADJUSTMENT_INTERVAL * TARGET_BLOCK_TIME_MS
}

/// Genesis difficulty in bits: ~2^15 = 32,768 RandomX hashes per block.
///
/// Calibrated 2026-12-10 with `cargo run --release -p adel-consensus
/// --example hashrate`: RandomX light mode measured ~63 H/s per thread and
/// ~1,200 H/s on a 24-thread desktop CPU, so one such machine finds a block
/// every ~27 s at genesis.  An 8-thread laptop (~400 H/s) takes ~80 s; the
/// retarget (×4 per 144 blocks) converges within a few hours either way.
pub const GENESIS_DIFFICULTY_BITS: u32 = 15;

/// Genesis difficulty target for RandomX **light mode**.
///
/// Value: `U256::MAX >> GENESIS_DIFFICULTY_BITS` — ~2^GENESIS_DIFFICULTY_BITS
/// hashes per block on average.  See [`GENESIS_DIFFICULTY_BITS`] for the
/// calibration.  The target re-adjusts every
/// [`DIFFICULTY_ADJUSTMENT_INTERVAL`] blocks to keep 30 s blocks.
pub fn genesis_difficulty_target() -> U256 {
    U256::MAX >> GENESIS_DIFFICULTY_BITS
}

/// Easiest target ever allowed (`U256::MAX >> 8`).
///
/// Lower than genesis difficulty so the chain can keep producing blocks even
/// if hashrate falls far below the bootstrap estimate.
pub fn pow_limit() -> U256 {
    U256::MAX >> 8
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_shape() {
        assert_eq!(BLOCKS_PER_DAY, 2_880);
        assert_eq!(HALVING_INTERVAL, 2_102_400);
        assert_eq!(EMISSION_END_HEIGHT, 8_409_600);
        // ~2 years per halving, ~8 years total at the target block time.
        let years = |blocks: u64| blocks as f64 * 30.0 / (365.25 * 86_400.0);
        assert!((years(HALVING_INTERVAL) - 2.0).abs() < 0.01);
        assert!((7.0..=10.0).contains(&years(EMISSION_END_HEIGHT)));
    }

    #[test]
    fn reward_halves_correctly() {
        assert_eq!(block_reward(0),                    431_253_168);
        assert_eq!(block_reward(HALVING_INTERVAL - 1), 431_253_168);
        assert_eq!(block_reward(HALVING_INTERVAL),     215_626_584);
        assert_eq!(block_reward(HALVING_INTERVAL * 2), 107_813_292);
        assert_eq!(block_reward(HALVING_INTERVAL * 3),  53_906_646);
    }

    #[test]
    fn last_block_carries_bonus_then_zero() {
        assert_eq!(FINAL_BLOCK_BONUS, 11_744_000);
        assert_eq!(block_reward(EMISSION_END_HEIGHT - 2), 53_906_646);
        assert_eq!(block_reward(EMISSION_END_HEIGHT - 1), 53_906_646 + FINAL_BLOCK_BONUS);
        assert_eq!(block_reward(EMISSION_END_HEIGHT), 0);
        assert_eq!(block_reward(u64::MAX), 0);
    }

    #[test]
    fn total_emission_is_exactly_max_supply() {
        assert_eq!(cumulative_supply(EMISSION_END_HEIGHT), MAX_SUPPLY);
        assert_eq!(cumulative_supply(u64::MAX), MAX_SUPPLY);
        assert_eq!(cumulative_supply(EMISSION_END_HEIGHT - 1), MAX_SUPPLY - block_reward(EMISSION_END_HEIGHT - 1));
    }

    #[test]
    fn cumulative_supply_matches_block_rewards_at_era_boundaries() {
        let mut expected = 0u64;
        for era in 0..EMISSION_ERAS {
            assert_eq!(cumulative_supply(era * HALVING_INTERVAL), expected);
            assert_eq!(cumulative_supply(era * HALVING_INTERVAL + 1), expected + block_reward(era * HALVING_INTERVAL));
            expected += block_reward(era * HALVING_INTERVAL) * HALVING_INTERVAL;
        }
        assert_eq!(expected + FINAL_BLOCK_BONUS, MAX_SUPPLY);
    }

    #[test]
    fn cumulative_supply_monotonic_and_capped() {
        let mut prev = 0;
        for &h in &[0u64, 1, 1_000, HALVING_INTERVAL, 5_000_000, EMISSION_END_HEIGHT - 1, EMISSION_END_HEIGHT, 100_000_000] {
            let s = cumulative_supply(h);
            assert!(s >= prev && s <= MAX_SUPPLY, "bad supply {s} at {h}");
            prev = s;
        }
    }

    #[test]
    fn transition_trigger() {
        assert!(!should_transition_to_pos(EMISSION_END_HEIGHT - 1));
        assert!(should_transition_to_pos(EMISSION_END_HEIGHT));
        assert!(should_transition_to_pos(EMISSION_END_HEIGHT + 1));
    }

    #[test]
    fn expected_window_ms() {
        assert_eq!(expected_adjustment_window_ms(), 144 * 30_000);
    }

    #[test]
    fn genesis_target_is_reasonable() {
        let target = genesis_difficulty_target();
        // Must be less than U256::MAX and greater than zero
        assert!(target > U256::zero());
        assert!(target < U256::MAX);
        assert!(target <= pow_limit());
    }
}
