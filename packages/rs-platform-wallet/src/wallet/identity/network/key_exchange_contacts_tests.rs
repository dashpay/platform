//! The contact requests and contacts the wallet makes of the requests it reads through key
//! exchanges, over the reader's canned pages and real entries.

use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
use key_wallet::managed_account::ManagedCoreFundsAccount;

use super::*;
use std::sync::Arc;

use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    PendingContactCrypto, PendingContactCryptoKind, PendingContactCryptoOp,
    PersistenceCapabilities, PersistenceErrorKind,
};
use crate::test_support::RecordingPersister;
use crate::wallet::identity::network::contact_requests::newest_received_per_sender;
use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
use crate::wallet::identity::network::contact_requests::{
    ingest_received_requests, tear_down_stale_external_accounts,
};
use crate::wallet::identity::network::key_exchanges::tests::{
    reload_identity, APPENDED_AT, COUNTS_PROVED_AT,
};
use crate::wallet::identity::network::prepared_payment::contact_key;
use crate::wallet::identity::network::private_contact_requests_v2::requests_read_with;
use crate::wallet::identity::network::private_contact_requests_v2::tests::{
    request, seal, Fixture, TestRequestSource, REQUESTED_AT,
};
use crate::wallet::identity::network::DashPayView;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::KeyExchangeReadDisposition;

/// The raw bytes of an address someone else holds.
fn orchard_address(seed: u8) -> [u8; 43] {
    use orchard::keys::{FullViewingKey, Scope, SpendingKey};

    let spending_key = SpendingKey::from_bytes([seed; 32]).unwrap();
    FullViewingKey::from(&spending_key)
        .address_at(0u32, Scope::External)
        .to_raw_address_bytes()
}

/// A request with an address that can be paid.
fn payable_request(byte: u8) -> PrivateContactRequestV2 {
    PrivateContactRequestV2 {
        shielded_address: Some(orchard_address(byte)),
        ..request(byte)
    }
}

/// A request of DashPay's older types from `sender` to `recipient`, at `version` of its account
/// reference.
fn classical(sender: Identifier, recipient: Identifier, version: u32) -> ContactRequest {
    ContactRequest::new(
        sender,
        recipient,
        4,
        5,
        version << 28 | 0x0123_4567,
        vec![0x96; 96],
        900,
        APPENDED_AT - 1,
    )
}

impl Fixture {
    /// Xavier's requests to Alice, each in a block one second after the one before it.
    fn xaviers_requests(&self, sent: &[PrivateContactRequestV2]) -> TestRequestSource {
        let mut requests = TestRequestSource::new();
        for (counter, request) in sent.iter().enumerate() {
            self.append_xaviers(&mut requests, counter as u64, request);
        }
        requests
    }

    fn append_xaviers(
        &self,
        requests: &mut TestRequestSource,
        counter: u64,
        request: &PrivateContactRequestV2,
    ) {
        requests.append_in_block(
            self.bucket(),
            REQUESTED_AT + counter,
            APPENDED_AT + counter * 1_000,
            seal(&self.exchange, &self.xavier.id, counter, request),
        );
    }

    /// Runs `change` on Alice as the wallet holds her.
    async fn with_alice<R>(
        &self,
        change: impl FnOnce(&mut ManagedIdentity, &WalletPersister) -> R,
    ) -> R {
        let handle = self.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        change(
            info.identity_manager
                .managed_identity_mut(&self.alice.id)
                .unwrap(),
            &handle.persister,
        )
    }

    async fn pending(&self) -> Option<ContactRequest> {
        self.with_alice(|alice, _| {
            alice
                .dashpay()
                .incoming_contact_requests()
                .get(&self.xavier.id)
                .cloned()
        })
        .await
    }

    async fn contact(&self) -> Option<EstablishedContact> {
        self.with_alice(|alice, _| {
            alice
                .dashpay()
                .established_contacts()
                .get(&self.xavier.id)
                .cloned()
        })
        .await
    }

    async fn shielded_address(&self) -> Option<[u8; 43]> {
        self.with_alice(|alice, _| {
            alice
                .dashpay()
                .private_contact(&self.xavier.id)
                .and_then(|private| private.shielded_address)
        })
        .await
    }

