//! The reader of private contact requests through a key exchange over canned pages, with real
//! entries: an exchange written by the SDK and kept by the key exchange sync, and requests
//! sealed under it (`seal_private_contact_request_v2`), opened through the key exchange tests'
//! seed-free crypto provider.

use std::sync::{Arc, Mutex};

use dash_sdk::platform::dashpay::seal_private_contact_request_v2;
use dash_sdk::platform::key_exchange::SealedKeyExchange;
use dash_sdk::platform::private_document_entries::PrivateDocumentEntry;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::version::PlatformVersion;
use platform_encryption::{
    key_exchange_use_key, seal_private_document_exchange_entry, PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD,
};

use super::*;
use crate::changeset::PersistenceErrorKind;
use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
use crate::test_support::RecordingPersister;
use crate::wallet::identity::network::key_exchanges::tests::{
    assert_waits, book_of, pages_kept, reload_identity, remove_identity_hook, run_into_stall,
    wallet_of, without_wraps, PagesInFlight, Party, TestCrypto, TestSource, APPENDED_AT,
    COUNTS_PROVED_AT,
};
use crate::wallet::identity::network::KeyExchangeSyncReport;
use crate::wallet::identity::{KeyExchangeBook, WrappedKeyExchangeSecret};
use crate::wallet::platform_wallet::PlatformWallet;

/// Canned pages of DashPay's `privateContactRequestV2` store.
pub(crate) struct TestRequestSource {
    buckets: BTreeMap<u16, Vec<PrivateDocumentEntry>>,
    pub(crate) page_size: usize,
    pages_read: Mutex<Vec<(u16, u64)>>,
    /// Per bucket, how many entries a node behind holds: it serves every page after the first
    /// of a walk, so a walk past them gets an empty page proving that many.
    behind_after_first: Mutex<BTreeMap<u16, usize>>,
    /// Run once when the page of a bucket from a position is read.
    on_page: Mutex<Option<OnRequestPage>>,
    /// A bucket and a position whose page, read once, never answers: a node that hangs, for a
    /// read to be dropped while it waits.
    stall_page: Mutex<Option<(u16, u64)>>,
    /// Notified when a read reaches `stall_page`.
    stall_entered: tokio::sync::Notify,
    /// A bucket and a position whose page, read once, fails.
    pub(crate) failing_page: Mutex<Option<(u16, u64)>>,
    /// The block every page is proved at, but those of `proved_at_of`.
    pub(crate) proved_at: u64,
    /// Per bucket, the block its pages are proved at.
    proved_at_of: BTreeMap<u16, u64>,
    in_flight: PagesInFlight,
}

/// A bucket and a position, and what runs when the page there is read.
type OnRequestPage = ((u16, u64), Box<dyn FnOnce() + Send>);

impl TestRequestSource {
    pub(crate) fn new() -> Self {
        Self {
            buckets: BTreeMap::new(),
            page_size: 100,
            pages_read: Mutex::new(Vec::new()),
            behind_after_first: Mutex::new(BTreeMap::new()),
            on_page: Mutex::new(None),
            stall_page: Mutex::new(None),
            stall_entered: tokio::sync::Notify::new(),
            failing_page: Mutex::new(None),
            proved_at: COUNTS_PROVED_AT,
            proved_at_of: BTreeMap::new(),
            in_flight: PagesInFlight::default(),
        }
    }

    /// Appends `entry` to `bucket` in the block at `block_height`.
    pub(crate) fn append_at(&mut self, bucket: u16, block_height: u64, entry: Vec<u8>) {
        self.append_in_block(bucket, block_height, APPENDED_AT, entry);
    }

    /// Appends `entry` to `bucket` in the block at `block_height`, made at `block_time_ms`.
    pub(crate) fn append_in_block(
        &mut self,
        bucket: u16,
        block_height: u64,
        block_time_ms: u64,
        entry: Vec<u8>,
    ) {
        let entries = self.buckets.entry(bucket).or_default();
        entries.push(PrivateDocumentEntry {
            position: entries.len() as u64,
            block_height,
            block_time_ms,
            data: entry,
        });
    }

