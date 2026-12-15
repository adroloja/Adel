//! ML-DSA-65 (FIPS 204, formerly CRYSTALS-Dilithium3) post-quantum signatures.
//!
//! Implements **FIPS 204 (ML-DSA-65)**, NIST security level 3.
//!
//! ## Size reference
//!
//! | Object      | Size      | Notes                                  |
//! |-------------|-----------|----------------------------------------|
//! | Public key  | 1,952 B   | Needed to verify signatures            |
//! | Secret key  | 4,032 B   | Zeroized on drop                       |
//! | Signature   | 3,309 B   | ~50× larger than Ed25519 (64 B)        |
//! | Address     |    32 B   | BLAKE3(public_key); base58check-encoded|
//!
//! ## Security
//!
//! Dilithium3 offers ≥ 128 bits of post-quantum security (equivalent to
//! AES-192 classical security). The scheme is based on the hardness of the
//! Module Learning With Errors (MLWE) problem.
//!
//! ## API layers
//!
//! **Primary (functional style):**
//! ```rust,ignore
//! let kp  = KeyPair::generate();
//! let sig = sign(message, &kp.secret_key);
//! let ok  = verify(message, &sig, &kp.public_key);
//! ```
//!
//! **Backward-compat aliases** (used by `adel-wallet`):
//! `DilithiumKeypair`, `DilithiumPublicKey`, `DilithiumSignature`

use fips204::ml_dsa_65::{self, PrivateKey, PublicKey};
use fips204::traits::{KeyGen, SerDes, Signer, Verifier};
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;
use zeroize::Zeroize;

/// FIPS 204 context string. Fixed so signatures made for Adel cannot be
/// replayed in any other protocol that uses ML-DSA-65 with another context.
const SIG_CONTEXT: &[u8] = b"adel-tx-v1";

// ── Sizes ─────────────────────────────────────────────────────────────────────

/// Dilithium3 public key size in bytes.
pub const PK_SIZE: usize = 1_952;
/// Dilithium3 secret key size in bytes.
pub const SK_SIZE: usize = 4_032;
/// Dilithium3 detached signature size in bytes.
pub const SIG_SIZE: usize = 3_309;
/// Address size in bytes (full BLAKE3 digest of the public key).
pub const ADDR_SIZE: usize = 32;
/// Base58Check version byte identifying an Adel address.
const ADDR_VERSION: u8 = 0x42; // 'B'
/// Checksum appended to base58check-encoded addresses (bytes).
const CHECKSUM_LEN: usize = 4;

// ── Error ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DilithiumError {
    #[error("signature verification failed")]
    VerificationFailed,
    #[error("invalid public key: expected {PK_SIZE} bytes, got {got}")]
    InvalidPublicKey { got: usize },
    #[error("invalid secret key: expected {SK_SIZE} bytes, got {got}")]
    InvalidSecretKey { got: usize },
    #[error("invalid signature: expected {SIG_SIZE} bytes, got {got}")]
    InvalidSignature { got: usize },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AddressError {
    #[error("base58 decode error: {0}")]
    Base58(String),
    #[error("invalid length: expected {expected} bytes, got {got}")]
    InvalidLength { expected: usize, got: usize },
    #[error("invalid version byte: expected {ADDR_VERSION:#04x}, got {got:#04x}")]
    InvalidVersion { got: u8 },
    #[error("checksum mismatch")]
    ChecksumMismatch,
}

// ── Signature newtype ─────────────────────────────────────────────────────────

/// A detached Dilithium3 signature (3,309 bytes).
///
/// Produced by [`sign`] and verified by [`verify`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature(pub Vec<u8>);

impl Signature {
    /// Parse from raw bytes. Returns an error if the length is wrong.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DilithiumError> {
        if bytes.len() != SIG_SIZE {
            return Err(DilithiumError::InvalidSignature { got: bytes.len() });
        }
        Ok(Signature(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signature({}B, 0x{}…)", self.0.len(), hex::encode(&self.0[..4]))
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{}", hex::encode(&self.0))
    }
}

// ── KeyPair ───────────────────────────────────────────────────────────────────

/// A Dilithium3 keypair with the public and secret key as raw byte vectors.
///
/// The secret key is **zeroized** (overwritten with zeros) when the struct is
/// dropped, preventing it from lingering in heap memory.
///
/// ## Sizes
/// - `public_key`: 1,952 bytes
/// - `secret_key`: 4,032 bytes (sensitive — never clone casually)
pub struct KeyPair {
    /// Dilithium3 public key (1,952 bytes).
    pub public_key: Vec<u8>,
    /// Dilithium3 secret key (4,032 bytes). Zeroized on drop.
    pub secret_key: Vec<u8>,
}

impl KeyPair {
    /// Generate a fresh keypair using OS entropy (via the platform CSPRNG).
    pub fn generate() -> KeyPair {
        let (pk, sk) = ml_dsa_65::KG::try_keygen().expect("OS RNG unavailable");
        KeyPair {
            public_key: pk.into_bytes().to_vec(),
            secret_key: sk.into_bytes().to_vec(),
        }
    }

