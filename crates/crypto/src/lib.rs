//! `bgd-crypto` — Post-quantum cryptographic primitives for BITGOLD.
//!
//! ## Module overview
//!
//! | Module      | Algorithm           | Standard    | Purpose                   |
//! |-------------|---------------------|-------------|---------------------------|
//! | `hasher`    | BLAKE3              | —           | Hashing, Merkle trees      |
//! | `dilithium` | CRYSTALS-Dilithium3 | FIPS 204    | Digital signatures         |
//! | `kyber`     | ML-KEM-768          | FIPS 203    | Key encapsulation (P2P)    |
//! | `kdf`       | BLAKE3-KDF          | —           | Key derivation             |
//!
//! ## Size reference (bytes)
//!
//! | Type                  | Size     |
//! |-----------------------|----------|
//! | Dilithium3 public key | 1,952    |
//! | Dilithium3 secret key | 4,000    |
//! | Dilithium3 signature  | 3,293    |
//! | ML-KEM-768 public key | 1,184    |
//! | ML-KEM-768 secret key | 2,400    |
//! | ML-KEM-768 ciphertext | 1,088    |
//! | ML-KEM-768 shared secret | 32   |
//! | BLAKE3 digest         | 32       |
//! | Address (raw)         | 32       |

pub mod dilithium;
pub mod hasher;
pub mod kdf;
pub mod kyber;

// ── Primary re-exports ────────────────────────────────────────────────────────

// Dilithium3
pub use dilithium::{
    sign, verify,
    Address, AddressError,
    KeyPair, Signature,
    // Backward-compat aliases used by bgd-wallet
    DilithiumKeypair, DilithiumPublicKey, DilithiumSignature,
    PK_SIZE, SK_SIZE, SIG_SIZE,
};

// Kyber / ML-KEM-768
pub use kyber::{
    kem_decapsulate, kem_encapsulate, kem_keygen,
    Ciphertext, KyberPublicKey, KyberSecretKey, SharedSecret,
    KyberError,
};

// BLAKE3 hasher
pub use hasher::{hash, hash_block, merkle_root, TxHash};

// KDF
pub use kdf::{derive_key, derive_subkey};
