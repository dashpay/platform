use super::{
    super::{
        identity_handle::{derive_identity_key_from_seed, derive_identity_private_key_from_seed},
        master_key_lookup::test_support::{
            bip32_identity, expect_hash160_holders_at_index, expect_hash_only_holders_at_index,
            expect_index_lookups, expect_one_index_lookup, forget_top_up_accounts,
            hash160_identity, hashed_composite_identity, planted_hash160_identity,
            post_quantum_identity, restored_wallet, too_many_hash160_holders,
        },
    },
    breadcrumb_decisions, IdentityDiscoveryOptions, PlatformWalletError, ScanTally,
};
use crate::{
    changeset::{IdentityKeyDerivationIndices, KeyWithBreadcrumb},
    test_support::prelude::*,
};
use dash_sdk::platform::identity_keys::{NEW_IDENTITY_KEYS, NEW_IDENTITY_MASTER_KEY_TYPE};
use dash_sdk::query_types::IdentityNonceFetcher;
use dpp::{identity::KeyID, util::hash::ripemd160_sha256};
use key_wallet::{Seed, Wallet};
use zeroize::Zeroizing;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

fn test_seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("")
}

fn derived_key_data(key_type: KeyType, identity_index: u32, key_index: u32) -> Vec<u8> {
    derive_identity_key_from_seed(
        &test_seed(),
        Network::Testnet,
        key_type,
        identity_index,
        key_index,
    )
    .unwrap()
    .public_key_data
}

fn auth_key(id: KeyID, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: BinaryData::new(data),
        disabled_at: None,
    })
}

fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
    let mut map = BTreeMap::new();
    for k in keys {
        map.insert(k.id(), k);
    }
    fixtures::identity(Identifier::from([0x42; 32]), map)
}

fn seed_candidates(
    identity: &Identity,
    identity_index: u32,
) -> BTreeMap<KeyID, Zeroizing<Vec<u8>>> {
    identity
        .public_keys()
        .iter()
        .filter_map(|(key_id, key)| {
            derive_identity_private_key_from_seed(
                &test_seed(),
                Network::Testnet,
                key.key_type(),
                identity_index,
                *key_id,
            )
            .ok()
            .map(|private_key| (*key_id, private_key))
        })
        .collect()
}

fn by_id(decisions: &[KeyWithBreadcrumb]) -> BTreeMap<KeyID, &KeyWithBreadcrumb> {
    decisions.iter().map(|d| (d.key.id(), d)).collect()
}