    fn pages_read(&self) -> Vec<(u16, u64)> {
        self.pages_read.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl PrivateContactRequestV2Source for TestRequestSource {
    async fn page(
        &self,
        _contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<(PrivateDocumentEntries, u64), PlatformWalletError> {
        self.pages_read
            .lock()
            .unwrap()
            .push((bucket, start_position));
        let _in_flight = self.in_flight.ask();
        let on_page = {
            let mut on_page = self.on_page.lock().unwrap();
            match on_page.take() {
                Some((at, run)) if at == (bucket, start_position) => Some(run),
                other => {
                    *on_page = other;
                    None
                }
            }
        };
        if let Some(run) = on_page {
            run();
        }
        let at = (bucket, start_position);
        let stall = self.stall_page.lock().unwrap().take_if(|page| *page == at);
        if stall.is_some() {
            self.stall_entered.notify_one();
            std::future::pending::<()>().await;
        }
        self.in_flight.answer(bucket as u8).await;
        let failing = self
            .failing_page
            .lock()
            .unwrap()
            .take_if(|page| *page == at);
        if failing.is_some() {
            return Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(
                "the node did not answer".to_string(),
            )));
        }
        let mut entries = self.buckets.get(&bucket).cloned().unwrap_or_default();
        if start_position > 0 {
            if let Some(held) = self.behind_after_first.lock().unwrap().get(&bucket) {
                entries.truncate(*held);
            }
        }
        let total_count = entries.len() as u64;
        let page = PrivateDocumentEntries {
            entries: entries
                .into_iter()
                .skip(start_position as usize)
                .take(self.page_size)
                .collect(),
            total_count,
            chunk_power: None,
        };
        let proved_at = self.proved_at_of.get(&bucket).copied();
        Ok((page, proved_at.unwrap_or(self.proved_at)))
    }
}

/// The height the tests' requests are appended at: past every exchange, below the height the
/// counts are proved at.
pub(crate) const REQUESTED_AT: u64 = 2_000;

/// A request whose fields all come from `byte`.
pub(crate) fn request(byte: u8) -> PrivateContactRequestV2 {
    PrivateContactRequestV2 {
        account_reference: u32::from(byte),
        address_roots: std::array::from_fn(|index| [byte ^ index as u8; 32]),
        account_label: Some(format!("account {byte}")),
        auto_accept_proof: None,
        shielded_address: Some([byte; 43]),
    }
}

/// `request` from `writer` under `exchange`, at the writer's `counter` in the exchange's bucket.
pub(crate) fn seal(
    exchange: &SealedKeyExchange,
    writer: &Identifier,
    counter: u64,
    request: &PrivateContactRequestV2,
) -> Vec<u8> {
    seal_with_salt(
        exchange,
        writer,
        counter,
        request,
        [counter as u8 ^ 0x5A; 16],
    )
}

/// [`seal`] with its salt given: another device of the writer at the same counter, or the salt its
/// writer's wallet computes.
pub(crate) fn seal_with_salt(
    exchange: &SealedKeyExchange,
    writer: &Identifier,
    counter: u64,
    request: &PrivateContactRequestV2,
    salt: [u8; 16],
) -> Vec<u8> {
    seal_private_contact_request_v2(
        &dashpay_contract().unwrap(),
        ExchangeSecret::new(&exchange.shared_secret),
        exchange.bucket,
        *writer,
        counter,
        request,
        &salt,
        PlatformVersion::latest(),
    )
    .expect("sealed")
    .to_vec()
}

/// An entry from `writer` under `exchange` at `counter` that opens to `payload`, which need
/// not be a request.
fn seal_payload(
    exchange: &SealedKeyExchange,
    writer: &Identifier,
    counter: u64,
    payload: &[u8],
) -> Vec<u8> {
    let contract = dashpay_contract().unwrap();
    let use_key = key_exchange_use_key(
        &exchange.shared_secret,
        &exchange.exchange_id,
        contract.id().as_bytes(),
        PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
        writer.as_bytes(),
    );
    let entry_size = contract
        .document_type_for_name(PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
        .unwrap()
        .private_document()
        .unwrap()
        .entry_size() as usize;
    seal_private_document_exchange_entry(
        &use_key,
        counter,
        &[0x77; 16],
        exchange.bucket,
        entry_size,
        payload,
    )
    .expect("sealed")
}

/// Alice, the wallet's identity, Xavier, who wrote her an exchange to her key 5, and that
/// exchange, kept by a key exchange sync whose counts are proved at `counts_proved_at`.
pub(crate) struct Fixture {
    pub(crate) alice: Party,
    pub(crate) xavier: Party,
    pub(crate) wallet: Arc<PlatformWallet>,
    pub(crate) persister: Arc<RecordingPersister>,
    pub(crate) crypto: TestCrypto,
    pub(crate) source: TestSource,
    pub(crate) exchange: SealedKeyExchange,
}

impl Fixture {
    pub(crate) async fn new(counts_proved_at: u64) -> Self {
        let alice = Party::new(0xAA, &[(5, 0x45)]);
        let xavier = Party::new(0xC4, &[(5, 0x48)]);
        let (wallet, persister) = wallet_of(&[&alice]).await;
        let crypto = TestCrypto::of(&[&alice]);
        let mut source = TestSource::new(&[&alice, &xavier]);
        *source.counts_proved_at.lock().unwrap() = counts_proved_at;
        let exchange = xavier.write_to(&alice, 5, 1);
        source.append_exchange(&exchange);
        let fixture = Self {
            alice,
            xavier,
            wallet,
            persister,
            crypto,
            source,
            exchange,
        };
        let report = fixture.sync_exchanges().await;
        assert_eq!(report.exchanges_opened, 1);
        fixture
    }

    pub(crate) async fn sync_exchanges(&self) -> KeyExchangeSyncReport {
        self.wallet
            .identity()
            .sync_key_exchanges_from(&self.source, &self.crypto)
            .await
            .expect("synced")
    }

    pub(crate) async fn read(
        &self,
        requests: &TestRequestSource,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError> {
        self.wallet
            .identity()
            .sync_private_contact_requests_v2_from(requests, &self.source, &self.crypto)
            .await
    }

    /// [`Self::read`] with `pages_in_flight` pages asked for at once.
    pub(crate) async fn read_in_groups(
        &self,
        requests: &dyn PrivateContactRequestV2Source,
        pages_in_flight: usize,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError> {
        self.wallet
            .identity()
            .sync_private_contact_requests_v2_in_groups(
                requests,
                &self.source,
                &self.crypto,
                pages_in_flight,
            )
            .await
    }

    /// Refuses the first store after the page of the exchange's bucket from `position` is read:
    /// past those of the key exchange sync each read begins with.
    pub(crate) fn refuse_the_store_after_page(
        &self,
        requests: &TestRequestSource,
        position: u64,
        kind: PersistenceErrorKind,
    ) {
        let persister = Arc::clone(&self.persister);
        let refuse = Box::new(move || persister.fail_next_store(kind));
        *requests.on_page.lock().unwrap() = Some(((self.bucket(), position), refuse));
    }

    /// The buckets of DashPay's store Alice reads, in the order they are read.
    fn buckets(&self) -> Vec<u16> {
        buckets_of(&self.alice)
    }

    /// The bucket of DashPay's store the exchange's requests go to.
    pub(crate) fn bucket(&self) -> u16 {
        u16::from(self.exchange.bucket)
    }

    fn writer(&self, writer_id: Identifier) -> ExchangeWriter {
        ExchangeWriter {
            initiator_id: self.xavier.id,
            exchange_id: self.exchange.exchange_id,
            contract_id: dashpay_contract().unwrap().id(),
            document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME.to_string(),
            writer_id,
        }
    }

    pub(crate) async fn book(&self) -> KeyExchangeBook {
        book_of(&self.wallet, &self.alice.id).await
    }

    async fn next_position(&self) -> u64 {
        self.book().await.document_next_position(
            &dashpay_contract().unwrap().id(),
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            self.bucket(),
        )
    }
}

/// The buckets of DashPay's store `party` reads, in the order they are read.
fn buckets_of(party: &Party) -> Vec<u16> {
    let buckets = identity_buckets(party.row(), party.column());
    private_contact_request_v2_buckets_to_read(&dashpay_contract().unwrap(), buckets)
        .unwrap()
        .into_iter()
        .collect()
}

/// The pages a read asks for with that of `bucket`: the first of each bucket of its group.
fn asked_with(buckets: &[u16], bucket: u16) -> Vec<(u16, u64)> {
    let group = buckets
        .chunks(MAX_BUCKET_PAGES_IN_FLIGHT)
        .find(|group| group.contains(&bucket));
    let first_pages = group.expect("read").iter().map(|bucket| (*bucket, 0));
    first_pages.collect()
}

/// A kept exchange carries the tag keys of both its writers and the height its sync read to;
/// the reader reads the identity's 31 buckets, from 0, opens the requests both ways, passes
/// over what is not its own or a copy of one it opened, and keeps the requests, the counters
/// and the cursor, persisted. A second read reads on from the cursor.
#[tokio::test]
async fn should_open_requests_both_ways_under_a_kept_exchange() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let (alice, xavier) = (&fixture.alice, &fixture.xavier);
    let book = fixture.book().await;
    assert_eq!(book.exchanges_read_to(), Some(COUNTS_PROVED_AT));
    for writer_id in [alice.id, xavier.id] {
        assert!(book.tag_key(&fixture.writer(writer_id)).is_some());
    }

    let bucket = fixture.bucket();
    let mut requests = TestRequestSource::new();
    let from_xavier = seal(&fixture.exchange, &xavier.id, 0, &request(1));
    requests.append_at(bucket, REQUESTED_AT, from_xavier.clone());
    requests.append_at(bucket, REQUESTED_AT + 1, vec![0xEE; from_xavier.len()]);
    requests.append_at(bucket, REQUESTED_AT + 2, from_xavier);
    requests.append_at(
        bucket,
        REQUESTED_AT + 3,
        seal(&fixture.exchange, &alice.id, 0, &request(2)),
    );

    let report = fixture.read(&requests).await.expect("read");
    let contract = dashpay_contract().unwrap();
    let buckets = private_contact_request_v2_buckets_to_read(
        &contract,
        identity_buckets(alice.row(), alice.column()),
    )
    .unwrap();
    assert_eq!(buckets.len(), 31);
    assert_eq!(
        report.buckets_read,
        buckets.iter().copied().collect::<Vec<_>>()
    );
    assert_eq!(
        requests.pages_read(),
        buckets
            .iter()
            .map(|bucket| (*bucket, 0))
            .collect::<Vec<_>>(),
        "one page of each of the identity's buckets, from the start"
    );
    assert_eq!(report.entries_read, 4);
    assert_eq!(report.requests_opened, 2, "the copy is not kept again");
    assert_eq!(report.entries_not_yet, 0);

    let book = fixture.book().await;
    let kept = book.private_contact_requests_v2();
    assert_eq!(
        kept.keys().copied().collect::<Vec<_>>(),
        vec![(bucket, 0), (bucket, 3)]
    );
    let received = &kept[&(bucket, 0)];
    assert_eq!(received.writer_id, xavier.id);
    assert!(!received.is_outgoing(&alice.id));
    assert_eq!((received.counter, received.block_height), (0, REQUESTED_AT));
    assert_eq!(received.entry_salt, [0x5A; 16], "as `seal` salts it");
    let payload = request(1).to_payload(&contract).expect("encoded");
    assert_eq!(
        received.payload_hash,
        sha256::Hash::hash(&payload).to_byte_array()
    );
    assert_eq!(
        received.contents,
        PrivateContactRequestV2Contents::Request(request(1))
    );
    let sent = &kept[&(bucket, 3)];
    assert!(sent.is_outgoing(&alice.id));
    assert_eq!(
        sent.contents,
        PrivateContactRequestV2Contents::Request(request(2))
    );
    for writer_id in [alice.id, xavier.id] {
        assert_eq!(
            book.highest_opened(&fixture.writer(writer_id), fixture.exchange.bucket),
            Some(0)
        );
    }
    assert_eq!(fixture.next_position().await, 4);
    let persisted: Vec<PrivateContactRequestV2Record> = fixture
        .persister
        .committed(&fixture.wallet.wallet_id())
        .into_iter()
        .flat_map(|changeset| changeset.key_exchanges)
        .flat_map(|key_exchanges| key_exchanges.private_contact_requests_v2)
        .collect();
    assert_eq!(persisted.len(), 2);

    let again = fixture.read(&requests).await.expect("read");
    assert_eq!((again.entries_read, again.requests_opened), (0, 0));
    assert!(requests.pages_read().contains(&(bucket, 4)));
}

/// A read takes a new exchange and the request under it in one call: nothing has to sync the
/// key exchanges before it.
#[tokio::test]
async fn should_read_the_key_exchanges_before_the_requests() {
    let mut fixture = Fixture::new(REQUESTED_AT - 1).await;
    let exchange = fixture.xavier.write_to(&fixture.alice, 5, 2);
    fixture.source.append_exchange(&exchange);
    *fixture.source.counts_proved_at.lock().unwrap() = REQUESTED_AT;
    let mut requests = TestRequestSource::new();
    requests.append_at(
        u16::from(exchange.bucket),
        REQUESTED_AT,
        seal(&exchange, &fixture.xavier.id, 0, &request(1)),
    );

    let report = fixture.read(&requests).await.expect("read");

    assert_eq!((report.requests_opened, report.entries_not_yet), (1, 0));
    let book = fixture.book().await;
    assert_eq!(book.exchanges_read_to(), Some(REQUESTED_AT));
    assert_eq!(
        book.private_contact_requests_v2()
            .values()
            .map(|kept| kept.exchange_id)
            .collect::<Vec<_>>(),
        vec![exchange.exchange_id]
    );
}

/// A key exchange sync that fails is reported, and the requests under the exchanges kept before
/// it are read all the same.
#[tokio::test]
async fn should_read_the_requests_of_kept_exchanges_when_the_key_exchange_sync_fails() {
    let mut fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.exchange.bucket;
    fixture.source.append_noise(bucket);
    *fixture.source.failing_page.lock().unwrap() = Some((bucket, 1));
    let mut requests = TestRequestSource::new();
    requests.append_at(
        fixture.bucket(),
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );

    let error = fixture
        .read(&requests)
        .await
        .expect_err("the exchanges' page fails");

    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error}");
    let book = fixture.book().await;
    assert_eq!(book.private_contact_requests_v2().len(), 1);
    assert_eq!(fixture.next_position().await, 1);
}

/// An identity judges nothing until every exchange it counted in its buckets is read once: with
/// one left for later, here because the host's secure store is locked, it reads no page, is
/// named as waiting, and the report says why. Unlocked, the next read reads both.
#[tokio::test]
async fn should_read_for_an_identity_only_once_its_exchanges_are_read() {
    let alice = Party::new(0xAA, &[(5, 0x45)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    source.append_exchange(&xavier.write_to(&alice, 5, 1));
    let requests = TestRequestSource::new();
    crypto.store().locked = true;

    let report = wallet
        .identity()
        .sync_private_contact_requests_v2_from(&requests, &source, &crypto)
        .await
        .expect("read");
    assert_eq!(report.identities_waiting_for_exchanges, vec![alice.id]);
    assert!(report.wrapping_key_unavailable);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert!(requests.pages_read().is_empty());

    crypto.store().locked = false;
    let report = wallet
        .identity()
        .sync_private_contact_requests_v2_from(&requests, &source, &crypto)
        .await
        .expect("read");
    assert!(report.identities_waiting_for_exchanges.is_empty());
    assert!(!report.wrapping_key_unavailable);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(report.buckets_read.len(), 31);
}

/// An identity whose exchanges are not read yet holds back only itself: another of the wallet's
/// identities, whose exchanges are, reads its buckets meanwhile.
#[tokio::test]
async fn should_read_for_an_identity_while_another_waits_for_its_exchanges() {
    let alice = Party::new(0xAA, &[(5, 0x45)]);
    let bob = Party::new(0xB5, &[(5, 0x47)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob, &xavier]);
    let requests = TestRequestSource::new();
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        info.identity_manager
            .add_identity(
                bob.identity(),
                1,
                wallet.wallet_id(),
                &wallet.identity().persister,
            )
            .unwrap();
    }
    // Bob's exchange cannot be wrapped now; nothing was written to Alice
    source.append_exchange(&xavier.write_to(&bob, 5, 1));
    crypto.store().locked = true;

    let report = wallet
        .identity()
        .sync_private_contact_requests_v2_from(&requests, &source, &crypto)
        .await
        .expect("read");

    assert_eq!(report.identities_waiting_for_exchanges, vec![bob.id]);
    assert_eq!(
        report.buckets_read,
        private_contact_request_v2_buckets_to_read(
            &dashpay_contract().unwrap(),
            identity_buckets(alice.row(), alice.column()),
        )
        .unwrap()
        .into_iter()
        .collect::<Vec<_>>(),
        "Alice's buckets only"
    );
}

/// A request appended above the height the identity's exchanges are read to is not judged:
/// its bucket's cursor stops at it. Once a later read reads them further, it opens.
#[tokio::test]
async fn should_leave_a_request_above_the_height_the_exchanges_are_read_to_for_later() {
    let fixture = Fixture::new(REQUESTED_AT - 1).await;
    let bucket = fixture.bucket();
    let mut requests = TestRequestSource::new();
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!((report.requests_opened, report.entries_not_yet), (0, 1));
    assert!(!report.wrapping_key_unavailable);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert_eq!(fixture.next_position().await, 0);
    assert!(fixture
        .book()
        .await
        .private_contact_requests_v2()
        .is_empty());

    *fixture.source.counts_proved_at.lock().unwrap() = REQUESTED_AT;
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(fixture.book().await.exchanges_read_to(), Some(REQUESTED_AT));
    assert_eq!((report.requests_opened, report.entries_not_yet), (1, 0));
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(fixture.next_position().await, 1);
}

/// A key exchange sync that leaves an entry of an identity's buckets unread does not move the
/// height its exchanges are read to: an exchange in that entry may be one a request is under.
#[tokio::test]
async fn should_not_move_the_read_height_past_an_entry_left_for_later() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut source = TestSource::new(&[&fixture.alice, &fixture.xavier]);
    *source.counts_proved_at.lock().unwrap() = COUNTS_PROVED_AT + 10;
    source.append_exchange(&fixture.exchange);
    // A second exchange the wallet cannot wrap now: the store is locked
    source.append_exchange(&fixture.xavier.write_to(&fixture.alice, 5, 2));
    fixture.wallet.identity().forget_key_exchange_wrapping_key();
    fixture.crypto.store().locked = true;

    let report = fixture
        .wallet
        .identity()
        .sync_key_exchanges_from(&source, &fixture.crypto)
        .await
        .expect("synced");
    assert_eq!(report.deferred_entries, 1);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert_eq!(
        fixture.book().await.exchanges_read_to(),
        Some(COUNTS_PROVED_AT),
        "still the height of the last sync that read everything"
    );

    // Nor is a request above it judged, however often it is read
    let mut requests = TestRequestSource::new();
    requests.proved_at = COUNTS_PROVED_AT + 1;
    requests.append_at(
        fixture.bucket(),
        COUNTS_PROVED_AT + 1,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );
    let report = fixture
        .wallet
        .identity()
        .sync_private_contact_requests_v2_from(&requests, &source, &fixture.crypto)
        .await
        .expect("read");
    assert_eq!(report.entries_not_yet, 1);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
}

/// An entry that opens under a channel but is not a request the type takes is kept as
/// rejected, with why, and its counter moves as any opened entry's does: the writer's next
/// request opens too.
#[tokio::test]
async fn should_keep_an_entry_that_opens_but_is_not_a_request_as_rejected() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let xavier = fixture.xavier.id;
    let mut requests = TestRequestSource::new();
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal_payload(&fixture.exchange, &xavier, 0, b"not a request"),
    );
    requests.append_at(
        bucket,
        REQUESTED_AT + 1,
        seal(&fixture.exchange, &xavier, 1, &request(3)),
    );

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!((report.requests_rejected, report.requests_opened), (1, 1));
    let book = fixture.book().await;
    let kept = book.private_contact_requests_v2();
    assert!(matches!(
        &kept[&(bucket, 0)].contents,
        PrivateContactRequestV2Contents::Rejected(_)
    ));
    assert_eq!(
        kept[&(bucket, 1)].contents,
        PrivateContactRequestV2Contents::Request(request(3))
    );
    assert_eq!(
        book.highest_opened(&fixture.writer(xavier), fixture.exchange.bucket),
        Some(1)
    );
    assert_eq!(fixture.next_position().await, 2);
}