    /// Alice sent Xavier a request of an older type, before the upgrade.
    async fn alice_sent_before_the_upgrade(&self) {
        let sent = classical(self.alice.id, self.xavier.id, 0);
        self.with_alice(|alice, persister| alice.add_sent_contact_request(sent, persister))
            .await
            .unwrap();
    }

    /// Gives the wallet the Core account Alice pays Xavier from, as an older request's key builds
    /// it.
    async fn install_core_account(&self) {
        let handle = self.wallet.identity();
        let mut state = handle.core.ledger().write().await.unwrap();
        let (wallet, info) = state.wallet_mut_and_info_mut();
        let account_type = AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: self.alice.id.to_buffer(),
            friend_identity_id: self.xavier.id.to_buffer(),
        };
        let network = key_wallet::Network::Testnet;
        let account_xpub =
            ExtendedPubKey::from_priv(&ExtendedPrivKey::new_master(network, &[0x33; 64]).unwrap());
        let account = key_wallet::Account {
            parent_wallet_id: Some(self.wallet.wallet_id()),
            account_type,
            network,
            account_xpub,
            is_watch_only: true,
        };
        wallet
            .add_account(account_type, Some(account_xpub))
            .unwrap();
        info.core_wallet
            .accounts
            .insert_funds_bearing_account(ManagedCoreFundsAccount::from_account(&account).unwrap())
            .unwrap();
    }

    async fn has_core_account(&self) -> bool {
        let key = contact_key(&self.alice.id, &self.xavier.id);
        let handle = self.wallet.identity();
        let info = handle.core.ledger().read().await.unwrap();
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&key)
    }

    /// The payment refusal of a contact with nothing to pay on the Core chain, as a message.
    async fn core_payment_refusal(&self) -> String {
        let provider = SeedCryptoProvider::from_seed([7; 64], key_wallet::Network::Testnet);
        self.wallet
            .identity()
            .dashpay()
            .reserve_payment_address(&self.alice.id, &self.xavier.id, &provider)
            .await
            .expect_err("nothing to pay")
            .to_string()
    }
}

#[tokio::test]
async fn should_track_a_request_from_a_new_sender_as_pending_once() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let requests = fixture.xaviers_requests(&[payable_request(1)]);

    let report = fixture.read(&requests).await.expect("read");

    let pending = fixture.pending().await.expect("a pending request");
    assert_eq!(report.contact_requests, vec![pending.clone()]);
    assert_eq!(report.unpersisted_identities, Vec::<Identifier>::new());
    assert!(pending.came_through_key_exchange() && pending.came_privately());
    assert_eq!(
        (pending.sender_id, pending.recipient_id),
        (fixture.xavier.id, fixture.alice.id)
    );
    assert_eq!(
        (pending.account_reference, pending.created_at),
        (1, APPENDED_AT)
    );
    assert_eq!(fixture.contact().await, None);
    assert_eq!(fixture.shielded_address().await, Some(orchard_address(1)));
    let stored = fixture
        .persister
        .committed(&fixture.wallet.wallet_id())
        .into_iter()
        .flat_map(|changeset| changeset.contacts)
        .flat_map(|contacts| contacts.incoming_requests.into_values())
        .map(|entry| entry.request)
        .collect::<Vec<_>>();
    assert_eq!(stored, vec![pending]);

    let again = fixture.read(&requests).await.expect("read");
    assert_eq!(again.contact_requests, Vec::new());
}

/// Alice's request of an older type was still open when the network upgraded; Xavier answers it
/// through a key exchange.
#[tokio::test]
async fn should_complete_a_contact_whose_first_request_went_before_the_upgrade() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    fixture.alice_sent_before_the_upgrade().await;

    fixture
        .read(&fixture.xaviers_requests(&[payable_request(1)]))
        .await
        .expect("read");

    let contact = fixture.contact().await.expect("a contact");
    assert!(contact.incoming_request.came_through_key_exchange());
    assert!(!contact.outgoing_request.came_through_key_exchange());
    assert_eq!(contact.contact_account_label.as_deref(), Some("account 1"));
    assert_eq!(contact.contact_shielded_address, Some(orchard_address(1)));
    assert_eq!(fixture.shielded_address().await, Some(orchard_address(1)));
    assert_eq!(fixture.pending().await, None);

    // Xavier pays Alice from her older request, so her receiving account is still built; there is
    // no key to build one to pay Xavier from
    let handle = fixture.wallet.identity();
    let mut info = handle.core.ledger().write().await.unwrap();
    DashPayView::<SpvBroadcaster>::queue_missing_contact_accounts(&mut info);
    let queued: Vec<_> = info
        .identity_manager
        .managed_identity(&fixture.alice.id)
        .unwrap()
        .dashpay()
        .pending_contact_crypto
        .iter()
        .map(|pending| pending.op.clone())
        .collect();
    assert_eq!(queued, vec![PendingContactCryptoOp::RegisterReceiving]);
}

