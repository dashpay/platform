use super::super::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
use super::{breadcrumb_decisions, PlatformWalletError, ScanTally};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::Network;
use std::collections::BTreeMap;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

fn test_master() -> ExtendedPrivKey {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    ExtendedPrivKey::new_master(Network::Testnet, &*seed).unwrap()
}

fn ecdsa_auth_key(id: KeyID, data: Vec<u8>) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(data),
        disabled_at: None,
    })
}

fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
    let mut map = BTreeMap::new();
    for k in keys {
        map.insert(k.id(), k);
    }
    Identity::V0(IdentityV0 {
        id: Identifier::from([0x42; 32]),
        public_keys: map,
        balance: 0,
        revision: 0,
    })
}

#[test]
fn breadcrumb_decisions_emits_for_every_reproducible_key() {
    let master = test_master();
    let wallet_id = [0xAB; 32];
    let identity_index = 0u32;

    let mut scalars = BTreeMap::new();
    let mut keys = Vec::new();
    for key_id in 0u32..5 {
        let kp = derive_ecdsa_identity_auth_keypair_from_master(
            &master,
            Network::Testnet,
            identity_index,
            key_id,
        )
        .unwrap();
        keys.push(ecdsa_auth_key(key_id, kp.public_key.to_vec()));
        scalars.insert(key_id, kp.private_key);
    }
    let identity = identity_with_keys(keys);

    let decisions = breadcrumb_decisions(
        &identity,
        identity_index,
        wallet_id,
        Network::Testnet,
        &scalars,
    );
    assert_eq!(decisions.len(), 5);
    for decision in &decisions {
        assert_eq!(
            decision.breadcrumb,
            Some((wallet_id, identity_index, decision.key.id())),
            "key {} must be breadcrumbed",
            decision.key.id()
        );
    }
}

#[test]
fn breadcrumb_decisions_leaves_non_reproducible_key_watch_only() {
    let master = test_master();
    let wallet_id = [0xAB; 32];

    let kp0 =
        derive_ecdsa_identity_auth_keypair_from_master(&master, Network::Testnet, 0, 0).unwrap();
    // A foreign pubkey for key_id 1 (derived at an unrelated slot) — the
    // seed candidate at (0, 1) won't reproduce it.
    let kp_foreign =
        derive_ecdsa_identity_auth_keypair_from_master(&master, Network::Testnet, 9, 9).unwrap();
    let kp1_candidate =
        derive_ecdsa_identity_auth_keypair_from_master(&master, Network::Testnet, 0, 1).unwrap();

    let mut scalars = BTreeMap::new();
    scalars.insert(0u32, kp0.private_key);
    scalars.insert(1u32, kp1_candidate.private_key);

    let identity = identity_with_keys(vec![
        ecdsa_auth_key(0, kp0.public_key.to_vec()),
        ecdsa_auth_key(1, kp_foreign.public_key.to_vec()),
    ]);
    let decisions = breadcrumb_decisions(&identity, 0, wallet_id, Network::Testnet, &scalars);
    let by_id: BTreeMap<KeyID, &crate::changeset::KeyWithBreadcrumb> =
        decisions.iter().map(|d| (d.key.id(), d)).collect();
    assert_eq!(by_id[&0].breadcrumb, Some((wallet_id, 0, 0)));
    assert_eq!(by_id[&1].breadcrumb, None);
}

#[test]
fn breadcrumb_decisions_matches_hash160_key() {
    use dpp::util::hash::ripemd160_sha256;

    let master = test_master();
    let wallet_id = [0xAB; 32];
    let kp =
        derive_ecdsa_identity_auth_keypair_from_master(&master, Network::Testnet, 0, 0).unwrap();
    let hash = ripemd160_sha256(&kp.public_key).to_vec();

    let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(hash),
        disabled_at: None,
    });

    let mut scalars = BTreeMap::new();
    scalars.insert(0u32, kp.private_key);
    let identity = identity_with_keys(vec![key]);

    let decisions = breadcrumb_decisions(&identity, 0, wallet_id, Network::Testnet, &scalars);
    assert_eq!(decisions[0].breadcrumb, Some((wallet_id, 0, 0)));
}

