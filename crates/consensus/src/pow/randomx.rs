//! RandomX integration (ASIC-resistant, CPU-friendly PoW hash function).
//!
//! ## Light and fast mode
//!
//! Both give the same hashes.  Verification always uses **light mode** (256 MiB
//! cache), so any device can run a node.  Miners with enough memory use **fast
//! mode** (2 GiB dataset), several times quicker: without it, an attacker who
//! does would have that advantage over every honest miner.
//!
//! ## Seed (key) blocks
//!
//! The RandomX cache is keyed by the hash of a *seed block*.  The seed changes
//! every [`KEY_BLOCK_INTERVAL`] blocks, delayed by [`SEED_LAG`] blocks so that
//! nodes can prepare the next cache before it is needed (same scheme as
//! Monero).  Use [`seed_height`] to find the seed block for any height.
//!
//! ## Cache sharing
//!
//! Building a cache costs ~0.5 s and 256 MiB.  [`cache_for_seed`] keeps one
//! process-wide cache for the current seed which is shared by every miner
//! thread and by block verification.  Each thread then creates its own cheap
//! [`RandomXContext`] (VM) on top of it.
//!
//! ## Feature flag
//!
//! The `pow` feature (RandomX) is **enabled by default** and is required for
//! consensus.  Building with `--no-default-features` replaces RandomX with a
//! BLAKE3 stand-in that is only useful for fast unit tests; such a binary is
//! NOT compatible with the network (see [`RANDOMX_ENABLED`]).

use std::cell::RefCell;
use std::sync::Mutex;

#[cfg(feature = "pow")]
use randomx_rs::{RandomXCache, RandomXDataset, RandomXFlag, RandomXVM};

use adel_core::Hash256;

/// `true` when the real RandomX hasher is compiled in (feature `pow`).
pub const RANDOMX_ENABLED: bool = cfg!(feature = "pow");

// ── Epoch constants ────────────────────────────────────────────────────────────

/// RandomX seed epoch length in blocks (~17 hours at 30 s/block).
pub const KEY_BLOCK_INTERVAL: u64 = 2_048;

/// Delay (in blocks) between a seed block and the first height that uses it.
pub const SEED_LAG: u64 = 64;

/// Return the epoch boundary height at or below `height`.
///
/// ```
/// # use adel_consensus::pow::randomx::key_block_height;
/// assert_eq!(key_block_height(0),    0);
/// assert_eq!(key_block_height(2047), 0);
/// assert_eq!(key_block_height(2048), 2048);
/// assert_eq!(key_block_height(4095), 2048);
/// ```
pub fn key_block_height(height: u64) -> u64 {
    (height / KEY_BLOCK_INTERVAL) * KEY_BLOCK_INTERVAL
}

/// Height of the seed block whose hash keys RandomX for a block at `height`.
///
/// Heights `0 ..= KEY_BLOCK_INTERVAL + SEED_LAG - 1` use the genesis block.
///
/// ```
/// # use adel_consensus::pow::randomx::seed_height;
/// assert_eq!(seed_height(1),    0);
/// assert_eq!(seed_height(2111), 0);
/// assert_eq!(seed_height(2112), 2048);
/// ```
pub fn seed_height(height: u64) -> u64 {
    key_block_height(height.saturating_sub(SEED_LAG))
}

// ── Shared cache handle ────────────────────────────────────────────────────────

/// Cheaply clonable handle to an initialised RandomX cache for one seed.
#[derive(Clone)]
pub struct RandomXCacheHandle {
    #[cfg(feature = "pow")]
    cache: RandomXCache,
    #[cfg(feature = "pow")]
    flags: RandomXFlag,
}

// SAFETY: the handle only holds a `RandomXCache` (an `Arc` around the C
// `randomx_cache*`) and the init flags. The cache is filled once, before the
// handle is built, and is never mutated afterwards: this code only reads it,
// to create VMs. The RandomX reference implementation supports many VMs
// (one per thread) reading one cache at the same time, so sharing the
// pointer across threads is sound. Do not add a method that calls
// `randomx_init_cache` or releases the cache while other threads hold the
// handle. (Audit I-01; the interior of `randomx-rs` 1.4.1 was not reviewed.)
#[cfg(feature = "pow")]
unsafe impl Send for RandomXCacheHandle {}
// SAFETY: see above; all `&self` access is read-only.
#[cfg(feature = "pow")]
unsafe impl Sync for RandomXCacheHandle {}

impl RandomXCacheHandle {
    /// Initialise a new light-mode cache keyed by `seed` (~0.5 s, 256 MiB).
    #[cfg(feature = "pow")]
    pub fn new(seed: &Hash256) -> Self {
        let flags = RandomXFlag::get_recommended_flags();
        let cache = RandomXCache::new(flags, &seed.0)
            .expect("RandomX: cache initialisation failed");
        RandomXCacheHandle { cache, flags }
    }