#[test]
fn breadcrumb_decisions_emits_for_every_reproducible_key() {
    let wallet_id = [0xAB; 32];
    let identity_index = 0u32;

    let keys = (0u32..5)
        .map(|key_id| {
            auth_key(
                key_id,
                KeyType::ECDSA_SECP256K1,
                derived_key_data(KeyType::ECDSA_SECP256K1, identity_index, key_id),
            )
        })
        .collect();
    let identity = identity_with_keys(keys);

    let decisions = breadcrumb_decisions(
        &identity,
        identity_index,
        wallet_id,
        Network::Testnet,
        &seed_candidates(&identity, identity_index),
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
fn should_breadcrumb_a_post_quantum_key_the_wallet_derives_at_its_slot() {
    let wallet_id = [0xAB; 32];
    let identity_index = 1u32;
    let identity = identity_with_keys(vec![
        auth_key(
            0,
            KeyType::ECDSA_SECP256K1,
            derived_key_data(KeyType::ECDSA_SECP256K1, identity_index, 0),
        ),
        auth_key(
            1,
            KeyType::ML_DSA_65,
            derived_key_data(KeyType::ML_DSA_65, identity_index, 1),
        ),
        auth_key(
            2,
            KeyType::SLH_DSA_SHA2_128S,
            derived_key_data(KeyType::SLH_DSA_SHA2_128S, identity_index, 2),
        ),
        auth_key(
            3,
            KeyType::ML_DSA_65_HASH256,
            derived_key_data(KeyType::ML_DSA_65_HASH256, identity_index, 3),
        ),
        auth_key(
            4,
            KeyType::ML_DSA_44,
            derived_key_data(KeyType::ML_DSA_44, identity_index, 4),
        ),
        auth_key(
            5,
            KeyType::ML_DSA_65,
            derived_key_data(KeyType::ML_DSA_65, identity_index, 9),
        ),
    ]);

    let decisions = breadcrumb_decisions(
        &identity,
        identity_index,
        wallet_id,
        Network::Testnet,
        &seed_candidates(&identity, identity_index),
    );
    let by_id = by_id(&decisions);
    for key_id in 0..5 {
        assert_eq!(
            by_id[&key_id].breadcrumb,
            Some((wallet_id, identity_index, key_id))
        );
    }
    assert_eq!(by_id[&5].breadcrumb, None);
}

#[test]
fn should_breadcrumb_ml_kem_p384_and_composite_keys_the_wallet_derives_at_their_slot() {
    let wallet_id = [0xAB; 32];
    let identity_index = 1u32;
    let key_of = |id: KeyID, purpose: Purpose, key_type: KeyType, slot: u32| {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: derived_key_data(key_type, identity_index, slot).into(),
            disabled_at: None,
        })
    };
    let identity = identity_with_keys(vec![
        key_of(0, Purpose::ENCRYPTION, KeyType::ML_KEM_768, 0),
        key_of(1, Purpose::DECRYPTION, KeyType::ML_KEM_1024, 1),
        key_of(2, Purpose::AUTHENTICATION, KeyType::ECDSA_P384, 2),
        key_of(3, Purpose::TRANSFER, KeyType::ML_DSA_65_ECDSA_P384, 3),
        key_of(4, Purpose::AUTHENTICATION, KeyType::ECDSA_P384, 9),
    ]);

    let decisions = breadcrumb_decisions(
        &identity,
        identity_index,
        wallet_id,
        Network::Testnet,
        &seed_candidates(&identity, identity_index),
    );
    let by_id = by_id(&decisions);
    for key_id in 0..4 {
        assert_eq!(
            by_id[&key_id].breadcrumb,
            Some((wallet_id, identity_index, key_id))
        );
    }
    assert_eq!(by_id[&4].breadcrumb, None);
}

#[test]
fn should_leave_a_bls_key_watch_only() {
    let wallet_id = [0xAB; 32];
    let identity = identity_with_keys(vec![auth_key(
        0,
        KeyType::BLS12_381,
        derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0),
    )]);
    let candidates = seed_candidates(&identity, 0);
    assert!(candidates.is_empty());
    let decisions = breadcrumb_decisions(&identity, 0, wallet_id, Network::Testnet, &candidates);
    assert_eq!(decisions[0].breadcrumb, None);
}

#[test]
fn breadcrumb_decisions_leaves_non_reproducible_key_watch_only() {
    let wallet_id = [0xAB; 32];
    let identity = identity_with_keys(vec![
        auth_key(
            0,
            KeyType::ECDSA_SECP256K1,
            derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0),
        ),
        auth_key(
            1,
            KeyType::ECDSA_SECP256K1,
            derived_key_data(KeyType::ECDSA_SECP256K1, 9, 9),
        ),
    ]);
    let decisions = breadcrumb_decisions(
        &identity,
        0,
        wallet_id,
        Network::Testnet,
        &seed_candidates(&identity, 0),
    );
    let by_id = by_id(&decisions);
    assert_eq!(by_id[&0].breadcrumb, Some((wallet_id, 0, 0)));
    assert_eq!(by_id[&1].breadcrumb, None);
}

#[test]
fn breadcrumb_decisions_matches_hash160_key() {
    let wallet_id = [0xAB; 32];
    let hash = ripemd160_sha256(&derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0)).to_vec();
    let identity = identity_with_keys(vec![auth_key(0, KeyType::ECDSA_HASH160, hash)]);

    let decisions = breadcrumb_decisions(
        &identity,
        0,
        wallet_id,
        Network::Testnet,
        &seed_candidates(&identity, 0),
    );
    assert_eq!(decisions[0].breadcrumb, Some((wallet_id, 0, 0)));
}

