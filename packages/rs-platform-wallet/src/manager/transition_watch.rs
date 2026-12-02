//! Wakes the DashPay sync loop when the network commits a contact request
//! for one of the wallets' identities.
//!
//! The watcher reads a state transition subscription
//! ([`Sdk::subscribe_to_state_transitions`]) filtered to `contactRequest`
//! documents created with `toUserId` set to a watched identity. A match
//! only asks the loop for a pass ([`SyncLoop::wake`](super::sync_loop::SyncLoop::wake)):
//! the pass reads the network with its usual proved queries and is the
//! only thing that changes wallet state. A transition shows what executed,
//! not the state now, and a node can leave a match out, so nothing is
//! taken from the transition itself.
//!
//! The loop's interval is untouched. A subscription that cannot be opened
//! (the network does not serve it yet, the nodes have no room, the quorum
//! keys are not known yet) or that ends is opened again later, and until
//! then the wallet learns of contact requests at its interval, as it does
//! without the watcher.
//!
//! Nothing is saved to resume from. The loop's pass has its own cursor, so
//! each subscription starts live and a pass is asked for once it is open:
//! that pass reads whatever was committed before the stream's first block.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dash_platform_queries::subscriptions::{
    DocumentAction, DocumentActionMatch, DocumentFilter, StateTransitionFilter, MAX_FILTERS,
};
use dash_sdk::dpp::platform_value::Value;
use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::subscriptions::{
    StateTransitionSubscription, SubscriptionConfig, SubscriptionEvent,
};
use dash_sdk::{Error, RequestSettings, Sdk};
use dpp::data_contracts::SystemDataContract;
use dpp::prelude::Identifier;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Most identities one filter names: the most values the query grammar
/// lets an `in` clause carry.
const MAX_IDENTITIES_PER_FILTER: usize = 100;

/// How long after a match the loop is asked for a second pass. The match
/// comes from one node and the pass may read another that has not executed
/// the block yet; the second pass reads after it has.
const FOLLOW_UP_DELAY: Duration = Duration::from_secs(2);

/// Wait before opening a subscription again after one could not be opened
/// or ended; doubles per failure in a row up to [`MAX_REOPEN_DELAY`], and
/// starts over once a subscription has given a checkpoint.
const FIRST_REOPEN_DELAY: Duration = Duration::from_secs(15);

/// Longest wait between two attempts to open a subscription.
const MAX_REOPEN_DELAY: Duration = Duration::from_secs(600);

/// Wait before asking again a network that does not serve subscriptions
/// yet. The SDK decides whether it does, and asks the network at most once
/// per epoch, so the attempts in between cost no request.
const UNSERVED_RETRY_INTERVAL: Duration = Duration::from_secs(600);

/// An open subscription.
pub(crate) trait TransitionFeed {
    /// The next transition or checkpoint. An error ends the feed.
    fn next_event(&mut self) -> impl Future<Output = Result<SubscriptionEvent, Error>>;
}

/// Opens subscriptions. The seam the tests replace the SDK at.
pub(crate) trait TransitionSource {
    /// What an open subscription is read through.
    type Feed: TransitionFeed;

    /// Open a subscription to `filters`, starting at the network's tip.
    fn open(
        &self,
        filters: Vec<StateTransitionFilter>,
    ) -> impl Future<Output = Result<Self::Feed, Error>>;
}

/// Subscriptions of the network the SDK is connected to.
pub(crate) struct SdkTransitions(pub(crate) Arc<Sdk>);

impl TransitionSource for SdkTransitions {
    type Feed = StateTransitionSubscription;

    async fn open(&self, filters: Vec<StateTransitionFilter>) -> Result<Self::Feed, Error> {
        // One stream: a match a node leaves out is read at the loop's
        // interval, and every further stream shows one more node which
        // identities belong together.
        //
        // A node that fails the stream is only moved out of the rotation,
        // not banned: the wallet's other requests share the address list,
        // and the node may serve those well.
        let config = SubscriptionConfig {
            sources: 1,
            request_settings: RequestSettings {
                ban_failed_address: Some(false),
                ..RequestSettings::default()
            },
            ..SubscriptionConfig::default()
        };
        self.0
            .subscribe_to_state_transitions(filters, None, Some(config))
            .await
    }
}

