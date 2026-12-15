//! PPLNS (Pay Per Last N Shares) arithmetic. Pure functions, no I/O.
//!
//! When the pool finds a block, the reward (minus the pool fee) is split among
//! the miners of the last `N` units of share weight, in proportion to the
//! weight each contributed. `N` is a multiple of the network difficulty, so
//! the window always spans a few expected blocks of work and a miner who
//! hops between pools gains nothing.

use adel_core::U256;
use std::collections::BTreeMap;

/// Network difficulty implied by a block target: expected hashes per block.
pub fn net_difficulty(target: U256) -> u64 {
    if target.is_zero() {
        return u64::MAX;
    }
    let d = U256::MAX / target;
    if d > U256::from(u64::MAX) {
        u64::MAX
    } else {
        d.as_u64()
    }
}

/// Hash target a share of difficulty `diff` must meet (`diff` expected hashes).
pub fn share_target(diff: u64) -> U256 {
    U256::MAX / U256::from(diff.max(1))
}

/// Size of the PPLNS window, in share-weight units.
pub fn window_weight(factor: u64, net_diff: u64) -> u128 {
    factor.max(1) as u128 * net_diff.max(1) as u128
}

/// Split `reward` into `(miners_share, pool_fee)`; `fee_bps` is in basis points.
pub fn split_reward(reward: u64, fee_bps: u64) -> (u64, u64) {
    let fee = (reward as u128 * fee_bps.min(10_000) as u128 / 10_000) as u64;
    (reward - fee, fee)
}

/// Distribute `net` among the shares of the window.
///
/// `shares_newest_first` yields `(address, weight)`. Only the newest `window`
/// units of weight count; the share that crosses the boundary counts partially.
/// Each amount is rounded down, so the result never exceeds `net`; the
/// rounding dust stays with the pool.
pub fn distribute(
    shares_newest_first: impl IntoIterator<Item = (String, u64)>,
    window: u128,
    net: u64,
) -> Vec<(String, u64)> {
    let mut per_addr: BTreeMap<String, u128> = BTreeMap::new();
    let mut total: u128 = 0;
    for (addr, weight) in shares_newest_first {
        if total >= window {
            break;
        }
        let w = (weight as u128).min(window - total);
        if w == 0 {
            continue;
        }
        *per_addr.entry(addr).or_default() += w;
        total += w;
    }
    if total == 0 {
        return Vec::new();
    }
    per_addr
        .into_iter()
        .map(|(a, w)| (a, (net as u128 * w / total) as u64))
        .filter(|(_, amount)| *amount > 0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(a: &str, w: u64) -> (String, u64) {
        (a.to_string(), w)
    }

    #[test]
    fn splits_in_proportion_to_weight() {
        let out = distribute(vec![s("a", 30), s("b", 10)], 1_000, 400);
        assert_eq!(out, vec![("a".into(), 300), ("b".into(), 100)]);
    }

    #[test]
    fn same_address_is_merged() {
        let out = distribute(vec![s("a", 5), s("b", 5), s("a", 10)], 1_000, 200);
        assert_eq!(out, vec![("a".into(), 150), ("b".into(), 50)]);
    }

    #[test]
    fn window_keeps_only_the_newest_shares() {
        // newest first: b is inside the window, the old a share is not.
        let out = distribute(vec![s("b", 100), s("a", 100)], 100, 1_000);
        assert_eq!(out, vec![("b".into(), 1_000)]);
    }

    #[test]
    fn boundary_share_counts_partially() {
        let out = distribute(vec![s("b", 60), s("a", 100)], 100, 1_000);
        assert_eq!(out, vec![("a".into(), 400), ("b".into(), 600)]);
    }

    #[test]
    fn never_pays_more_than_net_and_empty_pays_nothing() {
        let out = distribute(vec![s("a", 1), s("b", 1), s("c", 1)], 10, 100);
        let paid: u64 = out.iter().map(|(_, v)| v).sum();
        assert!(paid <= 100);
        assert_eq!(paid, 99, "rounding dust stays with the pool");
        assert!(distribute(Vec::new(), 10, 100).is_empty());
        assert!(distribute(vec![s("a", 0)], 10, 100).is_empty());
    }

    #[test]
    fn fee_split() {
        assert_eq!(split_reward(10_000, 100), (9_900, 100));
        assert_eq!(split_reward(10_000, 0), (10_000, 0));
        assert_eq!(split_reward(10_000, 99_999), (0, 10_000), "fee is capped at 100%");
    }

    #[test]
    fn difficulty_and_target_are_inverse() {
        let t = share_target(1_000);
        let d = net_difficulty(t);
        assert!((999..=1_000).contains(&d));
        assert_eq!(net_difficulty(U256::MAX), 1);
        assert_eq!(net_difficulty(U256::zero()), u64::MAX);
    }
}
