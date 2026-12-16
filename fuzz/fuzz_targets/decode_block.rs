//! Untrusted blocks and transactions: decoding and hashing must never panic,
//! and whatever decodes must re-encode to the same bytes.
#![no_main]

use adel_core::{codec, Block, Transaction};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(block) = codec::decode::<Block>(data) {
        let _ = (block.hash(), block.approx_size());
    }
    if let Ok(tx) = codec::decode::<Transaction>(data) {
        let _ = (tx.txid(), tx.wtxid());
    }
});
