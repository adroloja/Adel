//! Transaction rules.  This is the **only** place that decides whether a spend
//! is allowed: the mempool and block connection both call it.

use std::collections::HashSet;

use adel_core::{
    error::{AdelResult, ValidationError},
    params::{COINBASE_MATURITY, MAX_TX_SIZE, MIN_TX_FEE},
    transaction::{OutputType, Transaction, TxFlags, TxSignature},
    Hash256, OutPoint, UtxoSource,
};
use adel_crypto::{dilithium, DilithiumSignature, PK_SIZE};

/// Lock times below this are block heights; at or above it, Unix seconds.
/// Only height locks are enforced by consensus.
const LOCK_TIME_THRESHOLD: u32 = 500_000_000;

/// Rules for a non-coinbase transaction that need no chain state.
pub fn check_transaction_shape(tx: &Transaction) -> AdelResult<()> {
    let bad = |why| Err(ValidationError::Malformed(why).into());
    if tx.version != Transaction::VERSION || tx.flags != TxFlags::empty() {
        return bad("version or flags");
    }
    if tx.coinbase_data.is_some() || tx.inputs.iter().any(|i| i.is_coinbase()) {
        return bad("coinbase fields in a regular transaction");
    }
    if tx.inputs.is_empty() {
        return Err(ValidationError::EmptyInputs.into());
    }
    if tx.outputs.is_empty() {
        return Err(ValidationError::EmptyOutputs.into());
    }
    if tx.signatures.len() != tx.inputs.len() {
        return Err(ValidationError::SignatureCountMismatch {
            expected: tx.inputs.len(),
            got: tx.signatures.len(),
        }
        .into());
    }
    if tx.inputs.iter().any(|i| i.reserved != 0) {
        return bad("reserved byte must be zero");
    }
    if tx.outputs.iter().any(|o| o.output_type != OutputType::Standard || o.amount == 0) {
        return bad("unsupported output type or zero amount");
    }
    if tx.approx_size() > MAX_TX_SIZE {
        return bad("transaction too large");
    }
    if tx.fee < MIN_TX_FEE {
        return Err(ValidationError::FeeTooLow { got: tx.fee, min: MIN_TX_FEE }.into());
    }
    Ok(())
}

/// Full validation of a non-coinbase transaction to be included at `height`.
///
/// `spent` collects consumed outpoints so that one outpoint cannot be used
/// twice, within this transaction or across the calls sharing the set.
/// Returns the real fee (inputs minus outputs), which equals `tx.fee`.
pub fn check_transaction<V: UtxoSource + ?Sized>(
    tx: &Transaction,
    height: u64,
    chain_id: u32,
    view: &V,
    spent: &mut HashSet<OutPoint>,
) -> AdelResult<u64> {
    check_transaction_shape(tx)?;

    if tx.lock_time < LOCK_TIME_THRESHOLD && u64::from(tx.lock_time) > height {
        return Err(ValidationError::Malformed("lock_time not reached").into());
    }

    // Ownership and amounts first; the expensive signature checks last.
    let mut total_in = 0u64;
    for (index, (input, witness)) in tx.inputs.iter().zip(&tx.signatures).enumerate() {
        let outpoint = (input.prev_tx_hash, input.prev_output_idx);
        if !spent.insert(outpoint) {
            return Err(ValidationError::DoubleSpend(index).into());
        }
        let utxo = view.utxo(&outpoint).ok_or_else(|| ValidationError::MissingUtxo {
            index,
            txid: input.prev_tx_hash.to_string(),
            out_idx: u32::from(input.prev_output_idx),
        })?;

        // The key must own the output being spent, and `pubkey_hash` (used by
        // indexes and history) must tell the truth.
        if witness.sig_type != TxSignature::SIG_TYPE_DILITHIUM3
            || witness.pubkey.len() != PK_SIZE
            || Hash256::digest(&witness.pubkey).0[..20] != utxo.output.recipient_hash
            || input.pubkey_hash != utxo.output.recipient_hash
        {
            return Err(ValidationError::RecipientMismatch.into());
        }
        if utxo.coinbase && height.saturating_sub(utxo.height) < COINBASE_MATURITY {
            return Err(ValidationError::CoinbaseImmature {
                current: height,
                matures_at: utxo.height.saturating_add(COINBASE_MATURITY),
            }
            .into());
        }
        total_in = total_in
            .checked_add(utxo.output.amount)
            .ok_or(ValidationError::OutputOverflow)?;
    }

    let total_out = tx
        .outputs
        .iter()
        .try_fold(0u64, |acc, o| acc.checked_add(o.amount))
        .ok_or(ValidationError::OutputOverflow)?;
    let fee = total_in.checked_sub(total_out).ok_or(ValidationError::InsufficientFunds {
        inputs: total_in,
        required: total_out.saturating_add(tx.fee),
    })?;
    if fee != tx.fee {
        return Err(ValidationError::FeeMismatch { declared: tx.fee, actual: fee }.into());
    }

    let message = tx.sighash(chain_id);
    for witness in &tx.signatures {
        let sig = DilithiumSignature::from_bytes(&witness.data)
            .map_err(|_| ValidationError::InvalidSignature)?;
        if !dilithium::verify(&message, &sig, &witness.pubkey) {
            return Err(ValidationError::InvalidSignature.into());
        }
    }
    Ok(fee)
}