    /// Deterministic keypair from a 32-byte seed (FIPS 204 `KeyGen_internal`).
    ///
    /// The same seed always gives the same keys, so a wallet can be restored
    /// from its recovery words alone.
    pub fn from_seed(seed: &[u8; 32]) -> KeyPair {
        let (pk, sk) = ml_dsa_65::KG::keygen_from_seed(seed);
        KeyPair {
            public_key: pk.into_bytes().to_vec(),
            secret_key: sk.into_bytes().to_vec(),
        }
    }

    /// Reconstruct a keypair from pre-existing byte slices.
    pub fn from_bytes(pk: &[u8], sk: &[u8]) -> Result<Self, DilithiumError> {
        if pk.len() != PK_SIZE {
            return Err(DilithiumError::InvalidPublicKey { got: pk.len() });
        }
        if sk.len() != SK_SIZE {
            return Err(DilithiumError::InvalidSecretKey { got: sk.len() });
        }
        Ok(KeyPair { public_key: pk.to_vec(), secret_key: sk.to_vec() })
    }

    /// Sign a message with this keypair's secret key.
    pub fn sign(&self, message: &[u8]) -> Signature {
        sign(message, &self.secret_key)
    }

    /// Derive the canonical Adel [`Address`] from this keypair's public key.
    pub fn address(&self) -> Address {
        Address::from_pubkey(&self.public_key)
    }

    /// Return a [`DilithiumPublicKey`] view (backward-compat).
    pub fn as_public_key(&self) -> DilithiumPublicKey {
        DilithiumPublicKey(self.public_key.clone())
    }
}

impl Drop for KeyPair {
    fn drop(&mut self) {
        self.secret_key.zeroize();
    }
}

impl fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "KeyPair {{ public_key: {}B, secret_key: [REDACTED {}B] }}",
            self.public_key.len(),
            self.secret_key.len(),
        )
    }
}

// ── Standalone sign / verify ──────────────────────────────────────────────────

/// Sign `message` with a raw Dilithium3 secret key.
///
/// # Panics
/// Panics if `secret_key.len() != SK_SIZE` (programming error).
///
/// # Example
/// ```rust,ignore
/// let kp  = KeyPair::generate();
/// let sig = sign(b"hello", &kp.secret_key);
/// assert!(verify(b"hello", &sig, &kp.public_key));
/// ```
pub fn sign(message: &[u8], secret_key: &[u8]) -> Signature {
    assert_eq!(
        secret_key.len(),
        SK_SIZE,
        "sign: secret_key must be {SK_SIZE} bytes, got {}",
        secret_key.len()
    );
    let sk_bytes: [u8; SK_SIZE] = secret_key.try_into().expect("length is validated above");
    let sk = PrivateKey::try_from_bytes(sk_bytes).expect("malformed secret key");
    // FIPS 204 deterministic variant (rnd = 0^32): the same message and key give
    // the same signature, as with the previous Dilithium3 crate.
    let sig = sk
        .try_sign_with_seed(&[0u8; 32], message, SIG_CONTEXT)
        .expect("context is within the 255-byte limit");
    Signature(sig.to_vec())
}

/// Verify a Dilithium3 signature.
///
/// Returns `true` if and only if `signature` is a valid Dilithium3 signature
/// of `message` under `public_key`.
///
/// Returns `false` for any of:
/// - Wrong key or signature bytes
/// - Tampered message
/// - Signature produced by a different keypair
///
/// # Example
/// ```rust,ignore
/// let kp  = KeyPair::generate();
/// let sig = sign(b"hello", &kp.secret_key);
/// assert!( verify(b"hello",  &sig, &kp.public_key));
/// assert!(!verify(b"world",  &sig, &kp.public_key));
/// ```
pub fn verify(message: &[u8], signature: &Signature, public_key: &[u8]) -> bool {
    if public_key.len() != PK_SIZE || signature.0.len() != SIG_SIZE {
        return false;
    }
    let (Ok(pk_bytes), Ok(sig_bytes)) = (
        <[u8; PK_SIZE]>::try_from(public_key),
        <[u8; SIG_SIZE]>::try_from(signature.0.as_slice()),
    ) else {
        return false;
    };
    let Ok(pk) = PublicKey::try_from_bytes(pk_bytes) else {
        return false;
    };
    pk.verify(message, &sig_bytes, SIG_CONTEXT)
}