/// A request matched while the host's secure store is locked is not judged: the read reports
/// the store, and the bucket's cursor stops at it. Unlocked, it opens.
#[tokio::test]
async fn should_leave_a_matched_request_for_later_while_the_store_is_locked() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let mut requests = TestRequestSource::new();
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );
    fixture.wallet.identity().forget_key_exchange_wrapping_key();
    fixture.crypto.store().locked = true;

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!((report.requests_opened, report.entries_not_yet), (0, 1));
    assert!(report.wrapping_key_unavailable);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert_eq!(fixture.next_position().await, 0);

    fixture.crypto.store().locked = false;
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.requests_opened, 1);
    assert!(!report.wrapping_key_unavailable);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(fixture.next_position().await, 1);
}

/// The secret kept of an exchange does not open any more, and the exchange's entry gives another one. A
/// request under it is left at every read, and the report says that reading again does not help.
#[tokio::test]
async fn should_say_that_reading_again_does_not_help_where_a_secret_is_lost() {
    let mut fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut requests = TestRequestSource::new();
    requests.append_at(
        fixture.bucket(),
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );
    {
        let handle = fixture.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&fixture.alice.id)
            .unwrap()
            .key_exchanges_mut()
            .rewrap(
                &fixture.xavier.id,
                &fixture.exchange.exchange_id,
                WrappedKeyExchangeSecret::from_bytes([0x5C; 61]),
            );
    }
    fixture.source = TestSource::new(&[&fixture.alice, &fixture.xavier]);
    fixture.source.append_noise(fixture.exchange.bucket);

    for _ in 0..2 {
        let report = fixture.read(&requests).await.expect("read");
        assert_eq!((report.requests_opened, report.entries_not_yet), (0, 1));
        assert!(!report.wrapping_key_unavailable);
        assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    }
}

