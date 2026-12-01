//! Prefers a state transition stream to polling, and falls back to polling when the stream
//! does not work.
//!
//! The platform address and DashPay coordinators poll on timers (15 s by default). While one
//! of them runs, this watch keeps one state transition subscription open on what it syncs:
//! - the platform addresses of every wallet, for the platform address coordinator;
//! - contact requests sent to any identity a wallet tracks, for the DashPay coordinator.
//!
//! A match wakes the coordinator, which runs a pass at once. While the stream works, the
//! coordinator's timer slows to two minutes at least and is only a backstop, for what
//! the stream does not cover (a DashPay profile or contactInfo change, a contact request sent
//! from another device). When the stream stops working (the subscription reports itself
//! interrupted, or ends, or cannot be opened, as before protocol version 16), the timers go
//! back to their own pace and the coordinators run a pass at once; once it works again, they
//! run one more, which covers what came before the stream started.
//!
//! Nothing is read from the stream but what to wake: every pass still reads proved state.
//!
//! The watch runs on its own registry thread from the first start of a coordinator it covers
//! until the manager shuts down. It reads which coordinators run, and what they sync, every
//! 15 seconds, and subscribes again when that changes, from where the last subscription would
//! resume, so nothing in between is missed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::{ThreadRegistry, WorkerConfig};
use dash_sdk::dash_platform_queries::subscriptions::{
    DocumentAction, DocumentActionMatch, DocumentFilter, Role, StateTransitionFilter,
    MAX_ACTIONS_PER_DOCUMENT_FILTER, MAX_ADDRESSES_PER_FILTER, MAX_FILTERS,
};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::data_contracts::SystemDataContract;
use dash_sdk::dpp::platform_value::Value;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::subscriptions::SubscriptionEvent;
use dash_sdk::Sdk;
use tokio_util::sync::CancellationToken;

use crate::manager::dashpay_sync::DashPaySyncManager;
use crate::manager::platform_address_sync::PlatformAddressSyncManager;
use crate::manager::sync_loop::{StreamTrigger, SyncCoordinator};
use crate::manager::{coordinator_worker_config, WalletWorker};
use crate::wallet::platform_addresses::platform_payment_account_candidate_addresses;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// How often the watch reads which coordinators run and what they sync.
const RECHECK_INTERVAL: Duration = Duration::from_secs(15);

/// Wait before subscribing again after a subscription could not be opened or ended; doubles
/// per failure in a row, up to [`MAX_RESUBSCRIBE_DELAY`].
const FIRST_RESUBSCRIBE_DELAY: Duration = Duration::from_secs(5);

/// Longest wait between attempts to subscribe. A network that does not serve the stream yet
/// is asked again this often.
const MAX_RESUBSCRIBE_DELAY: Duration = Duration::from_secs(600);

/// The contactRequest field naming the identity a request is sent to.
const CONTACT_REQUEST_RECIPIENT: &str = "toUserId";

/// Most values one `In` clause may list.
const MAX_IN_VALUES: usize = 100;

/// A coordinator the watch can wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Covered {
    PlatformAddresses,
    DashPay,
}

const ALL_COVERED: [Covered; 2] = [Covered::PlatformAddresses, Covered::DashPay];

/// What the running coordinators sync, as the stream watches it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Watched {
    /// Every wallet's platform addresses, while platform address sync runs.
    addresses: BTreeSet<PlatformAddress>,
    /// Every wallet's identities, while DashPay sync runs.
    identities: BTreeSet<Identifier>,
}

impl Watched {
    /// The subscription's filters, each with the coordinator its matches wake. Contact
    /// requests go first; the addresses fill what is left of the filters. A kind that does
    /// not fit is left out whole, so its coordinator keeps its own pace.
    fn filters(&self) -> Vec<(StateTransitionFilter, Covered)> {
        let mut filters = Vec::new();
        if !self.identities.is_empty() {
            let dashpay = SystemDataContract::Dashpay.id();
            let ids: Vec<Identifier> = self.identities.iter().copied().collect();
            let actions: Vec<DocumentActionMatch> = ids
                .chunks(MAX_IN_VALUES)
                .map(|chunk| {
                    DocumentActionMatch::new(DocumentAction::Create)
                        .with_new_document_where(recipient_in(chunk))
                })
                .collect();
            let requests: Vec<_> = actions
                .chunks(MAX_ACTIONS_PER_DOCUMENT_FILTER)
                .map(|actions| {
                    let filter = actions.iter().cloned().fold(
                        DocumentFilter::new(dashpay).with_document_type("contactRequest"),
                        DocumentFilter::with_action,
                    );
                    (StateTransitionFilter::Documents(filter), Covered::DashPay)
                })
                .collect();
            if requests.len() <= MAX_FILTERS {
                filters.extend(requests);
            }
        }
        if !self.addresses.is_empty() {
            let addresses: Vec<PlatformAddress> = self.addresses.iter().copied().collect();
            let chunks = addresses.chunks(MAX_ADDRESSES_PER_FILTER);
            if filters.len() + chunks.len() <= MAX_FILTERS {
                filters.extend(chunks.map(|chunk| {
                    (
                        StateTransitionFilter::Addresses {
                            addresses: chunk.to_vec(),
                            role: Role::Any,
                        },
                        Covered::PlatformAddresses,
                    )
                }));
            }
        }
        filters
    }
}

