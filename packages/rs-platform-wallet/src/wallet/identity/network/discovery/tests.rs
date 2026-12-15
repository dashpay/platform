use super::super::identity_handle::{
    derive_identity_key_from_seed, derive_identity_private_key_from_seed,
};
use super::super::master_key_lookup::test_support::{
    bip32_identity, expect_index_lookups, expect_one_index_lookup, post_quantum_identity,
    restored_wallet,
};
use super::{breadcrumb_decisions, IdentityDiscoveryOptions, PlatformWalletError, ScanTally};
use crate::changeset::{IdentityKeyDerivationIndices, KeyWithBreadcrumb};
use dash_sdk::platform::identity_keys::{NEW_IDENTITY_KEYS, NEW_IDENTITY_MASTER_KEY_TYPE};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::Network;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

fn test_seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("mnemonic")
        .to_seed("")
}

/// The public key data of the `key_type` key the test wallet derives at
/// `(identity_index, key_index)` on testnet.
fn derived_key_data(key_type: KeyType, identity_index: u32, key_index: u32) -> Vec<u8> {
    derive_identity_key_from_seed(
        &test_seed(),
        Network::Testnet,
        key_type,
        identity_index,
        key_index,
    )
    .expect("the wallet derives the key")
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

/// The candidates `derive_key_breadcrumbs` builds from a seed: for each
/// key, the private key the wallet derives for a key of its type at
/// `(identity_index, key_id)`.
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

/// Every on-chain key re-derivable at `(identity_index, key_id)` earns a
/// breadcrumb. This is the fix for "imported identity cannot sign":
/// before, only the MASTER key was breadcrumbed, so the non-master
/// signing keys had no private material and signing failed.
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

/// A post-quantum key the wallet derives at its slot in the hardened tree
/// earns its breadcrumb, for each of the four post-quantum signature
/// types, alongside an ECDSA key; one of those types at a slot whose key
/// is another stays watch-only.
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
        // The ML_DSA_65 key of another slot under key id 5.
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
            Some((wallet_id, identity_index, key_id)),
            "key {key_id}"
        );
    }
    assert_eq!(by_id[&5].breadcrumb, None, "another slot's key");
}

/// The keys the wallet derives in the hardened tree that sign nothing or
/// sign with two halves (ML-KEM, the ML-DSA-65 + P-384 composite), and the
/// ECDSA_P384 key it derives in the P-384 tree, earn their breadcrumb once
/// derived at their slot and compared, like a signing key; one of those
/// types at a slot whose key is another stays watch-only.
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
        // The ECDSA_P384 key of another slot under key id 4.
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
            Some((wallet_id, identity_index, key_id)),
            "key {key_id}"
        );
    }
    assert_eq!(by_id[&4].breadcrumb, None, "another slot's key");
}

/// A BLS key takes no breadcrumb whatever its data: the wallet derives no
/// BLS key, so no candidate is made for it, not even the ECDSA scalar of
/// its slot.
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

/// A published key whose bytes do NOT match the candidate at its `key_id`
/// (a foreign / non-wallet key) stays watch-only — verify-before-emit
/// never hands a wrong breadcrumb that would store an unauthorized key.
#[test]
fn breadcrumb_decisions_leaves_non_reproducible_key_watch_only() {
    let wallet_id = [0xAB; 32];
    // A foreign pubkey for key_id 1 (derived at an unrelated slot) — the
    // seed candidate at (0, 1) won't reproduce it.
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
    assert_eq!(
        by_id[&0].breadcrumb,
        Some((wallet_id, 0, 0)),
        "reproducible key breadcrumbed"
    );
    assert_eq!(by_id[&1].breadcrumb, None, "foreign key left watch-only");
}

/// An on-chain key typed `ECDSA_HASH160` (data = the 20-byte hash of
/// the pubkey) is matched by its hash: the candidate is the data the
/// wallet derives for a key of that type.
#[test]
fn breadcrumb_decisions_matches_hash160_key() {
    use dpp::util::hash::ripemd160_sha256;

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
    assert_eq!(
        decisions[0].breadcrumb,
        Some((wallet_id, 0, 0)),
        "HASH160 key must verify by hash"
    );
}