/// Decide key ownership from the candidate's compressed PUBLIC key alone,
/// reproducing `IdentityPublicKey::validate_private_key_bytes` without the
/// secret scalar: an `ECDSA_SECP256K1` key matches when the on-chain data
/// equals the 33-byte compressed pubkey; an `ECDSA_HASH160` key matches
/// when `ripemd160_sha256` of that pubkey equals the on-chain 20-byte
/// hash. Any other key type (BLS/EdDSA, or an uncompressed ECDSA key the
/// wallet never derives) never matches.
fn pubkey_reproduces(on_chain_key: &IdentityPublicKey, candidate_pubkey: &[u8; 33]) -> bool {
    use dpp::util::hash::ripemd160_sha256;
    match on_chain_key.key_type() {
        KeyType::ECDSA_SECP256K1 => on_chain_key.data().as_slice() == candidate_pubkey.as_slice(),
        KeyType::ECDSA_HASH160 => {
            ripemd160_sha256(candidate_pubkey.as_slice()).as_slice()
                == on_chain_key.data().as_slice()
        }
        _ => false,
    }
}

#[test]
fn pubkey_verify_matches_scalar_verify_for_every_key() {
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::util::hash::ripemd160_sha256;

    let master = test_master();
    let network = Network::Testnet;
    let identity_index = 0u32;

    // key_id 1 derives the pubkey behind the on-chain HASH160 key; key_id 9'/9
    // is an unrelated slot standing in for a FOREIGN key the wallet can't own.
    let kp1 = derive_ecdsa_identity_auth_keypair_from_master(&master, network, 0, 1).unwrap();
    let kp_foreign =
        derive_ecdsa_identity_auth_keypair_from_master(&master, network, 9, 9).unwrap();
    let kp0 = derive_ecdsa_identity_auth_keypair_from_master(&master, network, 0, 0).unwrap();

    let hash160_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(ripemd160_sha256(&kp1.public_key).to_vec()),
        disabled_at: None,
    });

    // (on-chain key, the (0, key_id) slot whose candidate is checked, expected).
    let cases: Vec<(IdentityPublicKey, u32, bool)> = vec![
        (ecdsa_auth_key(0, kp0.public_key.to_vec()), 0, true),
        (hash160_key, 1, true),
        (ecdsa_auth_key(2, kp_foreign.public_key.to_vec()), 2, false),
    ];

    for (on_chain_key, key_id, expected) in &cases {
        let candidate = derive_ecdsa_identity_auth_keypair_from_master(
            &master,
            network,
            identity_index,
            *key_id,
        )
        .unwrap();

        let scalar_decision = on_chain_key
            .validate_private_key_bytes(&candidate.private_key, network)
            .unwrap_or(false);
        let pubkey_decision = pubkey_reproduces(on_chain_key, &candidate.public_key);

        assert_eq!(
            scalar_decision, pubkey_decision,
            "pubkey-verify diverged from scalar-verify for key {key_id}"
        );
        assert_eq!(
            pubkey_decision, *expected,
            "unexpected ownership decision for key {key_id}"
        );
    }
}

fn probe_failure() -> dash_sdk::Error {
    dash_sdk::Error::Generic("dapi unreachable".to_string())
}