/// Alice answered Xavier's older request through a key exchange, so the steps for both her Core
/// accounts are queued. Once Xavier sends one through a key exchange too, he has no key to pay her
/// by: the step for the account to receive at is dropped, from the store as well, and not queued
/// again. The one for the key his older request gave stays.
#[tokio::test]
async fn should_drop_the_queued_receiving_step_once_both_requests_went_through_a_key_exchange() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut answered = classical(fixture.alice.id, fixture.xavier.id, 0);
    answered.encrypted_public_key = Vec::new();
    answered.core_height_created_at = 0;
    assert!(answered.came_through_key_exchange());
    fixture
        .with_alice(|alice, persister| {
            let older = classical(fixture.xavier.id, fixture.alice.id, 0);
            alice.add_incoming_contact_request(older, persister)?;
            alice.add_sent_contact_request(answered, persister)
        })
        .await
        .unwrap();
    let handle = fixture.wallet.identity();
    {
        let mut info = handle.core.ledger().write().await.unwrap();
        DashPayView::<SpvBroadcaster>::queue_missing_contact_accounts(&mut info);
    }
    assert_eq!(handle.dashpay().pending_contact_crypto_count().await, 2);

    fixture
        .read(&fixture.xaviers_requests(&[payable_request(1)]))
        .await
        .expect("read");

    assert_eq!(handle.dashpay().pending_contact_crypto_count().await, 1);
    let cleared: Vec<_> = fixture
        .persister
        .stored_changesets()
        .into_iter()
        .flat_map(|changeset| changeset.pending_contact_crypto_cleared)
        .map(|key| key.kind)
        .collect();
    assert_eq!(cleared, vec![PendingContactCryptoKind::RegisterReceiving]);
    let mut info = handle.core.ledger().write().await.unwrap();
    assert_eq!(
        DashPayView::<SpvBroadcaster>::queue_missing_contact_accounts(&mut info),
        0
    );
}

/// The host refuses for now to clear a dropped step, which the queue no longer has: the wallet owes
/// it to the store, and clears it there before it stores anything later.
#[tokio::test]
async fn should_clear_a_dropped_step_later_when_the_host_refuses_it_for_now() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let requests = fixture.xaviers_requests(&[payable_request(1)]);
    let mut answered = classical(fixture.alice.id, fixture.xavier.id, 0);
    answered.encrypted_public_key = Vec::new();
    answered.core_height_created_at = 0;
    fixture
        .with_alice(|alice, persister| alice.add_sent_contact_request(answered, persister))
        .await
        .unwrap();
    fixture.read(&requests).await.expect("read");
    fixture
        .with_alice(|alice, _| {
            alice
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: fixture.alice.id,
                    contact_id: fixture.xavier.id,
                    op: PendingContactCryptoOp::RegisterReceiving,
                    enqueued_at_ms: 0,
                })
        })
        .await;
    // The double keeps what it refused too
    let asked_to_clear = || {
        fixture
            .persister
            .stored_changesets()
            .into_iter()
            .flat_map(|changeset| changeset.pending_contact_crypto_cleared)
            .count()
    };

    // The requests are tracked already, so clearing the step is all there is to store
    let identity = fixture.wallet.identity();
    fixture
        .persister
        .refuse_stores(Some(PersistenceErrorKind::Transient));
    identity
        .track_requests_through_key_exchanges(&fixture.crypto)
        .await
        .expect("tracked")
        .1
        .expect("own requests told");
    fixture.persister.refuse_stores(None);
    assert_eq!(identity.dashpay().pending_contact_crypto_count().await, 0);
    assert_eq!(asked_to_clear(), 1);

    fixture.wallet.flush_persist().expect("stored");
    assert_eq!(asked_to_clear(), 2);
}

