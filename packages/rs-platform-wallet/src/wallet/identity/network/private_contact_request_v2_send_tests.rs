//! `PlatformWallet::send_contact_request_through` and the accept built on it, from the first check
//! to the request read back, over the key exchange send's fixtures: real entries, a real shielded
//! store, canned pages, and a payment step that appends what it is handed.

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use tokio::sync::Mutex as AsyncMutex;

use super::whole_send::{bound_wallet_of, LiveWrites, SharedSource, SEED};
use super::*;
use crate::wallet::identity::network::dashpay_contract;
use crate::wallet::identity::network::private_contact_requests_v2::tests::{
    request, seal as seal_request, TestRequestSource, REQUESTED_AT,
};
use crate::wallet::identity::network::private_contact_requests_v2::PrivateContactRequestV2Source;
use crate::wallet::identity::types::dashpay::contact_request::key_exchange_address_reference;
use crate::wallet::platform_wallet::{ContactRequestSources, ContactRequestToSend};
use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
use crate::wallet::shielded::{shielded_identity_account_index, NetworkShieldedCoordinator};
use crate::{AutoAcceptProofSource, ContactRequest, EstablishedContact};
use dpp::data_contract::accessors::v0::DataContractV0Getters;

struct SharedRequests(AsyncMutex<TestRequestSource>);

#[async_trait::async_trait]
impl PrivateContactRequestV2Source for SharedRequests {
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<(PrivateDocumentEntries, u64), PlatformWalletError> {
        let requests = self.0.lock().await;
        requests.page(contract_id, bucket, start_position).await
    }
}

/// A network the wallets of a test share: what is appended to both contracts' buckets.
struct Chain {
    exchanges: SharedSource,
    requests: SharedRequests,
    /// The block the next payment lands in.
    height: AtomicUsize,
}

impl Chain {
    fn new(parties: &[&Party]) -> Self {
        Self {
            exchanges: SharedSource(AsyncMutex::new(TestSource::new(parties))),
            requests: SharedRequests(AsyncMutex::new(TestRequestSource::new())),
            height: AtomicUsize::new(REQUESTED_AT as usize),
        }
    }

    /// Appends every target's entries, as a block that executes the transition does.
    async fn append(&self, targets: Vec<PrivateDocumentEntriesTarget>) -> u64 {
        let height = self.height.fetch_add(1, Ordering::SeqCst) as u64;
        for target in targets {
            for entry in target.entries {
                if target.data_contract_id == key_exchange_contract::ID {
                    let bucket = u8::try_from(target.bucket).expect("a bucket of the type");
                    self.exchanges.0.lock().await.append(bucket, entry.to_vec());
                } else {
                    let mut requests = self.requests.0.lock().await;
                    requests.append_in_block(
                        target.bucket,
                        height,
                        APPENDED_AT + height,
                        entry.to_vec(),
                    );
                }
            }
        }
        // The counts a send proves itself are of a block past every payment (`LiveWrites`)
        1_000
    }
}

/// Alice's wallet, bound to a shielded store with one note, her identity's account included.
struct Sender {
    alice: Party,
    crypto: WriterCrypto,
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    store: Arc<CapturingPersistence>,
    _manager: Box<dyn std::any::Any>,
    _dir: tempfile::TempDir,
}

fn identity_account() -> u32 {
    shielded_identity_account_index(0).expect("an account")
}

impl Sender {
    async fn new() -> Self {
        Self::with_notes(true).await
    }

