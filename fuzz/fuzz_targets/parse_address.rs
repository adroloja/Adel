//! Addresses come from users, config files and RPC clients.
#![no_main]

use adel_core::Address;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    if let Ok(address) = Address::from_bech32(text) {
        assert_eq!(Address::from_bech32(&address.to_bech32()).ok(), Some(address));
    }
});
