//! Shielded-feature tests for private contact request payment journaling,
//! read-back discharge durability, expiry/pruned-anchor evidence, heightless
//! anchor bounds, rekeying guards, clear exclusion, and restart restoration.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dash_sdk::platform::private_document_entries::{
    PrivateDocumentEntries, PrivateDocumentEntriesQuery,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::version::PlatformVersion;
use key_wallet::Network;

use super::harness::*;
use crate::changeset::PersistenceCapabilities;
use crate::error::PlatformWalletError;
use crate::test_support::doubles::NoopEventHandler;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::crypto::provider::SeedCryptoProvider;
use crate::wallet::identity::network::dashpay_contract;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::coordinator::{
    heightless_tree_bounds, HeightlessAnchorEvidence, PrunedAnchorEvidence,
};
use crate::wallet::shielded::{
    FileBackedShieldedStore, NetworkShieldedCoordinator, PrivateContactPayment,
    PrivatePaymentRecord, ShieldedStore,
};
use crate::PlatformWalletManager;

#[tokio::test]
async fn should_keep_read_back_notice_until_flush_succeeds_and_drop_on_fatal_flush() {
    let alice = Party::alice();
    let bob = Party::bob();

    // 1. Transient flush failure keeps read-back notice until a subsequent flush succeeds.
    let fixture = ExpiryFixture::new().await;
    let entry = fixture
        .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
        .await;
    fixture
        .wallet
        .restore_private_contact_payments(&fixture.coordinator)
        .await
        .unwrap();
    let persister = fixture.wallet.persister();
    assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));
    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    publish(&fixture.wallet, 1, vec![]).await;

    fixture
        .persistence
        .flush_fails
        .store(true, Ordering::SeqCst);
    let view = fixture.wallet.identity().dashpay();
    view.sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();
    assert!(!persister.has_read_back_private_entries());
    fixture
        .coordinator
        .discharge_read_back_private_payments()
        .await;
    assert_eq!(fixture.journaled().await, 1);

    fixture
        .persistence
        .flush_fails
        .store(false, Ordering::SeqCst);
    view.sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();
    assert!(persister.has_read_back_private_entries());
    fixture
        .coordinator
        .discharge_read_back_private_payments()
        .await;
    assert_eq!(fixture.journaled().await, 0);
    assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));

    // 2. Fatal flush drops read-back notice so the journal record stays until a later read persists.
    let f2 = ExpiryFixture::new().await;
    let e2 = f2
        .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
        .await;
    f2.wallet
        .restore_private_contact_payments(&f2.coordinator)
        .await
        .unwrap();
    publish(&f2.wallet, 0, vec![e2.to_vec()]).await;
    f2.persistence
        .flush_fails_fatally
        .store(true, Ordering::SeqCst);
    f2.wallet
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();
    assert!(!f2.wallet.persister().has_read_back_private_entries());
    f2.coordinator.discharge_read_back_private_payments().await;
    assert_eq!(f2.journaled().await, 1);
}

#[tokio::test]
async fn should_discharge_settled_journal_record_on_restoration_and_report_unresolved_until_then() {
    let alice = Party::alice();
    let bob = Party::bob();
    let fixture = ExpiryFixture::new().await;
    let entry = fixture
        .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
        .await;
    let commitment = fixture.journal_commitment().await;

    // Report unresolved while journaled, even before discharge.
    fixture
        .wallet
        .restore_private_contact_payments(&fixture.coordinator)
        .await
        .unwrap();
    let readiness = fixture
        .wallet
        .identity()
        .dashpay()
        .private_contact_readiness(&alice.id())
        .await
        .unwrap();
    assert!(readiness.unresolved_private_payment);
    assert!(fixture
        .wallet
        .identity()
        .dashpay()
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());

    // Record the entry via sync so restoration finds it settled and discharges the journal record.
    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    fixture
        .wallet
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();
    fixture
        .wallet
        .restore_private_contact_payments(&fixture.coordinator)
        .await
        .unwrap();
    fixture
        .coordinator
        .discharge_read_back_private_payments()
        .await;
    assert_eq!(fixture.journaled().await, 0);
    assert!(!fixture
        .wallet
        .identity()
        .dashpay()
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());
    let _ = commitment;
}

