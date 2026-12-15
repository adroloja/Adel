//! Canonical decoding of untrusted bytes.
//!
//! `bincode::deserialize` silently ignores bytes after the value, so two
//! different byte strings can decode to the same block or transaction. That
//! breaks any rule that hashes or compares the received bytes (relay
//! dedup, size accounting, malleability). Everything that comes from the
//! network, the RPC or the disk must go through [`decode`], which rejects
//! trailing bytes.
//!
//! The encoding is identical to `bincode::serialize` (fixed-width integers,
//! little endian); only the trailing-bytes policy differs.

use bincode::Options;
use serde::de::DeserializeOwned;

/// Upper bound on the bytes a single decode may consume (defence in depth: a
/// length prefix must not be able to ask for more than any real message holds).
pub const MAX_DECODE_BYTES: u64 = 32 * 1024 * 1024;

/// Decode `bytes` as exactly one `T`, with no bytes left over.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, bincode::Error> {
    bincode::DefaultOptions::new()
        .with_limit(MAX_DECODE_BYTES)
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .deserialize(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_matches_bincode_serialize() {
        let v: (u64, Vec<u8>, String) = (7, vec![1, 2, 3], "adel".into());
        let bytes = bincode::serialize(&v).unwrap();
        assert_eq!(decode::<(u64, Vec<u8>, String)>(&bytes).unwrap(), v);
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut bytes = bincode::serialize(&(1u32, 2u32)).unwrap();
        bytes.push(0);
        assert!(bincode::deserialize::<(u32, u32)>(&bytes).is_ok(), "old behaviour");
        assert!(decode::<(u32, u32)>(&bytes).is_err());
    }

    proptest::proptest! {
        // Untrusted bytes must never panic, and anything that does decode must
        // re-encode to exactly the same bytes (no second encoding of a value).
        #[test]
        fn arbitrary_bytes_never_panic_and_are_canonical(
            bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..2048)
        ) {
            if let Ok(b) = decode::<crate::Block>(&bytes) {
                proptest::prop_assert_eq!(bincode::serialize(&b).unwrap(), bytes.clone());
            }
            if let Ok(t) = decode::<crate::Transaction>(&bytes) {
                proptest::prop_assert_eq!(bincode::serialize(&t).unwrap(), bytes.clone());
            }
        }

        #[test]
        fn valid_value_plus_extra_byte_is_rejected(
            a in proptest::prelude::any::<u64>(),
            v in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64),
            extra in proptest::prelude::any::<u8>(),
        ) {
            let mut bytes = bincode::serialize(&(a, v.clone())).unwrap();
            proptest::prop_assert_eq!(decode::<(u64, Vec<u8>)>(&bytes).unwrap(), (a, v));
            bytes.push(extra);
            proptest::prop_assert!(decode::<(u64, Vec<u8>)>(&bytes).is_err());
        }
    }

    #[test]
    fn rejects_truncated_input() {
        let bytes = bincode::serialize(&(1u32, 2u32)).unwrap();
        assert!(decode::<(u32, u32)>(&bytes[..7]).is_err());
    }
}
