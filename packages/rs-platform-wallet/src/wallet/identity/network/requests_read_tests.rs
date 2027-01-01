//! Whether the requests between an identity and a contact are read, as every gate asks it
//! (`requests_read_with`): what leaves something open, what closes it again, and that a read dropped at
//! any point leaves no gate open that the whole read would shut.

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

use futures::FutureExt;
use platform_encryption::ContactRequestV2Keys;

use super::*;
use crate::wallet::identity::network::contact_request_route::refuse_older_request_behind_key_exchange;
use crate::wallet::identity::network::{
    KeyExchangePayments, KeyExchangeRequestVerdict, RequestAskedFor, RequestEvidence,
};
use crate::RotationReadiness;

/// How many pages are asked for at once: none ahead, one, some, as many as the wallet asks for, and
/// those of every bucket.
const GROUPS: [usize; 5] = [0, 1, 2, MAX_BUCKET_PAGES_IN_FLIGHT, 256];

/// The block the fixture's exchanges are read to at first.
const READ_TO: u64 = REQUESTED_AT;

/// The requests as a node proves them that is one block ahead of the one that counted the exchanges:
/// the block moves on with every count (`TestSource::blocks_per_count`), and no entry of a later one
/// is shown.
struct OneBlockAhead<'a> {
    fixture: &'a Fixture,
    requests: &'a TestRequestSource,
}

#[async_trait::async_trait]
impl PrivateContactRequestV2Source for OneBlockAhead<'_> {
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<(PrivateDocumentEntries, u64), PlatformWalletError> {
        let proved_at = *self.fixture.source.counts_proved_at.lock().unwrap();
        let (mut page, _) = self
            .requests
            .page(contract_id, bucket, start_position)
            .await?;
        let shown = |entry: &PrivateDocumentEntry| entry.block_height <= proved_at;
        page.entries.retain(shown);
        page.total_count = self.requests.buckets.get(&bucket).map_or(0, |entries| {
            entries.iter().filter(|entry| shown(entry)).count() as u64
        });
        Ok((page, proved_at))
    }
}

/// The requests as two nodes prove them: the first page of every bucket at one block, each later one
/// at another, with the entries up to it.
struct FirstAndLaterPages<'a> {
    requests: &'a TestRequestSource,
    proved_at: [u64; 2],
}

#[async_trait::async_trait]
impl PrivateContactRequestV2Source for FirstAndLaterPages<'_> {
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<(PrivateDocumentEntries, u64), PlatformWalletError> {
        let proved_at = self.proved_at[usize::from(start_position > 0)];
        let (mut page, _) = self
            .requests
            .page(contract_id, bucket, start_position)
            .await?;
        let shown = |entry: &PrivateDocumentEntry| entry.block_height <= proved_at;
        page.entries.retain(shown);
        page.total_count = self.requests.buckets.get(&bucket).map_or(0, |entries| {
            entries.iter().filter(|entry| shown(entry)).count() as u64
        });
        Ok((page, proved_at))
    }
}

/// What the gates say of a request from Alice to Xavier, as things stand.
#[derive(Debug, PartialEq, Eq)]
struct Gates {
    read_to: Option<u64>,
    /// One of an older type may be sent.
    older_goes: bool,
    /// A call for a first one through a key exchange pays.
    first_pays: bool,
    rotation: RotationReadiness,
}

impl Gates {
    /// Something between the two is open.
    fn shut(&self) -> bool {
        self.read_to.is_none()
            && !self.older_goes
            && !self.first_pays
            && self.rotation == RotationReadiness::NotReadYet
    }

    /// Nothing is open, and the wallet has nothing of the two.
    fn open_at(read_to: u64) -> Self {
        Self {
            read_to: Some(read_to),
            older_goes: true,
            first_pays: true,
            rotation: RotationReadiness::NothingToFollow,
        }
    }

    /// Nothing is open, and the wallet tracks a request Alice sent.
    fn sent_already(&self) -> bool {
        self.read_to.is_some()
            && !self.older_goes
            && !self.first_pays
            && self.rotation == RotationReadiness::Possible
    }
}

