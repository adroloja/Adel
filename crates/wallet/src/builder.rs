//! Transaction builder: coin selection, output construction and signing.

use adel_core::{
    error::{AdelError, AdelResult},
    params::MAX_TX_SIZE,
    transaction::{Transaction, TxInput, TxOutput},
    Hash256,
};

use crate::signer::sign_transaction;
use adel_crypto::{DilithiumPublicKey, KeyPair, PK_SIZE, SIG_SIZE};

/// A UTXO available for spending.
#[derive(Debug, Clone)]
pub struct Utxo {
    pub txid:        Hash256,
    pub output_idx:  u16,
    pub amount:      u64,
    pub pubkey_hash: [u8; 20],
}

/// Most inputs that fit in a standard transaction (each carries a Dilithium3
/// public key and signature).
pub const MAX_INPUTS_PER_TX: usize = (MAX_TX_SIZE - 512) / (PK_SIZE + SIG_SIZE + 96);

/// Build **and sign** a one-recipient transaction.
///
/// - Selects the largest UTXOs first, which keeps the transaction small.
/// - Adds a change output back to the sender if there is surplus.
/// - Signs every input for the network `chain_id`.
pub fn build_tx(
    keypair:  &KeyPair,
    to:       [u8; 20],
    amount:   u64,
    fee:      u64,
    utxos:    Vec<Utxo>,
    chain_id: u32,
) -> AdelResult<Transaction> {
    let sender_hash = DilithiumPublicKey(keypair.public_key.clone()).address_hash();
    if amount == 0 {
        return Err(AdelError::Internal("amount must be greater than zero".into()));
    }
    let target = amount.checked_add(fee).ok_or(AdelError::OutputOverflow)?;

    let mut sorted: Vec<Utxo> = utxos.into_iter().filter(|u| u.pubkey_hash == sender_hash).collect();
    sorted.sort_by_key(|u| std::cmp::Reverse(u.amount));

    let mut inputs = Vec::new();
    let mut total = 0u64;
    for utxo in sorted.into_iter().take(MAX_INPUTS_PER_TX) {
        total = total.saturating_add(utxo.amount);
        inputs.push(TxInput {
            prev_tx_hash:    utxo.txid,
            prev_output_idx: utxo.output_idx,
            sequence:        0xFFFF_FFFF,
            pubkey_hash:     utxo.pubkey_hash,
            reserved:        0,
        });
        if total >= target {
            break;
        }
    }
    if total < target {
        return Err(AdelError::Internal(format!(
            "insufficient funds: {total} sat available in at most {MAX_INPUTS_PER_TX} outputs, \
             {target} sat needed"
        )));
    }

    let mut outputs = vec![TxOutput::new(amount, to)];
    if total > target {
        outputs.push(TxOutput::new(total - target, sender_hash));
    }

    let mut tx = Transaction::new(inputs, outputs, fee);
    sign_transaction(&mut tx, keypair, chain_id);
    Ok(tx)
}
