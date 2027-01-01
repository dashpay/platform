//! `PlatformWallet::send_contact_request_through` and the accept built on it, from the first check
//! to the request read back, over the key exchange send's fixtures: real entries, a real shielded
//! store, canned pages, and a payment step that appends what it is handed.

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use tokio::sync::Mutex as AsyncMutex;

use super::whole_send::{
    bound_wallet_at_version, bound_wallet_of, drop_unexecuted_spend, save_spend,
    see_spend_executed, wallet_in, LiveWrites, SharedSource, SEED,
};
use super::*;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::PersistenceErrorKind;
use crate::wallet::identity::network::contact_request_route::refuse_older_request_behind_key_exchange;
use crate::wallet::identity::network::contact_requests::SentRequestsRead;
use crate::wallet::identity::network::contacts::has_receiving_account;
use crate::wallet::identity::network::dashpay_contract;
use crate::wallet::identity::network::private_contact_request_v2_send::{
    saved_request_may_land, KeyExchangeRequestVerdict, RequestEvidence,
};
use crate::wallet::identity::network::private_contact_requests_v2::tests::requests_read::one_step;
use crate::wallet::identity::network::private_contact_requests_v2::tests::{
    request, seal as seal_request, seal_with_salt, TestRequestSource, REQUESTED_AT,
};
use crate::wallet::identity::network::private_contact_requests_v2::{
    requests_read_with, PrivateContactRequestV2Source,
};
use crate::wallet::identity::network::DashPayView;
use crate::wallet::identity::types::dashpay::contact_request::key_exchange_address_reference;
use crate::wallet::platform_wallet::{
    adopted_if_read, ContactRequestSources, ContactRequestToSend,
};
use crate::wallet::shielded::store::ContactRequestPair;
use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
use crate::wallet::shielded::{
    shielded_identity_account_index, NetworkShieldedCoordinator, ShieldedStore,
};
use crate::write_evidence::test_waits::{full_wait_in, metadata};
use crate::write_evidence::{WriteEvidence, WriteStep, Written};
use crate::KeyExchangeRequestIntent::{First, Rotation};
use crate::{
    ContactRequest, EstablishedContact, KeyExchangeReadDisposition, KeyExchangeRequestIntent,
    KeyExchangeRequestOutcome, LatestContactRequest, LatestContactRequests, PaymentStarted,
    RotationReadiness,
};
use dash_sdk::platform::dashpay::{AddressRoot, PrivateContactRequestV2};
use dpp::dashcore::hashes::sha256;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identity::dashpay_address_roots::derive_dashpay_address_roots;
use platform_encryption::{private_document_exchange_entry_salt, ContactRequestV2Keys};

use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
use key_wallet::Network;
use std::task::Poll;

#[path = "contact_code/request_tests.rs"]
mod from_a_code;

struct SharedRequests(AsyncMutex<TestRequestSource>);

/// A network on which `from` wrote `to` an exchange and a request under it.
async fn chain_with_request_from(from: &Party, to: &Party) -> Chain {
    let chain = Chain::new(&[to, from]);
    let exchange = from.write_to(to, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let mut theirs = request(1);
    theirs.shielded_address = Some(sender_address());
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        seal_request(&exchange, &from.id, 0, &theirs),
    );
    chain
}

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

    /// Makes `party` an identity the network has.
    async fn knows(&self, party: &Party) {
        let mut exchanges = self.exchanges.0.lock().await;
        exchanges.identities.insert(party.id, party.identity());
    }

    /// Every node answers from the block at `height` from now on.
    async fn is_proved_at(&self, height: u64) {
        self.requests.0.lock().await.proved_at = height;
        let exchanges = self.exchanges.0.lock().await;
        *exchanges.counts_proved_at.lock().unwrap() = height;
    }

    /// How many payments landed: each is in a block of its own.
    fn payments(&self) -> usize {
        self.height.load(Ordering::SeqCst) - REQUESTED_AT as usize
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
    /// The identity index the wallet holds her at.
    identity_index: u32,
    crypto: WriterCrypto,
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    store: Arc<CapturingPersistence>,
    manager: Arc<PlatformWalletManager<CapturingPersistence>>,
    dir: tempfile::TempDir,
}

/// Binds account 0 of `wallet` again, now that it holds the identity at `identity_index`, whose own
/// account is bound with it.
async fn bind_identity_account(
    wallet: &PlatformWallet,
    seed: &[u8; 64],
    coordinator: &Arc<NetworkShieldedCoordinator>,
    identity_index: u32,
) {
    wallet
        .bind_shielded(seed, &[0], coordinator)
        .await
        .expect("bound");
    let account = shielded_identity_account_index(identity_index).expect("an account");
    assert!(wallet.shielded_account_indices().await.contains(&account));
}

/// A payment step no send may reach.
async fn nothing_paid<Settled>(
    _: Vec<PrivateDocumentEntriesTarget>,
    _: PaymentStarted,
) -> Result<Settled, PlatformWalletError> {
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
        bind_identity_account(&wallet, &SEED, &coordinator, 0).await;
        Self {
            crypto: WriterCrypto::of(&[&alice]),
            alice,
            identity_index: 0,
            wallet,
            coordinator,
            store: Arc::clone(&manager.persister),
            manager,
            dir,
        }
    }

    /// The wallet after the app ended and started again: over the same shielded store, with what a
    /// host gives back to it, the requests sent to `contacts` and nothing of the key exchanges.
    async fn restarted(self, contacts: &[&Party]) -> Self {
        let mut stored = Vec::new();
        for contact in contacts {
            stored.extend(self.outgoing(contact).await);
        }
        let Self {
            wallet,
            coordinator,
            manager,
            dir,
            ..
        } = self;
        assert!(manager.shutdown().await.all_clean());
        drop((wallet, coordinator, manager));
        let restarted = Self::on(dir, true).await;
        {
            let handle = restarted.wallet.identity();
            let mut info = handle.core.ledger().write().await.unwrap();
            let alice = info
                .identity_manager
                .managed_identity_mut(&restarted.alice.id)
                .unwrap();
            for request in stored {
                alice.apply_sent_contact_request(request);
            }
        }
        // Where the store was busy when the wallet was bound, her payments are restored once it is
        // free: this takes the store after what waits for it, and asks the wallet for nothing
        timeout(Duration::from_secs(60), async {
            while restarted.wallet.private_payments_held().await {
                drop(restarted.coordinator.store().write().await);
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("restored by itself");
        restarted
    }

    /// Asks for a rotation to `contact`, whose payment lands, and the app ends before the call
    /// returns. The wallet as it starts again, once the shielded scan has seen the payment.
    async fn ended_while_it_rotates(self, chain: &Chain, contact: &Party) -> Self {
        let payment = SlowPayment::new(false).to(contact);
        payment.let_go.add_permits(1);
        self.send(chain, contact, Rotation, |targets, started| {
            payment.pay(&self, chain, targets, started)
        })
        .await
        .expect_err("no answer");
        let restarted = self.restarted(&[contact]).await;
        chain.append(payment.saved.into_inner()).await;
        see_spend_executed(&restarted.coordinator, &restarted.wallet).await;
        restarted
    }

    /// Runs `statement` on the file of the shielded store.
    fn on_shielded_file(&self, statement: &str) {
        rusqlite::Connection::open(self.dir.path().join("tree.sqlite"))
            .expect("the file opens")
            .execute_batch(statement)
            .expect("run");
    }

    /// The account references of the rotations the shielded store keeps as told to nobody.
    fn untold_rotations(&self) -> Vec<u32> {
        let file = rusqlite::Connection::open(self.dir.path().join("tree.sqlite")).expect("opens");
        let mut rows = file
            .prepare("SELECT account_reference FROM shielded_untold_rotations")
            .expect("the table");
        let rows = rows.query_map([], |row| row.get(0)).expect("read");
        rows.map(|row| row.expect("a reference")).collect()
    }

    /// How many payments the wallet has saved whose outcome it does not know.
    async fn saved_payments(&self) -> usize {
        let store = self.coordinator.store().read().await;
        store
            .pending_redrives_for_wallet(self.wallet.wallet_id())
            .expect("read")
            .len()
    }

    /// Asks for a rotation to `contact` that must be answered with the `nth` request, already sent.
    async fn is_answered_with(&self, chain: &Chain, contact: &Party, nth: u32) {
        let answer = self
            .send(chain, contact, Rotation, nothing_paid)
            .await
            .expect("answered");
        assert!(
            matches!(&answer, KeyExchangeRequestOutcome::AlreadySent(sent)
                if sent.account_reference == self.reference(contact, nth)),
            "{answer:?}"
        );
    }

    /// `party`, which the wallet holds beside alice from now on, as a sender from the same wallet.
    async fn other_identity(&mut self, party: Party) -> Self {
        {
            let handle = self.wallet.identity();
            let mut info = handle.core.ledger().write().await.unwrap();
            info.identity_manager
                .add_identity(
                    party.identity(),
                    1,
                    self.wallet.wallet_id(),
                    &handle.persister,
                )
                .unwrap();
        }
        bind_identity_account(&self.wallet, &SEED, &self.coordinator, 1).await;
        // A read goes over every identity of the wallet, whichever one sends
        self.crypto = WriterCrypto::of(&[&self.alice, &party]);
        self.beside(
            WriterCrypto::of(&[&self.alice, &party]),
            party,
            1,
            Arc::clone(&self.wallet),
        )
    }

    /// `party` as a sender from another wallet of the same manager, with a seed and a note of its
    /// own.
    async fn other_wallet(&self, party: Party) -> Self {
        // The seed `TestCrypto::of_another_wallet` resolves
        let seed = [8; 64];
        let wallet = wallet_in(&self.manager, &self.coordinator, &seed, &party, true).await;
        assert_ne!(wallet.wallet_id(), self.wallet.wallet_id());
        bind_identity_account(&wallet, &seed, &self.coordinator, 0).await;
        let mut crypto = WriterCrypto::of(&[&party]);
        crypto.reader = crypto.reader.of_another_wallet();
        self.beside(crypto, party, 0, wallet)
    }

    /// A sender from `party` in `wallet`, over the same manager and shielded store.
    fn beside(
        &self,
        crypto: WriterCrypto,
        party: Party,
        identity_index: u32,
        wallet: Arc<PlatformWallet>,
    ) -> Self {
        Self {
            alice: party,
            identity_index,
            crypto,
            wallet,
            coordinator: Arc::clone(&self.coordinator),
            store: Arc::clone(&self.store),
            manager: Arc::clone(&self.manager),
            // The store is under the first sender's
            dir: tempfile::tempdir().expect("an unused folder"),
        }
    }

    /// The shielded account of the sender's identity.
    fn identity_account(&self) -> u32 {
        shielded_identity_account_index(self.identity_index).expect("an account")
    }

    /// How many requests to its contacts the wallet knows the sender's identity wrote.
    async fn requests_written(&self) -> usize {
        book_of(&self.wallet, &self.alice.id)
            .await
            .private_contact_requests_v2()
            .values()
            .filter(|request| request.writer_id == self.alice.id)
            .count()
    }

    async fn to<'a>(
        &'a self,
        recipient: &'a Party,
        intent: KeyExchangeRequestIntent,
    ) -> Result<ContactRequestToSend<'a>, PlatformWalletError> {
        let label = Some("savings".to_string());
        self.wallet
            .start_contact_request(
                &self.coordinator,
                &self.alice.id,
                &recipient.id,
                label,
                intent,
            )
            .await
    }

    /// What the chain proves of alice and `recipient`, past every exchange it holds.
    fn writes_to<'a>(&self, chain: &'a Chain, recipient: &Party) -> LiveWrites<'a> {
        LiveWrites::at_height(&self.alice, recipient, &chain.exchanges, 1_500)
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
        let writes = self.writes_to(chain, recipient);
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
        let request = self.to(recipient, intent).await?;
        self.send_admitted(chain, writes, request, pay)
            .await
            .map(|sent| sent.value)
    }

    async fn send_admitted<Paid>(
        &self,
        chain: &Chain,
        writes: &LiveWrites<'_>,
        request: ContactRequestToSend<'_>,
        pay: impl FnOnce(Vec<PrivateDocumentEntriesTarget>, PaymentStarted) -> Paid,
    ) -> Result<Written<KeyExchangeRequestOutcome>, PlatformWalletError>
    where
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        // A test's payment says the block it settled at: the wait a real payment hands back is
        // one of that block, with everything a wait can carry. A real one keeps the block too.
        let pay = |targets, started| async move {
            let settled_at_height = pay(targets, started).await?;
            self.settles_at(settled_at_height).await;
            Ok(full_wait_in((), metadata(settled_at_height)))
        };
        self.wallet
            .send_contact_request_through(
                &self.coordinator,
                0,
                self.identity_account(),
                request,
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

    /// Keeps `height` as the block a payment for a request through a key exchange settled in, as the
    /// payment does.
    async fn settles_at(&self, height: u64) {
        let mut store = self.coordinator.store().write().await;
        store
            .note_key_exchange_settled(self.wallet.wallet_id(), height)
            .expect("kept");
    }

    /// How the latest requests with `contact` went, as a host asks for it.
    async fn latest_with(&self, contact: &Party) -> LatestContactRequests {
        self.wallet
            .latest_contact_requests(&self.alice.id, &contact.id)
            .await
            .expect("an identity of the wallet")
    }

    /// The request `contact` sent, as the wallet tracks it.
    async fn received(&self, contact: &Party) -> ContactRequest {
        let info = self.wallet.identity().core.ledger().read().await.unwrap();
        info.identity_manager
            .managed_identity(&self.alice.id)
            .unwrap()
            .dashpay()
            .incoming_request(&contact.id)
            .cloned()
            .expect("received")
    }

    /// Accepts `received`, the request of `from`, paying with `pay`: what
    /// `PlatformWallet::accept_contact_request_v2` does once it has looked for an older reply. The
    /// contact, and whether this call paid for the reply.
    async fn accept<Paid>(
        &self,
        chain: &Chain,
        from: &Party,
        received: &ContactRequest,
        pay: impl FnOnce(Vec<PrivateDocumentEntriesTarget>, PaymentStarted) -> Paid,
    ) -> Result<(EstablishedContact, bool), PlatformWalletError>
    where
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        let reply = self.wallet.start_contact_reply(received)?;
        let writes = self.writes_to(chain, from);
        let replied = AtomicBool::new(false);
        let contact = self
            .wallet
            .accept_sending(received, reply, &self.crypto, |reply| async {
                let outcome = self.send_admitted(chain, &writes, reply, pay).await?;
                let paid = matches!(outcome.value, KeyExchangeRequestOutcome::Sent(_));
                replied.store(paid, Ordering::SeqCst);
                Ok(outcome)
            })
            .await?
            .value;
        Ok((contact, replied.into_inner()))
    }

    /// How many contacts wait for the user to unlock the wallet: those the queue holds, and those a
    /// sweep or a load would add to it.
    async fn waiting_to_finish_setup(&self) -> usize {
        let handle = self.wallet.identity();
        {
            let mut info = handle.core.ledger().write().await.unwrap();
            DashPayView::<SpvBroadcaster>::queue_missing_contact_accounts(&mut info);
        }
        handle.dashpay().pending_contact_crypto_count().await
    }

    /// Whether the wallet watches the account `contact` pays to on the Core chain.
    async fn receives_from(&self, contact: &Party) -> bool {
        let info = self.wallet.identity().core.ledger().read().await.unwrap();
        has_receiving_account(&info.core_wallet, &self.alice.id, &contact.id)
    }

    /// Tracks a request of DashPay's older types from alice to `contact`.
    async fn track_older_request_to(&self, contact: &Party) {
        let handle = self.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&self.alice.id)
            .unwrap()
            .add_sent_contact_request(
                ContactRequest::new(self.alice.id, contact.id, 4, 5, 7, vec![0x96; 96], 900, 1),
                &handle.persister,
            )
            .unwrap();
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

    /// The addresses the `nth` request to `contact` gives, from 0: those of the wallet's seed.
    fn roots(&self, contact: &Party, nth: u32) -> [AddressRoot; 16] {
        let seed = &self.crypto.reader.seed;
        seed.address_roots(0, &self.alice.id, &contact.id, nth)
            .expect("derived")
    }

    /// The account reference of the `nth` request through a key exchange to `contact`, from 0.
    fn reference(&self, contact: &Party, nth: u32) -> u32 {
        self.keys()
            .account_reference(contact.id.as_bytes(), &self.roots(contact, nth), 0, nth)
            .expect("a version is left")
    }

    /// The `nth` request the wallet makes for `contact`.
    async fn own_request(&self, contact: &Party, nth: u32) -> PrivateContactRequestV2 {
        let account_reference = self.reference(contact, nth);
        PrivateContactRequestV2 {
            account_reference,
            address_roots: self.roots(contact, nth),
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
                self.identity_account(),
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
    assert_eq!(opened.address_roots, sender.roots(&bob, 0));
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
    let chain = chain_with_request_from(&xavier, &sender.alice).await;
    let paid = AtomicUsize::new(0);
    let accept = |wallet: Sender| {
        let (chain, xavier, paid) = (&chain, &xavier, &paid);
        async move {
            wallet.sync(chain).await;
            let received = wallet.received(xavier).await;
            let pay = |targets, started: PaymentStarted| async move {
                started.mark();
                paid.fetch_add(1, Ordering::SeqCst);
                Ok(chain.append(targets).await)
            };
            let (contact, _) = wallet
                .accept(chain, xavier, &received, pay)
                .await
                .expect("accepted");
            // No request gave a key of a Core account, so none is built, and none waits to be
            assert_eq!(wallet.waiting_to_finish_setup().await, 0);
            assert!(!wallet.receives_from(xavier).await);
            (wallet, contact)
        }
    };
    let (sender, contact) = accept(sender).await;
    assert_eq!(contact.contact_identity_id, xavier.id);
    assert_eq!(
        contact.outgoing_request.account_reference,
        sender.reference(&xavier, 0)
    );
    assert_eq!(contact.contact_shielded_address, Some(sender_address()));

    let (_, again) = accept(sender).await;
    let (_, restored) = accept(Sender::new().await).await;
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
/// Once the entry is served the request is tracked. It answers the next rotation, since no call gave
/// it to its caller yet, and the one after that is paid for.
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
    sender.is_answered_with(&chain, &bob, 1).await;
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
    let asked = || sender.crypto.reader.store().address_roots_asked.clone();
    assert_eq!(asked(), (0..16).collect::<Vec<_>>());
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
    assert_eq!(asked().len(), 16, "the signer was asked for nothing");
    let rotation = || async { sender.latest_with(&bob).await.rotation };
    assert_eq!(rotation().await, RotationReadiness::ReferencesUsedUp);

    // The last one, as if nobody was told of it: it answers one more, which the host is told
    let pair = ContactRequestPair {
        sender: sender.alice.id.to_buffer(),
        recipient: bob.id.to_buffer(),
    };
    {
        let store = sender.coordinator.store().read().await;
        store
            .note_untold_rotation(sender.wallet.wallet_id(), &pair, sender.reference(&bob, 15))
            .expect("noted");
    }
    assert_eq!(rotation().await, RotationReadiness::Possible);
    sender.is_answered_with(&chain, &bob, 15).await;
    assert_eq!(rotation().await, RotationReadiness::ReferencesUsedUp);
}

/// The requests alice's wallet wrote to `contact`, in order, as the book of `wallet` keeps them.
async fn requests_kept_by(
    wallet: &PlatformWallet,
    owner: &Party,
    writer: &Party,
) -> Vec<PrivateContactRequestV2> {
    let book = book_of(wallet, &owner.id).await;
    let mut written: Vec<_> = book
        .private_contact_requests_v2()
        .values()
        .filter(|stored| stored.writer_id == writer.id)
        .collect();
    written.sort_by_key(|stored| (stored.block_height, stored.position));
    written
        .into_iter()
        .map(|stored| match &stored.contents {
            PrivateContactRequestV2Contents::Request(request) => request.clone(),
            rejected => panic!("a request the type takes: {rejected:?}"),
        })
        .collect()
}

/// A request gives the contact the 16 addresses of its version, and a rotation the next 16. A
/// wallet opened again from the seed knows the same ones, and goes on with the next.
#[tokio::test]
async fn should_give_the_addresses_of_its_version_in_every_request() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    sender.send_landing(&chain, &bob, Rotation).await;
    let opened_again = Sender::new().await;
    opened_again.sync(&chain).await;
    opened_again.send_landing(&chain, &bob, Rotation).await;
    sender.sync(&chain).await;

    let (bobs_wallet, _persister) = wallet_of(&[&bob]).await;
    bobs_wallet
        .identity()
        .sync_private_contact_requests_v2_from(
            &chain.requests,
            &chain.exchanges,
            &TestCrypto::of(&[&bob]),
        )
        .await
        .expect("read");

    let derived = [0, 1, 2].map(|version| {
        derive_dashpay_address_roots(
            &WALLET_SEED,
            key_wallet::Network::Testnet,
            0,
            &sender.alice.id,
            &bob.id,
            version,
        )
        .expect("derived")
    });
    let all: BTreeSet<_> = derived.iter().flatten().collect();
    assert_eq!(all.len(), 48, "no address is given twice");
    for (wallet, owner) in [
        (&sender.wallet, &sender.alice),
        (&opened_again.wallet, &sender.alice),
        (&bobs_wallet, &bob),
    ] {
        let given: Vec<_> = requests_kept_by(wallet, owner, &sender.alice)
            .await
            .iter()
            .map(|request| request.address_roots)
            .collect();
        assert_eq!(given, derived);

        // What a host can ask for: those of the request tracked, on either side
        let info = wallet.identity().core.ledger().read().await.unwrap();
        let managed = info.identity_manager.managed_identity(&owner.id).unwrap();
        let tracked = if owner.id == bob.id {
            managed.dashpay().incoming_request(&sender.alice.id)
        } else {
            managed.dashpay().outgoing_request(&bob.id)
        };
        assert_eq!(
            managed.contact_request_address_roots(tracked.expect("tracked")),
            Some(derived[2])
        );
    }

    let carol = Party::new(0xC0, &[(5, 0x49)]);
    sender.track_older_request_to(&carol).await;
    let older = sender.outgoing(&carol).await.expect("tracked");
    let info = sender.wallet.identity().core.ledger().read().await.unwrap();
    let alice = info.identity_manager.managed_identity(&sender.alice.id);
    assert_eq!(alice.unwrap().contact_request_address_roots(&older), None);
}

