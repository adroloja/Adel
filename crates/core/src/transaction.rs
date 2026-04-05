use serde::{Deserialize, Serialize};

use crate::hash::Hash256;
use crate::params::{DILITHIUM3_SIG_SIZE, FEE_BURN_PERCENT, MIN_TX_FEE};
use crate::error::{BgdError, BgdResult};

/// Transaction identifier: BLAKE3 of the canonical tx body (excl. signatures).
pub type TxId = Hash256;

/// Alias used by the block and Merkle modules.
pub type TxHash = Hash256;

// ── Output type discriminant ──────────────────────────────────────────────────
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum OutputType {
    Standard = 0x00,
    Script   = 0x01,
}

// ── Signature wrapper ─────────────────────────────────────────────────────────
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxSignature {
    /// 0x0001 = Dilithium3
    pub sig_type: u16,
    /// Raw Dilithium3 signature (3,293 bytes)
    pub data: Vec<u8>,
}

impl TxSignature {
    pub const SIG_TYPE_DILITHIUM3: u16 = 0x0001;
    pub const WIRE_SIZE: usize = 2 + DILITHIUM3_SIG_SIZE; // 3,295 bytes

    pub fn new_dilithium3(sig_bytes: Vec<u8>) -> Self {
        debug_assert_eq!(sig_bytes.len(), DILITHIUM3_SIG_SIZE);
        TxSignature { sig_type: Self::SIG_TYPE_DILITHIUM3, data: sig_bytes }
    }
}

// ── TxInput (59 bytes on wire) ────────────────────────────────────────────────
/// Reference to a previous unspent output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxInput {
    /// Hash of the transaction being spent.         [32 bytes]
    pub prev_tx_hash: Hash256,
    /// Index of the output within that transaction. [ 2 bytes]
    pub prev_output_idx: u16,
    /// Sequence number (replace-by-fee / timelock). [ 4 bytes]
    pub sequence: u32,
    /// BLAKE3(pubkey)[0..20] — identifies the signer.[ 20 bytes]
    pub pubkey_hash: [u8; 20],
    /// Reserved byte (must be 0x00).                [ 1 byte ]
    pub reserved: u8,
}

impl TxInput {
    pub const WIRE_SIZE: usize = 59;

    /// Input used in coinbase transactions.
    pub fn coinbase() -> Self {
        TxInput {
            prev_tx_hash: Hash256::ZERO,
            prev_output_idx: 0xFFFF,
            sequence: 0xFFFF_FFFF,
            pubkey_hash: [0u8; 20],
            reserved: 0x00,
        }
    }

    pub fn is_coinbase(&self) -> bool {
        self.prev_tx_hash == Hash256::ZERO && self.prev_output_idx == 0xFFFF
    }
}

// ── TxOutput (29 bytes on wire) ───────────────────────────────────────────────
/// A spendable output that credits satoshis to a recipient.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxOutput {
    /// Amount in satoshis.                          [ 8 bytes]
    pub amount: u64,
    /// Recipient: BLAKE3(pubkey)[0..20].            [20 bytes]
    pub recipient_hash: [u8; 20],
    /// Output type discriminant.                    [ 1 byte ]
    pub output_type: OutputType,
}

impl TxOutput {
    pub const WIRE_SIZE: usize = 29;

    pub fn new(amount: u64, recipient_hash: [u8; 20]) -> Self {
        TxOutput { amount, recipient_hash, output_type: OutputType::Standard }
    }

    /// Create a burn output (sends to the zero address).
    pub fn burn(amount: u64) -> Self {
        TxOutput { amount, recipient_hash: [0u8; 20], output_type: OutputType::Standard }
    }
}

// ── Transaction flags ─────────────────────────────────────────────────────────
bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TxFlags: u8 {
        const COINBASE        = 0x01;
        const STAKE_REGISTER  = 0x10;
        const STAKE_UNREGISTER= 0x20;
    }
}

// bitflags v2 does not support derive(Serialize, Deserialize) inside the macro;
// serialize as the raw u8 bits instead.
impl Serialize for TxFlags {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.bits().serialize(s)
    }
}
impl<'de> Deserialize<'de> for TxFlags {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let bits = u8::deserialize(d)?;
        Ok(TxFlags::from_bits_truncate(bits))
    }
}

// ── CoinbaseData: extra field present when TxFlags::COINBASE is set ──────────
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoinbaseData {
    /// Block height (ensures coinbase txids are unique across halvings)
    pub height: u32,
    /// Arbitrary miner message (max 100 bytes)
    pub message: Vec<u8>,
}

// ── Transaction ───────────────────────────────────────────────────────────────
/// A fully-formed Adel transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    /// Protocol version byte.
    pub version: u8,
    /// Bit flags (coinbase, stake ops, …).
    pub flags: TxFlags,
    /// Inputs (at least 1 for non-coinbase).
    pub inputs: Vec<TxInput>,
    /// Outputs (at least 1).
    pub outputs: Vec<TxOutput>,
    /// Earliest block height or Unix timestamp before which tx is invalid.
    pub lock_time: u32,
    /// Explicit fee declared by the sender (in satoshis).
    pub fee: u64,
    /// One Dilithium3 signature per unique input key.
    pub signatures: Vec<TxSignature>,
    /// Present only for coinbase transactions.
    pub coinbase_data: Option<CoinbaseData>,
}

impl Transaction {
    pub const VERSION: u8 = 0x01;

    // ── Constructors ─────────────────────────────────────────────────────────

    /// Build a standard (non-coinbase) transaction skeleton.
    pub fn new(
        inputs: Vec<TxInput>,
        outputs: Vec<TxOutput>,
        fee: u64,
    ) -> Self {
        Transaction {
            version: Self::VERSION,
            flags: TxFlags::empty(),
            inputs,
            outputs,
            lock_time: 0,
            fee,
            signatures: Vec::new(),
            coinbase_data: None,
        }
    }

