//! Difficulty adjustment: LWMA (linearly weighted moving average), per block.
//!
//! `next = average_target × Σ(i × solvetime_i) / (T × n(n+1)/2)`
//!
//! over the last `n ≤ DIFFICULTY_WINDOW` blocks, the newest weighted most.
//! Retargeting every block matters for a small chain: when rented hashrate
//! arrives and leaves, difficulty follows within minutes instead of the chain
//! stalling until the next 144-block boundary.
//!
//! Integer-only arithmetic: every node must compute exactly the same target.
//! The result is capped at [`pow_limit`] and never reaches zero.  (A chain whose
//! genesis is already easier than that, as in tests, is capped at its own level.)

use adel_core::{
    params::{pow_limit, DIFFICULTY_WINDOW, TARGET_BLOCK_TIME_MS},
    U256,
};

/// A single solve time counts as at most this many target block times, so one
/// long gap or a forged timestamp cannot collapse the difficulty.
const MAX_SOLVETIME_FACTOR: u64 = 6;

/// The window's weighted time counts as at least 1/this of the ideal, which
/// bounds how much harder one retarget can make the chain.
const MIN_WINDOW_FACTOR: u64 = 10;

/// Heights of the blocks needed to retarget block `height`: up to
/// `DIFFICULTY_WINDOW + 1` ancestors.  Genesis is never used: its timestamp is
/// fixed long before the network actually launches.
pub fn window(height: u64) -> std::ops::Range<u64> {
    height.saturating_sub(DIFFICULTY_WINDOW + 1).max(1)..height
}

/// Target of the block that follows `blocks`, given as `(timestamp_ms, target)`
/// oldest first.  `None` with fewer than two blocks: there is no solve time yet.
pub fn next_target(blocks: &[(u64, U256)]) -> Option<U256> {
    let n = blocks.len().checked_sub(1).filter(|&n| n > 0)? as u64;
    let ideal = TARGET_BLOCK_TIME_MS * n * (n + 1) / 2;

    let mut previous = blocks[0].0;
    let mut weighted = 0u64;
    let mut average = U256::zero();
    for (weight, &(timestamp, target)) in (1u64..).zip(&blocks[1..]) {
        // Out-of-order timestamps count as 1 ms; the time is not counted twice.
        let timestamp = timestamp.max(previous.saturating_add(1));
        let solvetime = (timestamp - previous).min(MAX_SOLVETIME_FACTOR * TARGET_BLOCK_TIME_MS);
        previous = timestamp;
        weighted += weight * solvetime;
        average = average.saturating_add(target / U256::from(n));
    }
    let weighted = weighted.max(ideal / MIN_WINDOW_FACTOR);

    // Divide first: real targets are ≥ 2^200, so the precision lost is
    // irrelevant, and the multiply cannot overflow.
    let next = (average / U256::from(ideal)).saturating_mul(U256::from(weighted));
    Some(next.min(pow_limit().max(average)).max(U256::one()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use adel_core::params::genesis_difficulty_target;

    const T: u64 = TARGET_BLOCK_TIME_MS;

    /// `count` blocks `spacing` ms apart, all at `target`.
    fn chain(count: u64, spacing: u64, target: U256) -> Vec<(u64, U256)> {
        (0..count).map(|i| (1_000_000 + i * spacing, target)).collect()
    }

    fn close(a: U256, b: U256) -> bool {
        a.max(b) - a.min(b) < b / 1_000
    }

    #[test]
    fn on_time_keeps_target() {
        let t = genesis_difficulty_target();
        for count in [2, 3, DIFFICULTY_WINDOW + 1] {
            assert!(close(next_target(&chain(count, T, t)).unwrap(), t));
        }
    }

    #[test]
    fn fast_blocks_raise_difficulty_and_slow_ones_lower_it() {
        let t = genesis_difficulty_target();
        assert!(close(next_target(&chain(61, T / 2, t)).unwrap(), t / 2));
        assert!(close(next_target(&chain(61, T * 2, t)).unwrap(), t * 2));
    }

    #[test]
    fn one_block_change_is_bounded() {
        let t = genesis_difficulty_target();
        // Instant blocks, or time going backwards: at most 10x harder.
        assert!(close(next_target(&chain(61, 0, t)).unwrap(), t / 10));
        let mut backwards = chain(61, T, t);
        backwards.reverse();
        assert!(next_target(&backwards).unwrap() >= t / 11);
        // A week-long gap: at most 6x easier.
        assert!(close(next_target(&chain(61, T * 10_000, t)).unwrap(), t * 6));
    }

    #[test]
    fn recent_blocks_weigh_more() {
        let t = genesis_difficulty_target();
        let spaced = |first: u64, second: u64| {
            let mut ts = 0;
            (0..61u64)
                .map(|i| {
                    ts += if i <= 30 { first } else { second };
                    (ts, t)
                })
                .collect::<Vec<_>>()
        };
        let speeding_up = next_target(&spaced(2 * T, T / 2)).unwrap();
        let slowing_down = next_target(&spaced(T / 2, 2 * T)).unwrap();
        assert!(speeding_up < slowing_down);
    }

    #[test]
    fn stays_within_bounds() {
        assert_eq!(next_target(&chain(61, T * 6, pow_limit())), Some(pow_limit()));
        assert_eq!(next_target(&chain(61, 0, U256::one())), Some(U256::one()));
        assert_eq!(next_target(&chain(1, T, pow_limit())), None);
        assert_eq!(next_target(&[]), None);
    }

    #[test]
    fn window_bounds() {
        assert_eq!(window(1), 1..1);
        assert_eq!(window(3), 1..3);
        assert_eq!(window(1_000), 939..1_000);
    }
}
