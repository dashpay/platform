//! State-transition stream watcher for DashPay and platform-address sync.
//!
//! Keeps one subscription open over watched DashPay contact-request recipients
//! (and, when opt-in via [`StateTransitionWatch::set_stream_platform_addresses`],
//! platform addresses), verifies matches locally against resolved filters, wakes
//! matching coordinators, slows their timers to a 2-minute backstop while
//! streaming, and falls back to normal polling whenever the stream drops.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::{ThreadRegistry, WorkerConfig};
use dash_sdk::dapi_grpc::Message;
use dash_sdk::dash_platform_queries::subscriptions::{
    subscribe_request, DocumentAction, DocumentActionMatch, DocumentFilter, ResolvedFilters, Role,
    StateTransitionFilter, MAX_ACTIONS_PER_DOCUMENT_FILTER, MAX_ADDRESSES_PER_FILTER, MAX_FILTERS,
};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::data_contracts::SystemDataContract;
use dash_sdk::dpp::platform_value::Value;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::subscriptions::SubscriptionEvent;
use dash_sdk::Sdk;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::error::PlatformWalletError;
use crate::manager::dashpay_sync::DashPaySyncManager;
use crate::manager::platform_address_sync::PlatformAddressSyncManager;
use crate::manager::sync_loop::{StreamTrigger, SyncCoordinator};
use crate::manager::{coordinator_worker_config, WalletWorker};
use crate::wallet::identity::network::dashpay_contract;
use crate::wallet::platform_addresses::platform_payment_account_candidate_addresses;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

const RECHECK_INTERVAL: Duration = Duration::from_secs(15);
const FIRST_RESUBSCRIBE_DELAY: Duration = Duration::from_secs(5);
const MAX_RESUBSCRIBE_DELAY: Duration = Duration::from_secs(600);
const CONTACT_REQUEST_RECIPIENT: &str = "toUserId";
const MAX_IN_VALUES: usize = 100;
const MAX_REQUEST_BYTES: usize = 112 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Covered {
    PlatformAddresses,
    DashPay,
}

const ALL_COVERED: [Covered; 2] = [Covered::PlatformAddresses, Covered::DashPay];

type Filters = Vec<(StateTransitionFilter, Covered)>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Watched {
    addresses: BTreeSet<PlatformAddress>,
    identities: BTreeSet<Identifier>,
}

impl Watched {
    /// Contact requests go first; addresses fill remaining filter/size budget
    /// atomically (omitted whole if they do not fit).
    fn filters(&self) -> Filters {
        let mut filters = Filters::new();
        for kind in [self.contact_request_filters(), self.address_filters()] {
            if kind.is_empty() {
                continue;
            }
            let mut with = filters.clone();
            with.extend(kind);
            if fits(&with) {
                filters = with;
            }
        }
        filters
    }

    fn contact_request_filters(&self) -> Filters {
        let ids: Vec<Identifier> = self.identities.iter().copied().collect();
        let actions: Vec<DocumentActionMatch> = ids
            .chunks(MAX_IN_VALUES)
            .map(|chunk| {
                DocumentActionMatch::new(DocumentAction::Create)
                    .with_new_document_where(recipient_in(chunk))
            })
            .collect();
        actions
            .chunks(MAX_ACTIONS_PER_DOCUMENT_FILTER)
            .map(|actions| {
                let filter = actions.iter().cloned().fold(
                    DocumentFilter::new(SystemDataContract::Dashpay.id())
                        .with_document_type("contactRequest"),
                    DocumentFilter::with_action,
                );
                (StateTransitionFilter::Documents(filter), Covered::DashPay)
            })
            .collect()
    }

    fn address_filters(&self) -> Filters {
        let addresses: Vec<PlatformAddress> = self.addresses.iter().copied().collect();
        addresses
            .chunks(MAX_ADDRESSES_PER_FILTER)
            .map(|chunk| {
                (
                    StateTransitionFilter::Addresses {
                        addresses: chunk.to_vec(),
                        role: Role::Any,
                    },
                    Covered::PlatformAddresses,
                )
            })
            .collect()
    }
}

