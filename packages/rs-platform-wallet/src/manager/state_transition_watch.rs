//! Prefers a state transition stream to polling, and falls back to polling when the stream
//! does not work.

mod own_identities;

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
    MAX_IDENTITIES_PER_FILTER,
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
use dash_sdk::platform::transition::own_submissions::OwnSubmission;
use dash_sdk::Sdk;
use tokio::sync::Notify;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use self::own_identities::{changes_for_signer, OwnIdentities};
use crate::error::PlatformWalletError;
use crate::manager::dashpay_sync::DashPaySyncManager;
use crate::manager::dpns_sync::DpnsSyncManager;
use crate::manager::identity_sync::TokenReadsOnDemand;
use crate::manager::platform_address_sync::PlatformAddressSyncManager;
#[cfg(feature = "shielded")]
use crate::manager::shielded_sync::ShieldedSyncManager;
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

/// How long a match of a transition this client is still sending, or waiting for the result
/// of, waits for that to end. A wait that outlasts it is taken as one that will not tell: the
/// match is then acted on like anyone else's.
const OWN_WAIT_GRACE: Duration = Duration::from_secs(60);

/// How long a match of a transition whose result this client was given waits before the
/// balances are checked, so that its sender has stored what the result proved.
const OWN_RESULT_SETTLE: Duration = Duration::from_secs(2);

/// How often the matches that wait for their sender are looked at.
const HELD_MATCH_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// How many matches wait for their sender at once. One more is acted on at once, as if
/// another client had sent it.
const MAX_HELD_MATCHES: usize = 64;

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
    /// A transition an identity of the wallets signed, or one that credits it: what
    /// [`Reads::of`] says it may have changed.
    OwnIdentities,
}

type Filters = Vec<(StateTransitionFilter, Covered)>;

/// What the running coordinators sync, as the stream watches it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Watched {
    /// Every platform address the wallets hold, `P2pkh` and `P2pqkh`. They are watched all or
    /// not at all: the stream slows the platform address timer, so it has to cover each address
    /// a wallet can be paid at.
    addresses: BTreeSet<PlatformAddress>,
    identities: BTreeSet<Identifier>,
    /// The identities the wallets own, a part of `identities`: not the ones they only observe.
    own_identities: BTreeSet<Identifier>,
    /// Whether an identity of the wallets keeps the profile of a contact.
    contact_profiles: bool,
}

