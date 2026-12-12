//! Tests for private contact request store scanning, pagination, cursor
//! persistence, read-to-end height/floor coverage, key refreshes, unignoring,
//! seed-binding, uncompressed keys, and deterministic recording.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::dashpay::PrivateContactRequest;
use dash_sdk::platform::private_document_scan::MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use platform_encryption::{decrypt_extended_public_key, COMPACT_XPUB_LEN};
use secp256k1::PublicKey;
use tokio::sync::Notify;

use super::harness::*;
use crate::changeset::PersistenceCapabilities;
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::private_contact_requests::private_request_record;

#[tokio::test]
async fn should_require_current_private_store_read_before_claiming_or_sending() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (_m, w) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let view = w.identity().dashpay();

    // Unread store refuses claim when store_read is required.
    assert!(matches!(
        view.claim_public_pair(&alice.id(), &bob.id(), false, true).await,
        Err(PlatformWalletError::PrivateContactStoreNotRead(s)) if s == alice.id()
    ));
    {
        let iw = w.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&w.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .note_private_contact_requests_read_for_tests();
    }
    assert!(matches!(
        view.claim_public_pair(&alice.id(), &bob.id(), false, true)
            .await,
        Ok(Some(_))
    ));
}

#[tokio::test]
async fn should_read_past_stale_nodes_and_carry_largest_proved_store_size() {
    const H: u64 = 20;
    let alice = Party::alice();
    let bob = Party::bob();
    let (entry, _) = alice_to_bob([0x55; 43]).await;

    // 1. Public send reads past a mid-page from a node behind (total=4 vs proved total=5).
    let (_m, bw) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    serve_pages(
        &bw,
        H,
        vec![
            (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
            (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
            (4, vec![entry.clone()], 5, H),
        ],
    )
    .await;
    let pub_err = send_public(
        &bw,
        &bob.identity,
        &alice.identity,
        &bob.signer,
        &bob.crypto,
    )
    .await;
    assert!(matches!(
        pub_err,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(s)) if s == alice.id()
    ));
    assert!(
        managed(&bw, BOB, |m| m
            .dashpay()
            .incoming_request(&alice.id())
            .is_some())
        .await
    );

    // 2. Bounded passes carry the largest proved store size (5) across passes.
    let (_m2, bw2) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    serve_pages(
        &bw2,
        H,
        vec![
            (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
            (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
            (4, vec![entry], 5, H),
        ],
    )
    .await;
    let view = bw2.identity().dashpay();
    let p1 = view
        .sync_private_contact_requests(&bob.crypto, 1)
        .await
        .unwrap();
    assert_eq!(p1.next_position, 2);
    let p2 = view
        .sync_private_contact_requests(&bob.crypto, 16)
        .await
        .unwrap();
    assert_eq!(p2.next_position, 4);
    assert!(!p2.complete);
    assert!(!store_read(&bw2, BOB).await);
    let p3 = view
        .sync_private_contact_requests(&bob.crypto, 16)
        .await
        .unwrap();
    assert!(p3.complete);
    assert!(store_read(&bw2, BOB).await);
}

#[tokio::test]
async fn should_recover_request_sealed_to_uncompressed_recipient_key() {
    let alice = Party::alice();
    let bob_uncompressed = with_uncompressed_keys(&identity(BOB_PHRASE, BOB));
    let (_am, alice_wallet) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob_uncompressed],
        vec![],
    )
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    send_private(
        &alice_wallet,
        &alice.identity,
        &bob_uncompressed,
        None,
        &alice.signer,
        &alice.crypto,
        append_entry(&alice_wallet, 0, vec![], &kept),
    )
    .await
    .expect("sends to uncompressed key");
    let entry = lock_unpoisoned(&kept).remove(0).to_vec();

    let (_rm, restored) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob_uncompressed],
        vec![entry],
    )
    .await;
    restored
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .expect("restored Alice syncs");
    assert!(matches!(
        send_public(&restored, &alice.identity, &bob_uncompressed, &alice.signer, &alice.crypto).await,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(r)) if r == bob_uncompressed.id()
    ));
}