/// Two requests of one block carry the same account reference. The addresses given are those of the
/// one appended last, which is the one tracked. For a sent request the wallet does not choose.
#[tokio::test]
async fn should_give_the_addresses_of_the_request_appended_last() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let exchange = bob.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let of = |byte: u8| PrivateContactRequestV2 {
        shielded_address: Some(sender_address()),
        address_roots: request(byte).address_roots,
        ..request(1)
    };
    let mut own = sender.own_request(&bob, 0).await;
    {
        let mut requests = chain.requests.0.lock().await;
        for counter in 0..2 {
            let theirs = seal_request(&exchange, &bob.id, counter, &of(counter as u8 + 1));
            requests.append_at(u16::from(exchange.bucket), REQUESTED_AT, theirs);
        }
        for counter in 0..2 {
            own.address_roots = request(counter as u8 + 5).address_roots;
            let ours = sender.seal_own(&exchange, counter, &own);
            requests.append_at(u16::from(exchange.bucket), REQUESTED_AT, ours);
        }
    }
    sender.sync(&chain).await;

    let info = sender.wallet.identity().core.ledger().read().await.unwrap();
    let alice = info
        .identity_manager
        .managed_identity(&sender.alice.id)
        .unwrap();
    let received = alice.dashpay().incoming_request(&bob.id).expect("tracked");
    assert_eq!(
        alice.contact_request_address_roots(received),
        Some(of(2).address_roots)
    );
    let sent = alice.dashpay().outgoing_request(&bob.id).expect("tracked");
    assert_eq!(alice.contact_request_address_roots(sent), None);
}

/// Wallets sent zeros before they derived addresses. Such a request is still read, is still the
/// answer to a first one, and the next one gives the addresses of its own version. The contact then
/// has one of each kind.
#[tokio::test]
async fn should_read_a_request_without_addresses_and_give_them_in_the_next() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let exchange = sender.alice.write_to(&bob, 5, 2);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let zeros = [[0; 32]; 16];
    let mut earlier = sender.own_request(&bob, 0).await;
    earlier.address_roots = zeros;
    earlier.account_reference = sender
        .keys()
        .account_reference(bob.id.as_bytes(), &zeros, 0, 0)
        .expect("a version is left");
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT - 1,
        sender.seal_own(&exchange, 0, &earlier),
    );

    let first = sender
        .send(&chain, &bob, First, nothing_paid)
        .await
        .expect("answered with it");
    assert_eq!(first.request().account_reference, earlier.account_reference);
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;

    assert_eq!(next.account_reference, sender.reference(&bob, 1));
    let given: Vec<_> = requests_kept_by(&sender.wallet, &sender.alice, &sender.alice)
        .await
        .iter()
        .map(|request| request.address_roots)
        .collect();
    assert_eq!(given, [zeros, sender.roots(&bob, 1)]);
}

/// A signer that is locked when the addresses are asked for ends the call: nothing is signed, held
/// or paid, and the same call goes through once it is unlocked.
#[tokio::test]
async fn should_send_nothing_when_the_signer_gives_no_addresses() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.crypto.reader.store().withholds_address_roots = true;
    let locked = sender
        .send(&chain, &bob, First, nothing_paid)
        .await
        .expect_err("locked");
    assert!(
        matches!(
            locked.dispatched_source(),
            PlatformWalletError::WalletLocked
        ),
        "{locked:?}"
    );
    assert_eq!(locked.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(sender.crypto.signatures(), 0);
    assert!(!sender.holds(&bob).await);

    sender.crypto.reader.store().withholds_address_roots = false;
    sender.send_landing(&chain, &bob, First).await;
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

/// While the host's store refuses what a send reads, in whatever way, a commit of unknown outcome
/// included, nothing is paid. A payment made before is not repeated: once the store works, the
/// request it brought is stored and adopted.
#[tokio::test(start_paused = true)]
async fn should_pay_nothing_while_the_store_refuses_and_adopt_what_was_paid_before() {
    for kind in [
        PersistenceErrorKind::Transient,
        PersistenceErrorKind::Unsettled,
        PersistenceErrorKind::Fatal,
    ] {
        let sender = Sender::new().await;
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let chain = Chain::new(&[&sender.alice, &bob]);
        let refuse = |refusal| *sender.store.refuse_stores.lock().unwrap() = refusal;

        // The store fails between the payment and the read of what it brought, in a block after those
        // read before it
        const SETTLED_AT: u64 = 1_200;
        chain.height.store(1_000, Ordering::SeqCst);
        chain.is_proved_at(SETTLED_AT - 1).await;
        let paid = sender
            .send(&chain, &bob, First, |targets, started| {
                started.mark();
                refuse(Some(kind));
                let chain = &chain;
                async move {
                    chain.append(targets).await;
                    chain.is_proved_at(SETTLED_AT).await;
                    Ok(SETTLED_AT)
                }
            })
            .await
            .expect_err("not stored");
        assert_eq!(
            paid.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{kind:?}"
        );
        assert!(sender.holds(&bob).await, "{kind:?}");

        for intent in [First, Rotation] {
            let refused = sender
                .send(&chain, &bob, intent, nothing_paid)
                .await
                .expect_err("refused");
            assert_eq!(
                refused.payment_delivery(),
                PaymentDelivery::NotSent,
                "{kind:?}, {intent:?}: {refused:?}"
            );
        }

        refuse(None);
        let adopted = sender
            .send(&chain, &bob, First, nothing_paid)
            .await
            .expect("adopted");
        assert!(
            matches!(adopted, KeyExchangeRequestOutcome::AlreadySent(_)),
            "{kind:?}"
        );
        assert_eq!(chain.height.load(Ordering::SeqCst), 1_001, "{kind:?}");
    }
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
        .send(&chain, &bob, Rotation, |targets, started| {
            let saved = &saved;
            async move {
                *saved.lock().await = targets;
                started.mark();
                Err(not_answered())
            }
        })
        .await
        .expect_err("the payment's own error");
    let targets = saved.into_inner();
    let entries = vec![(targets[0].bucket, targets[0].entries[0].to_vec())];
    let may_land = async |contact: Identifier| {
        let info = sender.wallet.identity().core.ledger().read().await.unwrap();
        let alice = info.identity_manager.managed_identity(&sender.alice.id);
        saved_request_may_land(alice.unwrap(), &contact, &entries).unwrap()
    };
    assert!(may_land(bob.id).await);
    assert!(!may_land(carol.id).await, "another contact's");

    chain.append(targets).await;
    sender.sync(&chain).await;
    assert!(!may_land(bob.id).await, "it landed");
}

/// The record of the payment cannot be saved, so nothing is sent: the contact is free, and the
/// error says so.
#[tokio::test]
async fn should_free_the_contact_when_the_payment_could_not_be_saved() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let failed = sender
        .send(&chain, &bob, First, |_, _| async {
            Err(PlatformWalletError::ShieldedStoreError(
                "the record of this spend could not be saved, so it is not broadcast".to_string(),
            ))
        })
        .await
        .expect_err("not saved");
    assert_eq!(failed.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!sender.holds(&bob).await);
    sender.send_landing(&chain, &bob, First).await;
}

/// Another device of the seed sent a request in a block above the one the exchanges are read to. The
/// read sees that an entry is there and leaves it: until it has read it, it does not count the
/// bucket as read, and no call pays.
#[tokio::test]
async fn should_not_pay_while_an_entry_of_the_contacts_bucket_is_left_unread() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let exchange = sender.alice.write_to(&bob, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    // A read before that finds the bucket empty
    sender.sync(&chain).await;
    let theirs = sender.own_request(&bob, 0).await;
    let above = COUNTS_PROVED_AT + 1;
    {
        let mut requests = chain.requests.0.lock().await;
        requests.append_at(
            u16::from(exchange.bucket),
            above,
            sender.seal_own(&exchange, 0, &theirs),
        );
        requests.proved_at = above;
    }

    let refused = sender
        .send(&chain, &bob, First, nothing_paid)
        .await
        .expect_err("an entry is left");
    assert!(
        matches!(refused, PlatformWalletError::KeyExchangeScanBehind { .. }),
        "{refused:?}"
    );
    assert!(refused.is_retryable());

    *chain
        .exchanges
        .0
        .lock()
        .await
        .counts_proved_at
        .lock()
        .unwrap() = above;
    let found = sender
        .send(&chain, &bob, First, nothing_paid)
        .await
        .expect("read by now");
    assert_eq!(found.request().account_reference, theirs.account_reference);
}

/// Whether the wallet refuses alice a request of an older type to `contact`.
async fn older_request_refused(sender: &Sender, contact: &Party) -> Option<PlatformWalletError> {
    let settled_at_height = sender
        .wallet
        .identity()
        .key_exchange_settled_height()
        .await
        .expect("read");
    let info = sender.wallet.identity().core.ledger().read().await.unwrap();
    let alice = info
        .identity_manager
        .managed_identity(&sender.alice.id)
        .unwrap();
    refuse_older_request_behind_key_exchange(alice, &contact.identity(), settled_at_height).err()
}

/// A read keeps a request another device sent, and its signer gives no key to know it by, so the
/// wallet does not track it. What was read before says nothing any more: an older request, whose
/// send has no key to look with, is refused until a read tracks it.
#[tokio::test]
async fn should_refuse_an_older_request_after_a_read_that_could_not_track_what_it_kept() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let exchange = sender.alice.write_to(&bob, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    sender.sync(&chain).await;
    assert!(older_request_refused(&sender, &bob).await.is_none());

    let theirs = sender.own_request(&bob, 0).await;
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        sender.seal_own(&exchange, 0, &theirs),
    );
    read_with_a_locked_signer(&sender, &chain).await;
    assert!(sender.outgoing(&bob).await.is_none(), "not tracked");
    let refused = older_request_refused(&sender, &bob).await;
    assert!(
        matches!(refused, Some(PlatformWalletError::PrivateContactStoreNotRead(id)) if id == sender.alice.id),
        "{refused:?}"
    );
}

/// The payment of a request to Bob is proved never to have executed: another transition spent its note.
/// Its hold is of no use then, and goes with the next read, which gets past every block it could have
/// been in. An older request to him goes again, without a restart.
#[tokio::test(flavor = "multi_thread")]
async fn should_free_the_contact_once_the_payment_can_never_execute() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for restarted in [false, true] {
        let mut sender = Sender::new().await;
        let chain = Chain::new(&[&sender.alice, &bob]);
        let payment = SlowPayment::new(false).to(&bob);
        payment.let_go.add_permits(1);
        sender
            .send(&chain, &bob, First, |targets, started| {
                payment.pay(&sender, &chain, targets, started)
            })
            .await
            .expect_err("no answer");
        if restarted {
            sender = sender.restarted(&[&bob]).await;
            // The bind leaves it to a task where the store is busy
            let restored = sender
                .wallet
                .restore_private_contact_payments(&sender.coordinator);
            restored.await.expect("restored");
        }
        sender.sync(&chain).await;
        assert!(sender.holds(&bob).await, "it may still land");

        drop_unexecuted_spend(&sender.coordinator, &sender.wallet).await;
        assert!(sender.holds(&bob).await, "nothing is read since");
        sender.sync(&chain).await;
        assert!(!sender.holds(&bob).await, "{restarted}");
        assert!(older_request_refused(&sender, &bob).await.is_none());
    }
}

/// The payment settled in a block the wallet has not read to. Its spend is not saved any more, and its
/// hold stays: a read that does not get to that block says nothing of it.
#[tokio::test(start_paused = true)]
async fn should_hold_the_contact_until_the_block_its_payment_settled_in_is_read() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    const SETTLED_AT: u64 = COUNTS_PROVED_AT + 1;
    let (_, withheld) = sender.send_unseen(&chain, &bob, First, SETTLED_AT).await;
    sender.sync(&chain).await;
    assert!(sender.holds(&bob).await);
    chain.append(withheld).await;
    sender.sync(&chain).await;
    assert!(!sender.holds(&bob).await, "read back");
    assert!(sender.outgoing(&bob).await.is_some());
}

/// A saved spend is dropped while the wallet restores the holds of its spends from what it read before.
/// The hold that goes in all the same goes with the next read.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_keep_a_hold_restored_for_a_spend_dropped_meanwhile() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.sync(&chain).await;
    {
        let handle = sender.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&sender.alice.id)
            .unwrap()
            .restore_key_exchange_request(bob.id, [7; 32]);
    }
    assert!(sender.holds(&bob).await);
    assert!(older_request_refused(&sender, &bob).await.is_some());
    sender.sync(&chain).await;
    assert!(!sender.holds(&bob).await);
    assert!(older_request_refused(&sender, &bob).await.is_none());
}