#[test]
fn breadcrumb_decision_matches_dpp_ownership_for_every_key() {
    use dpp::dashcore::crypto::ecdsa::EcdsaPublicKey;
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;

    let network = Network::Testnet;
    let identity_index = 0u32;
    let wallet_id = [0xAB; 32];
    let uncompressed = |compressed: Vec<u8>| {
        EcdsaPublicKey::from_bytes(&compressed)
            .unwrap()
            .to_uncompressed()
            .to_vec()
    };

    let cases: Vec<(IdentityPublicKey, bool)> = vec![
        (
            auth_key(
                0,
                KeyType::ECDSA_SECP256K1,
                derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0),
            ),
            true,
        ),
        (
            auth_key(
                1,
                KeyType::ECDSA_HASH160,
                ripemd160_sha256(&derived_key_data(KeyType::ECDSA_SECP256K1, 0, 1)).to_vec(),
            ),
            true,
        ),
        (
            auth_key(
                2,
                KeyType::ML_DSA_65,
                derived_key_data(KeyType::ML_DSA_65, 0, 2),
            ),
            true,
        ),
        (
            auth_key(
                3,
                KeyType::ECDSA_SECP256K1,
                derived_key_data(KeyType::ECDSA_SECP256K1, 9, 9),
            ),
            false,
        ),
        (
            auth_key(
                4,
                KeyType::ECDSA_SECP256K1,
                uncompressed(derived_key_data(KeyType::ECDSA_SECP256K1, 0, 4)),
            ),
            true,
        ),
        (
            auth_key(
                5,
                KeyType::ECDSA_SECP256K1,
                uncompressed(derived_key_data(KeyType::ECDSA_SECP256K1, 9, 9)),
            ),
            false,
        ),
    ];

    let identity = identity_with_keys(cases.iter().map(|(key, _)| key.clone()).collect());
    let decisions = breadcrumb_decisions(
        &identity,
        identity_index,
        wallet_id,
        network,
        &seed_candidates(&identity, identity_index),
    );
    let by_id = by_id(&decisions);

    for (on_chain_key, expected) in &cases {
        let candidate = derive_identity_key_from_seed(
            &test_seed(),
            network,
            on_chain_key.key_type(),
            identity_index,
            on_chain_key.id(),
        )
        .unwrap();

        let dpp_decision = on_chain_key
            .validate_private_key_slice(&candidate.private_key, network)
            .unwrap_or(false);
        let discovery_decision = by_id[&on_chain_key.id()].breadcrumb.is_some();

        assert_eq!(
            discovery_decision,
            dpp_decision,
            "discovery diverged from dpp for key {}",
            on_chain_key.id()
        );
        assert_eq!(
            dpp_decision,
            *expected,
            "unexpected ownership decision for key {}",
            on_chain_key.id()
        );
        if on_chain_key.data().len() == candidate.public_key_data.len() {
            assert_eq!(
                candidate.public_key_data.as_slice() == on_chain_key.data().as_slice(),
                dpp_decision,
                "the key data comparison diverged for key {}",
                on_chain_key.id()
            );
        }
    }
}

fn probe_failure() -> dash_sdk::Error {
    dash_sdk::Error::Generic("dapi unreachable".to_string())
}

fn run_scan(
    gap_limit: u32,
    outcomes: impl IntoIterator<Item = Result<Option<()>, ()>>,
) -> ScanTally {
    let mut tally = ScanTally::default();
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
            assert_matches!(**source, dash_sdk::Error::Generic(_));
        }
        other => panic!("expected IdentityDiscoveryIncomplete, got {other:?}"),
    }
    assert!(error.source().is_some());
    assert!(error.to_string().contains("dapi unreachable"));
}

#[test]
fn a_locally_aborted_scan_is_never_complete() {
    let mut tally = run_scan(5, [Ok(Some(())), Ok(None)]);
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
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;

    assert!(!wallet.state().await.wallet().has_seed());

    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .record_identity_scan(wallet_id, IdentityScanStateEntry::completed(0, 9));
    }
    {
        let wm = manager.wallet_manager.read().await;
        assert!(!wm
            .info(&wallet_id)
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
        .unwrap_err();
    assert!(
        !matches!(err, PlatformWalletError::IdentityDiscoveryIncomplete { .. }),
        "precondition: this must be a LOCAL fault, not an unanswered probe: {err:?}"
    );

    let wm = manager.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let verdict = info
        .identity_manager
        .identity_scan_state(&wallet_id)
        .unwrap();
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![0]);
    assert!(info
        .identity_manager
        .identity_scan_is_incomplete(&wallet_id));
}