#[tokio::test]
async fn should_free_pair_only_when_private_payment_provably_expired() {
    #[derive(Clone, Copy, Debug)]
    enum Case {
        Expired,
        AnchorRecorded,
        InputSpent,
        EntryAppended,
    }
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
    for case in [
        Case::Expired,
        Case::AnchorRecorded,
        Case::InputSpent,
        Case::EntryAppended,
    ] {
        let fixture = ExpiryFixture::new().await;
        fixture.prove_at(height);
        let entry = fixture.pay_unconfirmed(ExpiryFixture::ANCHOR, height).await;
        match case {
            Case::InputSpent => {
                fixture
                    .coordinator
                    .store()
                    .write()
                    .await
                    .mark_spent(fixture.subwallet, &fixture.input.nullifier)
                    .unwrap();
            }
            Case::EntryAppended => publish(&fixture.wallet, 0, vec![entry.to_vec()]).await,
            Case::Expired | Case::AnchorRecorded => {}
        }
        let recorded: HashSet<[u8; 32]> = match case {
            Case::AnchorRecorded => HashSet::from([ExpiryFixture::ANCHOR]),
            _ => HashSet::new(),
        };
        let journal = fixture.journal_snapshot().await;
        fixture.discharge(&journal, &recorded, Some(height)).await;
        match case {
            Case::Expired | Case::InputSpent => {
                fixture.assert_discharged(&format!("{case:?}")).await
            }
            Case::AnchorRecorded => fixture.assert_kept(&format!("{case:?}")).await,
            Case::EntryAppended => {
                assert_eq!(fixture.journaled().await, 1);
                let rotation = Arc::new(Mutex::new(Vec::new()));
                let rotated = fixture.send_again(keep_entry(&rotation)).await;
                assert!(matches!(
                    source_of(&rotated),
                    Err(PlatformWalletError::PrivateContactRequestPending(_))
                ));
                assert_eq!(lock_unpoisoned(&rotation).len(), 1);
                assert!(fixture.wallet.persister().has_read_back_private_entries());
            }
        }
    }
}