fn fits(filters: &Filters) -> bool {
    let filters: Vec<StateTransitionFilter> =
        filters.iter().map(|(filter, _)| filter.clone()).collect();
    filters.len() <= MAX_FILTERS
        && subscribe_request(&filters, None)
            .is_ok_and(|request| request.encoded_len() <= MAX_REQUEST_BYTES)
}

fn recipient_in(ids: &[Identifier]) -> WhereClause {
    let (operator, value) = match ids {
        [id] => (WhereOperator::Equal, Value::from(*id)),
        _ => (
            WhereOperator::In,
            Value::Array(ids.iter().copied().map(Value::from).collect()),
        ),
    };
    WhereClause {
        field: CONTACT_REQUEST_RECIPIENT.to_string(),
        operator,
        value,
    }
}

/// Keeps a state-transition subscription over running DashPay and
/// platform-address coordinators, waking them on locally verified matches.
pub struct StateTransitionWatch {
    sdk: Arc<Sdk>,
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    address_sync: Arc<PlatformAddressSyncManager>,
    dashpay_sync: Arc<DashPaySyncManager>,
    registry: Arc<ThreadRegistry<WalletWorker>>,
    streaming: AtomicBool,
    stream_addresses: AtomicBool,
    stream_addresses_changed: Notify,
}