#[tokio::test]
async fn a_spent_enrichment_deadline_does_not_cut_the_scan() {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;

    let spent = std::time::Instant::now() - Duration::from_secs(1);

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
        .info(&wallet_id)
        .identity_manager
        .identity_scan_state(&wallet_id)
        .expect("the scan published a verdict despite the spent enrichment deadline")
        .clone();
    assert_eq!(verdict.probed_from, 0);
    assert!(verdict.probed_through > 0);
}

#[tokio::test]
async fn should_discover_identities_registered_with_post_quantum_and_secp256k1_master_keys() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let post_quantum = post_quantum_identity(&SEED, network, 0, 0x65);
    let bip32 = bip32_identity(&SEED, network, 1, 0x01);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        network,
        0,
        &[(NEW_IDENTITY_MASTER_KEY_TYPE, post_quantum.clone())],
    )
    .await;
    expect_index_lookups(
        &mut sdk,
        &SEED,
        network,
        1,
        &[(KeyType::ECDSA_SECP256K1, bip32.clone())],
    )
    .await;
    for empty_index in [2, 3] {
        expect_index_lookups(&mut sdk, &SEED, network, empty_index, &[]).await;
    }
    let (wallet, store) = restored_wallet(sdk, &SEED, network).await;
    let wallet_id = wallet.wallet_id();

    let discovered = wallet
        .identity()
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: None,
                gap_limit: 2,
            },
            &SEED,
        )
        .await
        .unwrap();
    assert_eq!(
        discovered
            .iter()
            .map(|identity| identity.id())
            .collect::<Vec<_>>(),
        vec![post_quantum.id(), bip32.id()]
    );

    let wm = wallet.identity().core.wallet_manager.read().await;
    let manager = &wm.info(&wallet_id).identity_manager;
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 0),
        Some(post_quantum.id())
    );
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 1),
        Some(bip32.id())
    );
    let verdict = manager.identity_scan_state(&wallet_id).unwrap();
    assert!(verdict.complete, "{verdict:?}");
    assert_eq!((verdict.probed_from, verdict.probed_through), (0, 4));
    // The scan for top-ups made before the restore needs each found identity's account.
    let top_up_accounts: Vec<_> = [0, 1]
        .map(|index| AccountType::IdentityTopUp {
            registration_index: ChildIndex::new_const(index),
        })
        .to_vec();
    assert_eq!(
        wm.info(&wallet_id)
            .core_wallet
            .accounts
            .identity_topup
            .values()
            .map(|account| account.managed_account_type().to_account_type())
            .collect::<Vec<_>>(),
        top_up_accounts
    );
    drop(wm);

    let stored = store.take();
    let resident = Wallet::from_seed(
        Seed::new(SEED),
        network,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    assert_eq!(
        stored
            .iter()
            .flat_map(|changeset| &changeset.account_registrations)
            .map(|entry| (entry.account_type, entry.account_xpub))
            .collect::<Vec<_>>(),
        top_up_accounts
            .iter()
            .map(|account| {
                let path = account.derivation_path(network);
                (
                    *account,
                    resident.derive_extended_public_key(&path).unwrap(),
                )
            })
            .collect::<Vec<_>>()
    );
    forget_top_up_accounts(&wallet).await;
    let found_again = wallet
        .identity()
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 2,
            },
            &SEED,
        )
        .await
        .unwrap();
    assert!(found_again.is_empty(), "the wallet knows both identities");
    assert_eq!(
        store
            .take()
            .iter()
            .flat_map(|changeset| &changeset.account_registrations)
            .map(|entry| entry.account_type)
            .collect::<Vec<_>>(),
        top_up_accounts
    );
    let upserts: BTreeMap<_, _> = stored
        .iter()
        .filter_map(|changeset| changeset.identity_keys.as_ref())
        .flat_map(|keys| keys.upserts.iter())
        .collect();
    for key_id in 0..4 {
        let row = upserts[&(post_quantum.id(), key_id)];
        assert_eq!(
            row.public_key.key_type(),
            NEW_IDENTITY_KEYS[key_id as usize].2
        );
        assert_eq!(
            row.derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index: key_id,
            })
        );
    }
    assert_eq!(
        upserts[&(bip32.id(), 0)].derivation_indices,
        Some(IdentityKeyDerivationIndices {
            identity_index: 1,
            key_index: 0,
        })
    );
}