// ── Address ───────────────────────────────────────────────────────────────────

/// A 32-byte Adel address derived as `BLAKE3(dilithium3_public_key)`.
///
/// ## On-wire vs. display
///
/// On the wire and in storage, addresses are 32 raw bytes. For human display
/// they are encoded as **base58check** with a 1-byte version prefix (0x42)
/// and a 4-byte BLAKE3-based checksum:
///
/// ```text
/// payload  = 0x42 || blake3(pk)          // 33 bytes
/// checksum = blake3(blake3(payload))[0..4] // 4 bytes
/// encoded  = bs58::encode(payload || checksum)  // ~45 chars
/// ```
///
/// ## Quantum resistance
/// The BLAKE3 preimage of an address is the public key (1,952 bytes). An
/// attacker would need to invert BLAKE3 AND forge a Dilithium3 signature —
/// two computationally independent hard problems.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Address(pub [u8; ADDR_SIZE]);

impl Address {
    /// Derive an address from any public key bytes.
    /// Typically `pk` is a 1,952-byte Dilithium3 public key.
    pub fn from_pubkey(pk: &[u8]) -> Self {
        let digest = blake3::hash(pk);
        let mut addr = [0u8; ADDR_SIZE];
        addr.copy_from_slice(digest.as_bytes());
        Address(addr)
    }

    /// Return the raw 32-byte address.
    pub fn as_bytes(&self) -> &[u8; ADDR_SIZE] {
        &self.0
    }

    // ── Base58Check encoding ──────────────────────────────────────────────────

    /// Encode the address as a base58check string.
    ///
    /// Format: `bs58(version(1) || hash(32) || checksum(4))` → ~46 chars
    pub fn to_base58check(&self) -> String {
        let payload = Self::build_payload(&self.0);
        bs58::encode(&payload).into_string()
    }

    /// Decode and validate a base58check address string.
    pub fn from_base58check(s: &str) -> Result<Self, AddressError> {
        let decoded = bs58::decode(s)
            .into_vec()
            .map_err(|e| AddressError::Base58(e.to_string()))?;

        // version(1) + hash(32) + checksum(4) = 37 bytes
        let expected_len = 1 + ADDR_SIZE + CHECKSUM_LEN;
        if decoded.len() != expected_len {
            return Err(AddressError::InvalidLength {
                expected: expected_len,
                got: decoded.len(),
            });
        }

        // Check version byte
        if decoded[0] != ADDR_VERSION {
            return Err(AddressError::InvalidVersion { got: decoded[0] });
        }

        // Verify checksum
        let payload = &decoded[..1 + ADDR_SIZE]; // version + hash
        let checksum = &decoded[1 + ADDR_SIZE..];
        let expected_checksum = Self::compute_checksum(payload);
        if checksum != expected_checksum {
            return Err(AddressError::ChecksumMismatch);
        }

        let mut hash = [0u8; ADDR_SIZE];
        hash.copy_from_slice(&decoded[1..1 + ADDR_SIZE]);
        Ok(Address(hash))
    }

    // ── Hex helpers ───────────────────────────────────────────────────────────

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn from_hex(s: &str) -> Result<Self, hex::FromHexError> {
        let bytes = hex::decode(s)?;
        let mut arr = [0u8; ADDR_SIZE];
        if bytes.len() != ADDR_SIZE {
            return Err(hex::FromHexError::InvalidStringLength);
        }
        arr.copy_from_slice(&bytes);
        Ok(Address(arr))
    }

    // ── Internal helpers ──────────────────────────────────────────────────────

    fn build_payload(hash: &[u8; ADDR_SIZE]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(1 + ADDR_SIZE + CHECKSUM_LEN);
        payload.push(ADDR_VERSION);
        payload.extend_from_slice(hash);
        let checksum = Self::compute_checksum(&payload);
        payload.extend_from_slice(&checksum);
        payload
    }

