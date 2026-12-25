//! `PlatformWallet::send_contact_request_through` and the accept built on it, from the first check
//! to the request read back, over the key exchange send's fixtures: real entries, a real shielded
//! store, canned pages, and a payment step that appends what it is handed.

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use tokio::sync::Mutex as AsyncMutex;

use super::whole_send::{bound_wallet_of, save_spend, LiveWrites, SharedSource, SEED};
use super::*;
use crate::wallet::identity::network::dashpay_contract;
use crate::wallet::identity::network::private_contact_requests_v2::tests::{
    request, seal as seal_request, seal_with_salt, TestRequestSource, REQUESTED_AT,
};
use crate::wallet::identity::network::private_contact_requests_v2::PrivateContactRequestV2Source;
use crate::wallet::identity::network::provisional_contact_request_rules::provisional_address_roots;
use crate::wallet::identity::network::ReplyOutcome;
use crate::wallet::identity::types::dashpay::contact_request::key_exchange_address_reference;
use crate::wallet::platform_wallet::{ContactRequestSources, ContactRequestToSend};
use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
use crate::wallet::shielded::{shielded_identity_account_index, NetworkShieldedCoordinator};
use crate::KeyExchangeRequestIntent::{First, Rotation};
use crate::{
    ContactRequest, EstablishedContact, KeyExchangeRequestIntent, KeyExchangeRequestOutcome,
    PaymentStarted,
};
use dash_sdk::platform::dashpay::PrivateContactRequestV2;
use dpp::dashcore::hashes::sha256;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use platform_encryption::{private_document_exchange_entry_salt, ContactRequestV2Keys};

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
    manager: Arc<PlatformWalletManager<CapturingPersistence>>,
    dir: tempfile::TempDir,
}

fn identity_account() -> u32 {
    shielded_identity_account_index(0).expect("an account")
}

/// A payment step no send may reach.
async fn nothing_paid(
    _: Vec<PrivateDocumentEntriesTarget>,
    _: PaymentStarted,
) -> Result<u64, PlatformWalletError> {
    panic!("nothing is paid for")
}

fn sent(outcome: KeyExchangeRequestOutcome) -> ContactRequest {
    match outcome {
        KeyExchangeRequestOutcome::Sent(request) => request,
        KeyExchangeRequestOutcome::AlreadySent(request) => panic!("adopted {request:?}"),
    }
}

impl Sender {
    async fn new() -> Self {
        Self::with_notes(true).await
    }

    async fn with_notes(funded: bool) -> Self {
        Self::on(
            tempfile::tempdir().expect("temporary shielded store"),
            funded,
        )
        .await
    }