#[tokio::test]
async fn should_sync_many_pages_in_one_batched_pass() {
    let alice = Party::alice();
    let bob = Party::bob();
    let carol = Party::carol();

    let mut entries = Vec::new();
    for (p, target) in [(&alice, &bob), (&bob, &alice), (&carol, &alice)] {
        let (_m, w) = wallet(
            p.phrase,
            &p.identity,
            &[&p.identity, &target.identity],
            vec![],
        )
        .await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        send_private(
            &w,
            &p.identity,
            &target.identity,
            None,
            &p.signer,
            &p.crypto,
            append_entry(&w, 0, vec![], &kept),
        )
        .await
        .unwrap();
        entries.push(lock_unpoisoned(&kept).remove(0).to_vec());
    }
    // Pad to 6 entries across 3 chunks of 2.
    while entries.len() < 6 {
        entries.push(vec![0xEE; 589]);
    }

    let (_m1, single_page) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity, &carol.identity],
        entries.clone(),
    )
    .await;
    single_page
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();

    let (_m2, multi_page) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity, &carol.identity],
        vec![],
    )
    .await;
    publish_chunked(&multi_page, &entries, 2).await;
    let hooked = HookedCrypto::new(ALICE_PHRASE);
    let report = multi_page
        .identity()
        .dashpay()
        .sync_private_contact_requests(&hooked, 16)
        .await
        .unwrap();
    assert_eq!(report.pages_read, 3);
    assert!(report.complete);
    assert_eq!(hooked.scan_calls.load(Ordering::SeqCst), 1);

    let contacts = [bob.id(), carol.id()];
    assert_eq!(
        tracked(&multi_page, ALICE, &contacts).await,
        tracked(&single_page, ALICE, &contacts).await
    );
}

#[tokio::test]
async fn should_persist_resume_and_rewind_private_positions_and_honor_capabilities() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (entry, _) = alice_to_bob([0x55; 43]).await;

    // 1. With capability: position stored after entries; unignore stores rewound position.
    let pers = PrivateTestPersister::attesting(
        PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
    );
    let (_m, bw) = wallet_on(
        Arc::clone(&pers),
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![entry.clone()],
    )
    .await;
    bw.identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .unwrap();
    let positions: Vec<u64> = pers
        .contacts()
        .into_iter()
        .filter_map(|c| {
            c.private_contact_requests_positions
                .get(&bob.id())
                .map(|p| p.position)
        })
        .collect();
    assert_eq!(positions.last().copied(), Some(1));

    // Ignore then unignore rewinds position and clears store_read.
    bw.identity()
        .dashpay()
        .ignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    bw.identity()
        .dashpay()
        .unignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    assert!(!store_read(&bw, BOB).await);
    assert_eq!(
        managed(&bw, BOB, |m| m
            .dashpay()
            .private_contact_requests_position())
        .await,
        0
    );

    // 2. Without capability: scan state is not persisted; reload reads from 0.
    let no_cap = PrivateTestPersister::attesting(PersistenceCapabilities::NONE);
    let (_m2, bw2) = wallet_on(
        Arc::clone(&no_cap),
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![entry],
    )
    .await;
    bw2.identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .unwrap();
    assert_eq!(no_cap.positions_stored(&bob.id()), 0);
}

#[tokio::test]
async fn should_rewind_on_key_addition_and_require_proved_key_coverage() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (entry, _) = alice_to_bob([0x55; 43]).await;

    // 1. Bob initially lacks DECRYPTION_KEY_ID -> sync reads store without opening Alice's entry.
    // Once refresh brings the key, reconcile rewinds and next sync opens it.
    let bob_without_dec = without_key(&bob.identity, DECRYPTION_KEY_ID);
    let (_m, bw) = wallet(
        BOB_PHRASE,
        &bob_without_dec,
        &[&alice.identity, &bob.identity],
        vec![entry.clone()],
    )
    .await;
    bw.identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .unwrap();
    assert!(
        managed(&bw, BOB, |m| m
            .dashpay()
            .incoming_request(&alice.id())
            .is_none())
        .await
    );

    // Public send fetches Bob's full identity from Platform, detects new key, rewinds, re-reads, finds Alice's private request!
    let pub_err = send_public(
        &bw,
        &bob.identity,
        &alice.identity,
        &bob.signer,
        &bob.crypto,
    )
    .await;
    assert!(matches!(
        pub_err,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(s)) if s == alice.id()
    ));
    assert!(
        managed(&bw, BOB, |m| m
            .dashpay()
            .incoming_request(&alice.id())
            .is_some())
        .await
    );

    // 2. Identity fetch proved BELOW store page height -> StaleNodeError::Height.
    let (_m2, bw2) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    serve_pages(&bw2, 10, vec![(0, vec![], 0, 20)]).await;
    let err = send_public(
        &bw2,
        &bob.identity,
        &alice.identity,
        &bob.signer,
        &bob.crypto,
    )
    .await;
    assert!(
        matches!(
            err,
            Err(PlatformWalletError::Sdk(dash_sdk::Error::StaleNode(
                StaleNodeError::Height {
                    expected_height: 20,
                    received_height: 10,
                    ..
                }
            )))
        ),
        "{err:?}"
    );

    // 3. Sender identity fetch failure refuses public send.
    set_identity_known(&bw2, &bob.identity, false).await;
    assert!(send_public(
        &bw2,
        &bob.identity,
        &alice.identity,
        &bob.signer,
        &bob.crypto
    )
    .await
    .is_err());

    // 4. Rewound read counts only when end-reaching page is proved at/above the floor.
    let (_m3, bw3) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    serve_chunks(&bw3, 6, &[(0, 20), (2, 20), (4, 20)]).await;
    bw3.identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 16)
        .await
        .unwrap();
    assert!(store_read(&bw3, BOB).await);
    // Rewind (floor = 20), then serve chunks where end page is at 19 < 20 -> NOT read to end!
    {
        let iw = bw3.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&bw3.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&bob.id())
            .unwrap()
            .rewind_private_store_read();
    }
    serve_chunks(&bw3, 6, &[(0, 19), (2, 20), (4, 19)]).await;
    let rep = bw3
        .identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 16)
        .await
        .unwrap();
    assert!(rep.read_to_end.is_empty());
    assert!(!store_read(&bw3, BOB).await);
}