impl Fixture {
    async fn gates(&self) -> Gates {
        let wallet = self.wallet.identity();
        let (alice, xavier) = (&self.alice.id, &self.xavier.id);
        let asked_for = RequestAskedFor::First { sent_before: None };
        let evidence = RequestEvidence {
            asked_for: &asked_for,
            saved: &[],
            settled_at_height: 0,
        };
        let first_pays = matches!(
            wallet
                .judge_key_exchange_request(alice, xavier, &evidence)
                .await,
            Ok(KeyExchangeRequestVerdict::Pays { .. })
        );
        let latest = wallet
            .latest_contact_requests(alice, &[*xavier], &KeyExchangePayments::default())
            .await
            .expect("an identity of the wallet")[0];
        let info = wallet.core.ledger().read().await.unwrap();
        let managed = info.identity_manager.managed_identity(alice).unwrap();
        Gates {
            read_to: requests_read_with(managed, xavier).unwrap(),
            older_goes: refuse_older_request_behind_key_exchange(
                managed,
                &self.xavier.identity(),
                0,
            )
            .is_ok(),
            first_pays,
            rotation: latest.rotation,
        }
    }

    /// Reads once, or twice where the first one meets an entry it cannot judge, as a sync does.
    async fn sync(
        &self,
        source: &dyn PrivateContactRequestV2Source,
    ) -> PrivateContactRequestV2SyncReport {
        self.wallet
            .identity()
            .sync_private_contact_requests_v2_from(source, &self.source, &self.crypto)
            .await
            .expect("read")
    }

    /// A request from Alice's other device to Xavier, at `counter`.
    fn other_device_sends(&self, counter: u64) -> Vec<u8> {
        let request = request(counter as u8 + 1);
        let keys = ContactRequestV2Keys::derive(&self.alice.recovery_secret);
        let payload = request.to_payload(&dashpay_contract().unwrap()).unwrap();
        let salt = keys.entry_salt(
            &self.exchange.exchange_id,
            self.exchange.bucket,
            counter,
            &sha256::Hash::hash(&payload).to_byte_array(),
        );
        seal_with_salt(&self.exchange, &self.alice.id, counter, &request, salt)
    }

    /// A request between two others, in the same bucket.
    fn of_another_pair(&self) -> Vec<u8> {
        let (one, other) = (
            Party::new(0xD1, &[(5, 0x51)]),
            Party::new(0xD2, &[(5, 0x52)]),
        );
        let mut exchange = one.write_to(&other, 5, 9);
        exchange.bucket = self.exchange.bucket;
        seal(&exchange, &one.id, 0, &request(9))
    }

    /// How many reads the calls made since `before`.
    fn reads_since(&self, requests: &TestRequestSource, before: usize) -> usize {
        requests.pages_read()[before..]
            .iter()
            .filter(|(bucket, _)| *bucket == self.bucket())
            .count()
    }
}

/// Runs `future` past one lock, or one answer it waits for, at a time: what each could be dropped at,
/// were the lock taken. The runtime lets a task get through 128 of those before it yields, so all but
/// one of them are used up first. Where the next is a free lock, `future` holds it when this returns.
pub(crate) async fn one_step<F: Future>(future: &mut Pin<Box<F>>) -> Poll<F::Output> {
    tokio::task::yield_now().await;
    for _ in 0..127 {
        let _ = tokio::task::consume_budget().now_or_never();
    }
    futures::poll!(future.as_mut())
}

/// A read stops at an entry whose exchanges it has not read to: the request of Alice's other device. The
/// next one asks a node behind that block, which shows nothing. No gate takes that for a bucket with
/// nothing in it. A node that has the block opens it.
#[tokio::test]
async fn should_stay_shut_when_a_node_behind_does_not_show_what_was_left() {
    let fixture = Fixture::new(READ_TO).await;
    let nothing = TestRequestSource::new();
    fixture.sync(&nothing).await;
    assert!(fixture.gates().await.older_goes);

    let mut requests = TestRequestSource::new();
    requests.proved_at = READ_TO + 1;
    requests.append_at(fixture.bucket(), READ_TO + 1, fixture.other_device_sends(0));
    let report = fixture.sync(&requests).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert!(fixture.gates().await.shut());

    let mut behind = TestRequestSource::new();
    behind.proved_at = READ_TO;
    let report = fixture.sync(&behind).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert!(fixture.gates().await.shut());

    *fixture.source.counts_proved_at.lock().unwrap() = READ_TO + 1;
    let report = fixture.sync(&requests).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert!(fixture.gates().await.sent_already());
}