    /// The wallet over the shielded store kept under `dir`, with nothing else kept.
    async fn on(dir: tempfile::TempDir, funded: bool) -> Self {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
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
            manager,
            dir,
        }
    }

    fn to<'a>(
        &'a self,
        recipient: &'a Party,
        intent: KeyExchangeRequestIntent,
    ) -> ContactRequestToSend<'a> {
        ContactRequestToSend {
            sender_id: &self.alice.id,
            recipient_id: &recipient.id,
            account_label: Some("savings".to_string()),
            intent,
        }
    }

    /// Sends to `recipient`, paying with `pay`.
    async fn send<Paid>(
        &self,
        chain: &Chain,
        recipient: &Party,
        intent: KeyExchangeRequestIntent,
        pay: impl FnOnce(Vec<PrivateDocumentEntriesTarget>, PaymentStarted) -> Paid,
    ) -> Result<KeyExchangeRequestOutcome, PlatformWalletError>
    where
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        // Past every exchange the chain holds
        let writes = LiveWrites::at_height(&self.alice, recipient, &chain.exchanges, 1_500);
        self.send_judging_by(chain, &writes, recipient, intent, pay)
            .await
    }

    async fn send_judging_by<Paid>(
        &self,
        chain: &Chain,
        writes: &LiveWrites<'_>,
        recipient: &Party,
        intent: KeyExchangeRequestIntent,
        pay: impl FnOnce(Vec<PrivateDocumentEntriesTarget>, PaymentStarted) -> Paid,
    ) -> Result<KeyExchangeRequestOutcome, PlatformWalletError>
    where
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        self.wallet
            .send_contact_request_through(
                &self.coordinator,
                0,
                identity_account(),
                self.to(recipient, intent),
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
        intent: KeyExchangeRequestIntent,
    ) -> (ContactRequest, Vec<PrivateDocumentEntriesTarget>) {
        let paid = AsyncMutex::new(Vec::new());
        let outcome = self
            .send(chain, recipient, intent, |targets, started| {
                let paid = &paid;
                async move {
                    started.mark();
                    *paid.lock().await = targets.clone();
                    Ok(chain.append(targets).await)
                }
            })
            .await
            .expect("sent");
        (sent(outcome), paid.into_inner())
    }

    /// Sends to `recipient` with a payment that settles at `settled_at` while no node shows its
    /// entries: the send's error, and what was paid for.
    async fn send_unseen(
        &self,
        chain: &Chain,
        recipient: &Party,
        intent: KeyExchangeRequestIntent,
        settled_at: u64,
    ) -> (PlatformWalletError, Vec<PrivateDocumentEntriesTarget>) {
        let withheld = AsyncMutex::new(Vec::new());
        let pending = self
            .send(chain, recipient, intent, |targets, started| {
                let withheld = &withheld;
                async move {
                    started.mark();
                    *withheld.lock().await = targets;
                    Ok(settled_at)
                }
            })
            .await
            .expect_err("not read back");
        (pending, withheld.into_inner())
    }

    /// Whether the wallet holds `contact` for a request it paid for and has not read back.
    async fn holds(&self, contact: &Party) -> bool {
        let info = self.wallet.identity().core.ledger().read().await.unwrap();
        info.identity_manager
            .managed_identity(&self.alice.id)
            .unwrap()
            .dashpay()
            .key_exchange_request_pending(&contact.id)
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

    /// The keys only alice's seed gives.
    fn keys(&self) -> ContactRequestV2Keys {
        ContactRequestV2Keys::derive(&self.alice.recovery_secret)
    }

    /// The account reference of the `nth` request through a key exchange to `contact`, from 0.
    fn reference(&self, contact: &Party, nth: u32) -> u32 {
        self.keys()
            .account_reference(contact.id.as_bytes(), &provisional_address_roots(), 0, nth)
            .expect("a version is left")
    }

    /// The `nth` request the wallet makes for `contact`.
    async fn own_request(&self, contact: &Party, nth: u32) -> PrivateContactRequestV2 {
        let account_reference = self.reference(contact, nth);
        PrivateContactRequestV2 {
            account_reference,
            address_roots: provisional_address_roots(),
            account_label: None,
            auto_accept_proof: None,
            shielded_address: Some(self.address_for(contact, account_reference).await),
        }
    }

    /// `request` from alice, sealed as another wallet of her seed seals it.
    fn seal_own(
        &self,
        exchange: &SealedKeyExchange,
        counter: u64,
        request: &PrivateContactRequestV2,
    ) -> Vec<u8> {
        let payload = request
            .to_payload(&dashpay_contract().unwrap())
            .expect("encoded");
        let salt = self.keys().entry_salt(
            &exchange.exchange_id,
            exchange.bucket,
            counter,
            &sha256::Hash::hash(&payload).to_byte_array(),
        );
        seal_with_salt(exchange, &self.alice.id, counter, request, salt)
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

    let (first, paid) = sender.send_landing(&chain, &bob, First).await;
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
        (sender.alice.id, bob.id, sender.reference(&bob, 0))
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
        Some(sender.address_for(&bob, sender.reference(&bob, 0)).await)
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
    assert_eq!(opened.address_roots, provisional_address_roots());
    assert_eq!(opened.auto_accept_proof, None);
    assert_eq!(opened.account_label.as_deref(), Some("savings"));

    let (second, paid) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(
        stores_of(&paid),
        vec![(dashpay, PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)]
    );
    assert_eq!(second.account_reference, sender.reference(&bob, 1));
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
        Some(sender.address_for(&bob, sender.reference(&bob, 1)).await)
    );
    assert_ne!(
        sender.address_for(&bob, sender.reference(&bob, 0)).await,
        sender.address_for(&bob, sender.reference(&bob, 1)).await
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

    let (replied, paid) = sender.send_landing(&chain, &xavier, First).await;
    assert_eq!(paid.len(), 1, "no second exchange");
    assert_eq!(paid[0].bucket, u16::from(exchange.bucket));
    let contact = sender.contact(&xavier).await.expect("established");
    assert_eq!(contact.outgoing_request, replied);
    assert_eq!(contact.incoming_request.sender_id, xavier.id);
    assert_eq!(contact.contact_account_label.as_deref(), Some("account 1"));
    assert_eq!(contact.contact_shielded_address, Some(sender_address()));

    let again = sender
        .send(&chain, &xavier, First, nothing_paid)
        .await
        .expect("adopted");
    assert_eq!(again, KeyExchangeRequestOutcome::AlreadySent(replied));
}

/// Accepting a request pays for one reply and gives the contact it completes. Accepting it again
/// pays for nothing, and neither does a wallet restored from the seed, which finds the reply.
#[tokio::test]
async fn should_accept_with_one_reply_and_find_it_after_a_restore() {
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
    let paid = AtomicUsize::new(0);
    let accept = |wallet: Arc<Sender>| {
        let (chain, xavier, paid) = (&chain, &xavier, &paid);
        async move {
            wallet.sync(chain).await;
            let received = {
                let info = wallet.wallet.identity().core.ledger().read().await.unwrap();
                info.identity_manager
                    .managed_identity(&wallet.alice.id)
                    .unwrap()
                    .dashpay()
                    .incoming_request(&xavier.id)
                    .cloned()
                    .expect("received")
            };
            wallet
                .wallet
                .identity()
                .dashpay()
                .accept_contact_request_replying_with(&received, &wallet.crypto, || async {
                    let outcome = wallet
                        .send(chain, xavier, First, |targets, started| async move {
                            started.mark();
                            paid.fetch_add(1, Ordering::SeqCst);
                            Ok(chain.append(targets).await)
                        })
                        .await?;
                    Ok(match outcome {
                        KeyExchangeRequestOutcome::Sent(_) => ReplyOutcome::Sent,
                        KeyExchangeRequestOutcome::AlreadySent(_) => ReplyOutcome::AlreadyReplied,
                    })
                })
                .await
                .expect("accepted")
        }
    };
    let sender = Arc::new(sender);
    let contact = accept(Arc::clone(&sender)).await;
    assert_eq!(contact.contact_identity_id, xavier.id);
    assert_eq!(
        contact.outgoing_request.account_reference,
        sender.reference(&xavier, 0)
    );
    assert_eq!(contact.contact_shielded_address, Some(sender_address()));

    let again = accept(sender).await;
    let restored = accept(Arc::new(Sender::new().await)).await;
    for contact_again in [again, restored] {
        assert_eq!(contact_again.outgoing_request, contact.outgoing_request);
    }
    assert_eq!(paid.load(Ordering::SeqCst), 1);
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
    const SETTLED_AT: u64 = 1_200;
    chain.height.store(1_000, Ordering::SeqCst);
    chain.requests.0.lock().await.proved_at = SETTLED_AT - 1;
    sender.send_landing(&chain, &bob, First).await;
    assert!(!sender.holds(&bob).await, "read back");

    let (pending, withheld) = sender.send_unseen(&chain, &bob, Rotation, SETTLED_AT).await;
    assert!(
        matches!(pending.dispatched_source(), PlatformWalletError::PrivateContactRequestPending(id) if *id == bob.id),
        "{pending:?}"
    );
    assert_eq!(pending.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(sender.holds(&bob).await);
    assert_eq!(
        sender
            .outgoing(&bob)
            .await
            .map(|request| request.account_reference),
        Some(sender.reference(&bob, 0)),
        "a request is recorded once it is read"
    );

    for intent in [First, Rotation] {
        let held = sender
            .send(&chain, &bob, intent, nothing_paid)
            .await
            .expect_err("held");
        assert!(
            matches!(held, PlatformWalletError::KeyExchangeScanBehind { .. }),
            "{held:?}"
        );
        assert_eq!(held.payment_delivery(), PaymentDelivery::NotSent);
        assert!(held.is_retryable());
    }

    chain.append(withheld).await;
    chain.requests.0.lock().await.proved_at = SETTLED_AT;
    sender.sync(&chain).await;
    assert!(!sender.holds(&bob).await, "read back by a sync");
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
}

/// The app is stopped after the payment of a first request landed, before the wallet read it back.
/// A wallet opened again from the seed that is asked for the first request once more finds it, and
/// pays for nothing. A rotation is another request, asked for as one.
#[tokio::test(start_paused = true)]
async fn should_find_a_first_request_that_landed_before_the_app_stopped() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let (_, landed) = sender.send_unseen(&chain, &bob, First, 1_000).await;
    chain.append(landed).await;
    drop(sender);

    let opened_again = Sender::new().await;
    assert_eq!(opened_again.outgoing(&bob).await, None);
    let outcome = opened_again
        .send(&chain, &bob, First, nothing_paid)
        .await
        .expect("found");
    let KeyExchangeRequestOutcome::AlreadySent(first) = outcome else {
        panic!("nothing was paid for: {outcome:?}");
    };
    assert_eq!(first.account_reference, opened_again.reference(&bob, 0));
    assert_eq!(opened_again.outgoing(&bob).await, Some(first));

    let (second, _) = opened_again.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(second.account_reference, opened_again.reference(&bob, 1));
}

/// There is nothing to rotate before a first request, and no version left after the sixteenth.
#[tokio::test]
async fn should_refuse_a_rotation_without_a_first_request_or_a_version_left() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let none_yet = sender
        .send(&chain, &bob, Rotation, nothing_paid)
        .await
        .expect_err("no first request");
    assert!(
        matches!(none_yet, PlatformWalletError::ContactRequestNotFound(id) if id == bob.id),
        "{none_yet:?}"
    );

    sender.send_landing(&chain, &bob, First).await;
    for nth in 1..16 {
        let (rotated, _) = sender.send_landing(&chain, &bob, Rotation).await;
        assert_eq!(rotated.account_reference, sender.reference(&bob, nth));
    }
    let used_up = sender
        .send(&chain, &bob, Rotation, nothing_paid)
        .await
        .expect_err("used up");
    assert!(
        matches!(
            used_up,
            PlatformWalletError::KeyExchangeRequestsUsedUp { sender: from, recipient: to }
                if from == sender.alice.id && to == bob.id
        ),
        "{used_up:?}"
    );
    assert_eq!(used_up.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!used_up.is_retryable());
    assert!(!sender.holds(&bob).await, "nothing was sent");
}

