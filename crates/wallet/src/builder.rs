//! Transaction builder: coin selection, output construction, fee estimation.

use bgd_core::{
    error::{BgdError, BgdResult},
    params::MIN_TX_FEE,
    transaction::{Transaction, TxInput, TxOutput},
    Hash256,
};

use crate::signer::sign_transaction;
use bgd_crypto::{DilithiumPublicKey, KeyPair};

/// A UTXO available for spending.
#[derive(Debug, Clone)]
pub struct Utxo {
    pub txid:        Hash256,
    pub output_idx:  u16,
    pub amount:      u64,
    pub pubkey_hash: [u8; 20],
}

/// Fluent transaction builder.
pub struct TxBuilder {
    utxos:     Vec<Utxo>,
    outputs:   Vec<TxOutput>,
    fee_rate:  u64, // satoshis per byte
    lock_time: u32,
}

impl TxBuilder {
    pub fn new() -> Self {
        TxBuilder {
            utxos:     Vec::new(),
            outputs:   Vec::new(),
            fee_rate:  10, // 10 sat/byte default
            lock_time: 0,
        }
    }

    /// Add available UTXOs for coin selection.
    pub fn with_utxos(mut self, utxos: Vec<Utxo>) -> Self {
        self.utxos = utxos;
        self
    }

    /// Add a payment output.
    pub fn pay_to(mut self, recipient_hash: [u8; 20], amount: u64) -> Self {
        self.outputs.push(TxOutput::new(amount, recipient_hash));
        self
    }

    /// Set the fee rate in satoshis per byte.
    pub fn fee_rate(mut self, rate: u64) -> Self {
        self.fee_rate = rate;
        self
    }

    pub fn lock_time(mut self, lt: u32) -> Self {
        self.lock_time = lt;
        self
    }

    /// Build the unsigned transaction.
    ///
    /// Coin selection uses **smallest-first** ordering (minimises UTXO set size).
    /// A change output is added if the selected amount exceeds `total_out + fee`.
    pub fn build(self, change_pubkey_hash: [u8; 20]) -> BgdResult<Transaction> {
        let total_out: u64 = self.outputs.iter().map(|o| o.amount).sum();

        // Estimate fee based on approximate serialized size.
        // Each Dilithium3 signature is 3,293 bytes; inputs cost ~59 B; outputs ~29 B.
        let estimated_inputs  = (total_out / 1_000_000).max(1) as usize;
        let approx_size =
            1 + 1 + 2
            + estimated_inputs * 59
            + (self.outputs.len() + 1) * 29
            + estimated_inputs * 3_295;
        let fee = ((approx_size as u64) * self.fee_rate).max(MIN_TX_FEE);

        let target = total_out + fee;

        // Smallest-first coin selection.
        let mut sorted = self.utxos.clone();
        sorted.sort_by_key(|u| u.amount);

        let mut selected       = Vec::new();
        let mut selected_total = 0u64;
        for utxo in &sorted {
            selected.push(utxo.clone());
            selected_total += utxo.amount;
            if selected_total >= target {
                break;
            }
        }

        if selected_total < target {
            return Err(BgdError::Internal(format!(
                "insufficient funds: have {selected_total} sat, need {target} sat"
            )));
        }

        let change = selected_total - total_out - fee;

        let inputs: Vec<TxInput> = selected
            .iter()
            .map(|u| TxInput {
                prev_tx_hash:     u.txid,
                prev_output_idx:  u.output_idx,
                sequence:         0xFFFF_FFFF,
                pubkey_hash:      u.pubkey_hash,
                reserved:         0,
            })
            .collect();

        let mut outputs = self.outputs;
        if change > 0 {
            outputs.push(TxOutput::new(change, change_pubkey_hash));
        }

        Ok(Transaction::new(inputs, outputs, fee))
    }
}

impl Default for TxBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// ── Convenience wrapper ───────────────────────────────────────────────────────

/// Build **and sign** a simple one-recipient transaction.
///
/// - Selects UTXOs using smallest-first.
/// - Adds a change output if there is surplus.
/// - Signs with `keypair`'s Dilithium3 secret key.
/// - Returns the signed transaction ready for broadcast.
pub fn build_tx(
    keypair: &KeyPair,
    to:      [u8; 20],
    amount:  u64,
    fee:     u64,
    utxos:   Vec<Utxo>,
) -> BgdResult<Transaction> {
    let sender_hash = DilithiumPublicKey(keypair.public_key.clone()).address_hash();

    // We want to pay exactly `fee` satoshis regardless of the estimated fee,
    // so we model the fee as an additional required output amount and set
    // fee_rate to 0 so the builder does not add its own estimate.
    let target = amount + fee;

    // Smallest-first selection against exact target.
    let mut sorted = utxos.clone();
    sorted.sort_by_key(|u| u.amount);

    let mut selected       = Vec::new();
    let mut selected_total = 0u64;
    for utxo in &sorted {
        selected.push(utxo.clone());
        selected_total += utxo.amount;
        if selected_total >= target {
            break;
        }
    }

    if selected_total < target {
        return Err(BgdError::Internal(format!(
            "insufficient funds: have {selected_total} sat, need {target} sat"
        )));
    }

    let change = selected_total - target;

    let inputs: Vec<TxInput> = selected
        .iter()
        .map(|u| TxInput {
            prev_tx_hash:    u.txid,
            prev_output_idx: u.output_idx,
            sequence:        0xFFFF_FFFF,
            pubkey_hash:     u.pubkey_hash,
            reserved:        0,
        })
        .collect();

    let mut outputs = vec![TxOutput::new(amount, to)];
    if change > 0 {
        outputs.push(TxOutput::new(change, sender_hash));
    }

    let mut tx = Transaction::new(inputs, outputs, fee);
    sign_transaction(&mut tx, keypair);
    Ok(tx)
}
