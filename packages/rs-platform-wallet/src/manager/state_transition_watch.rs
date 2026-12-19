//! Prefers a state transition stream to polling, and falls back to polling when the stream
//! does not work.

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

/// A coordinator the watch can wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Covered {
    PlatformAddresses,
    DashPay,
}

const ALL_COVERED: [Covered; 2] = [Covered::PlatformAddresses, Covered::DashPay];

type Filters = Vec<(StateTransitionFilter, Covered)>;

/// What the running coordinators sync, as the stream watches it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Watched {
    addresses: BTreeSet<PlatformAddress>,
    identities: BTreeSet<Identifier>,
}

impl Watched {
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

/// Keeps a state transition subscription on what the running DashPay and platform address
/// coordinators sync, wakes them on a match, and paces their timers by whether it works.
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

    /// Whether the watch's thread runs.
    pub fn is_running(&self) -> bool {
        self.registry.is_running(WalletWorker::StateTransitionWatch)
    }

    /// Whether a working stream covers at least one running coordinator, whose timer is then
    /// only a backstop.
    pub fn is_streaming(&self) -> bool {
        self.streaming.load(Ordering::Acquire)
    }

    /// Stream the wallets' platform addresses too, so platform address sync runs on a match
    /// and polls only as a backstop.
    ///
    /// **What it does not show at once:** a transition that failed is never delivered, though
    /// it can still change an address's balance. One spending from the address takes its fee
    /// from it, which only a transition signed with the address's key can do: this wallet's
    /// own, or another holding the same keys. A failed identity creation from the shielded pool
    /// credits the fallback address it names. The backstop pass shows either within the
    /// backstop interval: two minutes, or the coordinator's interval when that is longer.
    pub fn set_stream_platform_addresses(&self, enabled: bool) {
        if self.stream_addresses.swap(enabled, Ordering::AcqRel) != enabled {
            self.stream_addresses_changed.notify_one();
        }
    }

    /// Whether the wallets' platform addresses are streamed; see
    /// [`set_stream_platform_addresses`](Self::set_stream_platform_addresses).
    pub fn streams_platform_addresses(&self) -> bool {
        self.stream_addresses.load(Ordering::Acquire)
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
                    tracing::debug!(%error, "cannot resolve the stream's filters; polling");
                    self.set_streamed(&none);
                    if self.waited_out(cancel, delay).await {
                        return;
                    }
                    delay = delay.saturating_mul(2).min(MAX_RESUBSCRIBE_DELAY);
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
                    self.set_streamed(&none);
                    if self.waited_out(cancel, delay).await {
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
                            self.set_streamed(&none);
                            if self.waited_out(cancel, delay).await {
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
mod tests;
