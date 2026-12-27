use dashcore::Network;

use super::{
    derive_shielded_address_from_seed, derive_viewing_key, is_valid_address, parse_credits,
    parse_network, seed_of, shielded_recipient,
};

const PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

/// The address the wallet library binds for [`PHRASE`], account 0, on testnet, read from a wallet
/// opened on testnet.
const TESTNET_ADDRESS: &str =
    "tdash1zpdju89tuvwdlkgtmy04yr7ux9jdarq6xl34yt7xdsn3j57z93nefj6fam5epkel8rxd6gcjdwrtc";

#[test]
fn should_name_the_networks_a_host_can_open() {
    assert_eq!(parse_network("mainnet"), Ok((Network::Mainnet, None)));
    assert_eq!(parse_network("testnet"), Ok((Network::Testnet, None)));
    assert_eq!(parse_network("regtest"), Ok((Network::Regtest, None)));
    assert_eq!(
        parse_network("devnet:mezcal"),
        Ok((Network::Devnet, Some("mezcal".to_string())))
    );
}

#[test]
fn should_refuse_a_network_it_does_not_know() {
    assert!(parse_network("Mainnet").is_err());
    assert!(parse_network("devnet").is_err());
    assert!(parse_network("devnet:").is_err());
    assert!(parse_network("").is_err());
}

#[test]
fn should_read_the_same_seed_from_a_phrase_and_from_its_hex() {
    let from_phrase = seed_of(PHRASE).expect("a valid phrase");
    let from_hex = seed_of(&hex::encode(&from_phrase[..])).expect("128 hex digits");
    assert_eq!(from_phrase[..], from_hex[..]);
    let padded = seed_of(&format!("  {PHRASE}\n")).expect("surrounding space is trimmed");
    assert_eq!(from_phrase[..], padded[..]);
}

#[test]
fn should_refuse_a_phrase_that_is_not_a_mnemonic() {
    assert!(seed_of("abandon abandon abandon").is_err());
    assert!(seed_of("").is_err());
    // 64 hex digits are a 32-byte value, not a 64-byte seed, and not a phrase either.
    assert!(seed_of(&"ab".repeat(32)).is_err());
}

#[test]
fn should_derive_the_address_the_wallet_binds() {
    let address = derive_shielded_address_from_seed(PHRASE.into(), "testnet".into(), 0)
        .expect("derivation succeeds");
    assert_eq!(address, TESTNET_ADDRESS);
}

#[test]
fn should_derive_another_address_for_another_account_and_network() {
    let account_one = derive_shielded_address_from_seed(PHRASE.into(), "testnet".into(), 1)
        .expect("derivation succeeds");
    assert_ne!(account_one, TESTNET_ADDRESS);
    let mainnet = derive_shielded_address_from_seed(PHRASE.into(), "mainnet".into(), 0)
        .expect("derivation succeeds");
    assert!(mainnet.starts_with("dash1"));
}

#[test]
fn should_accept_a_shielded_address_only_on_its_own_network() {
    assert!(is_valid_address(TESTNET_ADDRESS.into(), "testnet".into()));
    assert!(!is_valid_address(TESTNET_ADDRESS.into(), "mainnet".into()));
    assert!(!is_valid_address(TESTNET_ADDRESS.into(), "nonet".into()));
    assert!(shielded_recipient(TESTNET_ADDRESS, Network::Mainnet).is_err());
}

#[test]
fn should_refuse_an_address_that_is_not_shielded() {
    // A transparent Platform address of the same network.
    let transparent = "tdash1kzfj6fvrpza60u6m9u2nhzkthey68v7cqg2u9ymk";
    assert!(!is_valid_address(transparent.into(), "testnet".into()));
    assert!(!is_valid_address("not an address".into(), "testnet".into()));
    assert!(!is_valid_address(String::new(), "testnet".into()));
}

#[test]
fn should_give_a_viewing_key_of_96_bytes() {
    let key = derive_viewing_key(PHRASE.into(), "testnet".into()).expect("derivation succeeds");
    assert_eq!(key.len(), 192);
    assert!(hex::decode(&key).is_ok());
    let mainnet = derive_viewing_key(PHRASE.into(), "mainnet".into()).expect("derivation succeeds");
    assert_ne!(key, mainnet);
}

#[test]
fn should_read_an_amount_only_as_whole_credits_above_zero() {
    assert_eq!(parse_credits("1"), Ok(1));
    assert_eq!(parse_credits("18446744073709551615"), Ok(u64::MAX));
    assert!(parse_credits("0").is_err());
    assert!(parse_credits("1.5").is_err());
    assert!(parse_credits("-1").is_err());
    assert!(parse_credits("18446744073709551616").is_err());
    assert!(parse_credits("").is_err());
}