/// Discovery's ownership decision (`breadcrumb_decisions`) is the one dpp
/// makes from the private key the wallet derives at the key's slot
/// (`validate_private_key_slice`), for a matching `ECDSA_SECP256K1` key
/// held compressed or uncompressed, a matching `ECDSA_HASH160` key, a
/// matching post-quantum key, and a foreign (non-reproducible) key in
/// either encoding. Where the key data is the derived key data byte for
/// byte (every type but an uncompressed key), that comparison agrees too.
#[test]
fn breadcrumb_decision_matches_dpp_ownership_for_every_key() {
    use dpp::dashcore::crypto::ecdsa::EcdsaPublicKey;
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::util::hash::ripemd160_sha256;

    let network = Network::Testnet;
    let identity_index = 0u32;
    let wallet_id = [0xAB; 32];
    let uncompressed = |compressed: Vec<u8>| {
        EcdsaPublicKey::from_bytes(&compressed)
            .expect("a compressed secp256k1 key")
            .to_uncompressed()
            .to_vec()
    };

    // (on-chain key, expected). The keys at ids 3 and 5 are the keys of the
    // unrelated slot (9, 9), standing in for a FOREIGN key the wallet
    // can't own.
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
        .expect("derive candidate");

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

/// The regression this whole distinction exists for: a scan that found
/// nothing because it could not reach Platform must not be reported as a
/// scan that found nothing because there is nothing.
#[test]
fn scan_that_never_reached_platform_is_not_trustworthy() {
    let tally = run_scan(5, [Err(()), Err(()), Err(()), Err(()), Err(())]);
    assert_eq!(tally.failed_probes, 5);
    assert_eq!(tally.identities_seen, 0);
    assert!(!tally.is_trustworthy());
}

/// The missed-identity shape: an identity at index 0, no answer at index
/// 1. The scan is trustworthy — its findings are real — and it is NOT
/// complete, and those are different questions. Reporting only the first
/// lets an identity at the unanswered index stay hidden for the life of an
/// installation.
#[test]
fn a_scan_that_found_something_despite_a_failed_probe_is_trustworthy_but_incomplete() {
    let tally = run_scan(5, [Ok(Some(())), Err(()), Ok(None), Ok(None), Ok(None)]);

    assert!(
        tally.is_trustworthy(),
        "the identity it found is real and must not be discarded"
    );
    let verdict = tally.verdict(0, 5);
    assert!(
        !verdict.complete,
        "an unanswered index means the identity set is not settled"
    );
    assert_eq!(
        verdict.failed_indices,
        vec![1],
        "the verdict names which index went unanswered"
    );
    assert_eq!(verdict.probed_through, 5);
}

/// A scan that answered everything is the only one that may let a later
/// launch skip discovery.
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

/// Every probe unanswered: the verdict records all of them, so a rescan
/// knows the whole range is open.
#[test]
fn a_scan_that_reached_nobody_records_every_failed_index() {
    let tally = run_scan(3, [Err(()), Err(()), Err(())]);

    let verdict = tally.verdict(0, 3);
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![0, 1, 2]);
}

/// The genuinely-empty wallet: every probe answered, all of them "none".
#[test]
fn scan_with_every_probe_answered_empty_is_trustworthy() {
    let tally = run_scan(5, [Ok(None), Ok(None), Ok(None), Ok(None), Ok(None)]);
    assert_eq!(tally.failed_probes, 0);
    assert!(tally.is_trustworthy());
}

/// Discovered identities are already persisted, so a partial failure does
/// not discard them — it only means a later scan may find more.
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

/// A rescan re-confirms identities the manager already holds, which never
/// reach the returned `discovered` list. Judging by that list called a
/// scan that plainly reached Platform "incomplete" as soon as a later
/// index failed — turning the app's "Find identities" command into an
/// error for a wallet whose identity was found successfully.
///
/// `discovered` stays empty for the whole scan here, which is exactly the
/// value the fixed wiring must NOT be judging by.
#[test]
fn rescan_of_a_known_identity_is_trustworthy_despite_a_later_failure() {
    let tally = run_scan(
        5,
        [Ok(Some(())), Err(()), Err(()), Err(()), Err(()), Err(())],
    );
    assert_eq!(tally.identities_seen, 1, "the known identity was seen");
    assert!(tally.failed_probes > 0);
    assert!(tally.is_trustworthy());
}