impl TransitionFeed for StateTransitionSubscription {
    async fn next_event(&mut self) -> Result<SubscriptionEvent, Error> {
        self.next().await
    }
}

/// The filters matching a contact request sent to any of `identities`:
/// none without identities. Identities past what one subscription can name
/// are left out, and their contact requests are read at the loop's
/// interval.
pub(crate) fn contact_request_filters(
    identities: &BTreeSet<Identifier>,
) -> Vec<StateTransitionFilter> {
    let identities: Vec<Identifier> = identities.iter().copied().collect();
    identities
        .chunks(MAX_IDENTITIES_PER_FILTER)
        .take(MAX_FILTERS)
        .map(|recipients| {
            let to_any_of = WhereClause {
                field: "toUserId".to_string(),
                operator: WhereOperator::In,
                value: Value::Array(recipients.iter().copied().map(Value::from).collect()),
            };
            StateTransitionFilter::Documents(
                DocumentFilter::new(SystemDataContract::Dashpay.id())
                    .with_document_type("contactRequest")
                    .with_action(
                        DocumentActionMatch::new(DocumentAction::Create)
                            .with_new_document_where(to_any_of),
                    ),
            )
        })
        .collect()
}

/// How reading one subscription stopped.
enum Stopped {
    /// The watcher was cancelled.
    Cancelled,
    /// The identities to watch are no longer the ones subscribed to.
    IdentitiesChanged,
    /// The subscription ended.
    Ended(Error),
}

