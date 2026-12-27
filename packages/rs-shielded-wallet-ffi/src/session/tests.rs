use dashcore::Network;

use dpp::address_funds::{OrchardAddress, PlatformAddress};
use platform_wallet::wallet::shielded::{ShieldedActivityKind, ShieldedActivityStatus};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use zeroize::Zeroizing;

use super::{
    create_transfer, derive_shielded_address_from_seed, derive_viewing_key, destination_text,
    is_valid_address, new_proposal_id, parse_credits, parse_network, quote_after, seed_of,
    shielded_recipient, status_text, take_proposal, wallet_directory, Proposal, Quote,
    SessionError, SESSIONS,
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
    assert_eq!(
        parse_network("devnet:mezcal"),
        Ok((Network::Devnet, Some("mezcal".to_string())))
    );
}

#[test]
fn should_refuse_a_network_it_does_not_know() {
    assert!(parse_network("Mainnet").is_err());
    assert!(parse_network("regtest").is_err());
    assert!(parse_network("devnet").is_err());
    assert!(parse_network("devnet:").is_err());
    // The quorum provider's own rule, so a name accepted here is one a wallet can be opened on.
    for name in ["../alpha", "alpha_beta", "-alpha", "mainnet"] {
        assert!(parse_network(&format!("devnet:{name}")).is_err(), "{name}");
    }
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
    let address =
        derive_shielded_address_from_seed(Zeroizing::new(PHRASE.into()), "testnet".into(), 0)
            .expect("derivation succeeds");
    assert_eq!(address, TESTNET_ADDRESS);
}