/// A payment that provably sent nothing frees the contact at once. One that may have been sent
/// holds it, also when the send is dropped while it pays.
#[tokio::test]
async fn should_free_the_contact_only_when_nothing_was_sent() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let refused = sender
        .send(&chain, &bob, First, |_, _| async {
            Err(PlatformWalletError::ShieldedNotBound)
        })
        .await
        .expect_err("refused");
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!sender.holds(&bob).await);

    for (starts, held) in [(false, false), (true, true)] {
        let paying = tokio::sync::Notify::new();
        let send = sender.send(&chain, &bob, First, |_, started| {
            let paying = &paying;
            async move {
                if starts {
                    started.mark();
                }
                paying.notify_one();
                std::future::pending().await
            }
        });
        tokio::select! {
            _ = send => panic!("the payment never returns"),
            () = paying.notified() => {}
        }
        // A dropped claim is released by a task of its own where the wallet is busy
        tokio::task::yield_now().await;
        assert_eq!(sender.holds(&bob).await, held, "started: {starts}");
    }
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
        .send(&chain, &bob, First, |targets, _| async {
            Ok(chain.append(targets).await)
        })
        .await
        .expect_err("not tracked");
    assert_eq!(pending.payment_delivery(), PaymentDelivery::MaybeSent);

    let refused = sender
        .send(&chain, &bob, First, nothing_paid)
        .await
        .expect_err("refused");
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);

    sender
        .store
        .fail_contact_stores
        .store(false, Ordering::SeqCst);
    let adopted = sender
        .send(&chain, &bob, First, nothing_paid)
        .await
        .expect("adopted");
    assert_eq!(
        Some(adopted.request()),
        sender.outgoing(&bob).await.as_ref()
    );
    assert!(matches!(adopted, KeyExchangeRequestOutcome::AlreadySent(_)));
}

