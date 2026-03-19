//! ML-KEM-768 (Kyber) key encapsulation mechanism.
//!
//! Implements **FIPS 203 (ML-KEM-768)**, NIST security level 3.
//! Used to establish shared secrets between BITGOLD nodes during the P2P
//! handshake, protecting against "Harvest-Now-Decrypt-Later" attacks.
//!
//! ## Size reference
//!
//! | Object        | Size     | Notes                               |
//! |---------------|----------|-------------------------------------|
//! | Public key    | 1,184 B  | Sent to the encapsulating party     |
//! | Secret key    | 2,400 B  | Kept by the key owner; zeroized     |
//! | Ciphertext    | 1,088 B  | Sent back to the key owner          |
//! | Shared secret |    32 B  | Derived by both sides; zeroized     |
//!
//! ## Protocol flow (Alice = initiator, Bob = responder)
//!
//! ```text
//! Bob   : (pk, sk) ← kem_keygen()
//! Bob   : send pk to Alice
//! Alice : (ct, ss_alice) ← kem_encapsulate(&pk)
//! Alice : send ct to Bob
//! Bob   : ss_bob ← kem_decapsulate(&ct, &sk)
//! Assert: ss_alice == ss_bob  (32-byte shared secret)
//! Both  : derive session key from shared secret via BLAKE3-KDF
//! ```

use pqcrypto_kyber::kyber768::{self, Ciphertext as PqCiphertext, PublicKey as PqPk, SecretKey as PqSk};
use pqcrypto_traits::kem::{Ciphertext as _, PublicKey as _, SecretKey as _, SharedSecret as _};
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;
use zeroize::Zeroize;

// ── Sizes ─────────────────────────────────────────────────────────────────────

/// ML-KEM-768 public key size in bytes.
pub const KEM_PK_SIZE: usize = 1_184;
/// ML-KEM-768 secret key size in bytes.
pub const KEM_SK_SIZE: usize = 2_400;
/// ML-KEM-768 ciphertext size in bytes.
pub const KEM_CT_SIZE: usize = 1_088;
/// ML-KEM-768 shared secret size in bytes.
pub const KEM_SS_SIZE: usize = 32;

// ── Error ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Error, PartialEq, Eq)]
pub enum KyberError {
    #[error("invalid public key: expected {KEM_PK_SIZE} bytes, got {got}")]
    InvalidPublicKey { got: usize },
    #[error("invalid secret key: expected {KEM_SK_SIZE} bytes, got {got}")]
    InvalidSecretKey { got: usize },
    #[error("invalid ciphertext: expected {KEM_CT_SIZE} bytes, got {got}")]
    InvalidCiphertext { got: usize },
    #[error("decapsulation failed")]
    DecapsulationFailed,
}

// ── KyberPublicKey ────────────────────────────────────────────────────────────

/// ML-KEM-768 public key (1,184 bytes).
///
/// Safe to transmit over the network. Handed to the other party so they can
/// encapsulate a shared secret toward us.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KyberPublicKey(pub Vec<u8>);

impl KyberPublicKey {
    /// Parse from raw bytes.
    pub fn from_bytes(b: &[u8]) -> Result<Self, KyberError> {
        if b.len() != KEM_PK_SIZE {
            return Err(KyberError::InvalidPublicKey { got: b.len() });
        }
        Ok(KyberPublicKey(b.to_vec()))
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

impl fmt::Debug for KyberPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KyberPublicKey({}B, 0x{}…)", self.0.len(), hex::encode(&self.0[..4]))
    }
}

// ── KyberSecretKey ────────────────────────────────────────────────────────────

/// ML-KEM-768 secret key (2,400 bytes). Zeroized on drop.
///
/// Must be kept secret. Used only for decapsulation.
pub struct KyberSecretKey(pub Vec<u8>);