impl StateTransitionWatch {
    pub(crate) fn new(
        sdk: Arc<Sdk>,
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        address_sync: Arc<PlatformAddressSyncManager>,
        dashpay_sync: Arc<DashPaySyncManager>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Arc<Self> {
        let watch = Arc::new(Self {
            sdk,
            wallets,
            address_sync,
            dashpay_sync,
            registry,
            streaming: AtomicBool::new(false),
            stream_addresses: AtomicBool::new(false),
            stream_addresses_changed: Notify::new(),
        });
        for covered in ALL_COVERED {
            let weak = Arc::downgrade(&watch);
            watch.trigger(covered).on_loop_start(move || {
                if let Some(watch) = weak.upgrade() {
                    watch.start();
                }
            });
        }
        watch
    }

    pub fn is_running(&self) -> bool {
        self.registry.is_running(WalletWorker::StateTransitionWatch)
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming.load(Ordering::Acquire)
    }

    /// Opt in/out of streaming derived platform addresses (off by default
    /// because naming every derived address in one subscription reveals address
    /// linkage to the streamed nodes). Failed transitions affecting balances
    /// still surface on the 2-minute backstop pass.
    pub fn set_stream_platform_addresses(&self, enabled: bool) {
        if self.stream_addresses.swap(enabled, Ordering::AcqRel) != enabled {
            self.stream_addresses_changed.notify_one();
        }
    }

    pub fn streams_platform_addresses(&self) -> bool {
        self.stream_addresses.load(Ordering::Acquire)
    }

    pub(crate) fn start(self: Arc<Self>) {
        let handle = tokio::runtime::Handle::current();
        let config = WorkerConfig {
            stack_size: None,
            ..coordinator_worker_config()
        };
        let registry = Arc::clone(&self.registry);
        registry.start_thread(WalletWorker::StateTransitionWatch, config, move |cancel| {
            handle.block_on(self.run(cancel));
        });
    }

    fn trigger(&self, covered: Covered) -> &StreamTrigger {
        match covered {
            Covered::PlatformAddresses => self.address_sync.sync_loop().trigger(),
            Covered::DashPay => self.dashpay_sync.sync_loop().trigger(),
        }
    }

    fn runs(&self, covered: Covered) -> bool {
        match covered {
            Covered::PlatformAddresses => self.address_sync.is_running(),
            Covered::DashPay => self.dashpay_sync.is_running(),
        }
    }

    fn set_streamed(&self, covered: &BTreeSet<Covered>) {
        for kind in ALL_COVERED {
            let streamed = covered.contains(&kind);
            let trigger = self.trigger(kind);
            if trigger.set_streamed(streamed) != streamed {
                trigger.wake();
            }
        }
        self.streaming.store(!covered.is_empty(), Ordering::Release);
    }

    async fn watched(&self) -> Watched {
        self.read_watched(
            self.runs(Covered::PlatformAddresses) && self.streams_platform_addresses(),
            self.runs(Covered::DashPay),
        )
        .await
    }

    async fn snapshot(&self, cancel: &CancellationToken) -> Option<Watched> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            watched = self.watched() => Some(watched),
        }
    }

    async fn read_watched(&self, addresses: bool, identities: bool) -> Watched {
        let mut watched = Watched::default();
        if !addresses && !identities {
            return watched;
        }
        for wallet in self.wallets.load_full().values() {
            let manager = wallet.wallet_manager().read().await;
            let Some(info) = manager.get_wallet_info(&wallet.wallet_id()) else {
                continue;
            };
            if addresses {
                watched.addresses.extend(
                    info.core_wallet
                        .all_platform_payment_managed_accounts()
                        .into_iter()
                        .flat_map(platform_payment_account_candidate_addresses),
                );
            }
            if identities {
                watched
                    .identities
                    .extend(info.identity_manager.identity_ids());
            }
        }
        watched
    }

    async fn waited_out(&self, cancel: &CancellationToken, delay: Duration) -> bool {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => true,
            _ = self.stream_addresses_changed.notified() => false,
            _ = tokio::time::sleep(delay) => false,
        }
    }

    async fn backoff_or_cancel(&self, cancel: &CancellationToken, delay: &mut Duration) -> bool {
        self.set_streamed(&BTreeSet::new());
        if self.waited_out(cancel, *delay).await {
            return true;
        }
        *delay = delay.saturating_mul(2).min(MAX_RESUBSCRIBE_DELAY);
        false
    }

    async fn run(&self, cancel: CancellationToken) {
        self.follow(&cancel).await;
        self.set_streamed(&BTreeSet::new());
    }

    async fn follow(&self, cancel: &CancellationToken) {
        let none = BTreeSet::new();
        let mut delay = FIRST_RESUBSCRIBE_DELAY;
        let mut resume_from = None;
        loop {
            let Some(mut watched) = self.snapshot(cancel).await else {
                return;
            };
            let sent = watched.filters();
            if sent.is_empty() {
                self.set_streamed(&none);
                resume_from = None;
                if self.waited_out(cancel, RECHECK_INTERVAL).await {
                    return;
                }
                continue;
            }
            let (filters, wakes): (Vec<_>, Vec<_>) = sent.iter().cloned().unzip();
            let covered: BTreeSet<Covered> = wakes.iter().copied().collect();
            let resolved = match resolve(&filters, self.sdk.version()) {
                Ok(resolved) => resolved,
                Err(error) => {
                    tracing::debug!(%error, "cannot resolve stream filters; polling");
                    if self.backoff_or_cancel(cancel, &mut delay).await {
                        return;
                    }
                    continue;
                }
            };
            let from = resume_from.take();
            let subscribed = tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                _ = self.stream_addresses_changed.notified() => {
                    self.set_streamed(&none);
                    resume_from = from;
                    continue;
                }
                subscribed = self.sdk.subscribe_to_state_transitions(filters, from, None) => subscribed,
            };
            let mut subscription = match subscribed {
                Ok(subscription) => subscription,
                Err(error) => {
                    tracing::debug!(%error, "cannot subscribe to state transitions; polling");
                    if self.backoff_or_cancel(cancel, &mut delay).await {
                        return;
                    }
                    continue;
                }
            };
            let start = tokio::time::Instant::now() + RECHECK_INTERVAL;
            let mut recheck = tokio::time::interval_at(start, RECHECK_INTERVAL);
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    _ = self.stream_addresses_changed.notified() => {
                        self.set_streamed(&none);
                        resume_from = Some(subscription.resume_height());
                        break;
                    }
                    _ = recheck.tick() => {
                        let Some(now) = self.snapshot(cancel).await else {
                            return;
                        };
                        if now != watched {
                            if now.filters() != sent {
                                self.set_streamed(&none);
                                resume_from = Some(subscription.resume_height());
                                break;
                            }
                            watched = now;
                        }
                    }
                    event = subscription.next() => match event {
                        Ok(SubscriptionEvent::StateTransition(event)) => {
                            self.set_streamed(&covered);
                            delay = FIRST_RESUBSCRIBE_DELAY;
                            let platform_version = PlatformVersion::get(event.protocol_version)
                                .unwrap_or_else(|_| self.sdk.version());
                            for kind in woken(&resolved, &wakes, &event.state_transition, platform_version) {
                                self.trigger(kind).wake();
                            }
                        }
                        Ok(SubscriptionEvent::Checkpoint { .. } | SubscriptionEvent::Resumed) => {
                            self.set_streamed(&covered);
                            delay = FIRST_RESUBSCRIBE_DELAY;
                        }
                        Ok(SubscriptionEvent::Interrupted) => {
                            tracing::debug!("state transition stream interrupted; polling");
                            self.set_streamed(&none);
                        }
                        Err(error) => {
                            tracing::debug!(%error, "state transition subscription ended; polling");
                            if self.backoff_or_cancel(cancel, &mut delay).await {
                                return;
                            }
                            break;
                        }
                    },
                }
            }
        }
    }
}