/// `toUserId` is one of `ids` (1 to [`MAX_IN_VALUES`], distinct).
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

/// Keeps a state transition subscription on what the running platform address and DashPay
/// coordinators sync, wakes them on a match, and paces their timers by whether it works. See
/// the [module documentation](self).
pub struct StateTransitionWatch {
    sdk: Arc<Sdk>,
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    address_sync: Arc<PlatformAddressSyncManager>,
    dashpay_sync: Arc<DashPaySyncManager>,
    registry: Arc<ThreadRegistry<WalletWorker>>,
    /// Whether a working stream covers at least one running coordinator.
    streaming: AtomicBool,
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
        });
        // Started with the first coordinator it covers. The hook holds the watch weakly, as the
        // watch holds the coordinators.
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

    /// Whether the watch's thread runs.
    pub fn is_running(&self) -> bool {
        self.registry.is_running(WalletWorker::StateTransitionWatch)
    }

    /// Whether a working stream covers at least one running coordinator, whose timer is then
    /// only a backstop.
    pub fn is_streaming(&self) -> bool {
        self.streaming.load(Ordering::Acquire)
    }

    /// Start the watch's thread. Idempotent, and a no-op once the manager shuts down. The
    /// platform address and DashPay coordinators start it when their loops start.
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

    /// Record that a working stream covers `covered` and nothing else. A coordinator the stream
    /// covers anew, or no longer covers, runs a pass at once: one covered anew so the pass
    /// reads what came before the stream started, one no longer covered so it does not wait
    /// out the backstop.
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

    /// What the running coordinators sync now.
    async fn watched(&self) -> Watched {
        self.read_watched(
            self.runs(Covered::PlatformAddresses),
            self.runs(Covered::DashPay),
        )
        .await
    }

    /// Every wallet's platform addresses when `addresses`, and identities when `identities`.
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

    /// Keep a subscription on what the running coordinators sync until `cancel`.
    async fn run(&self, cancel: CancellationToken) {
        let none = BTreeSet::new();
        let mut delay = FIRST_RESUBSCRIBE_DELAY;
        // Where the next subscription starts: where the last one would resume when what is
        // watched changed, a live start otherwise.
        let mut resume_from = None;
        loop {
            let watched = self.watched().await;
            let filters = watched.filters();
            if filters.is_empty() {
                self.set_streamed(&none);
                resume_from = None;
                if waited_out(&cancel, RECHECK_INTERVAL).await {
                    return;
                }
                continue;
            }
            let (filters, wakes): (Vec<_>, Vec<_>) = filters.into_iter().unzip();
            let covered: BTreeSet<Covered> = wakes.iter().copied().collect();
            let subscribed = tokio::select! {
                _ = cancel.cancelled() => return,
                subscribed = self.sdk.subscribe_to_state_transitions(filters, resume_from.take(), None) => subscribed,
            };
            let mut subscription = match subscribed {
                Ok(subscription) => subscription,
                Err(error) => {
                    tracing::debug!(%error, "cannot subscribe to state transitions; polling");
                    self.set_streamed(&none);
                    if waited_out(&cancel, delay).await {
                        return;
                    }
                    delay = delay.saturating_mul(2).min(MAX_RESUBSCRIBE_DELAY);
                    continue;
                }
            };
            let start = tokio::time::Instant::now() + RECHECK_INTERVAL;
            let mut recheck = tokio::time::interval_at(start, RECHECK_INTERVAL);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        self.set_streamed(&none);
                        return;
                    }
                    _ = recheck.tick() => {
                        if self.watched().await != watched {
                            resume_from = Some(subscription.resume_height());
                            break;
                        }
                    }
                    event = subscription.next() => match event {
                        Ok(SubscriptionEvent::StateTransition(event)) => {
                            self.set_streamed(&covered);
                            let woken: BTreeSet<Covered> = event
                                .matched_filters
                                .iter()
                                .filter_map(|index| wakes.get(*index as usize).copied())
                                .collect();
                            for kind in woken {
                                self.trigger(kind).wake();
                            }
                        }
                        Ok(SubscriptionEvent::Checkpoint { .. }) => {
                            self.set_streamed(&covered);
                            delay = FIRST_RESUBSCRIBE_DELAY;
                        }
                        Ok(SubscriptionEvent::Resumed) => self.set_streamed(&covered),
                        Ok(SubscriptionEvent::Interrupted) => {
                            tracing::debug!("state transition stream interrupted; polling");
                            self.set_streamed(&none);
                        }
                        Err(error) => {
                            tracing::debug!(%error, "state transition subscription ended; polling");
                            self.set_streamed(&none);
                            if waited_out(&cancel, delay).await {
                                return;
                            }
                            delay = delay.saturating_mul(2).min(MAX_RESUBSCRIBE_DELAY);
                            break;
                        }
                    },
                }
            }
        }
    }
}

