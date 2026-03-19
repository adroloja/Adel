//! BLAKE3-based key derivation functions.
//!
//! ## Functions
//!
//! | Function          | Use case                                           |
//! |-------------------|----------------------------------------------------|
//! | `derive_key`      | Domain-separated KDF (wallet keys, session keys)   |
//! | `derive_subkey`   | Hierarchical subkey from a root key                |
//! | `blake3_xof`      | Variable-length output (stream cipher seed, etc.)  |
//! | `hkdf_expand`     | HKDF-like expand using BLAKE3                      |


/// Derive a 32-byte key from key material and a domain-separation context.
///
/// Uses BLAKE3's built-in `derive_key` mode, which is domain-separated from
/// the regular hash and keyed-hash modes. This prevents cross-protocol attacks.
///
/// # Parameters
/// - `context`      — a unique string describing the purpose of this key,
///                    e.g. `"BITGOLD wallet keypair derivation v1 2026"`.
///                    Must be hardcoded (never user-controlled).
/// - `key_material` — the input entropy (seed phrase, shared secret, etc.).
///
/// # Example
/// ```rust,ignore
/// let wallet_key = derive_key("BITGOLD wallet keypair derivation v1", seed);
/// let signing_key = derive_key("BITGOLD transaction signing v1", &wallet_key);
/// ```
#[must_use]
pub fn derive_key(context: &str, key_material: &[u8]) -> [u8; 32] {
    blake3::derive_key(context, key_material)
}

/// Derive a 32-byte subkey from a 32-byte root key for a specific purpose.
///
/// Uses BLAKE3 in **keyed-hash mode**: `BLAKE3_keyed(root_key, purpose)`.
///
/// # Example
/// ```rust,ignore
/// let root = derive_key("BITGOLD node master key v1", seed);
/// let enc_key = derive_subkey(&root, b"p2p encryption");
/// let mac_key = derive_subkey(&root, b"p2p mac");
/// ```
#[must_use]
pub fn derive_subkey(root_key: &[u8; 32], purpose: &[u8]) -> [u8; 32] {
    let h = blake3::keyed_hash(root_key, purpose);
    *h.as_bytes()
}

/// BLAKE3 extended output (XOF) — produce `output_len` pseudo-random bytes.
///
/// The first 32 bytes are identical to `blake3::hash(input)`.
/// Useful for seeding PRNGs or deriving multiple keys from one input.
///
/// # Example
/// ```rust,ignore
/// let stream = blake3_xof(seed, 64); // 64 bytes
/// let (enc_key, mac_key) = stream.split_at(32);
/// ```
#[must_use]
pub fn blake3_xof(input: &[u8], output_len: usize) -> Vec<u8> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(input);
    let mut out = vec![0u8; output_len];
    hasher.finalize_xof().fill(&mut out);
    out
}

/// Derive multiple independent keys from a single input (key stretching).
///
/// Returns `count` non-overlapping 32-byte keys, each domain-separated.
///
/// # Example
/// ```rust,ignore
/// let [enc, mac, iv] = multi_derive("BITGOLD session keys v1", &shared_secret, 3)[..] ...
/// ```
#[must_use]
pub fn multi_derive(context_prefix: &str, key_material: &[u8], count: usize) -> Vec<[u8; 32]> {
    (0..count)
        .map(|i| {
            let ctx = format!("{context_prefix} [{i}]");
            derive_key(&ctx, key_material)
        })
        .collect()
}