/// A request arrives while the wallet reads. The wallet reads once more by itself, and gives one
/// report of both: every request it found, and nothing left.
#[tokio::test]
async fn should_read_once_more_what_arrived_while_it_read() {
    let fixture = Fixture::new(REQUESTED_AT - 1).await;
    *fixture.source.blocks_per_count.lock().unwrap() = 1;
    let mut requests = TestRequestSource::new();
    let bucket = fixture.bucket();
    for (counter, height) in [(0, REQUESTED_AT - 1), (1, REQUESTED_AT)] {
        let theirs = request(counter as u8 + 1);
        let entry = seal(&fixture.exchange, &fixture.xavier.id, counter, &theirs);
        requests.append_at(bucket, height, entry);
    }

    let events = RecordedEvents::default();
    let _recording = RecordingGuard::install(events.clone());
    let report = fixture
        .wallet
        .identity()
        .sync_private_contact_requests_v2_from(&requests, &fixture.source, &fixture.crypto)
        .await
        .expect("read");
    assert_eq!(events.values_of("disposition"), ["ReadAgain", "Complete"]);
    assert_eq!((report.requests_opened, report.entries_not_yet), (2, 0));
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(report.buckets_read.len(), 31, "each named once");
    let tracked: Vec<_> = report
        .contact_requests
        .iter()
        .map(|request| request.account_reference)
        .collect();
    assert_eq!(tracked, [2], "the later one took the place of the first");
}

