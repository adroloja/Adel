//! Difficulty adjustment algorithm.
//!
//! Re-targets every `DIFFICULTY_ADJUSTMENT_INTERVAL` (2,016) blocks so that the
//! average block time stays at `TARGET_BLOCK_TIME_MS` (30,000 ms).
//!
//! `new_target = old_target × clamp(actual_time / expected_time, 0.25, 4.0)`

use bgd_core::{
    params::{DIFF_RATIO_MAX, DIFF_RATIO_MIN, DIFFICULTY_ADJUSTMENT_INTERVAL, TARGET_BLOCK_TIME_MS},
    U256,
};

/// Compute the next difficulty target.
///
/// # Parameters
/// - `current_target`: the U256 target that applied over the last adjustment window.
/// - `window_start_ts`: timestamp (ms) of the first block in the window.
/// - `window_end_ts`  : timestamp (ms) of the last block in the window.
pub fn next_target(current_target: U256, window_start_ts: u64, window_end_ts: u64) -> U256 {
    let actual_ms = window_end_ts.saturating_sub(window_start_ts) as f64;
    let expected_ms = (DIFFICULTY_ADJUSTMENT_INTERVAL as f64) * (TARGET_BLOCK_TIME_MS as f64);

    let ratio = (actual_ms / expected_ms).clamp(DIFF_RATIO_MIN, DIFF_RATIO_MAX);

    scale_target(current_target, ratio)
}

/// Returns true if this height triggers a difficulty adjustment.
pub fn is_adjustment_height(height: u64) -> bool {
    height > 0 && height % DIFFICULTY_ADJUSTMENT_INTERVAL == 0
}

/// Multiply `target` by `ratio` using 256-bit arithmetic.
///
/// Works by converting to a pair of u128 halves (big-endian) and scaling each.
fn scale_target(target: U256, ratio: f64) -> U256 {
    // Convert to big-endian bytes for f64 scaling
    let mut bytes = [0u8; 32];
    target.to_big_endian(&mut bytes);

    let high = u128::from_be_bytes(bytes[..16].try_into().unwrap());
    let low = u128::from_be_bytes(bytes[16..].try_into().unwrap());

    let new_high = ((high as f64) * ratio) as u128;
    let new_low = ((low as f64) * ratio) as u128;

    let mut result = [0u8; 32];
    result[..16].copy_from_slice(&new_high.to_be_bytes());
    result[16..].copy_from_slice(&new_low.to_be_bytes());

    U256::from_big_endian(&result)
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
    /// Maximum possible target (genesis: easiest difficulty = U256::MAX >> 20).
    pub fn max_target() -> U256 {
        bgd_core::params::genesis_difficulty_target()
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

    #[test]
    fn too_fast_increases_difficulty() {
        // Blocks came in at half the expected time → target must decrease (harder)
        let start = 0u64;
        let expected = DIFFICULTY_ADJUSTMENT_INTERVAL * TARGET_BLOCK_TIME_MS;
        let actual_fast = expected / 2;

        let initial = DifficultyAdjuster::max_target();
        let new = next_target(initial, start, actual_fast);
        // Smaller target = harder
        assert!(new < initial);
    }

    #[test]
    fn too_slow_decreases_difficulty() {
        // Blocks took 2× longer → target must increase (easier)
        let start = 0u64;
        let expected = DIFFICULTY_ADJUSTMENT_INTERVAL * TARGET_BLOCK_TIME_MS;
        let actual_slow = expected * 2;

        let initial = DifficultyAdjuster::max_target();
        let new = next_target(initial, start, actual_slow);
        assert!(new > initial);
    }

    #[test]
    fn adjustment_height_detection() {
        assert!(!is_adjustment_height(0));
        assert!(!is_adjustment_height(143));
        assert!(is_adjustment_height(144));
        assert!(!is_adjustment_height(145));
        assert!(is_adjustment_height(288));
    }
}