    async fn with_notes(funded: bool) -> Self {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, funded).await;
        // Again, now that the wallet holds the identity: its account is bound with the others
        wallet
            .bind_shielded(&SEED, &[0], &coordinator)
            .await
            .expect("bound");
        assert!(wallet
            .shielded_account_indices()
            .await
            .contains(&identity_account()));
        Self {
            crypto: WriterCrypto::of(&[&alice]),
            alice,
            wallet,
            coordinator,
            store: Arc::clone(&manager.persister),
            _manager: Box::new(manager),
            _dir: dir,
        }
    }

    fn to<'a>(&'a self, recipient: &'a Party, is_reply: bool) -> ContactRequestToSend<'a> {
        ContactRequestToSend {
            sender_id: &self.alice.id,
            recipient_id: &recipient.id,
            account_label: Some("savings".to_string()),
            auto_accept_proof: AutoAcceptProofSource::None,
            is_reply,
        }
    }

    /// Sends to `recipient`, paying with `pay`.
    async fn send<Paid>(
        &self,
        chain: &Chain,
        recipient: &Party,
        is_reply: bool,
        pay: impl FnOnce(Vec<PrivateDocumentEntriesTarget>) -> Paid,
    ) -> Result<Option<ContactRequest>, PlatformWalletError>
    where
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        // Past every exchange the chain holds
        let writes = LiveWrites::at_height(&self.alice, recipient, &chain.exchanges, 1_500);
        self.send_judging_by(chain, &writes, recipient, is_reply, pay)
            .await
    }

    async fn send_judging_by<Paid>(
        &self,
        chain: &Chain,
        writes: &LiveWrites<'_>,
        recipient: &Party,
        is_reply: bool,
        pay: impl FnOnce(Vec<PrivateDocumentEntriesTarget>) -> Paid,
    ) -> Result<Option<ContactRequest>, PlatformWalletError>
    where
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        self.wallet
            .send_contact_request_through(
                &self.coordinator,
                0,
                identity_account(),
                self.to(recipient, is_reply),
                &self.crypto,
                ContactRequestSources {
                    exchanges: &chain.exchanges,
                    identities: writes,
                    requests: &chain.requests,
                },
                pay,
            )
            .await
    }

    /// Sends to `recipient` with a payment that lands: the request, and what was paid for.
    async fn send_landing(
        &self,
        chain: &Chain,
        recipient: &Party,
    ) -> (ContactRequest, Vec<PrivateDocumentEntriesTarget>) {
        let paid = AsyncMutex::new(Vec::new());
        let sent = self
            .send(chain, recipient, false, |targets| {
                let paid = &paid;
                async move {
                    *paid.lock().await = targets.clone();
                    Ok(chain.append(targets).await)
                }
            })
            .await
            .expect("sent")
            .expect("not a reply");
        (sent, paid.into_inner())
    }

    async fn sync(&self, chain: &Chain) {
        self.wallet
            .identity()
            .sync_private_contact_requests_v2_from(&chain.requests, &chain.exchanges, &self.crypto)
            .await
            .expect("read");
    }

    async fn contact(&self, contact: &Party) -> Option<EstablishedContact> {
        let info = self.wallet.identity().core.ledger().read().await.unwrap();
        info.identity_manager
            .managed_identity(&self.alice.id)
            .unwrap()
            .dashpay()
            .established_contacts()
            .get(&contact.id)
            .cloned()
    }

    async fn outgoing(&self, contact: &Party) -> Option<ContactRequest> {
        let info = self.wallet.identity().core.ledger().read().await.unwrap();
        info.identity_manager
            .managed_identity(&self.alice.id)
            .unwrap()
            .dashpay()
            .outgoing_request(&contact.id)
            .cloned()
    }

    /// The address the wallet gives `contact` in its request of `account_reference`.
    async fn address_for(&self, contact: &Party, account_reference: u32) -> [u8; 43] {
        self.wallet
            .identity()
            .contact_shielded_address_of_account(
                &self.alice.id,
                &contact.id,
                key_exchange_address_reference(account_reference),
                identity_account(),
            )
            .await
            .expect("derived")
            .expect("the account is bound")
            .address
    }
}

fn stores_of(targets: &[PrivateDocumentEntriesTarget]) -> Vec<(Identifier, &str)> {
    targets
        .iter()
        .map(|target| (target.data_contract_id, target.document_type_name.as_str()))
        .collect()
}