/// Where the second read cannot judge what the first one left either, it stops there, and says that
/// reading again now does not help. What no read could reach does not make it read twice.
#[tokio::test]
async fn should_never_read_a_third_time_and_only_once_what_does_not_change() {
    let fixture = Fixture::new(REQUESTED_AT - 1).await;
    let bucket = fixture.bucket();
    let mut requests = TestRequestSource::new();
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );
    let read = || async {
        let before = requests.pages_read().len();
        let report = fixture
            .wallet
            .identity()
            .sync_private_contact_requests_v2_from(&requests, &fixture.source, &fixture.crypto)
            .await
            .expect("read");
        let of_the_bucket = requests.pages_read()[before..]
            .iter()
            .filter(|(read, _)| *read == bucket)
            .count();
        (report.disposition, of_the_bucket)
    };
    assert_eq!(read().await, (KeyExchangeReadDisposition::Blocked, 2));

    *fixture.source.counts_proved_at.lock().unwrap() = REQUESTED_AT;
    fixture.wallet.identity().forget_key_exchange_wrapping_key();
    fixture.crypto.store().locked = true;
    assert_eq!(read().await, (KeyExchangeReadDisposition::Blocked, 1));
}

/// What the identity sent to a contact is known once its exchanges and the contact's buckets are
/// read to their end in this process, not while an entry is left unopened.
#[tokio::test]
async fn should_say_how_far_the_requests_with_a_contact_are_read() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let read_with_xavier = || async {
        let handle = fixture.wallet.identity();
        let info = handle.core.ledger().read().await.unwrap();
        let alice = info
            .identity_manager
            .managed_identity(&fixture.alice.id)
            .unwrap();
        requests_read_with(alice, &fixture.xavier.id).unwrap()
    };
    assert_eq!(read_with_xavier().await, None, "not read yet");

    let mut requests = TestRequestSource::new();
    requests.proved_at = REQUESTED_AT + 5;
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );
    fixture.wallet.identity().forget_key_exchange_wrapping_key();
    fixture.crypto.store().locked = true;
    fixture.read(&requests).await.expect("read");
    assert_eq!(read_with_xavier().await, None, "left unopened");

    fixture.crypto.store().locked = false;
    fixture.read(&requests).await.expect("read");
    assert_eq!(read_with_xavier().await, Some(REQUESTED_AT + 5));
}

/// A page the persister did not take moves no cursor and keeps nothing; the next read reads it
/// again.
#[tokio::test]
async fn should_move_no_cursor_for_a_page_the_persister_did_not_take() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let mut requests = TestRequestSource::new();
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );

    fixture.refuse_the_store_after_page(&requests, 0, PersistenceErrorKind::Fatal);
    assert!(fixture.read(&requests).await.is_err());
    assert_eq!(
        requests.pages_read().last(),
        asked_with(&fixture.buckets(), bucket).last(),
        "nothing is read after it but what was asked for with it"
    );
    assert_eq!(fixture.next_position().await, 0);
    assert!(fixture
        .book()
        .await
        .private_contact_requests_v2()
        .is_empty());

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.requests_opened, 1);
    assert_eq!(fixture.next_position().await, 1);
}

/// A channel is followed from the highest counter kept: a counter past the counters a new
/// reader expects opens on a later read, as the kept counter says it is expected.
#[tokio::test]
async fn should_follow_a_channel_from_its_highest_counter_kept() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let xavier = fixture.xavier.id;
    let mut requests = TestRequestSource::new();
    for counter in 0..PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD {
        requests.append_at(
            bucket,
            REQUESTED_AT,
            seal(&fixture.exchange, &xavier, counter, &request(counter as u8)),
        );
    }
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.requests_opened, PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD);

    // One past what a reader starting from no counter expects
    let past = PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD;
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal(&fixture.exchange, &xavier, past, &request(0x7F)),
    );
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.requests_opened, 1);
    let book = fixture.book().await;
    assert_eq!(
        book.private_contact_requests_v2()[&(bucket, past)].counter,
        past
    );
    assert_eq!(
        book.highest_opened(&fixture.writer(xavier), fixture.exchange.bucket),
        Some(past)
    );
}

/// An identity removed and loaded again while a key exchange sync ran is not marked as read to
/// that sync's height: its new book has read none of its buckets, and its exchanges are not
/// kept, so a request under them would be passed over as not its own.
#[tokio::test]
async fn should_not_mark_a_book_loaded_again_during_the_sync_as_read() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let alice = &fixture.alice;
    let (mut source, crypto) = (
        TestSource::new(&[alice, &fixture.xavier]),
        TestCrypto::of(&[alice]),
    );
    *source.counts_proved_at.lock().unwrap() = COUNTS_PROVED_AT + 10;
    source.append_exchange(&fixture.exchange);
    // Another of Alice's buckets gains an entry, read from 0 by both books
    let other = identity_buckets(alice.row(), alice.column())
        .into_iter()
        .find(|bucket| *bucket != fixture.exchange.bucket)
        .unwrap();
    source.append_noise(other);
    let reload = {
        let wallet = Arc::clone(&fixture.wallet);
        let identity = alice.identity();
        Box::new(move || {
            let handle = wallet.identity();
            let mut info = handle
                .core
                .ledger()
                .try_write()
                .expect("not held while a page is read")
                .unwrap();
            info.identity_manager
                .remove_identity(&identity.id(), &handle.persister)
                .expect("removed");
            info.identity_manager
                .add_identity(identity, 0, wallet.wallet_id(), &handle.persister)
                .expect("loaded again");
        }) as Box<dyn FnOnce() + Send>
    };
    *source.on_page.lock().unwrap() = Some(((other, 0), reload));
    fixture
        .wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");

    let book = fixture.book().await;
    assert_eq!(book.exchanges_read_to(), None);
    assert!(book.exchanges().is_empty());
}

/// A byte-identical copy of a request kept by an earlier read, appended at a later position, is
/// passed over: the request is kept once, with no secret taken for the copy. A second entry
/// under the same counter from another device of the writer, with another salt, is kept.
#[tokio::test]
async fn should_keep_a_request_once_when_a_copy_comes_in_a_later_read() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let xavier = fixture.xavier.id;
    let original = seal(&fixture.exchange, &xavier, 0, &request(1));
    let mut requests = TestRequestSource::new();
    requests.append_at(bucket, REQUESTED_AT, original.clone());
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.requests_opened, 1);

    requests.append_at(bucket, REQUESTED_AT + 1, original);
    requests.append_at(
        bucket,
        REQUESTED_AT + 2,
        seal_with_salt(&fixture.exchange, &xavier, 0, &request(1), [0x99; 16]),
    );
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.entries_read, 2);
    assert_eq!(
        report.requests_opened, 1,
        "the other device's entry, not the copy"
    );
    let book = fixture.book().await;
    assert_eq!(
        book.private_contact_requests_v2()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![(bucket, 0), (bucket, 2)]
    );
    assert_eq!(fixture.next_position().await, 3);
}