/// A request a saved, unconfirmed spend carries holds its contact, and no other: until the entry
/// is read from the store, which shows it landed.
#[tokio::test]
async fn should_refuse_a_request_while_a_saved_spend_carries_one_to_the_contact() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    sender.send_landing(&chain, &bob, First).await;
    sender.send_landing(&chain, &carol, First).await;
    let saved = AsyncMutex::new(Vec::new());
    sender
        .send(&chain, &bob, Rotation, |targets, _| {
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

/// The app is restarted while a payment's result is not known: its spend is saved, the hold in
/// memory is gone. The wallet opened again pays for no second request to that contact, neither for
/// the exchange and the first request, nor for a rotation, until it reads the entry.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_pay_again_after_a_restart_while_a_spend_is_saved() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for rotation in [false, true] {
        let sender = Sender::new().await;
        let chain = Chain::new(&[&sender.alice, &bob]);
        if rotation {
            sender.send_landing(&chain, &bob, First).await;
        }
        let intent = if rotation { Rotation } else { First };
        let saved = AsyncMutex::new(Vec::new());
        let unknown = sender
            .send(&chain, &bob, intent, |targets, started| {
                let (saved, sender) = (&saved, &sender);
                async move {
                    *saved.lock().await = targets.clone();
                    save_spend(&sender.coordinator, &sender.wallet, targets).await;
                    started.mark();
                    Err(not_answered())
                }
            })
            .await
            .expect_err("the payment's own error");
        assert_eq!(unknown.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(sender.holds(&bob).await);

        let Sender {
            wallet,
            coordinator,
            manager,
            dir,
            ..
        } = sender;
        assert!(manager.shutdown().await.all_clean());
        drop((wallet, coordinator, manager));
        let restarted = Sender::on(dir, true).await;
        assert!(!restarted.holds(&bob).await);
        let refused = restarted
            .send(&chain, &bob, intent, nothing_paid)
            .await
            .expect_err("still unconfirmed");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refused.is_retryable());
        match refused {
            PlatformWalletError::PrivateContactRequestPending(id) if rotation => {
                assert_eq!(id, bob.id)
            }
            PlatformWalletError::KeyExchangePending { recipient } if !rotation => {
                assert_eq!(recipient, bob.id)
            }
            other => panic!("rotation {rotation}: {other:?}"),
        }

        if rotation {
            chain.append(saved.into_inner()).await;
            let landed = restarted
                .send(&chain, &bob, First, nothing_paid)
                .await
                .expect("read");
            assert_eq!(
                landed.request().account_reference,
                restarted.reference(&bob, 1)
            );
        }
    }
}