/// A sighting resets the gap, so an identity past a run of empties is
/// still reachable — and the scan does not stop early.
#[test]
fn a_sighting_resets_the_consecutive_miss_run() {
    let tally = run_scan(3, [Ok(None), Ok(None), Ok(Some(())), Ok(None), Ok(None)]);
    assert_eq!(tally.identities_seen, 1);
    assert_eq!(tally.consecutive_misses, 2);
    assert!(tally.should_continue(3));
}

/// An unanswered probe still has to stop the scan, or an offline device
/// would walk indices forever.
#[test]
fn unanswered_probes_still_terminate_the_scan() {
    let tally = run_scan(3, [Err(()), Err(()), Err(()), Err(()), Err(())]);
    assert!(!tally.should_continue(3));
    assert_eq!(
        tally.failed_probes, 3,
        "stopped at the gap limit, not after 5"
    );
}

/// The failure reaches the caller typed, not flattened to a string.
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
            assert!(matches!(**source, dash_sdk::Error::Generic(_)));
        }
        other => panic!("expected IdentityDiscoveryIncomplete, got {other:?}"),
    }
    assert!(error.source().is_some(), "source must survive for callers");
    assert!(error.to_string().contains("dapi unreachable"));
}

// -----------------------------------------------------------------------
// Local faults: the scan aborted by something on THIS device rather than
// by an unanswered probe.
// -----------------------------------------------------------------------

/// A scan abandoned part-way through must never be published as complete.
///
/// This is the trap in the fix: a local fault records no failed *probe*,
/// so a verdict built from the probe bookkeeping alone sees an empty
/// failed-index list and calls the abandoned walk clean. That is worse
/// than the missing verdict it replaces — a complete verdict actively
/// re-arms the warm-launch shortcut over an index space nobody finished.
#[test]
fn a_locally_aborted_scan_is_never_complete() {
    let mut tally = run_scan(5, [Ok(Some(())), Ok(None)]);
    // Fault on the index the walk stopped at, exactly as `discover_inner`
    // records it.
    tally.record_local_fault(2);

    let verdict = tally.verdict(0, 3);
    assert!(
        !verdict.complete,
        "a scan that stopped early cannot claim it answered everything"
    );
    assert_eq!(
        verdict.failed_indices,
        vec![2],
        "the verdict names the index the walk died on"
    );
    assert_eq!(verdict.probed_through, 3);
}

/// The two kinds of gap are merged, ascending, for the reader: to a later
/// launch an unanswered probe and an abandoned index are the same fact.
#[test]
fn an_abort_is_merged_with_the_unanswered_probes() {
    let mut tally = run_scan(5, [Ok(Some(())), Err(()), Ok(None)]);
    tally.record_local_fault(3);

    let verdict = tally.verdict(0, 4);
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![1, 3]);
    assert_eq!(
        tally.failed_probes, 1,
        "a device-side fault is not a probe Platform failed to answer"
    );
}

/// A local fault at an index that ALSO went unanswered is recorded once.
#[test]
fn an_abort_at_an_already_unanswered_index_is_not_duplicated() {
    let mut tally = run_scan(5, [Err(())]);
    tally.record_local_fault(0);

    assert_eq!(tally.verdict(0, 1).failed_indices, vec![0]);
}