    fn compute_checksum(data: &[u8]) -> [u8; CHECKSUM_LEN] {
        // checksum = BLAKE3(BLAKE3(data))[0..4]
        let first  = blake3::hash(data);
        let second = blake3::hash(first.as_bytes());
        let mut out = [0u8; CHECKSUM_LEN];
        out.copy_from_slice(&second.as_bytes()[..CHECKSUM_LEN]);
        out
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({})", self.to_base58check())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_base58check())
    }
}

// ── Backward-compat aliases ───────────────────────────────────────────────────
//
// `adel-wallet` and `adel-consensus` import these names. They wrap the primary
// types so existing code continues to compile without modification.

/// Backward-compatible alias: `DilithiumKeypair = KeyPair`.
pub type DilithiumKeypair = KeyPair;

/// A Dilithium3 public key as a newtype wrapping `Vec<u8>`.
/// Kept for code that calls `.address_hash()` → 20-byte truncated hash.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DilithiumPublicKey(pub Vec<u8>);

impl DilithiumPublicKey {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DilithiumError> {
        if bytes.len() != PK_SIZE {
            return Err(DilithiumError::InvalidPublicKey { got: bytes.len() });
        }
        Ok(DilithiumPublicKey(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// 20-byte address hash (truncated BLAKE3) — used in on-chain UTXO storage.
    pub fn address_hash(&self) -> [u8; 20] {
        let h = blake3::hash(&self.0);
        let mut out = [0u8; 20];
        out.copy_from_slice(&h.as_bytes()[..20]);
        out
    }

    /// Full 32-byte [`Address`] derived from this public key.
    pub fn to_address(&self) -> Address {
        Address::from_pubkey(&self.0)
    }
}

impl fmt::Debug for DilithiumPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DilithiumPublicKey({}B)", self.0.len())
    }
}

/// Backward-compatible alias: `DilithiumSignature = Signature`.
pub type DilithiumSignature = Signature;

/// Helper: verify using the `DilithiumPublicKey` wrapper type.
pub fn verify_with_key(
    message: &[u8],
    signature: &Signature,
    public_key: &DilithiumPublicKey,
) -> bool {
    verify(message, signature, &public_key.0)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── KeyPair ───────────────────────────────────────────────────────────────

    #[test]
    fn keypair_key_sizes() {
        let kp = KeyPair::generate();
        assert_eq!(kp.public_key.len(), PK_SIZE,  "public key must be {PK_SIZE} bytes");
        assert_eq!(kp.secret_key.len(), SK_SIZE, "secret key must be {SK_SIZE} bytes");
    }

    #[test]
    fn keypair_from_bytes_roundtrip() {
        let kp = KeyPair::generate();
        let kp2 = KeyPair::from_bytes(&kp.public_key, &kp.secret_key).unwrap();
        assert_eq!(kp.public_key, kp2.public_key);
    }

    #[test]
    fn keypair_from_bytes_rejects_wrong_pk_size() {
        let err = KeyPair::from_bytes(&[0u8; 10], &[0u8; SK_SIZE]).unwrap_err();
        assert!(matches!(err, DilithiumError::InvalidPublicKey { .. }));
    }

    #[test]
    fn keypair_from_bytes_rejects_wrong_sk_size() {
        let err = KeyPair::from_bytes(&[0u8; PK_SIZE], &[0u8; 10]).unwrap_err();
        assert!(matches!(err, DilithiumError::InvalidSecretKey { .. }));
    }

    // ── sign / verify ─────────────────────────────────────────────────────────

    #[test]
    fn sign_produces_correct_size() {
        let kp  = KeyPair::generate();
        let sig = sign(b"adel test message", &kp.secret_key);
        assert_eq!(sig.0.len(), SIG_SIZE, "signature must be {SIG_SIZE} bytes");
    }

    #[test]
    fn sign_verify_roundtrip() {
        let kp  = KeyPair::generate();
        let msg = b"ADEL post-quantum transaction";
        let sig = sign(msg, &kp.secret_key);
        assert!(verify(msg, &sig, &kp.public_key));
    }

    #[test]
    fn verify_rejects_tampered_message() {
        let kp  = KeyPair::generate();
        let sig = sign(b"correct", &kp.secret_key);
        assert!(!verify(b"tampered", &sig, &kp.public_key));
    }

    #[test]
    fn verify_rejects_wrong_public_key() {
        let kp1 = KeyPair::generate();
        let kp2 = KeyPair::generate();
        let sig = sign(b"hello", &kp1.secret_key);
        assert!(!verify(b"hello", &sig, &kp2.public_key));
    }

    #[test]
    fn verify_rejects_truncated_signature() {
        let kp  = KeyPair::generate();
        let mut sig = sign(b"hi", &kp.secret_key);
        sig.0.truncate(100);
        assert!(!verify(b"hi", &sig, &kp.public_key));
    }

    #[test]
    fn verify_rejects_flipped_bit() {
        let kp  = KeyPair::generate();
        let msg = b"flip test";
        let mut sig = sign(msg, &kp.secret_key);
        sig.0[0] ^= 0x01;
        assert!(!verify(msg, &sig, &kp.public_key));
    }

    #[test]
    fn keypair_sign_method_matches_standalone() {
        let kp   = KeyPair::generate();
        let msg  = b"consistency check";
        let sig1 = kp.sign(msg);
        let sig2 = sign(msg, &kp.secret_key);
        assert_eq!(sig1.0, sig2.0);
    }

    #[test]
    fn two_signatures_of_same_message_are_deterministic() {
        // Signing uses the FIPS 204 deterministic variant
        let kp   = KeyPair::generate();
        let msg  = b"determinism test";
        let sig1 = sign(msg, &kp.secret_key);
        let sig2 = sign(msg, &kp.secret_key);
        assert_eq!(sig1.0, sig2.0, "signing must be deterministic");
    }

    // ── Address ───────────────────────────────────────────────────────────────

    #[test]
    fn address_from_pubkey_is_32_bytes() {
        let kp   = KeyPair::generate();
        let addr = Address::from_pubkey(&kp.public_key);
        assert_eq!(addr.0.len(), ADDR_SIZE);
    }

    #[test]
    fn address_base58check_roundtrip() {
        let kp      = KeyPair::generate();
        let addr    = Address::from_pubkey(&kp.public_key);
        let encoded = addr.to_base58check();
        let decoded = Address::from_base58check(&encoded).unwrap();
        assert_eq!(addr, decoded);
    }

    #[test]
    fn address_base58check_is_human_readable() {
        let kp      = KeyPair::generate();
        let addr    = Address::from_pubkey(&kp.public_key);
        let encoded = addr.to_base58check();
        // Base58 uses no ambiguous characters (0, O, I, l)
        assert!(!encoded.contains('0'));
        assert!(!encoded.contains('O'));
        assert!(!encoded.contains('I'));
        assert!(!encoded.contains('l'));
        // Typical length range for 37 bytes base58-encoded
        assert!(encoded.len() >= 44 && encoded.len() <= 52, "len={}", encoded.len());
    }

    #[test]
    fn address_rejects_tampered_checksum() {
        let kp      = KeyPair::generate();
        let addr    = Address::from_pubkey(&kp.public_key);
        let mut enc = addr.to_base58check().into_bytes();
        // Flip the last character
        let last = enc.len() - 1;
        enc[last] ^= 1;
        let s = String::from_utf8(enc).unwrap();
        let result = Address::from_base58check(&s);
        assert!(
            result.is_err(),
            "tampered base58check should be rejected"
        );
    }

    #[test]
    fn different_pubkeys_different_addresses() {
        let kp1 = KeyPair::generate();
        let kp2 = KeyPair::generate();
        assert_ne!(
            Address::from_pubkey(&kp1.public_key),
            Address::from_pubkey(&kp2.public_key)
        );
    }

    #[test]
    fn address_hex_roundtrip() {
        let kp   = KeyPair::generate();
        let addr = Address::from_pubkey(&kp.public_key);
        let hex  = addr.to_hex();
        assert_eq!(addr, Address::from_hex(&hex).unwrap());
    }

    #[test]
    fn keypair_address_method() {
        let kp    = KeyPair::generate();
        let addr1 = kp.address();
        let addr2 = Address::from_pubkey(&kp.public_key);
        assert_eq!(addr1, addr2);
    }

    // ── DilithiumPublicKey backward-compat ────────────────────────────────────

    #[test]
    fn dilithium_public_key_address_hash_20_bytes() {
        let kp = KeyPair::generate();
        let pk = DilithiumPublicKey(kp.public_key.clone());
        let h  = pk.address_hash();
        assert_eq!(h.len(), 20);
        // Must be prefix of the full 32-byte address
        assert_eq!(&h, &kp.address().0[..20]);
    }

    #[test]
    fn dilithium_public_key_to_address_matches() {
        let kp  = KeyPair::generate();
        let pk  = DilithiumPublicKey(kp.public_key.clone());
        assert_eq!(pk.to_address(), kp.address());
    }
}