/// Xavier's older request was rotated twice, so its reference carries version 2. The one through
/// a key exchange replaces it. The Core account Alice paid him from stays for the payments she
/// made, also through the sweep of the older types, and takes no new one; reading the older
/// request again changes nothing back.
#[tokio::test]
async fn should_replace_an_older_request_and_stop_core_payments_to_it() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    fixture.alice_sent_before_the_upgrade().await;
    let older = classical(fixture.xavier.id, fixture.alice.id, 2);
    fixture
        .with_alice(|alice, persister| {
            alice
                .add_incoming_contact_request(older.clone(), persister)
                .unwrap();
            let contact = alice.established_contact_mut(&fixture.xavier.id).unwrap();
            contact.external_account_reference = Some(older.account_reference);
            contact.alias = Some("Xav".to_string());
        })
        .await;
    fixture.install_core_account().await;

    let report = fixture
        .read(&fixture.xaviers_requests(&[payable_request(1)]))
        .await
        .expect("read");

    let contact = fixture.contact().await.expect("a contact");
    assert_eq!(
        report.contact_requests,
        vec![contact.incoming_request.clone()]
    );
    assert!(contact.incoming_request.came_through_key_exchange());
    assert_eq!(contact.alias.as_deref(), Some("Xav"));

    let mut rotated = Vec::new();
    fixture
        .with_alice(|alice, persister| {
            ingest_received_requests(
                alice,
                persister,
                fixture.alice.id,
                newest_received_per_sender([older]),
                &mut rotated,
                &mut Vec::new(),
            )
        })
        .await;
    {
        let handle = fixture.wallet.identity();
        let mut state = handle.core.ledger().write().await.unwrap();
        let (wallet, info) = state.wallet_mut_and_info_mut();
        tear_down_stale_external_accounts(wallet, info, &fixture.alice.id, rotated);
    }
    assert_eq!(fixture.contact().await, Some(contact));
    assert!(fixture.has_core_account().await);
    let refusal = fixture.core_payment_refusal().await;
    assert!(refusal.contains("came through a key exchange"), "{refusal}");
}

/// Each party wrote the other an exchange, so Xavier's requests lie in two buckets. Across them
/// the later block counts, not the higher position; in one block the choice is the same whichever
/// bucket is read first.
#[tokio::test]
async fn should_track_the_newest_request_across_two_exchanges() {
    let mut fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let second = fixture.alice.write_to(&fixture.xavier, 5, 2);
    fixture.source.append_exchange(&second);
    assert_eq!(fixture.sync_exchanges().await.exchanges_opened, 1);
    assert_ne!(fixture.exchange.bucket, second.bucket);

    let first_bucket = fixture.bucket();
    let second_bucket = u16::from(second.bucket);
    let xavier = fixture.xavier.id;
    let mut requests = TestRequestSource::new();
    let older = seal(&fixture.exchange, &xavier, 0, &payable_request(1));
    let copy = vec![0xEE; older.len()];
    requests.append_in_block(first_bucket, REQUESTED_AT, APPENDED_AT, copy);
    requests.append_in_block(first_bucket, REQUESTED_AT, APPENDED_AT, older);
    requests.append_in_block(
        second_bucket,
        REQUESTED_AT + 1,
        APPENDED_AT + 1_000,
        seal(&second, &xavier, 0, &payable_request(2)),
    );
    fixture.read(&requests).await.expect("read");
    assert_eq!(fixture.pending().await.unwrap().account_reference, 2);

    requests.append_in_block(
        first_bucket,
        REQUESTED_AT + 2,
        APPENDED_AT + 2_000,
        seal(&fixture.exchange, &xavier, 1, &payable_request(3)),
    );
    requests.append_in_block(
        second_bucket,
        REQUESTED_AT + 2,
        APPENDED_AT + 2_000,
        seal(&second, &xavier, 1, &payable_request(4)),
    );
    let of_higher_bucket = if first_bucket > second_bucket { 3 } else { 4 };
    // The other one is tracked first, by a read that ends before the higher bucket
    *requests.failing_page.lock().unwrap() = Some(if first_bucket > second_bucket {
        (first_bucket, 2)
    } else {
        (second_bucket, 1)
    });
    fixture.read(&requests).await.expect_err("the page failed");
    assert_eq!(
        fixture.pending().await.unwrap().account_reference,
        7 - of_higher_bucket
    );
    fixture.read(&requests).await.expect("read");
    assert_eq!(
        fixture.pending().await.unwrap().account_reference,
        of_higher_bucket
    );
    let again = fixture.read(&requests).await.expect("read");
    assert_eq!(again.contact_requests, Vec::new());
}