/// An identity of an older Dash Evo Tool is found and can sign with the keys the seed gives. One
/// that names the wallet's key but holds a key of someone else is not taken, and its index counts
/// as used: the scan goes on past it.
#[tokio::test]
async fn should_discover_an_identity_that_holds_hashes_of_the_seeds_keys() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let own = hash160_identity(&SEED, network, 0, 0x01);
    let planted = planted_hash160_identity(&SEED, network, 1, 0x02);
    let mut sdk = dash_sdk::Sdk::new_mock();
    for (index, holder) in [(0, &own), (1, &planted)] {
        let holders = std::slice::from_ref(holder);
        expect_hash160_holders_at_index(&mut sdk, &SEED, network, index, holders).await;
    }
    expect_index_lookups(&mut sdk, &SEED, network, 2, &[]).await;
    let (wallet, store) = restored_wallet(sdk, &SEED, network).await;
    let wallet_id = wallet.wallet_id();

    let discovered = wallet
        .identity()
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: None,
                gap_limit: 1,
            },
            &SEED,
        )
        .await
        .unwrap();

    assert_eq!(
        discovered
            .iter()
            .map(|found| found.id())
            .collect::<Vec<_>>(),
        vec![own.id()]
    );
    let loaded = wallet
        .identity()
        .load_identity_by_index_from_seed(1, &SEED)
        .await;
    assert_matches!(loaded, Err(PlatformWalletError::InvalidIdentityData(message))
        if message.contains("names this wallet's master key"));
    let wm = wallet.identity().core.wallet_manager.read().await;
    let manager = &wm.info(&wallet_id).identity_manager;
    assert_eq!(manager.identity_id_at_index(&wallet_id, 1), None);
    let verdict = manager.identity_scan_state(&wallet_id).unwrap();
    assert!(verdict.complete, "{verdict:?}");
    assert_eq!((verdict.probed_from, verdict.probed_through), (0, 3));
    drop(wm);
    let derived_at: Vec<_> = store
        .take()
        .iter()
        .filter_map(|changeset| changeset.identity_keys.as_ref())
        .flat_map(|keys| keys.upserts.values())
        .map(|row| row.derivation_indices)
        .collect();
    let at = |key_index| {
        Some(IdentityKeyDerivationIndices {
            identity_index: 0,
            key_index,
        })
    };
    assert_eq!(derived_at, vec![at(0), at(1)]);
}

/// Someone else's identity at index 0 goes on with the search, and is no sighting that lets a scan
/// with an unanswered lookup, here of index 1, say that the wallet has no identity.
#[tokio::test]
async fn should_not_trust_a_scan_for_an_index_someone_else_uses() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let planted = planted_hash160_identity(&SEED, network, 0, 0x02);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_hash160_holders_at_index(&mut sdk, &SEED, network, 0, &[planted]).await;
    let (wallet, _) = restored_wallet(sdk, &SEED, network).await;

    let scan = wallet
        .identity()
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: None,
                gap_limit: 1,
            },
            &SEED,
        )
        .await;

    assert_matches!(
        scan,
        Err(PlatformWalletError::IdentityDiscoveryIncomplete {
            probed: 2,
            failed_probes: 1,
            ..
        })
    );
}

#[tokio::test]
async fn should_not_count_an_index_as_empty_while_a_lookup_went_unanswered() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_one_index_lookup(&mut sdk, &SEED, network, 0, KeyType::ECDSA_SECP256K1, None).await;
    let (wallet, _) = restored_wallet(sdk, &SEED, network).await;
    let wallet_id = wallet.wallet_id();

    let result = wallet
        .identity()
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 1,
            },
            &SEED,
        )
        .await;
    assert_matches!(
        result,
        Err(PlatformWalletError::IdentityDiscoveryIncomplete {
            failed_probes: 1,
            ..
        })
    );
    let wm = wallet.identity().core.wallet_manager.read().await;
    let verdict = wm
        .info(&wallet_id)
        .identity_manager
        .identity_scan_state(&wallet_id)
        .unwrap()
        .clone();
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![0]);
}

