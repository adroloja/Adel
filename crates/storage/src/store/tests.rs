//! End-to-end chain rules: every block here is really mined with RandomX on a
//! test genesis of trivial difficulty.

use std::time::{SystemTime, UNIX_EPOCH};

use adel_consensus::pow::miner::{mine_block, MinerConfig};
use adel_core::{
    params::{block_reward, COINBASE_MATURITY, TARGET_BLOCK_TIME_MS},
    transaction::{Transaction, TxInput, TxOutput, TxSignature},
};
use adel_crypto::{DilithiumPublicKey, KeyPair};
use tempfile::TempDir;

use super::*;

const CHAIN: u32 = 7;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn hash20(kp: &KeyPair) -> [u8; 20] {
    DilithiumPublicKey(kp.public_key.clone()).address_hash()
}

struct Chain {
    _dir: TempDir,
    db: ChainDB,
    genesis: Block,
    miner: KeyPair,
    /// Every header mined so far, to derive the target of any branch.
    headers: std::cell::RefCell<HashMap<[u8; 32], BlockHeader>>,
}

fn test_genesis() -> Block {
    let txs = vec![Transaction::coinbase(0, 1_000, [0u8; 20])];
    let header = BlockHeader::new_pow(
        [0u8; 32],
        Block::merkle_root_of(&txs),
        now_ms() - 3_600_000,
        0,
        U256::MAX >> 2,
    );
    Block { header, transactions: txs, validator_signatures: vec![] }
}

fn chain() -> Chain {
    let dir = TempDir::new().unwrap();
    let db = ChainDB::open(dir.path(), CHAIN).unwrap();
    let genesis = test_genesis();
    db.init_genesis(&genesis).unwrap();
    let headers = HashMap::from([(genesis.hash(), genesis.header.clone())]).into();
    Chain { _dir: dir, db, genesis, miner: KeyPair::generate(), headers }
}

impl Chain {
    /// Mine a child of `parent` paying `coinbase_value` to `to`.
    fn mine_with(&self, parent: &Block, txs: Vec<Transaction>, coinbase_value: u64, to: [u8; 20]) -> Block {
        let height = parent.height() + 1;
        let mut all = vec![Transaction::coinbase(height as u32, coinbase_value, to)];
        all.extend(txs);
        let mut ancestors = vec![parent.header.clone()];
        while ancestors.last().unwrap().height > 0 {
            let prev = ancestors.last().unwrap().prev_hash;
            ancestors.push(self.headers.borrow()[&prev].clone());
        }
        ancestors.reverse();
        let mut header = BlockHeader::new_pow(
            parent.hash(),
            Block::merkle_root_of(&all),
            parent.header.timestamp + TARGET_BLOCK_TIME_MS,
            height,
            adel_consensus::pow::expected_target(&ancestors, height).unwrap(),
        );
        let (_stop, rx) = tokio::sync::watch::channel(false);
        let cfg = MinerConfig { num_threads: 1, key_block_hash: Hash256(self.genesis.hash()), fast: false };
        mine_block(&mut header, &cfg, &rx).expect("solution");
        self.headers.borrow_mut().insert(header.hash(), header.clone());
        Block { header, transactions: all, validator_signatures: vec![] }
    }

    fn mine(&self, parent: &Block, txs: Vec<Transaction>) -> Block {
        let reward = block_reward(parent.height() + 1)
            + txs.iter().map(|t| t.fee_miner()).sum::<u64>();
        self.mine_with(parent, txs, reward, hash20(&self.miner))
    }

    fn accept(&self, block: &Block) -> AdelResult<Accepted> {
        self.db.accept_block(block, now_ms())
    }

    /// Extend the chain until the first mined coinbase is spendable.
    fn mature(&self) -> (Block, Vec<Block>) {
        let mut blocks = vec![self.mine(&self.genesis, vec![])];
        self.accept(&blocks[0]).unwrap();
        for _ in 0..COINBASE_MATURITY {
            let next = self.mine(blocks.last().unwrap(), vec![]);
            self.accept(&next).unwrap();
            blocks.push(next);
        }
        (blocks[0].clone(), blocks)
    }

    fn utxo_total(&self) -> u64 {
        let cf = self.db.cf(CF_UTXO);
        self.db
            .db
            .iterator_cf(&cf, rocksdb::IteratorMode::Start)
            .map(|item| de::<UtxoEntry>(&item.unwrap().1).unwrap().output.amount)
            .sum()
    }
}

/// Spend output 0 of `source`'s coinbase into `outputs`, signed by `signer`.
fn spend(source: &Block, signer: &KeyPair, outputs: Vec<TxOutput>, fee: u64, chain_id: u32) -> Transaction {
    let owner = source.transactions[0].outputs[0].recipient_hash;
    let input = TxInput {
        prev_tx_hash: source.transactions[0].txid(),
        prev_output_idx: 0,
        sequence: u32::MAX,
        pubkey_hash: owner,
        reserved: 0,
    };
    let mut tx = Transaction::new(vec![input], outputs, fee);
    let sig = signer.sign(&tx.sighash(chain_id));
    tx.signatures.push(TxSignature::new_dilithium3(signer.public_key.clone(), sig.0));
    tx
}