/// Without the keys Alice knows her own requests by, the one Xavier wrote to her is tracked and the
/// signer's error is returned, and what she sent counts as not read: an older request to him waits.
#[tokio::test]
async fn should_track_what_was_received_while_the_signer_gives_no_keys() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut requests = fixture.xaviers_requests(&[payable_request(1)]);
    requests.append_at(
        fixture.bucket(),
        REQUESTED_AT + 1,
        seal(&fixture.exchange, &fixture.alice.id, 0, &payable_request(2)),
    );
    let read_with_xavier =
        || fixture.with_alice(|alice, _| requests_read_with(alice, &fixture.xavier.id).unwrap());
    fixture.crypto.store().withholds_request_keys = true;

    let error = fixture.read(&requests).await.expect_err("no keys");
    assert!(matches!(error, PlatformWalletError::WalletLocked));
    assert!(fixture.pending().await.is_some());
    assert_eq!(read_with_xavier().await, None);

    fixture.crypto.store().withholds_request_keys = false;
    fixture.read(&requests).await.expect("read");
    assert!(read_with_xavier().await.is_some());
    assert_eq!(fixture.contact().await, None);
}

/// Alice is removed and loaded again after her requests were taken from her book: her new book has
/// read none, so none is tracked for it until a sync has read them for it.
#[tokio::test]
async fn should_track_nothing_for_an_identity_loaded_again_meanwhile() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let requests = fixture.xaviers_requests(&[payable_request(1)]);
    fixture.read(&requests).await.expect("read");
    let handle = fixture.wallet.identity();
    let (received, _, _) = handle
        .requests_through_key_exchanges(&fixture.crypto)
        .await
        .unwrap();
    assert_eq!(received.len(), 1);

    reload_identity(&fixture.wallet, &fixture.alice)();
    let contacts = handle.track_requests(received).await.unwrap();

    assert_eq!(
        contacts,
        KeyExchangeContacts {
            identities_replaced: vec![fixture.alice.id],
            ..Default::default()
        }
    );
    assert_eq!(fixture.pending().await, None);
    fixture.sync_exchanges().await;
    fixture.read(&requests).await.expect("read");
    assert!(fixture.pending().await.is_some());
}

/// Alice answers a pending request: the contact it completes takes the label and the address the
/// request carries at the next read.
#[tokio::test]
async fn should_give_a_contact_completed_later_what_the_request_carries() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let requests = fixture.xaviers_requests(&[payable_request(1)]);
    fixture.read(&requests).await.expect("read");
    fixture.alice_sent_before_the_upgrade().await;

    let report = fixture.read(&requests).await.expect("read");

    assert_eq!(report.contact_requests, Vec::new());
    let contact = fixture.contact().await.expect("a contact");
    assert_eq!(contact.contact_account_label.as_deref(), Some("account 1"));
    assert_eq!(contact.contact_shielded_address, Some(orchard_address(1)));
}