/// The wallet's requests to one contact lie under two exchanges, one written by each, which another
/// wallet of the seed wrote. The latest is the one appended last, whichever bucket it is in.
#[tokio::test]
async fn should_order_the_wallets_requests_across_two_exchanges() {
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let theirs = xavier.write_to(&sender.alice, 5, 1);
    let ours = sender.alice.write_to(&xavier, 5, 2);
    assert_ne!(theirs.bucket, ours.bucket);
    for exchange in [&theirs, &ours] {
        chain.exchanges.0.lock().await.append_exchange(exchange);
    }
    for (nth, exchange, counter) in [(0, &theirs, 0), (1, &ours, 0), (2, &theirs, 1)] {
        let height = REQUESTED_AT + u64::from(nth) * 10;
        let own = sender.own_request(&xavier, nth).await;
        chain.requests.0.lock().await.append_in_block(
            u16::from(exchange.bucket),
            height,
            APPENDED_AT + height,
            sender.seal_own(exchange, counter, &own),
        );
        sender.sync(&chain).await;
        let latest = sender.outgoing(&xavier).await.expect("read");
        assert_eq!(latest.account_reference, sender.reference(&xavier, nth));
        assert_eq!(latest.created_at, APPENDED_AT + height);
    }

    let restored = Sender::new().await;
    restored.sync(&chain).await;
    assert_eq!(
        restored.outgoing(&xavier).await,
        sender.outgoing(&xavier).await
    );
}