/// A walk that a later page ends early, because the node serving it is behind the one that
/// served the first, reports the entries the first page proved and none served, and its cursor
/// stays where the walk got to: the next read reads them.
#[tokio::test]
async fn should_report_the_entries_a_lagging_node_did_not_serve() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let xavier = fixture.xavier.id;
    let mut requests = TestRequestSource::new();
    requests.page_size = 1;
    for counter in 0..3 {
        requests.append_at(
            bucket,
            REQUESTED_AT,
            seal(&fixture.exchange, &xavier, counter, &request(counter as u8)),
        );
    }
    requests
        .behind_after_first
        .lock()
        .unwrap()
        .insert(bucket, 1);

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.entries_not_served, BTreeMap::from([(bucket, 2)]));
    assert_eq!(report.requests_opened, 1);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert_eq!(fixture.next_position().await, 1);

    requests.behind_after_first.lock().unwrap().clear();
    let report = fixture.read(&requests).await.expect("read");
    assert!(report.entries_not_served.is_empty());
    assert_eq!(report.requests_opened, 2);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(fixture.next_position().await, 3);
}

/// An identity removed and loaded again while a page of its requests is read, at the cursor its
/// old book had, keeps nothing of the page: the report counts no request, and the next read,
/// once its exchanges are read again, opens it.
#[tokio::test]
async fn should_count_no_request_kept_for_a_book_loaded_again_while_it_was_read() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let mut requests = TestRequestSource::new();
    requests.append_at(
        bucket,
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );
    *requests.on_page.lock().unwrap() = Some((
        (bucket, 0),
        reload_identity(&fixture.wallet, &fixture.alice),
    ));

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!((report.requests_opened, report.requests_rejected), (0, 0));
    assert_eq!(report.identities_replaced, vec![fixture.alice.id]);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::ReadAgain);
    let book = fixture.book().await;
    assert!(book.private_contact_requests_v2().is_empty());
    assert_eq!(fixture.next_position().await, 0);

    fixture.sync_exchanges().await;
    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(report.requests_opened, 1);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
}

/// An identity that has read every entry its buckets were counted to has its exchanges read to
/// the counts' height, even while another identity reading one of the same buckets leaves an
/// entry there for later.
#[tokio::test]
async fn should_mark_an_identity_read_whatever_another_left_in_a_shared_bucket() {
    let alice = Party::new(0xAA, &[(5, 0x45)]);
    let bob = Party::new(0xB5, &[(5, 0x47)]);
    // Someone whose column is Alice's: an exchange from Bob to them is in a bucket of Bob's
    // row and Alice's column, which both read
    let xavier = (1..=0xFFu8)
        .filter(|byte| ![0xAA, 0xB5, 0xCC].contains(byte))
        .map(|byte| Party::new(byte, &[(5, byte ^ 0x11)]))
        .find(|party| party.column() == alice.column())
        .expect("a party in Alice's column");
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob, &xavier]);
    let shared = bob.write_to(&xavier, 5, 31);
    assert_eq!(shared.bucket, (bob.row() << 4) | alice.column());
    source.append_exchange(&shared);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(
        book_of(&wallet, &alice.id)
            .await
            .next_position(shared.bucket),
        1
    );

    // Bob joins; his exchange cannot be wrapped while the store is locked
    {
        let handle = wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .add_identity(bob.identity(), 1, wallet.wallet_id(), &handle.persister)
            .unwrap();
    }
    wallet.identity().forget_key_exchange_wrapping_key();
    crypto.store().locked = true;
    *source.counts_proved_at.lock().unwrap() = COUNTS_PROVED_AT + 10;
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.deferred_entries, 1);
    assert_eq!(
        book_of(&wallet, &alice.id).await.exchanges_read_to(),
        Some(COUNTS_PROVED_AT + 10)
    );
    assert_eq!(book_of(&wallet, &bob.id).await.exchanges_read_to(), None);
}

/// Another read, running alongside, that kept a writer's requests at counters 0 to 31 while this
/// one read them does not leave this one's counters behind: every match is opened, so counter 32,
/// past the counters a reader with no counter kept expects, opens too and is kept, and each
/// request is kept once.
#[tokio::test]
async fn should_keep_a_request_past_the_lookahead_when_another_read_kept_the_ones_before_it() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let xavier = fixture.xavier.id;
    let mut requests = TestRequestSource::new();
    let entries: Vec<Vec<u8>> = (0..=PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD)
        .map(|counter| seal(&fixture.exchange, &xavier, counter, &request(counter as u8)))
        .collect();
    for entry in &entries {
        requests.append_at(bucket, REQUESTED_AT, entry.clone());
    }
    // The other read keeps counters 0 to 31 while this one's page is read
    let kept_alongside = {
        let wallet = Arc::clone(&fixture.wallet);
        let alice = fixture.alice.id;
        let exchange_id = fixture.exchange.exchange_id;
        let entries = entries.clone();
        Box::new(move || {
            let handle = wallet.identity();
            let mut info = handle
                .core
                .ledger()
                .try_write()
                .expect("not held while a page is read")
                .unwrap();
            let book = info
                .identity_manager
                .wallet_identity_mut(&handle.core.wallet_id, &alice)
                .expect("held")
                .key_exchanges_mut();
            for (counter, entry) in entries
                .iter()
                .enumerate()
                .take(PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD as usize)
            {
                book.record_private_contact_request_v2(StoredPrivateContactRequestV2 {
                    bucket,
                    position: counter as u64,
                    initiator_id: xavier,
                    exchange_id,
                    writer_id: xavier,
                    counter: counter as u64,
                    block_height: REQUESTED_AT,
                    block_time_ms: APPENDED_AT,
                    contents: PrivateContactRequestV2Contents::Request(request(counter as u8)),
                    entry_hash: sha256::Hash::hash(entry).to_byte_array(),
                    entry_salt: [counter as u8 ^ 0x5A; 16],
                    payload_hash: [0; 32],
                });
            }
        }) as Box<dyn FnOnce() + Send>
    };
    *requests.on_page.lock().unwrap() = Some(((bucket, 0), kept_alongside));

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(
        report.requests_opened, 1,
        "only the request the other read did not keep"
    );
    let book = fixture.book().await;
    let past = PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD;
    assert_eq!(book.private_contact_requests_v2().len(), past as usize + 1);
    assert_eq!(
        book.private_contact_requests_v2()[&(bucket, past)].counter,
        past
    );
    assert_eq!(fixture.next_position().await, past + 1);
}