/// The first request to an identity goes out with the exchange it is written under, in one
/// payment, and is tracked once read back. The recipient's wallet, which knows neither, reads
/// both and holds a pending request with the address to pay. A second request to the same
/// identity is a rotation: under the exchange kept, alone in its payment, at the next counter
/// and with another address, which replaces the first for the recipient.
#[tokio::test]
async fn should_send_a_request_with_its_exchange_in_one_payment_then_rotate_under_it() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let dashpay = dashpay_contract().unwrap().id();

    let (first, paid) = sender.send_landing(&chain, &bob).await;
    assert_eq!(
        stores_of(&paid),
        vec![
            (key_exchange_contract::ID, KEY_EXCHANGE_DOCUMENT_TYPE_NAME),
            (dashpay, PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME),
        ]
    );
    assert_eq!(paid[0].bucket, paid[1].bucket);
    assert!(first.came_through_key_exchange());
    assert_eq!(
        (first.sender_id, first.recipient_id, first.account_reference),
        (sender.alice.id, bob.id, 0)
    );
    assert_eq!(sender.outgoing(&bob).await, Some(first));

    let (bobs_wallet, _) = wallet_of(&[&bob]).await;
    let bobs_crypto = TestCrypto::of(&[&bob]);
    let read = || async {
        bobs_wallet
            .identity()
            .sync_private_contact_requests_v2_from(&chain.requests, &chain.exchanges, &bobs_crypto)
            .await
            .expect("bob reads")
    };
    let bobs_address = || async {
        let info = bobs_wallet.identity().core.ledger().read().await.unwrap();
        info.identity_manager
            .managed_identity(&bob.id)
            .unwrap()
            .dashpay()
            .private_shielded_address(&sender.alice.id)
    };
    assert_eq!(read().await.contact_requests.len(), 1);
    assert_eq!(
        bobs_address().await,
        Some(sender.address_for(&bob, 0).await)
    );
    let kept = book_of(&bobs_wallet, &bob.id).await;
    let PrivateContactRequestV2Contents::Request(opened) = &kept
        .private_contact_requests_v2()
        .values()
        .next()
        .expect("kept")
        .contents
    else {
        panic!("a request the type takes");
    };
    assert!(!opened.has_address_roots(), "no Core address to pay");
    assert_eq!(opened.account_label.as_deref(), Some("savings"));

    let (second, paid) = sender.send_landing(&chain, &bob).await;
    assert_eq!(
        stores_of(&paid),
        vec![(dashpay, PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)]
    );
    assert_eq!(second.account_reference, 1);
    let counters: Vec<u64> = book_of(&sender.wallet, &sender.alice.id)
        .await
        .private_contact_requests_v2()
        .values()
        .map(|request| request.counter)
        .collect();
    assert_eq!(counters, vec![0, 1]);
    read().await;
    assert_eq!(
        bobs_address().await,
        Some(sender.address_for(&bob, 1).await)
    );
    assert_ne!(
        sender.address_for(&bob, 0).await,
        sender.address_for(&bob, 1).await
    );
}

/// A reply goes under the exchange the other party wrote, and completes the contact with what
/// its request carries. A reply to a request already answered pays for nothing.
#[tokio::test]
async fn should_reply_under_the_senders_exchange_and_pay_for_one_reply_only() {
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let exchange = xavier.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let mut theirs = request(1);
    theirs.shielded_address = Some(sender_address());
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        seal_request(&exchange, &xavier.id, 0, &theirs),
    );
    sender.sync(&chain).await;
    assert_eq!(sender.contact(&xavier).await, None);

    let replied = sender
        .send(&chain, &xavier, true, |targets| async {
            assert_eq!(targets.len(), 1, "no second exchange");
            assert_eq!(targets[0].bucket, u16::from(exchange.bucket));
            Ok(chain.append(targets).await)
        })
        .await
        .expect("replied")
        .expect("a reply was sent");
    let contact = sender.contact(&xavier).await.expect("established");
    assert_eq!(contact.outgoing_request, replied);
    assert_eq!(contact.incoming_request.sender_id, xavier.id);
    assert_eq!(contact.contact_account_label.as_deref(), Some("account 1"));
    assert_eq!(contact.contact_shielded_address, Some(sender_address()));

    let again = sender
        .send(&chain, &xavier, true, |_| async {
            panic!("nothing is paid for")
        })
        .await
        .expect("adopted");
    assert_eq!(again, None);
}