#[tokio::test]
async fn should_keep_the_identity_held_at_an_index_on_a_rescan() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let post_quantum = post_quantum_identity(&SEED, network, 0, 0x65);
    let bip32 = bip32_identity(&SEED, network, 0, 0x01);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        network,
        0,
        &[
            (NEW_IDENTITY_MASTER_KEY_TYPE, post_quantum.clone()),
            (KeyType::ECDSA_SECP256K1, bip32.clone()),
        ],
    )
    .await;
    expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
    let (wallet, _) = restored_wallet(sdk, &SEED, network).await;
    let wallet_id = wallet.wallet_id();
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity_unstored(bip32.clone(), 0, wallet_id)
            .unwrap();
    }

    let discovered = wallet
        .identity()
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 1,
            },
            &SEED,
        )
        .await
        .unwrap();
    assert!(discovered.is_empty(), "no identity is new: {discovered:?}");

    let wm = wallet.identity().core.wallet_manager.read().await;
    let manager = &wm.info(&wallet_id).identity_manager;
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 0),
        Some(bip32.id())
    );
    assert!(manager.identity(&post_quantum.id()).is_none());
    assert!(manager.identity_scan_state(&wallet_id).unwrap().complete);
}

/// A rescan is a proved read of an identity the wallet already holds: the identity's next
/// transition signs past what another client did with it meanwhile (#7686).
#[tokio::test]
async fn should_sign_past_another_clients_nonce_after_a_rescan_of_a_held_identity() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let held = bip32_identity(&SEED, network, 0, 0x01);
    let id = held.id();
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        network,
        0,
        &[(KeyType::ECDSA_SECP256K1, held.clone())],
    )
    .await;
    expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
    let nonce_on_platform = |sdk: &dash_sdk::Sdk, nonce| {
        let mut sdk = sdk.clone();
        async move {
            sdk.mock()
                .remove_fetch_expectation::<IdentityNonceFetcher, _>(id)
                .await;
            sdk.mock()
                .expect_fetch(id, Some(IdentityNonceFetcher(nonce)))
                .await
                .unwrap();
        }
    };
    let next_transition_nonce = |sdk: &dash_sdk::Sdk| {
        let sdk = sdk.clone();
        async move { sdk.get_identity_nonce(id, true, None).await.unwrap() }
    };
    nonce_on_platform(&sdk, 10).await;
    let (wallet, _) = restored_wallet(sdk.clone(), &SEED, network).await;
    let scan = || async {
        wallet
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1,
                },
                &SEED,
            )
            .await
            .unwrap()
    };
    assert_eq!(scan().await.len(), 1);
    assert_eq!(next_transition_nonce(&sdk).await, 11);
    // Platform executed this wallet's transition, then one of another client.
    nonce_on_platform(&sdk, 12).await;

    assert!(scan().await.is_empty(), "the identity is held already");

    assert_eq!(next_transition_nonce(&sdk).await, 13);
}

/// An identity whose MASTER key is stored as the hash of a composite key is found by it, and that
/// key is stored with the slot the wallet derives it at, so the wallet can sign with it.
#[tokio::test]
async fn should_find_an_identity_by_its_hashed_composite_master_key() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
    let own = hashed_composite_identity(&SEED, network, 0, 0xA1);
    let mut sdk = dash_sdk::Sdk::new_mock();
    let holders = std::slice::from_ref(&own);
    expect_hash_only_holders_at_index(&mut sdk, &SEED, network, 0, key_type, holders).await;
    expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
    let (wallet, store) = restored_wallet(sdk, &SEED, network).await;
    let options = IdentityDiscoveryOptions {
        start_index: Some(0),
        gap_limit: 1,
    };
    let discovered = wallet.identity().discover_from_seed(options, &SEED).await;
    let ids: Vec<_> = discovered.unwrap().iter().map(Identity::id).collect();
    assert_eq!(ids, vec![own.id()]);
    let master_slot = store
        .take()
        .iter()
        .filter_map(|changeset| changeset.identity_keys.as_ref())
        .flat_map(|keys| keys.upserts.values())
        .find(|row| row.public_key.key_type() == key_type)
        .map(|row| row.derivation_indices);
    assert_eq!(
        master_slot,
        Some(Some(IdentityKeyDerivationIndices {
            identity_index: 0,
            key_index: 0,
        }))
    );
}