/// End to end, with a real local fault injected mid-scan: a stale
/// **complete** verdict must not survive it.
///
/// The fault is genuine rather than mocked — `discover()` derives each
/// probe hash from resident key material, and this wallet is
/// external-signable (its seed lives outside the manager), so the derive
/// fails on the first index. That is one of the `?` early returns above
/// `publish_scan_verdict`; if any of them returned without publishing
/// anything at all, the previous verdict would stand, and a verdict that
/// says "complete" is exactly what keeps the warm-launch shortcut armed.
/// The wallet would then trust an index space this scan abandoned — the
/// missed-identity shape reached from the local-fault side.
#[tokio::test]
async fn a_local_fault_mid_scan_replaces_a_stale_complete_verdict() {
    use crate::changeset::IdentityScanStateEntry;
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

    assert!(
        !wallet.state().await.wallet().has_seed(),
        "precondition: the resident derive must be the thing that faults"
    );

    // The state the defect preserves: a wallet whose last scan answered
    // everything, so the next launch takes the shortcut.
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .record_identity_scan(wallet_id, IdentityScanStateEntry::completed(0, 9));
    }
    {
        let wm = manager.wallet_manager.read().await;
        assert!(
            !wm.get_wallet_info(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .identity_scan_is_incomplete(&wallet_id),
            "precondition: the warm shortcut is armed"
        );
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
    let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
    let verdict = info
        .identity_manager
        .identity_scan_state(&wallet_id)
        .expect("a verdict must have been published on the fault path");
    assert!(
        !verdict.complete,
        "the stale complete verdict must not have survived an abandoned scan"
    );
    assert_eq!(
        verdict.failed_indices,
        vec![0],
        "the index the walk died on is on record as unanswered"
    );
    assert!(
        info.identity_manager
            .identity_scan_is_incomplete(&wallet_id),
        "the next launch must re-scan instead of taking the warm shortcut"
    );
}

/// The enrichment deadline bounds the DPNS tail and nothing else.
///
/// This is the guard for the split itself. The defect it exists to remove
/// is a scan whose identity probes all answered being reported as
/// abandoned because its enrichment ran past the caller's budget — so the
/// one way this fix could go wrong is the deadline reaching the scan. A
/// scan run with an already-spent enrichment deadline must still walk its
/// window and still leave its own verdict on record; if it ever stops
/// short, the caller sees a cancelled call and overwrites that verdict
/// with an abandoned-scan one, which is where the sticky `unlocated_gap`
/// and the per-launch from-zero rescan come from.
#[tokio::test]
async fn a_spent_enrichment_deadline_does_not_cut_the_scan() {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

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
        .expect("wallet info")
        .identity_manager
        .identity_scan_state(&wallet_id)
        .expect("the scan published a verdict despite the spent enrichment deadline")
        .clone();
    assert_eq!(
        verdict.probed_from, 0,
        "the scan started where it was told to, not where the deadline was"
    );
    assert!(
        verdict.probed_through > 0,
        "the scan walked its window; only the enrichment tail is bounded"
    );
}

/// A wallet restored from its seed discovers the identity registered at protocol
/// version 16, with the four post-quantum keys a wallet registers there, and the one
/// registered before it with a secp256k1 MASTER key. Every post-quantum key gets the
/// breadcrumb the wallet signs with, and the scan is complete: it stopped on indices
/// every lookup answered as empty. Before, an index was looked up by a secp256k1 key
/// alone, and the post-quantum identity's index was reported empty.
#[tokio::test]
async fn should_discover_identities_registered_with_post_quantum_and_secp256k1_master_keys() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let post_quantum = post_quantum_identity(&SEED, network, 0, 0x65);
    let bip32 = bip32_identity(&SEED, network, 1, 0x01);
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
        .expect("every lookup was answered");
    assert_eq!(
        discovered
            .iter()
            .map(|identity| identity.id())
            .collect::<Vec<_>>(),
        vec![post_quantum.id(), bip32.id()]
    );

    let wm = wallet.identity().wallet_manager.read().await;
    let manager = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 0),
        Some(post_quantum.id())
    );
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 1),
        Some(bip32.id())
    );
    let verdict = manager.identity_scan_state(&wallet_id).expect("a verdict");
    assert!(verdict.complete, "{verdict:?}");
    assert_eq!((verdict.probed_from, verdict.probed_through), (0, 4));
    drop(wm);

    let stored = store.take();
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
            }),
            "key {key_id} carries its breadcrumb"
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

