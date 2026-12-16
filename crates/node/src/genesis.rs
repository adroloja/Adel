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

/// Testnet genesis timestamp: 2026-12-16 00:00:00 UTC in milliseconds.
pub const TESTNET_GENESIS_TIMESTAMP_MS: u64 = 1_797_379_200_000;

/// The testnet genesis message.
pub const TESTNET_GENESIS_MESSAGE: &[u8] = b"Adel Testnet Genesis 3";

/// Mainnet genesis `(timestamp_ms, coinbase message)`.  Set both at launch and
/// not before: until then a mainnet node refuses to start, so nobody can mine a
/// head start.  See `MAINNET.md`.
pub const MAINNET_LAUNCH: Option<(u64, &[u8])> = None;

/// Build the genesis block of testnet, or of mainnet once it has launched.
///
/// `miner_hash` is the 20-byte recipient address for the genesis coinbase
/// reward.  Pass `[0u8; 20]` to send the reward to the burn address.
///
/// The returned block has `nonce = 0`: genesis is hard-coded, not mined, and
/// its PoW is never validated.  Its `difficulty_target` sets the initial
/// difficulty (see `genesis_difficulty_target`).
pub fn build_genesis(miner_hash: [u8; 20], testnet: bool) -> anyhow::Result<Block> {
    let (ts, message) = if testnet {
        (TESTNET_GENESIS_TIMESTAMP_MS, TESTNET_GENESIS_MESSAGE)
    } else {
        MAINNET_LAUNCH.ok_or_else(|| {
            anyhow::anyhow!("mainnet has not launched yet: run with --testnet")
        })?
    };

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

    Ok(Block {
        header,
        transactions:        vec![coinbase],
        validator_signatures: vec![],
    })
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

    #[test]
    fn mainnet_cannot_start_before_its_launch_is_set() {
        assert_eq!(build_genesis([0; 20], false).is_ok(), MAINNET_LAUNCH.is_some());
    }

    /// Testnet is live: a different genesis would split it in two.
    #[test]
    fn testnet_genesis_is_frozen() {
        let hash = build_genesis([0; 20], true).unwrap().hash();
        assert_eq!(hex::encode(hash), "89c779b52cf76d1f4b14b8fe1f536685141fc336273b18defbcbf2e57730e0d0");
    }
}
