//! Post-quantum transaction signing with Dilithium3.

use bgd_core::{
    error::{BgdResult, ValidationError},
    transaction::{Transaction, TxSignature},
};
use bgd_crypto::{dilithium, DilithiumKeypair, DilithiumPublicKey, DilithiumSignature};

/// Sign a transaction with the given keypair.
/// The signature covers `tx.signing_bytes()` (excludes signatures themselves).
pub fn sign_transaction(tx: &mut Transaction, keypair: &DilithiumKeypair) {
    let msg = tx.signing_bytes();
    let sig = keypair.sign(&msg);
    tx.signatures.push(TxSignature::new_dilithium3(sig.0));
}

/// Verify all signatures on a transaction.
/// Each signature must be verifiable by the corresponding input's pubkey_hash.
pub fn verify_transaction_signatures(
    tx: &Transaction,
    pubkeys: &[DilithiumPublicKey],
) -> BgdResult<()> {
    if tx.signatures.len() != pubkeys.len() {
        return Err(ValidationError::SignatureCountMismatch {
            expected: pubkeys.len(),
            got: tx.signatures.len(),
        }
        .into());
    }
    let msg = tx.signing_bytes();
    for (sig_entry, pk) in tx.signatures.iter().zip(pubkeys.iter()) {
        let sig = DilithiumSignature::from_bytes(&sig_entry.data)
            .map_err(|_| ValidationError::InvalidSignature)?;
        // verify(message, signature, public_key)
        if !dilithium::verify(&msg, &sig, &pk.0) {
            return Err(ValidationError::InvalidSignature.into());
        }
    }
    Ok(())
}
