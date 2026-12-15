//! The unspent-output model shared by storage, mempool and consensus.

use serde::{Deserialize, Serialize};

use crate::transaction::{TxId, TxOutput};

/// Reference to one transaction output.
pub type OutPoint = (TxId, u16);

/// An unspent output together with the facts consensus needs to spend it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UtxoEntry {
    pub output: TxOutput,
    /// Height of the block that created the output.
    pub height: u64,
    /// Coinbase outputs are subject to `COINBASE_MATURITY`.
    pub coinbase: bool,
}

/// Read-only access to the set of unspent outputs.
pub trait UtxoSource {
    fn utxo(&self, outpoint: &OutPoint) -> Option<UtxoEntry>;
}

impl UtxoSource for std::collections::HashMap<OutPoint, UtxoEntry> {
    fn utxo(&self, outpoint: &OutPoint) -> Option<UtxoEntry> {
        self.get(outpoint).cloned()
    }
}