/// A contact holds the exchange's secret, so it can write a reply to its own request in the wallet's
/// direction. It makes no accepted contact, on the wallet that never replied nor on one restored
/// from the seed. The user's own accept is still paid for, and completes the contact.
#[tokio::test]
async fn should_take_no_reply_the_contact_wrote_itself_for_an_accepted_contact() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let exchange = xavier.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let bucket = u16::from(exchange.bucket);
    let mut theirs = request(1);
    theirs.shielded_address = Some(sender_address());
    for (writer, height) in [
        (&xavier.id, REQUESTED_AT),
        (&sender.alice.id, REQUESTED_AT + 1),
    ] {
        chain.requests.0.lock().await.append_at(
            bucket,
            height,
            seal_request(&exchange, writer, 0, &theirs),
        );
    }

    for wallet in [&sender, &Sender::new().await] {
        wallet.sync(&chain).await;
        assert_eq!(wallet.contact(&xavier).await, None);
        assert_eq!(wallet.outgoing(&xavier).await, None);
    }
    let (reply, _) = sender.send_landing(&chain, &xavier, First).await;
    assert_eq!(reply.account_reference, sender.reference(&xavier, 0));
    let contact = sender.contact(&xavier).await.expect("accepted");
    assert_eq!(contact.outgoing_request, reply);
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
        .send_judging_by(&chain, &writes, &bob, First, nothing_paid)
        .await
        .expect_err("refused");
    assert!(
        matches!(refused, PlatformWalletError::KeyExchangeKeyNoLongerInForce { identity, .. } if identity == sender.alice.id),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(sender.crypto.signatures(), 1);
    assert!(!sender.holds(&bob).await);
    sender.send_landing(&chain, &bob, First).await;
}

/// What a contact writes in the wallet's direction, with all it has seen of the wallet's own
/// requests, is no rotation: an older request again at the next counter with the salt it had, or at
/// its own counter with another, and one that passes for the next version. The wallet that sent the
/// requests and one restored from the seed keep the latest of its own, and the next one follows it.
#[tokio::test]
async fn should_take_nothing_the_contact_wrote_for_a_rotation() {
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = Chain::new(&[&sender.alice, &xavier]);
    let exchange = xavier.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let (first, paid) = sender.send_landing(&chain, &xavier, First).await;
    let first_salt =
        private_document_exchange_entry_salt(paid[0].entries[0].as_slice()).expect("a salt");
    let (latest, _) = sender.send_landing(&chain, &xavier, Rotation).await;
    assert_eq!(latest.account_reference, sender.reference(&xavier, 1));

    let mut again = sender.own_request(&xavier, 0).await;
    assert_eq!(again.account_reference, first.account_reference);
    again.account_label = Some("savings".to_string());
    let mut next_version = request(0);
    next_version.account_reference = latest.account_reference + (1 << 28);
    next_version.shielded_address = Some(sender_address());
    let forged = [
        (2, &again, first_salt),
        (0, &again, [0x77; 16]),
        (3, &next_version, first_salt),
    ];
    for (height, (counter, request, salt)) in (REQUESTED_AT + 100..).zip(forged) {
        chain.requests.0.lock().await.append_in_block(
            u16::from(exchange.bucket),
            height,
            APPENDED_AT + height,
            seal_with_salt(&exchange, &sender.alice.id, counter, request, salt),
        );
    }

    for wallet in [&sender, &Sender::new().await] {
        wallet.sync(&chain).await;
        let kept = book_of(&wallet.wallet, &sender.alice.id).await;
        assert_eq!(kept.private_contact_requests_v2().len(), 5, "all open");
        assert_eq!(wallet.outgoing(&xavier).await, Some(latest.clone()));
    }
    let (next, _) = sender.send_landing(&chain, &xavier, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&xavier, 2));
}

