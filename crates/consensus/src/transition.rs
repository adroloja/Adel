//! PoW → PoS transition logic.
//!
//! ## Timeline
//!
//! ```text
//! Block 0 … N-1     : PoW active (block_reward > 0)
//! Block N            : reward hits 0 → TransitionWindow opens
//! Block N … N+100   : validator registration window (TRANSITION_WINDOW blocks)
//! Block N+100        : quorum reached → Overlap phase begins
//!                       (both PoW *and* PoS blocks are accepted)
//! Block N+100+10080  : Overlap ends → pure PoS; PoW blocks rejected
//! ```
//!
//! The overlap of [`OVERLAP_PERIOD`] blocks gives miners time to wind down
//! and PoS validators time to ramp up, preventing a hard cutover.

use bgd_core::{
    params::{block_reward, should_transition_to_pos, MIN_VALIDATORS_FOR_POS, TRANSITION_WINDOW},
    ConsensusPhase,
};

/// Number of blocks during which both PoW and PoS blocks are accepted
/// after the validator quorum is first reached (~3.5 days @ 30 s).
pub const OVERLAP_PERIOD: u64 = 10_080;

// ── Chain phase ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainPhase {
    /// Standard PoW mining.
    Pow,
    /// Waiting for `MIN_VALIDATORS_FOR_POS` validators to register.
    TransitionWindow { window_start: u64 },
    /// Both PoW and PoS are accepted.  Ends at `overlap_start + OVERLAP_PERIOD`.
    Overlap { overlap_start: u64 },
    /// Pure PoS.  PoW blocks are rejected.
    Pos,
}

// ── TransitionState ───────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct TransitionState {
    pub phase: ChainPhase,
    pub registered_validator_count: usize,
}

impl TransitionState {
    pub fn new() -> Self {
        TransitionState {
            phase: ChainPhase::Pow,
            registered_validator_count: 0,
        }
    }

    /// Call after processing each block.  Returns the current phase.
    pub fn update(&mut self, height: u64) -> ChainPhase {
        match self.phase {
            ChainPhase::Pow => {
                if block_reward(height) == 0 {
                    self.phase = ChainPhase::TransitionWindow { window_start: height };
                }
            }
            ChainPhase::TransitionWindow { window_start } => {
                let blocks_elapsed = height.saturating_sub(window_start);
                let has_quorum = self.registered_validator_count >= MIN_VALIDATORS_FOR_POS;

                if has_quorum && blocks_elapsed >= TRANSITION_WINDOW {
                    self.phase = ChainPhase::Overlap { overlap_start: height };
                } else if !has_quorum && blocks_elapsed >= TRANSITION_WINDOW {
                    // Extend by another window.
                    self.phase = ChainPhase::TransitionWindow { window_start: height };
                }
            }
            ChainPhase::Overlap { overlap_start } => {
                if height >= overlap_start + OVERLAP_PERIOD {
                    self.phase = ChainPhase::Pos;
                }
            }
            ChainPhase::Pos => {}
        }
        self.phase
    }

    /// `true` while PoW blocks may be produced (Pow or Overlap phases).
    pub fn is_pow_accepted(&self) -> bool {
        matches!(self.phase, ChainPhase::Pow | ChainPhase::Overlap { .. })
    }

    pub fn is_pow(&self) -> bool {
        matches!(self.phase, ChainPhase::Pow)
    }

    pub fn is_pos(&self) -> bool {
        matches!(self.phase, ChainPhase::Pos)
    }

    pub fn in_overlap(&self) -> bool {
        matches!(self.phase, ChainPhase::Overlap { .. })
    }

    pub fn in_transition_window(&self) -> bool {
        matches!(self.phase, ChainPhase::TransitionWindow { .. })
    }
}

impl Default for TransitionState {
    fn default() -> Self {
        Self::new()
    }
}

// ── Standalone helper ─────────────────────────────────────────────────────────

/// Quick check whether a given cumulative mined supply implies PoW or PoS.
///
/// Returns [`ConsensusPhase::ProofOfStake`] once `total_mined >= MAX_SUPPLY`.
/// This is the coarse "has all supply been minted?" signal; use
/// [`TransitionState`] for the full state machine that includes the overlap
/// period and the registration window.
pub fn check_phase_transition(total_mined: u64) -> ConsensusPhase {
    if should_transition_to_pos(total_mined) {
        ConsensusPhase::ProofOfStake
    } else {
        ConsensusPhase::ProofOfWork
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use bgd_core::params::{HALVING_INTERVAL, MAX_SUPPLY};

    fn transition_height() -> u64 {
        HALVING_INTERVAL * 64
    }

    #[test]
    fn starts_in_pow() {
        let s = TransitionState::new();
        assert!(s.is_pow());
        assert!(s.is_pow_accepted());
        assert!(!s.is_pos());
        assert!(!s.in_overlap());
    }

    #[test]
    fn opens_window_when_reward_zero() {
        let mut s = TransitionState::new();
        s.update(transition_height());
        assert!(s.in_transition_window());
    }

    #[test]
    fn overlap_begins_after_quorum_and_window() {
        let mut s = TransitionState::new();
        let h = transition_height();
        s.update(h); // → TransitionWindow
        s.registered_validator_count = MIN_VALIDATORS_FOR_POS;
        s.update(h + TRANSITION_WINDOW); // → Overlap
        assert!(s.in_overlap());
        assert!(s.is_pow_accepted(), "PoW must still be accepted during overlap");
    }

    #[test]
    fn pos_begins_after_overlap_period() {
        let mut s = TransitionState::new();
        let h = transition_height();
        s.update(h);
        s.registered_validator_count = MIN_VALIDATORS_FOR_POS;
        s.update(h + TRANSITION_WINDOW); // → Overlap
        s.update(h + TRANSITION_WINDOW + OVERLAP_PERIOD); // → Pos
        assert!(s.is_pos());
        assert!(!s.is_pow_accepted(), "PoW must be rejected after overlap");
    }

    #[test]
    fn window_extends_when_quorum_not_reached() {
        let mut s = TransitionState::new();
        let h = transition_height();
        s.update(h); // → TransitionWindow { window_start: h }
        // Not enough validators registered
        s.update(h + TRANSITION_WINDOW);
        // Should still be in a window, not Pos
        assert!(s.in_transition_window());
        assert!(!s.is_pos());
    }

    // ── check_phase_transition ────────────────────────────────────────────────

    #[test]
    fn check_phase_before_cap() {
        assert_eq!(check_phase_transition(MAX_SUPPLY - 1), ConsensusPhase::ProofOfWork);
    }

    #[test]
    fn check_phase_at_cap() {
        assert_eq!(check_phase_transition(MAX_SUPPLY), ConsensusPhase::ProofOfStake);
    }

    #[test]
    fn check_phase_above_cap() {
        assert_eq!(check_phase_transition(MAX_SUPPLY + 1_000), ConsensusPhase::ProofOfStake);
    }
}