/// Xavier repeats his account reference and leaves his label and address out, and the host does
/// not store it: Alice keeps the request, the label and the address she had, until it is stored.
#[tokio::test]
async fn should_keep_the_request_and_its_address_when_a_newer_one_is_not_stored() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    fixture.alice_sent_before_the_upgrade().await;
    fixture
        .read(&fixture.xaviers_requests(&[payable_request(1)]))
        .await
        .expect("read");
    let before = fixture.contact().await.expect("a contact");
    let mut newer = before.incoming_request.clone();
    newer.created_at += 1_000;

    fixture
        .persister
        .refuse_stores(Some(PersistenceErrorKind::Transient));
    fixture
        .with_alice(|alice, persister| {
            alice.track_request_through_key_exchange(newer.clone(), None, None, persister)
        })
        .await
        .expect_err("not stored");
    assert_eq!(fixture.contact().await, Some(before));
    assert_eq!(fixture.shielded_address().await, Some(orchard_address(1)));

    fixture.persister.refuse_stores(None);
    let tracked = fixture
        .with_alice(|alice, persister| {
            alice.track_request_through_key_exchange(newer.clone(), None, None, persister)
        })
        .await;
    assert!(matches!(tracked, Ok(true)));
    let after = fixture.contact().await.expect("a contact");
    assert_eq!(after.incoming_request, newer);
    assert_eq!(
        (after.contact_account_label, after.contact_shielded_address),
        (None, None)
    );
    assert_eq!(fixture.shielded_address().await, None);
}

/// A host that keeps shielded addresses gets the request and its address in one changeset.
#[tokio::test]
async fn should_store_a_request_and_its_address_in_one_changeset() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let host = Arc::new(
        RecordingPersister::new()
            .attesting(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    );
    let persister = WalletPersister::new(fixture.wallet.wallet_id(), Arc::clone(&host) as _);
    let mut request = classical(fixture.xavier.id, fixture.alice.id, 0);
    request.encrypted_public_key = Vec::new();
    request.core_height_created_at = 0;
    let address = orchard_address(1);

    let tracked = fixture
        .with_alice(|alice, _| {
            alice.track_request_through_key_exchange(
                request.clone(),
                None,
                Some(address),
                &persister,
            )
        })
        .await;

    assert!(matches!(tracked, Ok(true)));
    let stored: Vec<_> = host
        .stored_changesets()
        .into_iter()
        .filter_map(|changeset| changeset.contacts)
        .collect();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].incoming_requests.len(), 1);
    assert_eq!(
        stored[0].private_shielded_addresses,
        BTreeMap::from([((fixture.alice.id, fixture.xavier.id), address)])
    );
}

/// The newest request is the one tracked, by its block's time, also when it repeats the account
/// reference of the one before it or carries a lower one.
#[tokio::test]
async fn should_track_the_newest_request_of_a_sender() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    fixture.alice_sent_before_the_upgrade().await;
    let mut requests = fixture.xaviers_requests(&[payable_request(9), payable_request(5)]);

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.contact_requests.len(), 1);
    let contact = fixture.contact().await.expect("a contact");
    assert_eq!(contact.incoming_request.account_reference, 5);
    assert_eq!(fixture.shielded_address().await, Some(orchard_address(5)));

    let repeated = PrivateContactRequestV2 {
        account_label: Some("  savings ".to_string()),
        shielded_address: None,
        ..payable_request(5)
    };
    fixture.append_xaviers(&mut requests, 2, &repeated);
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.contact_requests.len(), 1);
    let contact = fixture.contact().await.expect("a contact");
    assert_eq!(contact.incoming_request.created_at, APPENDED_AT + 2_000);
    assert_eq!(contact.contact_account_label.as_deref(), Some("savings"));
    assert_eq!(
        fixture.shielded_address().await,
        None,
        "the address of the request it replaces is not kept"
    );
}

/// Two requests of one block have one time: the one appended last counts, with what it carries,
/// whatever its account reference.
#[tokio::test]
async fn should_track_the_last_of_two_requests_of_one_block() {
    for later in [
        payable_request(3),
        PrivateContactRequestV2 {
            account_reference: 7,
            ..payable_request(3)
        },
    ] {
        let fixture = Fixture::new(COUNTS_PROVED_AT).await;
        fixture.alice_sent_before_the_upgrade().await;
        let mut requests = TestRequestSource::new();
        requests.page_size = 1;
        let earlier = PrivateContactRequestV2 {
            account_reference: 7,
            ..payable_request(2)
        };
        for (counter, request) in [&earlier, &later].into_iter().enumerate() {
            requests.append_at(
                fixture.bucket(),
                REQUESTED_AT,
                seal(
                    &fixture.exchange,
                    &fixture.xavier.id,
                    counter as u64,
                    request,
                ),
            );
        }
        // Read apart: the first is tracked when the second comes
        *requests.failing_page.lock().unwrap() = Some((fixture.bucket(), 1));
        fixture.read(&requests).await.expect_err("the page failed");
        assert_eq!(fixture.shielded_address().await, Some(orchard_address(2)));
        fixture.read(&requests).await.expect("read");

        let contact = fixture.contact().await.expect("a contact");
        assert_eq!(
            contact.incoming_request.account_reference,
            later.account_reference
        );
        assert_eq!(contact.contact_account_label.as_deref(), Some("account 3"));
        assert_eq!(fixture.shielded_address().await, Some(orchard_address(3)));
    }
}