/// A read is dropped at every point it waits at, one after the other. What it had saved by then keeps
/// every gate shut that the whole read shuts, and the next read opens them as the whole one does. So
/// does one dropped while some pages of a group have answered and others have not.
#[tokio::test]
async fn should_leave_no_gate_open_that_the_whole_read_shuts_wherever_it_is_dropped() {
    for theirs in [false, true] {
        let mut dropped_with_something_saved = 0;
        for steps in 0.. {
            let mut fixture = Fixture::new(READ_TO).await;
            let nothing = TestRequestSource::new();
            fixture.sync(&nothing).await;
            assert!(fixture.gates().await.first_pays);
            let before = fixture.book().await;

            // A new exchange of the two, and two requests under the one they had, each on its own page
            let exchange = fixture.xavier.write_to(&fixture.alice, 5, 2);
            fixture.source.append_exchange_at(&exchange, READ_TO + 1);
            *fixture.source.counts_proved_at.lock().unwrap() = READ_TO + 5;
            let mut requests = TestRequestSource::new();
            requests.proved_at = READ_TO + 6;
            requests.page_size = 1;
            requests.in_flight.one_by_one = true.into();
            for counter in 0..2 {
                let entry = if theirs {
                    seal(&fixture.exchange, &fixture.xavier.id, counter, &request(3))
                } else {
                    fixture.other_device_sends(counter)
                };
                requests.append_at(fixture.bucket(), READ_TO + 2 + counter, entry);
            }

            let finished = {
                let wallet = fixture.wallet.identity();
                let mut reading = Box::pin(wallet.sync_private_contact_requests_v2_from(
                    &requests,
                    &fixture.source,
                    &fixture.crypto,
                ));
                let mut finished = false;
                for _ in 0..steps {
                    finished = one_step(&mut reading).await.is_ready();
                    if finished {
                        break;
                    }
                }
                finished
            };
            let gates = fixture.gates().await;
            let saved = fixture.book().await != before;
            if saved {
                dropped_with_something_saved += 1;
                assert!(!gates.older_goes, "{steps}: {gates:?}");
                assert!(
                    gates.shut() || finished_reading(theirs, &gates),
                    "{steps}: {gates:?}"
                );
            } else {
                assert!(gates.first_pays || gates.shut(), "{steps}: {gates:?}");
            }

            let events = RecordedEvents::default();
            let _recording = RecordingGuard::install(events.clone());
            fixture.sync(&requests).await;
            let gates = fixture.gates().await;
            let open = events.values_of("open");
            assert!(
                finished_reading(theirs, &gates),
                "{steps}: {gates:?} {open:?}"
            );
            if finished {
                break;
            }
        }
        assert!(dropped_with_something_saved > 10);
    }
}

/// What the gates say once everything is read and tracked: Alice sent Xavier one, or he sent her one,
/// which she answers through a key exchange.
fn finished_reading(theirs: bool, gates: &Gates) -> bool {
    if theirs {
        gates.read_to.is_some() && !gates.older_goes
    } else {
        gates.sent_already()
    }
}

/// An entry between the block the exchanges are counted at and the one the requests are proved at is
/// not judged by the first read of a call. The second one judges it, and finds nothing of Alice's.
#[tokio::test]
async fn should_be_open_after_one_more_read_past_an_entry_it_could_not_judge() {
    let fixture = Fixture::new(READ_TO).await;
    *fixture.source.blocks_per_count.lock().unwrap() = 1;
    let mut requests = TestRequestSource::new();
    requests.append_at(fixture.bucket(), READ_TO + 1, fixture.of_another_pair());
    let ahead = OneBlockAhead {
        fixture: &fixture,
        requests: &requests,
    };

    let report = fixture.sync(&ahead).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(report.entries_not_yet, 0);
    assert_eq!(fixture.reads_since(&requests, 0), 2);
    assert_eq!(fixture.gates().await, Gates::open_at(READ_TO + 1));
}