/// Keep a subscription to contact requests for `identities` open and call
/// `wake` for each one committed, until `cancel` fires or `identities` is
/// closed. Every wait is raced against `cancel`, so the watcher stops
/// promptly wherever it is.
pub(crate) async fn watch_contact_requests<S: TransitionSource>(
    source: S,
    mut identities: watch::Receiver<BTreeSet<Identifier>>,
    wake: impl Fn(),
    cancel: CancellationToken,
) {
    let mut reopen_delay = FIRST_REOPEN_DELAY;
    loop {
        let watched = identities.borrow_and_update().clone();
        let filters = contact_request_filters(&watched);
        if filters.is_empty() {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                changed = identities.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
            continue;
        }

        let opened = tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            // An open still in progress is for identities no longer
            // watched: drop it before it sends their filters.
            changed = identities.changed() => {
                if changed.is_err() {
                    return;
                }
                continue;
            }
            opened = source.open(filters) => opened,
        };
        let failure = match opened {
            Ok(mut feed) => {
                // The stream starts after the newest block: a pass now
                // reads what was committed before it.
                wake();
                let stopped = follow(
                    &mut feed,
                    &mut identities,
                    &watched,
                    &wake,
                    &cancel,
                    &mut reopen_delay,
                )
                .await;
                match stopped {
                    Stopped::Cancelled => return,
                    Stopped::IdentitiesChanged => continue,
                    Stopped::Ended(error) => {
                        // What the stream did not get to deliver.
                        wake();
                        error
                    }
                }
            }
            Err(error) => error,
        };

        // A refusal the SDK could not settle (it failed to read the
        // network's version) is retried like any other failure.
        let unserved = matches!(failure, Error::ProtocolVersionNotActive { .. })
            && !failure.is_transient_protocol_version_refusal();
        let wait = if unserved {
            tracing::debug!(error = %failure, "the network does not serve the contact request subscription yet");
            UNSERVED_RETRY_INTERVAL
        } else {
            tracing::debug!(error = %failure, retry_in = ?reopen_delay, "contact request subscription is not open; the sync interval covers until it is");
            let wait = reopen_delay;
            reopen_delay = reopen_delay.saturating_mul(2).min(MAX_REOPEN_DELAY);
            wait
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            changed = identities.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

/// Read `feed` until it ends, the watched identities change or `cancel`
/// fires, calling `wake` for every match and once more
/// [`FOLLOW_UP_DELAY`] after the last one.
async fn follow<F: TransitionFeed>(
    feed: &mut F,
    identities: &mut watch::Receiver<BTreeSet<Identifier>>,
    watched: &BTreeSet<Identifier>,
    wake: &impl Fn(),
    cancel: &CancellationToken,
    reopen_delay: &mut Duration,
) -> Stopped {
    let mut follow_up: Option<Instant> = None;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Stopped::Cancelled,
            changed = identities.changed() => {
                if changed.is_err() {
                    return Stopped::Cancelled;
                }
                if *identities.borrow() != *watched {
                    return Stopped::IdentitiesChanged;
                }
            }
            _ = tokio::time::sleep_until(follow_up.unwrap_or_else(Instant::now)), if follow_up.is_some() => {
                follow_up = None;
                wake();
            }
            event = feed.next_event() => match event {
                Ok(SubscriptionEvent::StateTransition(_)) => {
                    wake();
                    follow_up = Some(Instant::now() + FOLLOW_UP_DELAY);
                }
                // The stream is being served.
                Ok(SubscriptionEvent::Checkpoint { .. }) => *reopen_delay = FIRST_REOPEN_DELAY,
                Err(error) => return Stopped::Ended(error),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::pin::pin;
    use std::rc::Rc;

    use dash_sdk::dash_platform_queries::subscriptions::ResolvedFilters;
    use dash_sdk::platform::subscriptions::StateTransitionEvent;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::StateTransition;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;

    /// A scripted subscription: gives its events in order, then stays
    /// silent like a quiet stream.
    struct ScriptedFeed(VecDeque<Result<SubscriptionEvent, Error>>);

    impl TransitionFeed for ScriptedFeed {
        async fn next_event(&mut self) -> Result<SubscriptionEvent, Error> {
            match self.0.pop_front() {
                Some(event) => event,
                None => std::future::pending().await,
            }
        }
    }

    /// One answer to an attempt to open a subscription.
    enum Open {
        /// The subscription opens and gives these events.
        Feed(Vec<Result<SubscriptionEvent, Error>>),
        /// The open is refused.
        Refused(Error),
        /// The open never answers.
        Hangs,
    }

    /// Answers each open with the next scripted answer and records the
    /// filters asked for. Opens past the script hang.
    #[derive(Clone, Default)]
    struct ScriptedSource {
        opens: Rc<RefCell<VecDeque<Open>>>,
        asked: Rc<RefCell<Vec<Vec<StateTransitionFilter>>>>,
    }

    impl ScriptedSource {
        fn new(opens: Vec<Open>) -> Self {
            Self {
                opens: Rc::new(RefCell::new(opens.into())),
                asked: Rc::default(),
            }
        }

        fn times_asked(&self) -> usize {
            self.asked.borrow().len()
        }
    }

    impl TransitionSource for ScriptedSource {
        type Feed = ScriptedFeed;

        async fn open(&self, filters: Vec<StateTransitionFilter>) -> Result<Self::Feed, Error> {
            self.asked.borrow_mut().push(filters);
            let open = self.opens.borrow_mut().pop_front();
            match open {
                Some(Open::Feed(events)) => Ok(ScriptedFeed(events.into())),
                Some(Open::Refused(error)) => Err(error),
                Some(Open::Hangs) | None => std::future::pending().await,
            }
        }
    }

    fn identity(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    fn watching(identities: &[Identifier]) -> watch::Sender<BTreeSet<Identifier>> {
        watch::Sender::new(identities.iter().copied().collect())
    }

    fn contact_request() -> Result<SubscriptionEvent, Error> {
        Ok(SubscriptionEvent::StateTransition(Box::new(
            StateTransitionEvent {
                block_height: 10,
                block_time_ms: 0,
                protocol_version: PlatformVersion::latest().protocol_version,
                state_transition_hash: [0; 32],
                state_transition: StateTransition::Batch(BatchTransition::V0(Default::default())),
                matched_filters: vec![0],
                matched_batch_positions: vec![0],
            },
        )))
    }

    fn checkpoint() -> Result<SubscriptionEvent, Error> {
        Ok(SubscriptionEvent::Checkpoint { block_height: 10 })
    }

    fn ended() -> Result<SubscriptionEvent, Error> {
        Err(Error::Cancelled("the subscription ended".to_string()))
    }

    fn not_served() -> Error {
        refused(None)
    }

    /// The refusal of an SDK that could not read the network's version.
    fn version_unknown() -> Error {
        refused(Some(Error::Generic("no node answered".to_string())))
    }

    fn refused(cause: Option<Error>) -> Error {
        Error::ProtocolVersionNotActive {
            method: "subscribe_to_state_transitions",
            required: 16,
            feature: None,
            network: 15,
            pinned: false,
            cause: cause.map(Box::new),
        }
    }

    /// Run `watcher` for `time` on the paused clock; `true` if it returned.
    async fn run_for(watcher: &mut (impl Future<Output = ()> + Unpin), time: Duration) -> bool {
        tokio::select! {
            biased;
            _ = watcher => true,
            _ = tokio::time::sleep(time) => false,
        }
    }

    const A_MOMENT: Duration = Duration::from_millis(10);

    #[tokio::test(start_paused = true)]
    async fn should_wake_on_a_contact_request_and_once_more_shortly_after() {
        let source = ScriptedSource::new(vec![Open::Feed(vec![contact_request()])]);
        let identities = watching(&[identity(1)]);
        let wakes = Cell::new(0);
        let mut watcher = pin!(watch_contact_requests(
            source,
            identities.subscribe(),
            || wakes.set(wakes.get() + 1),
            CancellationToken::new(),
        ));

        assert!(!run_for(&mut watcher, A_MOMENT).await);
        assert_eq!(wakes.get(), 2, "one for the open, one for the match");

        assert!(!run_for(&mut watcher, FOLLOW_UP_DELAY).await);
        assert_eq!(wakes.get(), 3, "the follow-up");

        assert!(!run_for(&mut watcher, Duration::from_secs(3600)).await);
        assert_eq!(wakes.get(), 3, "a quiet stream wakes nothing");
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_wake_on_a_checkpoint() {
        let source = ScriptedSource::new(vec![Open::Feed(vec![checkpoint(), checkpoint()])]);
        let identities = watching(&[identity(1)]);
        let wakes = Cell::new(0);
        let mut watcher = pin!(watch_contact_requests(
            source,
            identities.subscribe(),
            || wakes.set(wakes.get() + 1),
            CancellationToken::new(),
        ));

        assert!(!run_for(&mut watcher, Duration::from_secs(60)).await);

        assert_eq!(wakes.get(), 1, "only the pass asked for at the open");
    }

    #[tokio::test(start_paused = true)]
    async fn should_stay_idle_without_identities() {
        let source = ScriptedSource::new(vec![]);
        let identities = watching(&[]);
        let wakes = Cell::new(0);
        let mut watcher = pin!(watch_contact_requests(
            source.clone(),
            identities.subscribe(),
            || wakes.set(wakes.get() + 1),
            CancellationToken::new(),
        ));

        assert!(!run_for(&mut watcher, Duration::from_secs(3600)).await);

        assert_eq!(source.times_asked(), 0);
        assert_eq!(wakes.get(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn should_ask_again_soon_when_the_network_version_could_not_be_read() {
        let source =
            ScriptedSource::new(vec![Open::Refused(version_unknown()), Open::Feed(vec![])]);
        let identities = watching(&[identity(1)]);
        let mut watcher = pin!(watch_contact_requests(
            source.clone(),
            identities.subscribe(),
            || {},
            CancellationToken::new(),
        ));

        assert!(!run_for(&mut watcher, FIRST_REOPEN_DELAY + A_MOMENT).await);

        assert_eq!(source.times_asked(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn should_drop_an_open_in_progress_when_the_watched_identities_change() {
        let source = ScriptedSource::new(vec![Open::Hangs, Open::Feed(vec![])]);
        let identities = watching(&[identity(1)]);
        let mut watcher = pin!(watch_contact_requests(
            source.clone(),
            identities.subscribe(),
            || {},
            CancellationToken::new(),
        ));
        assert!(!run_for(&mut watcher, A_MOMENT).await);
        assert_eq!(source.times_asked(), 1);

        identities.send_replace([identity(2)].into_iter().collect());
        assert!(!run_for(&mut watcher, A_MOMENT).await);

        let asked = source.asked.borrow();
        assert_eq!(asked.len(), 2, "the hanging open was dropped");
        assert_eq!(
            asked[1],
            contact_request_filters(&[identity(2)].into_iter().collect())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_stay_quiet_and_ask_again_later_when_the_network_does_not_serve_subscriptions() {
        let source = ScriptedSource::new(vec![
            Open::Refused(not_served()),
            Open::Feed(vec![contact_request()]),
        ]);
        let identities = watching(&[identity(1)]);
        let wakes = Cell::new(0);
        let mut watcher = pin!(watch_contact_requests(
            source.clone(),
            identities.subscribe(),
            || wakes.set(wakes.get() + 1),
            CancellationToken::new(),
        ));

        assert!(!run_for(&mut watcher, UNSERVED_RETRY_INTERVAL - A_MOMENT).await);
        assert_eq!(source.times_asked(), 1);
        assert_eq!(wakes.get(), 0, "a refusal asks for no pass");

        assert!(!run_for(&mut watcher, A_MOMENT * 2).await);
        assert_eq!(source.times_asked(), 2);
        assert_eq!(wakes.get(), 2, "the network serves it now");
    }

    #[tokio::test(start_paused = true)]
    async fn should_wake_and_open_again_after_the_subscription_ends() {
        let source = ScriptedSource::new(vec![Open::Feed(vec![ended()]), Open::Feed(vec![])]);
        let identities = watching(&[identity(1)]);
        let wakes = Cell::new(0);
        let mut watcher = pin!(watch_contact_requests(
            source.clone(),
            identities.subscribe(),
            || wakes.set(wakes.get() + 1),
            CancellationToken::new(),
        ));

        assert!(!run_for(&mut watcher, A_MOMENT).await);
        assert_eq!(
            wakes.get(),
            2,
            "one for the open, one for what the end cut off"
        );
        assert_eq!(source.times_asked(), 1);

        assert!(!run_for(&mut watcher, FIRST_REOPEN_DELAY).await);
        assert_eq!(source.times_asked(), 2);
        assert_eq!(wakes.get(), 3, "the pass asked for at the second open");
    }

    #[tokio::test(start_paused = true)]
    async fn should_wait_longer_after_each_failed_open_and_start_over_after_a_checkpoint() {
        let refused = || Open::Refused(Error::Generic("no room".to_string()));
        let source = ScriptedSource::new(vec![
            refused(),
            refused(),
            Open::Feed(vec![checkpoint(), ended()]),
            Open::Feed(vec![]),
        ]);
        let identities = watching(&[identity(1)]);
        let mut watcher = pin!(watch_contact_requests(
            source.clone(),
            identities.subscribe(),
            || {},
            CancellationToken::new(),
        ));

        assert!(!run_for(&mut watcher, FIRST_REOPEN_DELAY - A_MOMENT).await);
        assert_eq!(source.times_asked(), 1);
        assert!(!run_for(&mut watcher, A_MOMENT * 2).await);
        assert_eq!(source.times_asked(), 2);

        // The second wait is twice the first.
        assert!(!run_for(&mut watcher, FIRST_REOPEN_DELAY * 2 - A_MOMENT * 3).await);
        assert_eq!(source.times_asked(), 2);
        assert!(!run_for(&mut watcher, A_MOMENT * 2).await);
        assert_eq!(source.times_asked(), 3);

        // The third subscription gave a checkpoint before it ended.
        assert!(!run_for(&mut watcher, FIRST_REOPEN_DELAY).await);
        assert_eq!(source.times_asked(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn should_subscribe_again_when_the_watched_identities_change() {
        let source = ScriptedSource::new(vec![Open::Feed(vec![]), Open::Feed(vec![])]);
        let identities = watching(&[identity(1)]);
        let wakes = Cell::new(0);
        let mut watcher = pin!(watch_contact_requests(
            source.clone(),
            identities.subscribe(),
            || wakes.set(wakes.get() + 1),
            CancellationToken::new(),
        ));
        assert!(!run_for(&mut watcher, A_MOMENT).await);

        identities.send_replace([identity(1), identity(2)].into());
        assert!(!run_for(&mut watcher, A_MOMENT).await);

        let asked = source.asked.borrow();
        assert_eq!(
            *asked,
            vec![
                contact_request_filters(&[identity(1)].into()),
                contact_request_filters(&[identity(1), identity(2)].into()),
            ]
        );
        assert_eq!(wakes.get(), 2, "a pass at each open");
    }

    #[tokio::test(start_paused = true)]
    async fn should_stop_at_once_when_cancelled_wherever_it_waits() {
        let waits = [
            // Without identities.
            (vec![], vec![]),
            // In an open that does not answer.
            (vec![Open::Hangs], vec![identity(1)]),
            // Reading a quiet stream.
            (vec![Open::Feed(vec![])], vec![identity(1)]),
            // Before opening again.
            (vec![Open::Refused(not_served())], vec![identity(1)]),
        ];
        for (opens, watched) in waits {
            let identities = watching(&watched);
            let cancel = CancellationToken::new();
            let mut watcher = pin!(watch_contact_requests(
                ScriptedSource::new(opens),
                identities.subscribe(),
                || {},
                cancel.clone(),
            ));
            assert!(!run_for(&mut watcher, A_MOMENT).await);

            cancel.cancel();

            assert!(run_for(&mut watcher, A_MOMENT).await);
        }
    }

    #[test]
    fn should_build_filters_a_node_accepts() {
        let platform_version = PlatformVersion::latest();
        let dashpay = Arc::new(
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)
                .expect("the DashPay contract"),
        );
        for count in [1, 2, MAX_IDENTITIES_PER_FILTER + 1] {
            let identities: BTreeSet<Identifier> = (0..count)
                .map(|n| {
                    let mut bytes = [0; 32];
                    bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
                    Identifier::from(bytes)
                })
                .collect();

            let filters = contact_request_filters(&identities);

            assert_eq!(filters.len(), count.div_ceil(MAX_IDENTITIES_PER_FILTER));
            ResolvedFilters::resolve(
                filters,
                |id| (*id == SystemDataContract::Dashpay.id()).then(|| Arc::clone(&dashpay)),
                platform_version,
            )
            .expect("a node resolves the filters");
        }
    }

    #[test]
    fn should_watch_no_more_identities_than_one_subscription_can_name() {
        let identities: BTreeSet<Identifier> = (0..MAX_FILTERS * MAX_IDENTITIES_PER_FILTER + 1)
            .map(|n| {
                let mut bytes = [0; 32];
                bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
                Identifier::from(bytes)
            })
            .collect();

        assert_eq!(contact_request_filters(&identities).len(), MAX_FILTERS);
    }

    #[test]
    fn should_build_no_filter_without_identities() {
        assert!(contact_request_filters(&BTreeSet::new()).is_empty());
    }
}
