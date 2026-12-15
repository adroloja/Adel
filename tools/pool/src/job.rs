//! A unit of work handed to miners, built from the node's `getworktemplate`.
//!
//! The pool owns the coinbase (it pays the pool address), so it assembles the
//! block itself: `[coinbase] + template transactions`, then the Merkle root and
//! the header. Miners only search the `nonce` field.
//!
//! ## Nonce partitioning
//!
//! Every connection gets a 16-bit `slot`; its nonces are `slot << 48 | counter`.
//! Two miners can therefore never hash the same header, and the pool needs no
//! per-miner coinbase or extranonce.

use adel_core::{
    block::{Block, BlockHeader},
    codec,
    transaction::Transaction,
    Hash256, U256,
};
use anyhow::{anyhow, bail, Result};
use std::time::Instant;

use crate::rpc::Template;

/// Byte offset of the little-endian `nonce` inside `BlockHeader::canonical_bytes`:
/// version(4) prev(32) merkle(32) timestamp(8) height(8) target(32) -> 116.
pub const NONCE_OFFSET: usize = 116;
pub const NONCE_SLOT_SHIFT: u32 = 48;

pub struct Job {
    pub id: u64,
    pub height: u64,
    pub prev_hash: [u8; 32],
    /// Header with `nonce = 0`.
    pub header: BlockHeader,
    pub seed: Hash256,
    pub net_target: U256,
    /// Coinbase first.
    pub txs: Vec<Transaction>,
    /// What the coinbase pays: block reward plus the miner share of fees.
    pub reward: u64,
    pub clean: bool,
    pub created: Instant,
}

fn hex32(s: &str, what: &str) -> Result<[u8; 32]> {
    let v = hex::decode(s).map_err(|e| anyhow!("template {what}: {e}"))?;
    v.try_into().map_err(|_| anyhow!("template {what}: expected 32 bytes"))
}

impl Job {
    pub fn from_template(t: &Template, id: u64, pool_hash: [u8; 20], clean: bool) -> Result<Job> {
        let prev_hash = hex32(&t.prev_hash, "prev_hash")?;
        let seed = Hash256(hex32(&t.seed_hash, "seed_hash")?);
        let net_target = U256::from_big_endian(&hex32(&t.difficulty_target, "difficulty_target")?);
        if net_target.is_zero() {
            bail!("template has a zero target");
        }

        let mut body = Vec::with_capacity(t.transactions.len());
        for raw in &t.transactions {
            let bytes = hex::decode(raw).map_err(|e| anyhow!("template tx hex: {e}"))?;
            let tx: Transaction = codec::decode(&bytes).map_err(|e| anyhow!("template tx: {e}"))?;
            body.push(tx);
        }
        let fees = body.iter().fold(0u64, |a, tx| a.saturating_add(tx.fee_miner()));
        let reward = t.coinbase_value.saturating_add(fees);

        let mut txs = Vec::with_capacity(body.len() + 1);
        txs.push(Transaction::coinbase(t.height as u32, reward, pool_hash));
        txs.extend(body);

        let merkle_root = Block::merkle_root_of(&txs);
        let header = BlockHeader::new_pow(prev_hash, merkle_root, t.timestamp, t.height, net_target);

        Ok(Job {
            id,
            height: t.height,
            prev_hash,
            header,
            seed,
            net_target,
            txs,
            reward,
            clean,
            created: Instant::now(),
        })
    }

    pub fn header_with_nonce(&self, nonce: u64) -> BlockHeader {
        let mut h = self.header.clone();
        h.nonce = nonce;
        h
    }

    /// Canonical header bytes with `nonce = 0`: what miners hash after
    /// writing their nonce at [`NONCE_OFFSET`].
    pub fn header_bytes(&self) -> Vec<u8> {
        self.header.canonical_bytes()
    }

    pub fn block(&self, nonce: u64) -> Block {
        Block {
            header: self.header_with_nonce(nonce),
            transactions: self.txs.clone(),
            validator_signatures: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn template() -> Template {
        Template {
            height: 7,
            prev_hash: hex::encode([1u8; 32]),
            difficulty_target: hex::encode({
                let mut b = [0u8; 32];
                (U256::MAX >> 15).to_big_endian(&mut b);
                b
            }),
            seed_hash: hex::encode([2u8; 32]),
            transactions: vec![],
            coinbase_value: 431_253_168,
            timestamp: 1_700_000_000_000,
        }
    }

    #[test]
    fn builds_a_block_with_the_pool_coinbase() {
        let job = Job::from_template(&template(), 1, [9u8; 20], true).unwrap();
        assert_eq!(job.txs.len(), 1);
        assert!(job.txs[0].is_coinbase());
        assert_eq!(job.txs[0].outputs[0].recipient_hash, [9u8; 20]);
        assert_eq!(job.txs[0].outputs[0].amount, 431_253_168);
        assert_eq!(job.header.merkle_root, Block::merkle_root_of(&job.txs));
        assert_eq!(job.block(5).header.nonce, 5);
    }

    #[test]
    fn nonce_sits_at_the_documented_offset() {
        let job = Job::from_template(&template(), 1, [9u8; 20], false).unwrap();
        let nonce: u64 = (3u64 << NONCE_SLOT_SHIFT) | 0xABCD;
        let mut patched = job.header_bytes();
        patched[NONCE_OFFSET..NONCE_OFFSET + 8].copy_from_slice(&nonce.to_le_bytes());
        assert_eq!(patched, job.header_with_nonce(nonce).canonical_bytes());
    }

    #[test]
    fn rejects_malformed_templates() {
        let mut t = template();
        t.prev_hash = "zz".into();
        assert!(Job::from_template(&t, 1, [0; 20], true).is_err());
        let mut t = template();
        t.difficulty_target = hex::encode([0u8; 32]);
        assert!(Job::from_template(&t, 1, [0; 20], true).is_err());
        let mut t = template();
        t.transactions = vec!["00".into()];
        assert!(Job::from_template(&t, 1, [0; 20], true).is_err());
    }
}