/// Drive a whole scan through the same `ScanTally` production uses, one
/// probe outcome per element, stopping at the gap limit exactly as
/// `discover_inner`'s loop does. `Some(())` is a sighting, `None` a
/// confirmed miss, `Err` an unanswered probe.
fn run_scan(
    gap_limit: u32,
    outcomes: impl IntoIterator<Item = Result<Option<()>, ()>>,
) -> ScanTally {
    let mut tally = ScanTally::default();
    // Index-carrying like the production loop, which probes from
    // `start_index` upward — the harness scans from 0, so the element
    // position IS the index.
    for (index, outcome) in outcomes.into_iter().enumerate() {
        if !tally.should_continue(gap_limit) {
            break;
        }
        let index = index as u32;
        match outcome {
            Ok(Some(())) => tally.record_sighting(),
            Ok(None) => tally.record_miss(),
            Err(()) => tally.record_failure(index, probe_failure()),
        }
    }
    tally
}

#[test]
fn scan_that_never_reached_platform_is_not_trustworthy() {
    let tally = run_scan(5, [Err(()), Err(()), Err(()), Err(()), Err(())]);
    assert_eq!(tally.failed_probes, 5);
    assert_eq!(tally.identities_seen, 0);
    assert!(!tally.is_trustworthy());
}

#[test]
fn a_scan_that_found_something_despite_a_failed_probe_is_trustworthy_but_incomplete() {
    let tally = run_scan(5, [Ok(Some(())), Err(()), Ok(None), Ok(None), Ok(None)]);

    assert!(tally.is_trustworthy());
    let verdict = tally.verdict(0, 5);
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![1]);
    assert_eq!(verdict.probed_through, 5);
}

#[test]
fn a_fully_answered_scan_produces_a_complete_verdict() {
    let tally = run_scan(
        5,
        [
            Ok(Some(())),
            Ok(None),
            Ok(None),
            Ok(None),
            Ok(None),
            Ok(None),
        ],
    );

    let verdict = tally.verdict(0, 6);
    assert!(verdict.complete);
    assert!(verdict.failed_indices.is_empty());
}

#[test]
fn a_scan_that_reached_nobody_records_every_failed_index() {
    let tally = run_scan(3, [Err(()), Err(()), Err(())]);

    let verdict = tally.verdict(0, 3);
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![0, 1, 2]);
}

#[test]
fn scan_with_every_probe_answered_empty_is_trustworthy() {
    let tally = run_scan(5, [Ok(None), Ok(None), Ok(None), Ok(None), Ok(None)]);
    assert_eq!(tally.failed_probes, 0);
    assert!(tally.is_trustworthy());
}

#[test]
fn scan_that_found_something_is_trustworthy_despite_failures() {
    let tally = run_scan(
        5,
        [Ok(Some(())), Err(()), Ok(None), Err(()), Ok(None), Ok(None)],
    );
    assert_eq!(tally.identities_seen, 1);
    assert_eq!(tally.failed_probes, 2);
    assert!(tally.is_trustworthy());
}

#[test]
fn rescan_of_a_known_identity_is_trustworthy_despite_a_later_failure() {
    let tally = run_scan(
        5,
        [Ok(Some(())), Err(()), Err(()), Err(()), Err(()), Err(())],
    );
    assert_eq!(tally.identities_seen, 1);
    assert!(tally.failed_probes > 0);
    assert!(tally.is_trustworthy());
}

#[test]
fn a_sighting_resets_the_consecutive_miss_run() {
    let tally = run_scan(3, [Ok(None), Ok(None), Ok(Some(())), Ok(None), Ok(None)]);
    assert_eq!(tally.identities_seen, 1);
    assert_eq!(tally.consecutive_misses, 2);
    assert!(tally.should_continue(3));
}

#[test]
fn unanswered_probes_still_terminate_the_scan() {
    let tally = run_scan(3, [Err(()), Err(()), Err(()), Err(()), Err(())]);
    assert!(!tally.should_continue(3));
    assert_eq!(tally.failed_probes, 3);
}