fn value(block: &Block) -> u64 {
    block.transactions[0].outputs[0].amount
}

fn assert_rejected(c: &Chain, tip: &Block, tx: Transaction) {
    let height = c.db.get_chain_height();
    let block = c.mine(tip, vec![tx]);
    assert!(c.accept(&block).is_err(), "block must be rejected");
    assert_eq!(c.db.get_chain_height(), height);
    assert_eq!(c.utxo_total(), c.db.get_total_supply_mined());
}

#[test]
fn honest_spend_is_accepted_and_supply_matches_utxos() {
    let c = chain();
    let (first, blocks) = c.mature();
    let bob = KeyPair::generate();
    let tx = spend(&first, &c.miner, vec![TxOutput::new(value(&first) - 1_000, hash20(&bob))], 1_000, CHAIN);
    let block = c.mine(blocks.last().unwrap(), vec![tx]);
    assert!(matches!(c.accept(&block).unwrap(), Accepted::Tip { .. }));
    assert_eq!(c.db.get_balance_for_address(&hash20(&bob)).unwrap(), value(&first) - 1_000);
    assert_eq!(c.utxo_total(), c.db.get_total_supply_mined());
    assert!(matches!(c.accept(&block).unwrap(), Accepted::Duplicate));
}

#[test]
fn attacks_on_spending_rules_are_rejected() {
    let c = chain();
    let (first, blocks) = c.mature();
    let tip = blocks.last().unwrap().clone();
    let mallory = KeyPair::generate();
    let all = value(&first) - 1_000;
    let to_mallory = |amount| vec![TxOutput::new(amount, hash20(&mallory))];

    // No witness at all.
    let mut unsigned = spend(&first, &c.miner, to_mallory(all), 1_000, CHAIN);
    unsigned.signatures.clear();
    assert_rejected(&c, &tip, unsigned);

    // Signed by someone who does not own the output.
    assert_rejected(&c, &tip, spend(&first, &mallory, to_mallory(all), 1_000, CHAIN));

    // More out than in.
    assert_rejected(&c, &tip, spend(&first, &c.miner, to_mallory(value(&first) * 1_000), 1_000, CHAIN));

    // Declared fee larger than the real one.
    assert_rejected(&c, &tip, spend(&first, &c.miner, to_mallory(all), 5_000_000, CHAIN));

    // Signature made for another network.
    assert_rejected(&c, &tip, spend(&first, &c.miner, to_mallory(all), 1_000, CHAIN + 1));

    // Outputs altered after signing.
    let mut tampered = spend(&first, &c.miner, vec![TxOutput::new(all, hash20(&c.miner))], 1_000, CHAIN);
    tampered.outputs[0].recipient_hash = hash20(&mallory);
    assert_rejected(&c, &tip, tampered);

    // Immature coinbase.
    let young = blocks[blocks.len() - 2].clone();
    assert_rejected(&c, &tip, spend(&young, &c.miner, to_mallory(value(&young) - 1_000), 1_000, CHAIN));

    // Same output twice in one block.
    let a = spend(&first, &c.miner, to_mallory(all), 1_000, CHAIN);
    let b = spend(&first, &c.miner, vec![TxOutput::new(all, hash20(&c.miner))], 1_000, CHAIN);
    let block = c.mine(&tip, vec![a.clone(), b.clone()]);
    assert!(c.accept(&block).is_err());

    // Same output in two different blocks.
    let spent_once = c.mine(&tip, vec![a]);
    c.accept(&spent_once).unwrap();
    assert_rejected(&c, &spent_once, b);
}

#[test]
fn inflated_and_overflowing_coinbases_are_rejected() {
    let c = chain();
    let too_much = c.mine_with(&c.genesis, vec![], block_reward(1) + 1, [1u8; 20]);
    assert!(c.accept(&too_much).is_err());

    let mut overflow = c.mine(&c.genesis, vec![]);
    overflow.transactions[0].outputs = vec![TxOutput::new(u64::MAX, [1; 20]), TxOutput::new(2, [1; 20])];
    assert!(c.accept(&overflow).is_err());
    assert_eq!(c.db.get_chain_height(), 0);
}

#[test]
fn a_block_cannot_be_mutated_without_changing_its_hash() {
    let c = chain();
    let block = c.mine(&c.genesis, vec![]);
    let mut mutated = block.clone();
    mutated.transactions[0].coinbase_data.as_mut().unwrap().message = b"other".to_vec();
    assert_eq!(mutated.hash(), block.hash());
    assert!(c.accept(&mutated).is_err());
    // The genuine block is still accepted afterwards.
    assert!(matches!(c.accept(&block).unwrap(), Accepted::Tip { .. }));
}

