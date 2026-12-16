//! Genesis block construction.
//!
//! The genesis block is the same for all mainnet nodes.  It is mined offline
//! (nonce already embedded) so that every new node can bootstrap without
//! performing PoW for block 0.

use adel_core::{
    block::{Block, BlockHeader},
    params::{genesis_difficulty_target, INITIAL_BLOCK_REWARD},
    transaction::{CoinbaseData, Transaction, TxFlags, TxInput, TxOutput},
};

/// Genesis timestamp of both networks: 2025-03-17 00:00:00 UTC in milliseconds.
/// Mainnet must get its launch date (and a launch message) before it starts.
pub const GENESIS_TIMESTAMP_MS: u64 = 1_742_169_600_000;

/// Coinbase message embedded in the genesis transaction.
pub const GENESIS_MESSAGE: &[u8] =
    b"Adel Genesis Block - Post-Quantum Sound Money";

/// The testnet genesis differs, so the two chains share no block.
pub const TESTNET_GENESIS_MESSAGE: &[u8] = b"Adel Testnet Genesis 2";

/// Build the genesis block of mainnet, or of testnet when `testnet` is true.
///
/// `miner_hash` is the 20-byte recipient address for the genesis coinbase
/// reward.  Pass `[0u8; 20]` to send the reward to the burn address.
///
/// The returned block has `nonce = 0`: genesis is hard-coded, not mined, and
/// its PoW is never validated.  Its `difficulty_target` sets the initial
/// difficulty for block 1 onwards (see `genesis_difficulty_target`).
pub fn build_genesis(miner_hash: [u8; 20], testnet: bool) -> Block {
    let ts = GENESIS_TIMESTAMP_MS;
    let message = if testnet { TESTNET_GENESIS_MESSAGE } else { GENESIS_MESSAGE };

    // Build the genesis coinbase transaction.
    let coinbase = Transaction {
        version:       Transaction::VERSION,
        flags:         TxFlags::COINBASE,
        inputs:        vec![TxInput::coinbase()],
        outputs:       vec![TxOutput::new(INITIAL_BLOCK_REWARD, miner_hash)],
        lock_time:     0,
        fee:           0,
        signatures:    vec![],
        coinbase_data: Some(CoinbaseData {
            height:  0,
            message: message.to_vec(),
        }),
    };

    // Merkle root from the single coinbase transaction.
    let merkle_root = Block::merkle_root_of(std::slice::from_ref(&coinbase));

    let header = BlockHeader::new_pow(
        [0u8; 32],              // prev_hash = ZERO (genesis has no predecessor)
        merkle_root,
        ts,
        0,                      // height = 0
        genesis_difficulty_target(),
    );

    Block {
        header,
        transactions:        vec![coinbase],
        validator_signatures: vec![],
    }
}

/// Print a human-readable summary of the genesis block.
pub fn print_genesis_info(block: &Block) {
    let hash = block.hash();
    let cb = block.coinbase().unwrap();
    let reward_sat = cb.outputs.iter().map(|o| o.amount).sum::<u64>();
    let reward_adel = reward_sat as f64 / 1e8;
    let msg = block
        .transactions[0]
        .coinbase_data
        .as_ref()
        .map(|d| String::from_utf8_lossy(&d.message).into_owned())
        .unwrap_or_default();

    println!("=== Genesis Block ===");
    println!("  Hash:      {}", hex::encode(hash));
    println!("  Timestamp: {}", block.header.timestamp);
    println!("  Height:    {}", block.header.height);
    println!("  Reward:    {:.8} ADEL", reward_adel);
    println!("  Message:   {}", msg);
    println!("  Txs:       {}", block.transactions.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Testnet is live: a different genesis would split it in two.
    #[test]
    fn testnet_genesis_is_frozen() {
        let hash = build_genesis([0; 20], true).hash();
        assert_eq!(hex::encode(hash), "18d2c8b216fb46e7c7c54ede002e3b7216112a5add8b10b5d20251194fca7a1c");
    }
}
