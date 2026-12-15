//! Seed-based wallet: every key is derived from the 24 recovery words.
//!
//! Unlike [`crate::Keystore`] (random keys, words are only an extra encryption
//! factor), a seed wallet is fully restorable from the words alone.
//!
//! * Key `n` = ML-DSA-65 key generated from `BLAKE3-KDF("adel wallet key v1 / n", entropy)`.
//! * [`SeedFile`] stores the entropy encrypted with the user's password
//!   (Argon2id + AES-256-GCM), so the app can unlock with the password only.

use std::path::Path;

use aes_gcm::{aead::{Aead, KeyInit}, Aes256Gcm, Key, Nonce};
use adel_core::Address;
use adel_crypto::KeyPair;
use argon2::{Argon2, Params};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroize;

use crate::mnemonic::Mnemonic;

#[derive(Debug, Error)]
pub enum SeedError {
    #[error("wrong password or corrupted wallet file")]
    BadPassword,
    #[error("unsupported wallet file version {0}")]
    Version(u32),
    #[error("password must have at least 8 characters")]
    WeakPassword,
    #[error("io: {0}")]
    Io(String),
    #[error("invalid wallet file: {0}")]
    Format(String),
}

/// Key `index` of the wallet, derived deterministically from the recovery words.
pub fn derive_keypair(mnemonic: &Mnemonic, index: u32) -> KeyPair {
    let mut seed = mnemonic.derive_key(&format!("adel wallet key v1 / {index}"));
    let kp = KeyPair::from_seed(&seed);
    seed.zeroize();
    kp
}

/// Address of key `index`; `testnet` selects the `tadel` prefix.
pub fn derive_address(mnemonic: &Mnemonic, index: u32, testnet: bool) -> Address {
    let kp = derive_keypair(mnemonic, index);
    if testnet { Address::from_pubkey_testnet(&kp.public_key) } else { Address::from_pubkey(&kp.public_key) }
}

#[derive(Serialize, Deserialize)]
struct SeedFile {
    version: u32,
    salt: String,
    nonce: String,
    /// AES-256-GCM(entropy 32 B) with the Argon2id-stretched password.
    data: String,
}

const KDF_MEM_KIB: u32 = 64 * 1024;

fn stretch(password: &str, salt: &[u8]) -> Result<[u8; 32], SeedError> {
    let params = Params::new(KDF_MEM_KIB, 3, 4, Some(32)).map_err(|e| SeedError::Format(e.to_string()))?;
    let mut key = [0u8; 32];
    Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| SeedError::Format(e.to_string()))?;
    Ok(key)
}

/// Encrypt the wallet's recovery words with `password` and write them to `path`.
pub fn save(path: &Path, mnemonic: &Mnemonic, password: &str) -> Result<(), SeedError> {
    if password.chars().count() < 8 {
        return Err(SeedError::WeakPassword);
    }
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let mut key = stretch(password, &salt)?;
    let mut entropy = mnemonic.entropy();
    let ct = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key))
        .encrypt(Nonce::from_slice(&nonce), entropy.as_ref())
        .map_err(|_| SeedError::BadPassword)?;
    key.zeroize();
    entropy.zeroize();
    let file = SeedFile { version: 1, salt: hex::encode(salt), nonce: hex::encode(nonce), data: hex::encode(ct) };
    let json = serde_json::to_vec_pretty(&file).map_err(|e| SeedError::Format(e.to_string()))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| SeedError::Io(e.to_string()))?;
    }
    // Write beside the target and rename, so a crash never leaves a half file.
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json).map_err(|e| SeedError::Io(e.to_string()))?;
    std::fs::rename(&tmp, path).map_err(|e| SeedError::Io(e.to_string()))?;
    Ok(())
}

/// Decrypt the recovery words stored at `path`.
pub fn load(path: &Path, password: &str) -> Result<Mnemonic, SeedError> {
    let raw = std::fs::read(path).map_err(|e| SeedError::Io(e.to_string()))?;
    let file: SeedFile = serde_json::from_slice(&raw).map_err(|e| SeedError::Format(e.to_string()))?;
    if file.version != 1 {
        return Err(SeedError::Version(file.version));
    }
    let h = |s: &str| hex::decode(s).map_err(|e| SeedError::Format(e.to_string()));
    let (salt, nonce, data) = (h(&file.salt)?, h(&file.nonce)?, h(&file.data)?);
    if nonce.len() != 12 {
        return Err(SeedError::Format("bad nonce".into()));
    }
    let mut key = stretch(password, &salt)?;
    let plain = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key))
        .decrypt(Nonce::from_slice(&nonce), data.as_ref())
        .map_err(|_| SeedError::BadPassword);
    key.zeroize();
    let mut plain = plain?;
    let m = Mnemonic::from_entropy(&plain).map_err(|e| SeedError::Format(e.to_string()));
    plain.zeroize();
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_words_same_keys_and_address() {
        let m = Mnemonic::generate();
        let again = Mnemonic::from_phrase(&m.to_phrase()).unwrap();
        assert_eq!(derive_keypair(&m, 0).public_key, derive_keypair(&again, 0).public_key);
        assert_eq!(derive_address(&m, 0, true), derive_address(&again, 0, true));
        assert_ne!(derive_keypair(&m, 0).public_key, derive_keypair(&m, 1).public_key);
        assert!(derive_address(&m, 0, true).to_bech32().starts_with("tadel1"));
    }

    #[test]
    fn derived_key_signs_and_verifies() {
        let m = Mnemonic::generate();
        let kp = derive_keypair(&m, 0);
        let sig = kp.sign(b"hi");
        assert!(adel_crypto::verify(b"hi", &sig, &kp.public_key));
    }

    #[test]
    fn save_load_roundtrip_and_wrong_password() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("seed.json");
        let m = Mnemonic::generate();
        save(&p, &m, "correct horse").unwrap();
        assert_eq!(load(&p, "correct horse").unwrap().to_phrase(), m.to_phrase());
        assert!(matches!(load(&p, "wrong password"), Err(SeedError::BadPassword)));
        assert!(matches!(save(&p, &m, "short"), Err(SeedError::WeakPassword)));
    }
}