#[test]
fn heavier_branch_reorganises_and_restores_spent_outputs() {
    let c = chain();
    let (first, blocks) = c.mature();
    let fork = blocks.last().unwrap().clone();
    let bob = KeyPair::generate();
    let tx = spend(&first, &c.miner, vec![TxOutput::new(value(&first) - 1_000, hash20(&bob))], 1_000, CHAIN);
    let main = c.mine(&fork, vec![tx]);
    c.accept(&main).unwrap();

    // A competing block of equal work does not displace the first one seen.
    let side1 = c.mine_with(&fork, vec![], block_reward(fork.height() + 1), [2; 20]);
    assert!(matches!(c.accept(&side1).unwrap(), Accepted::SideChain));
    assert_eq!(c.db.best_hash().unwrap().unwrap().0, main.hash());

    let side2 = c.mine(&side1, vec![]);
    match c.accept(&side2).unwrap() {
        Accepted::Tip { connected, disconnected } => {
            assert_eq!((connected.len(), disconnected.len()), (2, 1));
        }
        other => panic!("expected a reorg, got {other:?}"),
    }
    assert_eq!(c.db.best_hash().unwrap().unwrap().0, side2.hash());
    assert_eq!(c.db.get_balance_for_address(&hash20(&bob)).unwrap(), 0);
    assert!(c.db.get_utxo(&first.transactions[0].txid().0, 0).unwrap().is_some());
    assert!(c.db.get_block_by_hash(&main.hash()).unwrap().is_none());
    assert_eq!(c.utxo_total(), c.db.get_total_supply_mined());

    // And back again, re-applying the spend.
    let main2 = c.mine(&main, vec![]);
    c.accept(&main2).unwrap();
    let main3 = c.mine(&main2, vec![]);
    c.accept(&main3).unwrap();
    assert_eq!(c.db.best_hash().unwrap().unwrap().0, main3.hash());
    assert_eq!(c.db.get_balance_for_address(&hash20(&bob)).unwrap(), value(&first) - 1_000);
    assert_eq!(c.utxo_total(), c.db.get_total_supply_mined());
}

#[test]
fn invalid_heavier_branch_leaves_the_chain_untouched() {
    let c = chain();
    let a1 = c.mine(&c.genesis, vec![]);
    c.accept(&a1).unwrap();

    // b2 spends an immature coinbase, so the whole switch must be refused.
    let b1 = c.mine_with(&c.genesis, vec![], block_reward(1), hash20(&c.miner));
    c.accept(&b1).unwrap();
    let bad = spend(&b1, &c.miner, vec![TxOutput::new(value(&b1) - 1_000, [3; 20])], 1_000, CHAIN);
    let b2 = c.mine(&b1, vec![bad]);
    assert!(c.accept(&b2).is_err());

    assert_eq!(c.db.best_hash().unwrap().unwrap().0, a1.hash());
    assert_eq!(c.utxo_total(), c.db.get_total_supply_mined());
}

#[test]
fn orphans_and_foreign_genesis_are_refused() {
    let c = chain();
    let b1 = c.mine(&c.genesis, vec![]);
    let b2 = c.mine(&b1, vec![]);
    assert!(matches!(c.accept(&b2), Err(AdelError::UnknownParent)));
    assert!(c.db.init_genesis(&c.genesis).is_ok());
    let mut other = test_genesis();
    other.header.timestamp += 1;
    assert!(c.db.init_genesis(&other).is_err());
}

#[test]
fn address_index_returns_every_output_of_that_address_only() {
    let c = chain();
    let mut tip = c.genesis.clone();
    for _ in 0..3 {
        tip = c.mine(&tip, vec![]);
        c.accept(&tip).unwrap();
    }
    assert_eq!(c.db.get_utxos_for_address(&hash20(&c.miner)).unwrap().len(), 3);
    assert_eq!(c.db.get_utxos_for_address(&[9; 20]).unwrap().len(), 0);
}

#[test]
fn a_checkpoint_shuts_out_a_heavier_history() {
    let mut c = chain();
    let ours = c.mine(&c.genesis, vec![]);
    c.accept(&ours).unwrap();
    c.db.set_checkpoints(vec![(1, ours.hash())]).unwrap();

    // The attacker's branch is rejected at the checkpoint, however long it gets.
    let theirs = c.mine_with(&c.genesis, vec![], block_reward(1), [2; 20]);
    assert!(c.accept(&theirs).is_err());
    let longer = c.mine(&theirs, vec![]);
    assert!(matches!(c.accept(&longer), Err(AdelError::UnknownParent)));
    assert_eq!(c.db.best_hash().unwrap().unwrap().0, ours.hash());

    // A stored chain that contradicts a new checkpoint is reported.
    assert!(c.db.set_checkpoints(vec![(1, theirs.hash())]).is_err());
}
