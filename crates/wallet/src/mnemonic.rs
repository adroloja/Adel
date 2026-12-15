//! BIP39-compatible 24-word mnemonic for Adel wallets.
//!
//! ## Design
//!
//! - 256 bits of OS entropy → 24 BIP39 English words
//! - The entropy is incorporated into the wallet encryption key alongside
//!   the user password (Argon2id), so both the mnemonic words AND the
//!   password are required to open the wallet file.
//! - `Mnemonic::generate()` uses OS entropy (getrandom).
//! - `Mnemonic::from_phrase()` parses and validates a 24-word phrase.
//! - `mnemonic.entropy()` returns the raw 32-byte entropy.
//!
//! ## Backup model
//!
//! | Component  | Stored where        | Needed to open wallet |
//! |------------|---------------------|-----------------------|
//! | wallet.dat | Disk / cloud backup | Yes (has encrypted SK)|
//! | 24 words   | Paper / safe        | Yes (half of enc key) |
//! | Password   | Memory / password mgr | Yes (other half)   |
//!
//! Losing ANY of these three means irrecoverable loss of funds.

use rand::{rngs::OsRng, RngCore};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MnemonicError {
    #[error("invalid mnemonic: {0}")]
    Invalid(String),
    #[error("wrong word count: expected 24, got {0}")]
    WrongWordCount(usize),
}

/// A 24-word BIP39 mnemonic backed by 256 bits of entropy.
pub struct Mnemonic {
    inner: bip39::Mnemonic,
}

impl Mnemonic {
    /// Generate a fresh mnemonic from 256 bits of OS entropy.
    ///
    /// 256 bits of entropy → 24 BIP39 words.
    pub fn generate() -> Self {
        let mut entropy = [0u8; 32];
        OsRng.fill_bytes(&mut entropy);
        let inner = bip39::Mnemonic::from_entropy(&entropy)
            .expect("32-byte entropy is valid for BIP39");
        Mnemonic { inner }
    }

    /// Rebuild a mnemonic from its 32 bytes of entropy.
    pub fn from_entropy(entropy: &[u8]) -> Result<Self, MnemonicError> {
        if entropy.len() != 32 {
            return Err(MnemonicError::Invalid("entropy must be 32 bytes".into()));
        }
        let inner = bip39::Mnemonic::from_entropy(entropy)
            .map_err(|e| MnemonicError::Invalid(e.to_string()))?;
        Ok(Mnemonic { inner })
    }

    /// Parse and validate a space-separated 24-word phrase.
    pub fn from_phrase(phrase: &str) -> Result<Self, MnemonicError> {
        let inner = bip39::Mnemonic::parse_normalized(phrase)
            .map_err(|e| MnemonicError::Invalid(e.to_string()))?;
        let word_count = inner.words().count();
        if word_count != 24 {
            return Err(MnemonicError::WrongWordCount(word_count));
        }
        Ok(Mnemonic { inner })
    }

    /// Return the human-readable mnemonic phrase (space-separated).
    pub fn to_phrase(&self) -> String {
        self.inner.to_string()
    }

    /// Return the raw 32-byte entropy encoded by this mnemonic.
    pub fn entropy(&self) -> [u8; 32] {
        let bytes = self.inner.to_entropy();
        let mut out = [0u8; 32];
        // BIP39 with 24 words always produces 32 bytes of entropy.
        assert_eq!(bytes.len(), 32, "BIP39 24-word entropy must be 32 bytes");
        out.copy_from_slice(&bytes);
        out
    }

    /// Derive a 32-byte key from the mnemonic entropy using BLAKE3-KDF.
    pub fn derive_key(&self, context: &str) -> [u8; 32] {
        blake3::derive_key(context, &self.entropy())
    }
}

impl std::fmt::Display for Mnemonic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_phrase())
    }
}

impl std::fmt::Debug for Mnemonic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mnemonic([REDACTED 24 words])")
    }
}
