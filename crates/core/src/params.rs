//! Protocol constants — single authoritative source for the entire workspace.

use primitive_types::U256;

// ── Supply & emission ────────────────────────────────────────────────────────

/// Hard cap: 21,000,000 ADL expressed in satoshis (1 ADL = 10^8 sat).
pub const MAX_SUPPLY: u64 = 2_100_000_000_000_000;

/// Alias for `MAX_SUPPLY` (backward-compat name).
pub const SUPPLY_CAP: u64 = MAX_SUPPLY;

/// Genesis block reward: 50.00000000 ADL in satoshis.
pub const INITIAL_BLOCK_REWARD: u64 = 5_000_000_000;

/// Block reward halves every N blocks.
///
/// At `HALVING_INTERVAL * 32` blocks the reward underflows to 0, signalling the
/// end of PoW emission and the start of the PoW→PoS transition window.
pub const HALVING_INTERVAL: u64 = 210_000;

/// Coinbase outputs are spendable only after this many confirmations.
pub const COINBASE_MATURITY: u64 = 20;

/// Minimum fee per transaction in satoshis (1 satoshi = 0.00000001 ADL).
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

/// Minimum adjustment ratio to prevent extreme difficulty drops (×0.25).
pub const DIFF_RATIO_MIN: f64 = 0.25;

/// Maximum adjustment ratio to prevent extreme difficulty spikes (×4.0).
pub const DIFF_RATIO_MAX: f64 = 4.0;

// ── Block limits ─────────────────────────────────────────────────────────────

/// Maximum block size in bytes (10 MiB).
pub const MAX_BLOCK_SIZE: usize = 10_485_760;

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

/// Minimum stake to become a validator: 1,000 ADL in satoshis.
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

/// Mainnet address version byte (Bech32m HRP "adl").
pub const ADDR_VERSION_MAINNET: u8 = 0x00;

/// Testnet address version byte (Bech32m HRP "tadl").
pub const ADDR_VERSION_TESTNET: u8 = 0x6F;

/// Address checksum size in bytes (first 4 bytes of double-BLAKE3).
pub const CHECKSUM_SIZE: usize = 4;

// ── Network ───────────────────────────────────────────────────────────────────

pub const DEFAULT_P2P_PORT: u16 = 30_333;
pub const TESTNET_P2P_PORT: u16 = 30_334;
pub const DEFAULT_RPC_PORT: u16 = 8_332;

pub const MAX_OUTBOUND_PEERS: usize = 128;
pub const MAX_INBOUND_PEERS: usize = 64;

pub const CHAIN_ID_MAINNET: u32 = 0x0041_444C; // "ADL\0"
pub const CHAIN_ID_TESTNET: u32 = 0x0054_414C; // "TAL\0"

pub const NETWORK_MAGIC_MAINNET: [u8; 4] = [0xB1, 0x7C, 0x01, 0xD0];
pub const NETWORK_MAGIC_TESTNET: [u8; 4] = [0x54, 0xE5, 0x7C, 0xAB];

pub const ADDR_HRP_MAINNET: &str = "adl";
pub const ADDR_HRP_TESTNET: &str = "tadl";

// ── Computed helpers ─────────────────────────────────────────────────────────

/// Block reward at a given height (in satoshis).
///
/// Returns 0 once `height / HALVING_INTERVAL >= 64` — this is the signal
/// that all minable coins have been emitted and the chain should switch to PoS.
#[must_use]
pub fn block_reward(height: u64) -> u64 {
    let halvings = height / HALVING_INTERVAL;
    if halvings >= 64 {
        return 0;
    }
    INITIAL_BLOCK_REWARD >> halvings
}

/// Cumulative supply mined up to (but not including) `height`.
///
/// Uses the closed-form sum of the geometric series rather than iterating.
#[must_use]
pub fn cumulative_supply(height: u64) -> u64 {
    let mut total: u64 = 0;
    let mut epoch_start: u64 = 0;
    let mut reward = INITIAL_BLOCK_REWARD;

    while epoch_start < height && reward > 0 {
        let epoch_end = epoch_start + HALVING_INTERVAL;
        let blocks_in_epoch = epoch_end.min(height) - epoch_start;
        total = total.saturating_add(reward.saturating_mul(blocks_in_epoch));
        epoch_start = epoch_end;
        reward >>= 1;
    }
    total
}

/// True when the total supply emitted has reached or exceeded `MAX_SUPPLY`,
/// i.e. the chain MUST transition from PoW to PoS.
#[must_use]
#[inline]
pub fn should_transition_to_pos(total_supply_mined: u64) -> bool {
    total_supply_mined >= MAX_SUPPLY
}

/// Expected total window time for one difficulty adjustment interval (ms).
#[must_use]
#[inline]
pub fn expected_adjustment_window_ms() -> u64 {
    DIFFICULTY_ADJUSTMENT_INTERVAL * TARGET_BLOCK_TIME_MS
}

/// Genesis difficulty target: calibrated so the first blocks take ~30 seconds
/// each on a commodity CPU miner (~34 MH/s lightweight PoW).
///
/// Value: `U256::MAX >> 30` — requires ~1 billion hashes per block on average.
/// At 34 MH/s: 2^30 / 34,000,000 ≈ 31 seconds per block.
/// The difficulty auto-adjusts every 144 blocks (≈72 min) to maintain 30 s.
pub fn genesis_difficulty_target() -> U256 {
    U256::MAX >> 30
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reward_halves_correctly() {
        assert_eq!(block_reward(0),                5_000_000_000);
        assert_eq!(block_reward(HALVING_INTERVAL - 1), 5_000_000_000);
        assert_eq!(block_reward(HALVING_INTERVAL),     2_500_000_000);
        assert_eq!(block_reward(HALVING_INTERVAL * 2), 1_250_000_000);
        assert_eq!(block_reward(HALVING_INTERVAL * 3),   625_000_000);
    }

    #[test]
    fn reward_is_zero_after_64_halvings() {
        assert_eq!(block_reward(HALVING_INTERVAL * 64), 0);
        assert_eq!(block_reward(HALVING_INTERVAL * 100), 0);
    }

    #[test]
    fn cumulative_supply_does_not_exceed_cap() {
        // Sample at various heights
        for &h in &[0u64, 1, 210_000, 420_000, 6_720_000, 100_000_000] {
            let supply = cumulative_supply(h);
            assert!(
                supply <= MAX_SUPPLY,
                "supply {supply} at height {h} exceeds MAX_SUPPLY {MAX_SUPPLY}"
            );
        }
    }

    #[test]
    fn cumulative_supply_monotonically_increasing() {
        let a = cumulative_supply(0);
        let b = cumulative_supply(1);
        let c = cumulative_supply(210_000);
        assert!(a <= b && b <= c);
    }

    #[test]
    fn transition_trigger() {
        assert!(!should_transition_to_pos(MAX_SUPPLY - 1));
        assert!(should_transition_to_pos(MAX_SUPPLY));
        assert!(should_transition_to_pos(MAX_SUPPLY + 1));
    }

    #[test]
    fn expected_window_ms() {
        assert_eq!(expected_adjustment_window_ms(), 2_016 * 30_000);
    }

    #[test]
    fn genesis_target_is_reasonable() {
        let target = genesis_difficulty_target();
        // Must be less than U256::MAX and greater than zero
        assert!(target > U256::zero());
        assert!(target < U256::MAX);
    }
}