    /// Build a coinbase transaction for the given block height.
    pub fn coinbase(height: u32, reward: u64, miner_hash: [u8; 20]) -> Self {
        Transaction {
            version: Self::VERSION,
            flags: TxFlags::COINBASE,
            inputs: vec![TxInput::coinbase()],
            outputs: vec![TxOutput::new(reward, miner_hash)],
            lock_time: 0,
            fee: 0,
            signatures: Vec::new(),
            coinbase_data: Some(CoinbaseData {
                height,
                message: b"ADEL".to_vec(),
            }),
        }
    }

    // ── Identification ────────────────────────────────────────────────────────

    /// Compute the canonical transaction ID (signatures excluded).
    /// `txid = BLAKE3(version || flags || inputs || outputs || lock_time || fee)`
    pub fn txid(&self) -> TxId {
        let body = self.signing_bytes();
        Hash256::digest(&body)
    }

    /// The bytes that signers commit to (no signatures).
    ///
    /// For coinbase transactions the block height from `coinbase_data` is
    /// appended so that every coinbase at a different height produces a unique
    /// txid, even when the reward amount and miner address are identical.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.push(self.version);
        buf.push(self.flags.bits());
        // inputs
        buf.extend_from_slice(&(self.inputs.len() as u16).to_le_bytes());
        for inp in &self.inputs {
            buf.extend_from_slice(&inp.prev_tx_hash.0);
            buf.extend_from_slice(&inp.prev_output_idx.to_le_bytes());
            buf.extend_from_slice(&inp.sequence.to_le_bytes());
            buf.extend_from_slice(&inp.pubkey_hash);
            buf.push(inp.reserved);
        }
        // outputs
        buf.extend_from_slice(&(self.outputs.len() as u16).to_le_bytes());
        for out in &self.outputs {
            buf.extend_from_slice(&out.amount.to_le_bytes());
            buf.extend_from_slice(&out.recipient_hash);
            buf.push(out.output_type as u8);
        }
        buf.extend_from_slice(&self.lock_time.to_le_bytes());
        buf.extend_from_slice(&self.fee.to_le_bytes());
        // Coinbase height guarantees a unique txid per block regardless of
        // reward amount or miner address (prevents duplicate-txid overwrite in
        // the UTXO set).
        if let Some(ref cd) = self.coinbase_data {
            buf.extend_from_slice(&cd.height.to_le_bytes());
        }
        buf
    }

    // ── Fee helpers ───────────────────────────────────────────────────────────

    /// Amount burned (30% of fee, floored).
    pub fn fee_burned(&self) -> u64 {
        self.fee * FEE_BURN_PERCENT / 100
    }

    /// Amount paid to the miner/validator (70% of fee).
    pub fn fee_miner(&self) -> u64 {
        self.fee - self.fee_burned()
    }

    // ── Basic validation ──────────────────────────────────────────────────────

    pub fn is_coinbase(&self) -> bool {
        self.flags.contains(TxFlags::COINBASE)
    }

    pub fn validate_structure(&self) -> BgdResult<()> {
        if !self.is_coinbase() {
            if self.inputs.is_empty() {
                return Err(BgdError::EmptyInputs);
            }
            if self.fee < MIN_TX_FEE {
                return Err(BgdError::FeeTooLow { got: self.fee, min: MIN_TX_FEE });
            }
        }
        if self.outputs.is_empty() {
            return Err(BgdError::EmptyOutputs);
        }
        // Check for output overflow
        let total: Option<u64> = self
            .outputs
            .iter()
            .try_fold(0u64, |acc, o| acc.checked_add(o.amount));
        total.ok_or(BgdError::OutputOverflow)?;
        Ok(())
    }

    /// Approximate wire size in bytes (useful for fee-rate estimation).
    pub fn approx_size(&self) -> usize {
        // fixed overhead
        let mut size = 1 + 1 + 2 + 2 + 4 + 8 + 2; // version+flags+in_len+out_len+locktime+fee+sig_len
        size += self.inputs.len() * TxInput::WIRE_SIZE;
        size += self.outputs.len() * TxOutput::WIRE_SIZE;
        size += self.signatures.len() * TxSignature::WIRE_SIZE;
        size
    }

    /// Alias for `approx_size` — the approximate wire size in bytes.
    pub fn wire_size(&self) -> usize {
        self.approx_size()
    }

    /// Satoshis per byte (fee rate), used for mempool ordering.
    pub fn fee_rate(&self) -> u64 {
        let size = self.approx_size().max(1) as u64;
        self.fee / size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coinbase_txid_deterministic() {
        let cb = Transaction::coinbase(100, 5_000_000_000, [0xAB; 20]);
        assert_eq!(cb.txid(), cb.txid());
    }

    #[test]
    fn fee_burn_calculation() {
        let mut tx = Transaction::coinbase(1, 0, [0u8; 20]);
        tx.fee = 1000;
        assert_eq!(tx.fee_burned(), 300);
        assert_eq!(tx.fee_miner(), 700);
    }

    #[test]
    fn structure_validation_rejects_empty_outputs() {
        let tx = Transaction {
            version: Transaction::VERSION,
            flags: TxFlags::empty(),
            inputs: vec![TxInput {
                prev_tx_hash: Hash256::ZERO,
                prev_output_idx: 0,
                sequence: 0,
                pubkey_hash: [0u8; 20],
                reserved: 0,
            }],
            outputs: vec![],
            lock_time: 0,
            fee: 200,
            signatures: vec![],
            coinbase_data: None,
        };
        assert!(matches!(tx.validate_structure(), Err(BgdError::EmptyOutputs)));
    }
}
