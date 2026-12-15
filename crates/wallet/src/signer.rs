//! Post-quantum transaction signing with Dilithium3.

use adel_core::transaction::{Transaction, TxSignature};
use adel_crypto::DilithiumKeypair;

/// Sign every input of `tx` with `keypair` for the network `chain_id`.
///
/// Sets one witness per input; any previous witnesses are replaced.
pub fn sign_transaction(tx: &mut Transaction, keypair: &DilithiumKeypair, chain_id: u32) {
    let sig = keypair.sign(&tx.sighash(chain_id));
    let witness = TxSignature::new_dilithium3(keypair.public_key.clone(), sig.0);
    tx.signatures = vec![witness; tx.inputs.len()];
}
