use std::fmt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A 32-byte BLAKE3 digest, used everywhere a hash is needed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash256(pub [u8; 32]);

impl Hash256 {
    /// The all-zero hash (genesis prev_block, burn address, etc.)
    pub const ZERO: Self = Hash256([0u8; 32]);

    /// Compute BLAKE3 over arbitrary bytes.
    #[must_use]
    pub fn digest(data: &[u8]) -> Self {
        Hash256(*blake3::hash(data).as_bytes())
    }

    /// Double-BLAKE3: used for address checksums.
    #[must_use]
    pub fn double_digest(data: &[u8]) -> Self {
        let first = blake3::hash(data);
        Hash256(*blake3::hash(first.as_bytes()).as_bytes())
    }

    /// BLAKE3 keyed hash with a 32-byte key.
    #[must_use]
    pub fn keyed_digest(key: &[u8; 32], data: &[u8]) -> Self {
        let h = blake3::keyed_hash(key, data);
        Hash256(*h.as_bytes())
    }

    /// Chain multiple inputs without allocating: BLAKE3(a || b)
    #[must_use]
    pub fn hash_pair(a: &Hash256, b: &Hash256) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&a.0);
        hasher.update(&b.0);
        Hash256(*hasher.finalize().as_bytes())
    }

    /// Return the inner bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Hex string (lowercase, no prefix).
    #[must_use]
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    /// Parse from a 64-char hex string.
    pub fn from_hex(s: &str) -> Result<Self, hex::FromHexError> {
        // `decode_to_slice` rejects any length other than exactly 64 hex chars,
        // so untrusted input can never panic here.
        let mut arr = [0u8; 32];
        hex::decode_to_slice(s, &mut arr)?;
        Ok(Hash256(arr))
    }

    /// True if this hash meets the difficulty target (hash <= target).
    #[must_use]
    pub fn meets_target(&self, target: &Hash256) -> bool {
        // Compare big-endian: iterate MSB first
        for (a, b) in self.0.iter().zip(target.0.iter()) {
            match a.cmp(b) {
                std::cmp::Ordering::Less => return true,
                std::cmp::Ordering::Greater => return false,
                std::cmp::Ordering::Equal => continue,
            }
        }
        true // equal counts as meeting target
    }
}

impl fmt::Debug for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash256({})", self.to_hex())
    }
}

impl fmt::Display for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_hex())
    }
}

impl From<[u8; 32]> for Hash256 {
    fn from(bytes: [u8; 32]) -> Self {
        Hash256(bytes)
    }
}

impl From<Hash256> for [u8; 32] {
    fn from(h: Hash256) -> Self {
        h.0
    }
}

// ── Serde: serialize as hex string ───────────────────────────────────────────

impl Serialize for Hash256 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            s.serialize_str(&self.to_hex())
        } else {
            // Serialize as a fixed-size 32-byte tuple (no length prefix) so
            // that bincode's serialize and deserialize are symmetric.
            // `serialize_bytes` writes an 8-byte length prefix that
            // `<[u8;32]>::deserialize` does NOT read, causing offset corruption.
            self.0.serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for Hash256 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            let s = String::deserialize(d)?;
            Hash256::from_hex(&s).map_err(serde::de::Error::custom)
        } else {
            let bytes = <[u8; 32]>::deserialize(d)?;
            Ok(Hash256(bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_roundtrip() {
        let h = Hash256::digest(b"adel genesis");
        let hex = h.to_hex();
        assert_eq!(h, Hash256::from_hex(&hex).unwrap());
    }

    #[test]
    fn meets_target_max() {
        let target = Hash256([0xFF; 32]);
        let hash = Hash256::digest(b"any");
        assert!(hash.meets_target(&target));
    }

    #[test]
    fn meets_target_min() {
        let target = Hash256([0x00; 32]);
        let hash = Hash256([0x00; 32]);
        assert!(hash.meets_target(&target));
    }

    #[test]
    fn hash_pair_deterministic() {
        let a = Hash256::digest(b"a");
        let b = Hash256::digest(b"b");
        assert_eq!(Hash256::hash_pair(&a, &b), Hash256::hash_pair(&a, &b));
        assert_ne!(Hash256::hash_pair(&a, &b), Hash256::hash_pair(&b, &a));
    }
}