/// HKDF-Expand analogue using BLAKE3 keyed hash.
///
/// Expands a 32-byte pseudorandom key (PRK) into `output_len` bytes of
/// keying material, as per RFC 5869's Expand step — but using BLAKE3
/// instead of HMAC-SHA2.
#[must_use]
pub fn hkdf_expand(prk: &[u8; 32], info: &[u8], output_len: usize) -> Vec<u8> {
    let n = (output_len + 31) / 32; // number of 32-byte blocks needed
    let mut result = Vec::with_capacity(n * 32);
    let mut prev: Vec<u8> = Vec::new();

    for i in 1u8..=(n as u8) {
        // T(i) = BLAKE3_keyed(PRK, T(i-1) || info || [i])
        let mut input = prev.clone();
        input.extend_from_slice(info);
        input.push(i);
        let block = blake3::keyed_hash(prk, &input);
        result.extend_from_slice(block.as_bytes());
        prev = block.as_bytes().to_vec();
    }

    result.truncate(output_len);
    result
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── derive_key ────────────────────────────────────────────────────────────

    #[test]
    fn derive_key_is_deterministic() {
        let k1 = derive_key("BITGOLD wallet key v1", b"seed material");
        let k2 = derive_key("BITGOLD wallet key v1", b"seed material");
        assert_eq!(k1, k2);
    }

    #[test]
    fn derive_key_context_separates_outputs() {
        let k1 = derive_key("context A", b"same seed");
        let k2 = derive_key("context B", b"same seed");
        assert_ne!(k1, k2, "different contexts must produce different keys");
    }

    #[test]
    fn derive_key_input_separates_outputs() {
        let k1 = derive_key("same context", b"seed A");
        let k2 = derive_key("same context", b"seed B");
        assert_ne!(k1, k2);
    }

    #[test]
    fn derive_key_output_is_32_bytes() {
        let k = derive_key("test", b"input");
        assert_eq!(k.len(), 32);
    }

    // ── derive_subkey ─────────────────────────────────────────────────────────

    #[test]
    fn derive_subkey_is_deterministic() {
        let root = derive_key("root", b"master seed");
        let k1 = derive_subkey(&root, b"purpose");
        let k2 = derive_subkey(&root, b"purpose");
        assert_eq!(k1, k2);
    }

    #[test]
    fn derive_subkey_purpose_separation() {
        let root = derive_key("root", b"master seed");
        let enc = derive_subkey(&root, b"encryption");
        let mac = derive_subkey(&root, b"mac");
        assert_ne!(enc, mac);
    }

    #[test]
    fn derive_subkey_differs_from_root() {
        let root = derive_key("root", b"seed");
        let sub  = derive_subkey(&root, b"sub");
        assert_ne!(root, sub);
    }

    // ── blake3_xof ────────────────────────────────────────────────────────────

    #[test]
    fn xof_matches_regular_hash_for_first_32_bytes() {
        let input = b"bitgold xof test";
        let regular = blake3::hash(input);
        let xof64   = blake3_xof(input, 64);
        // First 32 bytes of XOF must equal the regular 32-byte hash
        assert_eq!(&xof64[..32], regular.as_bytes());
    }

    #[test]
    fn xof_variable_length() {
        for len in [0, 1, 32, 33, 64, 100, 1024] {
            assert_eq!(blake3_xof(b"input", len).len(), len);
        }
    }

    #[test]
    fn xof_is_deterministic() {
        let a = blake3_xof(b"same", 64);
        let b = blake3_xof(b"same", 64);
        assert_eq!(a, b);
    }

    // ── multi_derive ──────────────────────────────────────────────────────────

    #[test]
    fn multi_derive_count() {
        let keys = multi_derive("test prefix", b"seed", 5);
        assert_eq!(keys.len(), 5);
    }

    #[test]
    fn multi_derive_all_distinct() {
        let keys = multi_derive("test", b"seed", 4);
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(keys[i], keys[j], "keys[{i}] and keys[{j}] must differ");
            }
        }
    }

    // ── hkdf_expand ──────────────────────────────────────────────────────────

    #[test]
    fn hkdf_expand_output_length() {
        let prk = derive_key("prk", b"input key material");
        for len in [16, 32, 64, 100] {
            assert_eq!(hkdf_expand(&prk, b"info", len).len(), len);
        }
    }

    #[test]
    fn hkdf_expand_is_deterministic() {
        let prk = derive_key("test prk", b"ikm");
        let a = hkdf_expand(&prk, b"info", 64);
        let b = hkdf_expand(&prk, b"info", 64);
        assert_eq!(a, b);
    }

    #[test]
    fn hkdf_expand_info_separation() {
        let prk = derive_key("test prk", b"ikm");
        let a = hkdf_expand(&prk, b"enc", 32);
        let b = hkdf_expand(&prk, b"mac", 32);
        assert_ne!(a, b);
    }
}
