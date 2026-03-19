use crate::hash::Hash256;

/// Compute the BLAKE3 Merkle root of a list of leaf hashes.
///
/// Rules:
/// - Empty list → Hash256::ZERO
/// - Single element → that element unchanged
/// - Odd count → the last leaf is duplicated
/// - Combines pairs: parent = BLAKE3(left || right)
pub fn compute_merkle_root(leaves: &[Hash256]) -> Hash256 {
    if leaves.is_empty() {
        return Hash256::ZERO;
    }
    if leaves.len() == 1 {
        return leaves[0];
    }

    let mut current: Vec<Hash256> = leaves.to_vec();

    while current.len() > 1 {
        let mut next = Vec::with_capacity((current.len() + 1) / 2);

        let mut i = 0;
        while i < current.len() {
            let left = current[i];
            let right = if i + 1 < current.len() {
                current[i + 1]
            } else {
                current[i] // duplicate last leaf when count is odd
            };
            next.push(Hash256::hash_pair(&left, &right));
            i += 2;
        }
        current = next;
    }

    current[0]
}

/// A Merkle inclusion proof (for light clients and SPV).
#[derive(Debug, Clone)]
pub struct MerkleProof {
    /// The leaf being proven.
    pub leaf: Hash256,
    /// Sibling hashes from leaf to root.
    pub siblings: Vec<(Hash256, Side)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl MerkleProof {
    /// Verify that `self.leaf` is included in `root`.
    pub fn verify(&self, root: &Hash256) -> bool {
        let mut current = self.leaf;
        for (sibling, side) in &self.siblings {
            current = match side {
                Side::Left  => Hash256::hash_pair(sibling, &current),
                Side::Right => Hash256::hash_pair(&current, sibling),
            };
        }
        &current == root
    }
}

/// Build a proof that `leaf_index` is included in `leaves`.
pub fn build_proof(leaves: &[Hash256], leaf_index: usize) -> Option<MerkleProof> {
    if leaf_index >= leaves.len() {
        return None;
    }
    let leaf = leaves[leaf_index];
    let mut siblings = Vec::new();
    let mut current_layer = leaves.to_vec();
    let mut idx = leaf_index;

    while current_layer.len() > 1 {
        let sibling_idx = if idx % 2 == 0 {
            // We are on the left; sibling is on the right
            let s = if idx + 1 < current_layer.len() {
                current_layer[idx + 1]
            } else {
                current_layer[idx] // duplicate
            };
            siblings.push((s, Side::Right));
            idx / 2
        } else {
            // We are on the right; sibling is on the left
            siblings.push((current_layer[idx - 1], Side::Left));
            idx / 2
        };
        idx = sibling_idx;

        // Compute next layer
        let mut next = Vec::with_capacity((current_layer.len() + 1) / 2);
        let mut i = 0;
        while i < current_layer.len() {
            let l = current_layer[i];
            let r = if i + 1 < current_layer.len() { current_layer[i + 1] } else { l };
            next.push(Hash256::hash_pair(&l, &r));
            i += 2;
        }
        current_layer = next;
    }

    Some(MerkleProof { leaf, siblings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_leaves(n: usize) -> Vec<Hash256> {
        (0..n)
            .map(|i| Hash256::digest(&i.to_le_bytes()))
            .collect()
    }

    #[test]
    fn empty_root_is_zero() {
        assert_eq!(compute_merkle_root(&[]), Hash256::ZERO);
    }

    #[test]
    fn single_leaf_is_itself() {
        let leaf = Hash256::digest(b"single");
        assert_eq!(compute_merkle_root(&[leaf]), leaf);
    }

    #[test]
    fn two_leaves() {
        let leaves = make_leaves(2);
        let root = compute_merkle_root(&leaves);
        assert_ne!(root, leaves[0]);
        assert_ne!(root, leaves[1]);
    }

    #[test]
    fn odd_count_does_not_panic() {
        let leaves = make_leaves(7);
        let _ = compute_merkle_root(&leaves);
    }

    #[test]
    fn proof_verify_all_leaves() {
        let leaves = make_leaves(8);
        let root = compute_merkle_root(&leaves);
        for i in 0..leaves.len() {
            let proof = build_proof(&leaves, i).unwrap();
            assert!(proof.verify(&root), "proof failed for leaf {i}");
        }
    }

    #[test]
    fn wrong_root_fails_proof() {
        let leaves = make_leaves(4);
        let root = compute_merkle_root(&leaves);
        let wrong_root = Hash256::digest(b"wrong");
        let proof = build_proof(&leaves, 0).unwrap();
        assert!(!proof.verify(&wrong_root));
        assert!(proof.verify(&root));
    }
}