impl KyberSecretKey {
    /// Parse from raw bytes.
    pub fn from_bytes(b: &[u8]) -> Result<Self, KyberError> {
        if b.len() != KEM_SK_SIZE {
            return Err(KyberError::InvalidSecretKey { got: b.len() });
        }
        Ok(KyberSecretKey(b.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for KyberSecretKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for KyberSecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KyberSecretKey([REDACTED {}B])", self.0.len())
    }
}

// ── Ciphertext ────────────────────────────────────────────────────────────────

/// ML-KEM-768 ciphertext (1,088 bytes).
///
/// Produced by [`kem_encapsulate`] and passed to the key owner for
/// decapsulation via [`kem_decapsulate`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ciphertext(pub Vec<u8>);

impl Ciphertext {
    pub fn from_bytes(b: &[u8]) -> Result<Self, KyberError> {
        if b.len() != KEM_CT_SIZE {
            return Err(KyberError::InvalidCiphertext { got: b.len() });
        }
        Ok(Ciphertext(b.to_vec()))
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

impl fmt::Debug for Ciphertext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ciphertext({}B)", self.0.len())
    }
}

// ── SharedSecret ─────────────────────────────────────────────────────────────

/// A 32-byte shared secret derived from KEM. Zeroized on drop.
///
/// After encapsulation/decapsulation, both parties feed this into a KDF
/// (e.g. BLAKE3) to produce session encryption keys.
pub struct SharedSecret(pub [u8; KEM_SS_SIZE]);

impl SharedSecret {
    pub fn as_bytes(&self) -> &[u8; KEM_SS_SIZE] {
        &self.0
    }

    /// Derive a named subkey from this shared secret using BLAKE3-KDF.
    ///
    /// Use different `context` strings for different key purposes:
    /// - `"BITGOLD p2p session encryption v1"`
    /// - `"BITGOLD p2p session mac v1"`
    pub fn derive_key(&self, context: &str) -> [u8; 32] {
        blake3::derive_key(context, &self.0)
    }
}

impl Drop for SharedSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SharedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SharedSecret([REDACTED 32B])")
    }
}

// ── Standalone API functions ──────────────────────────────────────────────────

/// Generate a fresh ML-KEM-768 keypair using OS entropy.
///
/// Returns `(public_key, secret_key)`.
///
/// # Example
/// ```rust,ignore
/// let (pk, sk) = kem_keygen();
/// // Share `pk` with the other party.
/// // Keep `sk` secret for decapsulation.
/// ```
pub fn kem_keygen() -> (KyberPublicKey, KyberSecretKey) {
    let (pk, sk) = kyber768::keypair();
    (
        KyberPublicKey(pk.as_bytes().to_vec()),
        KyberSecretKey(sk.as_bytes().to_vec()),
    )
}

/// Encapsulate a shared secret toward `pk`.
///
/// Generates a fresh random shared secret and encrypts it under `pk`.
/// Call this on the **initiator** side.
///
/// # Returns
/// `(ciphertext, shared_secret)` — send `ciphertext` to the key owner.
///
/// # Errors
/// Returns `KyberError::InvalidPublicKey` if `pk` has the wrong length.
///
/// # Example
/// ```rust,ignore
/// let (pk, sk) = kem_keygen();
/// let (ct, ss_sender) = kem_encapsulate(&pk)?;
/// // send ct to the key owner
/// ```
pub fn kem_encapsulate(pk: &KyberPublicKey) -> Result<(Ciphertext, SharedSecret), KyberError> {
    let pq_pk = PqPk::from_bytes(&pk.0)
        .map_err(|_| KyberError::InvalidPublicKey { got: pk.0.len() })?;

    let (ss, ct) = kyber768::encapsulate(&pq_pk);

    let mut ss_bytes = [0u8; KEM_SS_SIZE];
    ss_bytes.copy_from_slice(ss.as_bytes());

    Ok((
        Ciphertext(ct.as_bytes().to_vec()),
        SharedSecret(ss_bytes),
    ))
}

