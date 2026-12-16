//! Every message a peer can send.
#![no_main]

use adel_core::codec;
use adel_network::{
    behaviour::{SyncRequest, SyncResponse},
    protocol::{TxAnnouncement, WireBftVote},
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = codec::decode::<SyncRequest>(data);
    let _ = codec::decode::<SyncResponse>(data);
    let _ = codec::decode::<TxAnnouncement>(data);
    let _ = codec::decode::<WireBftVote>(data);
});
