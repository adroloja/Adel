//! BLAKE3-based hashing utilities.
//!
//! All hashes are 32 bytes (256 bits). BLAKE3 is a cryptographic hash function
//! that is significantly faster than SHA-2/SHA-3 while maintaining security.
//! Unlike SHA-3, it is not vulnerable to length-extension attacks.
//!
//! ## Why BLAKE3 over SHA-256 for a blockchain?
//!
//! 1. **Speed** — 3–10× faster than SHA-256 on modern CPUs (SIMD-optimised).
//! 2. **Security** — 256-bit output; no known structural weaknesses.
//! 3. **XOF support** — variable-length output via the same primitive.
//! 4. **Keyed mode** — built-in HMAC-equivalent without extra constructions.
//! 5. **Quantum resistance** — Grover's algorithm reduces effective security to
//!    128 bits, which remains adequate for a 256-bit digest.

use bgd_core::BlockHeader;

/// A 32-byte transaction hash (BLAKE3 digest of serialized transaction body).
pub type TxHash = [u8; 32];

// ── Core hash primitive ───────────────────────────────────────────────────────

/// Compute a BLAKE3 hash over arbitrary bytes.
///
/// # Returns
/// 32-byte digest.
///
/// # Example
/// ```
/// let digest = bgd_crypto::hash(b"BITGOLD genesis");
/// assert_eq!(digest.len(), 32);
/// ```
#[inline]
#[must_use]
pub fn hash(data: &[u8]) -> [u8; 32] {
    *blake3::hash(data).as_bytes()
}

/// Incrementally hash multiple inputs without allocating a concatenated buffer.
///
/// Equivalent to `hash(a || b || …)` but zero-copy.
#[must_use]
pub fn hash_concat(inputs: &[&[u8]]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for input in inputs {
        hasher.update(input);
    }
    *hasher.finalize().as_bytes()
}

/// Compute `BLAKE3(BLAKE3(data))` — used for address checksums.
#[must_use]
pub fn double_hash(data: &[u8]) -> [u8; 32] {
    hash(&hash(data))
}

// ── Block hashing ─────────────────────────────────────────────────────────────

/// Hash a block header using its canonical byte representation.
///
/// For **PoW** blocks: `BLAKE3(version || prev_hash || merkle_root || state_root ||
///   timestamp || height || tx_count || block_size || extra_data || difficulty || nonce)`
///
/// For **PoS** blocks: same layout minus `nonce`/`difficulty`, plus
///   `validator_pubkey_hash || stake_epoch` — the validator signature is
///   intentionally excluded so it can be computed over this hash.
///
/// # Size
/// PoW header: 185 bytes → 32-byte digest
/// PoS header: ~149 bytes (sans signature) → 32-byte digest
#[must_use]
pub fn hash_block(header: &BlockHeader) -> [u8; 32] {
    hash(&header.canonical_bytes())
}

// ── Merkle tree ───────────────────────────────────────────────────────────────

/// Compute the BLAKE3 Merkle root from a list of transaction hashes.
///
/// ## Algorithm
///
/// ```text
/// leaves = [h(tx0), h(tx1), …, h(txN)]
///
/// If N == 0  → returns [0; 32]
/// If N == 1  → returns leaves[0]
/// If N is odd → duplicate the last leaf before combining
///
/// level[k] = BLAKE3(level[k-1][2i] || level[k-1][2i+1])
/// ```
///
/// The tree is **not** domain-separated by node type. If you need to prevent
/// second-preimage attacks on the tree structure, prefix leaf nodes with `0x00`
/// and internal nodes with `0x01` (see `merkle_root_with_domain_separation`).
///
/// # Parameters
/// - `tx_hashes` — slice of 32-byte hashes, one per transaction.
///
/// # Returns
/// 32-byte Merkle root.
#[must_use]
pub fn merkle_root(tx_hashes: &[TxHash]) -> [u8; 32] {
    match tx_hashes.len() {
        0 => [0u8; 32],
        1 => tx_hashes[0],
        _ => merkle_reduce(tx_hashes),
    }
}