/// A valid Orchard address of another wallet.
fn sender_address() -> [u8; 43] {
    crate::wallet::shielded::OrchardKeySet::from_seed(&[9; 64], key_wallet::Network::Testnet, 0)
        .expect("keys")
        .default_address
        .to_raw_address_bytes()
}

/// A payment that settled and whose entry no node shows yet leaves the request pending, as sent,
/// and nothing tracked. Until the contact's bucket is read to the block it settled in, another
/// request to that contact is refused with nothing paid, although the exchanges are read past it.
/// Once the entry is served the request is tracked, and the next one is a rotation.
#[tokio::test(start_paused = true)]
async fn should_hold_the_contact_until_its_bucket_is_read_to_the_last_payment() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob).await;

    const SETTLED_AT: u64 = 1_200;
    chain.requests.0.lock().await.proved_at = SETTLED_AT - 1;
    let withheld = AsyncMutex::new(Vec::new());
    let pending = sender
        .send(&chain, &bob, false, |targets| {
            let withheld = &withheld;
            async move {
                *withheld.lock().await = targets;
                Ok(SETTLED_AT)
            }
        })
        .await
        .expect_err("not read back");
    assert!(
        matches!(pending.dispatched_source(), PlatformWalletError::PrivateContactRequestPending(id) if *id == bob.id),
        "{pending:?}"
    );
    assert_eq!(pending.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(
        sender
            .outgoing(&bob)
            .await
            .map(|request| request.account_reference),
        Some(0),
        "a request is recorded once it is read"
    );

    let held = sender
        .send(&chain, &bob, false, |_| async {
            panic!("nothing is paid for")
        })
        .await
        .expect_err("held");
    assert!(
        matches!(held, PlatformWalletError::KeyExchangeScanBehind { .. }),
        "{held:?}"
    );
    assert_eq!(held.payment_delivery(), PaymentDelivery::NotSent);
    assert!(held.is_retryable());

    chain.append(withheld.into_inner()).await;
    chain.requests.0.lock().await.proved_at = SETTLED_AT;
    let (next, _) = sender.send_landing(&chain, &bob).await;
    assert_eq!(next.account_reference, 2);
}

/// A host that does not store the contact leaves a paid request untracked. It is not paid for
/// again while the store fails, and is adopted once it works.
#[tokio::test(start_paused = true)]
async fn should_not_pay_again_while_the_host_does_not_store_the_contact() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender
        .store
        .fail_contact_stores
        .store(true, Ordering::SeqCst);
    let pending = sender
        .send(&chain, &bob, true, |targets| async {
            Ok(chain.append(targets).await)
        })
        .await
        .expect_err("not tracked");
    assert_eq!(pending.payment_delivery(), PaymentDelivery::MaybeSent);

    let nothing_paid = |_| async { panic!("nothing is paid for") };
    let refused = sender
        .send(&chain, &bob, true, nothing_paid)
        .await
        .expect_err("refused");
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);

    sender
        .store
        .fail_contact_stores
        .store(false, Ordering::SeqCst);
    let adopted = sender
        .send(&chain, &bob, true, nothing_paid)
        .await
        .expect("adopted");
    assert_eq!(adopted, None);
    assert!(sender.outgoing(&bob).await.is_some());
}