/// Two contacts see account references that have nothing in common, though both requests carry the
/// same roots and name the same account. A rotation changes the version alone.
#[tokio::test]
async fn should_mask_the_account_per_contact_and_keep_it_in_a_rotation() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    let (to_bob, _) = sender.send_landing(&chain, &bob, First).await;
    let (to_carol, _) = sender.send_landing(&chain, &carol, First).await;
    let (rotated, _) = sender.send_landing(&chain, &bob, Rotation).await;

    let account_bits = |request: &ContactRequest| request.account_reference & ((1 << 28) - 1);
    assert_ne!(account_bits(&to_bob), account_bits(&to_carol));
    assert_eq!(account_bits(&to_bob), account_bits(&rotated));
    let unmask = |request: &ContactRequest| {
        sender.keys().unmask_account_reference(
            request.account_reference,
            request.recipient_id.as_bytes(),
            &provisional_address_roots(),
        )
    };
    assert_eq!(unmask(&to_bob), (0, 0));
    assert_eq!(unmask(&to_carol), (0, 0));
    assert_eq!(unmask(&rotated), (1, 0));
}

/// A request whose payment never left the wallet is sealed as the same entry when it is sent again,
/// so should both ever land, a reader takes the second for a copy of the first.
#[tokio::test]
async fn should_seal_a_request_sent_again_as_the_same_entry() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let refused = AsyncMutex::new(Vec::new());
    sender
        .send(&chain, &bob, Rotation, |targets, _| {
            let refused = &refused;
            async move {
                *refused.lock().await = targets;
                Err(PlatformWalletError::ShieldedNotBound)
            }
        })
        .await
        .expect_err("not sent");
    let (_, landed) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(refused.into_inner()[0].entries, landed[0].entries);
}

/// A request through a key exchange gives the contact another shielded address than an older request
/// with the same account reference gave it.
#[tokio::test]
async fn should_give_no_address_an_older_request_gave() {
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let reference = sender.reference(&xavier, 0);
    let older = sender
        .wallet
        .identity()
        .contact_shielded_address_of_account(
            &sender.alice.id,
            &xavier.id,
            u64::from(reference),
            identity_account(),
        )
        .await
        .unwrap()
        .expect("bound");
    assert_ne!(older.address, sender.address_for(&xavier, reference).await);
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
    let refused = sender
        .send(&chain, &xavier, First, nothing_paid)
        .await
        .expect_err("no notes");
    assert!(
        matches!(
            refused,
            PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { .. }
        ),
        "{refused:?}"
    );

    let own = sender.own_request(&xavier, 0).await;
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        sender.seal_own(&exchange, 0, &own),
    );
    let adopted = sender
        .send(&chain, &xavier, First, nothing_paid)
        .await
        .expect("adopted");
    assert!(matches!(adopted, KeyExchangeRequestOutcome::AlreadySent(_)));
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
        let mut new = sender.to(&bob, First);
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
                nothing_paid,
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
    assert!(!sender.holds(&bob).await);
}
