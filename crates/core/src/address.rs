use bech32::{Bech32m, Hrp};
use serde::{Deserialize, Serialize};

use crate::{
    error::{AdelError, AdelResult},
    hash::Hash256,
    params::{
        ADDR_HRP_MAINNET, ADDR_HRP_TESTNET, ADDR_VERSION_MAINNET,
        ADDR_VERSION_TESTNET, CHECKSUM_SIZE,
    },
};

/// A 25-byte canonical address (1 version + 20 hash + 4 checksum).
///
/// Wire format: `version_byte || hash[20] || checksum[4]`
/// Human format: Bech32m with HRP "adel" (mainnet) or "tadel" (testnet)
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Address {
    /// 0x00 = mainnet, 0x6F = testnet
    pub version: u8,
    /// BLAKE3(dilithium3_pubkey)[0..20]
    pub hash: [u8; 20],
    /// double-BLAKE3(version || hash)[0..4]
    pub checksum: [u8; CHECKSUM_SIZE],
}

impl Address {
    /// The canonical burn address (all-zero hash, mainnet).
    pub const BURN: Self = Address {
        version: ADDR_VERSION_MAINNET,
        hash: [0u8; 20],
        checksum: [0u8; 4], // computed lazily in burn_address()
    };

    /// Derive a mainnet address from a raw 1,952-byte Dilithium3 public key.
    pub fn from_pubkey(pubkey_bytes: &[u8]) -> Self {
        Self::from_pubkey_versioned(pubkey_bytes, ADDR_VERSION_MAINNET)
    }

    /// Derive a testnet address from a raw Dilithium3 public key.
    pub fn from_pubkey_testnet(pubkey_bytes: &[u8]) -> Self {
        Self::from_pubkey_versioned(pubkey_bytes, ADDR_VERSION_TESTNET)
    }

    fn from_pubkey_versioned(pubkey_bytes: &[u8], version: u8) -> Self {
        // 1. Hash the full public key
        let pk_hash = Hash256::digest(pubkey_bytes);

        // 2. Take first 20 bytes
        let mut hash = [0u8; 20];
        hash.copy_from_slice(&pk_hash.0[..20]);

        // 3. Compute double-BLAKE3 checksum over (version || hash)
        let mut payload = [0u8; 21];
        payload[0] = version;
        payload[1..].copy_from_slice(&hash);
        let double = Hash256::double_digest(&payload);

        let mut checksum = [0u8; CHECKSUM_SIZE];
        checksum.copy_from_slice(&double.0[..CHECKSUM_SIZE]);

        Address { version, hash, checksum }
    }

    /// Return the canonical burn address with correct checksum.
    pub fn burn_address() -> Self {
        Self::from_pubkey_versioned(&[0u8; 1_952], ADDR_VERSION_MAINNET)
    }

    /// Encode to Bech32m string.
    pub fn to_bech32(&self) -> String {
        let hrp_str = if self.version == ADDR_VERSION_MAINNET {
            ADDR_HRP_MAINNET
        } else {
            ADDR_HRP_TESTNET
        };
        let hrp = Hrp::parse(hrp_str).expect("static HRP is valid");

        // payload = version || hash || checksum  (25 bytes)
        let mut payload = Vec::with_capacity(25);
        payload.push(self.version);
        payload.extend_from_slice(&self.hash);
        payload.extend_from_slice(&self.checksum);

        bech32::encode::<Bech32m>(hrp, &payload).expect("encoding cannot fail")
    }

    /// Decode from a Bech32m string.
    pub fn from_bech32(s: &str) -> AdelResult<Self> {
        let (hrp, data) =
            bech32::decode(s).map_err(|e| AdelError::InvalidAddress(e.to_string()))?;

        let hrp_str = hrp.as_str();
        let version = match hrp_str {
            ADDR_HRP_MAINNET => ADDR_VERSION_MAINNET,
            ADDR_HRP_TESTNET => ADDR_VERSION_TESTNET,
            other => {
                return Err(AdelError::InvalidAddress(format!(
                    "unknown HRP: {other}"
                )))
            }
        };

        if data.len() != 25 {
            return Err(AdelError::InvalidAddress(format!(
                "expected 25 bytes, got {}",
                data.len()
            )));
        }

        let decoded_version = data[0];
        if decoded_version != version {
            return Err(AdelError::UnknownAddressVersion(decoded_version));
        }

        let mut hash = [0u8; 20];
        hash.copy_from_slice(&data[1..21]);

        let mut checksum = [0u8; CHECKSUM_SIZE];
        checksum.copy_from_slice(&data[21..25]);

        // Verify checksum
        let mut payload = [0u8; 21];
        payload[0] = version;
        payload[1..].copy_from_slice(&hash);
        let expected = Hash256::double_digest(&payload);

        if checksum != expected.0[..CHECKSUM_SIZE] {
            return Err(AdelError::AddressChecksumMismatch);
        }

        Ok(Address { version, hash, checksum })
    }

    /// Serialize to 25-byte wire format.
    pub fn to_bytes(&self) -> [u8; 25] {
        let mut out = [0u8; 25];
        out[0] = self.version;
        out[1..21].copy_from_slice(&self.hash);
        out[21..25].copy_from_slice(&self.checksum);
        out
    }

    /// Deserialize from 25-byte wire format.
    pub fn from_bytes(bytes: &[u8; 25]) -> AdelResult<Self> {
        let version = bytes[0];
        if version != ADDR_VERSION_MAINNET && version != ADDR_VERSION_TESTNET {
            return Err(AdelError::UnknownAddressVersion(version));
        }
        let mut hash = [0u8; 20];
        hash.copy_from_slice(&bytes[1..21]);
        let mut checksum = [0u8; CHECKSUM_SIZE];
        checksum.copy_from_slice(&bytes[21..25]);
        Ok(Address { version, hash, checksum })
    }

    pub fn is_mainnet(&self) -> bool {
        self.version == ADDR_VERSION_MAINNET
    }

    pub fn is_burn(&self) -> bool {
        self.hash == [0u8; 20]
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_bech32())
    }
}

impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Address({})", self.to_bech32())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_roundtrip() {
        let fake_pk = vec![0xAB; 1_952];
        let addr = Address::from_pubkey(&fake_pk);
        let bech = addr.to_bech32();
        assert!(bech.starts_with("adel1"));
        let decoded = Address::from_bech32(&bech).unwrap();
        assert_eq!(addr, decoded);
    }

    #[test]
    fn different_keys_different_addresses() {
        let pk1 = vec![0x01; 1_952];
        let pk2 = vec![0x02; 1_952];
        assert_ne!(Address::from_pubkey(&pk1), Address::from_pubkey(&pk2));
    }

    #[test]
    fn testnet_address_prefix() {
        let fake_pk = vec![0x01; 1_952];
        let addr = Address::from_pubkey_testnet(&fake_pk);
        assert!(addr.to_bech32().starts_with("tadel1"));
    }

    #[test]
    fn wire_roundtrip() {
        let fake_pk = vec![0xCC; 1_952];
        let addr = Address::from_pubkey(&fake_pk);
        let bytes = addr.to_bytes();
        assert_eq!(addr, Address::from_bytes(&bytes).unwrap());
    }
}