/// The app is restarted while a request to Bob may still land. A read to the end does not find it, and
/// still no older request to him is sent: it would name the two in public, or cost a second fee.
/// Another contact is not held.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_older_request_after_a_restart_while_a_spend_is_saved() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    sender
        .send(&chain, &bob, First, |targets, started| {
            let sender = &sender;
            async move {
                let pair = Some((sender.alice.id, bob.id));
                save_spend(&sender.coordinator, &sender.wallet, targets, pair).await;
                started.mark();
                Err(not_answered())
            }
        })
        .await
        .expect_err("the payment's own error");

    let restarted = sender.restarted(&[&bob]).await;
    restarted.sync(&chain).await;
    let refused = older_request_refused(&restarted, &bob).await;
    assert!(
        matches!(refused, Some(PlatformWalletError::PrivateContactRequestPending(id)) if id == bob.id),
        "{refused:?}"
    );
    assert!(older_request_refused(&restarted, &carol).await.is_none());
}

/// The accept of an older request found a reply already sent and builds the account the contact pays
/// to. It still runs: a rotation asked for now is refused, as while a payment runs.
#[tokio::test]
async fn should_refuse_a_rotation_until_the_accept_has_returned() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let older = ContactRequest::new(bob.id, sender.alice.id, 4, 5, 7, vec![0x96; 96], 900, 1);
    {
        let handle = sender.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&sender.alice.id)
            .unwrap()
            .add_incoming_contact_request(older.clone(), &handle.persister)
            .unwrap();
    }
    // Another device replied through a key exchange, which this call finds
    let exchange = sender.alice.write_to(&bob, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let reply = sender.own_request(&bob, 0).await;
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        sender.seal_own(&exchange, 0, &reply),
    );
    // The read builds that account too, before the reply takes the older request's place
    sender.crypto.reader.store().withholds_contact_accounts = true;
    let stall = &sender.crypto.keys_stall;
    stall.arm();
    let mut accepting = Box::pin(sender.accept(&chain, &bob, &older, nothing_paid));
    run_into_stall(&mut accepting, &stall.entered).await;
    sender.crypto.account_stall.arm();
    stall.let_go.notify_one();
    run_into_stall(&mut accepting, &sender.crypto.account_stall.entered).await;

    let rotated = sender.send(&chain, &bob, Rotation, nothing_paid).await;
    let refused = rotated.expect_err("the accept runs");
    assert!(
        matches!(refused, PlatformWalletError::PrivateContactRequestPending(id) if id == bob.id),
        "{refused:?}"
    );
    sender.crypto.account_stall.let_go.notify_one();
    let (contact, paid) = accepting.await.expect("accepted");
    assert!(!paid);
    assert_eq!(
        contact.outgoing_request.account_reference,
        reply.account_reference
    );
}

/// The app is restarted while a payment's result is not known: its spend is saved, and holds the
/// contact again. The wallet opened again pays for no second request to that contact, neither for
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
                    let pair = Some((sender.alice.id, bob.id));
                    save_spend(&sender.coordinator, &sender.wallet, targets, pair).await;
                    started.mark();
                    Err(not_answered())
                }
            })
            .await
            .expect_err("the payment's own error");
        assert_eq!(unknown.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(sender.holds(&bob).await);

        let restarted = sender.restarted(&[&bob]).await;
        assert!(restarted.holds(&bob).await, "held again from the record");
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

        // The saved rotation lands, which is the one asked for, though no hold says so any more
        if rotation {
            chain.append(saved.into_inner()).await;
            let landed = restarted
                .send(&chain, &bob, Rotation, nothing_paid)
                .await
                .expect("answered with it");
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

/// Two contacts, and two requests to one, have account references that have nothing in common but
/// the version, though all name the same account: the mask covers the contact and the addresses.
#[tokio::test]
async fn should_mask_the_account_per_contact_and_request() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    let (to_bob, _) = sender.send_landing(&chain, &bob, First).await;
    let (to_carol, _) = sender.send_landing(&chain, &carol, First).await;
    let (rotated, _) = sender.send_landing(&chain, &bob, Rotation).await;

    let account_bits = |request: &ContactRequest| request.account_reference & ((1 << 28) - 1);
    assert_ne!(account_bits(&to_bob), account_bits(&to_carol));
    assert_ne!(account_bits(&to_bob), account_bits(&rotated));
    let unmask = |request: &ContactRequest, contact, nth| {
        sender.keys().unmask_account_reference(
            request.account_reference,
            request.recipient_id.as_bytes(),
            &sender.roots(contact, nth),
        )
    };
    assert_eq!(unmask(&to_bob, &bob, 0), (0, 0));
    assert_eq!(unmask(&to_carol, &carol, 0), (0, 0));
    assert_eq!(unmask(&rotated, &bob, 1), (1, 0));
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
            sender.identity_account(),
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
        (sender.identity_account() + 7, "savings".to_string()),
        (sender.identity_account(), "x".repeat(64)),
    ];
    for (account, label) in cases {
        let new = sender
            .wallet
            .start_contact_request(
                &sender.coordinator,
                &sender.alice.id,
                &bob.id,
                Some(label),
                First,
            )
            .await
            .expect("admitted");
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

/// Alice's older request to Bob gave him a key of the Core account he pays her at. The one through a
/// key exchange that replaces it says nothing of that, so the account is on file first: he can
/// still pay her there, and nothing waits for an unlock.
#[tokio::test]
async fn should_keep_the_account_an_older_request_gave_when_one_through_an_exchange_replaces_it() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.track_older_request_to(&bob).await;
    assert_eq!(sender.waiting_to_finish_setup().await, 1);

    let (sent, _) = sender.send_landing(&chain, &bob, First).await;

    assert_eq!(sender.outgoing(&bob).await, Some(sent));
    assert!(sender.receives_from(&bob).await);
    assert_eq!(sender.waiting_to_finish_setup().await, 0);
}

/// While the signer does not give that account's key, the older request stays the one tracked, so
/// what it gave is not forgotten, and the identity counts as not read. The next sync replaces it.
#[tokio::test]
async fn should_not_replace_an_older_request_before_the_account_it_gave_is_on_file() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.track_older_request_to(&bob).await;
    // Sent by another wallet of the seed
    let exchange = sender.alice.write_to(&bob, 5, 2);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let own = sender.own_request(&bob, 0).await;
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        sender.seal_own(&exchange, 0, &own),
    );
    let read = || {
        sender
            .wallet
            .identity()
            .sync_private_contact_requests_v2_from(
                &chain.requests,
                &chain.exchanges,
                &sender.crypto,
            )
    };
    let through_exchange = || async {
        let outgoing = sender.outgoing(&bob).await.expect("tracked");
        outgoing.came_through_key_exchange()
    };

    sender.crypto.reader.store().withholds_contact_accounts = true;
    let report = read().await.expect("read");
    assert_eq!(report.unpersisted_identities, vec![sender.alice.id]);
    assert!(!through_exchange().await);
    assert!(!sender.receives_from(&bob).await);

    sender.crypto.reader.store().withholds_contact_accounts = false;
    let report = read().await.expect("read");
    assert_eq!(report.unpersisted_identities, Vec::<Identifier>::new());
    assert!(through_exchange().await);
    assert!(sender.receives_from(&bob).await);
    assert_eq!(sender.waiting_to_finish_setup().await, 0);
}

/// The calls that pay for a request to a contact: two for the first one, and the one for another.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Call {
    Accept,
    SendFirst,
    Rotate,
}

/// A payment that has started and does not return until it is let go: then it lands, or no node
/// answers and its spend stays saved.
struct SlowPayment {
    lands: bool,
    paid: AtomicUsize,
    started: Notify,
    let_go: tokio::sync::Semaphore,
    /// What the saved spend appends if it lands after all.
    saved: AsyncMutex<Vec<PrivateDocumentEntriesTarget>>,
    /// The contact the record of the payment names.
    contact: Option<Identifier>,
}

impl SlowPayment {
    fn new(lands: bool) -> Self {
        Self {
            lands,
            paid: AtomicUsize::new(0),
            started: Notify::new(),
            let_go: tokio::sync::Semaphore::new(0),
            saved: AsyncMutex::new(Vec::new()),
            contact: None,
        }
    }

    /// Names `contact` in the record of the payment, as a send does.
    fn to(mut self, contact: &Party) -> Self {
        self.contact = Some(contact.id);
        self
    }

    async fn pay(
        &self,
        sender: &Sender,
        chain: &Chain,
        targets: Vec<PrivateDocumentEntriesTarget>,
        started: PaymentStarted,
    ) -> Result<u64, PlatformWalletError> {
        self.paid.fetch_add(1, Ordering::SeqCst);
        if !self.lands {
            *self.saved.lock().await = targets.clone();
            let pair = self.contact.map(|contact| (sender.alice.id, contact));
            save_spend(&sender.coordinator, &sender.wallet, targets.clone(), pair).await;
        }
        started.mark();
        self.started.notify_one();
        self.let_go.acquire().await.expect("open").forget();
        if self.lands {
            Ok(chain.append(targets).await)
        } else {
            Err(not_answered())
        }
    }
}

impl Call {
    /// A wallet that can make the call to `contact`, who sent it a request: where the call is for
    /// another request, the first one is sent.
    async fn wallet_for(self, contact: &Party) -> (Sender, Chain, ContactRequest) {
        let sender = Sender::new().await;
        let chain = chain_with_request_from(contact, &sender.alice).await;
        sender.sync(&chain).await;
        let received = sender.received(contact).await;
        if self == Self::Rotate {
            sender.send_landing(&chain, contact, First).await;
        }
        (sender, chain, received)
    }

    /// Makes the call for a request to `contact`, whose own request is `received`. The request the
    /// wallet tracks after it, and whether this call paid for it.
    async fn make(
        self,
        sender: &Sender,
        chain: &Chain,
        contact: &Party,
        received: &ContactRequest,
        payment: &SlowPayment,
    ) -> Result<(ContactRequest, bool), PlatformWalletError> {
        let pay = |targets, started| payment.pay(sender, chain, targets, started);
        let intent = match self {
            Self::Accept => {
                let (contact, paid) = sender.accept(chain, contact, received, pay).await?;
                return Ok((contact.outgoing_request, paid));
            }
            Self::SendFirst => First,
            Self::Rotate => Rotation,
        };
        Ok(match sender.send(chain, contact, intent, pay).await? {
            KeyExchangeRequestOutcome::Sent(request) => (request, true),
            KeyExchangeRequestOutcome::AlreadySent(request) => (request, false),
        })
    }
}

type Answer = Result<(ContactRequest, bool), PlatformWalletError>;

/// The call that paid was answered as its payment ended: sent, or perhaps sent.
fn assert_paid(payment: &SlowPayment, answer: &Answer) {
    match answer {
        Ok((_, paid)) => assert!(payment.lands && *paid, "{answer:?}"),
        Err(error) => {
            assert!(!payment.lands, "{answer:?}");
            assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        }
    }
}

/// The other call paid for nothing: it was given the request the wallet had sent, or refused as
/// pending with nothing sent.
fn assert_paid_nothing(answer: &Answer) {
    match answer {
        Ok((_, paid)) => assert!(!paid, "{answer:?}"),
        Err(error) => {
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            assert!(
                matches!(
                    error,
                    PlatformWalletError::KeyExchangePending { .. }
                        | PlatformWalletError::PrivateContactRequestPending(_)
                ),
                "{answer:?}"
            );
        }
    }
}

/// `second`, for the same contact, while the payment of `first` has started and is not confirmed:
/// one payment, and nothing signed or paid by the second call. The proof is made by the payment
/// step, which it never reaches.
///
/// - A rotation would pay again after the first call, so it is refused at once.
/// - An accept while a rotation is paid for finds the contact accepted already, by the request the
///   rotation follows, and is answered with that one at once.
/// - Any other first request or accept waits, and is answered once the first call is.
async fn assert_one_payment_for_a_second_call_meanwhile(first: Call, second: Call) {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    for lands in [true, false] {
        let (sender, chain, received) = first.wallet_for(&xavier).await;
        let landed_before = chain.payments();
        let tracked_before = sender.outgoing(&xavier).await;
        let payment = SlowPayment::new(lands);
        let mut paying = Box::pin(first.make(&sender, &chain, &xavier, &received, &payment));
        run_into_stall(&mut paying, &payment.started).await;
        let signatures = sender.crypto.signatures();

        let mut other = Box::pin(second.make(&sender, &chain, &xavier, &received, &payment));
        let at_once = second == Call::Rotate || (first, second) == (Call::Rotate, Call::Accept);
        if at_once {
            let answer = timeout(Duration::from_secs(5), &mut other)
                .await
                .expect("answered while the first one is paid for");
            assert_paid_nothing(&answer);
            match answer {
                Ok((request, _)) => assert_eq!(Some(request), tracked_before),
                Err(refusal) => assert!(
                    matches!(
                        &refusal,
                        PlatformWalletError::PrivateContactRequestPending(id) if *id == xavier.id
                    ),
                    "{refusal:?}"
                ),
            }
            payment.let_go.add_permits(2);
            assert_paid(&payment, &paying.await);
        } else {
            assert_waits(&mut other, "the second call waits for the first").await;
            // Enough for both, had the second one paid too
            payment.let_go.add_permits(2);
            let (paid, other) = tokio::join!(paying, other);
            assert_paid(&payment, &paid);
            assert_paid_nothing(&other);
            if let Ok((request, _)) = paid {
                assert_eq!(other.expect("adopted").0, request);
            }
        }
        assert_eq!(payment.paid.load(Ordering::SeqCst), 1, "lands: {lands}");
        assert_eq!(chain.payments() - landed_before, usize::from(lands));
        assert_eq!(sender.crypto.signatures(), signatures);
    }
}

/// `one` and `other` from two tasks that start together. The payment stays open long enough for the
/// other task to pay too, if nothing held it back.
async fn assert_one_payment_for_two_calls_at_once(one: Call, other: Call) {
    let xavier = Arc::new(Party::new(0xC4, &[(5, 0x48)]));
    for lands in [true, false, true, false] {
        let (sender, chain, received) = one.wallet_for(&xavier).await;
        let (sender, chain) = (Arc::new(sender), Arc::new(chain));
        let payment = Arc::new(SlowPayment::new(lands));
        let together = Arc::new(tokio::sync::Barrier::new(2));
        let tasks = [one, other].map(|call| {
            let (sender, chain, xavier) =
                (Arc::clone(&sender), Arc::clone(&chain), Arc::clone(&xavier));
            let (payment, together) = (Arc::clone(&payment), Arc::clone(&together));
            let received = received.clone();
            tokio::spawn(async move {
                together.wait().await;
                call.make(&sender, &chain, &xavier, &received, &payment)
                    .await
            })
        });
        payment.started.notified().await;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(
                payment.paid.load(Ordering::SeqCst),
                1,
                "{one:?} and {other:?}"
            );
        }
        payment.let_go.add_permits(2);
        let [one, other] = tasks;
        let mut answers = [one.await.expect("ended"), other.await.expect("ended")];
        assert_eq!(payment.paid.load(Ordering::SeqCst), 1, "{answers:?}");
        answers.sort_by_key(|answer| match answer {
            Ok((_, paid)) => !paid,
            Err(error) => error.payment_delivery() == PaymentDelivery::NotSent,
        });
        assert_paid(&payment, &answers[0]);
        assert_paid_nothing(&answers[1]);
    }
}

/// Makes `call` with a payment no node answers, whose spend stays saved: it may still land, and then
/// appends what this gives.
async fn may_still_land(
    call: Call,
    sender: &Sender,
    chain: &Chain,
    contact: &Party,
    received: &ContactRequest,
) -> Vec<PrivateDocumentEntriesTarget> {
    let payment = SlowPayment::new(false);
    payment.let_go.add_permits(1);
    let unknown = call.make(sender, chain, contact, received, &payment).await;
    assert_paid(&payment, &unknown);
    assert_eq!(payment.paid.load(Ordering::SeqCst), 1);
    assert!(sender.holds(contact).await);
    payment.saved.into_inner()
}

/// The payment of `call` may still land: no other call for the contact pays, and none says it may
/// have been sent. Once it is known never to land, the same call pays, once.
async fn assert_one_payment_after_one_that_may_land(call: Call) {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (sender, chain, received) = call.wallet_for(&xavier).await;
    let (landed_before, written_before) = (chain.payments(), sender.requests_written().await);
    may_still_land(call, &sender, &chain, &xavier, &received).await;

    let payment = SlowPayment::new(true);
    // Enough for every call below, had each paid
    payment.let_go.add_permits(4);
    for second in [Call::Accept, Call::SendFirst, Call::Rotate] {
        match second
            .make(&sender, &chain, &xavier, &received, &payment)
            .await
        {
            Ok((_, paid)) => assert!(!paid, "{second:?} after {call:?}"),
            Err(refusal) => assert_eq!(
                refusal.payment_delivery(),
                PaymentDelivery::NotSent,
                "{second:?} after {call:?}: {refusal:?}"
            ),
        }
    }
    assert_eq!(payment.paid.load(Ordering::SeqCst), 0);

    drop_unexecuted_spend(&sender.coordinator, &sender.wallet).await;
    let sent = call
        .make(&sender, &chain, &xavier, &received, &payment)
        .await;
    assert_paid(&payment, &sent);
    assert_eq!(payment.paid.load(Ordering::SeqCst), 1);
    assert_eq!(chain.payments() - landed_before, 1);
    assert_eq!(sender.requests_written().await - written_before, 1);
    assert!(!sender.holds(&xavier).await);
}