#[test]
fn should_derive_another_address_for_another_account_and_network() {
    let account_one =
        derive_shielded_address_from_seed(Zeroizing::new(PHRASE.into()), "testnet".into(), 1)
            .expect("derivation succeeds");
    assert_ne!(account_one, TESTNET_ADDRESS);
    let mainnet =
        derive_shielded_address_from_seed(Zeroizing::new(PHRASE.into()), "mainnet".into(), 0)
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
    let key = derive_viewing_key(Zeroizing::new(PHRASE.into()), "testnet".into())
        .expect("derivation succeeds");
    assert_eq!(key.len(), 192);
    assert!(hex::decode(&key).is_ok());
    let mainnet = derive_viewing_key(Zeroizing::new(PHRASE.into()), "mainnet".into())
        .expect("derivation succeeds");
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

/// A transparent Platform address of [`PHRASE`] on testnet.
const TESTNET_PLATFORM_ADDRESS: &str = "tdash1kzfj6fvrpza60u6m9u2nhzkthey68v7cqg2u9ymk";

#[test]
fn should_show_a_transfer_destination_as_a_shielded_address() {
    let raw = OrchardAddress::from_bech32m_string(TESTNET_ADDRESS)
        .expect("a shielded address")
        .to_raw_bytes();
    assert_eq!(
        destination_text(ShieldedActivityKind::Sent, &raw, Network::Testnet),
        TESTNET_ADDRESS
    );
}

#[test]
fn should_show_an_unshield_destination_as_a_platform_address() {
    let bytes = PlatformAddress::from_bech32m_string(TESTNET_PLATFORM_ADDRESS)
        .expect("a platform address")
        .to_bytes();
    assert_eq!(
        destination_text(ShieldedActivityKind::Unshield, &bytes, Network::Testnet),
        TESTNET_PLATFORM_ADDRESS
    );
}

#[test]
fn should_show_a_withdrawal_destination_as_a_core_address() {
    // Pay to public key hash, for the hash of twenty 0x11 bytes.
    let mut script = vec![0x76, 0xa9, 0x14];
    script.extend([0x11; 20]);
    script.extend([0x88, 0xac]);
    let text = destination_text(ShieldedActivityKind::Withdrawal, &script, Network::Testnet);
    assert!(
        text.starts_with('y'),
        "a testnet pay to public key hash address, got {text}"
    );
    let mainnet = destination_text(ShieldedActivityKind::Withdrawal, &script, Network::Mainnet);
    assert!(
        mainnet.starts_with('X'),
        "a mainnet pay to public key hash address, got {mainnet}"
    );
}

#[test]
fn should_show_bytes_that_are_no_address_as_hex() {
    assert_eq!(
        destination_text(ShieldedActivityKind::Sent, &[1, 2, 3], Network::Testnet),
        "010203"
    );
    assert_eq!(
        destination_text(ShieldedActivityKind::Unshield, &[0xff; 4], Network::Testnet),
        "ffffffff"
    );
    assert_eq!(
        destination_text(ShieldedActivityKind::Withdrawal, &[0x6a], Network::Testnet),
        "6a"
    );
    // A kind this library never sends: its bytes are an id, not an address.
    assert_eq!(
        destination_text(
            ShieldedActivityKind::TokenPurchase,
            &[0xab; 2],
            Network::Testnet
        ),
        "abab"
    );
}

fn folder(network: Network, devnet: Option<&str>, alias: &str) -> Result<String, String> {
    wallet_directory(Path::new("/wallets"), network, devnet, alias)
        .map(|path| path.display().to_string())
}

#[test]
fn should_give_each_network_and_alias_its_own_folder() {
    assert_eq!(
        folder(Network::Mainnet, None, "main"),
        Ok("/wallets/mainnet/main".into())
    );
    assert_eq!(
        folder(Network::Testnet, None, "main"),
        Ok("/wallets/testnet/main".into())
    );
    assert_eq!(
        folder(Network::Devnet, Some("alpha"), "main"),
        Ok("/wallets/devnet-alpha/main".into())
    );
    assert_ne!(
        folder(Network::Devnet, Some("alpha"), "main"),
        folder(Network::Devnet, Some("beta"), "main")
    );
}

#[test]
fn should_refuse_an_alias_that_is_not_one_folder_name() {
    for alias in ["", ".", "..", "a/b", "/etc", "a/", "a/.", "./a", "../a"] {
        assert!(folder(Network::Testnet, None, alias).is_err(), "{alias:?}");
    }
    assert!(folder(Network::Testnet, None, "my wallet.1").is_ok());
}

#[test]
fn should_never_give_two_proposals_one_id() {
    let ids: HashSet<String> = (0..100)
        .map(|_| new_proposal_id().expect("random bytes"))
        .collect();
    assert_eq!(ids.len(), 100);
}

#[tokio::test]
async fn should_not_call_a_transfer_unsent_while_its_wallet_is_opening() {
    let _opening = SESSIONS.reserve("reopening").expect("a free alias");
    let seed = Zeroizing::new(PHRASE.to_string());
    let result = create_transfer("reopening".into(), "p-1".into(), seed).await;
    assert!(
        matches!(result, Err(SessionError::MaybeSent(_))),
        "{result:?}"
    );
}

fn proposal(amount: u64) -> Proposal {
    Proposal {
        to_address: TESTNET_ADDRESS.into(),
        recipient: [0; 43],
        amount,
        memo: [0; 36],
        fee: 1,
        plan_digest: [0; 32],
    }
}

#[test]
fn should_give_a_waiting_proposal_out_only_once() {
    let mut quotes = HashMap::from([("p".to_string(), Quote::Waiting(proposal(7)))]);
    assert_eq!(
        take_proposal(&mut quotes, "p", PHRASE)
            .ok()
            .map(|(p, _)| p.amount),
        Some(7)
    );
    assert!(matches!(
        take_proposal(&mut quotes, "p", PHRASE),
        Err(SessionError::MaybeSent(_))
    ));
}

#[test]
fn should_keep_a_proposal_only_while_the_wallet_would_still_send_it() {
    let not_sent = |retryable| SessionError::NotSent {
        reason: "the notes changed".into(),
        retryable,
    };
    assert!(matches!(
        quote_after(&not_sent(true), proposal(7)),
        Some(Quote::Waiting(_))
    ));
    let refused = quote_after(&not_sent(false), proposal(7)).expect("an answer to keep");
    let mut quotes = HashMap::from([("p".to_string(), refused)]);
    // However often it is asked, it was not sent.
    for _ in 0..2 {
        assert_eq!(
            take_proposal(&mut quotes, "p", PHRASE).err(),
            Some(not_sent(false))
        );
    }
}

#[test]
fn should_forget_a_proposal_that_may_have_been_sent() {
    let maybe_sent = SessionError::MaybeSent("no answer".into());
    assert!(quote_after(&maybe_sent, proposal(7)).is_none());
}

#[test]
fn should_name_every_history_status() {
    let names = [
        ShieldedActivityStatus::Pending,
        ShieldedActivityStatus::Confirmed,
        ShieldedActivityStatus::Failed,
        ShieldedActivityStatus::Unknown,
    ]
    .map(status_text);
    assert_eq!(names, ["PENDING", "CONFIRMED", "FAILED", "UNKNOWN"]);
}

#[test]
fn should_read_one_devnet_from_every_spelling_of_its_name() {
    assert_eq!(parse_network("devnet:Alpha"), parse_network("devnet:alpha"));
}

#[test]
fn should_keep_a_proposal_whose_mnemonic_was_wrong() {
    let mut quotes = HashMap::from([("p".to_string(), Quote::Waiting(proposal(7)))]);
    assert!(matches!(
        take_proposal(&mut quotes, "p", "not a mnemonic"),
        Err(SessionError::NotSent { .. })
    ));
    assert!(take_proposal(&mut quotes, "p", PHRASE).is_ok());
    // Once it is gone, a wrong mnemonic does not make it unsent.
    assert!(matches!(
        take_proposal(&mut quotes, "p", "not a mnemonic"),
        Err(SessionError::MaybeSent(_))
    ));
}