    /// BLAKE3 stand-in (no `pow` feature): nothing to initialise.
    #[cfg(not(feature = "pow"))]
    pub fn new(_seed: &Hash256) -> Self {
        RandomXCacheHandle {}
    }

    /// Create a per-thread hashing VM on top of this cache.
    #[cfg(feature = "pow")]
    pub fn new_vm(&self) -> RandomXContext {
        let vm = RandomXVM::new(self.flags, Some(self.cache.clone()), None)
            .expect("RandomX: VM initialisation failed");
        RandomXContext { vm }
    }

    /// BLAKE3 stand-in VM.
    #[cfg(not(feature = "pow"))]
    pub fn new_vm(&self) -> RandomXContext {
        RandomXContext {}
    }
}

/// Process-wide cache for the most recently used seed.
static SEED_CACHE: Mutex<Option<(Hash256, RandomXCacheHandle)>> = Mutex::new(None);

/// Return the shared cache for `seed`, building it if the seed changed.
///
/// Holding the lock while building guarantees the cache is built only once
/// even when many threads ask for it at the same time.
pub fn cache_for_seed(seed: &Hash256) -> RandomXCacheHandle {
    let mut slot = SEED_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((s, handle)) = slot.as_ref() {
        if s == seed {
            return handle.clone();
        }
    }
    let handle = RandomXCacheHandle::new(seed);
    *slot = Some((*seed, handle.clone()));
    handle
}

// ── Fast mode ────────────────────────────────────────────────────────────────

/// Cheaply clonable handle to the 2 GiB dataset of one seed.
#[cfg(feature = "pow")]
#[derive(Clone)]
struct DatasetHandle {
    dataset: RandomXDataset,
    flags: RandomXFlag,
}

// SAFETY: as for `RandomXCacheHandle`: the dataset is filled inside
// `RandomXDataset::new`, before the handle exists, and only read afterwards.
#[cfg(feature = "pow")]
unsafe impl Send for DatasetHandle {}

/// Process-wide dataset for the most recently mined seed.
#[cfg(feature = "pow")]
static SEED_DATASET: Mutex<Option<(Hash256, DatasetHandle)>> = Mutex::new(None);

#[cfg(feature = "pow")]
fn dataset_for_seed(seed: &Hash256) -> Result<DatasetHandle, randomx_rs::RandomXError> {
    let mut slot = SEED_DATASET.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((s, handle)) = slot.as_ref() {
        if s == seed {
            return Ok(handle.clone());
        }
    }
    // Release the old 2 GiB before allocating the new one.
    *slot = None;
    let flags = RandomXFlag::get_recommended_flags() | RandomXFlag::FLAG_FULL_MEM;
    let cache = RandomXCache::new(RandomXFlag::get_recommended_flags(), &seed.0)?;
    let handle = DatasetHandle { dataset: RandomXDataset::new(flags, cache, 0)?, flags };
    *slot = Some((*seed, handle.clone()));
    Ok(handle)
}

/// Build the fast-mode dataset for `seed` (about a minute, 2 GiB), once per
/// seed.  On error, mine in light mode.
#[cfg(feature = "pow")]
pub fn prepare_fast_mode(seed: &Hash256) -> Result<(), String> {
    dataset_for_seed(seed).map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(not(feature = "pow"))]
pub fn prepare_fast_mode(_seed: &Hash256) -> Result<(), String> {
    Ok(())
}

// ── RandomXContext (VM) ────────────────────────────────────────────────────────

/// A RandomX VM bound to one seed.  `Send` but not `Sync`: one per thread.
pub struct RandomXContext {
    #[cfg(feature = "pow")]
    vm: RandomXVM,
}

// SAFETY: `RandomXVM` wraps a raw `*mut randomx_vm`, which has no thread
// affinity: it may move to another thread as long as only one thread uses it
// at a time. `RandomXContext` owns the VM exclusively and is deliberately not
// `Sync`, so it cannot be shared, only moved. The VM reads the shared cache,
// which is read-only (see `RandomXCacheHandle`). (Audit I-01)
#[cfg(feature = "pow")]
unsafe impl Send for RandomXContext {}

impl RandomXContext {
    /// Build a VM for `seed` using the shared process-wide cache.
    pub fn new_light(seed: &Hash256) -> Self {
        cache_for_seed(seed).new_vm()
    }

    /// A fast-mode VM, or a light one if the dataset cannot be had.
    #[cfg(feature = "pow")]
    pub fn new_fast(seed: &Hash256) -> Self {
        dataset_for_seed(seed)
            .and_then(|d| RandomXVM::new(d.flags, None, Some(d.dataset.clone())))
            .map(|vm| RandomXContext { vm })
            .unwrap_or_else(|_| Self::new_light(seed))
    }