/// The payment of `call` landed after all, which the wallet has not read when the user, told that it
/// may have been sent, makes the same call again: it is answered with that request, and pays for no
/// other one.
async fn assert_one_payment_after_one_that_landed_unseen(call: Call) {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (sender, chain, received) = call.wallet_for(&xavier).await;
    let (landed_before, written_before) = (chain.payments(), sender.requests_written().await);
    let landing = may_still_land(call, &sender, &chain, &xavier, &received).await;
    chain.append(landing).await;

    let payment = SlowPayment::new(true);
    payment.let_go.add_permits(1);
    let answer = call
        .make(&sender, &chain, &xavier, &received, &payment)
        .await;

    assert_eq!(payment.paid.load(Ordering::SeqCst), 0, "{answer:?}");
    let (request, paid) = answer.expect("answered with the one that landed");
    assert!(!paid);
    assert_eq!(sender.outgoing(&xavier).await, Some(request));
    assert_eq!(chain.payments() - landed_before, 1);
    assert_eq!(sender.requests_written().await - written_before, 1);
    assert!(!sender.holds(&xavier).await);
}

#[tokio::test]
async fn should_pay_once_when_a_request_is_accepted_again_while_the_reply_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::Accept, Call::Accept).await;
}

#[tokio::test]
async fn should_pay_once_when_a_first_request_is_sent_again_while_it_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::SendFirst, Call::SendFirst).await;
}

/// Both would write a request from the wallet's identity to the contact: the one being paid for is
/// the reply.
#[tokio::test]
async fn should_pay_once_when_a_request_is_accepted_while_our_first_one_to_them_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::SendFirst, Call::Accept).await;
}

#[tokio::test]
async fn should_pay_once_when_a_first_request_is_sent_while_the_accept_of_theirs_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::Accept, Call::SendFirst).await;
}

#[tokio::test]
async fn should_refuse_a_rotation_while_another_one_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::Rotate, Call::Rotate).await;
}

#[tokio::test]
async fn should_refuse_a_rotation_while_the_first_request_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::SendFirst, Call::Rotate).await;
}

#[tokio::test]
async fn should_refuse_a_rotation_while_the_accept_of_their_request_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::Accept, Call::Rotate).await;
}

#[tokio::test]
async fn should_pay_once_when_a_first_request_is_asked_for_while_a_rotation_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::Rotate, Call::SendFirst).await;
}

#[tokio::test]
async fn should_pay_once_when_a_request_is_accepted_while_a_rotation_to_them_is_paid_for() {
    assert_one_payment_for_a_second_call_meanwhile(Call::Rotate, Call::Accept).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_when_two_tasks_accept_a_request_at_the_same_moment() {
    assert_one_payment_for_two_calls_at_once(Call::Accept, Call::Accept).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_when_two_tasks_send_a_first_request_at_the_same_moment() {
    assert_one_payment_for_two_calls_at_once(Call::SendFirst, Call::SendFirst).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_when_one_task_accepts_and_another_sends_at_the_same_moment() {
    assert_one_payment_for_two_calls_at_once(Call::Accept, Call::SendFirst).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_when_two_tasks_rotate_at_the_same_moment() {
    assert_one_payment_for_two_calls_at_once(Call::Rotate, Call::Rotate).await;
}

#[tokio::test]
async fn should_send_a_first_request_again_only_once_the_one_before_cannot_land() {
    assert_one_payment_after_one_that_may_land(Call::SendFirst).await;
}

#[tokio::test]
async fn should_accept_again_only_once_the_reply_before_cannot_land() {
    assert_one_payment_after_one_that_may_land(Call::Accept).await;
}

#[tokio::test]
async fn should_rotate_again_only_once_the_rotation_before_cannot_land() {
    assert_one_payment_after_one_that_may_land(Call::Rotate).await;
}

#[tokio::test]
async fn should_adopt_a_first_request_that_landed_unseen_when_it_is_sent_again() {
    assert_one_payment_after_one_that_landed_unseen(Call::SendFirst).await;
}

#[tokio::test]
async fn should_adopt_a_reply_that_landed_unseen_when_the_request_is_accepted_again() {
    assert_one_payment_after_one_that_landed_unseen(Call::Accept).await;
}

#[tokio::test]
async fn should_adopt_a_rotation_that_landed_unseen_when_it_is_asked_for_again() {
    assert_one_payment_after_one_that_landed_unseen(Call::Rotate).await;
}

/// The payment of a rotation settled while no node showed its entry, so nothing is saved of it any
/// more. Asked for again before it is read back, it is the same rotation; asked for after that, it
/// is a new one.
#[tokio::test(start_paused = true)]
async fn should_adopt_a_rotation_that_settled_unseen_and_pay_for_one_asked_for_later() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (sender, chain, _) = Call::Rotate.wallet_for(&xavier).await;
    let (unseen, withheld) = sender.send_unseen(&chain, &xavier, Rotation, 1_000).await;
    assert_eq!(unseen.payment_delivery(), PaymentDelivery::MaybeSent);
    chain.append(withheld).await;

    let again = sender
        .send(&chain, &xavier, Rotation, nothing_paid)
        .await
        .expect("answered with the one that landed");
    assert!(matches!(&again, KeyExchangeRequestOutcome::AlreadySent(_)));
    assert_eq!(
        again.request().account_reference,
        sender.reference(&xavier, 1)
    );

    let (next, _) = sender.send_landing(&chain, &xavier, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&xavier, 2));
}

/// What the wallet reads between the start of the app and the user's tap.
#[derive(Clone, Copy, PartialEq)]
enum ReadBefore {
    Nothing,
    ContactRequests,
    /// The shielded scan, which runs by itself seconds after a start: it sees the payment land and
    /// drops it, so nothing says any more that the wallet paid for the request.
    ShieldedNotes,
    /// As the apps do it: that scan, and at the tap the contact requests, before the send.
    ShieldedNotesThenContactRequests,
}

/// The app is ended while a rotation to Bob is paid for, which lands. The user, who sees the address
/// from before it, asks once more: the call is answered with the rotation that landed, whatever the
/// host read before it. Another contact is not affected, and the rotation after that is paid for.
async fn assert_one_payment_after_the_app_was_ended(read: ReadBefore) {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    sender.send_landing(&chain, &bob, First).await;
    sender.send_landing(&chain, &carol, First).await;
    let payment = SlowPayment::new(false).to(&bob);
    payment.let_go.add_permits(1);
    sender
        .send(&chain, &bob, Rotation, |targets, started| {
            payment.pay(&sender, &chain, targets, started)
        })
        .await
        .expect_err("no answer");
    let sender = sender.restarted(&[&bob, &carol]).await;
    chain.append(payment.saved.into_inner()).await;
    let landed = chain.payments();

    let scanned = matches!(
        read,
        ReadBefore::ShieldedNotes | ReadBefore::ShieldedNotesThenContactRequests
    );
    if scanned {
        see_spend_executed(&sender.coordinator, &sender.wallet).await;
    }
    if matches!(
        read,
        ReadBefore::ContactRequests | ReadBefore::ShieldedNotesThenContactRequests
    ) {
        sender.sync(&chain).await;
    }
    let saved = sender.saved_payments().await;
    assert_eq!(saved, usize::from(!scanned));
    sender.is_answered_with(&chain, &bob, 1).await;
    assert_eq!(sender.saved_payments().await, saved);
    assert_eq!(chain.payments(), landed);

    see_spend_executed(&sender.coordinator, &sender.wallet).await;
    let (to_carol, _) = sender.send_landing(&chain, &carol, Rotation).await;
    assert_eq!(to_carol.account_reference, sender.reference(&carol, 1));
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
    assert_eq!(chain.payments(), landed + 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_for_a_rotation_asked_for_again_after_a_restart() {
    assert_one_payment_after_the_app_was_ended(ReadBefore::Nothing).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_for_a_rotation_a_read_found_after_a_restart() {
    assert_one_payment_after_the_app_was_ended(ReadBefore::ContactRequests).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_for_a_rotation_whose_payment_was_seen_to_land_and_not_read() {
    assert_one_payment_after_the_app_was_ended(ReadBefore::ShieldedNotes).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_for_a_rotation_read_after_its_payment_was_seen_to_land() {
    assert_one_payment_after_the_app_was_ended(ReadBefore::ShieldedNotesThenContactRequests).await;
}

/// The shielded store does not take the note that nobody was told of a rotation. The rotation landed,
/// and is not tracked without the note: the call that paid says that it may have been sent, and no
/// later one pays. Once the store takes it, the next one is answered with the rotation.
#[tokio::test(start_paused = true)]
async fn should_pay_for_nothing_more_while_a_rotation_cannot_be_noted() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let (first, _) = sender.send_landing(&chain, &bob, First).await;
    sender.on_shielded_file(REFUSE_NOTES);
    let pending = sender
        .send(&chain, &bob, Rotation, |targets, started| {
            let chain = &chain;
            async move {
                started.mark();
                Ok(chain.append(targets).await)
            }
        })
        .await
        .expect_err("not tracked");
    assert!(
        matches!(pending.dispatched_source(), PlatformWalletError::PrivateContactRequestPending(id) if *id == bob.id),
        "{pending:?}"
    );
    assert_eq!(pending.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(sender.outgoing(&bob).await.as_ref(), Some(&first));
    // Kept, and not tracked: that is what keeps every call below from paying
    let rotation = || async { sender.latest_with(&bob).await.rotation };
    assert_eq!(rotation().await, RotationReadiness::NotReadYet);
    let landed = chain.payments();

    for intent in [First, Rotation] {
        let refused = sender
            .send(&chain, &bob, intent, nothing_paid)
            .await
            .expect_err("still not noted");
        assert!(
            matches!(refused, PlatformWalletError::RefusedBeforeDispatch { ref source } if matches!(**source, PlatformWalletError::Persistence(_))),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }

    sender.on_shielded_file("DROP TRIGGER refuse_notes");
    sender.is_answered_with(&chain, &bob, 1).await;
    assert_eq!(chain.payments(), landed);
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
}

/// The call that paid for a rotation returned it, and the note that nobody was told of it could not be
/// dropped. The user is told of it once more, until it is, and pays for nothing by that.
#[tokio::test(flavor = "multi_thread")]
async fn should_answer_once_more_where_the_note_of_a_rotation_could_not_be_dropped() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    sender.on_shielded_file(
        "CREATE TRIGGER refuse_drops BEFORE DELETE ON shielded_untold_rotations \
         BEGIN SELECT RAISE(FAIL, 'injected'); END",
    );
    let (rotated, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(rotated.account_reference, sender.reference(&bob, 1));
    // At once, and after a start
    sender.is_answered_with(&chain, &bob, 1).await;
    let sender = sender.restarted(&[&bob]).await;
    sender.on_shielded_file("DROP TRIGGER refuse_drops");
    sender.is_answered_with(&chain, &bob, 1).await;

    let sender = sender.restarted(&[&bob]).await;
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
}

/// Another device rotated. A wallet that is not bound to its shielded store has nowhere to note that
/// the user was not told: it says that something is left, and goes on with the request it has. Bound,
/// it tracks the rotation, and tells of it once, however often the app was started since.
#[tokio::test(flavor = "multi_thread")]
async fn should_track_a_rotation_of_another_device_once_it_can_be_noted() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let (first, _) = sender.send_landing(&chain, &bob, First).await;
    let other_device = Sender::new().await;
    other_device.sync(&chain).await;
    other_device.send_landing(&chain, &bob, Rotation).await;

    let persister = sender.wallet.persister();
    let gone = Arc::clone(other_device.coordinator.store());
    persister.attach_shielded_store(&gone);
    assert!(other_device.manager.shutdown().await.all_clean());
    drop((gone, other_device));
    assert!(persister.shielded_store().is_none());
    let read = || async {
        let report = sender
            .wallet
            .identity()
            .sync_private_contact_requests_v2_from(
                &chain.requests,
                &chain.exchanges,
                &sender.crypto,
            )
            .await
            .expect("read");
        report.disposition
    };
    assert_eq!(read().await, KeyExchangeReadDisposition::Blocked);
    assert_eq!(sender.outgoing(&bob).await.as_ref(), Some(&first));

    persister.attach_shielded_store(sender.coordinator.store());
    assert_eq!(read().await, KeyExchangeReadDisposition::Complete);
    let sender = sender.restarted(&[&bob]).await;
    let sender = sender.restarted(&[&bob]).await;
    sender.is_answered_with(&chain, &bob, 1).await;
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
}

/// Without the note, as with a shielded store deleted between two starts, the wallet does not know
/// that nobody was told of the rotation: the next one asked for is paid for.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_the_next_rotation_once_the_note_is_gone() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let sender = sender.ended_while_it_rotates(&chain, &bob).await;
    sender.sync(&chain).await;
    sender.on_shielded_file("DELETE FROM shielded_untold_rotations");
    let sender = sender.restarted(&[&bob]).await;
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
}

/// A spend saved by a build that did not name the two in its record. The wallet still refuses a second
/// request through a key exchange, which it tells from the spend itself. It does not know whom to hold
/// for an older one, until that spend settles.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_request_for_a_spend_saved_without_its_two() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let payment = SlowPayment::new(false);
    payment.let_go.add_permits(1);
    sender
        .send(&chain, &bob, Rotation, |targets, started| {
            payment.pay(&sender, &chain, targets, started)
        })
        .await
        .expect_err("no answer");
    let sender = sender.restarted(&[&bob]).await;
    assert_eq!(sender.saved_payments().await, 1);
    assert!(!sender.holds(&bob).await);
    let refused = sender
        .send(&chain, &bob, Rotation, nothing_paid)
        .await
        .expect_err("it may land");
    assert!(
        matches!(refused, PlatformWalletError::RefusedBeforeDispatch { ref source } if matches!(**source, PlatformWalletError::PrivateContactRequestPending(id) if id == bob.id))
            || matches!(refused, PlatformWalletError::PrivateContactRequestPending(id) if id == bob.id),
        "{refused:?}"
    );
}

/// A call that is dropped was not told of the rotation, wherever it is dropped: the next one is
/// answered with it, and pays for nothing. Once a call returned with it, the next one pays.
#[tokio::test]
async fn should_answer_with_a_rotation_until_a_call_returned_with_it_wherever_one_is_dropped() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let other_device = Sender::new().await;
    other_device.sync(&chain).await;
    other_device.send_landing(&chain, &bob, Rotation).await;
    sender.sync(&chain).await;
    assert_eq!(sender.untold_rotations(), [sender.reference(&bob, 1)]);

    let mut dropped = 0;
    let answer = loop {
        let mut call = Box::pin(sender.send(&chain, &bob, Rotation, nothing_paid));
        let mut answer = None;
        for _ in 0..=dropped {
            if let Poll::Ready(outcome) = one_step(&mut call).await {
                answer = Some(outcome.expect("answered"));
                break;
            }
        }
        if let Some(answer) = answer {
            break answer;
        }
        drop(call);
        dropped += 1;
    };
    assert!(dropped > 100, "{dropped}");
    assert_eq!(
        answer,
        KeyExchangeRequestOutcome::AlreadySent(sender.outgoing(&bob).await.expect("tracked"))
    );
    assert_eq!(sender.untold_rotations(), Vec::<u32>::new());
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
}

/// The same for the call that paid, from the moment its payment landed: the next one is answered
/// with what it paid for, wherever it was dropped.
#[tokio::test]
async fn should_pay_once_for_a_rotation_wherever_the_call_that_paid_is_dropped() {
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice]);
    let mut steps = 0;
    'contacts: for contact in 1.. {
        let contact = Party::new(contact, &[(5, 0x47)]);
        chain.knows(&contact).await;
        sender.send_landing(&chain, &contact, First).await;
        // As many as there are versions
        for nth in 1..16 {
            let (landed, go_on) = (Notify::new(), Notify::new());
            let mut call = Box::pin(sender.send(&chain, &contact, Rotation, |targets, started| {
                let (chain, landed, go_on) = (&chain, &landed, &go_on);
                async move {
                    started.mark();
                    let settled_at = chain.append(targets).await;
                    landed.notify_one();
                    go_on.notified().await;
                    Ok(settled_at)
                }
            }));
            run_into_stall(&mut call, &landed).await;
            let paid = chain.payments();
            go_on.notify_one();
            for _ in 0..steps {
                if let Poll::Ready(outcome) = one_step(&mut call).await {
                    let rotated = sent(outcome.expect("sent"));
                    assert_eq!(rotated.account_reference, sender.reference(&contact, nth));
                    assert_eq!(sender.untold_rotations(), Vec::<u32>::new());
                    break 'contacts;
                }
            }
            drop(call);
            steps += 1;
            sender.is_answered_with(&chain, &contact, nth).await;
            assert_eq!(chain.payments(), paid, "{steps}");
        }
    }
    assert!(steps > 50, "{steps}");
}

/// The wallet is removed while a sync is about to note a rotation. Whichever is first, nothing is kept
/// for a wallet that is gone.
#[tokio::test(flavor = "multi_thread")]
async fn should_note_no_rotation_for_a_wallet_that_was_removed_meanwhile() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice, &bob]);
    let (first, _) = sender.send_landing(&chain, &bob, First).await;
    sender.send_landing(&chain, &bob, Rotation).await;
    // Alice's wallet on another device, which knows of the first one alone
    let before_the_rotation_is_read = || async {
        let device = Sender::new().await;
        {
            let handle = device.wallet.identity();
            let mut info = handle.core.ledger().write().await.unwrap();
            let alice = info
                .identity_manager
                .managed_identity_mut(&device.alice.id)
                .unwrap();
            alice.apply_sent_contact_request(first.clone());
        }
        device
    };
    let mut until_noted = 0;
    {
        let device = before_the_rotation_is_read().await;
        let mut sync = Box::pin(device.sync(&chain));
        while device.untold_rotations().is_empty() {
            assert!(one_step(&mut sync).await.is_pending(), "noted by its end");
            until_noted += 1;
        }
    }
    assert!(until_noted > 12, "{until_noted}");

    for steps in until_noted - 12..=until_noted {
        let device = before_the_rotation_is_read().await;
        let identity = device.wallet.identity();
        let mut sync = Box::pin(identity.sync_private_contact_requests_v2_from(
            &chain.requests,
            &chain.exchanges,
            &device.crypto,
        ));
        for _ in 0..steps {
            assert!(one_step(&mut sync).await.is_pending());
        }
        let wallet_id = device.wallet.wallet_id();
        let mut removal = Box::pin(device.manager.remove_wallet(&wallet_id));
        // First as far as it gets with the sync, and the lock it is about to use, where they are
        if let Ok(outcome) = timeout(Duration::from_millis(300), &mut removal).await {
            outcome.expect("removed");
            assert!(sync.await.is_err(), "{steps}: the wallet is gone");
        } else {
            let (_, outcome) = tokio::join!(sync, removal);
            outcome.expect("removed");
        }
        assert_eq!(device.untold_rotations(), Vec::<u32>::new(), "{steps}");
    }
}