/// An identity removed while a page of its requests is read, even an empty one, is read no
/// further: no later bucket of its is asked for but those asked for with that page, and nothing
/// of those is read.
#[tokio::test]
async fn should_read_no_further_bucket_for_an_identity_removed_while_it_was_read() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let contract = dashpay_contract().unwrap();
    let first = *private_contact_request_v2_buckets_to_read(
        &contract,
        identity_buckets(fixture.alice.row(), fixture.alice.column()),
    )
    .unwrap()
    .iter()
    .next()
    .unwrap();
    let requests = TestRequestSource::new();
    let remove = {
        let wallet = Arc::clone(&fixture.wallet);
        let alice = fixture.alice.id;
        Box::new(move || {
            let handle = wallet.identity();
            let mut info = handle
                .core
                .ledger()
                .try_write()
                .expect("not held while a page is read")
                .unwrap();
            info.identity_manager
                .remove_identity(&alice, &handle.persister)
                .expect("removed");
        }) as Box<dyn FnOnce() + Send>
    };
    *requests.on_page.lock().unwrap() = Some(((first, 0), remove));

    let report = fixture.read(&requests).await.expect("read");
    assert_eq!(requests.pages_read(), asked_with(&fixture.buckets(), first));
    assert_eq!(report.buckets_read, vec![first]);
    assert_eq!(report.identities_replaced, vec![fixture.alice.id]);
}

/// An identity replaced while the last of its buckets was read, after which no other is asked
/// for, is reported too.
#[tokio::test]
async fn should_report_an_identity_replaced_while_its_last_bucket_was_read() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let last = *private_contact_request_v2_buckets_to_read(
        &dashpay_contract().unwrap(),
        identity_buckets(fixture.alice.row(), fixture.alice.column()),
    )
    .unwrap()
    .last()
    .unwrap();
    let requests = TestRequestSource::new();
    let untouched = fixture.read(&requests).await.expect("read");
    assert_eq!(untouched.identities_replaced, Vec::<Identifier>::new());
    *requests.on_page.lock().unwrap() =
        Some(((last, 0), reload_identity(&fixture.wallet, &fixture.alice)));

    let report = fixture.read(&requests).await.expect("read");

    assert_eq!(report.identities_replaced, vec![fixture.alice.id]);
}

/// A read of requests holds the wallet's key exchange reads for its whole run: while one waits
/// on a page, a key exchange sync and a second read wait for it, and a key exchange sync
/// waiting on a page holds back a read. A read that is dropped, or that fails on a page, lets
/// the next one run.
#[tokio::test]
async fn should_run_one_read_at_a_time_with_the_key_exchange_sync() {
    use std::time::Duration;
    use tokio::time::timeout;

    let to_finish = Duration::from_secs(5);
    let mut fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let contract = dashpay_contract().unwrap();
    let first = *private_contact_request_v2_buckets_to_read(
        &contract,
        identity_buckets(fixture.alice.row(), fixture.alice.column()),
    )
    .unwrap()
    .iter()
    .next()
    .unwrap();
    let requests = TestRequestSource::new();
    *requests.stall_page.lock().unwrap() = Some((first, 0));

    {
        let identity = fixture.wallet.identity();
        let mut stalled = Box::pin(fixture.read(&requests));
        let mut exchanges =
            Box::pin(identity.sync_key_exchanges_from(&fixture.source, &fixture.crypto));
        let mut second = Box::pin(fixture.read(&requests));
        run_into_stall(&mut stalled, &requests.stall_entered).await;
        assert_waits(&mut exchanges, "the key exchange sync waits for it").await;
        assert_waits(&mut second, "so does a second read").await;
        assert_eq!(
            requests.pages_read(),
            asked_with(&fixture.buckets(), first),
            "only the first reads"
        );

        // Dropped while it waits: the others run
        drop(stalled);
        timeout(to_finish, &mut exchanges)
            .await
            .expect("runs once the read is dropped")
            .expect("synced");
        timeout(to_finish, &mut second)
            .await
            .expect("runs")
            .expect("read");
    }

    // A key exchange sync waiting on a page holds back a read
    let bucket = fixture.exchange.bucket;
    fixture.source.append_noise(bucket);
    *fixture.source.stall_page.lock().unwrap() = Some((bucket, 1));
    {
        let identity = fixture.wallet.identity();
        let mut exchanges =
            Box::pin(identity.sync_key_exchanges_from(&fixture.source, &fixture.crypto));
        let mut read = Box::pin(fixture.read(&requests));
        run_into_stall(&mut exchanges, &fixture.source.stall_entered).await;
        let pages = requests.pages_read().len();
        assert_waits(&mut read, "a read waits for it").await;
        assert_eq!(
            requests.pages_read().len(),
            pages,
            "and reads nothing meanwhile"
        );
        drop(exchanges);
        timeout(to_finish, &mut read)
            .await
            .expect("runs once the sync is dropped")
            .expect("read");
    }

    // A read that fails on a page lets the next one run
    *requests.failing_page.lock().unwrap() = Some((first, 0));
    assert!(fixture.read(&requests).await.is_err());
    timeout(to_finish, fixture.read(&requests))
        .await
        .expect("runs after the failure")
        .expect("read");
}

/// The pages are asked for `MAX_BUCKET_PAGES_IN_FLIGHT` buckets at a time, never more, and every
/// bucket the identity reads is asked for, once, whether or not it holds anything. A bucket's
/// later pages are asked for alone.
#[tokio::test]
async fn should_ask_for_the_pages_of_a_fixed_number_of_buckets_at_once() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let bucket = fixture.bucket();
    let mut requests = TestRequestSource::new();
    requests.in_flight.latest_first = true.into();
    requests.page_size = 1;
    for counter in 0..2 {
        requests.append_at(
            bucket,
            REQUESTED_AT,
            seal(&fixture.exchange, &fixture.xavier.id, counter, &request(1)),
        );
    }

    let report = fixture.read(&requests).await.expect("read");

    assert_eq!(report.buckets_read, fixture.buckets());
    let mut asked = requests.pages_read();
    let with_each = requests.in_flight.with_each();
    assert_eq!(with_each.iter().max(), Some(&MAX_BUCKET_PAGES_IN_FLIGHT));
    let later_page = asked.iter().position(|page| *page == (bucket, 1));
    assert_eq!(with_each[later_page.expect("asked for")], 1);
    let first_pages = fixture.buckets().into_iter().map(|bucket| (bucket, 0));
    let mut expected: Vec<(u16, u64)> = first_pages.chain([(bucket, 1)]).collect();
    asked.sort_unstable();
    expected.sort_unstable();
    assert_eq!(asked, expected);
}

