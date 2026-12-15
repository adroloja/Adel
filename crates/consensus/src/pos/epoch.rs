//! Epoch management: tracks the current epoch and triggers epoch transitions.

use adel_core::params::EPOCH_LENGTH;

#[derive(Debug, Clone)]
pub struct EpochState {
    pub current_epoch: u64,
    pub epoch_start_height: u64,
}

impl EpochState {
    pub fn new() -> Self {
        EpochState { current_epoch: 0, epoch_start_height: 0 }
    }

    /// Returns `true` if `height` marks the start of a new epoch.
    pub fn is_epoch_boundary(height: u64) -> bool {
        height > 0 && height % EPOCH_LENGTH == 0
    }

    /// Advance to the next epoch if height is an epoch boundary.
    /// Returns `Some(new_epoch)` if a transition occurred.
    pub fn maybe_advance(&mut self, height: u64) -> Option<u64> {
        if Self::is_epoch_boundary(height) {
            self.current_epoch += 1;
            self.epoch_start_height = height;
            return Some(self.current_epoch);
        }
        None
    }
}

impl Default for EpochState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_boundaries() {
        assert!(!EpochState::is_epoch_boundary(0));
        assert!(!EpochState::is_epoch_boundary(1));
        assert!(EpochState::is_epoch_boundary(EPOCH_LENGTH));
        assert!(!EpochState::is_epoch_boundary(EPOCH_LENGTH + 1));
    }

    #[test]
    fn advance_increments_epoch() {
        let mut state = EpochState::new();
        assert_eq!(state.maybe_advance(1), None);
        assert_eq!(state.maybe_advance(EPOCH_LENGTH), Some(1));
        assert_eq!(state.current_epoch, 1);
    }
}