/// Hosts offer a payment by three of the five answers: that another request can follow, that there is
/// none to follow, and that no version is left. None of the three is given while something to the
/// contact is unsettled, whatever it is, or unread.
#[tokio::test]
async fn should_say_that_something_is_unsettled_or_unread_before_anything_else() {
    use RotationReadiness::{
        EarlierUnsettled, NotReadYet, NothingToFollow, Possible, ReferencesUsedUp,
    };
    #[derive(Clone, Copy, Debug)]
    enum Unsettled {
        Call,
        Accept,
        PaidAndNotReadBack,
        SavedPayment,
        OlderPrivate,
        OlderPublic,
        OlderPublicUnconfirmed,
        OlderNotRestored,
    }
    const ALL: [Unsettled; 8] = [
        Unsettled::Call,
        Unsettled::Accept,
        Unsettled::PaidAndNotReadBack,
        Unsettled::SavedPayment,
        Unsettled::OlderPrivate,
        Unsettled::OlderPublic,
        Unsettled::OlderPublicUnconfirmed,
        Unsettled::OlderNotRestored,
    ];
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for is_read in [false, true] {
        let sender = Sender::new().await;
        let alice_id = sender.alice.id;
        let chain = Chain::new(&[&sender.alice, &bob]);
        let received = ContactRequest::new(bob.id, alice_id, 0, 0, 1, Vec::new(), 0, 1);
        let through_key_exchange = |nth| {
            let reference = sender.reference(&bob, nth);
            ContactRequest::new(alice_id, bob.id, 0, 0, reference, Vec::new(), 0, 2)
        };
        let older = ContactRequest::new(alice_id, bob.id, 4, 5, 7, vec![0x96; 96], 900, 1);
        let mut settled_at = COUNTS_PROVED_AT;
        let rotation = || async { sender.latest_with(&bob).await.rotation };
        if is_read {
            sender.sync(&chain).await;
        }
        for (tracked, settled) in [
            (None, NothingToFollow),
            (Some(older.clone()), NothingToFollow),
            (Some(through_key_exchange(0)), Possible),
            (Some(through_key_exchange(15)), ReferencesUsedUp),
        ] {
            let handle = sender.wallet.identity();
            macro_rules! alice {
                () => {
                    handle
                        .core
                        .ledger()
                        .write()
                        .await
                        .unwrap()
                        .identity_manager
                        .managed_identity_mut(&sender.alice.id)
                        .unwrap()
                };
            }
            if let Some(tracked) = &tracked {
                alice!().apply_sent_contact_request(tracked.clone());
            }
            let expected = |answer| if is_read { answer } else { NotReadYet };
            assert_eq!(rotation().await, expected(settled), "{tracked:?}");
            for unsettled in ALL {
                let case = format!("{is_read} {tracked:?} {unsettled:?}");
                let answer = match unsettled {
                    Unsettled::Call => {
                        let _call = sender.to(&bob, First).await.expect("admitted");
                        rotation().await
                    }
                    Unsettled::Accept => {
                        let _accept = sender
                            .wallet
                            .start_contact_reply(&received)
                            .expect("admitted");
                        rotation().await
                    }
                    Unsettled::PaidAndNotReadBack => {
                        let claimed = alice!().claim_key_exchange_request(bob.id, [7; 32]);
                        let (attempt, payment) = claimed.expect("free");
                        payment.end();
                        settled_at += 1;
                        sender.settles_at(settled_at).await;
                        let answer = rotation().await;
                        alice!().release_key_exchange_request(&bob.id, attempt);
                        // Without the hold, as after a restart, the block still says it
                        assert_eq!(rotation().await, NotReadYet, "{case}");
                        chain.is_proved_at(settled_at).await;
                        if is_read {
                            sender.sync(&chain).await;
                        }
                        answer
                    }
                    Unsettled::SavedPayment => {
                        let target = PrivateDocumentEntriesTarget {
                            data_contract_id: dashpay_contract().unwrap().id(),
                            document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME
                                .to_string(),
                            bucket: 0,
                            entries: vec![vec![0x11; 64].into()],
                        };
                        let pair = Some((sender.alice.id, bob.id));
                        save_spend(&sender.coordinator, &sender.wallet, vec![target], pair).await;
                        let answer = rotation().await;
                        drop_unexecuted_spend(&sender.coordinator, &sender.wallet).await;
                        answer
                    }
                    Unsettled::OlderPrivate => {
                        let attempt = alice!().reserve_private_reply(bob.id).expect("free");
                        let answer = rotation().await;
                        alice!().release_private_reply(&bob.id, attempt);
                        answer
                    }
                    Unsettled::OlderPublic => {
                        let attempt = alice!().claim_public_contact_request(bob.id).expect("free");
                        let answer = rotation().await;
                        alice!().release_public_contact_request(&bob.id, attempt);
                        answer
                    }
                    Unsettled::OlderPublicUnconfirmed => {
                        let transition =
                            StateTransition::Batch(BatchTransition::V0(Default::default()));
                        let key = ExtendedPrivKey::new_master(Network::Testnet, &[42; 32]).unwrap();
                        let key = ExtendedPubKey::from_priv(&key);
                        let attempt =
                            alice!().hold_unconfirmed_public_request(bob.id, transition, 0, 0, key);
                        let answer = rotation().await;
                        alice!().settle_unconfirmed_public_request(&bob.id, attempt);
                        answer
                    }
                    Unsettled::OlderNotRestored => {
                        let fails = Arc::new(|_| Box::pin(async {}) as _);
                        let persister = sender.wallet.persister();
                        persister.set_private_payment_restore_retry(fails);
                        alice!().hold_for_retained_private_payment_marker();
                        let answer = rotation().await;
                        let restored = sender
                            .wallet
                            .restore_private_contact_payments(&sender.coordinator);
                        restored.await.expect("restored");
                        answer
                    }
                };
                assert_eq!(answer, EarlierUnsettled, "{case}");
            }
            assert_eq!(
                rotation().await,
                expected(settled),
                "nothing is left of any"
            );
        }
    }
}

/// A payment for a request settled, and the app ended before the wallet read the request. Nothing in
/// memory says so after the start, and no payment is saved any more: the block it settled in does. While
/// the nodes are behind that block a host is not told that a request can be sent, and no send of either
/// kind goes out. Once they show it, the request is found, and nothing is paid for twice.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_forget_over_a_restart_that_a_payment_settled() {
    const SETTLED_AT: u64 = 1_200;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for intent in [First, Rotation] {
        let sender = Sender::new().await;
        let chain = Chain::new(&[&sender.alice, &bob]);
        chain.height.store(1_000, Ordering::SeqCst);
        chain.is_proved_at(SETTLED_AT - 1).await;
        if intent == Rotation {
            sender.send_landing(&chain, &bob, First).await;
        }
        let (_, paid) = sender.send_unseen(&chain, &bob, intent, SETTLED_AT).await;
        let sender = sender.restarted(&[&bob]).await;
        assert!(!sender.holds(&bob).await, "{intent:?}");
        assert_eq!(sender.saved_payments().await, 0, "{intent:?}");

        sender.sync(&chain).await;
        let rotation = || async { sender.latest_with(&bob).await.rotation };
        assert_eq!(
            rotation().await,
            RotationReadiness::NotReadYet,
            "{intent:?}"
        );
        assert!(older_request_refused(&sender, &bob).await.is_some());
        let refused = sender
            .send(&chain, &bob, intent, nothing_paid)
            .await
            .expect_err("the nodes are behind");
        assert!(
            matches!(refused, PlatformWalletError::KeyExchangeScanBehind { .. }),
            "{intent:?}: {refused:?}"
        );

        chain.append(paid).await;
        chain.is_proved_at(SETTLED_AT).await;
        sender.sync(&chain).await;
        assert_eq!(rotation().await, RotationReadiness::Possible, "{intent:?}");
        // The same wish again is answered with the request that landed
        let answer = sender.send(&chain, &bob, intent, nothing_paid).await;
        let version = u32::from(intent == Rotation);
        assert!(
            matches!(&answer, Ok(KeyExchangeRequestOutcome::AlreadySent(sent))
                if sent.account_reference == sender.reference(&bob, version)),
            "{intent:?}: {answer:?}"
        );
    }
}

/// A list asks for all its contacts at once and gets what it would for each alone, in its order. What
/// one of them waits for holds no other.
#[tokio::test]
async fn should_answer_for_many_contacts_as_for_each() {
    use RotationReadiness::{EarlierUnsettled, NothingToFollow, Possible};
    let sender = Sender::new().await;
    let parties = [(0xB0, 0x47), (0xC0, 0x49), (0xD0, 0x4A), (0xE0, 0x4B)];
    let [bob, carol, dora, erin] = parties.map(|(id, key)| Party::new(id, &[(5, key)]));
    let chain = Chain::new(&[&sender.alice, &bob, &carol, &dora, &erin]);
    sender.send_landing(&chain, &bob, First).await;
    sender.send_landing(&chain, &carol, First).await;
    let pair = Some((sender.alice.id, carol.id));
    let target = PrivateDocumentEntriesTarget {
        data_contract_id: dashpay_contract().unwrap().id(),
        document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME.to_string(),
        bucket: 0,
        entries: vec![vec![0x11; 64].into()],
    };
    save_spend(&sender.coordinator, &sender.wallet, vec![target], pair).await;
    let _call = sender.to(&dora, First).await.expect("admitted");

    let asked = [dora.id, bob.id, erin.id, carol.id];
    let wallet = &sender.wallet;
    let answers = wallet
        .latest_contact_requests_with(&sender.alice.id, &asked)
        .await
        .expect("an identity of the wallet");
    let told: Vec<_> = answers.iter().map(|answer| answer.rotation).collect();
    let expected = [
        EarlierUnsettled,
        Possible,
        NothingToFollow,
        EarlierUnsettled,
    ];
    assert_eq!(told, expected);
    for (contact, answer) in asked.iter().zip(answers) {
        let alone = wallet.latest_contact_requests(&sender.alice.id, contact);
        assert_eq!(alone.await.expect("answered"), answer);
    }
    let none = wallet.latest_contact_requests_with(&sender.alice.id, &[]);
    assert_eq!(none.await.expect("nothing asked"), []);
}

/// A wallet whose shielded store is gone answers by the older types.
#[tokio::test(flavor = "multi_thread")]
async fn should_answer_without_a_shielded_store() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.sync(&chain).await;
    let other_device = Sender::new().await;
    let persister = sender.wallet.persister();
    let gone = Arc::clone(other_device.coordinator.store());
    persister.attach_shielded_store(&gone);
    assert!(other_device.manager.shutdown().await.all_clean());
    drop((gone, other_device));
    assert!(persister.shielded_store().is_none());

    let rotation = || async { sender.latest_with(&bob).await.rotation };
    assert_eq!(rotation().await, RotationReadiness::NothingToFollow);
    let handle = sender.wallet.identity();
    let claim = {
        let mut info = handle.core.ledger().write().await.unwrap();
        let alice = info.identity_manager.managed_identity_mut(&sender.alice.id);
        alice.unwrap().claim_public_contact_request(bob.id)
    };
    assert!(claim.is_some());
    assert_eq!(rotation().await, RotationReadiness::EarlierUnsettled);
}

/// On a network without key exchanges, such as one of protocol version 15, no read of them ever
/// succeeds, and there is nothing to read. The answer is by the older types alone: nothing to follow,
/// unless one of them is unsettled. The same goes for an identity without a key for them, until it
/// has one.
#[tokio::test]
async fn should_answer_by_the_older_types_where_there_are_no_key_exchanges() {
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::version::PlatformVersion;
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Identifier::new([0xB0; 32]);
    let dir = tempfile::tempdir().expect("a folder");
    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    let (_manager, wallet, _coordinator) =
        bound_wallet_at_version(dir.path(), &alice, false, version_15).await;
    let handle = wallet.identity();
    macro_rules! alice {
        () => {
            handle
                .core
                .ledger()
                .write()
                .await
                .unwrap()
                .identity_manager
                .managed_identity_mut(&alice.id)
                .unwrap()
        };
    }
    let keys = alice!().identity.public_keys().clone();
    alice!().identity.set_public_keys(BTreeMap::new());
    let latest = || async {
        wallet
            .latest_contact_requests(&alice.id, &bob)
            .await
            .expect("an identity of the wallet")
    };
    let told = |sent, rotation| LatestContactRequests {
        sent,
        received: LatestContactRequest::None,
        rotation,
    };
    let (none, older) = (LatestContactRequest::None, LatestContactRequest::OlderType);
    use RotationReadiness::{EarlierUnsettled, NotReadYet, NothingToFollow};

    assert_eq!(latest().await, told(none, NothingToFollow));
    let refused = handle
        .sync_private_contact_requests_v2(&WriterCrypto::of(&[&alice]))
        .await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::Sdk(
                dash_sdk::Error::ProtocolVersionNotActive { .. }
            ))
        ),
        "{refused:?}"
    );
    assert_eq!(latest().await, told(none, NothingToFollow));
    let attempt = alice!().claim_public_contact_request(bob).expect("free");
    assert_eq!(latest().await, told(none, EarlierUnsettled));
    alice!().release_public_contact_request(&bob, attempt);
    let sent = ContactRequest::new(alice.id, bob, 4, 5, 7, vec![0x96; 96], 900, 1);
    alice!().apply_sent_contact_request(sent);
    assert_eq!(latest().await, told(older, NothingToFollow));
    let attempt = alice!().reserve_private_reply(bob).expect("free");
    assert_eq!(latest().await, told(older, EarlierUnsettled));
    alice!().release_private_reply(&bob, attempt);
    assert_eq!(latest().await, told(older, NothingToFollow));

    alice!().identity.set_public_keys(keys);
    assert_eq!(latest().await, told(older, NotReadYet));
}

/// The wallet's copy of an identity can be older than its keys for key exchanges, which another device
/// added. Once the wallet keeps an exchange of the identity, what is not read of it counts all the
/// same.
#[tokio::test]
async fn should_say_that_requests_are_not_read_with_an_old_copy_of_the_identity() {
    use dpp::identity::accessors::IdentitySettersV0;
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = chain_with_request_from(&bob, &sender.alice).await;
    let rotation = || async { sender.latest_with(&bob).await.rotation };
    {
        let handle = sender.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        let alice = info
            .identity_manager
            .managed_identity_mut(&sender.alice.id)
            .unwrap();
        alice.identity.set_public_keys(BTreeMap::new());
    }
    assert_eq!(rotation().await, RotationReadiness::NothingToFollow);

    let identity = sender.wallet.identity();
    let exchanges = identity.sync_key_exchanges_from(&chain.exchanges, &sender.crypto);
    assert_eq!(exchanges.await.expect("read").exchanges_opened, 1);
    assert_eq!(rotation().await, RotationReadiness::NotReadYet);
    sender.sync(&chain).await;
    assert_eq!(rotation().await, RotationReadiness::NothingToFollow);
}

/// Alice's wallet with a payment for a request to `bob` saved, as a start finds it: nothing in memory
/// says so yet, and with `loaded` unset her identity is not there.
async fn started_with_a_saved_payment(bob: &Party, loaded: bool) -> (Sender, Chain) {
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice, bob]);
    let lost = SlowPayment::new(false).to(bob);
    lost.let_go.add_permits(1);
    sender
        .send(&chain, bob, First, |targets, started| {
            lost.pay(&sender, &chain, targets, started)
        })
        .await
        .expect_err("no answer");
    {
        let handle = sender.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        let identities = &mut info.identity_manager;
        let alice = identities.managed_identity_mut(&sender.alice.id).unwrap();
        alice.forget_key_exchange_requests_for_test();
        if loaded {
            alice.hold_for_retained_private_payment_marker();
        } else {
            let removed = identities.remove_identity(&sender.alice.id, &handle.persister);
            removed.expect("removed");
        }
    }
    (sender, chain)
}

