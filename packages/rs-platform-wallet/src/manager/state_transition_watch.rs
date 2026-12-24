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
use dash_sdk::dpp::state_transition::{StateTransition, StateTransitionOwned};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::subscriptions::{
    StateTransitionEvent, StateTransitionSubscription, SubscriptionEvent,
};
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

const PROFILE: &str = "profile";

const MAX_IN_VALUES: usize = 100;

const MAX_REQUEST_BYTES: usize = 112 * 1024;

/// What a filter of the watch reports, and so what a match of it wakes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Covered {
    /// A transition naming a platform address of the wallets: a pass of the platform address
    /// coordinator.
    PlatformAddresses,
    /// A contact request to an identity of the wallets: a pass of the DashPay coordinator.
    ContactRequests,
    /// A DashPay profile anyone created, replaced or deleted: when its owner is a contact of the
    /// wallets, the DashPay coordinator's contact-profile sweep, which reads that profile.
    ContactProfiles,
}

type Filters = Vec<(StateTransitionFilter, Covered)>;

/// What the running coordinators sync, as the stream watches it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Watched {
    addresses: BTreeSet<PlatformAddress>,
    identities: BTreeSet<Identifier>,
    /// Whether an identity of the wallets keeps the profile of a contact.
    contact_profiles: bool,
}