/// Xavier holds the exchange's secret too, so he can write a request in Alice's own direction. It
/// does not make him a contact she never accepted.
#[tokio::test]
async fn should_not_take_a_request_in_the_identitys_own_direction_as_sent() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut requests = fixture.xaviers_requests(&[payable_request(1)]);
    requests.append_at(
        fixture.bucket(),
        REQUESTED_AT + 1,
        seal(&fixture.exchange, &fixture.alice.id, 0, &payable_request(2)),
    );

    let report = fixture.read(&requests).await.expect("read");

    assert_eq!(report.requests_opened, 2);
    assert!(fixture.pending().await.is_some());
    assert_eq!(fixture.contact().await, None);
    let sent = fixture
        .with_alice(|alice, _| {
            alice
                .dashpay()
                .outgoing_request(&fixture.xavier.id)
                .cloned()
        })
        .await;
    assert_eq!(sent, None);
}

#[tokio::test]
async fn should_track_an_ignored_senders_request_once_no_longer_ignored() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    fixture
        .with_alice(|alice, _| alice.ignore_sender(&fixture.xavier.id))
        .await;
    let requests = fixture.xaviers_requests(&[payable_request(1)]);

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.requests_opened, 1);
    assert_eq!(report.contact_requests, Vec::new());
    assert_eq!(fixture.pending().await, None);

    fixture
        .with_alice(|alice, _| alice.unignore_sender(&fixture.xavier.id))
        .await;
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.entries_read, 0, "it is taken from the book");
    assert_eq!(report.contact_requests.len(), 1);
    assert!(fixture.pending().await.is_some());
}

/// The page is kept and the contact request then fails to store: the read says so, tracks
/// nothing, and the next one tracks it.
#[tokio::test]
async fn should_track_a_request_the_host_did_not_store_on_the_next_read() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    fixture.read(&TestRequestSource::new()).await.expect("read");
    let requests = fixture.xaviers_requests(&[payable_request(1)]);
    fixture
        .with_alice(|alice, _| alice.ignore_sender(&fixture.xavier.id))
        .await;
    fixture.read(&requests).await.expect("read");
    fixture
        .with_alice(|alice, _| alice.unignore_sender(&fixture.xavier.id))
        .await;

    fixture.refuse_the_store_after_page(&requests, 1, PersistenceErrorKind::Transient);
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.unpersisted_identities, vec![fixture.alice.id]);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::ReadAgain);
    assert_eq!(report.contact_requests, Vec::new());
    assert_eq!(fixture.pending().await, None);

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.unpersisted_identities, Vec::<Identifier>::new());
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert!(fixture.pending().await.is_some());
}

/// The second page of the bucket does not come: the request of the first is tracked all the same.
#[tokio::test]
async fn should_track_what_was_kept_before_a_read_failed() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut requests = fixture.xaviers_requests(&[payable_request(1), payable_request(2)]);
    requests.page_size = 1;
    *requests.failing_page.lock().unwrap() = Some((fixture.bucket(), 1));

    fixture.read(&requests).await.expect_err("the page failed");
    assert_eq!(fixture.pending().await.unwrap().account_reference, 1);

    fixture.read(&requests).await.expect("read");
    assert_eq!(fixture.pending().await.unwrap().account_reference, 2);
}

/// An address that is no address is left out; the request still counts.
#[tokio::test]
async fn should_leave_out_a_shielded_address_that_is_not_one() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let requests = fixture.xaviers_requests(&[PrivateContactRequestV2 {
        shielded_address: Some([0xFF; 43]),
        ..request(1)
    }]);

    fixture.read(&requests).await.expect("read");

    assert!(fixture.pending().await.is_some());
    assert_eq!(fixture.shielded_address().await, None);
}