/// Anyone can register more identities with the hash of the wallet's key than a lookup reads. The
/// scan goes on past that index and is complete, since a later one would read no further.
#[tokio::test]
async fn should_scan_on_past_an_index_whose_hash_too_many_identities_hold() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let own = post_quantum_identity(&SEED, network, 1, 0xA1);
    let holders = too_many_hash160_holders(&SEED, network, 0);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_hash160_holders_at_index(&mut sdk, &SEED, network, 0, &holders).await;
    let at_index = [(NEW_IDENTITY_MASTER_KEY_TYPE, own.clone())];
    expect_index_lookups(&mut sdk, &SEED, network, 1, &at_index).await;
    expect_index_lookups(&mut sdk, &SEED, network, 2, &[]).await;
    let (wallet, _) = restored_wallet(sdk, &SEED, network).await;
    let options = IdentityDiscoveryOptions {
        start_index: Some(0),
        gap_limit: 1,
    };
    let discovered = wallet.identity().discover_from_seed(options, &SEED).await;
    let ids: Vec<_> = discovered.unwrap().iter().map(Identity::id).collect();
    assert_eq!(ids, vec![own.id()]);
    let wm = wallet.identity().core.wallet_manager.read().await;
    let manager = &wm.info(&wallet.wallet_id()).identity_manager;
    assert!(
        manager
            .identity_scan_state(&wallet.wallet_id())
            .unwrap()
            .complete
    );
}

#[tokio::test]
async fn should_take_an_identity_found_though_other_lookups_went_unanswered() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let bip32 = bip32_identity(&SEED, network, 0, 0x01);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_one_index_lookup(
        &mut sdk,
        &SEED,
        network,
        0,
        KeyType::ECDSA_SECP256K1,
        Some(bip32.clone()),
    )
    .await;
    expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
    let (wallet, _) = restored_wallet(sdk, &SEED, network).await;
    let wallet_id = wallet.wallet_id();

    let discovered = wallet
        .identity()
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 1,
            },
            &SEED,
        )
        .await
        .unwrap();
    assert_eq!(
        discovered
            .iter()
            .map(|identity| identity.id())
            .collect::<Vec<_>>(),
        vec![bip32.id()]
    );

    let wm = wallet.identity().core.wallet_manager.read().await;
    let manager = &wm.info(&wallet_id).identity_manager;
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 0),
        Some(bip32.id())
    );
    assert!(manager.identity_scan_state(&wallet_id).unwrap().complete);
}

#[tokio::test]
async fn should_not_write_a_scan_into_a_wallet_recreated_under_the_same_id() {
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::test_support::signing::CapturingStore;
    use crate::PlatformWalletManager;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use std::sync::Arc;

    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}

    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let on_chain = post_quantum_identity(&SEED, network, 0, 0x65);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        network,
        0,
        &[(NEW_IDENTITY_MASTER_KEY_TYPE, on_chain.clone())],
    )
    .await;
    expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
    let store = Arc::new(CapturingStore::default());
    let manager = PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(Events));
    let create = || {
        manager.create_wallet_from_seed_bytes(
            network,
            &SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
    };
    let stale = create().await.unwrap().identity().clone();
    let wallet_id = stale.core.wallet_id;
    manager.remove_wallet(&wallet_id).await.unwrap();
    let replacement = create().await.unwrap();
    assert_eq!(replacement.wallet_id(), wallet_id);
    store.take();

    let result = stale
        .discover_from_seed(
            IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 1,
            },
            &SEED,
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::WalletNotFound(_)));

    let published = stale
        .publish_scan_verdict(crate::changeset::IdentityScanStateEntry::completed(0, 1))
        .await;
    assert!(!published);

    let wm = replacement.identity().core.wallet_manager.read().await;
    let identities = &wm.info(&wallet_id).identity_manager;
    assert!(identities.identity(&on_chain.id()).is_none());
    assert!(identities.identity_scan_state(&wallet_id).is_none());
    assert!(store.take().iter().all(|changeset| {
        changeset.identity_scan_state.is_none()
            && changeset.identities.is_none()
            && changeset.identity_keys.is_none()
    }));
}
