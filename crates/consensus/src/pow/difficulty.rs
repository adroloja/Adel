//! Difficulty adjustment algorithm.
//!
//! Re-targets every `DIFFICULTY_ADJUSTMENT_INTERVAL` (144) blocks so that the
//! average block time stays at `TARGET_BLOCK_TIME_MS` (30,000 ms):
//!
//! `new_target = old_target / expected_time × clamp(actual_time, expected/4, expected×4)`
//!
//! Integer-only arithmetic: every node must compute exactly the same target.
//! The result is capped at [`pow_limit`] and never reaches zero.

use adel_core::{
    params::{
        pow_limit, DIFFICULTY_ADJUSTMENT_INTERVAL, DIFF_MAX_ADJUST_FACTOR, TARGET_BLOCK_TIME_MS,
    },
    U256,
};

/// Expected duration of one adjustment window in milliseconds.
fn expected_window_ms() -> u64 {
    DIFFICULTY_ADJUSTMENT_INTERVAL * TARGET_BLOCK_TIME_MS
}

/// Compute the next difficulty target.
///
/// # Parameters
/// - `current_target`: the target that applied over the last window.
/// - `window_start_ts`: timestamp (ms) of the first block in the window.
/// - `window_end_ts`  : timestamp (ms) of the last block in the window.
pub fn next_target(current_target: U256, window_start_ts: u64, window_end_ts: u64) -> U256 {
    let expected = expected_window_ms();
    let actual = window_end_ts
        .saturating_sub(window_start_ts)
        .clamp(expected / DIFF_MAX_ADJUST_FACTOR, expected * DIFF_MAX_ADJUST_FACTOR);

    // Divide first: targets are ≥ 2^200 in practice, so the precision lost
    // (< 2^-170 relative) is irrelevant, and the multiply cannot overflow.
    let scaled = (current_target / U256::from(expected)).saturating_mul(U256::from(actual));

    scaled.min(pow_limit()).max(U256::one())
}

/// Returns true if this height triggers a difficulty adjustment.
pub fn is_adjustment_height(height: u64) -> bool {
    height > 0 && height % DIFFICULTY_ADJUSTMENT_INTERVAL == 0
}

/// Heights `(first, last)` of the timestamp window used when re-targeting at
/// adjustment height `height`.
///
/// `last` is the parent block; `first` is `DIFFICULTY_ADJUSTMENT_INTERVAL`
/// blocks earlier.  Genesis is never used: its timestamp is fixed long before
/// the network actually launches, so the first window starts at block 1.
pub fn adjustment_window(height: u64) -> (u64, u64) {
    debug_assert!(is_adjustment_height(height));
    (height.saturating_sub(DIFFICULTY_ADJUSTMENT_INTERVAL + 1).max(1), height - 1)
}

/// A stateful adjuster that remembers the window timestamps.
#[derive(Debug)]
pub struct DifficultyAdjuster {
    /// Difficulty target currently in effect (U256 big-endian: lower = harder).
    pub current_target: U256,
    /// Timestamp of the first block in the current window.
    pub window_start_ts: u64,
}

impl DifficultyAdjuster {
    /// Easiest target ever allowed.
    pub fn max_target() -> U256 {
        pow_limit()
    }

    pub fn new(initial_target: U256, genesis_ts: u64) -> Self {
        DifficultyAdjuster { current_target: initial_target, window_start_ts: genesis_ts }
    }

    /// Call after each block. Returns a new target only at adjustment heights.
    pub fn update(&mut self, height: u64, block_ts: u64) -> Option<U256> {
        if is_adjustment_height(height) {
            let new_target =
                next_target(self.current_target, self.window_start_ts, block_ts);
            self.current_target = new_target;
            self.window_start_ts = block_ts;
            return Some(new_target);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adel_core::params::genesis_difficulty_target;

    fn expected() -> u64 {
        expected_window_ms()
    }

    #[test]
    fn on_time_keeps_target() {
        let t = genesis_difficulty_target();
        let new = next_target(t, 0, expected());
        // Divide-then-multiply loses at most `expected` units.
        assert!(t - new < U256::from(expected()));
    }

    #[test]
    fn too_fast_increases_difficulty() {
        let t = genesis_difficulty_target();
        let new = next_target(t, 0, expected() / 2);
        assert!(new < t);
        // Roughly halved.
        assert!(new > t / 2 - U256::from(expected()) && new <= t / 2);
    }

    #[test]
    fn too_slow_decreases_difficulty() {
        let t = genesis_difficulty_target();
        let new = next_target(t, 0, expected() * 2);
        assert!(new > t);
    }

    #[test]
    fn adjustment_is_clamped_to_factor_4() {
        let t = genesis_difficulty_target();
        // Instant window (or timestamps going backwards) → at most 4× harder.
        let harder = next_target(t, 1_000, 1_000);
        assert!(harder >= t / 4 - U256::from(expected()));
        let backwards = next_target(t, 5_000, 1_000);
        assert_eq!(harder, backwards);
        // Huge gap → at most 4× easier.
        let easier = next_target(t, 0, expected() * 1_000);
        assert!(easier <= t * 4);
    }

    #[test]
    fn never_exceeds_pow_limit() {
        let new = next_target(pow_limit(), 0, expected() * 4);
        assert_eq!(new, pow_limit());
    }

    #[test]
    fn never_reaches_zero() {
        let new = next_target(U256::one(), 0, 0);
        assert_eq!(new, U256::one());
    }

    #[test]
    fn adjustment_height_detection() {
        assert!(!is_adjustment_height(0));
        assert!(!is_adjustment_height(143));
        assert!(is_adjustment_height(144));
        assert!(!is_adjustment_height(145));
        assert!(is_adjustment_height(288));
    }

    #[test]
    fn window_bounds() {
        assert_eq!(adjustment_window(144), (1, 143));
        assert_eq!(adjustment_window(288), (143, 287));
    }
}