/// Such an entry in every block costs a call one more read, each time, and no more.
#[tokio::test]
async fn should_be_open_after_two_reads_with_a_new_entry_in_every_block() {
    let fixture = Fixture::new(READ_TO).await;
    *fixture.source.blocks_per_count.lock().unwrap() = 1;
    let mut requests = TestRequestSource::new();
    for block in 1..20 {
        requests.append_at(fixture.bucket(), READ_TO + block, fixture.of_another_pair());
    }
    let ahead = OneBlockAhead {
        fixture: &fixture,
        requests: &requests,
    };

    for call in 0..6u64 {
        let before = requests.pages_read().len();
        let report = fixture.sync(&ahead).await;
        assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
        assert_eq!(fixture.reads_since(&requests, before), 2, "{call}");
        // As of the first read of the call, which counts at two blocks further each time
        let first_counted_at = READ_TO + 1 + 2 * call;
        assert_eq!(fixture.gates().await, Gates::open_at(first_counted_at));
    }
}

/// The entry the first read cannot judge is the request of Alice's other device. The call ends with it
/// tracked: nothing is paid for a second one, and none of an older type goes.
#[tokio::test]
async fn should_find_the_request_of_another_device_that_the_first_read_could_not_judge() {
    let fixture = Fixture::new(READ_TO).await;
    *fixture.source.blocks_per_count.lock().unwrap() = 1;
    let mut requests = TestRequestSource::new();
    requests.append_at(fixture.bucket(), READ_TO + 1, fixture.other_device_sends(0));
    let ahead = OneBlockAhead {
        fixture: &fixture,
        requests: &requests,
    };

    let report = fixture.sync(&ahead).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(report.requests_opened, 1);
    assert!(fixture.gates().await.sent_already());
}

/// A request that arrives between the two reads of a call came after the call began. The call answers
/// as if it had not: for no block past what its first read counted. The next one finds it.
#[tokio::test]
async fn should_answer_as_of_the_first_read_for_what_arrives_between_the_two() {
    let fixture = Fixture::new(READ_TO).await;
    *fixture.source.blocks_per_count.lock().unwrap() = 1;
    let mut requests = TestRequestSource::new();
    requests.append_at(fixture.bucket(), READ_TO + 1, fixture.of_another_pair());
    requests.append_at(fixture.bucket(), READ_TO + 2, fixture.other_device_sends(0));
    let ahead = OneBlockAhead {
        fixture: &fixture,
        requests: &requests,
    };

    let report = fixture.sync(&ahead).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(report.requests_opened, 0);
    assert_eq!(fixture.gates().await, Gates::open_at(READ_TO + 1));

    let report = fixture.sync(&ahead).await;
    assert_eq!(report.requests_opened, 1);
    assert!(fixture.gates().await.sent_already());
}

/// What the second read can judge it takes, also where that arrived after the first one.
#[tokio::test]
async fn should_take_what_the_second_read_can_judge() {
    let fixture = Fixture::new(READ_TO).await;
    let mut first = TestRequestSource::new();
    first.proved_at = READ_TO + 1;
    first.append_at(fixture.bucket(), READ_TO + 1, fixture.of_another_pair());
    let read = fixture
        .wallet
        .identity()
        .read_private_contact_requests_v2(&first, &fixture.source, &fixture.crypto, None)
        .await
        .expect("read");
    assert!(read.reads_on);

    let mut second = first;
    second.proved_at = READ_TO + 3;
    second.append_at(fixture.bucket(), READ_TO + 2, fixture.other_device_sends(0));
    *fixture.source.counts_proved_at.lock().unwrap() = READ_TO + 3;
    fixture
        .wallet
        .identity()
        .read_private_contact_requests_v2(&second, &fixture.source, &fixture.crypto, Some(&read))
        .await
        .expect("read");
    let gates = fixture.gates().await;
    assert!(gates.sent_already());
    assert_eq!(gates.read_to, Some(READ_TO + 3), "nothing is left");
}

