//! IBD (Initial Block Download) progress tracking.

/// Maximum blocks requested per batch.
pub const SYNC_BATCH_SIZE: u16 = 500;

/// IBD progress snapshot for display in the CLI.
#[derive(Debug, Clone, Copy)]
pub struct SyncProgress {
    pub current: u64,
    pub target: u64,
}

impl SyncProgress {
    pub fn new(current: u64, target: u64) -> Self {
        Self { current, target }
    }

    /// Progress as a percentage (0–100).
    pub fn percent(&self) -> f32 {
        if self.target == 0 { return 100.0; }
        (self.current as f32 / self.target as f32 * 100.0).min(100.0)
    }

    pub fn is_complete(&self) -> bool {
        self.current >= self.target
    }

    /// Human-readable progress string for the CLI.
    pub fn display(&self) -> String {
        format!(
            "[{:.1}%] {}/{} blocks",
            self.percent(),
            self.current,
            self.target,
        )
    }
}

/// Whether a node should start IBD based on known peer heights.
pub fn should_sync(local_height: u64, best_peer_height: u64) -> bool {
    best_peer_height > local_height
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_at_zero() {
        let p = SyncProgress::new(0, 1000);
        assert!((p.percent() - 0.0).abs() < 0.01);
    }

    #[test]
    fn percent_half() {
        let p = SyncProgress::new(500, 1000);
        assert!((p.percent() - 50.0).abs() < 0.01);
    }

    #[test]
    fn percent_complete() {
        let p = SyncProgress::new(1000, 1000);
        assert!((p.percent() - 100.0).abs() < 0.01);
        assert!(p.is_complete());
    }

    #[test]
    fn display_format() {
        let s = SyncProgress::new(250, 1000).display();
        assert!(s.contains("25.0%"));
        assert!(s.contains("250/1000"));
    }
}