/// Decapsulate a ciphertext to recover the shared secret.
///
/// Call this on the **responder** side (the owner of `sk`).
///
/// # Returns
/// The 32-byte [`SharedSecret`] that the sender derived during encapsulation.
///
/// # Errors
/// Returns an error if `ct` or `sk` have wrong lengths or if decapsulation
/// fails internally.
///
/// # Example
/// ```rust,ignore
/// let ss_receiver = kem_decapsulate(&ct, &sk)?;
/// assert_eq!(ss_sender.as_bytes(), ss_receiver.as_bytes());
/// ```
pub fn kem_decapsulate(ct: &Ciphertext, sk: &KyberSecretKey) -> Result<SharedSecret, KyberError> {
    let pq_sk = PqSk::from_bytes(&sk.0)
        .map_err(|_| KyberError::InvalidSecretKey { got: sk.0.len() })?;
    let pq_ct = PqCiphertext::from_bytes(&ct.0)
        .map_err(|_| KyberError::InvalidCiphertext { got: ct.0.len() })?;

    let ss = kyber768::decapsulate(&pq_ct, &pq_sk);

    let mut out = [0u8; KEM_SS_SIZE];
    out.copy_from_slice(ss.as_bytes());
    Ok(SharedSecret(out))
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── Key sizes ─────────────────────────────────────────────────────────────

    #[test]
    fn kem_keygen_sizes() {
        let (pk, sk) = kem_keygen();
        assert_eq!(pk.0.len(), KEM_PK_SIZE, "public key must be {KEM_PK_SIZE} bytes");
        assert_eq!(sk.0.len(), KEM_SK_SIZE, "secret key must be {KEM_SK_SIZE} bytes");
    }

    #[test]
    fn kem_encapsulate_sizes() {
        let (pk, _sk) = kem_keygen();
        let (ct, ss) = kem_encapsulate(&pk).unwrap();
        assert_eq!(ct.0.len(), KEM_CT_SIZE,  "ciphertext must be {KEM_CT_SIZE} bytes");
        assert_eq!(ss.0.len(), KEM_SS_SIZE,  "shared secret must be {KEM_SS_SIZE} bytes");
    }

    // ── Correctness ───────────────────────────────────────────────────────────

    #[test]
    fn encapsulate_decapsulate_shared_secret_matches() {
        let (pk, sk) = kem_keygen();
        let (ct, ss_enc) = kem_encapsulate(&pk).unwrap();
        let ss_dec = kem_decapsulate(&ct, &sk).unwrap();
        assert_eq!(
            ss_enc.0, ss_dec.0,
            "sender and receiver must derive the same shared secret"
        );
    }

    #[test]
    fn different_encapsulations_produce_different_secrets() {
        let (pk, _sk) = kem_keygen();
        let (_ct1, ss1) = kem_encapsulate(&pk).unwrap();
        let (_ct2, ss2) = kem_encapsulate(&pk).unwrap();
        assert_ne!(ss1.0, ss2.0, "each encapsulation must use fresh randomness");
    }

    #[test]
    fn wrong_secret_key_yields_different_shared_secret() {
        let (pk1, sk1) = kem_keygen();
        let (_pk2, sk2) = kem_keygen();
        let (ct, ss_correct) = kem_encapsulate(&pk1).unwrap();

        // Decapsulate with wrong key — ML-KEM is designed so this produces a
        // different pseudo-random value (implicit rejection / implicit abort).
        let ss_wrong = kem_decapsulate(&ct, &sk2).unwrap();
        assert_ne!(
            ss_correct.0, ss_wrong.0,
            "wrong key must not produce the correct shared secret"
        );
    }

    #[test]
    fn shared_secret_not_all_zeros() {
        let (pk, sk) = kem_keygen();
        let (ct, ss) = kem_encapsulate(&pk).unwrap();
        assert_ne!(ss.0, [0u8; KEM_SS_SIZE]);
        let ss2 = kem_decapsulate(&ct, &sk).unwrap();
        assert_ne!(ss2.0, [0u8; KEM_SS_SIZE]);
    }

    // ── Errors ────────────────────────────────────────────────────────────────

    #[test]
    fn encapsulate_rejects_wrong_pk_size() {
        let bad_pk = KyberPublicKey(vec![0u8; 100]);
        let err = kem_encapsulate(&bad_pk).unwrap_err();
        assert!(matches!(err, KyberError::InvalidPublicKey { .. }));
    }

    #[test]
    fn decapsulate_rejects_wrong_ct_size() {
        let (_pk, sk) = kem_keygen();
        let bad_ct = Ciphertext(vec![0u8; 100]);
        let err = kem_decapsulate(&bad_ct, &sk).unwrap_err();
        assert!(matches!(err, KyberError::InvalidCiphertext { .. }));
    }

    #[test]
    fn decapsulate_rejects_wrong_sk_size() {
        let (pk, _sk) = kem_keygen();
        let (ct, _ss) = kem_encapsulate(&pk).unwrap();
        let bad_sk = KyberSecretKey(vec![0u8; 100]);
        let err = kem_decapsulate(&ct, &bad_sk).unwrap_err();
        assert!(matches!(err, KyberError::InvalidSecretKey { .. }));
    }

    // ── KDF integration ───────────────────────────────────────────────────────

    #[test]
    fn derive_key_from_shared_secret() {
        let (pk, sk) = kem_keygen();
        let (ct, ss_enc) = kem_encapsulate(&pk).unwrap();
        let ss_dec = kem_decapsulate(&ct, &sk).unwrap();

        let enc_key = ss_enc.derive_key("BITGOLD p2p session encryption v1");
        let dec_key = ss_dec.derive_key("BITGOLD p2p session encryption v1");
        assert_eq!(enc_key, dec_key, "both sides must derive the same session key");

        let mac_key = ss_enc.derive_key("BITGOLD p2p session mac v1");
        assert_ne!(enc_key, mac_key, "different contexts must produce different keys");
    }

    // ── from_bytes round-trips ─────────────────────────────────────────────────

    #[test]
    fn kyber_public_key_from_bytes_roundtrip() {
        let (pk, _) = kem_keygen();
        let pk2 = KyberPublicKey::from_bytes(pk.as_bytes()).unwrap();
        assert_eq!(pk.0, pk2.0);
    }

    #[test]
    fn ciphertext_from_bytes_roundtrip() {
        let (pk, _sk) = kem_keygen();
        let (ct, _) = kem_encapsulate(&pk).unwrap();
        let ct2 = Ciphertext::from_bytes(ct.as_bytes()).unwrap();
        assert_eq!(ct.0, ct2.0);
    }
}