/// The second read counts the exchanges on a node that does not have the block of the entry the first
/// one left. The gates stay shut, and the report says that reading again now does not help. The next
/// call, on a node that has it, opens them.
#[tokio::test]
async fn should_stay_shut_while_the_exchanges_are_counted_before_what_was_left() {
    let fixture = Fixture::new(READ_TO).await;
    let mut requests = TestRequestSource::new();
    requests.proved_at = READ_TO + 1;
    requests.append_at(fixture.bucket(), READ_TO + 1, fixture.of_another_pair());

    let report = fixture.sync(&requests).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert_eq!(fixture.reads_since(&requests, 0), 2);
    assert!(fixture.gates().await.shut());

    *fixture.source.counts_proved_at.lock().unwrap() = READ_TO + 1;
    let report = fixture.sync(&requests).await;
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(fixture.gates().await, Gates::open_at(READ_TO + 1));
}

/// Entries between the two that tracking finds to be no request of theirs are dealt with, and keep
/// nothing shut: one in Alice's direction that she did not write, and one that is no request.
#[tokio::test]
async fn should_not_stay_shut_for_an_entry_that_is_no_request_of_theirs() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut requests = TestRequestSource::new();
    let not_hers = seal(&fixture.exchange, &fixture.alice.id, 0, &request(1));
    let no_request = seal_payload(&fixture.exchange, &fixture.xavier.id, 0, &[0xFF; 40]);
    for entry in [not_hers, no_request] {
        requests.append_at(fixture.bucket(), REQUESTED_AT, entry);
    }

    let report = fixture.sync(&requests).await;
    assert_eq!((report.requests_opened, report.requests_rejected), (1, 1));
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(fixture.gates().await, Gates::open_at(COUNTS_PROVED_AT));
}

/// A read saves the request of Alice's other device, and the app ends before it is tracked. The start
/// after that reads to the end, and finds nothing new: what it has stored is open until it is tracked,
/// also where the signer gives no key to tell whose it is.
#[tokio::test]
async fn should_stay_shut_after_a_start_until_a_stored_request_is_tracked() {
    let ended = Fixture::new(COUNTS_PROVED_AT).await;
    let mut requests = TestRequestSource::new();
    requests.append_at(ended.bucket(), REQUESTED_AT, ended.other_device_sends(0));
    ended.crypto.store().withholds_request_keys = true;
    ended.read(&requests).await.expect_err("no keys");
    let stored = ended.book().await;
    assert_eq!(stored.private_contact_requests_v2().len(), 1);

    let started = Fixture::new(COUNTS_PROVED_AT).await;
    {
        let wallet = started.wallet.identity();
        let mut info = wallet.core.ledger().write().await.unwrap();
        let alice = info
            .identity_manager
            .managed_identity_mut(&started.alice.id)
            .unwrap();
        *alice.key_exchanges_mut() = stored;
    }
    started.crypto.store().key = ended.crypto.store().key;
    assert!(started.gates().await.shut(), "nothing is read yet");

    started.crypto.store().withholds_request_keys = true;
    started.read(&requests).await.expect_err("no keys");
    assert!(started.gates().await.shut(), "read to the end, not tracked");

    started.crypto.store().withholds_request_keys = false;
    let report = started.sync(&requests).await;
    assert_eq!(report.entries_read, 0, "it is taken from what was stored");
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert!(started.gates().await.sent_already());
}

