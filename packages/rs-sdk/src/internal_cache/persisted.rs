//! Batches a caller keeps across restarts, read back before this SDK hands out an
//! identity-contract nonce, so none of a batch that may still execute is handed out again.
use super::{IdentityContractPair, NonceCache};
use crate::platform::transition::broadcast::track_admission;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use async_trait::async_trait;
use dpp::prelude::Identifier;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The nonces a batch signed earlier reserved, as its caller keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedBatchNonces {
    /// The batch's intent id, the id of its first attempt.
    pub intent_id: [u8; 32],
    /// The identity that signed the batch.
    pub identity_id: Identifier,
    /// The nonces the batch reserved, per contract.
    pub ranges: BTreeMap<Identifier, RangeInclusive<u64>>,
    /// What the SDK said last of the batch's sends
    /// ([`BatchIntent::refused_on_arrival`](crate::platform::transition::batch::BatchIntent::refused_on_arrival),
    /// [`Sdk::resend_persisted_batch`]): every one ended in a node's refusal on arrival, so no
    /// node admitted the batch, and its first nonce is lent while no intent of it is held
    /// ("Batches no node admitted" on the nonce cache). `false` when a node may hold it, and when that is not known.
    pub refused_on_arrival: bool,
}

/// Where a caller keeps the batches it signed until proofs resolve them, read by this SDK
/// before it hands out an identity-contract nonce ([`Sdk::register_persisted_batch_source`]).
#[async_trait]
pub trait PersistedBatchNonceSource: Send + Sync {
    /// Every batch kept here that is not resolved yet.
    async fn unresolved_batch_nonces(&self) -> Result<Vec<PersistedBatchNonces>, Error>;
}

struct RegisteredSource {
    source: Arc<dyn PersistedBatchNonceSource>,
    restored: bool,
}

/// The registered sources, and whether each one was read.
#[derive(Default)]
pub(super) struct PersistedBatchSources {
    sources: Mutex<Vec<RegisteredSource>>,
    /// One reading at a time, so concurrent allocations wait for it instead of reading the
    /// same source again.
    reading: tokio::sync::Mutex<()>,
}

/// A registered source not read yet, so no identity-contract nonce may be handed out.
pub(super) struct UnreadSource;

/// The registered sources, every one of them read, held: no source is registered until this
/// is dropped.
pub(super) struct RestoredSources<'a> {
    _sources: MutexGuard<'a, Vec<RegisteredSource>>,
}

/// The data address of `source`, the same for every `Arc` of one source.
fn address(source: &Arc<dyn PersistedBatchNonceSource>) -> *const () {
    Arc::as_ptr(source) as *const ()
}

impl PersistedBatchSources {
    /// The sources. A change under the lock is a single push or flag, so a holder that
    /// panicked left the list whole and its lock is taken over. Taken last: no other lock is
    /// taken under it.
    fn lock(&self) -> MutexGuard<'_, Vec<RegisteredSource>> {
        self.sources.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl NonceCache {
    pub(crate) fn register_persisted_batch_source(
        &self,
        source: Arc<dyn PersistedBatchNonceSource>,
    ) {
        let mut sources = self.persisted_sources.lock();
        if sources
            .iter()
            .any(|registered| address(&registered.source) == address(&source))
        {
            return;
        }
        sources.push(RegisteredSource {
            source,
            restored: false,
        });
    }

    /// The registered sources, held, when every one was read; `None` while one is not. Each
    /// allocator takes them after its last restore, under the lock it hands a nonce out under
    /// and the one pins are written under, and holds them until its nonce is handed out: a
    /// source registered before is read and its batches pinned before any nonce is handed
    /// out, and one registered after waits until that nonce is.
    pub(super) fn lock_restored_persisted_sources(&self) -> Option<RestoredSources<'_>> {
        let sources = self.persisted_sources.lock();
        if sources.iter().all(|registered| registered.restored) {
            Some(RestoredSources { _sources: sources })
        } else {
            None
        }
    }