impl Watched {
    fn filters(&self) -> Filters {
        let mut filters = Filters::new();
        for kind in [
            self.contact_request_filters(),
            self.contact_profile_filters(),
            self.own_identity_filters(),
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

    /// Everything an identity the wallets own signs, and every credit transfer and top-up to
    /// it. The contact request filters name these identities too, when they fit the request,
    /// together with the ones the wallets only observe.
    fn own_identity_filters(&self) -> Filters {
        let ids: Vec<Identifier> = self.own_identities.iter().copied().collect();
        ids.chunks(MAX_IDENTITIES_PER_FILTER)
            .map(|chunk| {
                (
                    StateTransitionFilter::Identities {
                        identity_ids: chunk.to_vec(),
                        role: Role::Any,
                    },
                    Covered::OwnIdentities,
                )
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

/// What a match of a transition that involves the wallets' own identities asks to be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Reads {
    /// The identities whose credit balance to read, each with whether to read its keys too.
    identities: BTreeMap<Identifier, bool>,
    /// The keys are read for their limits.
    key_limits: bool,
    /// The identities whose token balances to read.
    tokens: BTreeSet<Identifier>,
    /// A pass of the DashPay coordinator.
    dashpay: bool,
    /// A pass of the DPNS coordinator.
    names: bool,
    /// A pass of the platform address coordinator.
    addresses: bool,
    /// A pass of the shielded coordinator.
    shielded: bool,
}

impl Reads {
    /// What `transition` may have changed for the identities it involves: the balance of each,
    /// and for the one that signed it whatever [`changes_for_signer`] names. A credit says
    /// nothing about who paid it, so it asks for the balance only.
    fn of(
        transition: &StateTransition,
        own: &OwnIdentities,
        platform_version: &PlatformVersion,
    ) -> Self {
        let mut reads = Self::default();
        for involved in own.involved(transition, platform_version) {
            let keys = reads.identities.entry(involved.identity_id).or_default();
            if !involved.signed {
                continue;
            }
            let changes = changes_for_signer(transition);
            *keys |= changes.keys;
            reads.key_limits |= changes.key_limits;
            if changes.tokens {
                reads.tokens.insert(involved.identity_id);
            }
            reads.dashpay |= changes.dashpay;
            reads.names |= changes.names;
            reads.addresses |= changes.addresses;
            reads.shielded |= changes.shielded;
        }
        reads
    }

    /// What is left to read of a transition this client sent itself and was given the result
    /// of. Its sender stored the DashPay documents, names and keys it changed, so those are
    /// left out:
    ///
    /// - A balance is asked for, and the DashPay coordinator reads it only where the wallet does
    ///   not hold one proved at the transition's block already
    ///   ([`DashPaySyncManager::mark_identity_due`]).
    /// - Token balances, credits to the wallets' own Platform addresses and shielded notes are
    ///   read: no send stores them, only their coordinators do.
    /// - A sender stopped between the result and storing it is made up for by the coordinators'
    ///   timed passes, except for raised key limits, which move no revision, so those are read.
    fn after_own_result(self) -> Self {
        let key_limits = self.key_limits;
        Self {
            identities: self
                .identities
                .into_iter()
                .map(|(id, keys)| (id, keys && key_limits))
                .collect(),
            dashpay: false,
            names: false,
            ..self
        }
    }
}

/// A match of a transition this client sent itself, waiting for its sender to apply the result.
#[derive(Debug)]
struct HeldMatch {
    /// The transition's id.
    transition_id: [u8; 32],
    /// The block the match is of.
    height: u64,
    reads: Reads,
    since: Instant,
    /// When the sender was first seen to have the result.
    executed_since: Option<Instant>,
}

/// The coordinators the watch wakes.
pub(crate) struct Woken {
    pub(crate) address_sync: Arc<PlatformAddressSyncManager>,
    pub(crate) dashpay_sync: Arc<DashPaySyncManager>,
    pub(crate) token_sync: Arc<dyn TokenReadsOnDemand>,
    pub(crate) dpns_sync: Arc<DpnsSyncManager>,
    #[cfg(feature = "shielded")]
    pub(crate) shielded_sync: Arc<ShieldedSyncManager>,
}

/// Keeps a state transition subscription on what the running DashPay and platform address
/// coordinators sync and on the wallets' own identities, wakes the coordinators on a match, and
/// paces their timers by whether it works. It reads nothing itself: a match only says what to
/// read, and the coordinators read it with proof.
pub struct StateTransitionWatch {
    sdk: Arc<Sdk>,
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    address_sync: Arc<PlatformAddressSyncManager>,
    dashpay_sync: Arc<DashPaySyncManager>,
    token_sync: Arc<dyn TokenReadsOnDemand>,
    dpns_sync: Arc<DpnsSyncManager>,
    #[cfg(feature = "shielded")]
    shielded_sync: Arc<ShieldedSyncManager>,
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
        woken: Woken,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Arc<Self> {
        let watch = Arc::new(Self {
            sdk,
            wallets,
            address_sync: woken.address_sync,
            dashpay_sync: woken.dashpay_sync,
            token_sync: woken.token_sync,
            dpns_sync: woken.dpns_sync,
            #[cfg(feature = "shielded")]
            shielded_sync: woken.shielded_sync,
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
    /// and polls only as a backstop. The stream names the `P2pkh` and the `P2pqkh` addresses the
    /// wallets hold; one derived later joins it within 15 seconds, with a pass at once.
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
        self.dashpay_sync
            .set_own_identities_streamed(covered.contains(&Covered::OwnIdentities));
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
    /// A match that has to wait for its sender is added to `held`.
    async fn act_on(
        &self,
        matching: &Matching,
        event: &StateTransitionEvent,
        held: &mut Vec<HeldMatch>,
    ) {
        let platform_version =
            PlatformVersion::get(event.protocol_version).unwrap_or_else(|_| self.sdk.version());
        let transition = &event.state_transition;
        for kind in woken(
            &matching.resolved,
            &matching.wakes,
            transition,
            platform_version,
        ) {
            match kind {
                Covered::PlatformAddresses => self.address_trigger().wake(),
                Covered::ContactRequests => self.dashpay_trigger().wake(),
                Covered::ContactProfiles => {
                    if self.note_contact_profile_change(event).await {
                        self.dashpay_trigger().wake_for_due();
                    }
                }
                Covered::OwnIdentities => {
                    let reads = Reads::of(transition, &matching.own, platform_version);
                    self.read_or_hold(event, reads, held);
                }
            }
        }
    }

    /// Ask for `reads`, unless this client sent the transition itself: its sender applies the
    /// result, so the match waits in `held` for what the sender learns
    /// ([`Self::release_held`]).
    fn read_or_hold(&self, event: &StateTransitionEvent, reads: Reads, held: &mut Vec<HeldMatch>) {
        let own = self.sdk.own_submission(&event.state_transition_hash);
        if own.is_none() || held.len() >= MAX_HELD_MATCHES {
            self.ask_for(&reads, event.block_height);
            return;
        }
        let now = Instant::now();
        held.push(HeldMatch {
            transition_id: event.state_transition_hash,
            height: event.block_height,
            reads,
            since: now,
            executed_since: (own == Some(OwnSubmission::Executed)).then_some(now),
        });
    }

    /// Look at the matches that wait for their sender, and act on the ones whose wait is over:
    ///
    /// - The sender never learned the outcome (its wait failed, timed out or was dropped): the
    ///   match is the only news of the transition, so everything it reports is read, at once.
    /// - The sender was given the result, [`OWN_RESULT_SETTLE`] ago or more: it applied it, so
    ///   only what [`Reads::after_own_result`] keeps is asked for.
    /// - The sender has been sending or waiting for [`OWN_WAIT_GRACE`]: everything is read.
    ///
    /// A wrong answer about whose a transition is can only delay a read, to a grace or to the
    /// coordinators' timed passes.
    fn release_held(&self, held: &mut Vec<HeldMatch>) {
        let now = Instant::now();
        held.retain_mut(|held| {
            match self.sdk.own_submission(&held.transition_id) {
                None => self.ask_for(&held.reads, held.height),
                Some(OwnSubmission::Executed) => {
                    let executed_since = *held.executed_since.get_or_insert(now);
                    if now.duration_since(executed_since) < OWN_RESULT_SETTLE {
                        return true;
                    }
                    self.ask_for(&held.reads.clone().after_own_result(), held.height)
                }
                Some(OwnSubmission::InFlight) => {
                    if now.duration_since(held.since) < OWN_WAIT_GRACE {
                        return true;
                    }
                    self.ask_for(&held.reads, held.height)
                }
            }
            false
        });
    }

    /// Mark what `reads` names as due at the block `height`, and wake the coordinators that
    /// read it and run.
    fn ask_for(&self, reads: &Reads, height: u64) {
        if self.dashpay_sync_runs() {
            for (identity_id, keys) in &reads.identities {
                self.dashpay_sync
                    .mark_identity_due(*identity_id, *keys, height);
            }
            if reads.dashpay {
                self.dashpay_trigger().wake();
            } else if !reads.identities.is_empty() {
                self.dashpay_trigger().wake_for_due();
            }
        }
        if !reads.tokens.is_empty() && self.runs(WalletWorker::IdentitySync) {
            for identity_id in &reads.tokens {
                self.token_sync.mark_tokens_due(*identity_id, height);
            }
            self.token_sync.trigger().wake_for_due();
        }
        if reads.names && self.runs(WalletWorker::DpnsSync) {
            self.dpns_sync.sync_loop().trigger().wake();
        }
        if reads.addresses && self.address_sync_runs() {
            self.address_trigger().wake();
        }
        #[cfg(feature = "shielded")]
        if reads.shielded && self.runs(WalletWorker::ShieldedSync) {
            self.shielded_sync.sync_loop().trigger().wake();
        }
    }

    /// Read `own_identities` whole, keys included, at or above the block before `live_from`,
    /// where a stream started live after blocks no stream delivered. The timed read takes an
    /// identity's keys only when its revision moved, and a change of a key's limits does not
    /// move it, so nothing else would notice one made in those blocks.
    ///
    /// Marked even when the DashPay sync does not run, as it can stop while the stream opens:
    /// this is asked once, and the marks wait for the pass it makes when it starts again.
    fn read_missed(&self, own_identities: &BTreeSet<Identifier>, live_from: u64) {
        for identity_id in own_identities {
            self.dashpay_sync
                .mark_identity_due(*identity_id, true, live_from.saturating_sub(1));
        }
        if !own_identities.is_empty() && self.dashpay_sync_runs() {
            self.dashpay_trigger().wake_for_due();
        }
    }

    fn runs(&self, worker: WalletWorker) -> bool {
        #[cfg(test)]
        if self.scripted().is_some() {
            return true;
        }
        self.registry.is_running(worker)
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
                watched.addresses.extend(
                    wallet
                        .platform()
                        .p2pqkh_book()
                        .records()
                        .map(|record| record.address()),
                );
            }
            if identities {
                watched
                    .identities
                    .extend(info.identity_manager.identity_ids());
                watched.own_identities.extend(
                    info.identity_manager
                        .wallet_identity_ids(&wallet.wallet_id()),
                );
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
        // Whether the next stream follows blocks that none delivered. The first one does: what
        // ran before this watch, if anything did, is not known here.
        let mut missed_blocks = true;
        // Matches of transitions this client sent itself, waiting for their sender.
        let mut held: Vec<HeldMatch> = Vec::new();
        loop {
            // No stream is read now, so nothing looks at these again: act on them as they are.
            for held in held.drain(..) {
                self.ask_for(&held.reads, held.height);
            }
            let Some(mut watched) = self.snapshot(cancel).await else {
                return;
            };
            let sent = watched.filters();
            if sent.is_empty() {
                self.stop_streaming();
                resume_from = None;
                profiles_from = None;
                missed_blocks = true;
                if self.waited_out(cancel, RECHECK_INTERVAL).await {
                    return;
                }
                continue;
            }
            let (filters, wakes): (Vec<_>, Vec<_>) = sent.iter().cloned().unzip();
            let covered: BTreeSet<Covered> = wakes.iter().copied().collect();
            let matching = match resolve(&filters, self.sdk.version()) {
                Ok(resolved) => Matching {
                    resolved,
                    wakes,
                    own: OwnIdentities::of(
                        watched.own_identities.iter().copied(),
                        self.sdk.version(),
                    ),
                },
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
                    // The next one starts live, not at the height this one was to go on from.
                    missed_blocks = true;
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
            if covered.contains(&Covered::OwnIdentities) && std::mem::take(&mut missed_blocks) {
                self.read_missed(&watched.own_identities, subscription.resume_height());
            }
            let start = Instant::now() + RECHECK_INTERVAL;
            let mut recheck = tokio::time::interval_at(start, RECHECK_INTERVAL);
            let mut held_check = tokio::time::interval(HELD_MATCH_CHECK_INTERVAL);
            // It is polled only while a match is held: without this, the first one held after a
            // quiet hour would make up for an hour of missed ticks.
            held_check.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut interrupted = false;
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    _ = held_check.tick(), if !held.is_empty() => self.release_held(&mut held),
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
                            // A lagging node can replay a match below the checkpoint
                            // while the subscription still needs polling.
                            if !interrupted {
                                self.set_streamed(&covered, profiles_from);
                            }
                            delay = FIRST_RESUBSCRIBE_DELAY;
                            // Acting on a match can wait for a wallet's lock. A shutdown does
                            // not wait for its holder: what the match would have marked is kept
                            // in memory only.
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return,
                                () = self.act_on(&matching, &event, &mut held) => {}
                            }
                        }
                        Ok(SubscriptionEvent::Checkpoint { .. } | SubscriptionEvent::Resumed) => {
                            interrupted = false;
                            self.set_streamed(&covered, profiles_from);
                            delay = FIRST_RESUBSCRIBE_DELAY;
                        }
                        Ok(SubscriptionEvent::Interrupted) => {
                            interrupted = true;
                            tracing::debug!("state transition stream interrupted; polling");
                            self.stop_streaming();
                        }
                        Err(error) => {
                            // Not resumed from its height: a subscription retries what may
                            // pass, so what ends it (a height no node keeps or this client can
                            // no longer verify, a transition it cannot read) would end one
                            // resumed there too.
                            tracing::debug!(%error, "state transition subscription ended; polling");
                            self.stop_streaming();
                            profiles_from = None;
                            missed_blocks = true;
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

/// What the watch checks a delivered transition against: the subscription's filters with what
/// each wakes, and the wallets' identities.
struct Matching {
    resolved: ResolvedFilters,
    wakes: Vec<Covered>,
    own: OwnIdentities,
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
