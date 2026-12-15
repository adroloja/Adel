//! Pure wallet logic (no UI, no network): amounts, fees, address checks.

use adel_core::{params::{CHAIN_ID_TESTNET}, Address};

pub const SATS_PER_ADEL: u64 = 100_000_000;
/// This build talks to the testnet only (mainnet has not launched).
pub const CHAIN_ID: u32 = CHAIN_ID_TESTNET;
/// Approximate size of a transaction with one input (ML-DSA key + signature).
const TX_BASE_BYTES: u64 = 600;
const TX_INPUT_BYTES: u64 = 1952 + 3309 + 96;
/// Relay floor of the node, in satoshis per 1,000 bytes.
pub const MIN_RELAY_FEE_PER_KB: u64 = 100;

/// Parse a decimal ADEL amount into satoshis, exactly (no floating point).
pub fn parse_adel(text: &str) -> Result<u64, String> {
    let t = text.trim().replace(',', ".");
    let bad = || format!("'{text}' is not a valid ADEL amount (max 8 decimals)");
    let (whole, frac) = t.split_once('.').unwrap_or((t.as_str(), ""));
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || frac.len() > 8 || !digits(whole) || !digits(frac) {
        return Err(bad());
    }
    let whole: u64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| bad())? };
    let frac: u64 = format!("{frac:0<8}").parse().map_err(|_| bad())?;
    whole.checked_mul(SATS_PER_ADEL).and_then(|w| w.checked_add(frac)).ok_or_else(bad)
}

/// `123456789` -> `"1.23456789"`.
pub fn format_adel(sat: u64) -> String {
    format!("{}.{:08}", sat / SATS_PER_ADEL, sat % SATS_PER_ADEL)
}

/// Fee for a transaction with `inputs` inputs when the pool's cheapest
/// transaction pays `pool_min_rate` sat/KB. A 50 % margin keeps it relayable
/// if the pool fills up while the user confirms.
pub fn estimate_fee(inputs: usize, pool_min_rate: u64) -> u64 {
    let size = TX_BASE_BYTES + TX_INPUT_BYTES * inputs.max(1) as u64;
    let rate = pool_min_rate.max(MIN_RELAY_FEE_PER_KB);
    (size * rate).div_ceil(1000).saturating_mul(3).div_ceil(2).max(1_000)
}

/// Validate a testnet address typed or pasted by the user; returns its 20-byte hash.
pub fn parse_recipient(text: &str) -> Result<[u8; 20], String> {
    let t = text.trim();
    let addr = Address::from_bech32(t).map_err(|_| "That is not a valid ADEL address".to_string())?;
    if addr.is_mainnet() {
        return Err("This is a mainnet address; this wallet is connected to the testnet".into());
    }
    Ok(addr.hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_exact() {
        assert_eq!(parse_adel("1").unwrap(), 100_000_000);
        assert_eq!(parse_adel("0.00000001").unwrap(), 1);
        assert_eq!(parse_adel("12,5").unwrap(), 1_250_000_000);
        assert_eq!(parse_adel(".5").unwrap(), 50_000_000);
        assert!(parse_adel("0.000000001").is_err());
        assert!(parse_adel("-1").is_err());
        assert!(parse_adel("1e3").is_err());
        assert!(parse_adel("").is_err());
        assert!(parse_adel("999999999999999").is_err());
        assert_eq!(format_adel(parse_adel("4.31253168").unwrap()), "4.31253168");
    }

    #[test]
    fn fee_scales_with_inputs_and_pool_pressure() {
        let one = estimate_fee(1, 0);
        assert!(one >= 1_000);
        assert!(estimate_fee(3, 0) > one);
        assert!(estimate_fee(1, 3_697) > one);
        // Always above the node's relay floor for the real size.
        let size = TX_BASE_BYTES + TX_INPUT_BYTES;
        assert!(one >= (size * MIN_RELAY_FEE_PER_KB).div_ceil(1000));
    }

    #[test]
    fn recipient_must_be_a_testnet_address() {
        let kp = adel_crypto::KeyPair::generate();
        let t = Address::from_pubkey_testnet(&kp.public_key);
        let m = Address::from_pubkey(&kp.public_key);
        assert_eq!(parse_recipient(&t.to_bech32()).unwrap(), t.hash);
        assert!(parse_recipient(&format!("  {}  ", t.to_bech32())).is_ok());
        assert!(parse_recipient(&m.to_bech32()).unwrap_err().contains("mainnet"));
        assert!(parse_recipient("tadel1notanaddress").is_err());
        assert!(parse_recipient("").is_err());
    }
}
