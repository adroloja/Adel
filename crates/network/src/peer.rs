//! Peer connection tracking and scoring.

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use adel_core::Hash256;

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerDirection {
    Inbound,
    Outbound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerInfo {
    pub peer_id: String,
    pub address: String,
    pub direction: PeerDirection,
    pub connected_at: u64,
    pub last_seen: u64,
    pub best_height: u64,
    pub best_hash: Hash256,
    pub bytes_sent: u64,
    pub bytes_recv: u64,
    /// Penalty score: 0 = trusted, 100 = ban threshold
    pub ban_score: u32,
    pub user_agent: String,
}

impl PeerInfo {
    pub fn new(peer_id: String, address: String, direction: PeerDirection) -> Self {
        let now = unix_now();
        PeerInfo {
            peer_id,
            address,
            direction,
            connected_at: now,
            last_seen: now,
            best_height: 0,
            best_hash: Hash256::ZERO,
            bytes_sent: 0,
            bytes_recv: 0,
            ban_score: 0,
            user_agent: String::new(),
        }
    }

    pub fn is_banned(&self) -> bool {
        self.ban_score >= 100
    }
}

/// Tracks all connected peers.
pub struct PeerManager {
    peers: DashMap<String, PeerInfo>,
    max_outbound: usize,
    max_inbound: usize,
}

impl PeerManager {
    pub fn new(max_outbound: usize, max_inbound: usize) -> Self {
        PeerManager {
            peers: DashMap::new(),
            max_outbound,
            max_inbound,
        }
    }

    pub fn add(&self, info: PeerInfo) -> bool {
        let count = self.count_by_direction(info.direction);
        let max = match info.direction {
            PeerDirection::Outbound => self.max_outbound,
            PeerDirection::Inbound  => self.max_inbound,
        };
        if count >= max {
            return false;
        }
        self.peers.insert(info.peer_id.clone(), info);
        true
    }

    pub fn remove(&self, peer_id: &str) {
        self.peers.remove(peer_id);
    }

    pub fn get(&self, peer_id: &str) -> Option<PeerInfo> {
        self.peers.get(peer_id).map(|p| p.clone())
    }

    pub fn update_last_seen(&self, peer_id: &str) {
        if let Some(mut p) = self.peers.get_mut(peer_id) {
            p.last_seen = unix_now();
        }
    }

    pub fn add_ban_score(&self, peer_id: &str, score: u32) -> bool {
        if let Some(mut p) = self.peers.get_mut(peer_id) {
            p.ban_score = p.ban_score.saturating_add(score);
            return p.is_banned();
        }
        false
    }

    pub fn all(&self) -> Vec<PeerInfo> {
        self.peers.iter().map(|p| p.clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    fn count_by_direction(&self, direction: PeerDirection) -> usize {
        self.peers.iter().filter(|p| p.direction == direction).count()
    }
}