impl Watched {
    fn filters(&self) -> Filters {
        let mut filters = Filters::new();
        for kind in [
            self.contact_request_filters(),
            self.contact_profile_filters(),
            self.address_filters(),
        ] {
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
                (
                    StateTransitionFilter::Documents(filter),
                    Covered::ContactRequests,
                )
            })
            .collect()
    }

    /// Every create, replace and delete of a DashPay profile, by anyone: the filter names no
    /// owner, so the request does not show who the wallets' contacts are. The watch picks out
    /// the contacts' own ([`StateTransitionWatch::note_contact_profile_change`]).
    fn contact_profile_filters(&self) -> Filters {
        if !self.contact_profiles {
            return Filters::new();
        }
        let filter = [
            DocumentAction::Create,
            DocumentAction::Replace,
            DocumentAction::Delete,
        ]
        .into_iter()
        .map(DocumentActionMatch::new)
        .fold(
            DocumentFilter::new(SystemDataContract::Dashpay.id()).with_document_type(PROFILE),
            DocumentFilter::with_action,
        );
        vec![(
            StateTransitionFilter::Documents(filter),
            Covered::ContactProfiles,
        )]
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

/// The stream the watch follows: the SDK's subscription, or in tests a scripted one.
enum Stream {
    Sdk(Box<StateTransitionSubscription>),
    #[cfg(test)]
    Scripted(tests::ScriptedStream),
}

impl Stream {
    async fn next(&mut self) -> Result<SubscriptionEvent, dash_sdk::Error> {
        match self {
            Stream::Sdk(subscription) => subscription.next().await,
            #[cfg(test)]
            Stream::Scripted(stream) => stream.next().await,
        }
    }

    fn resume_height(&self) -> u64 {
        match self {
            Stream::Sdk(subscription) => subscription.resume_height(),
            #[cfg(test)]
            Stream::Scripted(stream) => stream.resume_height(),
        }
    }
}

/// Keeps a state transition subscription on what the running DashPay and platform address
/// coordinators sync, wakes them on a match, and paces their timers by whether it works. It
/// reads nothing itself: a match only says what to read, and the coordinators read it with
/// proof.
pub struct StateTransitionWatch {
    sdk: Arc<Sdk>,
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    address_sync: Arc<PlatformAddressSyncManager>,
    dashpay_sync: Arc<DashPaySyncManager>,
    registry: Arc<ThreadRegistry<WalletWorker>>,
    streaming: AtomicBool,
    stream_addresses: AtomicBool,
    stream_addresses_changed: Notify,
    #[cfg(test)]
    script: std::sync::Mutex<Option<Arc<tests::Script>>>,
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
            #[cfg(test)]
            script: std::sync::Mutex::new(None),
        });
        for trigger in [watch.address_trigger(), watch.dashpay_trigger()] {
            let weak = Arc::downgrade(&watch);
            trigger.on_loop_start(move || {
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

    fn address_trigger(&self) -> &StreamTrigger {
        self.address_sync.sync_loop().trigger()
    }

    fn dashpay_trigger(&self) -> &StreamTrigger {
        self.dashpay_sync.sync_loop().trigger()
    }

    #[cfg(test)]
    fn scripted(&self) -> Option<Arc<tests::Script>> {
        self.script.lock().unwrap().clone()
    }

    fn address_sync_runs(&self) -> bool {
        #[cfg(test)]
        if self.scripted().is_some() {
            return true;
        }
        self.address_sync.is_running()
    }

    fn dashpay_sync_runs(&self) -> bool {
        #[cfg(test)]
        if self.scripted().is_some() {
            return true;
        }
        self.dashpay_sync.is_running()
    }

    /// Say what a working stream covers. A coordinator whose timed pass it covers
    /// ([`Covered::PlatformAddresses`], [`Covered::ContactRequests`]) slows to the backstop,
    /// and one that stops or starts being covered runs a pass at once. `profiles_from` is the
    /// block the stream delivers profile changes from, when it covers them.
    fn set_streamed(&self, covered: &BTreeSet<Covered>, profiles_from: Option<u64>) {
        // Before the wakes below: the pass a wake starts reads the window from it.
        self.dashpay_sync.set_contact_profiles_streamed_from(
            profiles_from.filter(|_| covered.contains(&Covered::ContactProfiles)),
        );
        for (trigger, kind) in [
            (self.address_trigger(), Covered::PlatformAddresses),
            (self.dashpay_trigger(), Covered::ContactRequests),
        ] {
            let streamed = covered.contains(&kind);
            if trigger.set_streamed(streamed) != streamed {
                trigger.wake();
            }
        }
        self.streaming.store(!covered.is_empty(), Ordering::Release);
    }

    fn stop_streaming(&self) {
        self.set_streamed(&BTreeSet::new(), None);
    }

    async fn watched(&self) -> Watched {
        self.read_watched(
            self.address_sync_runs() && self.streams_platform_addresses(),
            self.dashpay_sync_runs(),
        )
        .await
    }

    async fn subscribe(
        &self,
        filters: Vec<StateTransitionFilter>,
        from: Option<u64>,
    ) -> Result<Stream, dash_sdk::Error> {
        #[cfg(test)]
        if let Some(script) = self.scripted() {
            return script.subscribe(filters, from).map(Stream::Scripted);
        }
        let subscription = self.sdk.subscribe_to_events(filters, from, None).await?;
        Ok(Stream::Sdk(Box::new(subscription)))
    }

    /// Act on a transition the stream delivered: wake what each filter it matches reports.
    /// The filters are evaluated here, against the proved transition, not taken from the node.
    async fn act_on(
        &self,
        resolved: &ResolvedFilters,
        wakes: &[Covered],
        event: &StateTransitionEvent,
    ) {
        let platform_version =
            PlatformVersion::get(event.protocol_version).unwrap_or_else(|_| self.sdk.version());
        for kind in woken(resolved, wakes, &event.state_transition, platform_version) {
            match kind {
                Covered::PlatformAddresses => self.address_trigger().wake(),
                Covered::ContactRequests => self.dashpay_trigger().wake(),
                Covered::ContactProfiles => {
                    if self.note_contact_profile_change(event).await {
                        self.dashpay_trigger().wake_for_due();
                    }
                }
            }
        }
    }

    /// Mark the profile of the identity that signed `event`'s batch as changed, in every wallet
    /// that keeps it as a contact's. Returns whether a wallet does: nearly every profile the
    /// stream delivers is a stranger's, and costs this check and nothing else.
    async fn note_contact_profile_change(&self, event: &StateTransitionEvent) -> bool {
        let StateTransition::Batch(batch) = &event.state_transition else {
            return false;
        };
        let owner_id = batch.owner_id();
        let mut noted = false;
        for wallet in self.wallets.load_full().values() {
            noted |= wallet
                .identity()
                .dashpay()
                .note_contact_profile_change(&owner_id, event.block_height)
                .await;
        }
        noted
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
                watched.contact_profiles |= info
                    .identity_manager
                    .managed_identities()
                    .any(|managed| managed.dashpay().contact_profile_targets().next().is_some());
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
        self.stop_streaming();
    }

    async fn follow(&self, cancel: &CancellationToken) {
        let mut delay = FIRST_RESUBSCRIBE_DELAY;
        let mut resume_from = None;
        // The block profile changes have been delivered from without a gap, across streams that
        // each took over at the resume height of the one before.
        let mut profiles_from: Option<u64> = None;
        loop {
            let Some(mut watched) = self.snapshot(cancel).await else {
                return;
            };
            let sent = watched.filters();
            if sent.is_empty() {
                self.stop_streaming();
                resume_from = None;
                profiles_from = None;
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
                    self.stop_streaming();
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
                    self.stop_streaming();
                    resume_from = from;
                    continue;
                }
                subscribed = self.subscribe(filters, from) => subscribed,
            };
            let mut subscription = match subscribed {
                Ok(subscription) => subscription,
                Err(error) => {
                    tracing::debug!(%error, "cannot subscribe to state transitions; polling");
                    self.stop_streaming();
                    profiles_from = None;
                    if self.waited_out(cancel, delay).await {
                        return;
                    }
                    delay = delay.saturating_mul(2).min(MAX_RESUBSCRIBE_DELAY);
                    continue;
                }
            };
            // This stream delivers profile changes from the block it scans first. One that took
            // over at the resume height of a stream that delivered them goes on from that
            // stream's start; one that started live leaves a gap before it, which the sweep
            // closes by reading every contact once at the polling window.
            profiles_from = covered.contains(&Covered::ContactProfiles).then(|| {
                profiles_from
                    .filter(|_| from.is_some())
                    .unwrap_or_else(|| subscription.resume_height())
            });
            let start = tokio::time::Instant::now() + RECHECK_INTERVAL;
            let mut recheck = tokio::time::interval_at(start, RECHECK_INTERVAL);
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    _ = self.stream_addresses_changed.notified() => {
                        self.stop_streaming();
                        resume_from = Some(subscription.resume_height());
                        break;
                    }
                    _ = recheck.tick() => {
                        let Some(now) = self.snapshot(cancel).await else {
                            return;
                        };
                        if now != watched {
                            if now.filters() != sent {
                                self.stop_streaming();
                                resume_from = Some(subscription.resume_height());
                                break;
                            }
                            watched = now;
                        }
                    }
                    event = subscription.next() => match event {
                        Ok(SubscriptionEvent::StateTransition(event)) => {
                            self.set_streamed(&covered, profiles_from);
                            delay = FIRST_RESUBSCRIBE_DELAY;
                            // Acting on a match can wait for a wallet's lock. A shutdown does
                            // not wait for its holder: what the match would have marked is kept
                            // in memory only.
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return,
                                () = self.act_on(&resolved, &wakes, &event) => {}
                            }
                        }
                        Ok(SubscriptionEvent::Checkpoint { .. } | SubscriptionEvent::Resumed) => {
                            self.set_streamed(&covered, profiles_from);
                            delay = FIRST_RESUBSCRIBE_DELAY;
                        }
                        Ok(SubscriptionEvent::Interrupted) => {
                            tracing::debug!("state transition stream interrupted; polling");
                            self.stop_streaming();
                        }
                        Err(error) => {
                            tracing::debug!(%error, "state transition subscription ended; polling");
                            self.stop_streaming();
                            profiles_from = None;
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
