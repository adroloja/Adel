//! Block and transaction structural validation rules.

use std::collections::HashSet;

use adel_core::{
    block::BlockHeader,
    error::{AdelResult, ValidationError},
    params::{block_reward, MAX_BLOCK_SIZE, MAX_COINBASE_MESSAGE, MAX_TX_PER_BLOCK},
    transaction::{OutputType, Transaction, TxFlags, TxInput},
    Block, ConsensusPhase,
};
use tracing::trace;

use crate::tx_check::check_transaction_shape;

pub struct BlockValidator;

impl BlockValidator {
    /// Every rule that can be checked without the UTXO set.
    ///
    /// Spends, signatures and the truth of each declared fee are checked by
    /// [`crate::tx_check::check_transaction`] when the block is connected.
    pub fn validate_block(block: &Block, expected_height: u64) -> AdelResult<()> {
        let header = &block.header;

        if header.height != expected_height {
            return Err(ValidationError::BlockHeightMismatch {
                expected: expected_height,
                got: header.height,
            }
            .into());
        }
        if header.version != BlockHeader::VERSION {
            return Err(ValidationError::Malformed("unknown block version").into());
        }

        let size = block.approx_size();
        if size > MAX_BLOCK_SIZE {
            return Err(ValidationError::BlockTooLarge { size, max: MAX_BLOCK_SIZE }.into());
        }
        if block.transactions.len() > MAX_TX_PER_BLOCK {
            return Err(ValidationError::TooManyTransactions {
                count: block.transactions.len(),
                max: MAX_TX_PER_BLOCK,
            }
            .into());
        }

        // Exactly one coinbase, first.
        let Some((coinbase, rest)) = block.transactions.split_first() else {
            return Err(ValidationError::MissingCoinbase.into());
        };
        if !coinbase.is_coinbase() {
            return Err(ValidationError::MissingCoinbase.into());
        }
        if rest.iter().any(Transaction::is_coinbase) {
            return Err(ValidationError::MultipleCoinbase.into());
        }
        Self::validate_coinbase_shape(coinbase, header.height)?;

        if header.phase == ConsensusPhase::ProofOfWork {
            // Not committed to by the header, so they must not exist.
            if !block.validator_signatures.is_empty() {
                return Err(ValidationError::Malformed("PoW block with validator signatures").into());
            }
            if header.timestamp == 0 {
                return Err(ValidationError::InvalidTimestamp("timestamp is zero".into()).into());
            }
        }

        let mut txids = HashSet::with_capacity(block.transactions.len());
        if !block.transactions.iter().all(|tx| txids.insert(tx.txid())) {
            return Err(ValidationError::Malformed("duplicate transaction").into());
        }

        let mut miner_fees = 0u64;
        for tx in rest {
            check_transaction_shape(tx)?;
            miner_fees = miner_fees
                .checked_add(tx.fee_miner())
                .ok_or(ValidationError::OutputOverflow)?;
        }

        let max_coinbase_out = block_reward(header.height)
            .checked_add(miner_fees)
            .ok_or(ValidationError::OutputOverflow)?;
        let coinbase_out = coinbase
            .outputs
            .iter()
            .try_fold(0u64, |acc, o| acc.checked_add(o.amount))
            .ok_or(ValidationError::OutputOverflow)?;
        if coinbase_out > max_coinbase_out {
            return Err(ValidationError::ExcessiveCoinbaseReward {
                reward: coinbase_out,
                max_allowed: max_coinbase_out,
            }
            .into());
        }

        if !block.verify_merkle_root() {
            return Err(ValidationError::InvalidMerkleRoot.into());
        }

        trace!(height = expected_height, "block structure valid");
        Ok(())
    }

    fn validate_coinbase_shape(cb: &Transaction, height: u64) -> AdelResult<()> {
        let bad = |why| Err(ValidationError::Malformed(why).into());
        if cb.version != Transaction::VERSION || cb.flags != TxFlags::COINBASE {
            return bad("coinbase version or flags");
        }
        if cb.inputs != [TxInput::coinbase()] || !cb.signatures.is_empty() {
            return bad("coinbase inputs or witnesses");
        }
        if cb.fee != 0 || cb.lock_time != 0 {
            return bad("coinbase fee or lock_time");
        }
        if cb.outputs.is_empty() || cb.outputs.len() > 100 {
            return bad("coinbase output count");
        }
        if cb.outputs.iter().any(|o| o.output_type != OutputType::Standard) {
            return bad("unsupported output type");
        }
        match &cb.coinbase_data {
            // The height makes every coinbase txid unique.
            Some(d) if u64::from(d.height) == height && d.message.len() <= MAX_COINBASE_MESSAGE => Ok(()),
            _ => bad("coinbase height or message"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adel_core::{
        block::{BlockHeader, ConsensusPhase},
        transaction::Transaction,
        Block, AdelError,
    };
    use adel_core::params::{genesis_difficulty_target, INITIAL_BLOCK_REWARD};

    fn make_block(height: u64, reward: u64, miner: [u8; 20]) -> Block {
        let cb = Transaction::coinbase(height as u32, reward, miner);
        let merkle = Block::merkle_root_of(std::slice::from_ref(&cb));
        Block {
            header: BlockHeader {
                version: BlockHeader::VERSION,
                prev_hash: [0u8; 32],
                merkle_root: merkle,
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
        let block = make_block(0, INITIAL_BLOCK_REWARD, [0xAB; 20]);
        assert!(BlockValidator::validate_block(&block, 0).is_ok());
    }

    #[test]
    fn height_mismatch_rejected() {
        let block = make_block(0, INITIAL_BLOCK_REWARD, [0u8; 20]);
        assert!(matches!(
            BlockValidator::validate_block(&block, 1),
            Err(AdelError::Validation(ValidationError::BlockHeightMismatch {
                expected: 1,
                got: 0,
            }))
        ));
    }

    #[test]
    fn missing_coinbase_rejected() {
        let mut block = make_block(0, INITIAL_BLOCK_REWARD, [0u8; 20]);
        block.transactions.clear();
        assert!(matches!(
            BlockValidator::validate_block(&block, 0),
            Err(AdelError::Validation(ValidationError::MissingCoinbase))
        ));
    }
}
