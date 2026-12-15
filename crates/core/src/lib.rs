pub mod address;
pub mod block;
pub mod codec;
pub mod error;
pub mod hash;
pub mod merkle;
pub mod params;
pub mod transaction;
pub mod utxo;

/// Re-export U256 so downstream crates don't need to add primitive-types directly.
pub use primitive_types::U256;

pub use address::Address;
pub use block::{BftSignature, BftVoteType, Block, BlockHeader, ConsensusPhase};
pub use error::AdelError;
pub use hash::Hash256;
pub use utxo::{OutPoint, UtxoEntry, UtxoSource};
pub use transaction::{CoinbaseData, Transaction, TxHash, TxId, TxInput, TxOutput};