/// Wait `delay`; `true` when `cancel` fired first.
async fn waited_out(cancel: &CancellationToken, delay: Duration) -> bool {
    tokio::select! {
        _ = cancel.cancelled() => true,
        _ = tokio::time::sleep(delay) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_platform_wallet_manager;
    use dash_sdk::dash_platform_queries::subscriptions::ResolvedFilters;
    use dash_sdk::dpp::system_data_contracts::load_system_data_contract;
    use dash_sdk::dpp::version::PlatformVersion;

    fn identities(count: u8) -> BTreeSet<Identifier> {
        (0..count).map(|n| Identifier::from([n; 32])).collect()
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

    /// Whether a node resolves `filters` against the DashPay contract, as it does before it
    /// serves them.
    fn resolves(filters: &[(StateTransitionFilter, Covered)]) -> bool {
        let platform_version = PlatformVersion::latest();
        let dashpay = Arc::new(
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)
                .expect("the DashPay contract loads"),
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
    fn should_watch_nothing_when_nothing_is_synced() {
        assert!(Watched::default().filters().is_empty());
    }

    #[test]
    fn should_watch_contact_requests_to_one_identity_with_an_equal_clause() {
        let watched = Watched {
            identities: identities(1),
            ..Default::default()
        };
        let filters = watched.filters();
        assert_eq!(kinds(&filters), [Covered::DashPay]);
        let StateTransitionFilter::Documents(filter) = &filters[0].0 else {
            panic!("a document filter");
        };
        assert_eq!(filter.data_contract_id, SystemDataContract::Dashpay.id());
        assert_eq!(filter.document_type_name.as_deref(), Some("contactRequest"));
        assert_eq!(filter.actions.len(), 1);
        assert_eq!(
            filter.actions[0].new_document_where[0].operator,
            WhereOperator::Equal
        );
        assert!(resolves(&filters));
    }

    #[test]
    fn should_split_many_identities_into_in_clauses_of_at_most_100() {
        let watched = Watched {
            identities: identities(150),
            ..Default::default()
        };
        let filters = watched.filters();
        assert_eq!(kinds(&filters), [Covered::DashPay]);
        let StateTransitionFilter::Documents(filter) = &filters[0].0 else {
            panic!("a document filter");
        };
        let listed: Vec<usize> = filter
            .actions
            .iter()
            .map(|action| match &action.new_document_where[0].value {
                Value::Array(ids) => ids.len(),
                other => panic!("an In clause, not {other:?}"),
            })
            .collect();
        assert_eq!(listed, [100, 50]);
        assert!(resolves(&filters));
    }

    #[test]
    fn should_put_addresses_after_contact_requests_256_per_filter() {
        let watched = Watched {
            addresses: addresses(300),
            identities: identities(2),
        };
        let filters = watched.filters();
        assert_eq!(
            kinds(&filters),
            [
                Covered::DashPay,
                Covered::PlatformAddresses,
                Covered::PlatformAddresses
            ]
        );
        let watched_addresses: usize = filters
            .iter()
            .map(|(filter, _)| match filter {
                StateTransitionFilter::Addresses { addresses, role } => {
                    assert_eq!(*role, Role::Any);
                    addresses.len()
                }
                StateTransitionFilter::Documents(_) => 0,
            })
            .sum();
        assert_eq!(watched_addresses, 300);
        assert!(resolves(&filters));
    }

    /// Addresses that do not fit the filters left are not watched at all, so platform address
    /// sync keeps its own pace rather than missing some of them.
    #[test]
    fn should_leave_out_addresses_that_do_not_fit_whole() {
        let watched = Watched {
            addresses: addresses((MAX_FILTERS - 1) * MAX_ADDRESSES_PER_FILTER + 1),
            identities: identities(1),
        };
        assert_eq!(kinds(&watched.filters()), [Covered::DashPay]);
        let only_addresses = Watched {
            identities: BTreeSet::new(),
            ..watched
        };
        assert_eq!(only_addresses.filters().len(), MAX_FILTERS);
    }

    /// A wallet's platform addresses are watched while platform address sync runs, and its
    /// identities only while DashPay sync runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_read_what_the_running_coordinators_sync() {
        let (manager, _) = test_platform_wallet_manager().await;
        let watch = manager.state_transition_watch();
        assert_eq!(watch.read_watched(false, false).await, Watched::default());
        let watched = watch.read_watched(true, false).await;
        assert!(
            !watched.addresses.is_empty(),
            "the wallet's platform payment account has addresses"
        );
        assert!(watched.identities.is_empty());
        let _ = manager.shutdown().await;
    }

    /// Covering a coordinator slows its timer, and no longer covering it restores the timer;
    /// the watch reports streaming while it covers one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_pace_only_the_coordinators_the_stream_covers() {
        let (manager, _) = test_platform_wallet_manager().await;
        let watch = manager.state_transition_watch();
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
}