/// The identity is added at every step of a restoration that finds its saved payment. It holds the
/// contact, or everything of it waits for the next restoration: a request of an older type never goes
/// out beside the one that may still land.
#[tokio::test(flavor = "multi_thread")]
async fn should_hold_for_a_saved_payment_wherever_in_a_restoration_the_identity_is_added() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (mut held, mut waiting) = (0, 0);
    for steps in 0.. {
        let (sender, chain) = started_with_a_saved_payment(&bob, false).await;
        let restoring = sender
            .wallet
            .restore_private_contact_payments(&sender.coordinator);
        let mut restoring = Box::pin(restoring);
        let mut finished = false;
        for _ in 0..steps {
            finished = one_step(&mut restoring).await.is_ready();
            if finished {
                break;
            }
        }
        let handle = sender.wallet.identity();
        let mut adding = Box::pin(async {
            let mut info = handle.core.ledger().write().await.unwrap();
            let (identity, wallet_id) = (sender.alice.identity(), sender.wallet.wallet_id());
            info.identity_manager
                .add_identity(identity, 0, wallet_id, &handle.persister)
                .expect("added");
        });
        tokio::task::yield_now().await;
        // Where the restoration has the wallet's lock, right after it lets go
        let added = futures::poll!(adding.as_mut()).is_ready();
        let rest = async {
            if !finished {
                restoring.await.expect("restored");
            }
        };
        if added {
            rest.await;
        } else {
            tokio::join!(rest, adding);
        }

        let holds = sender.holds(&bob).await;
        let waits = sender.wallet.private_payments_held().await;
        assert!(holds != waits, "{steps}: {holds} {waits}");
        *(if holds { &mut held } else { &mut waiting }) += 1;
        let unsettled = RotationReadiness::EarlierUnsettled;
        assert_eq!(sender.latest_with(&bob).await.rotation, unsettled);
        // That restored what waited
        assert!(sender.holds(&bob).await, "{steps}");
        sender.sync(&chain).await;
        let info = handle.core.ledger().read().await.unwrap();
        let alice = info.identity_manager.managed_identity(&sender.alice.id);
        let older =
            refuse_older_request_behind_key_exchange(alice.expect("added"), &bob.identity(), 0);
        assert!(
            matches!(older, Err(PlatformWalletError::PrivateContactRequestPending(id)) if id == bob.id),
            "{steps}: {older:?}"
        );
        if finished {
            break;
        }
    }
    assert!(held > 1 && waiting > 0, "{held} {waiting}");
}

/// The store is busy when the wallet is bound again, now that the identity is there. Once it is free
/// the restoration runs by itself, though one ran from this store before: only the contact whose
/// payment is saved is held then.
#[tokio::test(flavor = "multi_thread")]
async fn should_hold_only_the_contact_of_a_saved_payment_once_a_busy_store_is_free() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (sender, _chain) = started_with_a_saved_payment(&bob, true).await;
    let busy = sender.coordinator.store().read().await;
    let restoring = sender
        .wallet
        .restore_private_payments_or_defer(&sender.coordinator)
        .await
        .expect("waits for the store");
    assert!(sender.wallet.private_payments_held().await);
    assert!(!sender.holds(&bob).await);
    drop(busy);
    restoring.await.expect("ran");
    assert!(!sender.wallet.private_payments_held().await);
    assert!(sender.holds(&bob).await);
}

/// A first request is paid for and not read back, or no node answered for it. Asking again is refused,
/// and leaves what the wallet says of the two as it was: that something is unsettled.
#[tokio::test(start_paused = true)]
async fn should_still_say_that_a_first_request_is_unsettled_after_a_retry_was_refused() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for settled in [true, false] {
        let sender = Sender::new().await;
        let chain = Chain::new(&[&sender.alice, &bob]);
        if settled {
            const SETTLED_AT: u64 = COUNTS_PROVED_AT + 1;
            sender.send_unseen(&chain, &bob, First, SETTLED_AT).await;
        } else {
            let lost = SlowPayment::new(false).to(&bob);
            lost.let_go.add_permits(1);
            sender
                .send(&chain, &bob, First, |targets, started| {
                    lost.pay(&sender, &chain, targets, started)
                })
                .await
                .expect_err("no answer");
        }
        let unsettled = LatestContactRequests {
            sent: LatestContactRequest::None,
            received: LatestContactRequest::None,
            rotation: RotationReadiness::EarlierUnsettled,
        };
        assert_eq!(sender.latest_with(&bob).await, unsettled);
        for intent in [First, Rotation, First] {
            let refused = sender
                .send(&chain, &bob, intent, nothing_paid)
                .await
                .expect_err("unsettled");
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert!(sender.holds(&bob).await, "{settled} {intent:?}");
            let latest = sender.latest_with(&bob).await;
            assert_eq!(latest, unsettled, "{settled} {intent:?}");
            sender.sync(&chain).await;
            let latest = sender.latest_with(&bob).await;
            assert_eq!(latest, unsettled, "{settled} {intent:?}");
        }
    }
}

/// A rotation a call returned with is never noted again: not by the first read after a start, which
/// reads every request anew, and not by binding the wallet to its shielded store again.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_note_a_rotation_again_that_a_call_returned_with() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    sender.send_landing(&chain, &bob, Rotation).await;
    let mut sender = sender;
    for nth in 2..4 {
        assert_eq!(sender.untold_rotations(), Vec::<u32>::new());
        sender = sender.restarted(&[&bob]).await;
        sender.sync(&chain).await;
        assert_eq!(sender.requests_written().await as u32, nth, "read anew");
        bind_identity_account(&sender.wallet, &SEED, &sender.coordinator, 0).await;
        sender.sync(&chain).await;
        assert_eq!(sender.untold_rotations(), Vec::<u32>::new());
        let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
        assert_eq!(next.account_reference, sender.reference(&bob, nth));
    }
}

/// The note is of one request, not of the two identities. The second rotation in a row, which nobody
/// was told of, answers the next one, also after a call that comes late says that it told of the first.
/// Another contact's rotation, and the same contact's from another identity of the wallet, are paid
/// for.
#[tokio::test(flavor = "multi_thread")]
async fn should_answer_only_with_the_very_rotation_nobody_was_told_of() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    sender.send_landing(&chain, &bob, First).await;
    sender.send_landing(&chain, &carol, First).await;
    let (told_of, _) = sender.send_landing(&chain, &bob, Rotation).await;
    let mut alice = sender.ended_while_it_rotates(&chain, &bob).await;
    alice.sync(&chain).await;
    let (to_bob, to_carol) = (alice.reference(&bob, 2), alice.reference(&carol, 1));
    assert_eq!(alice.untold_rotations(), [to_bob]);

    let store = alice.coordinator.store();
    let identity = alice.wallet.identity();
    identity
        .note_contact_request_answered(store, &told_of)
        .await;
    assert_eq!(alice.untold_rotations(), [to_bob]);

    chain.knows(&carol).await;
    let (rotated, _) = alice.send_landing(&chain, &carol, Rotation).await;
    assert_eq!(rotated.account_reference, to_carol);

    let dora = Party::new(0xD0, &[(5, 0x4A)]);
    chain.knows(&dora).await;
    let dora = alice.other_identity(dora).await;
    dora.send_landing(&chain, &bob, First).await;
    let (rotated, _) = dora.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(rotated.account_reference, dora.reference(&bob, 1));

    assert_eq!(alice.untold_rotations(), [to_bob]);
    alice.is_answered_with(&chain, &bob, 2).await;
    let (next, _) = alice.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, alice.reference(&bob, 3));
}

/// Whether anyone was told of the latest request is read from the shielded store. A call waits for one
/// that a scan holds, and does not ask whether the wallet is bound to it. One that cannot be read
/// refuses the call, with nothing sent: it neither pays nor says that the request is sent already.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_rotation_while_it_cannot_be_read_whether_anyone_was_told() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let sender = sender.ended_while_it_rotates(&chain, &bob).await;
    sender.sync(&chain).await;

    sender.on_shielded_file("ALTER TABLE shielded_untold_rotations RENAME TO unreadable");
    let refused = sender
        .send(&chain, &bob, Rotation, nothing_paid)
        .await
        .expect_err("not known");
    assert!(
        matches!(refused, PlatformWalletError::RefusedBeforeDispatch { ref source } if matches!(**source, PlatformWalletError::ShieldedStoreError(_))),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!refused.is_retryable());
    sender.on_shielded_file("ALTER TABLE unreadable RENAME TO shielded_untold_rotations");

    // Not bound: the store asked is the one that would pay
    let persister = sender.wallet.persister();
    let other = Sender::new().await;
    let gone = Arc::clone(other.coordinator.store());
    persister.attach_shielded_store(&gone);
    assert!(other.manager.shutdown().await.all_clean());
    drop((gone, other));
    assert!(persister.shielded_store().is_none());

    let scan = sender.coordinator.store().write().await;
    let mut call = Box::pin(sender.send(&chain, &bob, Rotation, nothing_paid));
    assert_waits(&mut call, "the store is held").await;
    drop(scan);
    let answer = call.await.expect("answered");
    assert!(
        matches!(&answer, KeyExchangeRequestOutcome::AlreadySent(sent)
            if sent.account_reference == sender.reference(&bob, 1)),
        "{answer:?}"
    );
}

/// A rotation that landed and cannot be noted is not tracked, and is open: that keeps every call from
/// paying, in the same run of the app and after a start, which counts nothing as read.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_nothing_after_a_start_while_a_rotation_cannot_be_noted() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let mut sender = sender.ended_while_it_rotates(&chain, &bob).await;
    sender.on_shielded_file(REFUSE_NOTES);
    for _ in 0..2 {
        for intent in [First, Rotation] {
            let refused = sender
                .send(&chain, &bob, intent, nothing_paid)
                .await
                .expect_err("not noted");
            assert!(
                matches!(refused, PlatformWalletError::RefusedBeforeDispatch { ref source } if matches!(**source, PlatformWalletError::Persistence(_))),
                "{refused:?}"
            );
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert_eq!(
                sender.latest_with(&bob).await.rotation,
                RotationReadiness::NotReadYet
            );
        }
        let tracked = sender.outgoing(&bob).await.expect("the first");
        assert_eq!(tracked.account_reference, sender.reference(&bob, 0));
        sender = sender.restarted(&[&bob]).await;
    }
    sender.on_shielded_file("DROP TRIGGER refuse_notes");
    sender.is_answered_with(&chain, &bob, 1).await;
}

const REFUSE_NOTES: &str =
    "CREATE TRIGGER refuse_notes BEFORE INSERT ON shielded_untold_rotations \
     BEGIN SELECT RAISE(FAIL, 'injected'); END";

/// The app is ended while a rotation is paid for, started again to read the contact requests, which
/// find it, and ended once more. The user has still not been told of it: the next one they ask for
/// is answered with it, and nothing is paid. The one after that is paid for, once.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_once_for_a_rotation_read_in_a_start_that_ended_before_it_was_asked_for() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    for restarts in [1, 3] {
        let sender = Sender::new().await;
        let chain = Chain::new(&[&sender.alice, &bob, &carol]);
        sender.send_landing(&chain, &bob, First).await;
        sender.send_landing(&chain, &carol, First).await;
        let mut sender = sender.ended_while_it_rotates(&chain, &bob).await;
        let landed = chain.payments();
        for _ in 0..restarts {
            sender.sync(&chain).await;
            sender = sender.restarted(&[&bob, &carol]).await;
        }

        sender.is_answered_with(&chain, &bob, 1).await;
        assert_eq!(chain.payments(), landed, "{restarts}");
        let (to_carol, _) = sender.send_landing(&chain, &carol, Rotation).await;
        assert_eq!(to_carol.account_reference, sender.reference(&carol, 1));
        let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
        assert_eq!(next.account_reference, sender.reference(&bob, 2));
        assert_eq!(chain.payments(), landed + 2, "{restarts}");
    }
}

/// A rotation whose call was answered with "sent" is over: the next one is paid for at once, also
/// after a read, and where another read had found the request before the call that paid did.
#[tokio::test]
async fn should_pay_for_the_rotation_after_one_that_was_answered() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let outcome = sender
        .send(&chain, &bob, Rotation, |targets, started| {
            let (chain, sender) = (&chain, &sender);
            async move {
                started.mark();
                let settled_at = chain.append(targets).await;
                sender.sync(chain).await;
                Ok(settled_at)
            }
        })
        .await
        .expect("sent");
    assert_eq!(sent(outcome).account_reference, sender.reference(&bob, 1));
    for nth in 2..4 {
        sender.sync(&chain).await;
        let (rotated, _) = sender.send_landing(&chain, &bob, Rotation).await;
        assert_eq!(rotated.account_reference, sender.reference(&bob, nth));
    }
}

/// Another device of the same phrase rotated, and this one read it before the user asked here: they
/// are told that one is sent, once, and pay for a new one by asking again. While another call for
/// the contact runs, a rotation is refused before any of that.
#[tokio::test]
async fn should_answer_once_with_the_rotation_of_another_device() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let other_device = Sender::new().await;
    other_device.sync(&chain).await;
    other_device.send_landing(&chain, &bob, Rotation).await;
    sender.sync(&chain).await;

    let running = sender.to(&bob, First).await.expect("admitted");
    let refused = sender
        .send(&chain, &bob, Rotation, nothing_paid)
        .await
        .expect_err("another call runs");
    assert!(
        matches!(refused, PlatformWalletError::PrivateContactRequestPending(id) if id == bob.id),
        "{refused:?}"
    );
    drop(running);

    sender.is_answered_with(&chain, &bob, 1).await;
    let (next, _) = sender.send_landing(&chain, &bob, Rotation).await;
    assert_eq!(next.account_reference, sender.reference(&bob, 2));
}

/// Makes `call` for a request to `contact` while the wallet pays for one to `other`, so that it
/// waits for its turn, and lets it go on once `meanwhile` is done. Its answer: it paid for nothing.
async fn answer_after_a_wait(
    call: Call,
    sender: &Sender,
    chain: &Chain,
    contact: &Party,
    received: &ContactRequest,
    other: &Party,
    meanwhile: impl Future<Output = ()>,
) -> Answer {
    chain.knows(other).await;
    let to_other = SlowPayment::new(true);
    let mut first = Box::pin(sender.send(chain, other, First, |targets, started| {
        to_other.pay(sender, chain, targets, started)
    }));
    run_into_stall(&mut first, &to_other.started).await;
    let payment = SlowPayment::new(true);
    // Enough for the call, had it paid
    payment.let_go.add_permits(1);
    let mut waiting = Box::pin(call.make(sender, chain, contact, received, &payment));
    assert_waits(&mut waiting, "sends of one wallet take turns").await;

    meanwhile.await;
    to_other.let_go.add_permits(1);
    let (first, answer) = tokio::join!(first, waiting);

    sent(first.expect("sent"));
    assert_eq!(payment.paid.load(Ordering::SeqCst), 0, "{answer:?}");
    assert!(!sender.holds(contact).await);
    answer
}

/// A request of an older type to the contact is sent and confirmed while `call` waits for its turn:
/// it is the one asked for, so the call is answered with it.
async fn assert_adopts_an_older_request_sent_while_it_waited(call: Call) {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (sender, chain, received) = call.wallet_for(&xavier).await;
    let meanwhile = sender.track_older_request_to(&xavier);

    let answer =
        answer_after_a_wait(call, &sender, &chain, &xavier, &received, &bob, meanwhile).await;

    let (request, paid) = answer.expect("answered with the older one");
    assert!(!paid);
    assert!(!request.came_through_key_exchange());
    assert_eq!(sender.outgoing(&xavier).await, Some(request));
    assert_eq!(chain.payments(), 1, "the request to Bob");
}

#[tokio::test]
async fn should_adopt_an_older_reply_sent_while_the_accept_waited_for_its_turn() {
    assert_adopts_an_older_request_sent_while_it_waited(Call::Accept).await;
}

#[tokio::test]
async fn should_adopt_an_older_request_sent_while_a_first_one_waited_for_its_turn() {
    assert_adopts_an_older_request_sent_while_it_waited(Call::SendFirst).await;
}

/// A rotation is the same wish as the one before it that the wallet had not read back when the user
/// asked, also where another sync reads that one while the call waits for its turn.
#[tokio::test]
async fn should_adopt_a_rotation_read_back_while_the_same_one_waited_for_its_turn() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let call = Call::Rotate;
    let (sender, chain, received) = call.wallet_for(&xavier).await;
    let landing = may_still_land(call, &sender, &chain, &xavier, &received).await;
    let meanwhile = async {
        chain.append(landing).await;
        sender.sync(&chain).await;
    };

    let answer =
        answer_after_a_wait(call, &sender, &chain, &xavier, &received, &bob, meanwhile).await;

    let (request, paid) = answer.expect("answered with the one that landed");
    assert!(!paid);
    assert_eq!(request.account_reference, sender.reference(&xavier, 1));
}

/// The user dismisses the contact's request while its accept waits for its turn: there is nothing
/// left to reply to, and nothing is paid.
#[tokio::test]
async fn should_not_reply_to_a_request_dismissed_while_the_accept_waited_for_its_turn() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let call = Call::Accept;
    let (sender, chain, received) = call.wallet_for(&xavier).await;
    let identity = sender.wallet.identity();
    let meanwhile = async {
        identity
            .dashpay()
            .ignore_contact_sender(&sender.alice.id, &xavier.id)
            .await
            .expect("dismissed");
    };

    let answer =
        answer_after_a_wait(call, &sender, &chain, &xavier, &received, &bob, meanwhile).await;

    let refused = answer.expect_err("nothing to reply to");
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        matches!(&refused, PlatformWalletError::ContactRequestNotFound(id) if *id == xavier.id),
        "{refused:?}"
    );
}

/// A read of the wallet's own, in the background, whose signer is locked: it keeps the requests it
/// opens and cannot tell that the wallet sent them.
async fn read_with_a_locked_signer(sender: &Sender, chain: &Chain) {
    let locked = WriterCrypto::of(&[&sender.alice]);
    let key = sender.crypto.reader.store().key;
    {
        let mut store = locked.reader.store();
        store.key = key;
        store.withholds_request_keys = true;
    }
    let error = sender
        .wallet
        .identity()
        .sync_private_contact_requests_v2_from(&chain.requests, &chain.exchanges, &locked)
        .await
        .expect_err("the signer gives no keys");
    assert!(
        matches!(error, PlatformWalletError::WalletLocked),
        "{error:?}"
    );
}