#[tokio::test]
async fn should_refuse_wrong_seed_preserve_mid_pass_rewind_and_reject_unslotted_key() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (entry, _) = alice_to_bob([0x55; 43]).await;

    // 1. Seed mismatch leaves position at 0 and store unread.
    let (_m, bw) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![entry.clone()],
    )
    .await;
    let err = bw
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await;
    assert!(
        matches!(err, Err(PlatformWalletError::SeedMismatch { .. })),
        "{err:?}"
    );
    assert_eq!(
        managed(&bw, BOB, |m| m
            .dashpay()
            .private_contact_requests_position())
        .await,
        0
    );
    assert!(!store_read(&bw, BOB).await);
    // Correct seed succeeds.
    bw.identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .unwrap();
    assert!(
        managed(&bw, BOB, |m| m
            .dashpay()
            .incoming_request(&alice.id())
            .is_some())
        .await
    );

    // 2. Cursor rewound mid-pass (e.g. unignore) is not overwritten by the in-flight pass.
    // Publish Alice's entry followed by enough 1-entry pages to span two scan batches so
    // batch 1 ingests Alice's entry while ignored and advances position > 0 before batch 2
    // pauses for the mid-pass unignore rewind.
    let mut entries = vec![entry];
    entries.extend((1..=MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES as u8).map(|b| vec![b; 589]));
    let (_m2, bw2) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    publish_chunked(&bw2, &entries, 1).await;
    bw2.identity()
        .dashpay()
        .ignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    let reached = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut hooked = HookedCrypto::new(BOB_PHRASE);
    hooked.before_scan = Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));
    let sync_task = tokio::spawn({
        let bw2 = Arc::clone(&bw2);
        async move {
            bw2.identity()
                .dashpay()
                .sync_private_contact_requests(&hooked, 64)
                .await
        }
    });
    reached.notified().await;
    bw2.identity()
        .dashpay()
        .unignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    release.notify_one();
    let rep = sync_task.await.unwrap().unwrap();
    assert!(rep.read_to_end.is_empty());
    assert!(!store_read(&bw2, BOB).await);
    assert_eq!(
        managed(&bw2, BOB, |m| m
            .dashpay()
            .private_contact_requests_position())
        .await,
        0
    );

    // 3. Key id >= 0x8000_0000 (no hardened BIP-32 slot) refuses sync without advancing cursor.
    let mut bad_alice = identity(ALICE_PHRASE, ALICE);
    let far_key_id: KeyID = 0x8000_0000;
    bad_alice.public_keys_mut().insert(
        far_key_id,
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: far_key_id,
            purpose: Purpose::DECRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(
                PublicKey::from_secret_key(&identity_secret_key(BOB_PHRASE, DECRYPTION_KEY_ID))
                    .serialize()
                    .to_vec(),
            ),
            disabled_at: None,
        }),
    );
    let (_m3, bad_w) = wallet(ALICE_PHRASE, &bad_alice, &[&bad_alice], vec![]).await;
    let err = bad_w
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, usize::MAX)
        .await
        .unwrap_err();
    assert!(
        matches!(err, PlatformWalletError::InvalidIdentityData(_)),
        "{err:?}"
    );
    assert_eq!(
        managed(&bad_w, ALICE, |m| m
            .dashpay()
            .private_contact_requests_position())
        .await,
        0
    );
    assert!(!store_read(&bad_w, ALICE).await);
}

#[test]
fn should_record_a_private_request_deterministically_per_commitment() {
    let request = PrivateContactRequest {
        account_reference: 7,
        extended_public_key: [0x33; COMPACT_XPUB_LEN],
        account_label: Some("label".to_string()),
        auto_accept_proof: None,
        shielded_address: None,
    };
    let rec = |commitment: [u8; 32]| {
        private_request_record(
            Identifier::from(ALICE),
            Identifier::from(BOB),
            1,
            2,
            &request,
            &commitment,
            &[9; 32],
            BLOCK_TIME_MS,
        )
    };
    assert_eq!(rec([1; 32]), rec([1; 32]));
    assert!(rec([1; 32]).came_privately());
    assert_ne!(
        rec([1; 32]).encrypted_public_key,
        rec([2; 32]).encrypted_public_key
    );
    assert_eq!(
        decrypt_extended_public_key(&[9; 32], &rec([1; 32]).encrypted_public_key).unwrap(),
        vec![0x33; COMPACT_XPUB_LEN]
    );
}