/// A request a saved, unconfirmed spend carries holds its contact, and no other: until the entry
/// is read from the store, which shows it landed.
#[tokio::test]
async fn should_refuse_a_request_while_a_saved_spend_carries_one_to_the_contact() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    sender.send_landing(&chain, &bob).await;
    sender.send_landing(&chain, &carol).await;
    let saved = AsyncMutex::new(Vec::new());
    sender
        .send(&chain, &bob, false, |targets| {
            let saved = &saved;
            async move {
                *saved.lock().await = targets;
                Err(not_answered())
            }
        })
        .await
        .expect_err("the payment's own error");
    let targets = saved.into_inner();
    let entries = vec![(targets[0].bucket, targets[0].entries[0].to_vec())];
    let identity = sender.wallet.identity();
    let refused = identity
        .refuse_pending_private_contact_request_v2(&sender.alice.id, &bob.id, &entries)
        .await
        .expect_err("held");
    assert!(
        matches!(refused, PlatformWalletError::PrivateContactRequestPending(id) if id == bob.id),
        "{refused:?}"
    );
    identity
        .refuse_pending_private_contact_request_v2(&sender.alice.id, &carol.id, &entries)
        .await
        .expect("another contact's");

    chain.append(targets).await;
    sender.sync(&chain).await;
    identity
        .refuse_pending_private_contact_request_v2(&sender.alice.id, &bob.id, &entries)
        .await
        .expect("it landed");
}

/// Both parties can write in either direction, so an entry in the wallet's own counts as sent
/// only with the address the wallet derives for that contact: one the counterparty wrote there is
/// kept and tracked as nothing, and one the wallet wrote before it was restored from its seed is
/// tracked again.
#[tokio::test]
async fn should_track_as_sent_only_a_request_with_the_wallets_own_address() {
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let exchange = xavier.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let bucket = u16::from(exchange.bucket);
    let mut forged = request(0);
    forged.shielded_address = Some(sender_address());
    chain.requests.0.lock().await.append_at(
        bucket,
        REQUESTED_AT,
        seal_request(&exchange, &sender.alice.id, 0, &forged),
    );
    sender.sync(&chain).await;
    assert_eq!(sender.outgoing(&xavier).await, None);

    let mut own = request(3);
    own.shielded_address = Some(sender.address_for(&xavier, 3).await);
    chain.requests.0.lock().await.append_at(
        bucket,
        REQUESTED_AT + 1,
        seal_request(&exchange, &sender.alice.id, 1, &own),
    );
    sender.sync(&chain).await;
    let tracked = sender.outgoing(&xavier).await.expect("the wallet's own");
    assert_eq!(tracked.account_reference, 3);
}

/// A signing key gone by the time the exchange is sealed stops the payment for both entries: the
/// request under an exchange nobody accepts would be paid for and never read.
#[tokio::test]
async fn should_pay_for_neither_entry_when_the_signing_key_is_gone_after_signing() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let mut writes = LiveWrites::new(&sender.alice, &bob, &chain.exchanges);
    writes.signing_key = None;
    let refused = sender
        .send_judging_by(&chain, &writes, &bob, false, |_| async {
            panic!("nothing is paid for")
        })
        .await
        .expect_err("refused");
    assert!(
        matches!(refused, PlatformWalletError::KeyExchangeKeyNoLongerInForce { identity, .. } if identity == sender.alice.id),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(sender.crypto.signatures(), 1);
    sender.send_landing(&chain, &bob).await;
}

/// A contact can append an address it was given again, in the sender's direction. It undoes no
/// rotation: the request with the highest reference stays the latest, for the wallet that sent it
/// and for one restored from the seed, and the next one takes a reference not used before.
#[tokio::test]
async fn should_keep_the_latest_request_when_the_contact_repeats_an_older_address() {
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let exchange = xavier.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    sender.send_landing(&chain, &xavier).await;
    let (latest, _) = sender.send_landing(&chain, &xavier).await;
    assert_eq!(latest.account_reference, 1);

    let mut repeated = request(0);
    repeated.shielded_address = Some(sender.address_for(&xavier, 0).await);
    chain.requests.0.lock().await.append_in_block(
        u16::from(exchange.bucket),
        REQUESTED_AT + 100,
        APPENDED_AT + REQUESTED_AT + 100,
        seal_request(&exchange, &sender.alice.id, 2, &repeated),
    );
    sender.sync(&chain).await;
    assert_eq!(sender.outgoing(&xavier).await, Some(latest.clone()));

    let restored = Sender::new().await;
    restored.sync(&chain).await;
    assert_eq!(restored.outgoing(&xavier).await, Some(latest));

    let (next, _) = sender.send_landing(&chain, &xavier).await;
    assert_eq!(next.account_reference, 2);
}