#[tokio::test]
async fn should_read_store_for_expiry_from_saved_position_and_honor_heightless_tree_bounds() {
    let alice = Party::alice();
    let bob = Party::bob();
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;

    // 1. Expiry read starts at record.store_position (2), not 0.
    let fixture = ExpiryFixture::new().await;
    fixture.prove_at(height);
    let wallet_id = fixture.wallet.wallet_id();
    let record = PrivatePaymentRecord {
        account_index: 0,
        activity_id: [0x71; 32],
        anchor: ExpiryFixture::ANCHOR,
        anchor_height: Some(height),
        commitment: [0x72; 32],
        payment: PrivateContactPayment {
            sender: alice.id().to_buffer(),
            recipient: bob.id().to_buffer(),
            account_reference: 1,
        },
        nullifiers: vec![fixture.input.nullifier],
        entry_hash: Some([0x73; 32]),
        store_position: Some(2),
    };
    fixture
        .coordinator
        .store()
        .write()
        .await
        .journal_private_payments(wallet_id, std::slice::from_ref(&record))
        .unwrap();
    let contract = dashpay_contract().unwrap();
    {
        let mut sdk = (*fixture.wallet.identity().sdk).clone();
        sdk.mock()
            .remove_fetch_expectation::<PrivateDocumentEntries, _>(
                PrivateDocumentEntriesQuery::new(
                    contract.id(),
                    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                    0,
                ),
            )
            .await;
    }
    publish(&fixture.wallet, 2, vec![]).await;
    let journal = fixture.journal_snapshot().await;
    fixture
        .discharge(&journal, &HashSet::new(), Some(height))
        .await;
    assert_eq!(fixture.journaled().await, 0);

    // 2. Heightless reopened record discharges only once pool leaves reach its initial tree size.
    const TREE: u64 = 4;
    let f2 = ExpiryFixture::new().await;
    f2.prove_at(height);
    let wid2 = f2.wallet.wallet_id();
    let heightless = PrivatePaymentRecord {
        anchor_height: None,
        entry_hash: None,
        store_position: None,
        ..record
    };
    {
        let mut store = f2.coordinator.store().write().await;
        for leaf in 0..TREE {
            store
                .append_commitment(&[leaf as u8 + 1; 32], true)
                .unwrap();
        }
        store
            .journal_private_payments(wid2, std::slice::from_ref(&heightless))
            .unwrap();
    }
    let j0 = f2.journal_snapshot().await;
    assert_eq!(
        heightless_tree_bounds(&*f2.coordinator.store().read().await, &[], &j0),
        None
    );
    f2.discharge(&j0, &HashSet::new(), Some(height)).await;
    assert_eq!(f2.journaled().await, 1);

    let reopened = NetworkShieldedCoordinator::new(
        Arc::clone(&f2.wallet.identity().sdk),
        Network::Testnet,
        f2.db_path.clone(),
        FileBackedShieldedStore::open_file_view(&f2.db_path, 100).unwrap(),
    );
    let j_reopened: Vec<(WalletId, PrivatePaymentRecord)> = reopened
        .store()
        .read()
        .await
        .private_payment_journal(wid2)
        .unwrap()
        .into_iter()
        .map(|r| (wid2, r))
        .collect();
    let (tree_bound, anchor_floors) =
        heightless_tree_bounds(&*reopened.store().read().await, &[], &j_reopened).unwrap();
    assert_eq!(tree_bound, TREE);
    // Below tree bound -> kept; at/above tree bound -> discharged.
    let recorded = HashSet::new();
    reopened
        .discharge_expired_private_payments(
            &j_reopened,
            PrunedAnchorEvidence {
                recorded: &recorded,
                height,
                scan_covered_height: Some(height),
                heightless: Some(&HeightlessAnchorEvidence {
                    tree_bound,
                    pool_leaves: TREE - 1,
                    pool_height: height,
                    anchor_floors: anchor_floors.clone(),
                }),
            },
        )
        .await;
    assert_eq!(
        reopened
            .store()
            .read()
            .await
            .private_payment_journal(wid2)
            .unwrap()
            .len(),
        1
    );
    reopened
        .discharge_expired_private_payments(
            &j_reopened,
            PrunedAnchorEvidence {
                recorded: &recorded,
                height,
                scan_covered_height: Some(height),
                heightless: Some(&HeightlessAnchorEvidence {
                    tree_bound,
                    pool_leaves: TREE,
                    pool_height: height,
                    anchor_floors,
                }),
            },
        )
        .await;
    assert_eq!(
        reopened
            .store()
            .read()
            .await
            .private_payment_journal(wid2)
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn should_refuse_rekeyed_public_and_private_sends_and_carry_derived_shielded_address() {
    let (_m, w, alice, bob, _dir, _coord) = alice_bound_at_her_slot().await;
    let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

    // 1. Rekeying during public send signing refuses before broadcast.
    expect_dashpay_nonce(&w, &alice, 3).await;
    let rekeyer = TestSigner::rekeying(ALICE_PHRASE, &alice, Arc::clone(&w));
    let err = send_public(&w, &alice, &bob, &rekeyer, &alice_crypto)
        .await
        .unwrap_err();
    assert!(refused_for_rekeyed_address(&err), "{err:?}");
    assert!(unconfirmed_to(&w, ALICE, &bob).await.is_none());

    // 2. Rekeying during private send signing refuses before paying.
    let (_m2, w2, alice2, bob2, _dir2, _coord2) = alice_bound_at_her_slot().await;
    let rekeyer2 = TestSigner::rekeying(ALICE_PHRASE, &alice2, Arc::clone(&w2));
    let err2 = send_private(
        &w2,
        &alice2,
        &bob2,
        None,
        &rekeyer2,
        &alice_crypto,
        no_payment,
    )
    .await
    .unwrap_err();
    assert!(refused_for_rekeyed_address(&err2), "{err2:?}");
    assert!(!pending_to(&w2, ALICE, &bob2).await);

    // 3. Normal private send carries Alice's derived shielded address to Bob.
    let (_m3, w3, alice3, bob3, _dir3, _coord3) = alice_bound_at_her_slot().await;
    let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
    let kept = Arc::new(Mutex::new(Vec::new()));
    send_private(
        &w3,
        &alice3,
        &bob3,
        None,
        &signer(ALICE_PHRASE, &alice3),
        &alice_crypto,
        append_entry(&w3, 0, vec![], &kept),
    )
    .await
    .expect("sends with derived address");
    let entry = lock_unpoisoned(&kept).remove(0).to_vec();
    let (_bm, bw) = wallet(BOB_PHRASE, &bob3, &[&alice3, &bob3], vec![entry]).await;
    bw.identity()
        .dashpay()
        .sync_private_contact_requests(&bob_crypto, 4)
        .await
        .unwrap();
    let addr = managed(&bw, BOB, |m| {
        m.dashpay()
            .private_contact(&alice3.id())
            .and_then(|c| c.shielded_address)
    })
    .await;
    assert!(addr.is_some());
}

#[tokio::test]
async fn should_hold_unconfigured_or_damaged_store_report_failure_and_preserve_journal_across_recreation(
) {
    let alice = Party::alice();
    let bob = Party::bob();

    // 1. Wallet published without configured shielded store stays held until configured;
    //    configuring over journaled Alice->Bob holds pair even across wallet re-creation.
    let pers = PrivateTestPersister::attesting(
        PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
    );
    let m = manager_on(Arc::clone(&pers)).await;
    let w = create_holding(&m, ALICE_PHRASE, &alice.identity).await;
    assert!(w.private_payments_held().await);
    assert!(matches!(
        send_public(
            &w,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    ));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    journal_alice_to_bob(&path, w.wallet_id());
    m.configure_shielded(path.clone()).await.unwrap();
    assert!(!w.private_payments_held().await);
    assert!(w
        .identity()
        .dashpay()
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());
    assert!(matches!(
        send_public(
            &w,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    ));

    // Re-create wallet under the same id while store is configured -> journal still holds pair!
    let wid = w.wallet_id();
    m.remove_wallet(&wid).await.unwrap();
    let w2 = create_holding(&m, ALICE_PHRASE, &alice.identity).await;
    assert_eq!(w2.wallet_id(), wid);
    assert!(w2
        .identity()
        .dashpay()
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());

    // 2. Damaged journal record fails restoration, keeps wallet held, and surfaces reason in readiness.
    let (_m3, w3) = wallet_on(
        PrivateTestPersister::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ),
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let dir2 = tempfile::tempdir().unwrap();
    let path2 = dir2.path().join("tree.sqlite");
    journal_alice_to_bob(&path2, w3.wallet_id());
    rusqlite::Connection::open(&path2)
        .unwrap()
        .execute(
            "UPDATE shielded_private_payment_journal SET record = x'00'",
            [],
        )
        .unwrap();
    let coord2 = Arc::new(NetworkShieldedCoordinator::new(
        Arc::clone(&w3.identity().sdk),
        Network::Testnet,
        path2.clone(),
        FileBackedShieldedStore::open_path(&path2, 100).unwrap(),
    ));
    assert!(w3.restore_private_contact_payments(&coord2).await.is_err());
    let readiness = w3
        .identity()
        .dashpay()
        .private_contact_readiness(&alice.id())
        .await
        .unwrap();
    assert!(!readiness.private_payments_restored);
    assert!(readiness
        .private_payments_restore_failure
        .as_deref()
        .is_some_and(|r| r.contains("does not read back")));
    assert!(matches!(
        send_public(
            &w3,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    ));
}

#[tokio::test]
async fn should_keep_pair_held_on_endpoint_refusal_and_restore_after_process_exit() {
    let alice = Party::alice();
    let bob = Party::bob();

    // 1. Unconfirmed endpoint verdict keeps journal record & holds pair.
    let fixture = ExpiryFixture::new().await;
    let entry = fixture
        .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
        .await;
    assert_eq!(fixture.journaled().await, 1);
    assert!(matches!(
        send_public(
            &fixture.wallet,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    ));

    // 2. Simulate process exit during wait -> restarted wallet restores hold from shielded store.
    let snap = shielded_snapshot(&fixture.wallet, &alice.id(), ALICE_PHRASE).await;
    let wid = fixture.wallet.wallet_id();
    let (_dir, db_path) = fixture.exit();
    let manager = PlatformWalletManager::new(
        Arc::new(
            dashpay_sdk(
                &[&alice.identity, &bob.identity],
                vec![],
                PlatformVersion::latest(),
                None,
            )
            .await,
        ),
        snap,
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    manager.configure_shielded(db_path).await.unwrap();
    let restarted = manager.get_wallet(&wid).await.unwrap();
    assert!(restarted
        .identity()
        .dashpay()
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());
    assert!(matches!(
        send_public(
            &restarted,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    ));

    // 3. Direct restore_private_payments & hold_for_journaled_private_payment respect discharges.
    let c: [u8; 32] = entry.as_slice()[..32].try_into().unwrap();
    let (_m2, w2) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    w2.persister().note_discharged_private_entries([c]);
    let restored = w2
        .identity()
        .dashpay()
        .restore_private_payments(&[(alice.id(), bob.id(), 1, c, None)], true)
        .await
        .unwrap();
    assert!(restored.is_empty());
    assert!(!w2
        .identity()
        .dashpay()
        .hold_for_journaled_private_payment(&alice.id(), &bob.id(), &[(1, c)])
        .await
        .unwrap());
}