/// Everything was read. Then a read keeps the request of Alice's other device and cannot track it: the
/// signer gives no key to tell whose it is, or the host does not store the contact. No gate goes by what
/// was read before, and a host is not told that another one can be sent. The next read tracks it.
#[tokio::test]
async fn should_shut_while_a_request_that_was_read_is_not_tracked() {
    for signer_locked in [true, false] {
        let fixture = Fixture::new(READ_TO).await;
        fixture.sync(&TestRequestSource::new()).await;
        assert!(fixture.gates().await.first_pays);
        *fixture.source.counts_proved_at.lock().unwrap() = READ_TO + 1;
        let mut requests = TestRequestSource::new();
        requests.proved_at = READ_TO + 1;
        requests.append_at(fixture.bucket(), READ_TO + 1, fixture.other_device_sends(0));
        if signer_locked {
            fixture.crypto.store().withholds_request_keys = true;
            fixture.read(&requests).await.expect_err("no keys");
            fixture.crypto.store().withholds_request_keys = false;
        } else {
            // The page is kept, and what is made of it is not: the store refuses from the first page
            // on that is asked for after the request's was kept, which is of the next group
            let persister = Arc::clone(&fixture.persister);
            let buckets = fixture.buckets();
            let later = buckets
                .chunks(MAX_BUCKET_PAGES_IN_FLIGHT)
                .skip_while(|group| !group.contains(&fixture.bucket()))
                .nth(1)
                .expect("a later group")[0];
            let refuse = move || persister.fail_next_store(PersistenceErrorKind::Transient);
            *requests.on_page.lock().unwrap() = Some(((later, 0), Box::new(refuse)));
            let report = fixture.sync(&requests).await;
            assert_eq!(report.unpersisted_identities, [fixture.alice.id]);
            assert_eq!(report.disposition, KeyExchangeReadDisposition::ReadAgain);
        }
        assert_eq!(fixture.book().await.private_contact_requests_v2().len(), 1);
        assert!(fixture.gates().await.shut(), "{signer_locked}");

        fixture.sync(&requests).await;
        assert!(fixture.gates().await.sent_already(), "{signer_locked}");
    }
}

/// The store refuses the very page a request is on. The wallet keeps nothing of it but the block it
/// owes: every gate is shut, however many pages were asked for with it, until a later read keeps it.
#[tokio::test]
async fn should_shut_when_the_page_of_a_request_is_not_stored() {
    for pages_in_flight in GROUPS {
        let fixture = Fixture::new(READ_TO).await;
        fixture.sync(&TestRequestSource::new()).await;
        assert!(fixture.gates().await.first_pays);
        *fixture.source.counts_proved_at.lock().unwrap() = READ_TO + 1;
        let mut requests = TestRequestSource::new();
        requests.proved_at = READ_TO + 1;
        requests.append_at(fixture.bucket(), READ_TO + 1, fixture.other_device_sends(0));

        fixture.refuse_the_store_after_page(&requests, 0, PersistenceErrorKind::Transient);
        let refused = fixture.read_in_groups(&requests, pages_in_flight).await;
        refused.expect_err("not stored");
        assert_eq!(fixture.book().await.private_contact_requests_v2().len(), 0);
        assert!(fixture.gates().await.shut(), "{pages_in_flight}");

        fixture.sync(&requests).await;
        assert!(fixture.gates().await.sent_already(), "{pages_in_flight}");
    }
}

/// Entries in several buckets that the first read of a call cannot judge, and one that the second
/// cannot either. However many pages are asked for at once, both reads keep the same, owe the same and
/// answer the same, and so do the calls after it, to the one that leaves nothing.
#[tokio::test]
async fn should_owe_the_same_whatever_number_of_pages_is_in_flight() {
    let mut one_at_a_time = None;
    for pages_in_flight in GROUPS {
        let fixture = Fixture::new(READ_TO).await;
        *fixture.source.blocks_per_count.lock().unwrap() = 3;
        let mut requests = TestRequestSource::new();
        requests.in_flight.latest_first = true.into();
        requests.page_size = 2;
        requests.append_at(fixture.bucket(), READ_TO, fixture.other_device_sends(0));
        requests.append_at(fixture.bucket(), READ_TO + 1, fixture.of_another_pair());
        requests.append_at(fixture.bucket(), READ_TO + 2, fixture.of_another_pair());
        let buckets = fixture.buckets();
        for (index, bucket) in buckets.iter().copied().enumerate() {
            // Later buckets at earlier blocks, none of them before its last entry. All are past the
            // exchanges of the first calls
            let proved_at = READ_TO + 40 - index as u64;
            requests.proved_at_of.insert(bucket, proved_at);
            if index % 4 == 0 {
                requests.append_at(bucket, READ_TO + 3, fixture.of_another_pair());
            }
        }
        let last = *buckets.last().expect("buckets");
        requests.append_at(last, READ_TO + 9, fixture.of_another_pair());

        let mut found = Vec::new();
        loop {
            let report = fixture.read_in_groups(&requests, pages_in_flight).await;
            let read_to = {
                let handle = fixture.wallet.identity();
                let info = handle.core.ledger().read().await.unwrap();
                let managed = info.identity_manager.managed_identity(&fixture.alice.id);
                managed.expect("held").key_exchange_requests_read().clone()
            };
            let book = without_wraps(fixture.book().await);
            let kept = pages_kept(&fixture.persister);
            let report = report.expect("read");
            let disposition = report.disposition;
            found.push((report, book, kept, read_to));
            if disposition == KeyExchangeReadDisposition::Complete {
                break;
            }
            assert!(found.len() < 20, "{pages_in_flight}: never complete");
        }
        assert!(found.len() > 2, "{}", found.len());
        assert!(fixture.gates().await.sent_already());
        let mut pages = requests.pages_read();
        pages.sort_unstable();
        pages.dedup();
        let found = (found, pages);
        assert_eq!(
            *one_at_a_time.get_or_insert_with(|| found.clone()),
            found,
            "{pages_in_flight}"
        );
    }
}