/// However many pages are asked for at once, whichever answers first and whatever block each is
/// proved at, a read keeps the same pages in the same order and has read each bucket to the same
/// block: with requests in two buckets among others' entries, a bucket of more than one page, a
/// page that fails, the read after it, and one with nothing new. One page at a time is the
/// measure.
#[tokio::test]
async fn should_keep_the_same_requests_whatever_number_of_pages_is_in_flight() {
    // Per page that fails, by whether it is of the lower of the two buckets
    for (of_lower, position) in [(true, 1), (false, 0), (false, 1)] {
        let mut one_at_a_time = None;
        for pages_in_flight in [0, 1, 2, MAX_BUCKET_PAGES_IN_FLIGHT, 256] {
            let mut fixture = Fixture::new(COUNTS_PROVED_AT).await;
            let sent = fixture.alice.write_to(&fixture.xavier, 5, 2);
            fixture.source.append_exchange(&sent);
            let (alice, xavier) = (fixture.alice.id, fixture.xavier.id);
            let mut requests = TestRequestSource::new();
            requests.in_flight.latest_first = true.into();
            requests.page_size = 2;
            let mut exchanges = [&fixture.exchange, &sent];
            exchanges.sort_unstable_by_key(|exchange| exchange.bucket);
            for exchange in exchanges {
                let bucket = u16::from(exchange.bucket);
                for (writer, counter) in [(&xavier, 0), (&alice, 0), (&xavier, 1)] {
                    let entry = seal(exchange, writer, counter, &request(counter as u8 + 1));
                    requests.append_at(bucket, REQUESTED_AT + counter, entry);
                }
            }
            let entry_len = seal(&fixture.exchange, &xavier, 9, &request(9)).len();
            for (index, bucket) in fixture.buckets().into_iter().enumerate() {
                // Later buckets at earlier blocks
                let proved_at = REQUESTED_AT + 100 - index as u64;
                requests.proved_at_of.insert(bucket, proved_at);
                if index % 3 == 0 {
                    requests.append_at(bucket, REQUESTED_AT + 2, vec![0xEE; entry_len]);
                }
            }
            let failing = u16::from(exchanges[if of_lower { 0 } else { 1 }].bucket);
            let failing = (failing, position * requests.page_size as u64);
            *requests.failing_page.lock().unwrap() = Some(failing);

            let mut found = Vec::new();
            for fails in [true, false, false] {
                let report = fixture
                    .wallet
                    .identity()
                    .sync_private_contact_requests_v2_in_groups(
                        &requests,
                        &fixture.source,
                        &fixture.crypto,
                        pages_in_flight,
                    )
                    .await
                    .map_err(|error| error.to_string());
                assert_eq!(report.is_err(), fails, "{report:?}");
                let read_to = {
                    let handle = fixture.wallet.identity();
                    let info = handle.core.ledger().read().await.unwrap();
                    let managed = info.identity_manager.managed_identity(&alice);
                    managed.expect("held").key_exchange_requests_read().clone()
                };
                let book = without_wraps(fixture.book().await);
                found.push((report, book, pages_kept(&fixture.persister), read_to));
            }
            let next_position = |book: &KeyExchangeBook, bucket: u16| {
                book.document_next_position(
                    &dashpay_contract().unwrap().id(),
                    PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
                    bucket,
                )
            };
            assert_eq!(next_position(&found[0].1, failing.0), failing.1);
            assert_eq!(found[1].1.private_contact_requests_v2().len(), 6);
            for (index, bucket) in fixture.buckets().into_iter().enumerate() {
                let read_to = found[1].3.left(&BTreeMap::from([(bucket, 0)]), []);
                let proved_at = REQUESTED_AT + 100 - index as u64;
                assert_eq!(read_to, Ok(proved_at.min(COUNTS_PROVED_AT)), "{bucket}");
            }
            let mut pages = requests.pages_read();
            // Asked for in vain when the page failed, and again by the next read
            pages.sort_unstable();
            pages.dedup();
            let found = (found, pages);
            assert_eq!(*one_at_a_time.get_or_insert_with(|| found.clone()), found);
        }
    }
}

/// Alice, furthest behind in a bucket Bob reads too, is removed while the pages of their buckets
/// are read. What was asked for on her account is not read: the shared bucket is read from Bob's
/// cursor, and a page only she needed does not end the read by failing.
#[tokio::test]
async fn should_read_nothing_of_the_pages_asked_for_an_identity_removed_meanwhile() {
    let alice = Party::new(0xC3, &[(5, 0x45)]);
    // Someone who shares a bucket of the first group with Alice, after the first two
    let (bob, first, alice_only, shared) = (1..=0xFFu8)
        .filter(|byte| *byte != 0xC3)
        .find_map(|byte| {
            let bob = Party::new(byte, &[(5, 0x47)]);
            let (of_alice, of_bob) = (buckets_of(&alice), buckets_of(&bob));
            let mut all = [of_alice.clone(), of_bob.clone()].concat();
            all.sort_unstable();
            all.dedup();
            let first = *all.first()?;
            let group = all.into_iter().take(MAX_BUCKET_PAGES_IN_FLIGHT).skip(1);
            let (shared, not_shared): (Vec<u16>, Vec<u16>) = group
                .filter(|bucket| of_alice.contains(bucket))
                .partition(|bucket| of_bob.contains(bucket));
            Some((bob, first, *not_shared.first()?, *shared.first()?))
        })
        .expect("such a party");
    let mut one_at_a_time = None;
    for pages_in_flight in [1, MAX_BUCKET_PAGES_IN_FLIGHT] {
        let (wallet, _persister) = wallet_of(&[&alice, &bob]).await;
        let crypto = TestCrypto::of(&[&alice, &bob]);
        let source = TestSource::new(&[&alice, &bob]);
        let mut requests = TestRequestSource::new();
        for _ in 0..3 {
            requests.append_at(shared, REQUESTED_AT, vec![0xEE; 784]);
        }
        let identity = wallet.identity();
        let read = || {
            identity.sync_private_contact_requests_v2_in_groups(
                &requests,
                &source,
                &crypto,
                pages_in_flight,
            )
        };
        assert_eq!(read().await.expect("read").entries_read, 3);
        // Alice's book anew, from 0; Bob stays at 3
        reload_identity(&wallet, &alice)();
        *requests.failing_page.lock().unwrap() = Some((alice_only, 0));
        let remove = remove_identity_hook(&wallet, &alice);
        *requests.on_page.lock().unwrap() = Some(((first, 0), remove));
        requests.pages_read.lock().unwrap().clear();

        let report = read().await.expect("read for Bob");

        assert_eq!(report.entries_read, 0);
        assert_eq!(report.identities_replaced, vec![alice.id]);
        let pages = requests.pages_read();
        assert!(pages.contains(&(shared, 3)), "{pages:?}");
        let ahead = pages_in_flight > 1;
        assert_eq!(pages.contains(&(shared, 0)), ahead, "{pages:?}");
        assert_eq!(pages.contains(&(alice_only, 0)), ahead, "{pages:?}");
        assert_eq!(*one_at_a_time.get_or_insert_with(|| report.clone()), report);
    }
}

#[cfg(feature = "shielded")]
#[path = "requests_read_tests.rs"]
pub(crate) mod requests_read;