/// The payment of `call` may still land when the user makes the same call again. The request lands
/// once that call has read the store, and a read with a locked signer keeps it before the call
/// decides. The call does not take the contact for one with no such request: it pays for nothing,
/// and the next one is answered with the request that landed.
async fn assert_one_payment_after_one_read_with_a_locked_signer(call: Call) {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (sender, chain, received) = call.wallet_for(&xavier).await;
    // A read asks the signer for the keys once the identity has sent something
    chain.knows(&bob).await;
    sender.send_landing(&chain, &bob, First).await;
    let (landed_before, written_before) = (chain.payments(), sender.requests_written().await);
    let landing = may_still_land(call, &sender, &chain, &xavier, &received).await;
    let payment = SlowPayment::new(true);
    // Enough for both calls, had each paid
    payment.let_go.add_permits(2);

    let keys = &sender.crypto.keys_stall;
    let mut again = Box::pin(call.make(&sender, &chain, &xavier, &received, &payment));
    // The first time the call asks for them itself, before it reads
    keys.arm();
    run_into_stall(&mut again, &keys.entered).await;
    // The second time the read does, once it has its pages
    keys.arm();
    keys.let_go.notify_one();
    run_into_stall(&mut again, &keys.entered).await;
    chain.append(landing).await;
    let mut background = Box::pin(read_with_a_locked_signer(&sender, &chain));
    assert_waits(&mut background, "one read runs at a time").await;
    keys.let_go.notify_one();
    let (answer, ()) = tokio::join!(again, background);
    assert_paid_nothing(&answer);

    let answer = call
        .make(&sender, &chain, &xavier, &received, &payment)
        .await;
    let (request, paid) = answer.expect("answered with the one that landed");
    assert!(!paid);
    assert_eq!(payment.paid.load(Ordering::SeqCst), 0);
    assert_eq!(sender.outgoing(&xavier).await, Some(request));
    assert_eq!(chain.payments() - landed_before, 1);
    assert_eq!(sender.requests_written().await - written_before, 1);
    assert!(!sender.holds(&xavier).await);
}

#[tokio::test]
async fn should_not_send_again_after_a_locked_signer_read_the_first_request() {
    assert_one_payment_after_one_read_with_a_locked_signer(Call::SendFirst).await;
}

#[tokio::test]
async fn should_not_accept_again_after_a_locked_signer_read_the_reply() {
    assert_one_payment_after_one_read_with_a_locked_signer(Call::Accept).await;
}

#[tokio::test]
async fn should_not_rotate_again_after_a_locked_signer_read_the_rotation() {
    assert_one_payment_after_one_read_with_a_locked_signer(Call::Rotate).await;
}

/// The moment itself: the wallet keeps a request it sent and does not track it. Neither the first
/// look nor the claim lets a call pay then, and nothing is held.
#[tokio::test]
async fn should_not_pay_while_a_request_the_wallet_keeps_is_not_tracked() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    for (call, intent) in [(Call::SendFirst, First), (Call::Rotate, Rotation)] {
        let (sender, chain, received) = call.wallet_for(&xavier).await;
        let landing = may_still_land(call, &sender, &chain, &xavier, &received).await;
        let entries = vec![(landing[0].bucket, landing[0].entries[0].to_vec())];
        let identity = sender.wallet.identity();
        let (alice, xavier_id) = (&sender.alice.id, &xavier.id);
        let asked_for = identity
            .request_asked_for(sender.coordinator.store(), alice, xavier_id, intent)
            .await
            .expect("noted");
        let evidence = RequestEvidence {
            asked_for: &asked_for,
            saved: &entries,
            settled_at_height: 0,
        };
        let tracked = sender.outgoing(&xavier).await;
        chain.append(landing).await;
        read_with_a_locked_signer(&sender, &chain).await;
        let held = sender.holds(&xavier).await;
        assert_eq!(sender.outgoing(&xavier).await, tracked, "not tracked yet");

        let looked = identity
            .judge_key_exchange_request(alice, xavier_id, &evidence)
            .await;
        let started = PaymentStarted::default();
        let claimed = identity
            .claim_key_exchange_request(alice, xavier_id, &evidence, [7; 32], &started)
            .await;
        for refused in [looked.err(), claimed.err()] {
            let refused = refused.expect("read again first");
            assert!(
                matches!(refused, PlatformWalletError::KeyExchangeScanBehind { .. }),
                "{intent:?}: {refused:?}"
            );
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        }
        assert_eq!(sender.holds(&xavier).await, held, "nothing new is held");

        sender.sync(&chain).await;
        let looked = identity
            .judge_key_exchange_request(alice, xavier_id, &evidence)
            .await
            .expect("judged");
        assert!(
            matches!(looked, KeyExchangeRequestVerdict::AlreadySent(sent)
                if Some(&sent) == sender.outgoing(&xavier).await.as_ref())
        );
    }
}

/// A call waits after its first look too: for the shielded store, for the network and for the signer,
/// which derives the addresses the request gives and signs the exchange. A request to the contact that the wallet tracks by the time they answer is the one asked for: what
/// decides whether the call pays is judged after everything it waited for.
#[tokio::test]
async fn should_judge_a_call_after_the_store_the_network_and_the_signer_answered() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for waits_for in ["the store", "the addresses", "the network", "the signature"] {
        let sender = Sender::new().await;
        let chain = Chain::new(&[&sender.alice, &bob]);
        let writes = sender.writes_to(&chain, &bob);
        let stall = match waits_for {
            "the network" => &writes.recipient_stall,
            "the addresses" => &sender.crypto.roots_stall,
            "the signature" => &sender.crypto.signature_stall,
            // Asked for right before the first look, and the balance is read right after it
            _ => &sender.crypto.keys_stall,
        };
        stall.arm();
        let mut sending =
            Box::pin(sender.send_judging_by(&chain, &writes, &bob, First, nothing_paid));
        run_into_stall(&mut sending, &stall.entered).await;
        let store = sender.coordinator.store();
        let store = match waits_for {
            "the store" => Some(store.write().await),
            _ => None,
        };
        if store.is_some() {
            stall.let_go.notify_one();
            assert_waits(&mut sending, "the store is in use").await;
        }

        sender.track_older_request_to(&bob).await;
        stall.let_go.notify_one();
        drop(store);

        let answer = sending.await.expect(waits_for);
        assert!(
            matches!(&answer, KeyExchangeRequestOutcome::AlreadySent(sent)
                if !sent.came_through_key_exchange()),
            "{waits_for}: {answer:?}"
        );
        assert_eq!(sender.crypto.signatures(), 1, "it was past its first look");
        assert!(!sender.holds(&bob).await);
        assert_eq!(chain.payments(), 0);
    }
}

/// The user dismisses the contact's request while the signer makes the reply.
#[tokio::test]
async fn should_not_reply_to_a_request_dismissed_while_the_signer_was_asked() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (sender, chain, received) = Call::Accept.wallet_for(&xavier).await;
    let keys = &sender.crypto.keys_stall;
    keys.arm();
    let mut accepting = Box::pin(sender.accept(&chain, &xavier, &received, nothing_paid));
    run_into_stall(&mut accepting, &keys.entered).await;

    let identity = sender.wallet.identity();
    identity
        .dashpay()
        .ignore_contact_sender(&sender.alice.id, &xavier.id)
        .await
        .expect("dismissed");
    keys.let_go.notify_one();

    let refused = accepting.await.expect_err("nothing to reply to");
    assert!(
        matches!(&refused, PlatformWalletError::ContactRequestNotFound(id) if *id == xavier.id),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
}

/// A rotation while the first request may still land is refused as pending, which tells the user to
/// wait. That there is no request to follow would tell them to send a first one.
#[tokio::test]
async fn should_call_a_rotation_pending_while_the_first_request_may_still_land() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    for first in [Call::SendFirst, Call::Accept] {
        let (sender, chain, received) = first.wallet_for(&xavier).await;
        may_still_land(first, &sender, &chain, &xavier, &received).await;

        let refused = sender
            .send(&chain, &xavier, Rotation, nothing_paid)
            .await
            .expect_err("nothing to rotate yet");

        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert!(
            matches!(
                &refused,
                PlatformWalletError::PrivateContactRequestPending(id) if *id == xavier.id
            ),
            "after {first:?}: {refused:?}"
        );
    }
}

/// `one` and `other` send their first request to the same contact from two tasks that start
/// together. These are two requests, from two identities: each is paid for, once, and each sender
/// tracks its own.
async fn assert_each_pays_when_sending_at_once(one: Sender, other: Sender) {
    let bob = Arc::new(Party::new(0xB0, &[(5, 0x47)]));
    let chain = Arc::new(Chain::new(&[&one.alice, &other.alice, &bob]));
    let together = Arc::new(tokio::sync::Barrier::new(2));
    let tasks = [one, other].map(|sender| {
        let (chain, bob) = (Arc::clone(&chain), Arc::clone(&bob));
        let together = Arc::clone(&together);
        tokio::spawn(async move {
            together.wait().await;
            let (request, _) = sender.send_landing(&chain, &bob, First).await;
            (sender, request)
        })
    });
    for task in tasks {
        let (sender, request) = task.await.expect("ended");
        assert_eq!(
            (request.sender_id, request.account_reference),
            (sender.alice.id, sender.reference(&bob, 0))
        );
        assert_eq!(sender.outgoing(&bob).await, Some(request));
        assert_eq!(sender.requests_written().await, 1);
        assert!(!sender.holds(&bob).await);
    }
    assert_eq!(chain.payments(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_each_of_two_identities_sending_to_one_contact_at_the_same_moment() {
    let mut alice = Sender::new().await;
    let dora = alice.other_identity(Party::new(0xD0, &[(5, 0x4A)])).await;
    assert_each_pays_when_sending_at_once(alice, dora).await;
}

/// The two wallets send from different identities because one identity is never a sender in both: a
/// wallet finds and registers the identities it sends from by the keys its own seed gives, and the
/// manager takes a seed once.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_each_of_two_wallets_sending_to_one_contact_at_the_same_moment() {
    let alice = Sender::new().await;
    let dora = alice.other_wallet(Party::new(0xD0, &[(5, 0x4A)])).await;
    assert_each_pays_when_sending_at_once(alice, dora).await;
}

/// Alice's first request to Bob is being paid for when Dora, another identity of the wallet, rotates
/// hers to him. A wallet's sends take turns, so hers waits, but it is not refused: the hold is on
/// the pair, not on the contact. Where Alice's may still land, that holds back her next one and
/// none of Dora's.
#[tokio::test]
async fn should_not_hold_one_identity_for_the_request_of_another_to_the_same_contact() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for lands in [true, false] {
        let mut alice = Sender::new().await;
        let dora = alice.other_identity(Party::new(0xD0, &[(5, 0x4A)])).await;
        let chain = Chain::new(&[&alice.alice, &dora.alice, &bob]);
        dora.send_landing(&chain, &bob, First).await;
        let slow = SlowPayment::new(lands);
        let mut first = Box::pin(alice.send(&chain, &bob, First, |targets, started| {
            slow.pay(&alice, &chain, targets, started)
        }));
        run_into_stall(&mut first, &slow.started).await;

        let mut rotation = Box::pin(dora.send_landing(&chain, &bob, Rotation));
        assert_waits(&mut rotation, "sends of one wallet take turns").await;
        slow.let_go.add_permits(1);
        let (first, (rotated, _)) = tokio::join!(first, rotation);

        assert_eq!(rotated.account_reference, dora.reference(&bob, 1));
        assert!(!dora.holds(&bob).await);
        assert_eq!(slow.paid.load(Ordering::SeqCst), 1);
        assert_eq!(chain.payments(), 2 + usize::from(lands));
        if lands {
            assert_eq!(
                sent(first.expect("sent")).account_reference,
                alice.reference(&bob, 0)
            );
            continue;
        }
        let unknown = first.expect_err("no answer");
        assert_eq!(unknown.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(alice.holds(&bob).await);
        let refused = alice
            .send(&chain, &bob, First, nothing_paid)
            .await
            .expect_err("hers may still land");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        dora.send_landing(&chain, &bob, Rotation).await;
        assert_eq!(chain.payments(), 3);
    }
}

/// Two wallets of one manager share nothing a send waits for: the second one sends, and rotates, to
/// the same contact while the payment of the first is open, and whether that one lands or not.
#[tokio::test]
async fn should_not_hold_one_wallet_for_the_request_of_another_to_the_same_contact() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for lands in [true, false] {
        let alice = Sender::new().await;
        let dora = alice.other_wallet(Party::new(0xD0, &[(5, 0x4A)])).await;
        let chain = Chain::new(&[&alice.alice, &dora.alice, &bob]);
        let slow = SlowPayment::new(lands);
        let mut first = Box::pin(alice.send(&chain, &bob, First, |targets, started| {
            slow.pay(&alice, &chain, targets, started)
        }));
        run_into_stall(&mut first, &slow.started).await;

        for (nth, intent) in [(0, First), (1, Rotation)] {
            let sending = dora.send_landing(&chain, &bob, intent);
            let (request, _) = timeout(Duration::from_secs(30), sending)
                .await
                .expect("does not wait for the other wallet");
            assert_eq!(request.account_reference, dora.reference(&bob, nth));
        }
        assert_eq!(chain.payments(), 2);

        slow.let_go.add_permits(1);
        let first = first.await;
        assert_eq!(first.is_ok(), lands, "{first:?}");
        assert_eq!(slow.paid.load(Ordering::SeqCst), 1);
        assert_eq!(chain.payments(), 2 + usize::from(lands));
        assert_eq!(alice.holds(&bob).await, !lands);
        assert!(!dora.holds(&bob).await);
    }
}

/// A rotation is paid for every time once the request before it was confirmed and read back, also
/// right after one that was refused or whose call was dropped before it paid.
#[tokio::test]
async fn should_pay_for_a_rotation_after_the_request_before_it_was_read_back() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let mut references = Vec::new();
    for intent in [First, Rotation, Rotation] {
        let (sent, paid) = sender.send_landing(&chain, &bob, intent).await;
        assert!(!paid.is_empty());
        assert_eq!(sender.outgoing(&bob).await.as_ref(), Some(&sent));
        references.push(sent.account_reference);

        sender
            .send(&chain, &bob, Rotation, |_, _| async {
                Err(PlatformWalletError::ShieldedNotBound)
            })
            .await
            .expect_err("refused before it paid");
        let mut dropped = Box::pin(sender.send(&chain, &bob, Rotation, |_, _| async {
            std::future::pending().await
        }));
        assert_waits(&mut dropped, "its payment never starts").await;
    }
    let expected: Vec<u32> = (0..3).map(|nth| sender.reference(&bob, nth)).collect();
    assert_eq!(references, expected);
}

/// What a host is told before it asks for anything: which request went each way last, and whether
/// another one can follow. The last says no exactly while the send refuses.
#[tokio::test(start_paused = true)]
async fn should_tell_how_the_latest_requests_went_and_whether_one_can_follow() {
    use LatestContactRequest::{OlderType, ThroughKeyExchange};
    use RotationReadiness::{EarlierUnsettled, NotReadYet, NothingToFollow, Possible};

    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let sender = Sender::new().await;
    let chain = Chain::new(&[&sender.alice, &bob, &carol]);
    let exchange = bob.write_to(&sender.alice, 5, 1);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let mut theirs = request(1);
    theirs.shielded_address = Some(sender_address());
    chain.requests.0.lock().await.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        seal_request(&exchange, &bob.id, 0, &theirs),
    );
    let told = |sent, received, rotation| LatestContactRequests {
        sent,
        received,
        rotation,
    };
    let none = LatestContactRequest::None;
    assert_eq!(sender.latest_with(&bob).await, told(none, none, NotReadYet));
    sender.sync(&chain).await;
    assert_eq!(
        sender.latest_with(&bob).await,
        told(none, ThroughKeyExchange, NothingToFollow)
    );
    sender.track_older_request_to(&carol).await;
    assert_eq!(
        sender.latest_with(&carol).await,
        told(OlderType, none, NothingToFollow)
    );

    // While a payment runs
    let slow = SlowPayment::new(true);
    let mut first = Box::pin(sender.send(&chain, &bob, First, |targets, started| {
        slow.pay(&sender, &chain, targets, started)
    }));
    run_into_stall(&mut first, &slow.started).await;
    assert_eq!(
        sender.latest_with(&bob).await,
        told(none, ThroughKeyExchange, EarlierUnsettled)
    );
    slow.let_go.add_permits(1);
    first.await.expect("sent");
    let possible = told(ThroughKeyExchange, ThroughKeyExchange, Possible);
    assert_eq!(sender.latest_with(&bob).await, possible);

    // One whose outcome is not known, until it can never execute: the hold it left stands in the way
    // of none, as the send itself finds
    let lost = SlowPayment::new(false).to(&bob);
    lost.let_go.add_permits(1);
    sender
        .send(&chain, &bob, Rotation, |targets, started| {
            lost.pay(&sender, &chain, targets, started)
        })
        .await
        .expect_err("no answer");
    let unsettled = told(ThroughKeyExchange, ThroughKeyExchange, EarlierUnsettled);
    assert_eq!(sender.latest_with(&bob).await, unsettled);
    drop_unexecuted_spend(&sender.coordinator, &sender.wallet).await;
    assert!(sender.holds(&bob).await);
    assert_eq!(sender.latest_with(&bob).await, possible);

    // One that settled past what is read, and is not read yet
    const SETTLED_AT: u64 = COUNTS_PROVED_AT + 1;
    let (_, withheld) = sender.send_unseen(&chain, &bob, Rotation, SETTLED_AT).await;
    assert_eq!(sender.latest_with(&bob).await, unsettled);
    chain.append(withheld).await;
    chain.is_proved_at(SETTLED_AT).await;
    sender.sync(&chain).await;
    assert!(!sender.holds(&bob).await);
    assert_eq!(sender.latest_with(&bob).await, possible);

    // One of an older type that may be unresolved, while the payments that say so are not restored.
    // Asking tries that again: twice in vain, then with what restores them
    let persister = sender.wallet.persister();
    let hold = || async {
        let handle = sender.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&sender.alice.id)
            .unwrap()
            .hold_for_retained_private_payment_marker();
    };
    persister.set_private_payment_restore_retry(Arc::new(|_| Box::pin(async {})));
    hold().await;
    for _ in 0..2 {
        assert_eq!(sender.latest_with(&bob).await, unsettled);
    }
    let restored = sender
        .wallet
        .restore_private_contact_payments(&sender.coordinator)
        .await;
    assert_eq!(restored.expect("nothing to restore"), []);
    hold().await;
    assert_eq!(sender.latest_with(&bob).await, possible);

    // One of the older private type whose payment is proved never to land: asking drops the hold
    {
        let handle = sender.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        let alice = info
            .identity_manager
            .managed_identity_mut(&sender.alice.id)
            .unwrap();
        let attempt = alice.reserve_private_reply(bob.id).expect("free");
        alice.note_private_reply_commitment(bob.id, attempt, [0x3C; 32]);
    }
    assert_eq!(sender.latest_with(&bob).await, unsettled);
    persister.note_discharged_private_entries([[0x3C; 32]]);
    assert_eq!(sender.latest_with(&bob).await, possible);

    let unmanaged = sender
        .wallet
        .latest_contact_requests(&bob.id, &carol.id)
        .await
        .expect_err("not the wallet's");
    assert!(
        matches!(unmanaged, PlatformWalletError::IdentityNotFound(id) if id == bob.id),
        "{unmanaged:?}"
    );
}