/// An index counts as empty only when every lookup found no identity. With the
/// secp256k1 lookup answered "no identity" and the post-quantum ones unanswered, the
/// index is recorded as unanswered, the scan is not complete, and it does not report
/// "this seed owns no identity".
#[tokio::test]
async fn should_not_count_an_index_as_empty_while_a_lookup_went_unanswered() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
    assert!(
        matches!(
            result,
            Err(PlatformWalletError::IdentityDiscoveryIncomplete {
                failed_probes: 1,
                ..
            })
        ),
        "{result:?}"
    );
    let wm = wallet.identity().wallet_manager.read().await;
    let verdict = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .identity_scan_state(&wallet_id)
        .expect("a verdict")
        .clone();
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![0]);
}

/// A rescan from index 0 finds two identities at an index the wallet holds: it keeps
/// the one it holds and does not add the other, which would replace it.
#[tokio::test]
async fn should_keep_the_identity_held_at_an_index_on_a_rescan() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let post_quantum = post_quantum_identity(&SEED, network, 0, 0x65);
    let bip32 = bip32_identity(&SEED, network, 0, 0x01);
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
        let mut wm = wallet.identity().wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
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
        .expect("every lookup was answered");
    assert!(discovered.is_empty(), "no identity is new: {discovered:?}");

    let wm = wallet.identity().wallet_manager.read().await;
    let manager = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 0),
        Some(bip32.id())
    );
    assert!(manager.identity(&post_quantum.id()).is_none());
    assert!(
        manager
            .identity_scan_state(&wallet_id)
            .expect("a verdict")
            .complete
    );
}

/// An identity Platform proved is taken though another lookup of its index went
/// unanswered. With the secp256k1 identity found at index 0 and every other lookup of
/// that index failing, the scan stores the identity and its result stands: holding it
/// back would keep an identity out of the wallet over lookups that, for every identity
/// registered before protocol version 16, find nothing, and a mobile host does not keep
/// the record that would bring a later scan back to the index.
#[tokio::test]
async fn should_take_an_identity_found_though_other_lookups_went_unanswered() {
    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let bip32 = bip32_identity(&SEED, network, 0, 0x01);
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
        .expect("the scan found an identity");
    assert_eq!(
        discovered
            .iter()
            .map(|identity| identity.id())
            .collect::<Vec<_>>(),
        vec![bip32.id()]
    );

    let wm = wallet.identity().wallet_manager.read().await;
    let manager = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
    assert_eq!(
        manager.identity_id_at_index(&wallet_id, 0),
        Some(bip32.id())
    );
    assert!(
        manager
            .identity_scan_state(&wallet_id)
            .expect("a verdict")
            .complete
    );
}

/// A scan through a handle whose wallet was removed and re-created under the same id
/// writes nothing to the replacement: no identity, and no scan verdict, in memory or in
/// the store. A verdict published by a scan that outlived its wallet is dropped too.
#[tokio::test]
async fn should_not_write_a_scan_into_a_wallet_recreated_under_the_same_id() {
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::identity::network::signing_key::tests::CapturingStore;
    use crate::PlatformWalletManager;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use std::sync::Arc;

    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}

    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let on_chain = post_quantum_identity(&SEED, network, 0, 0x65);
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
    let wallet_id = stale.wallet_id;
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
    assert!(
        matches!(result, Err(PlatformWalletError::WalletNotFound(_))),
        "a stale handle's scan is refused: {result:?}"
    );

    // A scan that finished its lookups before the wallet was replaced publishes
    // nothing either.
    let published = stale
        .publish_scan_verdict(crate::changeset::IdentityScanStateEntry::completed(0, 1))
        .await;
    assert!(!published);

    let wm = replacement.identity().wallet_manager.read().await;
    let identities = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
    assert!(identities.identity(&on_chain.id()).is_none());
    assert!(identities.identity_scan_state(&wallet_id).is_none());
    assert!(
        store.take().iter().all(|changeset| {
            changeset.identity_scan_state.is_none()
                && changeset.identities.is_none()
                && changeset.identity_keys.is_none()
        }),
        "nothing of the removed wallet's scan reached the store"
    );
}
