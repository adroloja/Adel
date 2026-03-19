//! Block and transaction structural validation rules.

use bgd_core::{
    error::{BgdResult, ValidationError},
    params::{block_reward, MAX_BLOCK_SIZE, MAX_TX_PER_BLOCK},
    Block, ConsensusPhase,
};
use tracing::trace;

pub struct BlockValidator;

impl BlockValidator {
    /// Full structural validation of a block.
    /// Does NOT check UTXO availability (that requires storage access).
    pub fn validate_block(block: &Block, expected_height: u64) -> BgdResult<()> {
        let header = &block.header;

        // 1. Height
        if header.height != expected_height {
            return Err(ValidationError::BlockHeightMismatch {
                expected: expected_height,
                got: header.height,
            }
            .into());
        }

        // 2. Block size
        let approx_size = estimate_block_size(block);
        if approx_size > MAX_BLOCK_SIZE {
            return Err(ValidationError::BlockTooLarge { size: approx_size, max: MAX_BLOCK_SIZE }
                .into());
        }

        // 3. Tx count
        if block.transactions.len() > MAX_TX_PER_BLOCK {
            return Err(ValidationError::TooManyTransactions {
                count: block.transactions.len(),
                max: MAX_TX_PER_BLOCK,
            }
            .into());
        }

        // 4. Must have exactly one coinbase as first transaction
        let Some(coinbase) = block.transactions.first() else {
            return Err(ValidationError::MissingCoinbase.into());
        };
        if !coinbase.is_coinbase() {
            return Err(ValidationError::MissingCoinbase.into());
        }
        for tx in block.transactions.iter().skip(1) {
            if tx.is_coinbase() {
                return Err(ValidationError::MultipleCoinbase.into());
            }
        }

        // 5. Coinbase reward must not exceed block_reward + collected fees
        let expected_reward = block_reward(header.height);
        let collected_fees: u64 = block
            .transactions
            .iter()
            .skip(1)
            .map(|tx| tx.fee_miner())
            .sum();
        let max_coinbase_out = expected_reward.saturating_add(collected_fees);
        let coinbase_out: u64 = coinbase.outputs.iter().map(|o| o.amount).sum();
        if coinbase_out > max_coinbase_out {
            return Err(ValidationError::ExcessiveCoinbaseReward {
                reward: coinbase_out,
                max_allowed: max_coinbase_out,
            }
            .into());
        }

        // 6. Merkle root
        if !block.verify_merkle_root() {
            return Err(ValidationError::InvalidMerkleRoot.into());
        }

        // 7. Validate structure of each non-coinbase transaction
        for tx in block.transactions.iter().skip(1) {
            Self::validate_transaction_structure(tx)?;
        }

        // 8. PoW-specific: check timestamp is reasonable
        if header.phase == ConsensusPhase::ProofOfWork && header.timestamp == 0 {
            return Err(
                ValidationError::InvalidTimestamp("timestamp is zero".into()).into(),
            );
        }

        trace!(height = expected_height, "block structure valid");
        Ok(())
    }

    /// Validate a single transaction's structure (no UTXO lookup).
    pub fn validate_transaction_structure(tx: &bgd_core::Transaction) -> BgdResult<()> {
        tx.validate_structure()?;
        Ok(())
    }
}

fn estimate_block_size(block: &Block) -> usize {
    let header_size = 128; // canonical_bytes() length
    let tx_size: usize = block.transactions.iter().map(|tx| tx.approx_size()).sum();
    let vote_size = block.validator_signatures.len() * 3_330;
    header_size + tx_size + vote_size
}

#[cfg(test)]
mod tests {
    use super::*;
    use bgd_core::{
        block::{BlockHeader, ConsensusPhase},
        transaction::Transaction,
        Block, BgdError,
    };
    use bgd_core::params::genesis_difficulty_target;

    fn make_block(height: u64, reward: u64, miner: [u8; 20]) -> Block {
        let cb = Transaction::coinbase(height as u32, reward, miner);
        let merkle = bgd_core::merkle::compute_merkle_root(&[cb.txid()]);
        Block {
            header: BlockHeader {
                version: BlockHeader::VERSION,
                prev_hash: [0u8; 32],
                merkle_root: merkle.0,
                timestamp: 1_742_000_000_000,
                height,
                difficulty_target: genesis_difficulty_target(),
                nonce: 0,
                phase: ConsensusPhase::ProofOfWork,
            },
            transactions: vec![cb],
            validator_signatures: vec![],
        }
    }

    #[test]
    fn valid_genesis_block() {
        let block = make_block(0, 5_000_000_000, [0xAB; 20]);
        assert!(BlockValidator::validate_block(&block, 0).is_ok());
    }

    #[test]
    fn height_mismatch_rejected() {
        let block = make_block(0, 5_000_000_000, [0u8; 20]);
        assert!(matches!(
            BlockValidator::validate_block(&block, 1),
            Err(BgdError::Validation(ValidationError::BlockHeightMismatch {
                expected: 1,
                got: 0,
            }))
        ));
    }

    #[test]
    fn missing_coinbase_rejected() {
        let mut block = make_block(0, 5_000_000_000, [0u8; 20]);
        block.transactions.clear();
        assert!(matches!(
            BlockValidator::validate_block(&block, 0),
            Err(BgdError::Validation(ValidationError::MissingCoinbase))
        ));
    }
}