/// An address an older request gave the contact is not one of a request through a key exchange: a
/// contact that seals one with it is not taken for the wallet, whose own request is tracked.
#[tokio::test]
async fn should_not_take_an_older_requests_address_for_the_wallets_own() {
    const OLDER_REFERENCE: u32 = 0x0123_4567;
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let exchange = xavier.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let older = ContactRequest::new(
        sender.alice.id,
        xavier.id,
        0,
        0,
        OLDER_REFERENCE,
        vec![7; 96],
        1,
        1,
    );
    {
        let identity = sender.wallet.identity();
        let mut info = identity.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&sender.alice.id)
            .unwrap()
            .add_sent_contact_request(older.clone(), &identity.persister)
            .unwrap();
    }
    let given = sender
        .wallet
        .identity()
        .contact_shielded_address_of_account(
            &sender.alice.id,
            &xavier.id,
            older.shielded_address_reference(),
            identity_account(),
        )
        .await
        .unwrap()
        .expect("bound");
    let mut repeated = request(0);
    repeated.account_reference = OLDER_REFERENCE;
    repeated.shielded_address = Some(given.address);
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        seal_request(&exchange, &sender.alice.id, 0, &repeated),
    );

    sender.sync(&chain).await;
    assert_eq!(sender.outgoing(&xavier).await, Some(older));
    let (sent, _) = sender.send_landing(&chain, &xavier).await;
    assert_eq!(sent.account_reference, 0);
    assert_eq!(sender.outgoing(&xavier).await, Some(sent));
}

/// A reply already sent is adopted by a wallet with no notes to pay with: only a request that is
/// paid for needs them.
#[tokio::test]
async fn should_adopt_a_sent_request_without_funds_and_refuse_a_new_one() {
    let sender = Sender::with_notes(false).await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let exchange = xavier.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let nothing_paid = |_| async { panic!("nothing is paid for") };
    let refused = sender
        .send(&chain, &xavier, true, nothing_paid)
        .await
        .expect_err("no notes");
    assert!(
        matches!(
            refused,
            PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { .. }
        ),
        "{refused:?}"
    );

    let mut own = request(0);
    own.shielded_address = Some(sender.address_for(&xavier, 0).await);
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        seal_request(&exchange, &sender.alice.id, 0, &own),
    );
    let adopted = sender
        .send(&chain, &xavier, true, nothing_paid)
        .await
        .expect("adopted");
    assert_eq!(adopted, None);
}

/// A sender whose own shielded account is not bound has no address to give, and a label past the
/// type's bound cannot be sealed: both are refused with nothing signed or paid.
#[tokio::test]
async fn should_refuse_a_request_nobody_could_pay_or_seal_before_paying() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let writes = LiveWrites::new(&sender.alice, &bob, &chain.exchanges);
    let cases = [
        (identity_account() + 7, "savings".to_string()),
        (identity_account(), "x".repeat(64)),
    ];
    for (account, label) in cases {
        let mut new = sender.to(&bob, false);
        new.account_label = Some(label);
        let refused = sender
            .wallet
            .send_contact_request_through(
                &sender.coordinator,
                0,
                account,
                new,
                &sender.crypto,
                ContactRequestSources {
                    exchanges: &chain.exchanges,
                    identities: &writes,
                    requests: &chain.requests,
                },
                |_| async { panic!("nothing is paid for") },
            )
            .await
            .expect_err("refused");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert!(
            matches!(
                refused.dispatched_source(),
                PlatformWalletError::ShieldedNotBound | PlatformWalletError::InvalidParameter(_)
            ),
            "{refused:?}"
        );
    }
    assert_eq!(sender.crypto.signatures(), 0);
}