fn resolve(
    filters: &[StateTransitionFilter],
    platform_version: &PlatformVersion,
) -> Result<ResolvedFilters, PlatformWalletError> {
    let dashpay = dashpay_contract()?;
    let dashpay_id = SystemDataContract::Dashpay.id();
    ResolvedFilters::resolve(
        filters.to_vec(),
        |id| (*id == dashpay_id).then(|| Arc::clone(&dashpay)),
        platform_version,
    )
    .map_err(|error| PlatformWalletError::InvalidParameter(error.to_string()))
}

fn woken(
    resolved: &ResolvedFilters,
    wakes: &[Covered],
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> BTreeSet<Covered> {
    resolved
        .matches(transition, platform_version)
        .map(|matched| {
            matched
                .matched_filters
                .iter()
                .filter_map(|index| wakes.get(*index as usize).copied())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_create_transition::v0::DocumentCreateTransitionV0;
    use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_create_transition::DocumentCreateTransition;
    use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
    use dash_sdk::dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
    use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dash_sdk::dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dash_sdk::dpp::system_data_contracts::load_system_data_contract;

    use super::*;
    use crate::test_support::test_platform_wallet_manager;

    fn identities(count: u8) -> BTreeSet<Identifier> {
        (0..count).map(|n| Identifier::from([n; 32])).collect()
    }

    fn many_identities(count: u32) -> BTreeSet<Identifier> {
        (0..count)
            .map(|n| {
                let mut id = [0u8; 32];
                id[..4].copy_from_slice(&n.to_be_bytes());
                Identifier::from(id)
            })
            .collect()
    }

    fn addresses(count: usize) -> BTreeSet<PlatformAddress> {
        (0..count)
            .map(|n| {
                let mut hash = [0u8; 20];
                hash[..8].copy_from_slice(&(n as u64).to_be_bytes());
                PlatformAddress::P2pkh(hash)
            })
            .collect()
    }

    fn resolves(filters: &[(StateTransitionFilter, Covered)]) -> bool {
        let platform_version = PlatformVersion::latest();
        let dashpay = Arc::new(
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)
                .expect("DashPay contract loads"),
        );
        let filters = filters.iter().map(|(filter, _)| filter.clone()).collect();
        ResolvedFilters::resolve(
            filters,
            |id| (*id == SystemDataContract::Dashpay.id()).then(|| Arc::clone(&dashpay)),
            platform_version,
        )
        .is_ok()
    }

    fn kinds(filters: &[(StateTransitionFilter, Covered)]) -> Vec<Covered> {
        filters.iter().map(|(_, covered)| *covered).collect()
    }

    #[test]
    fn watched_filter_construction_chunking_and_budget_rules() {
        assert!(Watched::default().filters().is_empty());

        // Single identity -> Equal clause on DashPay contactRequest.
        let one = Watched {
            identities: identities(1),
            ..Default::default()
        }
        .filters();
        assert_eq!(kinds(&one), [Covered::DashPay]);
        let StateTransitionFilter::Documents(doc) = &one[0].0 else {
            panic!("doc filter")
        };
        assert_eq!(doc.data_contract_id, SystemDataContract::Dashpay.id());
        assert_eq!(doc.document_type_name.as_deref(), Some("contactRequest"));
        assert_eq!(doc.actions.len(), 1);
        assert_eq!(
            doc.actions[0].new_document_where[0].operator,
            WhereOperator::Equal
        );
        assert!(resolves(&one));

        // Many identities split into In clauses of at most 100.
        let many = Watched {
            identities: identities(150),
            ..Default::default()
        }
        .filters();
        assert_eq!(kinds(&many), [Covered::DashPay]);
        let StateTransitionFilter::Documents(doc) = &many[0].0 else {
            panic!("doc filter")
        };
        let sizes: Vec<usize> = doc
            .actions
            .iter()
            .map(|a| match &a.new_document_where[0].value {
                Value::Array(ids) => ids.len(),
                other => panic!("expected In clause, got {other:?}"),
            })
            .collect();
        assert_eq!(sizes, [100, 50]);
        assert!(resolves(&many));

        // Addresses follow contact requests, 256 per filter.
        let both = Watched {
            addresses: addresses(300),
            identities: identities(2),
        }
        .filters();
        assert_eq!(
            kinds(&both),
            [
                Covered::DashPay,
                Covered::PlatformAddresses,
                Covered::PlatformAddresses
            ]
        );
        let watched_addrs: usize = both
            .iter()
            .map(|(f, _)| match f {
                StateTransitionFilter::Addresses { addresses, role } => {
                    assert_eq!(*role, Role::Any);
                    addresses.len()
                }
                StateTransitionFilter::Documents(_) => 0,
            })
            .sum();
        assert_eq!(watched_addrs, 300);
        assert!(resolves(&both));

        // Overflowing addresses are dropped whole; identities stay; left-out edits don't churn filters.
        let overflow = Watched {
            addresses: addresses((MAX_FILTERS - 1) * MAX_ADDRESSES_PER_FILTER + 1),
            identities: identities(1),
        };
        assert_eq!(kinds(&overflow.filters()), [Covered::DashPay]);
        assert_eq!(
            Watched {
                identities: BTreeSet::new(),
                ..overflow
            }
            .filters()
            .len(),
            MAX_FILTERS
        );

        let ids_2400 = many_identities(2400);
        let big = Watched {
            addresses: addresses(14 * MAX_ADDRESSES_PER_FILTER),
            identities: ids_2400.clone(),
        };
        assert_eq!(
            big.contact_request_filters().len() + big.address_filters().len(),
            MAX_FILTERS
        );
        let big_filters = big.filters();
        assert_eq!(kinds(&big_filters), [Covered::DashPay, Covered::DashPay]);
        assert!(fits(&big_filters));
        let bigger = Watched {
            addresses: addresses(14 * MAX_ADDRESSES_PER_FILTER + 1),
            identities: ids_2400,
        };
        assert_ne!(big, bigger);
        assert_eq!(big_filters, bigger.filters());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn watch_streaming_toggles_wait_read_and_pacing() {
        let (manager, _) = test_platform_wallet_manager().await;
        let watch = manager.state_transition_watch();
        let told = || {
            tokio::time::timeout(
                Duration::from_millis(50),
                watch.stream_addresses_changed.notified(),
            )
        };

        assert!(!watch.streams_platform_addresses());
        watch.set_stream_platform_addresses(false);
        assert!(told().await.is_err());
        watch.set_stream_platform_addresses(true);
        assert!(told().await.is_ok());
        watch.set_stream_platform_addresses(false);
        assert!(told().await.is_ok());

        // Ending a wait when streaming toggles on.
        let cancel = CancellationToken::new();
        let waiting = watch.waited_out(&cancel, Duration::from_secs(3600));
        let change = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            watch.set_stream_platform_addresses(true);
        };
        let (cancelled, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(waiting, change)
        })
        .await
        .expect("change ended the wait");
        assert!(!cancelled);

        // Read watched respects coordinator running + streaming toggle.
        assert_eq!(watch.read_watched(false, false).await, Watched::default());
        let watched = watch.read_watched(true, false).await;
        assert!(!watched.addresses.is_empty() && watched.identities.is_empty());

        watch.set_stream_platform_addresses(false);
        manager.platform_address_sync_arc().start();
        assert!(watch.watched().await.addresses.is_empty());
        watch.set_stream_platform_addresses(true);
        assert!(!watch.watched().await.addresses.is_empty());

        // Pacing affects only covered coordinators.
        let addresses = manager.platform_address_sync_arc();
        let dashpay = manager.dashpay_sync_arc();
        let interval = addresses.interval();
        watch.set_streamed(&BTreeSet::from([Covered::PlatformAddresses]));
        assert!(watch.is_streaming());
        assert_eq!(
            addresses.sync_loop().pace(),
            interval.max(Duration::from_secs(120))
        );
        assert_eq!(dashpay.sync_loop().pace(), dashpay.interval());
        watch.set_streamed(&BTreeSet::new());
        assert!(!watch.is_streaming());
        assert_eq!(addresses.sync_loop().pace(), interval);

        let _ = manager.shutdown().await;
    }

    fn contact_request_to(recipient: Identifier) -> StateTransition {
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([9u8; 32]),
            transitions: vec![BatchedTransition::Document(DocumentTransition::Create(
                DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                    base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                        id: Identifier::from([8u8; 32]),
                        identity_contract_nonce: 1,
                        document_type_name: "contactRequest".to_string(),
                        data_contract_id: SystemDataContract::Dashpay.id(),
                    }),
                    entropy: [0; 32],
                    data: [(
                        CONTACT_REQUEST_RECIPIENT.to_string(),
                        Value::from(recipient),
                    )]
                    .into(),
                    prefunded_voting_balance: None,
                }),
            ))],
            ..Default::default()
        }))
    }

    #[test]
    fn should_wake_only_on_matches_checked_here() {
        let platform_version = PlatformVersion::latest();
        let watched = Watched {
            identities: identities(3),
            ..Default::default()
        };
        let (filters, wakes): (Vec<_>, Vec<_>) = watched.filters().into_iter().unzip();
        let resolved = resolve(&filters, platform_version).expect("filters resolve");

        assert_eq!(
            woken(
                &resolved,
                &wakes,
                &contact_request_to(Identifier::from([1u8; 32])),
                platform_version
            ),
            BTreeSet::from([Covered::DashPay])
        );
        assert!(woken(
            &resolved,
            &wakes,
            &contact_request_to(Identifier::from([7u8; 32])),
            platform_version
        )
        .is_empty());
        let unrelated = StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
                identity_id: Identifier::from([1u8; 32]),
                recipient_id: Identifier::from([2u8; 32]),
                amount: 10,
                ..Default::default()
            }),
        );
        assert!(woken(&resolved, &wakes, &unrelated, platform_version).is_empty());
    }
}