/// Another device rotated, and a read keeps that request without tracking it, as its signer is locked.
/// Whether another one can follow is not known then. Tracked, it is what the next one asked for gets.
#[tokio::test]
async fn should_not_say_that_a_request_can_follow_while_one_is_not_tracked() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    sender.send_landing(&chain, &bob, First).await;
    let other_device = Sender::new().await;
    other_device.sync(&chain).await;
    other_device.send_landing(&chain, &bob, Rotation).await;

    read_with_a_locked_signer(&sender, &chain).await;
    let rotation = sender.latest_with(&bob).await.rotation;
    assert_eq!(rotation, RotationReadiness::NotReadYet);
    sender.sync(&chain).await;
    let rotation = sender.latest_with(&bob).await.rotation;
    assert_eq!(rotation, RotationReadiness::Possible);
    sender.is_answered_with(&chain, &bob, 1).await;
}

/// The identity whose request a saved spend pays for is loaded only after the wallet was bound. Its
/// contact requests wait then until the payments are restored, which holds the contact.
#[tokio::test]
async fn should_hold_the_contact_of_an_identity_loaded_after_its_saved_spend() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let dora = Party::new(0xD0, &[(5, 0x4A)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let (_, paid) = sender.send_landing(&chain, &bob, First).await;
    let pair = Some((dora.id, bob.id));
    save_spend(&sender.coordinator, &sender.wallet, paid, pair).await;
    let restore = || async {
        sender
            .wallet
            .restore_private_contact_payments(&sender.coordinator)
            .await
            .expect("restored");
    };
    restore().await;

    let handle = sender.wallet.identity();
    {
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .add_identity(
                dora.identity(),
                1,
                sender.wallet.wallet_id(),
                &handle.persister,
            )
            .unwrap();
    }
    let doras = || async {
        let info = handle.core.ledger().read().await.unwrap();
        let dashpay = info
            .identity_manager
            .managed_identity(&dora.id)
            .unwrap()
            .dashpay();
        (
            dashpay.private_payments_unrestored(),
            dashpay.key_exchange_request_pending(&bob.id),
        )
    };
    assert_eq!(doras().await, (true, false));
    restore().await;
    assert_eq!(doras().await, (false, true));
}

/// Nodes of different heights: each kind of read is answered from the block given, with the entries up
/// to it.
struct NodesAt<'a> {
    chain: &'a Chain,
    writes: LiveWrites<'a>,
    /// The counts, identities and switch of a read.
    counts: u64,
    /// The pages of the exchanges.
    exchange_pages: u64,
    /// The counts the send proves itself.
    send_counts: u64,
    /// The pages of the requests.
    request_pages: u64,
    /// How many pages of the exchanges showed an entry past the counts.
    past_the_counts: AtomicUsize,
}

impl NodesAt<'_> {
    fn sources(&self) -> ContactRequestSources<'_> {
        ContactRequestSources {
            exchanges: self,
            identities: self,
            requests: self,
        }
    }

    async fn counts_at(&self, height: u64) -> [u64; platform_encryption::KEY_EXCHANGE_BUCKETS] {
        let source = self.chain.exchanges.0.lock().await;
        let mut counts = [0; platform_encryption::KEY_EXCHANGE_BUCKETS];
        for (bucket, entries) in &source.buckets {
            let there = entries.iter().filter(|entry| entry.block_height <= height);
            counts[usize::from(*bucket)] = there.count() as u64;
        }
        counts
    }
}

#[async_trait::async_trait]
impl KeyExchangeSource for NodesAt<'_> {
    async fn counts(&self) -> Result<KeyExchangeCounts, PlatformWalletError> {
        Ok(KeyExchangeCounts {
            counts: self.counts_at(self.counts).await,
            proved_at_height: self.counts,
            proved_at_time_ms: APPENDED_AT,
        })
    }

    async fn page(&self, bucket: u8, start: u64) -> Result<KeyExchangePage, PlatformWalletError> {
        let mut page = self.chain.exchanges.page(bucket, start).await?;
        page.entries
            .retain(|entry| entry.block_height <= self.exchange_pages);
        if page
            .entries
            .iter()
            .any(|entry| entry.block_height > self.counts)
        {
            self.past_the_counts.fetch_add(1, Ordering::SeqCst);
        }
        Ok(page)
    }

    async fn identity(&self, id: Identifier) -> Result<ProvedIdentity, PlatformWalletError> {
        let mut proved = self.chain.exchanges.identity(id).await?;
        proved.proved_at_height = self.counts;
        Ok(proved)
    }

    async fn identity_keys(
        &self,
        id: Identifier,
        key_ids: &BTreeSet<KeyID>,
    ) -> Result<ProvedKeys, PlatformWalletError> {
        let source = self.chain.exchanges.0.lock().await;
        *source.proved_at_height.lock().unwrap() = self.counts;
        source.identity_keys(id, key_ids).await
    }

    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
        let source = self.chain.exchanges.0.lock().await;
        *source.cut_off_proved_at.lock().unwrap() = self.counts;
        source.signing_cut_off().await
    }
}

#[async_trait::async_trait]
impl KeyExchangeWriteSource for NodesAt<'_> {
    async fn signing_key(
        &self,
        id: Identifier,
        key_id: KeyID,
    ) -> Result<(Option<IdentityPublicKey>, KeyExchangeProvedAt), PlatformWalletError> {
        self.writes.signing_key(id, key_id).await
    }

    async fn initiator(
        &self,
        id: Identifier,
    ) -> Result<(Option<Identity>, BlockTime), PlatformWalletError> {
        self.writes.initiator(id).await
    }

    async fn recipient_key(
        &self,
        id: Identifier,
        at_ms: TimestampMillis,
    ) -> Result<KeyExchangeRecipientKeyRead, PlatformWalletError> {
        self.writes.recipient_key(id, at_ms).await
    }

    async fn bucket_counts(
        &self,
    ) -> Result<
        (
            [u64; platform_encryption::KEY_EXCHANGE_BUCKETS],
            KeyExchangeProvedAt,
        ),
        PlatformWalletError,
    > {
        let proved_at = KeyExchangeProvedAt {
            height: self.send_counts,
            time_ms: crate::util::now_ms(),
        };
        Ok((self.counts_at(self.send_counts).await, proved_at))
    }

    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
        KeyExchangeWriteSource::signing_cut_off(&self.writes).await
    }

    fn latest_proved_height(&self) -> u64 {
        self.writes.latest_proved_height()
    }
}

#[async_trait::async_trait]
impl PrivateContactRequestV2Source for NodesAt<'_> {
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start: u64,
    ) -> Result<(PrivateDocumentEntries, u64), PlatformWalletError> {
        let (mut page, _) = self.chain.requests.page(contract_id, bucket, start).await?;
        let there = |entry: &PrivateDocumentEntry| entry.block_height <= self.request_pages;
        page.entries.retain(there);
        page.total_count = start + page.entries.len() as u64;
        Ok((page, self.request_pages))
    }
}

/// A network on which another device of alice's phrase wrote `bob` a first request, with the exchange
/// for it, in the block `REQUESTED_AT`. Every bucket alice reads has an older entry, so that a read asks
/// for its page.
async fn chain_with_a_request_of_another_device(alice: &Party, bob: &Party) -> Chain {
    let chain = Chain::new(&[alice, bob]);
    for bucket in identity_buckets(alice.row(), alice.column()) {
        chain.exchanges.0.lock().await.append_noise(bucket);
    }
    Sender::new().await.send_landing(&chain, bob, First).await;
    for entries in chain.exchanges.0.lock().await.buckets.values_mut() {
        for entry in entries.iter_mut().skip(1) {
            entry.block_height = REQUESTED_AT;
        }
    }
    chain
}

/// The block before the other device's.
const BEFORE: u64 = REQUESTED_AT - 1;

/// A page shows an exchange that was appended after the counts were proved, and whose identities are
/// not proved at its block yet. The read is complete up to the block of the counts and says no more
/// than that: nothing is covered past it. The next read, whose counts have the exchange, takes it.
#[tokio::test(flavor = "multi_thread")]
async fn should_cover_no_block_past_the_counts_where_a_page_shows_a_later_exchange() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = chain_with_a_request_of_another_device(&sender.alice, &bob).await;
    let identity = sender.wallet.identity();
    let mut nodes = NodesAt {
        chain: &chain,
        writes: sender.writes_to(&chain, &bob),
        counts: BEFORE,
        exchange_pages: REQUESTED_AT,
        send_counts: BEFORE,
        request_pages: BEFORE,
        past_the_counts: AtomicUsize::new(0),
    };
    for (counted_at, exchanges) in [(BEFORE, 0), (REQUESTED_AT, 1)] {
        nodes.counts = counted_at;
        nodes.request_pages = counted_at;
        let read = identity.sync_private_contact_requests_v2_from(&nodes, &nodes, &sender.crypto);
        let report = read.await.expect("read");
        assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
        let info = identity.core.ledger().read().await.unwrap();
        let alice = info.identity_manager.managed_identity(&sender.alice.id);
        let alice = alice.expect("held");
        assert_eq!(alice.key_exchanges().exchanges().len(), exchanges);
        assert_eq!(alice.key_exchanges().exchanges_read_to(), Some(counted_at));
        let read_to = requests_read_with(alice, &bob.id).expect("the contract");
        assert_eq!(read_to, Some(counted_at));
    }
    assert_eq!(nodes.past_the_counts.load(Ordering::SeqCst), 1);
    assert!(sender.outgoing(&bob).await.is_some());
}

/// Another device of the phrase writes a first request, with its exchange, while this one sends one to
/// the same contact, and the nodes asked are up to a block apart. The send pays only where neither the
/// counts it proves itself nor the pages of the requests show anything of it: as if the other device
/// had written a moment later. A page of the exchanges that shows it changes nothing in that. One read
/// later it is found, and nothing is paid.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_beside_another_device_only_where_no_count_or_request_shows_its_own() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    for shown in 0..8_u8 {
        let at = |bit: u8| {
            if shown & bit == 0 {
                BEFORE
            } else {
                REQUESTED_AT
            }
        };
        let sender = Sender::new().await;
        let chain = chain_with_a_request_of_another_device(&sender.alice, &bob).await;
        let mut nodes = NodesAt {
            chain: &chain,
            writes: sender.writes_to(&chain, &bob),
            counts: BEFORE,
            exchange_pages: at(1),
            send_counts: at(2),
            request_pages: at(4),
            past_the_counts: AtomicUsize::new(0),
        };
        let paid = AtomicUsize::new(0);
        let request = sender.to(&bob, First).await.expect("admitted");
        let refused = sender
            .wallet
            .send_contact_request_through(
                &sender.coordinator,
                0,
                sender.identity_account(),
                request,
                &sender.crypto,
                nodes.sources(),
                |_, _| async {
                    paid.fetch_add(1, Ordering::SeqCst);
                    Err(PlatformWalletError::ShieldedNotBound)
                },
            )
            .await
            .expect_err("refused, or its payment is");
        let seen = nodes.past_the_counts.load(Ordering::SeqCst);
        assert_eq!(
            seen > 0,
            nodes.exchange_pages == REQUESTED_AT,
            "{shown:03b}"
        );
        let pays = nodes.send_counts == BEFORE && nodes.request_pages == BEFORE;
        assert_eq!(
            paid.load(Ordering::SeqCst),
            usize::from(pays),
            "{shown:03b}"
        );
        if !pays {
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert!(refused.is_retryable(), "{shown:03b}: {refused:?}");
        }

        nodes.counts = REQUESTED_AT;
        nodes.exchange_pages = REQUESTED_AT;
        nodes.send_counts = REQUESTED_AT;
        nodes.request_pages = REQUESTED_AT;
        let request = sender.to(&bob, First).await.expect("admitted");
        let found = sender.wallet.send_contact_request_through(
            &sender.coordinator,
            0,
            sender.identity_account(),
            request,
            &sender.crypto,
            nodes.sources(),
            nothing_paid,
        );
        assert!(
            matches!(
                found.await.map(|sent| sent.value),
                Ok(KeyExchangeRequestOutcome::AlreadySent(_))
            ),
            "{shown:03b}"
        );
    }
}

/// A request through a key exchange that this call paid for hands back the wait of its payment,
/// whole, under its own step. The same request asked for again is answered without a payment,
/// and its evidence has no step.
#[tokio::test]
async fn should_hand_back_the_wait_of_a_paid_request_and_no_step_for_one_sent_before() {
    let sender = Sender::new().await;
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let chain = Chain::new(&[&sender.alice, &bob]);
    let writes = sender.writes_to(&chain, &bob);
    let step = WriteStep::DashPayKeyExchangeContactRequest;

    let settled_at = AsyncMutex::new(None);
    let request = sender.to(&bob, First).await.expect("admitted");
    let paid = sender
        .send_admitted(&chain, &writes, request, |targets, started| {
            let settled_at = &settled_at;
            let chain = &chain;
            async move {
                started.mark();
                let height = chain.append(targets).await;
                *settled_at.lock().await = Some(height);
                Ok(height)
            }
        })
        .await
        .expect("sent");
    let settled_at = settled_at.into_inner().expect("the payment ran");
    assert!(matches!(paid.value, KeyExchangeRequestOutcome::Sent(_)));
    assert_eq!(
        paid.evidence.wait_of(step),
        Some(&full_wait_in((), metadata(settled_at)))
    );
    assert_eq!(
        paid.evidence,
        WriteEvidence::waited(step, full_wait_in((), metadata(settled_at)))
    );

    let request = sender.to(&bob, First).await.expect("admitted");
    let again = sender
        .send_admitted(&chain, &writes, request, nothing_paid)
        .await
        .expect("already sent");
    assert!(matches!(
        again.value,
        KeyExchangeRequestOutcome::AlreadySent(_)
    ));
    assert_eq!(again.evidence, WriteEvidence::none());
}

/// An accept that pays for its reply hands back the wait of that payment, whole, under the
/// reply's own step, and it stays that: the last step of
/// `PlatformWallet::accept_contact_request_v2`, which names a reply adopted from Platform, leaves
/// a reply this call paid for alone, even when a read of the call returned that very request.
///
/// This is taken up at `accept_sending`, where `accept_contact_request_v2` hands the reply to its
/// payment. The method itself pays from the shielded pool: an Orchard bundle, random at every
/// build, which the mock node cannot be told the bytes of. Its two other outcomes, a reply
/// adopted from this call's read and one the wallet only tracked, are run through the method
/// (`accept_through_a_key_exchange` in the private contact request tests).
#[tokio::test]
async fn should_keep_the_wait_of_a_reply_the_accept_paid_for() {
    let sender = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let chain = chain_with_request_from(&xavier, &sender.alice).await;
    sender.sync(&chain).await;
    let received = sender.received(&xavier).await;
    let reply = sender
        .wallet
        .start_contact_reply(&received)
        .expect("a reply");
    let writes = sender.writes_to(&chain, &xavier);
    let settled_at = AsyncMutex::new(None);

    let accepted = sender
        .wallet
        .accept_sending(&received, reply, &sender.crypto, |reply| async {
            sender
                .send_admitted(&chain, &writes, reply, |targets, started| {
                    let settled_at = &settled_at;
                    let chain = &chain;
                    async move {
                        started.mark();
                        let height = chain.append(targets).await;
                        *settled_at.lock().await = Some(height);
                        Ok(height)
                    }
                })
                .await
        })
        .await
        .expect("accepted");

    let settled_at = settled_at.into_inner().expect("the reply was paid for");
    let step = WriteStep::DashPayKeyExchangeContactRequest;
    let paid = WriteEvidence::waited(step, full_wait_in((), metadata(settled_at)));
    assert_eq!(
        accepted.evidence.wait_of(step),
        Some(&full_wait_in((), metadata(settled_at)))
    );
    assert_eq!(accepted.evidence, paid);

    // A read that returned the reply itself does not turn a paid reply into an adopted one
    let reply_sent = accepted.value.outgoing_request.clone();
    let read = SentRequestsRead::default().and(Some(reply_sent));
    assert_eq!(adopted_if_read(accepted, &read).evidence, paid);
}