    /// Pin the unresolved batches of every registered source not read yet, including one
    /// registered while another is read: this returns `Ok` only once none is left unread.
    /// Every unread source is read even when one of them fails; the call then fails with the
    /// first error, and the sources that failed are read again by the next one.
    pub(crate) async fn restore_persisted_batches(&self) -> Result<(), Error> {
        let _reading = self.persisted_sources.reading.lock().await;
        loop {
            let unread: Vec<_> = self
                .persisted_sources
                .lock()
                .iter()
                .filter(|registered| !registered.restored)
                .map(|registered| Arc::clone(&registered.source))
                .collect();
            if unread.is_empty() {
                return Ok(());
            }
            let mut failure = None;
            for source in unread {
                let batches = match source.unresolved_batch_nonces().await {
                    Ok(batches) => batches,
                    Err(error) => {
                        failure.get_or_insert(error);
                        continue;
                    }
                };
                for batch in &batches {
                    self.pin_persisted_batch(batch);
                }
                let mut sources = self.persisted_sources.lock();
                if let Some(registered) = sources
                    .iter_mut()
                    .find(|registered| address(&registered.source) == address(&source))
                {
                    registered.restored = true;
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
    }
}

impl Sdk {
    /// Read `source` before this SDK hands out the next identity-contract nonce, to a batch
    /// or to a single transition, and pin the nonces of every unresolved batch it keeps
    /// ([`Sdk::pin_persisted_batch_nonces`]): after a restart a batch that may still execute
    /// keeps its nonces whatever is signed first. An allocation under way reads it too, unless
    /// it is already handing its nonce out: the registration then waits until it has. Until
    /// the source is read, every such allocation reads it and fails with its error.
    /// Registering a source again changes nothing; the SDK keeps it for its own life.
    pub fn register_persisted_batch_source(&self, source: Arc<dyn PersistedBatchNonceSource>) {
        self.nonce_cache.register_persisted_batch_source(source);
    }

    /// Read every registered source not read yet now, instead of at the next allocation.
    pub async fn restore_persisted_batch_nonces(&self) -> Result<(), Error> {
        self.nonce_cache.restore_persisted_batches().await
    }

    /// Send `raw` again, the exact bytes of an attempt of `batch`, a batch signed earlier and
    /// kept by the caller ([`Sdk::broadcast_raw_in_version`]), and say in
    /// `batch.refused_on_arrival` what is then known of all its sends. From the start of this
    /// one a node may hold the batch, so its first nonce is lent no more. It is again only
    /// when this send ended in a definite refusal on arrival and so did every earlier one:
    /// pass `batch` as it was kept, since one that came in with `refused_on_arrival` `false`,
    /// with no handle in this process that knows better, stays so. A caller that keeps `batch`
    /// across restarts writes `false` down before it calls this, and the answer after.
    pub async fn resend_persisted_batch(
        &self,
        batch: &mut PersistedBatchNonces,
        raw: &RawStateTransition,
        settings: Option<PutSettings>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let cache = &self.nonce_cache;
        cache.pin_persisted_batch(batch);
        let keys: Vec<_> = batch
            .ranges
            .keys()
            .map(|contract_id| IdentityContractPair {
                identity_id: batch.identity_id,
                contract_id: *contract_id,
            })
            .collect();
        batch.refused_on_arrival = false;
        for key in &keys {
            cache.send_started(batch.intent_id, *key);
        }
        let mut possibly_admitted = false;
        let sent = track_admission(
            &mut possibly_admitted,
            self.broadcast_raw_in_version(raw, settings, platform_version),
        )
        .await;
        if !possibly_admitted {
            for key in &keys {
                cache.send_refused(batch.intent_id, *key);
            }
            batch.refused_on_arrival = !keys.is_empty()
                && keys
                    .iter()
                    .all(|key| cache.refused_on_arrival(batch.intent_id, *key));
        }
        sent
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use drive_proof_verifier::types::IdentityContractNonceFetcher;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    const IDENTITY: Identifier = Identifier::new([41; 32]);
    const CONTRACT: Identifier = Identifier::new([42; 32]);

    /// A store holding one unresolved batch of `CONTRACT`, which fails its first `failures`
    /// reads.
    struct Store {
        failures: AtomicUsize,
        reads: AtomicUsize,
        batch: PersistedBatchNonces,
    }

    impl Store {
        /// A store whose batch `intent_id` holds `nonces`.
        fn holding(intent_id: [u8; 32], nonces: RangeInclusive<u64>) -> Self {
            Self {
                failures: AtomicUsize::new(0),
                reads: AtomicUsize::new(0),
                batch: PersistedBatchNonces {
                    intent_id,
                    identity_id: IDENTITY,
                    ranges: BTreeMap::from([(CONTRACT, nonces)]),
                    refused_on_arrival: false,
                },
            }
        }
    }

    impl Default for Store {
        /// A store whose batch holds nonces 1 and 2.
        fn default() -> Self {
            Self::holding([43; 32], 1..=2)
        }
    }

    #[async_trait]
    impl PersistedBatchNonceSource for Store {
        async fn unresolved_batch_nonces(&self) -> Result<Vec<PersistedBatchNonces>, Error> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self
                .failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(Error::Generic("the store is busy".into()));
            }
            Ok(vec![self.batch.clone()])
        }
    }

    /// A fresh SDK, as after a restart: Platform has stored no nonce of the pair yet.
    async fn restarted() -> Sdk {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let mut mock = sdk.clone();
        mock.mock()
            .expect_fetch(
                (IDENTITY, CONTRACT),
                Option::<IdentityContractNonceFetcher>::None,
            )
            .await
            .unwrap();
        sdk
    }

    #[tokio::test]
    async fn should_hold_a_kept_batch_from_the_first_single_nonce_after_a_restart() {
        let sdk = restarted().await;
        sdk.register_persisted_batch_source(Arc::new(Store::default()));
        // The first allocation after the restart is a single transition, not a batch.
        let nonce = sdk
            .get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
            .await
            .unwrap();
        assert_eq!(nonce, 3, "nonces 1 and 2 belong to the kept batch");
    }

    #[tokio::test]
    async fn should_hand_out_no_nonce_until_a_registered_store_is_read() {
        let sdk = restarted().await;
        let store = Arc::new(Store {
            failures: AtomicUsize::new(1),
            ..Default::default()
        });
        sdk.register_persisted_batch_source(store.clone());
        assert!(sdk
            .get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
            .await
            .is_err());
        assert_eq!(
            sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
                .await
                .unwrap(),
            3
        );
    }

    /// A store keeping nothing whose read waits, once it started, until it is let go.
    #[derive(Default)]
    struct Paused {
        reading: tokio::sync::Notify,
        released: tokio::sync::Notify,
    }

    #[async_trait]
    impl PersistedBatchNonceSource for Paused {
        async fn unresolved_batch_nonces(&self) -> Result<Vec<PersistedBatchNonces>, Error> {
            self.reading.notify_one();
            self.released.notified().await;
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn should_read_a_store_registered_while_another_is_read_before_any_nonce() {
        let sdk = restarted().await;
        let paused = Arc::new(Paused::default());
        sdk.register_persisted_batch_source(paused.clone());
        let allocation = tokio::spawn({
            let sdk = sdk.clone();
            async move {
                sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
                    .await
            }
        });
        // While the allocation reads the first store, a store keeping a batch is registered.
        paused.reading.notified().await;
        let store = Arc::new(Store::default());
        sdk.register_persisted_batch_source(store.clone());
        paused.released.notify_one();
        assert_eq!(
            allocation.await.unwrap().unwrap(),
            3,
            "nonces 1 and 2 belong to the batch of the store registered during the read"
        );
        assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    }

    // On the single-threaded test runtime, one yield runs a spawned allocation until it waits
    // on the lock the test holds: with no store registered its restore returns at once.

    #[tokio::test]
    async fn should_read_a_store_registered_during_the_nonce_read_before_a_single_nonce() {
        let sdk = restarted().await;
        let network = sdk.mock_dapi().lock().await;
        let allocation = tokio::spawn({
            let sdk = sdk.clone();
            async move {
                sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
                    .await
            }
        });
        // The allocation found no store to read and waits on its nonce read.
        tokio::task::yield_now().await;
        assert!(!allocation.is_finished());
        sdk.register_persisted_batch_source(Arc::new(Store::default()));
        drop(network);
        assert_eq!(
            allocation.await.unwrap().unwrap(),
            3,
            "nonces 1 and 2 belong to the batch of the store registered during the read"
        );
    }

    #[tokio::test]
    async fn should_read_a_store_registered_while_a_cached_single_nonce_waits() {
        let sdk = restarted().await;
        assert_eq!(
            sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
                .await
                .unwrap(),
            1
        );
        let entries = sdk.nonce_cache.contract_nonces.lock().await;
        let allocation = tokio::spawn({
            let sdk = sdk.clone();
            async move {
                sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
                    .await
            }
        });
        // The allocation found no store to read and waits on the cached nonce.
        tokio::task::yield_now().await;
        assert!(!allocation.is_finished());
        sdk.register_persisted_batch_source(Arc::new(Store::default()));
        drop(entries);
        assert_eq!(
            allocation.await.unwrap().unwrap(),
            3,
            "nonce 2 belongs to the batch of the store registered meanwhile"
        );
    }

    #[tokio::test]
    async fn should_read_a_store_registered_during_the_window_read_before_a_range() {
        let sdk = restarted().await;
        let network = sdk.mock_dapi().lock().await;
        let allocation = tokio::spawn({
            let sdk = sdk.clone();
            let key = IdentityContractPair {
                identity_id: IDENTITY,
                contract_id: CONTRACT,
            };
            async move {
                sdk.nonce_cache
                    .reserve_range(&sdk, key, 2)
                    .await
                    .map(|range| range.nonces.clone())
            }
        });
        // The allocation found no store to read and waits on its window read.
        tokio::task::yield_now().await;
        assert!(!allocation.is_finished());
        sdk.register_persisted_batch_source(Arc::new(Store::default()));
        drop(network);
        assert_eq!(
            allocation.await.unwrap().unwrap(),
            3..=4,
            "nonces 1 and 2 belong to the batch of the store registered during the read"
        );
    }

    #[tokio::test]
    async fn should_read_a_store_registered_while_a_range_waits_on_the_cached_nonces() {
        let sdk = restarted().await;
        let entries = sdk.nonce_cache.contract_nonces.lock().await;
        let allocation = tokio::spawn({
            let sdk = sdk.clone();
            let key = IdentityContractPair {
                identity_id: IDENTITY,
                contract_id: CONTRACT,
            };
            async move {
                sdk.nonce_cache
                    .reserve_range(&sdk, key, 2)
                    .await
                    .map(|range| range.nonces.clone())
            }
        });
        // The allocation found no store to read, read its window and waits on the cached
        // nonces, before it takes the locks it reserves under.
        tokio::task::yield_now().await;
        assert!(!allocation.is_finished());
        sdk.register_persisted_batch_source(Arc::new(Store::default()));
        drop(entries);
        assert_eq!(
            allocation.await.unwrap().unwrap(),
            3..=4,
            "nonces 1 and 2 belong to the batch of the store registered meanwhile"
        );
    }

    #[tokio::test]
    async fn should_hold_a_registration_until_the_allocation_under_way_hands_its_nonce_out() {
        let sdk = restarted().await;
        let key = IdentityContractPair {
            identity_id: IDENTITY,
            contract_id: CONTRACT,
        };
        // What a single-nonce allocation holds from its last look at the sources until its
        // nonce is in the cache; a range allocation holds the same locks until its range is
        // reserved.
        let allocating = sdk.nonce_cache.reservation_floor(key);
        assert!(allocating.is_ok(), "no store is registered yet");
        let (registered, registration) = mpsc::channel();
        let registering = std::thread::spawn({
            let sdk = sdk.clone();
            move || {
                sdk.register_persisted_batch_source(Arc::new(Store::default()));
                registered.send(()).unwrap();
            }
        });
        assert_eq!(
            registration.recv_timeout(Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout),
            "a store registered while a nonce is handed out waits until it is"
        );
        drop(allocating);
        registration.recv().unwrap();
        registering.join().unwrap();
        // Registered once that nonce was handed out: the next allocation reads the store first.
        assert!(sdk.nonce_cache.reservation_floor(key).is_err());
        assert_eq!(
            sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
                .await
                .unwrap(),
            3,
            "nonces 1 and 2 belong to the batch of the store registered meanwhile"
        );
    }

    #[tokio::test]
    async fn should_read_every_unread_store_when_one_fails() {
        let sdk = restarted().await;
        let failing = Arc::new(Store {
            failures: AtomicUsize::new(1),
            ..Store::holding([43; 32], 1..=1)
        });
        let store = Arc::new(Store::holding([44; 32], 1..=2));
        sdk.register_persisted_batch_source(failing.clone());
        sdk.register_persisted_batch_source(store.clone());
        let error = sdk.restore_persisted_batch_nonces().await.unwrap_err();
        assert!(
            matches!(&error, Error::Generic(message) if message == "the store is busy"),
            "{error:?}"
        );
        // The store after the failing one was read all the same.
        assert_eq!(store.reads.load(Ordering::SeqCst), 1);
        // Only the store that failed is read again.
        sdk.restore_persisted_batch_nonces().await.unwrap();
        assert_eq!(failing.reads.load(Ordering::SeqCst), 2);
        assert_eq!(store.reads.load(Ordering::SeqCst), 1);
        assert_eq!(
            sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
                .await
                .unwrap(),
            3,
            "nonce 2 stays with the batch of the store read beside the failing one"
        );
    }

    #[tokio::test]
    async fn should_read_a_registered_store_once() {
        let sdk = restarted().await;
        let store = Arc::new(Store::default());
        sdk.register_persisted_batch_source(store.clone());
        sdk.register_persisted_batch_source(store.clone());
        sdk.restore_persisted_batch_nonces().await.unwrap();
        sdk.get_identity_contract_nonce(IDENTITY, CONTRACT, true, None)
            .await
            .unwrap();
        assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    }
}
