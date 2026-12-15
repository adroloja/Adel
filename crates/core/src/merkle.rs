use crate::hash::Hash256;

/// Leaves and interior nodes are hashed in different domains, so an interior
/// node can never be presented as a leaf (second-preimage attack).
fn hash_leaf(leaf: &Hash256) -> Hash256 {
    let mut h = blake3::Hasher::new_derive_key("ADEL merkle leaf v1");
    h.update(&leaf.0);
    Hash256(*h.finalize().as_bytes())
}

fn hash_node(left: &Hash256, right: &Hash256) -> Hash256 {
    let mut h = blake3::Hasher::new_derive_key("ADEL merkle node v1");
    h.update(&left.0);
    h.update(&right.0);
    Hash256(*h.finalize().as_bytes())
}

/// One level up.  An unpaired last node is carried up unchanged: duplicating it
/// would let two different transaction lists share a root (CVE-2012-2459).
fn next_layer(layer: &[Hash256]) -> Vec<Hash256> {
    layer
        .chunks(2)
        .map(|pair| match pair {
            [l, r] => hash_node(l, r),
            _ => pair[0],
        })
        .collect()
}

/// Compute the BLAKE3 Merkle root of a list of leaf hashes.
/// An empty list yields `Hash256::ZERO`.
pub fn compute_merkle_root(leaves: &[Hash256]) -> Hash256 {
    let mut current: Vec<Hash256> = leaves.iter().map(hash_leaf).collect();
    while current.len() > 1 {
        current = next_layer(&current);
    }
    current.first().copied().unwrap_or(Hash256::ZERO)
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
        let mut current = hash_leaf(&self.leaf);
        for (sibling, side) in &self.siblings {
            current = match side {
                Side::Left  => hash_node(sibling, &current),
                Side::Right => hash_node(&current, sibling),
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
    let mut layer: Vec<Hash256> = leaves.iter().map(hash_leaf).collect();
    let mut idx = leaf_index;

    while layer.len() > 1 {
        if idx % 2 == 1 {
            siblings.push((layer[idx - 1], Side::Left));
        } else if let Some(right) = layer.get(idx + 1) {
            siblings.push((*right, Side::Right));
        }
        idx /= 2;
        layer = next_layer(&layer);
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
    fn single_leaf_is_domain_separated() {
        let leaf = Hash256::digest(b"single");
        assert_eq!(compute_merkle_root(&[leaf]), hash_leaf(&leaf));
        assert_ne!(compute_merkle_root(&[leaf]), leaf);
    }

    #[test]
    fn duplicating_the_last_leaf_changes_the_root() {
        let three = make_leaves(3);
        let mut four = three.clone();
        four.push(three[2]);
        assert_ne!(compute_merkle_root(&three), compute_merkle_root(&four));
    }

    #[test]
    fn proofs_work_for_odd_counts() {
        for n in 1..10 {
            let leaves = make_leaves(n);
            let root = compute_merkle_root(&leaves);
            for i in 0..n {
                assert!(build_proof(&leaves, i).unwrap().verify(&root), "n={n} i={i}");
            }
        }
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