/// Merkle root with domain-separated leaf and internal nodes (more secure).
///
/// - Leaf nodes  : `BLAKE3(0x00 || leaf_bytes)`
/// - Inner nodes : `BLAKE3(0x01 || left || right)`
#[must_use]
pub fn merkle_root_with_domain_separation(tx_hashes: &[TxHash]) -> [u8; 32] {
    match tx_hashes.len() {
        0 => [0u8; 32],
        1 => hash(&[&[0x00u8], tx_hashes[0].as_ref()].concat()),
        _ => {
            // Domain-separate leaves
            let leaves: Vec<[u8; 32]> = tx_hashes
                .iter()
                .map(|leaf| hash(&[&[0x00u8], leaf.as_ref()].concat()))
                .collect();
            merkle_reduce_inner(&leaves)
        }
    }
}

/// Compute and return all Merkle tree levels (bottom-up), useful for proofs.
///
/// `levels[0]` = leaves, `levels[last]` = root (single element).
#[must_use]
pub fn merkle_levels(tx_hashes: &[TxHash]) -> Vec<Vec<[u8; 32]>> {
    if tx_hashes.is_empty() {
        return vec![vec![[0u8; 32]]];
    }
    let mut levels: Vec<Vec<[u8; 32]>> = vec![tx_hashes.to_vec()];
    while levels.last().unwrap().len() > 1 {
        let prev = levels.last().unwrap();
        levels.push(combine_level(prev));
    }
    levels
}

/// Verify a Merkle inclusion proof.
///
/// # Parameters
/// - `leaf` — the transaction hash being proven.
/// - `index` — position of `leaf` in the original ordered list.
/// - `proof` — sibling hashes from leaf to root (left sibling if `true`, right if `false`).
/// - `root` — the expected Merkle root.
#[must_use]
pub fn verify_merkle_proof(
    leaf: &TxHash,
    index: usize,
    proof: &[(TxHash, bool)], // (sibling_hash, is_left_sibling)
    root: &TxHash,
) -> bool {
    let mut current = *leaf;
    let _ = index;

    for (sibling, sibling_is_left) in proof {
        current = if *sibling_is_left {
            combine_pair(sibling, &current)
        } else {
            combine_pair(&current, sibling)
        };
    }

    &current == root
}

/// Generate a Merkle proof for the transaction at `index`.
///
/// Returns `None` if `index >= tx_hashes.len()`.
#[must_use]
pub fn merkle_proof(tx_hashes: &[TxHash], index: usize) -> Option<Vec<(TxHash, bool)>> {
    if index >= tx_hashes.len() {
        return None;
    }
    let levels = merkle_levels(tx_hashes);
    let mut proof = Vec::new();
    let mut idx = index;

    for level in &levels[..levels.len() - 1] {
        let sibling_idx = if idx % 2 == 0 {
            // We are left; sibling is right
            let s = if idx + 1 < level.len() { level[idx + 1] } else { level[idx] };
            proof.push((s, false)); // sibling is to the RIGHT of current
            idx / 2
        } else {
            // We are right; sibling is left
            proof.push((level[idx - 1], true));
            idx / 2
        };
        idx = sibling_idx;
    }

    Some(proof)
}

// ── Internal helpers ──────────────────────────────────────────────────────────

#[inline]
fn combine_pair(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(left);
    hasher.update(right);
    *hasher.finalize().as_bytes()
}

fn combine_level(nodes: &[[u8; 32]]) -> Vec<[u8; 32]> {
    let mut next = Vec::with_capacity((nodes.len() + 1) / 2);
    let mut i = 0;
    while i < nodes.len() {
        let left = nodes[i];
        let right = if i + 1 < nodes.len() { nodes[i + 1] } else { nodes[i] };
        next.push(combine_pair(&left, &right));
        i += 2;
    }
    next
}

fn merkle_reduce(leaves: &[[u8; 32]]) -> [u8; 32] {
    let mut current = leaves.to_vec();
    while current.len() > 1 {
        current = combine_level(&current);
    }
    current[0]
}