    #[cfg(not(feature = "pow"))]
    pub fn new_fast(seed: &Hash256) -> Self {
        Self::new_light(seed)
    }

    /// Compute the PoW hash of `input`.
    #[cfg(feature = "pow")]
    #[inline]
    pub fn hash(&self, input: &[u8]) -> Hash256 {
        let bytes = self.vm
            .calculate_hash(input)
            .expect("RandomX: hash calculation failed");
        let mut out = [0u8; 32];
        out.copy_from_slice(&bytes);
        Hash256(out)
    }

    /// BLAKE3 stand-in hash (tests only).
    #[cfg(not(feature = "pow"))]
    #[inline]
    pub fn hash(&self, input: &[u8]) -> Hash256 {
        Hash256::digest(input)
    }
}

// ── Verification helper ────────────────────────────────────────────────────────

thread_local! {
    /// Per-thread verification VM, reused while the seed stays the same.
    static VERIFY_VM: RefCell<Option<(Hash256, RandomXContext)>> = const { RefCell::new(None) };
}

/// Compute the PoW hash of `input` under `seed`, reusing a per-thread VM.
///
/// Intended for block verification (one hash per block).
pub fn pow_hash(seed: &Hash256, input: &[u8]) -> Hash256 {
    VERIFY_VM.with(|cell| {
        let mut slot = cell.borrow_mut();
        let fresh = !matches!(slot.as_ref(), Some((s, _)) if s == seed);
        if fresh {
            *slot = Some((*seed, RandomXContext::new_light(seed)));
        }
        slot.as_ref().map(|(_, vm)| vm.hash(input)).expect("VM just initialised")
    })
}

/// One-shot hash (same result as [`pow_hash`]).
pub fn randomx_hash(seed: &Hash256, input: &[u8]) -> Hash256 {
    pow_hash(seed, input)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_block_height_boundaries() {
        assert_eq!(key_block_height(0),    0);
        assert_eq!(key_block_height(2047), 0);
        assert_eq!(key_block_height(2048), 2048);
        assert_eq!(key_block_height(4095), 2048);
        assert_eq!(key_block_height(4096), 4096);
    }

    #[test]
    fn seed_height_lags_epoch() {
        assert_eq!(seed_height(0), 0);
        assert_eq!(seed_height(KEY_BLOCK_INTERVAL + SEED_LAG - 1), 0);
        assert_eq!(seed_height(KEY_BLOCK_INTERVAL + SEED_LAG), KEY_BLOCK_INTERVAL);
        assert_eq!(seed_height(2 * KEY_BLOCK_INTERVAL + SEED_LAG), 2 * KEY_BLOCK_INTERVAL);
        // The seed block is always strictly below the block that uses it.
        for h in [1u64, 64, 2048, 2112, 5000, 1_000_000] {
            assert!(seed_height(h) < h);
        }
    }

    #[test]
    fn context_hash_deterministic() {
        let key = Hash256::ZERO;
        let ctx = RandomXContext::new_light(&key);
        let h1 = ctx.hash(b"adel test input");
        let h2 = ctx.hash(b"adel test input");
        assert_eq!(h1, h2, "same input must produce same hash");
    }

    #[test]
    fn context_hash_differs_for_different_inputs() {
        let ctx = RandomXContext::new_light(&Hash256::ZERO);
        assert_ne!(ctx.hash(b"input_a"), ctx.hash(b"input_b"));
    }

    #[test]
    fn pow_hash_matches_context() {
        let key = Hash256::digest(b"epoch_key");
        let input = b"header_bytes";
        let h1 = RandomXContext::new_light(&key).hash(input);
        assert_eq!(h1, pow_hash(&key, input));
        assert_eq!(h1, randomx_hash(&key, input));
    }

    /// Mining and verification must agree bit for bit.
    #[cfg(feature = "pow")]
    #[test]
    #[ignore = "allocates 2 GiB and takes about a minute: cargo test -- --ignored"]
    fn fast_mode_matches_light_mode() {
        let key = Hash256::digest(b"epoch_key");
        prepare_fast_mode(&key).unwrap();
        let fast = RandomXContext::new_fast(&key);
        for input in [&b"a"[..], b"header_bytes", &[7u8; 125]] {
            assert_eq!(fast.hash(input), pow_hash(&key, input));
        }
    }

    #[cfg(feature = "pow")]
    #[test]
    fn different_seeds_give_different_hashes() {
        let a = pow_hash(&Hash256::digest(b"seed_a"), b"same input");
        let b = pow_hash(&Hash256::digest(b"seed_b"), b"same input");
        assert_ne!(a, b);
    }
}
