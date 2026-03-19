//! RandomX integration (ASIC-resistant, CPU-friendly PoW hash function).
//!
//! ## Context reuse
//!
//! [`RandomXContext`] wraps a RandomX VM that can be reused across thousands of
//! hash calls without re-paying the cache initialisation cost (~250 ms in light
//! mode).  **Never** create a fresh context for every hash in a hot loop.
//!
//! ## Epoch key blocks
//!
//! The RandomX dataset is rebuilt every [`KEY_BLOCK_INTERVAL`] blocks.  Callers
//! must create a new context when crossing an epoch boundary.
//!
//! ## Feature flag
//!
//! When compiled **without** the `pow` feature, [`RandomXContext`] falls back to
//! BLAKE3, letting the workspace compile without cmake or the C RandomX library.
//! Enable RandomX with:
//! ```text
//! cargo build --features bgd-consensus/pow
//! ```

#[cfg(feature = "pow")]
use randomx_rs::{RandomXCache, RandomXFlag, RandomXVM};

use bgd_core::Hash256;

// ── Epoch constants ────────────────────────────────────────────────────────────

/// RandomX dataset epoch length in blocks (~17 hours at 30 s/block).
///
/// The key used to seed the dataset changes every this many blocks; miners
/// must rebuild their [`RandomXContext`] when crossing an epoch boundary.
pub const KEY_BLOCK_INTERVAL: u64 = 2_048;

/// Return the height of the key block that governs `height`.
///
/// ```
/// # use bgd_consensus::pow::randomx::key_block_height;
/// assert_eq!(key_block_height(0),    0);
/// assert_eq!(key_block_height(2047), 0);
/// assert_eq!(key_block_height(2048), 2048);
/// assert_eq!(key_block_height(4095), 2048);
/// ```
pub fn key_block_height(height: u64) -> u64 {
    (height / KEY_BLOCK_INTERVAL) * KEY_BLOCK_INTERVAL
}

// ── RandomXContext — pow build ─────────────────────────────────────────────────

/// A reusable hashing context bound to one RandomX key-block epoch.
///
/// Create once per epoch, then call [`hash`][Self::hash] for every nonce
/// candidate without paying the VM initialisation cost on each call.
///
/// # Thread safety
///
/// This type is `Send` but **not** `Sync`.  For multi-threaded mining each
/// worker thread must own its own `RandomXContext`.
///
/// # Memory
///
/// Light mode (~256 MiB) is used by default.  The full dataset mode
/// (~2 GiB) can be added in a future version for maximum hash throughput.
#[cfg(feature = "pow")]
pub struct RandomXContext {
    // `vm` must be declared *before* `_cache` so Rust drops the VM first,
    // releasing the C library's internal pointer to cache memory before the
    // Box<RandomXCache> is freed.
    vm: RandomXVM,
    _cache: Box<RandomXCache>,
}

#[cfg(feature = "pow")]
impl RandomXContext {
    /// Initialise a light-mode context keyed by `key_block_hash`.
    ///
    /// Takes ~250 ms on a modern CPU.  Call once per epoch, not per hash.
    pub fn new_light(key: &Hash256) -> Self {
        let flags = RandomXFlag::get_recommended_flags();
        let cache = Box::new(
            RandomXCache::new(flags, &key.0)
                .expect("RandomX: cache initialisation failed"),
        );
        // `cache` is heap-allocated via Box; the address is stable across moves.
        // `RandomXVM` stores an internal raw pointer to the C randomx_cache
        // object (not a Rust reference), so there is no Rust-level lifetime
        // dependency after construction.
        let vm = RandomXVM::new(flags, Some(&*cache), None)
            .expect("RandomX: VM initialisation failed");
        RandomXContext { vm, _cache: cache }
    }

    /// Compute the RandomX hash of `input`.
    #[inline]
    pub fn hash(&self, input: &[u8]) -> Hash256 {
        let bytes = self.vm
            .calculate_hash(input)
            .expect("RandomX: hash calculation failed");
        let mut out = [0u8; 32];
        out.copy_from_slice(&bytes);
        Hash256(out)
    }
}

// RandomXVM wraps a raw `*mut randomx_vm` C pointer.  It is safe to move to
// another thread as long as only one thread uses the VM at a time — which our
// design guarantees (each worker owns its own context and never shares it).
#[cfg(feature = "pow")]
unsafe impl Send for RandomXContext {}

// ── RandomXContext — BLAKE3 fallback (no pow feature) ─────────────────────────

/// BLAKE3-backed fallback used when the `pow` feature is disabled.
///
/// Produces deterministic hashes for testing and for nodes that verify block
/// structure without running a full RandomX computation.
#[cfg(not(feature = "pow"))]
pub struct RandomXContext;

#[cfg(not(feature = "pow"))]
impl RandomXContext {
    /// Construct a BLAKE3 fallback context (key is unused).
    pub fn new_light(_key: &Hash256) -> Self {
        RandomXContext
    }

    /// Hash `input` using BLAKE3.
    #[inline]
    pub fn hash(&self, input: &[u8]) -> Hash256 {
        Hash256::digest(input)
    }
}

// ── Convenience one-shot helper ────────────────────────────────────────────────

/// Compute a single RandomX (or BLAKE3 fallback) hash, allocating a fresh
/// context each call.
///
/// **Use only for one-off checks** (e.g. block validation).
/// For mining hot-loops use [`RandomXContext`] directly.
pub fn randomx_hash(key: &Hash256, input: &[u8]) -> Hash256 {
    RandomXContext::new_light(key).hash(input)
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
    fn context_hash_deterministic() {
        let key = Hash256::ZERO;
        let ctx = RandomXContext::new_light(&key);
        let h1 = ctx.hash(b"bitgold test input");
        let h2 = ctx.hash(b"bitgold test input");
        assert_eq!(h1, h2, "same input must produce same hash");
    }

    #[test]
    fn context_hash_differs_for_different_inputs() {
        let ctx = RandomXContext::new_light(&Hash256::ZERO);
        let h1 = ctx.hash(b"input_a");
        let h2 = ctx.hash(b"input_b");
        assert_ne!(h1, h2);
    }

    #[test]
    fn standalone_randomx_hash_matches_context() {
        let key = Hash256::digest(b"epoch_key");
        let input = b"header_bytes";
        let ctx = RandomXContext::new_light(&key);
        let h1 = ctx.hash(input);
        let h2 = randomx_hash(&key, input);
        assert_eq!(h1, h2);
    }
}