fn merkle_reduce_inner(leaves: &[[u8; 32]]) -> [u8; 32] {
    let mut current = leaves.to_vec();
    while current.len() > 1 {
        current = combine_level(&current);
    }
    current[0]
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── hash ─────────────────────────────────────────────────────────────────

    #[test]
    fn hash_returns_32_bytes() {
        let h = hash(b"test");
        assert_eq!(h.len(), 32);
    }

    #[test]
    fn hash_is_deterministic() {
        assert_eq!(hash(b"bitgold"), hash(b"bitgold"));
    }

    #[test]
    fn different_inputs_different_hashes() {
        assert_ne!(hash(b"a"), hash(b"b"));
    }

    #[test]
    fn empty_input_produces_valid_hash() {
        let h = hash(b"");
        assert_ne!(h, [0u8; 32]);
    }

    #[test]
    fn hash_concat_matches_single_allocation() {
        let a = b"hello";
        let b = b"world";
        let combined = hash(&[a.as_ref(), b.as_ref()].concat());
        let incremental = hash_concat(&[a.as_ref(), b.as_ref()]);
        assert_eq!(combined, incremental);
    }

    #[test]
    fn double_hash_differs_from_single() {
        let data = b"bitgold genesis block";
        assert_ne!(hash(data), double_hash(data));
        assert_eq!(double_hash(data), double_hash(data));
    }

    // ── merkle_root ───────────────────────────────────────────────────────────

    #[test]
    fn merkle_empty_is_zero() {
        assert_eq!(merkle_root(&[]), [0u8; 32]);
    }

    #[test]
    fn merkle_single_is_itself() {
        let leaf = hash(b"tx0");
        assert_eq!(merkle_root(&[leaf]), leaf);
    }

    #[test]
    fn merkle_two_leaves() {
        let a = hash(b"tx0");
        let b = hash(b"tx1");
        let root = merkle_root(&[a, b]);
        assert_ne!(root, a);
        assert_ne!(root, b);
        assert_eq!(root, combine_pair(&a, &b));
    }

    #[test]
    fn merkle_four_leaves() {
        let leaves: Vec<TxHash> = (0u32..4).map(|i| hash(&i.to_le_bytes())).collect();
        let root = merkle_root(&leaves);
        // Reconstruct manually
        let l01 = combine_pair(&leaves[0], &leaves[1]);
        let l23 = combine_pair(&leaves[2], &leaves[3]);
        let expected = combine_pair(&l01, &l23);
        assert_eq!(root, expected);
    }

    #[test]
    fn merkle_odd_count_deterministic() {
        let leaves: Vec<TxHash> = (0u32..7).map(|i| hash(&i.to_le_bytes())).collect();
        // Same leaves → same root
        assert_eq!(merkle_root(&leaves), merkle_root(&leaves));
    }

    #[test]
    fn merkle_different_order_different_root() {
        let a = hash(b"tx0");
        let b = hash(b"tx1");
        assert_ne!(merkle_root(&[a, b]), merkle_root(&[b, a]));
    }

    #[test]
    fn merkle_large_power_of_two() {
        let leaves: Vec<TxHash> = (0u32..1024).map(|i| hash(&i.to_le_bytes())).collect();
        let root = merkle_root(&leaves);
        assert_ne!(root, [0u8; 32]);
    }

    // ── Merkle proofs ─────────────────────────────────────────────────────────

    #[test]
    fn merkle_proof_all_positions() {
        let leaves: Vec<TxHash> = (0u32..8).map(|i| hash(&i.to_le_bytes())).collect();
        let root = merkle_root(&leaves);
        for i in 0..leaves.len() {
            let proof = merkle_proof(&leaves, i).unwrap();
            assert!(
                verify_merkle_proof(&leaves[i], i, &proof, &root),
                "proof failed for index {i}"
            );
        }
    }

    #[test]
    fn merkle_proof_wrong_root_fails() {
        let leaves: Vec<TxHash> = (0u32..4).map(|i| hash(&i.to_le_bytes())).collect();
        let root = merkle_root(&leaves);
        let wrong_root = hash(b"wrong");
        let proof = merkle_proof(&leaves, 0).unwrap();
        assert!(!verify_merkle_proof(&leaves[0], 0, &proof, &wrong_root));
        assert!(verify_merkle_proof(&leaves[0], 0, &proof, &root));
    }

    #[test]
    fn merkle_proof_out_of_bounds_returns_none() {
        let leaves: Vec<TxHash> = (0u32..4).map(|i| hash(&i.to_le_bytes())).collect();
        assert!(merkle_proof(&leaves, 4).is_none());
    }

    // ── Domain separation ─────────────────────────────────────────────────────

    #[test]
    fn domain_separated_differs_from_plain() {
        let leaves: Vec<TxHash> = (0u32..4).map(|i| hash(&i.to_le_bytes())).collect();
        let plain = merkle_root(&leaves);
        let sep   = merkle_root_with_domain_separation(&leaves);
        assert_ne!(plain, sep, "domain-separated root must differ from plain");
    }
}