/// The pages of one bucket are proved at different blocks, the more so as other buckets are processed
/// between them. The bucket is read to the latest of those blocks where every entry any of them proved
/// was served, and is open otherwise.
#[tokio::test]
async fn should_read_a_bucket_to_the_latest_block_its_pages_are_proved_at() {
    for pages_in_flight in GROUPS {
        for (first, later, read_to) in [
            (2, 5, Some(5)),
            (5, 2, Some(5)),
            // The first page shows one entry, and that is all its proof has
            (1, 5, Some(1)),
            // The second is of a node that does not have the second entry yet
            (5, 1, None),
        ] {
            let case = format!("{pages_in_flight}: {first} {later}");
            let fixture = Fixture::new(READ_TO + 10).await;
            let mut requests = TestRequestSource::new();
            requests.page_size = 1;
            requests.append_at(fixture.bucket(), READ_TO + 1, fixture.other_device_sends(0));
            requests.append_at(fixture.bucket(), READ_TO + 2, fixture.other_device_sends(1));
            let nodes = FirstAndLaterPages {
                requests: &requests,
                proved_at: [READ_TO + first, READ_TO + later],
            };
            let report = fixture.read_in_groups(&nodes, pages_in_flight).await;
            let gates = fixture.gates().await;
            assert_eq!(
                gates.read_to,
                read_to.map(|block| READ_TO + block),
                "{case}"
            );
            let expected = if read_to.is_some() {
                KeyExchangeReadDisposition::Complete
            } else {
                KeyExchangeReadDisposition::Blocked
            };
            assert_eq!(report.expect("read").disposition, expected, "{case}");
            assert_eq!(gates.shut(), read_to.is_none(), "{case}");
        }
    }
}

/// The log says in counts alone why something is open. Which identity, and in which bucket, is in a
/// debug line.
#[tokio::test]
async fn should_log_why_something_is_open_in_counts_and_of_whom_only_at_debug() {
    let fixture = Fixture::new(COUNTS_PROVED_AT).await;
    let mut requests = TestRequestSource::new();
    requests.append_at(
        fixture.bucket(),
        REQUESTED_AT,
        seal(&fixture.exchange, &fixture.xavier.id, 0, &request(1)),
    );
    fixture.wallet.identity().forget_key_exchange_wrapping_key();
    fixture.crypto.store().locked = true;
    let events = RecordedEvents::default();
    let _recording = RecordingGuard::install(events.clone());
    fixture.sync(&requests).await;

    for (count, identities) in [
        ("identities_open", "1"),
        ("identities_with_exchanges_open", "0"),
        ("identities_with_requests_open", "1"),
        ("identities_with_requests_untracked", "0"),
    ] {
        assert_eq!(events.values_of(count), [identities], "{count}");
    }
    let named = "an identity's contact requests are not all read";
    let levels: Vec<_> = events
        .entries()
        .into_iter()
        .filter_map(|(level, message)| (message == named).then_some(level))
        .collect();
    assert_eq!(levels, [tracing::Level::DEBUG]);
    let alice = format!("{}", fixture.alice.id);
    assert_eq!(events.values_of("identity"), [alice]);
    let bucket = format!("{{Bucket({})}}", fixture.bucket());
    assert_eq!(events.values_of("open"), [bucket]);
}
