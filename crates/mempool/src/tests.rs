use std::collections::HashMap;

use adel_core::{
    params::CHAIN_ID_TESTNET,
    transaction::{TxInput, TxOutput, TxSignature},
    Hash256, UtxoEntry,
};
use adel_crypto::{DilithiumPublicKey, KeyPair};

use super::*;

const HEIGHT: u64 = 100;

struct Fixture {
    pool: Mempool,
    key: KeyPair,
    utxos: HashMap<OutPoint, UtxoEntry>,
}

impl Fixture {
    fn new() -> Self {
        Fixture {
            pool: Mempool::new(CHAIN_ID_TESTNET),
            key: KeyPair::generate(),
            utxos: HashMap::new(),
        }
    }

    fn owner(&self) -> [u8; 20] {
        DilithiumPublicKey(self.key.public_key.clone()).address_hash()
    }

    /// A confirmed 1,000,000 sat output owned by the fixture key.
    fn fund(&mut self, seed: u64) -> OutPoint {
        let op = (Hash256::digest(&seed.to_le_bytes()), 0);
        let output = TxOutput::new(1_000_000, self.owner());
        self.utxos.insert(op, UtxoEntry { output, height: 1, coinbase: false });
        op
    }

    fn tx(&self, op: OutPoint, fee: u64) -> Transaction {
        let input = TxInput {
            prev_tx_hash: op.0,
            prev_output_idx: op.1,
            sequence: u32::MAX,
            pubkey_hash: self.owner(),
            reserved: 0,
        };
        let mut tx = Transaction::new(vec![input], vec![TxOutput::new(1_000_000 - fee, [7; 20])], fee);
        let sig = self.key.sign(&tx.sighash(CHAIN_ID_TESTNET));
        tx.signatures.push(TxSignature::new_dilithium3(self.key.public_key.clone(), sig.0));
        tx
    }

    fn submit(&self, tx: Transaction) -> Result<TxId, MempoolError> {
        self.pool.submit(tx, 1_000, HEIGHT, &self.utxos)
    }
}

#[test]
fn accepts_a_correctly_signed_spend() {
    let mut f = Fixture::new();
    let op = f.fund(1);
    let id = f.submit(f.tx(op, 2_000)).unwrap();
    assert!(f.pool.contains(&id));
    assert!(matches!(f.submit(f.tx(op, 2_000)), Err(MempoolError::AlreadyKnown) | Err(MempoolError::RbfFeeTooLow { .. })));
}

#[test]
fn rejects_unsigned_foreign_and_tampered_transactions() {
    let mut f = Fixture::new();
    let op = f.fund(1);

    let mut unsigned = f.tx(op, 2_000);
    unsigned.signatures.clear();
    assert!(matches!(f.submit(unsigned), Err(MempoolError::Invalid(_))));

    let thief = Fixture { pool: f.pool.clone(), key: KeyPair::generate(), utxos: HashMap::new() };
    assert!(matches!(f.submit(thief.tx(op, 2_000)), Err(MempoolError::Invalid(_))));

    let mut tampered = f.tx(op, 2_000);
    tampered.outputs[0].recipient_hash = [8; 20];
    assert!(matches!(f.submit(tampered), Err(MempoolError::Invalid(_))));
    assert!(f.pool.is_empty());
}

#[test]
fn rejects_missing_utxo_low_fee_and_coinbase() {
    let mut f = Fixture::new();
    let op = f.fund(1);
    let ghost = (Hash256::digest(b"ghost"), 0);
    assert!(matches!(f.submit(f.tx(ghost, 2_000)), Err(MempoolError::Invalid(_))));
    assert!(matches!(f.submit(f.tx(op, 1)), Err(MempoolError::FeeTooLow { .. })));
    let cb = Transaction::coinbase(1, 5, [0; 20]);
    assert!(matches!(f.submit(cb), Err(MempoolError::CoinbaseRejected)));
}

#[test]
fn replace_by_fee_needs_a_ten_percent_bump() {
    let mut f = Fixture::new();
    let op = f.fund(1);
    let first = f.submit(f.tx(op, 10_000)).unwrap();
    assert!(matches!(f.submit(f.tx(op, 10_500)), Err(MempoolError::RbfFeeTooLow { .. })));
    let second = f.submit(f.tx(op, 20_000)).unwrap();
    assert!(!f.pool.contains(&first) && f.pool.contains(&second));
    assert_eq!(f.pool.len(), 1);
}

#[test]
fn revalidate_drops_transactions_whose_input_was_spent() {
    let mut f = Fixture::new();
    let (a, b) = (f.fund(1), f.fund(2));
    let spent = f.submit(f.tx(a, 2_000)).unwrap();
    let kept = f.submit(f.tx(b, 2_000)).unwrap();
    f.utxos.remove(&a); // a different transaction spending `a` was mined
    f.pool.revalidate(HEIGHT + 1, &f.utxos);
    assert!(!f.pool.contains(&spent) && f.pool.contains(&kept));
}

#[test]
fn selection_is_by_fee_rate_and_respects_the_size_budget() {
    let mut f = Fixture::new();
    for (seed, fee) in [(1, 2_000), (2, 10_000), (3, 4_000)] {
        let op = f.fund(seed);
        f.submit(f.tx(op, fee)).unwrap();
    }
    let fees: Vec<u64> = f.pool.select_transactions(usize::MAX, None).iter().map(|t| t.fee).collect();
    assert_eq!(fees, [10_000, 4_000, 2_000]);
    let one = f.pool.select_transactions(usize::MAX, None)[0].approx_size();
    assert_eq!(f.pool.select_transactions(one * 2, None).len(), 2);
}

#[test]
fn expired_transactions_are_evicted() {
    let mut f = Fixture::new();
    let op = f.fund(1);
    f.submit(f.tx(op, 2_000)).unwrap();
    f.pool.evict_expired(1_000 + MEMPOOL_TTL_SECS);
    assert_eq!(f.pool.len(), 1);
    f.pool.evict_expired(1_000 + MEMPOOL_TTL_SECS + 1);
    assert_eq!(f.pool.len(), 0);
}