#[test]
fn incomplete_error_carries_the_probe_failure_as_its_source() {
    use std::error::Error as _;

    let tally = run_scan(2, [Err(()), Err(())]);
    let error = tally.into_incomplete_error(0, 2);
    match &error {
        PlatformWalletError::IdentityDiscoveryIncomplete {
            start_index,
            probed,
            failed_probes,
            source,
        } => {
            assert_eq!(*start_index, 0);
            assert_eq!(*probed, 2);
            assert_eq!(*failed_probes, 2);
            std::assert_matches!(**source, dash_sdk::Error::Generic(_));
        }
        other => panic!("expected IdentityDiscoveryIncomplete, got {other:?}"),
    }
    assert!(error.source().is_some());
    assert!(error.to_string().contains("dapi unreachable"));
}

// -----------------------------------------------------------------------
// Local faults: the scan aborted by something on THIS device rather than
// by an unanswered probe.
// -----------------------------------------------------------------------

#[test]
fn a_locally_aborted_scan_is_never_complete() {
    let mut tally = run_scan(5, [Ok(Some(())), Ok(None)]);
    // Fault on the index the walk stopped at, exactly as `discover_inner`
    // records it.
    tally.record_local_fault(2);

    let verdict = tally.verdict(0, 3);
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![2]);
    assert_eq!(verdict.probed_through, 3);
}

#[test]
fn an_abort_is_merged_with_the_unanswered_probes() {
    let mut tally = run_scan(5, [Ok(Some(())), Err(()), Ok(None)]);
    tally.record_local_fault(3);

    let verdict = tally.verdict(0, 4);
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![1, 3]);
    assert_eq!(tally.failed_probes, 1);
}

#[test]
fn an_abort_at_an_already_unanswered_index_is_not_duplicated() {
    let mut tally = run_scan(5, [Err(())]);
    tally.record_local_fault(0);

    assert_eq!(tally.verdict(0, 1).failed_indices, vec![0]);
}

#[tokio::test]
async fn a_local_fault_mid_scan_replaces_a_stale_complete_verdict() {
    use crate::changeset::IdentityScanStateEntry;
    use crate::wallet::identity::network::IdentityDiscoveryOptions;

    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;

    assert!(!wallet.state().await.wallet().has_seed());

    // The state the defect preserves: a wallet whose last scan answered
    // everything, so the next launch takes the shortcut.
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .record_identity_scan(wallet_id, IdentityScanStateEntry::completed(0, 9));
    }
    {
        let wm = manager.wallet_manager.read().await;
        assert!(!wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .identity_scan_is_incomplete(&wallet_id));
    }

    let err = wallet
        .identity()
        .discover(IdentityDiscoveryOptions {
            start_index: Some(0),
            gap_limit: 5,
        })
        .await
        .expect_err("the resident derive cannot work for a seedless wallet");
    assert!(
        !matches!(err, PlatformWalletError::IdentityDiscoveryIncomplete { .. }),
        "precondition: this must be a LOCAL fault, not an unanswered probe: {err:?}"
    );

    let wm = manager.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let verdict = info
        .identity_manager
        .identity_scan_state(&wallet_id)
        .expect("a verdict must have been published on the fault path");
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![0]);
    assert!(info
        .identity_manager
        .identity_scan_is_incomplete(&wallet_id));
}

#[tokio::test]
async fn a_spent_enrichment_deadline_does_not_cut_the_scan() {
    use crate::wallet::identity::network::IdentityDiscoveryOptions;

    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;

    // Already in the past, so every enrichment iteration would stop on its
    // first check. The scan must be untouched by it.
    let spent = std::time::Instant::now() - std::time::Duration::from_secs(1);

    // The result itself is the mock's business — what matters is what the
    // scan recorded on its way through.
    let _ = wallet
        .identity()
        .discover_until(
            IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 2,
            },
            Some(spent),
        )
        .await;

    let wm = manager.wallet_manager.read().await;
    let verdict = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .identity_scan_state(&wallet_id)
        .expect("the scan published a verdict despite the spent enrichment deadline")
        .clone();
    assert_eq!(verdict.probed_from, 0);
    assert!(verdict.probed_through > 0);
}
