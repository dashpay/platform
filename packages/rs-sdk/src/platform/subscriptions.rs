//! Subscriptions to committed state transitions.
//!
//! [`Sdk::subscribe_to_events`] opens `subscribeToEvents` streams and
//! returns a [`StateTransitionSubscription`] yielding the transitions that match any of the
//! filters, as the nodes evaluated them, block by block, plus checkpoints. A filter selects
//! document transitions on one data contract, transitions naming platform addresses, or
//! transitions identities signed or are credited by: exactly the closed lists
//! [`StateTransitionFilter::Identities`] states, and no other change to an identity. A
//! transition that failed is never delivered, though it can cost its signer a fee. Nodes serve
//! the stream from protocol version 16; on a network not proven to run it, subscribing is
//! refused.
//!
//! A subscription reads from several sources at once, two by default
//! ([`SubscriptionConfig::sources`]): each is a stream, resumed on its own. A source that opens
//! on a node another source reads from opens again, up to 4 times in a row, and then shares
//! that node, so the sources read from distinct nodes as far as the opens find them. Once a
//! node refused its place to resume from, it holds such an open, unread, and probes for a node
//! of its own: once for each distinct node that refused that place, and not after 4 refusals
//! of it, repeats included, half the refusals that end the subscription. A probe that reaches
//! a node of its own reads from it, and the held stream is dropped once that node moves the
//! place. A probe that gives no node of its own (refused, failing or ending without moving
//! the place, or landing on a taken node) has the source read the held stream at once, rather
//! than open it again, once no other source reads from the held node, without spending a
//! probe. Otherwise the source probes again while a probe is left, a node refusing the place
//! for the first time giving one more, and reads the held stream when none is: a node near the
//! edge of its replay window may not admit the place a second time. A probe that reaches a node of
//! its own is read even when the held node is free, as that node is distinct from the one the
//! other source scanned. The waits between probes start from the first, so a held stream is
//! read well within the time a node keeps it open unread. The nodes come from
//! one rotation that every request of the SDK moves on, so reading from distinct nodes is
//! best effort. The place moving lets it look for a node of its own as before. A node can
//! leave a match out, and no proof shows it, so a transition is delivered whichever source
//! sends it first, and a checkpoint is given only once every source has scanned through its
//! height. As long as every height below a checkpoint was scanned by at least one honest node,
//! nothing below it was left out. A transition another source sends again is not delivered
//! again while the subscription remembers it: up to 10,000 delivered above the checkpoint, the
//! one delivered first forgotten first. Transitions from
//! different sources interleave, so one can come for a height below the transition before it.
//! A source that cannot be read holds the checkpoint back, as a single stream that cannot be
//! read would.
//!
//! Every source starts at the same height: the one asked for, or on a live start the height
//! after the newest block a proved read shows (asked with a proof whatever the SDK's proof
//! setting), so no node's word decides where the sources start. Nothing below that height is
//! delivered, though a node whose chain has not reached it starts lower.
//!
//! What a subscription is worth, when the SDK verifies proofs (the default):
//! - every transition delivered executed, in a block the quorum signed, and its height, time
//!   and protocol version are that block's;
//! - which filters a transition matched, and which positions of a batch, are the node's word:
//!   code that relies on a particular filter evaluates the proved transition itself;
//! - every checkpoint that moves the place to resume from past a block names a height the
//!   chain reached, the quorum signed the block there. A checkpoint at 0, before every block,
//!   and the first one of a stream, at most the height before the one it was opened at, can
//!   come without that proof. They are places to start from, not evidence that a block exists,
//!   and neither moves the place to resume from past a block;
//! - delivery is at least once, and complete as long as every height below a checkpoint was
//!   scanned by at least one honest node: a node can still leave a match out below a
//!   checkpoint, which no proof of a block shows, and a subscription reading from one source
//!   misses it. A transition can be delivered again, so key what is done with one by its block
//!   height and hash;
//! - a transition shows what executed, not the state now: read that with a proved query
//!   before acting on it;
//! - to catch up after being offline, start from a proved read's `metadata.height + 1`.
//!
//! With proofs off, every one of these is the node's word, and the SDK takes it as it takes
//! the node's word for everything else: a transition it cannot decode then ends the
//! subscription too, though the node, not the SDK, may be at fault.
//!
//! A broken stream (including the transport's periodic streaming timeout) is resumed from the
//! height after the highest checkpoint, possibly on another node, so transitions after it may
//! be delivered again. A node that sends something invalid (a wrong hash, indexes or positions out
//! of range, a stream that opens above the height it was asked to start at or with anything
//! but a checkpoint, a checkpoint below an earlier one of its stream, a proof that does not
//! verify or none where one is due) is banned (only moved out of the rotation when
//! `ban_failed_address` is off) and the stream resumed elsewhere. A node that lacks the heights
//! asked for, or has no room for another stream, still serves other requests: the stream moves
//! off it and it is not banned. A transition this SDK cannot decode ends the subscription: the
//! quorum signed the block that executed it, so no node can send one this SDK reads, and the
//! SDK must be upgraded.
//!
//! A missing Platform quorum key also moves the stream off its node without a ban.
//! Each source counts these refusals until its resume height advances or it verifies
//! a message at or above the highest refused block. Replaying earlier proofs leaves
//! the count intact. While interrupted, a newly remembered match above the last
//! delivered checkpoint resets the count on every source. Matches at or below that
//! checkpoint are still delivered without signaling recovery from a higher stall.
//! A local quorum source outage does not count as a missing key, so repeated outages
//! after valid openings can still go unreported.
//!
//! A key can be missing because its source is behind, or because the source no longer has it:
//! a source may serve only recent quorums, so a subscription resumed from an old height can
//! never verify its first blocks. Nothing tells the two apart for certain, so the subscription
//! gives the key a limited time. Once a source was refused for missing keys for 5 minutes, it
//! asks for a proved read at each further refusal. When one verifies above the refused block
//! and the block is refused once more after it, the source gives up on the key. It still
//! retries, and holds the checkpoint back, while another source can go on; once every source
//! has given up, the subscription ends with [`Error::InvalidRequest`]. Catch up with a proved
//! read and subscribe from the following height; an app that cannot wait can do so as soon as
//! the subscription is interrupted.
//!
//! The place to resume from only moves up, and so do the checkpoints an app is given, which
//! makes them safe to save. A node whose chain has not reached that place starts the stream
//! at its own tip, below it: its transitions from the subscription's start on are delivered,
//! possibly again, and its checkpoints are kept back until they pass the place to resume from.
//! A node more than 1,000 blocks short of the height asked for refuses the stream, as a node
//! that pruned a height does. Nodes also differ in how far their state has come: once a node
//! has opened a stream for another source, a node that does not know a filter's data contract
//! yet, or whose replay window has moved past the height asked for, is passed over the same
//! way. Once 8 nodes in a row are
//! passed over, the subscription ends, and the app catches up from a proved read.
//!
//! The subscription gives [`SubscriptionEvent::Interrupted`] once every source has failed
//! 3 attempts in a row or refused 3 messages for missing keys
//! ([`SubscriptionConfig::interrupted_after_failures`]). Unless it ends as above, it keeps
//! reconnecting as long as it is read and gives [`SubscriptionEvent::Resumed`] once a source
//! recovers. An app that also reads the state it watches with proved queries can poll them on a
//! timer while interrupted and let matches trigger them otherwise. What was committed in
//! between follows on replay.
//!
//! ```no_run
//! use dash_sdk::dash_platform_queries::subscriptions::{DocumentFilter, StateTransitionFilter};
//! use dash_sdk::dpp::prelude::Identifier;
//! use dash_sdk::platform::subscriptions::SubscriptionEvent;
//! use dash_sdk::{Error, Sdk};
//!
//! async fn watch(sdk: &Sdk, contract_id: Identifier) -> Result<(), Error> {
//!     let filter = StateTransitionFilter::Documents(
//!         DocumentFilter::new(contract_id).with_document_type("note"),
//!     );
//!     let mut subscription = sdk
//!         .subscribe_to_events(vec![filter], None, None)
//!         .await?;
//!     loop {
//!         match subscription.next().await? {
//!             SubscriptionEvent::StateTransition(event) => {
//!                 println!("matched at height {}", event.block_height)
//!             }
//!             SubscriptionEvent::Checkpoint { block_height } => {
//!                 let _resume_after_restart_from = block_height + 1; // persist this
//!             }
//!             SubscriptionEvent::Interrupted => println!("not streaming: poll instead"),
//!             SubscriptionEvent::Resumed => println!("streaming again"),
//!         }
//!     }
//! }
//! ```

use crate::error::ContextProviderError;
use crate::platform::types::epoch::current_epoch_probe_query;
use crate::platform::{Fetch, ProtocolRequirement, Query, QuerySettings};
use crate::sdk::quorum_key::{
    lacks_platform_quorum_key, verify_fetching_quorum_keys, KeyFetchFailure,
};
use crate::sync::ban_unless_quorum_is_shared;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::subscribe_to_events_response::subscribe_to_events_response_v0::{
    Checkpoint, Responses, StateTransitionMatch,
};
use dapi_grpc::platform::v0::subscribe_to_events_response::Version;
use dapi_grpc::platform::v0::tenderdash_block_proof::Header;
use dapi_grpc::platform::v0::{
    SubscribeToEventsRequest, SubscribeToEventsResponse, TenderdashBlockProof,
};
use dapi_grpc::tonic::{Code, Status};
use dash_context_provider::ContextProvider;
use dash_platform_queries::subscriptions::{
    decode_committed_state_transition, subscribe_request, StateTransitionFilter,
    MAX_START_ABOVE_TIP,
};
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dpp::dashcore::hashes::sha256;
use dpp::dashcore::Network;
use dpp::platform_value::DEFAULT_MAX_VALUE_DECODE_DEPTH;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::block_proof::{
    check_checkpoint, check_state_transition_match, verify_block_proof, BlockProofError,
};
use futures::{Stream, StreamExt};
use rs_dapi_client::transport::{sleep, TransportError, TransportRequest};
use rs_dapi_client::{
    Address, CanRetry, DapiClientError, DapiRequestExecutor, ExecutionError, RequestSettings,
};
use std::collections::{BTreeSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Wait before the first reconnect; doubles per failure in a row, up to the configured cap.
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Nodes in a row that may be passed over, lacking the heights asked for or refusing what
/// another source's node serves, without the place to resume from moving, before the
/// subscription ends.
const MAX_NODES_PASSED_OVER_IN_A_ROW: u32 = 8;

/// Most sources a subscription reads from at once.
pub const MAX_SOURCES: usize = 4;

/// Transitions remembered as given above the checkpoint, so another source sending them again
/// is not given them again. A source that falls far behind keeps the checkpoint low; past this
/// many, the ones given first are forgotten, and could be given again, as delivery is at least
/// once.
const MAX_REMEMBERED_TRANSITIONS: usize = 10_000;

/// Opens in a row a source may land on a node another source reads from before it reads
/// from that node too. Every open moves the rotation of nodes on, so another open usually
/// lands elsewhere; a network with fewer live nodes than sources has to share them.
const MAX_SHARED_NODE_OPENS: u32 = 4;

/// Nodes passed over at a source's place to resume from, a node refusing it again counted
/// again, after which it probes for a node of its own no more and reads from the node another
/// source reads from: half of [`MAX_NODES_PASSED_OVER_IN_A_ROW`], the rest kept in reserve.
/// It also bounds how long a held stream waits unread, to the retries between those refusals.
const MAX_NODES_PASSED_OVER_LOOKING_ON: u32 = MAX_NODES_PASSED_OVER_IN_A_ROW / 2;

/// How long a source is refused for a missing quorum key, without getting past the block, before
/// it looks for a reason to stop waiting for the key ([`Source::give_up_on_the_key`]). A key
/// source that is only behind, as an SPV client that has not seen a new quorum yet, should catch
/// up well within it.
const MISSING_KEY_GRACE: Duration = Duration::from_secs(5 * 60);

/// Settings of a state transition subscription.
#[derive(Debug, Clone)]
pub struct SubscriptionConfig {
    /// Settings for opening each stream.
    pub request_settings: RequestSettings,
    /// A stream that sends nothing for a whole window of this length is resumed; the node
    /// checkpoints every 10 seconds while idle. Default: 60 seconds.
    pub idle_timeout: Duration,
    /// Longest wait between reconnects. Default: 30 seconds.
    pub max_backoff: Duration,
    /// Streams read at once, 1 to [`MAX_SOURCES`]; not a count of nodes. A stream that opens on
    /// a node another stream reads from opens again, up to 4 times in a row, and then shares
    /// that node: with few live nodes, opens that keep landing on taken ones, or nodes that
    /// refuse a stream's height, streams can share a node. Streams open on the nodes the SDK rotates its requests through, its
    /// active set of addresses (5 by default, see `AddressList::with_active_set_size`), so with
    /// fewer there than streams they share them. A node can leave a match out, which no proof
    /// shows; it is delivered as long as a distinct node that scanned its block sends it.
    ///
    /// Every stream sends its node the whole list of filters, so each stream shows another
    /// node operator what the subscription watches together. With 1, the filters still go to
    /// each node a reconnect lands on. Default: 2.
    pub sources: usize,
    /// Each source counts failed or refused opens and broken streams since its last valid
    /// message. It counts refusals for missing Platform keys separately until its resume
    /// height advances or it accepts a proved message at or above the highest refused block.
    /// While interrupted, a newly remembered match above the last delivered checkpoint
    /// also clears this count on every source.
    /// Once every source reaches this limit on either count, the subscription gives
    /// [`SubscriptionEvent::Interrupted`].
    /// At least 1. Default: 3, about 3 seconds of reconnects when nodes answer at once.
    pub interrupted_after_failures: u32,
}

impl Default for SubscriptionConfig {
    fn default() -> Self {
        Self {
            request_settings: RequestSettings::default(),
            idle_timeout: Duration::from_secs(60),
            max_backoff: Duration::from_secs(30),
            sources: 2,
            interrupted_after_failures: 3,
        }
    }
}

/// A committed state transition that matched the subscription's filters. When the SDK
/// verifies proofs, it executed in the block the quorum signed at `block_height`, and the
/// block's time and protocol version are the signed ones.
#[derive(Debug, Clone)]
pub struct StateTransitionEvent {
    /// Height of the block the transition executed in.
    pub block_height: u64,
    /// Block time in milliseconds since the Unix epoch.
    pub block_time_ms: u64,
    /// The protocol version the block executed under.
    pub protocol_version: u32,
    /// SHA-256 of the serialized transition (its Tenderdash hash), computed by the SDK.
    pub state_transition_hash: [u8; 32],
    /// The transition.
    pub state_transition: StateTransition,
    /// The serialized transition as the block holds it: the bytes `state_transition_hash` is
    /// the hash of, which `state_transition` was decoded from. Encoding the decoded transition
    /// again need not give them back, as the decoding of some protocol versions ignores bytes
    /// left over after a transition.
    pub state_transition_bytes: Vec<u8>,
    /// Indexes, in the subscription's filters, of the filters the node matched: its word,
    /// which no proof covers.
    pub matched_filters: Vec<u32>,
    /// For a batch: positions of the document transitions the node matched, its word too.
    pub matched_batch_positions: Vec<u32>,
}

/// One item of a state transition subscription.
#[derive(Debug, Clone)]
pub enum SubscriptionEvent {
    /// A matching transition.
    StateTransition(Box<StateTransitionEvent>),
    /// Every match through `block_height` was delivered, as long as every height through it
    /// was scanned by at least one honest node; resume from `block_height + 1`. Given once
    /// every source has scanned through `block_height`, and only when that height rises, so
    /// each is higher than the one before and the last one is the one to save. It names a block
    /// the quorum signed, unless it is the first of the subscription, at the height before its
    /// start, or at 0, which may come without that proof.
    Checkpoint {
        /// The highest fully scanned height.
        block_height: u64,
    },
    /// Every source reached [`SubscriptionConfig::interrupted_after_failures`] through
    /// consecutive failures or a replay stalled on missing Platform quorum keys.
    /// A lagging node can still deliver matches at or below the last checkpoint while
    /// the subscription is interrupted. Keep reading to reconnect and poll the
    /// watched state until [`SubscriptionEvent::Resumed`], or until the subscription ends
    /// because the key it lacks did not come in time (see the [module documentation](self)).
    Interrupted,
    /// A source sent something valid after [`SubscriptionEvent::Interrupted`]. A source
    /// stalled on missing keys must advance its resume height or verify a message at or
    /// above its highest refused block. A newly remembered match above the last delivered
    /// checkpoint also resumes the subscription, even below the refused block. The match
    /// follows this event.
    Resumed,
}

/// The messages of one stream.
type Messages = Pin<Box<dyn Stream<Item = Result<SubscribeToEventsResponse, Status>> + Send>>;

/// The current stream, the node serving it and when it opened.
struct OpenStream {
    messages: Messages,
    address: Address,
    opened: Clock,
    first_message: FirstMessage,
    /// The last checkpoint this stream sent: a node scans in order, so none is lower.
    last_checkpoint: Option<u64>,
}

/// What a stream must send before anything else: the checkpoint that says where it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstMessage {
    /// A checkpoint no higher than this height, the one before the height the stream was
    /// opened at, and less than [`MAX_START_ABOVE_TIP`] below it. A node starts there, or
    /// lower when its chain has not reached it, which only delivers again. One that starts
    /// higher would move the place to resume from past blocks nobody scanned. No node
    /// starts lower than that: it refuses a start so far above its tip.
    CheckpointUpTo(u64),
    /// It was sent.
    Sent,
}

impl OpenStream {
    /// A stream opened at `from_block_height`.
    fn new(messages: Messages, address: Address, from_block_height: u64) -> Self {
        Self {
            messages,
            address,
            opened: Clock::now(),
            first_message: FirstMessage::CheckpointUpTo(from_block_height.saturating_sub(1)),
            last_checkpoint: None,
        }
    }
}

/// A point in time, to tell how long a stream lived: tokio's clock (which tests can pause), or
/// on wasm, which has no monotonic `Instant`, the wall clock.
struct Clock(
    #[cfg(not(target_arch = "wasm32"))] tokio::time::Instant,
    #[cfg(target_arch = "wasm32")] f64,
);

impl Clock {
    #[cfg(not(target_arch = "wasm32"))]
    fn now() -> Self {
        Self(tokio::time::Instant::now())
    }

    #[cfg(target_arch = "wasm32")]
    fn now() -> Self {
        Self(js_sys::Date::now())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    #[cfg(target_arch = "wasm32")]
    fn elapsed(&self) -> Duration {
        Duration::from_secs_f64((js_sys::Date::now() - self.0).max(0.0) / 1000.0)
    }
}

/// Why a message was not accepted.
enum Refusal {
    /// The node sent something invalid: ban it and resume elsewhere.
    NodeFault(Error),
    /// The context provider cannot give, for now, the key of the quorum a proof names: resume
    /// on another node, without blaming this one.
    AskAnotherNode(Error),
    /// The subscription cannot continue: the quorum signed a transition this SDK cannot
    /// read, which no node can change, or this SDK cannot verify any proof.
    Ends(Error),
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        Refusal::NodeFault(error)
    }
}

/// A pending open of a stream, reporting the node serving it.
type Opening = Pin<
    Box<dyn Future<Output = Result<(Messages, Address), ExecutionError<DapiClientError>>> + Send>,
>;
/// Opens a stream for a request, for every source of a subscription.
type Opener = Arc<dyn Fn(SubscribeToEventsRequest) -> Opening + Send + Sync>;
/// A message being verified, which gives the message back with the outcome, and whether its
/// proofs were verified.
type Verifying =
    Pin<Box<dyn Future<Output = (SubscribeToEventsResponse, Result<bool, Refusal>)> + Send>>;
/// What each source of a subscription reads from, by source.
type NodesInUse = Arc<Mutex<Vec<SourceNode>>>;

/// The node a source of a subscription reads from.
#[derive(Debug, Clone, Default)]
struct SourceNode {
    /// The node it reads from now, if it reads from one.
    now: Option<Address>,
    /// Whether a node has opened a stream for it: some node serves the subscription's filters,
    /// though the source may be between streams now.
    served: bool,
}
/// A proved read of the network: the height it was proved at, or `None` when it failed.
type KeyProbe = Pin<Box<dyn Future<Output = Option<u64>> + Send>>;
/// A pending wait, kept across calls so cancelling `next()` does not restart it.
type Timer = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A running subscription; see the [module documentation](self).
pub struct StateTransitionSubscription {
    sources: Vec<Source>,
    /// The height every source started at.
    start: u64,
    /// The checkpoint given last: the highest height every source has scanned through.
    checkpoint: Option<u64>,
    /// The transitions given above `checkpoint`, by height and hash, which another source
    /// may send again.
    delivered: BTreeSet<(u64, [u8; 32])>,
    /// The same transitions, in the order they were given: past
    /// [`MAX_REMEMBERED_TRANSITIONS`], the one given first is forgotten.
    given_order: VecDeque<(u64, [u8; 32])>,
    /// Which source is polled first, in turn.
    turn: usize,
    /// Why the subscription ended, once it has.
    terminated: Option<String>,
    /// Per-source threshold for consecutive failures or refusals for missing keys.
    interrupted_after: u32,
    /// Whether [`SubscriptionEvent::Interrupted`] is still in effect. A lagging node
    /// can send matches before [`SubscriptionEvent::Resumed`].
    interrupted: bool,
    /// The event a source gave with the change that resumed the subscription, given next.
    pending: Option<SubscriptionEvent>,
}

/// One stream of a subscription at a time, from one node at a time: it opens, verifies and
/// resumes on its own. It opens again when it lands on a node another source reads from, up
/// to [`MAX_SHARED_NODE_OPENS`] times in a row, and then shares that node. Once a node was
/// passed over at its place to resume from, it holds such an open, unread, while it probes for
/// a node of its own, once for each distinct node passed over there and not once
/// [`MAX_NODES_PASSED_OVER_LOOKING_ON`] refusals were counted there, repeats included; when no
/// probe finds one, it reads the held stream.
struct Source {
    sdk: Sdk,
    filters: Vec<StateTransitionFilter>,
    config: SubscriptionConfig,
    open: Opener,
    /// The open in progress, kept across calls so cancelling `next()` does not restart it.
    opening: Option<Opening>,
    /// Whether a failing node is banned, or only moved out of the rotation.
    ban_failed_address: bool,
    /// The current stream.
    stream: Option<OpenStream>,
    /// Where the next stream starts: the height after its highest checkpoint, at first the
    /// subscription's start.
    resume_from: u64,
    /// The height the subscription started at. A match below it comes from a node whose chain
    /// had not reached it and started lower: it was not asked for, so it is dropped before it
    /// is decoded.
    start: u64,
    /// The verification of a message read from the stream and not yet taken or refused,
    /// which owns the message. It can wait for the key of a quorum to be fetched, and reading
    /// the subscription's other sources cancels the call that waits for it: it is kept here,
    /// fetch and all, and the next call goes on where it was.
    verifying: Option<Verifying>,
    /// Nodes in a row passed over, since the place to resume from moved.
    passed_over_in_a_row: u32,
    /// Those nodes, the ones whose address is known, each once: each gives the source one probe
    /// for a node of its own. At most [`MAX_NODES_PASSED_OVER_IN_A_ROW`], as the source ends at
    /// that many passed over.
    refused_here: Vec<Address>,
    /// The wait before the next reconnect, and the one after it.
    retry: Option<Timer>,
    retry_delay: Duration,
    idle: IdleWatch,
    /// Why the source ended, once it has.
    terminated: Option<String>,
    /// Its place among the subscription's sources, and the nodes they read from.
    slot: usize,
    nodes: NodesInUse,
    /// Opens in a row that landed on a node another source reads from.
    shared_node_opens: u32,
    /// Probes for a node of its own started since a node was passed over, at this place to
    /// resume from: one per node in `refused_here`, or one when none is known. Only the place
    /// moving resets it.
    probes_since_refused: u32,
    /// The stream a node another source reads from opened at this place to resume from, after
    /// a node was passed over there, held unread while the source probes for a node of its
    /// own. It is read at once when a probe ends without moving the place and no probe is
    /// left, and dropped once a node of its own moves the place. It is held, not opened again
    /// later, because a node near the edge of its replay window may not admit the place again.
    held: Option<(Messages, Address)>,
    /// Opens that failed or were refused, and streams that broke, since a stream last sent
    /// something valid.
    failures_in_a_row: u32,
    /// Refusals for missing Platform keys at this resume position. A newly remembered
    /// match above the delivered checkpoint can also clear them while interrupted.
    missing_key_refusals: u32,
    highest_refused_height: Option<u64>,
    /// When the first of those refusals was.
    missing_key_since: Option<Clock>,
    /// The proved read that tells whether later blocks verify without the missing key, kept
    /// across calls so cancelling `next()` does not restart it.
    key_probe: Option<KeyProbe>,
    /// The height that read was proved at.
    later_proved_at: Option<u64>,
    /// Why this source has given up on the missing key. The subscription ends once all have.
    gave_up: Option<String>,
}

/// Notices a stream that sent nothing for a whole window, with one timer however many messages
/// arrive (on wasm a dropped timer runs until it fires), so silence is noticed after one to two
/// windows.
struct IdleWatch {
    window: Option<Timer>,
    /// Whether a message arrived, or a stream opened, during the current window.
    heard: bool,
}

impl IdleWatch {
    fn heard(&mut self) {
        self.heard = true;
    }

    /// Completes once a whole `window` passes in which nothing was heard.
    async fn silent(&mut self, window: Duration) {
        loop {
            self.window
                .get_or_insert_with(|| Box::pin(sleep(window)))
                .as_mut()
                .await;
            self.window = None;
            if !std::mem::take(&mut self.heard) {
                return;
            }
        }
    }
}

impl Sdk {
    /// Subscribe to committed state transitions matching any of `filters` (1 to
    /// [`MAX_FILTERS`](dash_platform_queries::subscriptions::MAX_FILTERS)), scanning from
    /// `from_block_height` (inclusive). When it is `None`, a live start, the subscription first
    /// reads the network with a proof, whatever the SDK's proof setting, and scans from the
    /// block after the newest one that read shows. Every source starts there. The first source's stream is
    /// opened here, as a reopen would be: a refused request fails here, a transient failure is
    /// retried by [`StateTransitionSubscription::next`], which opens the other sources.
    ///
    /// Nodes serve the stream from protocol version 16. Before the network is proven to run it,
    /// the call is refused with [`Error::ProtocolVersionNotActive`] and no stream is opened. A
    /// number of sources outside 1 to [`MAX_SOURCES`] is refused with [`Error::Config`], and
    /// filters no node takes, whatever their data contracts say, with
    /// [`Error::InvalidRequest`], both before anything is sent.
    pub async fn subscribe_to_events(
        &self,
        filters: Vec<StateTransitionFilter>,
        from_block_height: Option<u64>,
        config: Option<SubscriptionConfig>,
    ) -> Result<StateTransitionSubscription, Error> {
        let config = config.unwrap_or_default();
        if !(1..=MAX_SOURCES).contains(&config.sources) {
            return Err(Error::Config(format!(
                "a subscription reads from 1 to {MAX_SOURCES} sources, not {}",
                config.sources
            )));
        }
        // A node of an older release does not know the method. Checked once: a network's
        // protocol version never goes down, so every reopen is served too.
        let first_request = subscribe_request(&filters, from_block_height)?;
        self.ensure_network_serves(
            ProtocolRequirement::of_request(&first_request),
            Some(config.request_settings),
        )
        .await?;
        // One height for every source, which no node's word sets: a live start taken from one
        // stream's opening checkpoint would let its node move every source past a block.
        let start = match from_block_height {
            Some(height) => height,
            None => self.live_start_height(config.request_settings).await?,
        };
        let sdk = self.clone();
        let settings = config.request_settings;
        let open: Opener = Arc::new(move |request| {
            let sdk = sdk.clone();
            Box::pin(async move {
                let response = sdk.execute(request, settings).await?;
                Ok((Box::pin(response.inner) as Messages, response.address))
            })
        });
        let mut subscription =
            StateTransitionSubscription::new(self.clone(), filters, config, open, start);
        if let Some(first) = subscription.sources.first_mut() {
            first.reopen().await?;
        }
        Ok(subscription)
    }

    /// Where a live start scans from: the block after the newest one a proved read of the
    /// network shows. It is asked with a proof whatever this SDK's proof setting, as the
    /// protocol gate's probe is, which the query needs. A node whose chain is behind shows an
    /// older block, which only starts the subscription earlier.
    async fn live_start_height(&self, settings: RequestSettings) -> Result<u64, Error> {
        Ok(self.proved_height(settings).await?.saturating_add(1))
    }

    /// The height of the newest block a proved read of the network shows.
    async fn proved_height(&self, mut settings: RequestSettings) -> Result<u64, Error> {
        let request = current_epoch_probe_query().query(&QuerySettings {
            prove: true,
            ..self.query_settings()
        })?;
        if !self.prove() {
            // As for the probe: an SDK that does not ask for proofs may hold a context provider
            // that cannot give quorum keys, and the read then fails on every node, which says
            // nothing about the nodes.
            settings.ban_failed_address = Some(false);
        }
        let (_, metadata) =
            ExtendedEpochInfo::fetch_with_metadata(self, request, Some(settings)).await?;
        Ok(metadata.height)
    }
}

impl StateTransitionSubscription {
    fn new(
        sdk: Sdk,
        filters: Vec<StateTransitionFilter>,
        config: SubscriptionConfig,
        open: Opener,
        start: u64,
    ) -> Self {
        let count = config.sources.clamp(1, MAX_SOURCES);
        let interrupted_after = config.interrupted_after_failures.max(1);
        let nodes: NodesInUse = Arc::new(Mutex::new(vec![SourceNode::default(); count]));
        let sources = (0..count)
            .map(|slot| {
                Source::new(
                    sdk.clone(),
                    filters.clone(),
                    config.clone(),
                    Arc::clone(&open),
                    start,
                    (slot, Arc::clone(&nodes)),
                )
            })
            .collect();
        Self {
            sources,
            start,
            checkpoint: None,
            delivered: BTreeSet::new(),
            given_order: VecDeque::new(),
            turn: 0,
            terminated: None,
            interrupted_after,
            interrupted: false,
            pending: None,
        }
    }

    /// The next matching transition or checkpoint, from whichever source has one, or the
    /// news that streaming was interrupted or resumed. Cancel-safe. Broken streams are resumed
    /// without limit; an error means the subscription cannot continue (the request was
    /// refused, a transition this SDK cannot decode was delivered, the SDK is not configured
    /// to verify the proofs it asked for, the key of the quorum that signed a block to read did
    /// not come in time, or node after node was passed over), and every later call fails too. What every source had in progress is dropped then, its streams and any
    /// quorum key fetch included.
    pub async fn next(&mut self) -> Result<SubscriptionEvent, Error> {
        if let Some(reason) = &self.terminated {
            return Err(Error::Cancelled(format!(
                "the subscription ended: {reason}"
            )));
        }
        loop {
            if let Some(event) = self.pending.take() {
                return Ok(event);
            }
            // Failures made outside a read, the first open of the subscription's, may already
            // interrupt it: say so before waiting for the next attempt.
            if let Some(change) = self.streaming_change() {
                return Ok(change);
            }
            if let Some(error) = self.every_source_gave_up() {
                return Err(self.end(error));
            }
            // Each source is polled first in turn. A source replaying history almost always
            // has a message ready, and one polled after it every time would go unread until
            // its node dropped it for not reading.
            self.turn = self.turn.wrapping_add(1);
            let read = {
                let mut reads: Vec<_> = self
                    .sources
                    .iter_mut()
                    .map(|source| Box::pin(source.read()))
                    .collect();
                let first = self.turn % reads.len().max(1);
                reads.rotate_left(first);
                futures::future::select_all(reads).await.0
            };
            match read {
                Ok(event) => {
                    let event = event.and_then(|event| self.merge(event));
                    // News of streaming goes first: a source that resumes the subscription
                    // does it with the message that carries its event.
                    if let Some(change) = self.streaming_change() {
                        self.pending = event;
                        return Ok(change);
                    }
                    if let Some(event) = event {
                        return Ok(event);
                    }
                }
                Err(error) => return Err(self.end(error)),
            }
        }
    }

    /// End the subscription for `error`, which it gives back.
    fn end(&mut self, error: Error) -> Error {
        let reason = error.to_string();
        for source in &mut self.sources {
            source.stop(reason.clone());
        }
        self.terminated = Some(reason);
        error
    }

    /// The error that ends the subscription once every source has given up on a missing quorum
    /// key, as the source furthest behind gives it. While one has not, it may still deliver.
    fn every_source_gave_up(&self) -> Option<Error> {
        if self.sources.iter().any(|source| source.gave_up.is_none()) {
            return None;
        }
        let behind = self
            .sources
            .iter()
            .min_by_key(|source| source.resume_from)?;
        behind.gave_up.clone().map(Error::InvalidRequest)
    }

    /// The height a new subscription would start from: the highest checkpoint + 1, the
    /// lowest of its sources', at first the height it started at. It never goes down.
    pub fn resume_height(&self) -> u64 {
        self.sources
            .iter()
            .map(Source::resume_height)
            .min()
            .unwrap_or(self.start)
    }

    /// Consume the subscription as a stream of events, which ends after the first error.
    pub fn into_stream(self) -> impl Stream<Item = Result<SubscriptionEvent, Error>> {
        futures::stream::unfold(Some(self), |subscription| async move {
            let mut subscription = subscription?;
            let item = subscription.next().await;
            let next = item.is_ok().then_some(subscription);
            Some((item, next))
        })
    }

    /// What the app is given of a source's event. A transition goes once, whichever source
    /// sends it first, while it is remembered: up to [`MAX_REMEMBERED_TRANSITIONS`] given above
    /// the checkpoint, the one given first forgotten first. One forgotten, or at or below the
    /// checkpoint given, may go again, as delivery is at least once. A checkpoint goes when the height every source has scanned through rises:
    /// as long as every height below it was scanned by at least one honest node, nothing below
    /// it was left out.
    fn merge(&mut self, event: SubscriptionEvent) -> Option<SubscriptionEvent> {
        match event {
            SubscriptionEvent::StateTransition(transition) => {
                let above = self
                    .checkpoint
                    .is_none_or(|checkpoint| transition.block_height > checkpoint);
                if above {
                    let key = (transition.block_height, transition.state_transition_hash);
                    if !self.delivered.insert(key) {
                        return None;
                    }
                    self.given_order.push_back(key);
                    if self.given_order.len() > MAX_REMEMBERED_TRANSITIONS {
                        if let Some(first) = self.given_order.pop_front() {
                            self.delivered.remove(&first);
                        }
                    }
                    // At or below the checkpoint we forget matches and deliver even
                    // repeats, so only a newly remembered match shows progress here.
                    if self.interrupted {
                        for source in &mut self.sources {
                            source.clear_missing_key_refusals();
                        }
                    }
                }
                Some(SubscriptionEvent::StateTransition(transition))
            }
            SubscriptionEvent::Checkpoint { .. } => {
                // A repeated opening can be the first checkpoint we see while stalled.
                if self.interrupted && self.all_sources_stalled() {
                    return None;
                }
                let lowest = self.resume_height().checked_sub(1)?;
                if self.checkpoint.is_some_and(|given| lowest <= given) {
                    return None;
                }
                self.checkpoint = Some(lowest);
                // Most checkpoints pass no remembered transition: then nothing is scanned.
                if self
                    .delivered
                    .first()
                    .is_some_and(|(height, _)| *height <= lowest)
                {
                    self.delivered = self.delivered.split_off(&(lowest + 1, [0; 32]));
                    self.given_order.retain(|(height, _)| *height > lowest);
                }
                Some(SubscriptionEvent::Checkpoint {
                    block_height: lowest,
                })
            }
            // Sources give neither: the subscription tells them from the sources' failures.
            SubscriptionEvent::Interrupted | SubscriptionEvent::Resumed => None,
        }
    }

    fn all_sources_stalled(&self) -> bool {
        self.sources.iter().all(|source| {
            source.failures_in_a_row >= self.interrupted_after
                || source.missing_key_refusals >= self.interrupted_after
        })
    }

    /// Report when the last source stops streaming or the first one recovers.
    fn streaming_change(&mut self) -> Option<SubscriptionEvent> {
        let interrupted = self.all_sources_stalled();
        if interrupted == self.interrupted {
            return None;
        }
        self.interrupted = interrupted;
        Some(if interrupted {
            tracing::debug!("state transition subscription interrupted: no source can stream");
            SubscriptionEvent::Interrupted
        } else {
            SubscriptionEvent::Resumed
        })
    }
}

impl Source {
    fn new(
        sdk: Sdk,
        filters: Vec<StateTransitionFilter>,
        config: SubscriptionConfig,
        open: Opener,
        resume_from: u64,
        (slot, nodes): (usize, NodesInUse),
    ) -> Self {
        // The settings `DapiClient::execute` applies to each open.
        let ban_failed_address = sdk
            .dapi_client_settings
            .override_by(SubscribeToEventsRequest::SETTINGS_OVERRIDES)
            .override_by(config.request_settings)
            .finalize()
            .ban_failed_address;
        Self {
            sdk,
            filters,
            config,
            open,
            opening: None,
            ban_failed_address,
            stream: None,
            resume_from,
            start: resume_from,
            verifying: None,
            passed_over_in_a_row: 0,
            refused_here: Vec::new(),
            retry: None,
            retry_delay: FIRST_RETRY_DELAY,
            idle: IdleWatch {
                window: None,
                heard: true,
            },
            terminated: None,
            slot,
            nodes,
            shared_node_opens: 0,
            probes_since_refused: 0,
            held: None,
            failures_in_a_row: 0,
            missing_key_refusals: 0,
            highest_refused_height: None,
            missing_key_since: None,
            key_probe: None,
            later_proved_at: None,
            gave_up: None,
        }
    }

    /// Read one message of this source, or open its stream: the event it gives, if any.
    /// Cancel-safe. Broken streams are resumed without limit; an error means the source cannot
    /// continue, and every later call fails too.
    async fn read(&mut self) -> Result<Option<SubscriptionEvent>, Error> {
        if let Some(reason) = &self.terminated {
            return Err(Error::Cancelled(format!(
                "the subscription ended: {reason}"
            )));
        }
        let read = self.step().await;
        if let Err(error) = &read {
            self.stop(error.to_string());
        }
        read
    }

    /// The next matching transition or checkpoint of this source, as [`Self::read`] gives them.
    #[cfg(test)]
    async fn next(&mut self) -> Result<SubscriptionEvent, Error> {
        loop {
            if let Some(event) = self.read().await? {
                return Ok(event);
            }
        }
    }

    /// The height this source's next stream would start from: its highest checkpoint + 1, at
    /// first the subscription's start. It never goes down.
    fn resume_height(&self) -> u64 {
        self.resume_from
    }

    /// End this source for `reason`: drop its stream and leave its node, and drop what it had
    /// in progress, a held stream, the open, the verification and any quorum key fetch it waits
    /// for, and its timers, so a subscription kept after it ended holds none of them. The place to resume
    /// from stays.
    fn stop(&mut self, reason: String) {
        self.terminated = Some(reason);
        self.close_stream();
        self.held = None;
        self.opening = None;
        self.verifying = None;
        self.key_probe = None;
        self.retry = None;
        self.idle.window = None;
    }

    /// Take the stream, and leave its node to the other sources.
    fn close_stream(&mut self) -> Option<OpenStream> {
        self.read_from(None);
        self.stream.take()
    }

    /// Record the node this source reads from.
    fn read_from(&self, address: Option<Address>) {
        if let Ok(mut nodes) = self.nodes.lock() {
            if let Some(node) = nodes.get_mut(self.slot) {
                node.served |= address.is_some();
                node.now = address;
            }
        }
    }

    /// Whether another source of the subscription reads from `address`.
    fn read_by_another(&self, address: &Address) -> bool {
        self.nodes.lock().is_ok_and(|nodes| {
            nodes
                .iter()
                .enumerate()
                .any(|(slot, node)| slot != self.slot && node.now.as_ref() == Some(address))
        })
    }

    /// Whether a node has opened a stream for another source of the subscription: some node
    /// serves the filters, though that source may be between streams now.
    fn another_source_was_served(&self) -> bool {
        self.nodes.lock().is_ok_and(|nodes| {
            nodes
                .iter()
                .enumerate()
                .any(|(slot, node)| slot != self.slot && node.served)
        })
    }

    /// Whether `status` refuses the node rather than the request: it lacks the heights asked
    /// for, or, once a node has opened a stream for another source of the subscription, it
    /// does not know a filter's data contract yet (`NotFound`) or its replay window has moved
    /// past the height asked for (`OutOfRange`), as a node whose state is a little ahead or
    /// behind does. The stream moves off the node, which is not banned, up to
    /// [`MAX_NODES_PASSED_OVER_IN_A_ROW`] nodes in a row. Before then, both refuse the request.
    fn passed_over(&self, status: &Status) -> bool {
        lacks_heights(status)
            || (matches!(status.code(), Code::NotFound | Code::OutOfRange)
                && self.another_source_was_served())
    }

    /// Read one message, or reopen the stream if it broke; `None` when there is no event yet.
    async fn step(&mut self) -> Result<Option<SubscriptionEvent>, Error> {
        if let Some(probe) = self.key_probe.as_mut() {
            // The key can have come meanwhile, so the block is tried once more before this counts.
            self.later_proved_at = probe.await;
            self.key_probe = None;
        }
        let Some(stream) = self.stream.as_mut() else {
            self.reopen().await?;
            return Ok(None);
        };
        // A message read earlier may still be being verified.
        if self.verifying.is_none() {
            let message = {
                let message = stream.messages.next();
                let silent = self.idle.silent(self.config.idle_timeout);
                futures::pin_mut!(silent);
                match futures::future::select(message, silent).await {
                    futures::future::Either::Left((message, _)) => Some(message),
                    futures::future::Either::Right(_) => None,
                }
            };
            let broken = match message {
                Some(Some(Ok(response))) => {
                    self.idle.heard();
                    self.start_verifying(response);
                    None
                }
                Some(Some(Err(status))) if is_transient(&status) || self.passed_over(&status) => {
                    let passed_over = self.passed_over(&status);
                    let node = self.stream.as_ref().map(|stream| stream.address.clone());
                    if passed_over && self.gives_up_on_the_nodes(node.as_ref()) {
                        return Err(status_error(status));
                    }
                    // A node passed over serves everything else: the next stream moves off it,
                    // as off one that failed this stream, and it is not banned.
                    let evict = is_server_failure(&status) || passed_over;
                    Some((status_error(status), false, evict))
                }
                Some(Some(Err(status))) => return Err(status_error(status)),
                Some(None) => Some((
                    Error::Cancelled("the node ended the stream".to_string()),
                    false,
                    false,
                )),
                // Never a ban nor an eviction: a client that is offline would blame every node.
                None => Some((
                    Error::TimeoutReached(
                        self.config.idle_timeout,
                        "no message on the state transition stream".to_string(),
                    ),
                    false,
                    false,
                )),
            };
            if let Some((cause, ban, evict)) = broken {
                return self.broken(cause, ban, evict);
            }
        }
        let (cause, ban, evict) = match self.take_verified().await {
            Ok(event) => return Ok(event),
            Err(Refusal::NodeFault(fault)) => (fault, true, false),
            Err(Refusal::AskAnotherNode(cause)) => (cause, false, true),
            Err(Refusal::Ends(error)) => return Err(error),
        };
        self.broken(cause, ban, evict)
    }

    /// Drop the stream that broke for `cause`, ban its node or move the next stream off it,
    /// and schedule the reopen. A probe that broke before moving the place has the source read
    /// the held stream at once, unless a probe is left and another source still reads from the
    /// held node.
    fn broken(
        &mut self,
        cause: Error,
        ban: bool,
        evict: bool,
    ) -> Result<Option<SubscriptionEvent>, Error> {
        let Some(stream) = self.close_stream() else {
            return Ok(None);
        };
        if ban {
            self.blame(Some(&stream.address), &cause);
        } else if evict {
            // `execute` returned before the failure, so it moved nothing off this node.
            self.sdk.address_list().evict_from_rotation(&stream.address);
        }
        // A stream that lived a whole idle window was not a failure in a row: without this, the
        // transport's streaming timeout on a quiet chain (no new checkpoint height) would grow
        // the wait before every reconnect up to the cap.
        if stream.opened.elapsed() >= self.config.idle_timeout {
            self.retry_delay = FIRST_RETRY_DELAY;
        }
        self.failures_in_a_row = self.failures_in_a_row.saturating_add(1);
        tracing::debug!(%cause, "state transition stream broke; resuming");
        if self.held.is_some() && (self.held_node_is_free() || !self.probe_once_more()) {
            self.read_held();
            return Ok(None);
        }
        self.schedule_retry();
        Ok(None)
    }

    /// Open a new stream once the wait after the last break has passed. A transient failure
    /// schedules another attempt.
    async fn reopen(&mut self) -> Result<(), Error> {
        if let Some(retry) = self.retry.as_mut() {
            retry.await;
            self.retry = None;
        }
        let opening = match self.opening.take() {
            Some(opening) => opening,
            None => (self.open)(subscribe_request(&self.filters, Some(self.resume_from))?),
        };
        let opened = self.opening.insert(opening).await;
        self.opening = None;
        match opened {
            Ok((messages, address)) => {
                // Another source reads from this node, and a node that leaves a match out
                // would leave it out of both: open again, on the next node of the rotation.
                let taken = self.read_by_another(&address);
                // A probe, while a stream is held: a node of its own is read, distinct from the
                // one the other source scanned, and the held stream kept until that node moves
                // the place. One another source reads from spends the probe, unless the held
                // node is no longer read by another source: it is a node of its own then, and
                // admitted the place, so it is read.
                if self.held.is_some() {
                    if !taken {
                        self.read_stream(messages, address);
                    } else if self.held_node_is_free() || !self.probe_once_more() {
                        self.read_held();
                    }
                    return Ok(());
                }
                if taken {
                    if self.passed_over_in_a_row == 0 {
                        if self.shared_node_opens < MAX_SHARED_NODE_OPENS {
                            self.shared_node_opens += 1;
                            return Ok(());
                        }
                    } else if self.probe_once_more() {
                        // Once a node was passed over at this place, this node serves the place
                        // and the next may not, and this node may not admit it again near the
                        // edge of its replay window: hold its stream, and probe at once. The
                        // waits between probes start from the first, so earlier failures do not
                        // keep the held stream unread past the time its node keeps it open.
                        self.held = Some((messages, address));
                        self.retry_delay = FIRST_RETRY_DELAY;
                        return Ok(());
                    }
                }
                self.read_stream(messages, address);
                Ok(())
            }
            Err(error) => {
                // `DapiClient::execute` already blamed the node for retryable failures. A
                // node passed over is not at fault: it is only moved out of the rotation.
                let transient = match &error.inner {
                    DapiClientError::Transport(TransportError::Grpc(status))
                        if self.passed_over(status) =>
                    {
                        if let Some(address) = &error.address {
                            self.sdk.address_list().evict_from_rotation(address);
                        }
                        !self.gives_up_on_the_nodes(error.address.as_ref())
                    }
                    DapiClientError::Transport(TransportError::Grpc(status)) => {
                        is_transient(status)
                    }
                    other => other.can_retry() || other.is_no_available_addresses(),
                };
                // A probe that failed: probe once more, or read the held stream, whose node
                // admitted this same request. A probe starts only while one more refusal
                // cannot end the source.
                if self.held.is_some() {
                    tracing::debug!(error = %error.inner, "probe for another node failed");
                    self.failures_in_a_row = self.failures_in_a_row.saturating_add(1);
                    if self.held_node_is_free() || !self.probe_once_more() {
                        self.read_held();
                    } else {
                        self.schedule_retry();
                    }
                    return Ok(());
                }
                if !transient {
                    return Err(Error::from(error.inner));
                }
                self.failures_in_a_row = self.failures_in_a_row.saturating_add(1);
                tracing::debug!(error = %error.inner, "cannot reopen the state transition stream; retrying");
                self.schedule_retry();
                Ok(())
            }
        }
    }

    /// Count a node passed over, `node` when it is known. `true` once so many were in a row,
    /// without the place to resume from moving, that the subscription ends: the heights are
    /// pruned on the nodes this SDK reaches, a checkpoint named a height the chain has not
    /// reached, or no node serves this source what another source's node served. Either way no
    /// stream will come, and the app must catch up from a proved read.
    ///
    /// A node that had not refused this place before gives the source one more probe for a
    /// node of its own; one refusing it again does not, as the rotation can return the same
    /// node.
    fn gives_up_on_the_nodes(&mut self, node: Option<&Address>) -> bool {
        if let Some(node) = node {
            if !self.refused_here.contains(node) {
                self.refused_here.push(node.clone());
            }
        }
        self.passed_over_in_a_row += 1;
        self.passed_over_in_a_row >= MAX_NODES_PASSED_OVER_IN_A_ROW
    }

    /// Whether the source probes for a node of its own once more, after a node was passed over
    /// at this place: once per node in `refused_here` (once when none is known), and not after
    /// [`MAX_NODES_PASSED_OVER_LOOKING_ON`] refusals, which also keeps one more refusal from
    /// ending the source while a stream is held. Counts the probe.
    fn probe_once_more(&mut self) -> bool {
        let probes = self.refused_here.len().max(1);
        let once_more = (self.probes_since_refused as usize) < probes
            && self.passed_over_in_a_row < MAX_NODES_PASSED_OVER_LOOKING_ON;
        if once_more {
            self.probes_since_refused += 1;
        }
        once_more
    }

    /// Read `messages` from the node at `address`, opened at the place to resume from.
    fn read_stream(&mut self, messages: Messages, address: Address) {
        self.shared_node_opens = 0;
        self.read_from(Some(address.clone()));
        self.stream = Some(OpenStream::new(messages, address, self.resume_from));
        self.idle.heard();
    }

    /// Whether a stream is held whose node no other source reads from any more: a node of the
    /// source's own, which admitted the place.
    fn held_node_is_free(&self) -> bool {
        self.held
            .as_ref()
            .is_some_and(|(_, address)| !self.read_by_another(address))
    }

    /// Read the held stream, if any: its node admitted the place to resume from.
    fn read_held(&mut self) {
        if let Some((messages, address)) = self.held.take() {
            self.read_stream(messages, address);
        }
    }

    fn schedule_retry(&mut self) {
        let delay = self.retry_delay.min(self.config.max_backoff);
        self.retry = Some(Box::pin(sleep(delay)));
        self.retry_delay = delay.saturating_mul(2);
    }

    /// Ban the node, or when banning is disabled, only move the next stream off it.
    ///
    /// For a missing key of this network's Platform type, `verified_header` returns
    /// `AskAnotherNode` before reaching this method. A different network's Platform
    /// type can still reach [`ban_unless_quorum_is_shared`], which lifts the ban
    /// when a second node names the same quorum at a possible Core height.
    fn blame(&self, address: Option<&Address>, cause: &Error) {
        let Some(address) = address else {
            return;
        };
        let addresses = self.sdk.address_list();
        if !self.ban_failed_address {
            addresses.evict_from_rotation(address);
            return;
        }
        let reason = format!("state transition stream: {cause}");
        if ban_unless_quorum_is_shared(addresses, address, cause, reason.clone()).is_none() {
            addresses.ban_with_reason(address, Some(reason));
        }
    }

    /// Start verifying `response`. The verification owns what it needs, the message and the
    /// context provider included, so a call cancelled while it waits leaves it to go on.
    fn start_verifying(&mut self, response: SubscribeToEventsResponse) {
        let first_message = self
            .stream
            .as_ref()
            .map_or(FirstMessage::Sent, |stream| stream.first_message);
        let provider = self.sdk.prove().then(|| self.sdk.context_provider_arc());
        let filters = self.filters.len();
        let network = self.sdk.network;
        self.verifying = Some(Box::pin(async move {
            let verified = verify_message(
                &response,
                first_message,
                filters,
                network,
                provider.as_deref(),
            )
            .await;
            (response, verified)
        }));
    }

    /// Wait for the message being verified, then take it: the event it carries, none for a
    /// checkpoint below the place to resume from. Nothing changes until it is taken, and a
    /// call cancelled while it waits leaves the verification where it was.
    async fn take_verified(&mut self) -> Result<Option<SubscriptionEvent>, Refusal> {
        let Some(verifying) = self.verifying.as_mut() else {
            return Ok(None);
        };
        let (response, verified) = verifying.await;
        self.verifying = None;
        let responses = match response.version {
            Some(Version::V0(response)) => response.responses,
            None => None,
        };
        let height = responses.as_ref().map(|message| match message {
            Responses::Checkpoint(checkpoint) => checkpoint.block_height,
            Responses::StateTransition(matched) => matched.block_height,
        });
        if let (Err(Refusal::AskAnotherNode(cause)), Some(height)) = (&verified, height) {
            if lacks_platform_quorum_key(self.sdk.network, cause) {
                self.missing_key_refusals = self.missing_key_refusals.saturating_add(1);
                self.highest_refused_height = self.highest_refused_height.max(Some(height));
                self.give_up_on_the_key(height);
            }
        }
        let proved = verified?;
        if let Some(stream) = self.stream.as_mut() {
            stream.first_message = FirstMessage::Sent;
        }
        let previous_resume_from = self.resume_from;
        let taken = match responses {
            Some(Responses::Checkpoint(checkpoint)) => {
                self.accept_checkpoint(checkpoint.block_height)
            }
            // From a node whose chain had not reached the start, which starts lower: not asked
            // for, so not decoded either.
            Some(Responses::StateTransition(matched)) if matched.block_height < self.start => {
                Ok(None)
            }
            Some(Responses::StateTransition(matched)) => take_transition(matched, proved).map(Some),
            None => Err(node_fault("unknown response kind").into()),
        };
        // The stream sent something valid: it works, whether or not the message gives an event.
        if taken.is_ok() {
            self.failures_in_a_row = 0;
            let reached_refusal = height
                .zip(self.highest_refused_height)
                .is_some_and(|(height, refused)| height >= refused);
            if self.resume_from > previous_resume_from || (proved && reached_refusal) {
                self.clear_missing_key_refusals();
            }
        }
        taken
    }

    fn clear_missing_key_refusals(&mut self) {
        self.missing_key_refusals = 0;
        self.highest_refused_height = None;
        self.missing_key_since = None;
        self.key_probe = None;
        self.later_proved_at = None;
        self.gave_up = None;
    }

    /// After the block at `height` was refused for a missing key: give up on the key once such
    /// refusals have gone on for [`MISSING_KEY_GRACE`], a read made since then was proved above
    /// every block refused, and the highest of them, or a later one, is refused after that read.
    /// The key source has the key of a later quorum and had time to get this one, so waiting on
    /// is unlikely to help, and the read shows the app where it can go on from.
    ///
    /// Until there is such a read, each refusal starts one. A node that is behind can start the
    /// stream at an earlier block whose key is missing too: however often that one is refused,
    /// it does not say whether the key of the highest has come, so the source goes on until a
    /// node offers that block again.
    fn give_up_on_the_key(&mut self, height: u64) {
        let since = self.missing_key_since.get_or_insert_with(Clock::now);
        if self.gave_up.is_some()
            || self.missing_key_refusals < self.config.interrupted_after_failures.max(1)
            || since.elapsed() < MISSING_KEY_GRACE
        {
            return;
        }
        let refused = self.highest_refused_height.unwrap_or(height);
        if let Some(proved_at) = self
            .later_proved_at
            .filter(|proved_at| *proved_at > refused)
        {
            if height < refused {
                return;
            }
            self.gave_up = Some(format!(
                "height {} is too old for this client to verify: the key of the quorum that \
                 signed a block it has to read (up to height {refused}) has not been available \
                 for {} minutes, while a read at height {proved_at} verifies; read the current \
                 state with a proof and subscribe from the height after that read's",
                self.resume_from,
                MISSING_KEY_GRACE.as_secs() / 60,
            ));
            return;
        }
        let sdk = self.sdk.clone();
        // The key of the read's own quorum may be missing too, which says as little about the
        // node as the refused block does: a ban could take away the only node there is.
        let settings = RequestSettings {
            ban_failed_address: Some(false),
            ..self.config.request_settings
        };
        self.key_probe = Some(Box::pin(async move {
            sdk.proved_height(settings)
                .await
                .inspect_err(|error| {
                    tracing::debug!(%error, "no proved read to compare a missing quorum key with");
                })
                .ok()
        }));
    }

    /// Take a checkpoint at `block_height`. The place to resume from only moves up: a stream
    /// whose node started below it, at its own tip, is read on, and its checkpoints are kept
    /// back until they reach that place. Nothing a node sends can move it back, so a
    /// checkpoint given to the app is never lower than one before it.
    fn accept_checkpoint(
        &mut self,
        block_height: u64,
    ) -> Result<Option<SubscriptionEvent>, Refusal> {
        let resume_from = block_height
            .checked_add(1)
            .ok_or_else(|| node_fault("checkpoint at the maximum height"))?;
        // A node scans in order: within one stream a checkpoint never goes back.
        if let Some(stream) = self.stream.as_mut() {
            if stream
                .last_checkpoint
                .is_some_and(|last| block_height < last)
            {
                return Err(node_fault("checkpoint before the previous one").into());
            }
            stream.last_checkpoint = Some(block_height);
        }
        if resume_from < self.resume_from {
            return Ok(None);
        }
        if resume_from != self.resume_from {
            self.retry_delay = FIRST_RETRY_DELAY;
            self.passed_over_in_a_row = 0;
            self.refused_here.clear();
            self.probes_since_refused = 0;
            // A node of its own moved the place: the held stream is not needed.
            self.held = None;
        }
        self.resume_from = resume_from;
        Ok(Some(SubscriptionEvent::Checkpoint { block_height }))
    }
}

/// Check a message before it is taken: its envelope, that a stream opens with the checkpoint
/// that says where it starts, what a match names, and, when `provider` is given, the proofs
/// the message carries. Returns whether a proof was verified.
async fn verify_message(
    response: &SubscribeToEventsResponse,
    first_message: FirstMessage,
    filters: usize,
    network: Network,
    provider: Option<&dyn ContextProvider>,
) -> Result<bool, Refusal> {
    let Some(Version::V0(response)) = &response.version else {
        return Err(node_fault("unknown response version").into());
    };
    // Every stream opens with the checkpoint that says where it starts.
    match (first_message, &response.responses) {
        (FirstMessage::Sent, _) => {}
        (FirstMessage::CheckpointUpTo(height), Some(Responses::Checkpoint(checkpoint)))
            if checkpoint.block_height <= height
                && checkpoint.block_height.saturating_add(MAX_START_ABOVE_TIP) > height => {}
        _ => {
            return Err(node_fault(
                "the stream did not open with a checkpoint at its start, or within what a node \
                 may start below it",
            )
            .into())
        }
    }
    match &response.responses {
        Some(Responses::Checkpoint(checkpoint)) => {
            verify_checkpoint(checkpoint, first_message, network, provider).await
        }
        Some(Responses::StateTransition(matched)) => {
            verify_transition(matched, filters, network, provider).await
        }
        None => Err(node_fault("unknown response kind").into()),
    }
}

/// Check that the chain reached the height of `checkpoint`: the quorum signed the block there.
/// A checkpoint is taken without that proof only where it can never move the place to resume
/// from past a block that does not exist: as the first message of a stream, which is at most
/// the height before the one it was opened at, or at height 0, before every block.
async fn verify_checkpoint(
    checkpoint: &Checkpoint,
    first_message: FirstMessage,
    network: Network,
    provider: Option<&dyn ContextProvider>,
) -> Result<bool, Refusal> {
    let Some(provider) = provider else {
        return Ok(false);
    };
    let Some(proof) = &checkpoint.block_proof else {
        if checkpoint.block_height == 0 || matches!(first_message, FirstMessage::CheckpointUpTo(_))
        {
            return Ok(false);
        }
        return Err(node_fault("a checkpoint without the proof of its block").into());
    };
    let header = verified_header(network, provider, proof).await?;
    check_checkpoint(header, checkpoint.block_height).map_err(block_proof_fault)?;
    Ok(true)
}

/// Check what a match names: its hash and the filters it matched, and, when `provider` is
/// given, that its transition executed in the block the quorum signed.
async fn verify_transition(
    matched: &StateTransitionMatch,
    filters: usize,
    network: Network,
    provider: Option<&dyn ContextProvider>,
) -> Result<bool, Refusal> {
    let state_transition_hash = sha256::Hash::hash(&matched.state_transition).to_byte_array();
    if matched.state_transition_hash != state_transition_hash {
        return Err(node_fault("state transition hash does not match its bytes").into());
    }
    if matched.matched_filters.is_empty()
        || matched
            .matched_filters
            .iter()
            .any(|&index| index as usize >= filters)
    {
        return Err(node_fault("matched filter indexes out of range").into());
    }
    let Some(provider) = provider else {
        return Ok(false);
    };
    let proof = matched
        .block_proof
        .as_ref()
        .ok_or_else(|| node_fault("a transition without the proof of its block"))?;
    let header = verified_header(network, provider, proof).await?;
    check_state_transition_match(header, matched).map_err(block_proof_fault)?;
    Ok(true)
}

/// The event of a match whose hash, filters and, when `proved`, proofs were checked. Proved,
/// its bytes are what the chain executed under that protocol version, so no node can send
/// this SDK a transition it reads. Unproved, they are the node's word, which an SDK that does
/// not verify proofs takes as it takes everything else.
fn take_transition(
    matched: StateTransitionMatch,
    proved: bool,
) -> Result<SubscriptionEvent, Refusal> {
    let state_transition_hash = <[u8; 32]>::try_from(matched.state_transition_hash.as_slice())
        .map_err(|_| node_fault("state transition hash does not match its bytes"))?;
    let state_transition =
        decode(&matched.state_transition, matched.protocol_version).map_err(|cause| {
            let why = if proved {
                "the quorum signed the block that executed it, so this SDK cannot read what the \
                 chain executed: upgrade it"
            } else {
                "this SDK does not verify proofs, so the bytes are the node's word: the node is \
                 faulty, or this SDK is older than the network"
            };
            Refusal::Ends(Error::Protocol(ProtocolError::DecodingError(format!(
                "cannot decode the state transition at height {} (protocol version {}): {cause}; \
                 {why}",
                matched.block_height, matched.protocol_version
            ))))
        })?;
    // Positions index the batch's transitions; any other transition has none.
    let transitions = match &state_transition {
        StateTransition::Batch(batch) => batch.transitions_len(),
        _ => 0,
    };
    if matched
        .matched_batch_positions
        .iter()
        .any(|&position| position as usize >= transitions)
    {
        return Err(node_fault("matched batch positions out of range").into());
    }
    Ok(SubscriptionEvent::StateTransition(Box::new(
        StateTransitionEvent {
            block_height: matched.block_height,
            block_time_ms: matched.block_time_ms,
            protocol_version: matched.protocol_version,
            state_transition_hash,
            state_transition,
            state_transition_bytes: matched.state_transition.into(),
            matched_filters: matched.matched_filters,
            matched_batch_positions: matched.matched_batch_positions,
        },
    )))
}

/// Decode `bytes` as the block's protocol version decoded them for execution, which from the
/// version that takes a raw transition to be exactly one encoded transition refuses bytes left
/// over after it. Values are never nested deeper than the default bound, even under a version
/// that set none: the version is the node's word, and a deeper tree could exhaust the stack.
fn decode(bytes: &[u8], protocol_version: u32) -> Result<StateTransition, String> {
    let platform_version = PlatformVersion::get(protocol_version)
        .map_err(|_| format!("protocol version {protocol_version} is unknown to this SDK"))?;
    let decoded = if platform_version
        .system_limits
        .max_document_value_depth
        .is_some()
    {
        decode_committed_state_transition(bytes, platform_version)
    } else {
        let mut bounded = platform_version.clone();
        bounded.system_limits.max_document_value_depth =
            u16::try_from(DEFAULT_MAX_VALUE_DECODE_DEPTH).ok();
        decode_committed_state_transition(bytes, &bounded)
    };
    decoded.map_err(|error| error.to_string())
}

/// Whether another stream may get past a stream or open failing with `status`.
fn is_transient(status: &Status) -> bool {
    status.can_retry() || lacks_heights(status)
}

/// Whether this node cannot serve the requested heights: it no longer keeps a block, has not
/// reached it yet, or cannot decode it. `OutOfRange`, a start behind every node's replay
/// window, ends the subscription instead.
fn lacks_heights(status: &Status) -> bool {
    status.code() == Code::FailedPrecondition
}

/// Whether the node failed an open stream itself: the next stream should go to another node,
/// though this one is not banned.
fn is_server_failure(status: &Status) -> bool {
    matches!(
        status.code(),
        Code::Unavailable | Code::Internal | Code::Unknown
    )
}

fn status_error(status: Status) -> Error {
    Error::from(DapiClientError::Transport(TransportError::Grpc(status)))
}

fn node_fault(message: &str) -> Error {
    Error::Protocol(ProtocolError::DecodingError(format!(
        "invalid state transition stream message: {message}"
    )))
}

/// The header of `proof`, once the quorum's signature of it is verified against `provider`.
/// The key of a quorum the provider has not cached is fetched and the proof verified again,
/// as for every other proved read.
async fn verified_header<'a>(
    network: Network,
    provider: &dyn ContextProvider,
    proof: &'a TenderdashBlockProof,
) -> Result<&'a Header, Refusal> {
    let verify = || verify_block_proof(proof, provider);
    match verify_fetching_quorum_keys(provider, 1, verify).await {
        Ok(header) => Ok(header),
        Err(KeyFetchFailure::Refused(error)) => Err(proof_refusal(Error::from(*error))),
        Err(KeyFetchFailure::Decided(error)) if lacks_platform_quorum_key(network, &error) => {
            Err(Refusal::AskAnotherNode(*error))
        }
        Err(KeyFetchFailure::Decided(error)) => Err(proof_refusal(*error)),
    }
}

/// A proof that does not hold for what the node sent with it.
fn block_proof_fault(error: BlockProofError) -> Refusal {
    Refusal::NodeFault(Error::from(drive_proof_verifier::Error::from(error)))
}

/// Block queries and subscriptions can need retired keys. A missing key for
/// this network's Platform type never incurs a health ban in either case.
/// `verified_header` handles that case directly. Here, a source outage also
/// warrants another node. A setup error ends the stream. Invalid proofs count
/// against the responder. For another network's Platform type, `Source::blame`
/// applies the same two-node rule as current reads and waits.
fn proof_refusal(error: Error) -> Refusal {
    match error {
        error @ Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_)) => {
            Refusal::AskAnotherNode(error)
        }
        error @ Error::ContextProviderError(_) => Refusal::Ends(error),
        error => Refusal::NodeFault(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use dapi_grpc::platform::v0::subscribe_to_events_request::Version as RequestVersion;
    use dapi_grpc::platform::v0::subscribe_to_events_response::SubscribeToEventsResponseV0;
    use dash_context_provider::{ContextProvider, QuorumKeyFuture};
    use dash_platform_queries::subscriptions::Role;
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{CoreBlockHeight, DataContract};
    use drive_proof_verifier::block_proof::fixtures::{
        header_of, quorum_public_key, signed_proof_by, subscription_checkpoint,
        subscription_match, TestQuorum, TestTransaction, QUORUM_HASH,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use dpp::address_funds::PlatformAddress;
    use dpp::platform_value::Value;
    use dpp::prelude::Identifier;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::batch_transition::batched_transition::document_create_transition::v0::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::document_create_transition::DocumentCreateTransition;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    type Opens = Arc<Mutex<Vec<Option<u64>>>>;
    /// What an open yields: a stream on a node, or a refusal.
    type Open = Result<(Messages, Address), Status>;

    fn node() -> Address {
        "https://127.0.0.1:1".parse().expect("address")
    }

    /// A source of a subscription with two filters and no stream yet, whose opens yield
    /// `opens` in turn (then are refused), recording the height each open asks for.
    fn unopened(resume_from: u64, opens: Vec<Result<Messages, Status>>) -> (Source, Opens) {
        unopened_with(
            Duration::ZERO,
            SubscriptionConfig::default(),
            resume_from,
            opens,
        )
    }

    /// As [`unopened`], with each open taking `delay` and the source using `config`.
    fn unopened_with(
        delay: Duration,
        config: SubscriptionConfig,
        resume_from: u64,
        opens: Vec<Result<Messages, Status>>,
    ) -> (Source, Opens) {
        let recorded = Opens::default();
        let opens = opens
            .into_iter()
            .map(|open| open.map(|messages| (messages, node())))
            .collect();
        let open = opener(delay, opens, recorded.clone());
        let nodes = Arc::new(Mutex::new(vec![SourceNode::default()]));
        let source = Source::new(
            verifying_sdk(),
            filters(),
            config,
            open,
            resume_from,
            (0, nodes),
        );
        (source, recorded)
    }

    /// The metadata key naming, in a refused open, the port of the node that refused it.
    const REFUSING_PORT: &str = "test-refusing-port";

    /// Opens that yield `opens` in turn, whichever source asks, then are refused, recording
    /// the height each asks for. A refusal is the node at [`REFUSING_PORT`]'s, or [`node`]'s.
    fn opener(delay: Duration, opens: Vec<Open>, recorded: Opens) -> Opener {
        let opens = Mutex::new(VecDeque::from(opens));
        Arc::new(move |request: SubscribeToEventsRequest| {
            let Some(RequestVersion::V0(request)) = request.version else {
                panic!("v0 request");
            };
            recorded.lock().unwrap().push(request.from_block_height);
            let result = opens
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(Status::invalid_argument("no more streams")))
                .map_err(|status| {
                    let refusing = status
                        .metadata()
                        .get(REFUSING_PORT)
                        .and_then(|port| port.to_str().ok()?.parse().ok())
                        .map_or_else(node, node_at);
                    ExecutionError {
                        possibly_accepted: false,
                        inner: DapiClientError::Transport(TransportError::Grpc(status)),
                        retries: 0,
                        address: Some(refusing),
                    }
                });
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                result
            })
        })
    }

    /// Two filters, on addresses 1 and 2.
    fn filters() -> Vec<StateTransitionFilter> {
        let address = |byte| StateTransitionFilter::Addresses {
            addresses: vec![PlatformAddress::P2pkh([byte; 20])],
            role: Role::Any,
        };
        vec![address(1), address(2)]
    }

    /// A mock SDK that verifies proofs against the test quorum.
    fn verifying_sdk() -> Sdk {
        let sdk = SdkBuilder::new_mock()
            .with_network(Network::Regtest)
            .build()
            .unwrap();
        sdk.set_context_provider(TestQuorum::new())
            .expect("the test provider states no requirements");
        sdk
    }

    /// A subscription reading from `sources` sources from `start` on, whose opens yield
    /// `opens` in turn, each on its node (then are refused), recording the height each open
    /// asks for.
    fn merged(
        sources: usize,
        start: u64,
        opens: Vec<(Messages, Address)>,
    ) -> (StateTransitionSubscription, Opens) {
        merged_with(sources, start, opens.into_iter().map(Ok).collect())
    }

    /// As [`merged`], with opens that can be refused.
    fn merged_with(
        sources: usize,
        start: u64,
        opens: Vec<Open>,
    ) -> (StateTransitionSubscription, Opens) {
        let recorded = Opens::default();
        let open = opener(Duration::ZERO, opens, recorded.clone());
        let config = SubscriptionConfig {
            sources,
            ..Default::default()
        };
        let subscription =
            StateTransitionSubscription::new(verifying_sdk(), filters(), config, open, start);
        (subscription, recorded)
    }

    /// The node at port `port` of the local host.
    fn node_at(port: u16) -> Address {
        format!("https://127.0.0.1:{port}")
            .parse()
            .expect("address")
    }

    /// A subscription with two filters whose first stream yields `first` and whose reopens yield
    /// `next` in turn (then are refused), recording the height each reopen asks for.
    fn subscription(resume_from: u64, first: Messages, next: Vec<Messages>) -> (Source, Opens) {
        let (mut subscription, opens) = unopened(resume_from, next.into_iter().map(Ok).collect());
        subscription.stream = Some(OpenStream::new(first, node(), resume_from));
        (subscription, opens)
    }

    /// A subscription with two filters on a stream that has sent its opening checkpoint, and
    /// resumes from `resume_from`.
    fn opened(resume_from: u64) -> Source {
        let (mut subscription, _) = subscription(resume_from, ending(vec![]), vec![]);
        let stream = subscription.stream.as_mut().expect("a stream");
        stream.first_message = FirstMessage::Sent;
        stream.last_checkpoint = Some(resume_from - 1);
        subscription
    }

    fn response(message: Responses) -> SubscribeToEventsResponse {
        SubscribeToEventsResponse {
            version: Some(Version::V0(SubscribeToEventsResponseV0 {
                responses: Some(message),
            })),
        }
    }

    /// A stream sending `messages` and then ending.
    fn ending(messages: Vec<Result<Responses, Status>>) -> Messages {
        Box::pin(futures::stream::iter(
            messages.into_iter().map(|message| message.map(response)),
        ))
    }

    /// A stream sending a checkpoint at `block_height` `count` times, `every` apart, then ending.
    fn repeating(block_height: u64, every: Duration, count: usize) -> Messages {
        Box::pin(futures::stream::unfold(0, move |sent| async move {
            if sent == count {
                return None;
            }
            if sent > 0 {
                tokio::time::sleep(every).await;
            }
            let message = response(Responses::Checkpoint(subscription_checkpoint(block_height)));
            Some((Ok(message), sent + 1))
        }))
    }

    /// A stream sending `messages` and then nothing.
    fn silent(messages: Vec<Result<Responses, Status>>) -> Messages {
        Box::pin(ending(messages).chain(futures::stream::pending()))
    }

    /// A checkpoint at `block_height` with the proof of the block there.
    fn checkpoint(block_height: u64) -> Result<Responses, Status> {
        Ok(Responses::Checkpoint(subscription_checkpoint(block_height)))
    }

    /// A checkpoint at `block_height` without a proof, as a node sends at the start of a stream
    /// when it holds no block there.
    fn unproved_checkpoint(block_height: u64) -> Result<Responses, Status> {
        Ok(Responses::Checkpoint(Checkpoint {
            block_height,
            block_proof: None,
        }))
    }

    /// A match of `bytes`, the only transaction of the block at `height`, which executed
    /// under `protocol_version` and the test quorum signed. It matched the second filter.
    fn signed_transition(
        height: u64,
        protocol_version: u32,
        bytes: Vec<u8>,
    ) -> StateTransitionMatch {
        let transactions: [TestTransaction; 1] = [(bytes, 0, Vec::new(), 0)];
        let mut header = header_of(height, &transactions);
        header.app_version = u64::from(protocol_version);
        StateTransitionMatch {
            matched_filters: vec![1],
            ..subscription_match(header, &transactions, 0)
        }
    }

    /// [`signed_transition`] under the latest protocol version.
    fn transition_at(height: u64, bytes: Vec<u8>) -> StateTransitionMatch {
        signed_transition(height, PlatformVersion::latest().protocol_version, bytes)
    }

    fn transition(bytes: Vec<u8>) -> StateTransitionMatch {
        transition_at(45, bytes)
    }

    fn transfer() -> Vec<u8> {
        StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
            IdentityCreditTransferTransitionV0 {
                identity_id: Identifier::from([1u8; 32]),
                recipient_id: Identifier::from([7u8; 32]),
                amount: 10,
                ..Default::default()
            },
        ))
        .serialize_to_bytes()
        .expect("serializable")
    }

    /// A batch creating a document whose data nests `depth` arrays.
    fn nested_batch(depth: usize) -> Vec<u8> {
        let nested = (0..depth).fold(Value::Null, |value, _| Value::Array(vec![value]));
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([1u8; 32]),
            transitions: vec![BatchedTransition::Document(DocumentTransition::Create(
                DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                    base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                        id: Identifier::from([2u8; 32]),
                        identity_contract_nonce: 1,
                        document_type_name: "note".to_string(),
                        data_contract_id: Identifier::from([3u8; 32]),
                    }),
                    entropy: [0; 32],
                    data: [("nested".to_string(), nested)].into(),
                    prefunded_voting_balance: None,
                }),
            ))],
            ..Default::default()
        }))
        .serialize_to_bytes()
        .expect("serializable")
    }

    fn opens(opens: &Opens) -> Vec<Option<u64>> {
        opens.lock().unwrap().clone()
    }

    #[tokio::test(start_paused = true)]
    async fn should_deliver_a_transition_with_the_nodes_matched_filters() {
        let bytes = transfer();
        let first = ending(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(transition(bytes.clone()))),
        ]);
        let (mut subscription, _) = subscription(42, first, vec![]);
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        let Ok(SubscriptionEvent::StateTransition(event)) = subscription.next().await else {
            panic!("expected a transition");
        };
        assert_eq!(event.block_height, 45);
        assert_eq!(event.matched_filters, vec![1]);
        assert_eq!(
            event.state_transition_hash,
            sha256::Hash::hash(&bytes).to_byte_array()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_treat_a_wrong_hash_as_a_node_fault_and_resume() {
        let mut wrong_hash = transition(transfer());
        wrong_hash.state_transition_hash = vec![0; 32];
        let first = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(wrong_hash)),
        ]);
        let second = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(transition(transfer()))),
        ]);
        let (mut subscription, opened) = subscription(42, first, vec![second]);
        assert!(subscription.next().await.is_ok());
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::StateTransition(_))
        ));
        assert_eq!(opens(&opened), vec![Some(42)]);
    }

    /// `accept`, run to its end: the test quorum's key is cached, so it never waits.
    fn accepted(
        subscription: &mut Source,
        message: SubscribeToEventsResponse,
    ) -> Result<Option<SubscriptionEvent>, Refusal> {
        subscription.start_verifying(message);
        futures::executor::block_on(subscription.take_verified())
    }

    /// What `accept` makes of a message.
    fn outcome(result: Result<Option<SubscriptionEvent>, Refusal>) -> Result<(), String> {
        match result {
            Ok(_) => Ok(()),
            Err(Refusal::NodeFault(error)) => Err(format!("node fault: {error}")),
            Err(Refusal::AskAnotherNode(error)) => Err(format!("another node: {error}")),
            Err(Refusal::Ends(error)) => Err(format!("ends: {error}")),
        }
    }

    #[test]
    fn should_end_on_values_nested_deeper_than_the_default_bound_without_blaming_the_node() {
        // Building and dropping a value 300 levels deep needs more stack than libtest's
        // default test thread has.
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(end_on_values_nested_deeper_than_the_default_bound)
            .expect("the test thread spawns")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }

    fn end_on_values_nested_deeper_than_the_default_bound() {
        let no_limit = (1..PlatformVersion::latest().protocol_version)
            .rev()
            .filter_map(|version| PlatformVersion::get(version).ok())
            .find(|version| version.system_limits.max_document_value_depth.is_none())
            .expect("an early protocol version sets no value depth limit")
            .protocol_version;
        for protocol_version in [PlatformVersion::latest().protocol_version, no_limit] {
            let mut subscription = opened(42);
            let mut accept = |depth| {
                outcome(accepted(
                    &mut subscription,
                    response(Responses::StateTransition(StateTransitionMatch {
                        matched_batch_positions: vec![0],
                        ..signed_transition(45, protocol_version, nested_batch(depth))
                    })),
                ))
            };
            assert_eq!(accept(16), Ok(()), "protocol version {protocol_version}");
            // The SDK's own bound refuses them, and no node is blamed for it: the quorum
            // signed them, so no other node can send anything else.
            let error = accept(300).expect_err("too deep");
            assert!(
                error.starts_with("ends") && error.contains("exceeds maximum 256"),
                "{error}"
            );
        }
    }

    /// The protocol version of a block is in its signed header. One this SDK does not know
    /// ends the subscription: no node can send that block under a version it knows. A
    /// version the header does not carry is the node's fault.
    #[test]
    fn should_end_on_a_signed_protocol_version_this_sdk_does_not_know() {
        let unknown = PlatformVersion::latest().protocol_version + 1;
        let mut subscription = opened(42);
        let signed = signed_transition(45, unknown, transfer());
        let error = outcome(accepted(
            &mut subscription,
            response(Responses::StateTransition(signed)),
        ))
        .expect_err("unknown version");
        assert!(
            error.starts_with("ends") && error.contains("upgrade"),
            "{error}"
        );

        let mut subscription = opened(42);
        let claimed = StateTransitionMatch {
            protocol_version: unknown,
            ..transition(transfer())
        };
        let error = outcome(accepted(
            &mut subscription,
            response(Responses::StateTransition(claimed)),
        ))
        .expect_err("not the signed version");
        assert!(
            error.starts_with("node fault") && error.contains("protocol version"),
            "{error}"
        );
    }

    /// From the protocol version that takes a raw transition to be exactly one encoded
    /// transition, no block executes bytes with something left over after the transition.
    #[test]
    fn should_refuse_bytes_left_over_after_a_transition_where_the_protocol_does() {
        let mut padded = transfer();
        padded.push(0);
        let exact = PlatformVersion::latest().protocol_version;
        let ignores_leftover_bytes = (1..exact)
            .rev()
            .filter_map(|version| PlatformVersion::get(version).ok())
            .find(|version| {
                version
                    .drive_abci
                    .methods
                    .state_transition_processing
                    .decode_raw_state_transitions
                    == 0
            })
            .expect("an early protocol version ignores bytes left over")
            .protocol_version;
        let mut subscription = opened(42);
        let mut accept = |protocol_version| {
            outcome(accepted(
                &mut subscription,
                response(Responses::StateTransition(signed_transition(
                    45,
                    protocol_version,
                    padded.clone(),
                ))),
            ))
        };
        assert_eq!(accept(ignores_leftover_bytes), Ok(()));
        let error = accept(exact).expect_err("bytes left over");
        assert!(error.starts_with("ends"), "{error}");
    }

    /// The quorum signed the block that executed a transition this SDK cannot decode, so no
    /// node can send one it reads: the subscription ends, no other node is asked, and none is
    /// blamed. Bytes the block does not hold are the node's fault, whether they decode or not.
    #[tokio::test(start_paused = true)]
    async fn should_end_on_a_signed_transition_it_cannot_decode_and_blame_no_node() {
        let undecodable = vec![0xff, 0x00, 0x13];
        let first = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(transition_at(
                77,
                undecodable.clone(),
            ))),
        ]);
        let (mut subscription, opened) =
            subscription(42, first, vec![silent(vec![checkpoint(41)])]);
        let mut addresses = subscription.sdk.address_list().clone();
        addresses.add(node());
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        let error = subscription
            .next()
            .await
            .expect_err("undecodable")
            .to_string();
        assert!(
            error.contains("height 77")
                && error.contains("quorum signed")
                && error.contains("upgrade"),
            "{error}"
        );
        assert!(subscription.next().await.is_err());
        assert!(opens(&opened).is_empty(), "no other node is asked");
        assert!(!addresses.is_banned(&node()));

        // The same bytes with the proof of another transaction: the node's fault.
        let mut unproved = transition_at(77, transfer());
        unproved.state_transition_hash = sha256::Hash::hash(&undecodable).to_byte_array().to_vec();
        unproved.state_transition = undecodable.into();
        let error = outcome(accepted(
            &mut self::opened(42),
            response(Responses::StateTransition(unproved)),
        ))
        .expect_err("not in the block");
        assert!(
            error.starts_with("node fault") && error.contains("not under the data hash"),
            "{error}"
        );
    }

    /// With proofs off, the SDK takes the node's word for a transition's bytes as for all
    /// else: one it cannot decode ends the subscription too, and the error does not claim
    /// that the SDK is at fault.
    #[test]
    fn should_end_on_an_unproved_transition_it_cannot_decode_without_naming_the_cause() {
        let mut subscription = opened(42);
        subscription.sdk = SdkBuilder::new_mock()
            .with_proofs(false)
            .build()
            .expect("a mock SDK");
        let undecodable = StateTransitionMatch {
            block_proof: None,
            transaction_proof: None,
            ..transition(vec![0xff, 0x00, 0x13])
        };
        let error = outcome(accepted(
            &mut subscription,
            response(Responses::StateTransition(undecodable)),
        ))
        .expect_err("undecodable");
        assert!(
            error.starts_with("ends")
                && error.contains("node's word")
                && !error.contains("upgrade it"),
            "{error}"
        );
    }

    /// A subscription can be moved into a task on a multithreaded runtime and read there.
    #[test]
    fn should_be_readable_from_a_spawned_task() {
        fn sendable<T: Send>(_: T) {}
        let (mut subscription, _) = merged(2, 42, vec![]);
        sendable(subscription.next());
        let (subscription, _) = merged(2, 42, vec![]);
        sendable(subscription.into_stream());
    }

    /// An event, said short.
    fn describe(event: Result<SubscriptionEvent, Error>) -> String {
        match event {
            Ok(SubscriptionEvent::Checkpoint { block_height }) => {
                format!("checkpoint {block_height}")
            }
            Ok(SubscriptionEvent::StateTransition(event)) => {
                format!("transition {}", event.block_height)
            }
            Ok(SubscriptionEvent::Interrupted) => "interrupted".to_string(),
            Ok(SubscriptionEvent::Resumed) => "resumed".to_string(),
            Err(error) => format!("error: {error}"),
        }
    }

    /// A refusal to open that the subscription retries.
    fn unavailable() -> Open {
        Err(Status::unavailable("node down"))
    }

    /// Once every source has failed three opens in a row, the app is told streaming was
    /// interrupted, and once one opens, that it resumed, before what that stream gives.
    #[tokio::test(start_paused = true)]
    async fn should_report_an_interruption_once_every_source_failed_and_its_end() {
        let mut answers: Vec<Open> = (0..6).map(|_| unavailable()).collect();
        answers.push(Ok((silent(vec![checkpoint(41)]), node_at(1))));
        answers.push(Ok((silent(vec![checkpoint(41)]), node_at(2))));
        let (mut subscription, recorded) = merged_with(2, 42, answers);
        assert_eq!(events(&mut subscription, 1).await, ["interrupted"]);
        assert_eq!(opens(&recorded).len(), 6, "three failed opens per source");
        assert_eq!(
            events(&mut subscription, 2).await,
            ["resumed", "checkpoint 41"]
        );
        assert!(quiet(&mut subscription).await);
    }

    /// A source that cannot stream does not interrupt the subscription while another one
    /// streams: the app keeps getting what that one gives.
    #[tokio::test(start_paused = true)]
    async fn should_not_report_an_interruption_while_a_source_streams() {
        let mut answers: Vec<Open> = vec![Ok((silent(vec![checkpoint(41)]), node_at(1)))];
        answers.extend((0..4).map(|_| unavailable()));
        let (mut subscription, recorded) = merged_with(2, 42, answers);
        assert_eq!(events(&mut subscription, 1).await, ["checkpoint 41"]);
        assert!(quiet(&mut subscription).await);
        assert!(
            opens(&recorded).len() >= 4,
            "the other source failed three opens in a row meanwhile"
        );
    }

    /// When the subscription's first open already failed as many times as interrupt it, the
    /// first read says so at once, without waiting for the retry.
    #[tokio::test(start_paused = true)]
    async fn should_report_an_interruption_the_first_open_already_reached() {
        let recorded = Opens::default();
        let open = opener(Duration::ZERO, vec![unavailable()], recorded.clone());
        let config = SubscriptionConfig {
            sources: 1,
            interrupted_after_failures: 1,
            ..Default::default()
        };
        let mut subscription =
            StateTransitionSubscription::new(verifying_sdk(), filters(), config, open, 42);
        subscription.sources[0]
            .reopen()
            .await
            .expect("a transient failure is retried");
        let started = tokio::time::Instant::now();
        assert_eq!(events(&mut subscription, 1).await, ["interrupted"]);
        assert_eq!(started.elapsed(), Duration::ZERO, "no retry was waited for");
        assert_eq!(opens(&recorded).len(), 1);
    }

    /// Opening again because the stream landed on a node another source reads from is a
    /// choice, not a failure: it does not count toward an interruption, however often.
    #[tokio::test(start_paused = true)]
    async fn should_not_count_opens_dropped_on_a_taken_node_as_failures() {
        let taken = SourceNode {
            now: Some(node_at(1)),
            served: true,
        };
        let nodes = Arc::new(Mutex::new(vec![SourceNode::default(), taken]));
        let answers = (0..=MAX_SHARED_NODE_OPENS)
            .map(|_| Ok((silent(vec![checkpoint(41)]), node_at(1))))
            .collect();
        let open = opener(Duration::ZERO, answers, Opens::default());
        let mut source = Source::new(
            verifying_sdk(),
            filters(),
            SubscriptionConfig::default(),
            open,
            42,
            (0, nodes),
        );
        for _ in 0..MAX_SHARED_NODE_OPENS {
            source.reopen().await.expect("opened");
            assert!(source.stream.is_none(), "dropped: the node is taken");
            assert_eq!(source.failures_in_a_row, 0);
        }
        source.reopen().await.expect("opened");
        assert!(source.stream.is_some(), "shared after the tries ran out");
        assert_eq!(source.failures_in_a_row, 0);
    }

    /// A source of the subscription whose other source reads from node 1, opening on that
    /// node after the nodes at `refusers` refused the place at the open: the open is held. Its
    /// later opens yield `then`.
    async fn holding(refusers: &[u16], then: Vec<Open>) -> (Source, NodesInUse) {
        let taken = SourceNode {
            now: Some(node_at(1)),
            served: true,
        };
        let nodes = Arc::new(Mutex::new(vec![SourceNode::default(), taken]));
        let mut answers: Vec<Open> = refusers
            .iter()
            .map(|port| refused_at_open_by(*port))
            .collect();
        answers.push(Ok((silent(vec![checkpoint(41)]), node_at(1))));
        answers.extend(then);
        let open = opener(Duration::ZERO, answers, Opens::default());
        let mut source = Source::new(
            verifying_sdk(),
            filters(),
            SubscriptionConfig::default(),
            open,
            42,
            (0, nodes.clone()),
        );
        // As after earlier failures in a row.
        source.retry_delay = source.config.max_backoff;
        for _ in refusers {
            source.reopen().await.expect("refused and passed over");
        }
        source.reopen().await.expect("held");
        assert!(source.held.is_some() && source.stream.is_none());
        (source, nodes)
    }

    /// Once no other source reads from the held node, the held stream is a node of the
    /// source's own, and it admitted the place: a probe landing on the node the other source
    /// moved to has the source read it rather than spend a probe it still has.
    #[tokio::test(start_paused = true)]
    async fn should_read_the_held_stream_once_its_node_is_no_longer_taken() {
        let probe = Ok((silent(vec![checkpoint(41)]), node_at(3)));
        // Two nodes refused: a probe is left after the first.
        let (mut source, nodes) = holding(&[2, 4], vec![probe]).await;
        nodes.lock().unwrap()[1].now = Some(node_at(3));
        source
            .reopen()
            .await
            .expect("probe on the other source's node");
        let reading = source.stream.as_ref().map(|stream| stream.address.clone());
        assert_eq!(reading, Some(node_at(1)));
        assert!(source.held.is_none());
    }

    /// A probe that reaches a node of its own is read even when the held node is free again:
    /// it is distinct from the node the other source scanned. The held stream stays, should
    /// that node not move the place.
    #[tokio::test(start_paused = true)]
    async fn should_read_a_probe_of_its_own_before_a_freed_held_node() {
        let probe = Ok((silent(vec![checkpoint(41)]), node_at(3)));
        let (mut source, nodes) = holding(&[2], vec![probe]).await;
        nodes.lock().unwrap()[1].now = None;
        source.reopen().await.expect("probed");
        let reading = source.stream.as_ref().map(|stream| stream.address.clone());
        assert_eq!(reading, Some(node_at(3)));
        assert!(source.held.is_some());
    }

    /// A probe whose open fails counts as a failed attempt, as any failed open does, so the
    /// subscription can still tell the app streaming was interrupted.
    #[tokio::test(start_paused = true)]
    async fn should_count_a_failed_probe_open_as_a_failure() {
        let (mut source, _) = holding(&[2], vec![unavailable()]).await;
        let before = source.failures_in_a_row;
        source.reopen().await.expect("probe failed");
        assert_eq!(source.failures_in_a_row, before + 1);
        let reading = source.stream.as_ref().map(|stream| stream.address.clone());
        assert_eq!(
            reading,
            Some(node_at(1)),
            "no probe left: the held stream is read"
        );
    }

    /// Holding a stream starts the waits between probes from the first, so failures before
    /// it cannot stretch them past the time a node keeps an unread stream open.
    #[tokio::test(start_paused = true)]
    async fn should_wait_from_the_first_delay_between_probes() {
        let (mut source, _) = holding(&[2], vec![refused_at_open_by(3)]).await;
        assert_eq!(source.retry_delay, FIRST_RETRY_DELAY);
        source.reopen().await.expect("probe refused by a new node");
        assert!(source.held.is_some(), "a new refuser gives one more probe");
        assert_eq!(
            source.retry_delay,
            FIRST_RETRY_DELAY * 2,
            "waited the first delay"
        );
    }

    /// A valid message that gives the app nothing, a checkpoint below the place to resume from,
    /// still shows the stream works: the count of failures starts again.
    #[tokio::test(start_paused = true)]
    async fn should_restart_the_failure_count_on_a_valid_message_that_gives_nothing() {
        let (mut source, _) = subscription(42, silent(vec![checkpoint(30)]), vec![]);
        source.failures_in_a_row = 2;
        assert!(matches!(source.read().await, Ok(None)));
        assert_eq!(source.failures_in_a_row, 0);
        assert_eq!(source.resume_height(), 42, "the place to resume from stays");
    }

    /// A stream that ends before it sends anything is a failed attempt too: a node that accepts
    /// every stream and drops it at once interrupts the subscription as a refusal would.
    #[tokio::test(start_paused = true)]
    async fn should_count_a_stream_that_ends_before_sending_anything_as_a_failure() {
        let mut opens: Vec<Open> = (0..3).map(|_| Ok((ending(vec![]), node_at(1)))).collect();
        opens.push(Ok((silent(vec![checkpoint(41)]), node_at(1))));
        let (mut subscription, _) = merged_with(1, 42, opens);
        assert_eq!(
            events(&mut subscription, 3).await,
            ["interrupted", "resumed", "checkpoint 41"]
        );
    }

    /// The next `count` events of `subscription`, said short.
    async fn events(subscription: &mut StateTransitionSubscription, count: usize) -> Vec<String> {
        let mut events = Vec::new();
        for _ in 0..count {
            events.push(describe(subscription.next().await));
        }
        events
    }

    /// The node each source of `subscription` reads from now.
    fn reading(subscription: &StateTransitionSubscription) -> Vec<Option<Address>> {
        let nodes = subscription.sources[0].nodes.lock().unwrap();
        nodes.iter().map(|node| node.now.clone()).collect()
    }

    /// Whether `subscription` has no event for a while.
    async fn quiet(subscription: &mut StateTransitionSubscription) -> bool {
        tokio::time::timeout(Duration::from_secs(5), subscription.next())
            .await
            .is_err()
    }

    /// Both sources send the transition. The app gets it once, and the checkpoint after it
    /// once both have scanned through its block.
    #[tokio::test(start_paused = true)]
    async fn should_deliver_a_transition_once_whichever_source_sends_it() {
        let stream = || {
            silent(vec![
                checkpoint(41),
                Ok(Responses::StateTransition(transition(transfer()))),
                checkpoint(45),
            ])
        };
        let (mut subscription, _) =
            merged(2, 42, vec![(stream(), node_at(1)), (stream(), node_at(2))]);
        assert_eq!(
            events(&mut subscription, 3).await,
            ["checkpoint 41", "transition 45", "checkpoint 45"]
        );
        assert_eq!(subscription.resume_height(), 46);
        assert!(quiet(&mut subscription).await);
    }

    /// A node can leave a match out, which no proof shows. The other source sends it, and the
    /// app gets it, though the first source's checkpoint had passed its block.
    #[tokio::test(start_paused = true)]
    async fn should_deliver_a_transition_one_source_leaves_out() {
        let leaves_out = silent(vec![checkpoint(41), checkpoint(45)]);
        let sends = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(transition(transfer()))),
            checkpoint(45),
        ]);
        let (mut subscription, _) =
            merged(2, 42, vec![(leaves_out, node_at(1)), (sends, node_at(2))]);
        assert_eq!(
            events(&mut subscription, 3).await,
            ["checkpoint 41", "transition 45", "checkpoint 45"]
        );
    }

    /// A checkpoint says every match below it was delivered, which holds as long as one of
    /// the sources that reached it is honest: the app is given the lowest the sources reached,
    /// and it rises with the slowest.
    #[tokio::test(start_paused = true)]
    async fn should_give_the_checkpoint_every_source_has_reached() {
        let ahead = silent(vec![checkpoint(41), checkpoint(50)]);
        let behind = silent(vec![checkpoint(41), checkpoint(45)]);
        let (mut subscription, _) = merged(2, 42, vec![(ahead, node_at(1)), (behind, node_at(2))]);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(subscription.resume_height(), 46);
        assert!(quiet(&mut subscription).await);
    }

    /// A context provider that knows the test quorum's key, and fetches any other quorum's once
    /// `release` lets it, counting its fetches.
    struct FetchesOtherQuorumsOnRelease {
        fetched: Arc<Mutex<Vec<[u8; 32]>>>,
        release: Arc<tokio::sync::Notify>,
        fetches: Arc<AtomicUsize>,
    }

    impl ContextProvider for FetchesOtherQuorumsOnRelease {
        fn get_data_contract(
            &self,
            _: &Identifier,
            _: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _: u32,
            quorum_hash: [u8; 32],
            _: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            if quorum_hash == QUORUM_HASH || self.fetched.lock().unwrap().contains(&quorum_hash) {
                return Ok(quorum_public_key(quorum_hash));
            }
            Err(ContextProviderError::InvalidQuorum(
                "not cached".to_string(),
            ))
        }

        fn fetch_quorum_public_key(
            &self,
            _: u32,
            quorum_hash: [u8; 32],
            _: u32,
        ) -> Option<QuorumKeyFuture> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            let (fetched, release) = (Arc::clone(&self.fetched), Arc::clone(&self.release));
            Some(Box::pin(async move {
                release.notified().await;
                fetched.lock().unwrap().push(quorum_hash);
                Ok(Some(quorum_public_key(quorum_hash)))
            }))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// A source whose message waits for the key of a quorum to be fetched goes on fetching
    /// while the other source is read: reading the other source does not cancel the fetch and
    /// start it again, which a source with a message ready every time could do forever.
    #[tokio::test(start_paused = true)]
    async fn should_keep_a_sources_key_fetch_while_another_source_is_read() {
        let transactions: Vec<TestTransaction> = vec![(transfer(), 0, vec![], 0)];
        let header = header_of(45, &transactions);
        let signed_by_another_quorum = StateTransitionMatch {
            matched_filters: vec![1],
            block_proof: Some(signed_proof_by([5; 32], header.clone())),
            ..subscription_match(header, &transactions, 0)
        };
        let fetching = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(signed_by_another_quorum)),
        ]);
        let busy = silent((41..=60).map(checkpoint).collect());
        let (mut subscription, _) = merged(2, 42, vec![(fetching, node_at(1)), (busy, node_at(2))]);
        let release = Arc::new(tokio::sync::Notify::new());
        let fetches = Arc::new(AtomicUsize::new(0));
        subscription.sources[0]
            .sdk
            .set_context_provider(FetchesOtherQuorumsOnRelease {
                fetched: Arc::default(),
                release: Arc::clone(&release),
                fetches: Arc::clone(&fetches),
            })
            .expect("the test provider states no requirements");

        assert_eq!(events(&mut subscription, 1).await, ["checkpoint 41"]);
        // The busy source is read to its end while the key is being fetched.
        assert!(quiet(&mut subscription).await);
        release.notify_one();
        assert_eq!(events(&mut subscription, 1).await, ["transition 45"]);
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
    }

    /// A source replaying history has a message ready almost every time it is polled. The
    /// other sources are read meanwhile, in turn, and not only once it has caught up: a
    /// source left unread is dropped by its node.
    #[tokio::test(start_paused = true)]
    async fn should_read_every_source_in_turn() {
        let replaying = silent((41..=80).map(checkpoint).collect());
        let other = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(transition(transfer()))),
        ]);
        let (mut subscription, _) =
            merged(2, 42, vec![(replaying, node_at(1)), (other, node_at(2))]);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "transition 45"]
        );
        // Whichever source took the replaying stream, it is the one that moved.
        let replayed = subscription.sources.iter().map(Source::resume_height).max();
        assert!(
            replayed.is_some_and(|height| height < 50),
            "the other source waited for {replayed:?}"
        );
    }

    /// Two sources on one node would leave out what that node leaves out: a source that lands
    /// on a node another reads from opens again, and the rotation moves it on.
    #[tokio::test(start_paused = true)]
    async fn should_read_each_source_from_another_node() {
        let stream = || silent(vec![checkpoint(41)]);
        let (mut subscription, opens) = merged(
            2,
            42,
            vec![
                (stream(), node_at(1)),
                (stream(), node_at(1)),
                (stream(), node_at(2)),
            ],
        );
        assert_eq!(events(&mut subscription, 1).await, ["checkpoint 41"]);
        assert!(quiet(&mut subscription).await);
        assert_eq!(self::opens(&opens), vec![Some(42); 3]);
        let mut nodes = reading(&subscription);
        nodes.sort_by_key(|node| node.as_ref().map(|address| address.uri().to_string()));
        assert_eq!(nodes, [Some(node_at(1)), Some(node_at(2))]);
    }

    /// Every source starts at the subscription's start. A node whose chain has not reached it
    /// starts lower, at its tip, and what it sends below the start is not delivered: the app
    /// did not ask for it. It is not decoded either, so one this SDK cannot decode does not
    /// end the subscription.
    #[tokio::test(start_paused = true)]
    async fn should_deliver_nothing_below_the_start_from_a_node_that_starts_lower() {
        let at_the_start = silent(vec![checkpoint(900)]);
        let undecodable = vec![0xff, 0x00, 0x13];
        let lower = silent(vec![
            checkpoint(898),
            Ok(Responses::StateTransition(transition_at(899, undecodable))),
            checkpoint(899),
            checkpoint(900),
            Ok(Responses::StateTransition(transition_at(901, transfer()))),
        ]);
        let (mut subscription, opens) = merged(
            2,
            901,
            vec![(at_the_start, node_at(1)), (lower, node_at(2))],
        );
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 900", "transition 901"]
        );
        assert!(quiet(&mut subscription).await);
        assert_eq!(self::opens(&opens), vec![Some(901); 2]);
        assert_eq!(subscription.resume_height(), 901);
    }

    /// Nodes differ in how far their state has come. One that does not know a filter's data
    /// contract yet, or whose replay window has moved past the height asked for, refuses what
    /// another source's node serves: the source moves off it and opens again where it was.
    #[tokio::test(start_paused = true)]
    async fn should_pass_over_a_node_that_refuses_what_another_sources_node_serves() {
        let refusals: [fn() -> Open; 3] = [
            || Err(Status::not_found("unknown data contract")),
            || Err(Status::out_of_range("behind the replay window")),
            || {
                let refused = ending(vec![Err(Status::not_found("unknown data contract"))]);
                Ok((refused, node_at(3)))
            },
        ];
        for refusal in refusals {
            let stream = || silent(vec![checkpoint(41), checkpoint(45)]);
            let (mut subscription, opens) = merged_with(
                2,
                42,
                vec![
                    Ok((stream(), node_at(1))),
                    refusal(),
                    Ok((stream(), node_at(2))),
                ],
            );
            assert_eq!(
                events(&mut subscription, 2).await,
                ["checkpoint 41", "checkpoint 45"]
            );
            assert_eq!(self::opens(&opens), vec![Some(42); 3]);
        }
    }

    /// A source between streams, waiting to open the next one, has no node, but a node served
    /// it: another source's node that refuses meanwhile is passed over too.
    #[tokio::test(start_paused = true)]
    async fn should_pass_over_a_refusal_while_the_other_source_reconnects() {
        let stream = || silent(vec![checkpoint(41), checkpoint(45)]);
        let (mut subscription, opens) = merged_with(
            2,
            42,
            vec![
                Ok((ending(vec![]), node_at(1))),
                Err(Status::not_found("unknown data contract")),
                Ok((stream(), node_at(2))),
                Ok((stream(), node_at(3))),
            ],
        );
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opens), vec![Some(42); 4]);
    }

    /// The first source's stream on node 1: a checkpoint at 41, then one at 45 every 10
    /// seconds, so it stays alive through the waits after another source's refusals.
    fn busy() -> Open {
        let checkpoints =
            ending(vec![checkpoint(41)]).chain(repeating(45, Duration::from_secs(10), 100));
        Ok((Box::pin(checkpoints), node_at(1)))
    }

    /// A stream on node 1 that checkpoints at 41 and 45.
    fn taken() -> Open {
        Ok((silent(vec![checkpoint(41), checkpoint(45)]), node_at(1)))
    }

    /// A node whose chain has not reached the place to resume from refusing it.
    fn lagging() -> Status {
        Status::failed_precondition("the chain has not reached the height")
    }

    /// A node whose replay window moved past the place to resume from refusing it.
    fn behind_its_window() -> Status {
        Status::out_of_range("behind the replay window")
    }

    /// A stream on the node at `port` that refuses the place to resume from at once with
    /// `refusal`.
    fn refusing_stream(port: u16, refusal: Status) -> Open {
        Ok((ending(vec![Err(refusal)]), node_at(port)))
    }

    /// The node at `port` refusing the open itself with `refusal`.
    fn refusing_open(port: u16, mut refusal: Status) -> Open {
        refusal.metadata_mut().insert(REFUSING_PORT, port.into());
        Err(refusal)
    }

    /// A stream on the node at `port` that refuses the place to resume from at once, as a node
    /// whose chain has not reached it does.
    fn refused_by(port: u16) -> Open {
        refusing_stream(port, lagging())
    }

    /// The node at `port` refusing the open itself, as a node whose chain has not reached the
    /// place to resume from does.
    fn refused_at_open_by(port: u16) -> Open {
        refusing_open(port, lagging())
    }

    /// A stream on the node at `port` that opens and then lacks the block at 42.
    fn lacking_at(port: u16) -> Open {
        let stream = ending(vec![
            checkpoint(41),
            Err(Status::failed_precondition("block 42 is pruned")),
        ]);
        Ok((stream, node_at(port)))
    }

    /// Every other node refuses the place, as a rotation of up-to-date nodes does a place a
    /// lagging node still holds, on a stream it opened, at the open itself, or as behind its
    /// replay window. The source holds the open on the node another source reads from, probes
    /// once per distinct node that refused, and reads that held stream, without opening it
    /// again, once half the refusals that end the subscription are spent.
    #[tokio::test(start_paused = true)]
    async fn should_read_the_held_stream_once_the_probes_are_spent() {
        let refusals: [fn(u16) -> Open; 3] = [refused_by, refused_at_open_by, |port| {
            refusing_open(port, behind_its_window())
        }];
        for refusal in refusals {
            let mut opens = vec![busy(), refusal(2), taken()];
            opens.extend(
                (3..)
                    .take(MAX_NODES_PASSED_OVER_LOOKING_ON as usize - 1)
                    .map(refusal),
            );
            let opens_in_all = opens.len();
            let (mut subscription, opened) = merged_with(2, 42, opens);
            assert_eq!(
                events(&mut subscription, 2).await,
                ["checkpoint 41", "checkpoint 45"]
            );
            assert_eq!(self::opens(&opened), vec![Some(42); opens_in_all]);
            assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
            assert!(subscription
                .sources
                .iter()
                .all(|source| source.held.is_none()));
        }
    }

    /// A node refusing the place to resume from for the first time gives the source another
    /// probe, though the one before reached a node that then refused it too: the source
    /// reaches a node it has not tried, and drops the held stream once that node moves the
    /// place.
    #[tokio::test(start_paused = true)]
    async fn should_try_a_node_it_has_not_tried_after_each_new_refusal() {
        let opens = vec![
            busy(),
            refused_by(2),
            taken(),
            lacking_at(3),
            Ok((silent(vec![checkpoint(41), checkpoint(45)]), node_at(4))),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 5]);
        let mut nodes = reading(&subscription);
        nodes.sort_by_key(|node| node.as_ref().map(|address| address.uri().to_string()));
        assert_eq!(nodes, [Some(node_at(1)), Some(node_at(4))]);
        assert!(subscription
            .sources
            .iter()
            .all(|source| source.held.is_none()));
    }

    /// A probe landing on the node another source reads from spends it: with none left, the
    /// source reads the held stream rather than the new open.
    #[tokio::test(start_paused = true)]
    async fn should_read_the_held_stream_when_a_probe_lands_on_a_taken_node() {
        let opens = vec![busy(), refused_by(2), taken(), taken()];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 4]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// A node refusing the place again, before the source probed, leaves it the probe the
    /// first refusal gave: the source reaches a node it has not tried.
    #[tokio::test(start_paused = true)]
    async fn should_keep_an_unused_probe_when_a_node_refuses_again() {
        let opens = vec![
            busy(),
            refused_by(2),
            refused_at_open_by(2),
            taken(),
            Ok((silent(vec![checkpoint(41), checkpoint(45)]), node_at(3))),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 5]);
        let mut nodes = reading(&subscription);
        nodes.sort_by_key(|node| node.as_ref().map(|address| address.uri().to_string()));
        assert_eq!(nodes, [Some(node_at(1)), Some(node_at(3))]);
    }

    /// A probe whose node closes the stream without moving the place gives no probe back: the
    /// source reads the held stream rather than probing for that node again and again.
    #[tokio::test(start_paused = true)]
    async fn should_read_the_held_stream_when_a_probe_closes_without_moving_the_place() {
        let opens = vec![
            busy(),
            refused_by(2),
            taken(),
            Ok((ending(vec![checkpoint(41)]), node_at(3))),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 4]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// A probe whose node admits the place and then lacks its block, as a node whose block
    /// store does not hold it does, has the source read the held stream, which that node's
    /// refusal again gives no probe for.
    #[tokio::test(start_paused = true)]
    async fn should_read_the_held_stream_when_a_probe_lacks_the_block() {
        let opens = vec![busy(), lacking_at(2), taken(), lacking_at(2)];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 4]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// A probe that fails at the open with what would end the source otherwise has it read the
    /// held stream, whose node admitted this same request.
    #[tokio::test(start_paused = true)]
    async fn should_read_the_held_stream_when_a_probe_fails() {
        // The fourth open, the probe, finds no more streams and is refused.
        let opens = vec![busy(), refused_by(2), taken()];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 4]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// Once half the refusals that end the subscription are spent, the source reads the first
    /// open on the node another source reads from, though it probed for none: the other half
    /// stay in reserve.
    #[tokio::test(start_paused = true)]
    async fn should_keep_a_taken_node_once_half_the_refusals_are_spent() {
        let mut opens = vec![busy()];
        opens.extend(
            (2..)
                .take(MAX_NODES_PASSED_OVER_LOOKING_ON as usize)
                .map(refused_by),
        );
        opens.push(taken());
        let opens_in_all = opens.len();
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); opens_in_all]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// The probes count the distinct nodes that refused, an earlier one refusing again at the
    /// open itself included: nodes 2 and 3 give two probes, and node 2 refusing the second
    /// gives none, so the source reads the held stream.
    #[tokio::test(start_paused = true)]
    async fn should_count_each_node_that_refused_once_however_it_refused() {
        let opens = vec![
            busy(),
            refused_by(2),
            taken(),
            refused_by(3),
            refused_at_open_by(2),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 5]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// Two nodes refusing back to back give two probes, kept until used: a first probe landing
    /// on the node another source reads from spends one, and the second reaches a node of the
    /// source's own.
    #[tokio::test(start_paused = true)]
    async fn should_probe_once_for_each_node_that_refused_back_to_back() {
        let opens = vec![
            busy(),
            refused_by(2),
            refused_by(3),
            taken(),
            taken(),
            Ok((silent(vec![checkpoint(41), checkpoint(45)]), node_at(4))),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 6]);
        let mut nodes = reading(&subscription);
        nodes.sort_by_key(|node| node.as_ref().map(|address| address.uri().to_string()));
        assert_eq!(nodes, [Some(node_at(1)), Some(node_at(4))]);
    }

    /// The nodes that refused a place are forgotten once it moves: at 46, one node refusing
    /// gives one probe, though two nodes refused 42, so a probe landing on the node another
    /// source reads from has the source read the held stream.
    #[tokio::test(start_paused = true)]
    async fn should_forget_the_nodes_that_refused_a_place_once_it_moves() {
        let opens = vec![
            busy(),
            refused_by(2),
            taken(),
            refused_by(3),
            Ok((ending(vec![checkpoint(41), checkpoint(45)]), node_at(4))),
            refused_by(5),
            taken(),
            taken(),
            Ok((silent(vec![checkpoint(45), checkpoint(50)]), node_at(6))),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        for _ in 0..3 {
            assert!(quiet(&mut subscription).await);
        }
        assert_eq!(
            self::opens(&opened),
            [vec![Some(42); 5], vec![Some(46); 3]].concat()
        );
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// A source one refusal short of the end keeps an open on the node another source reads
    /// from, which serves its place to resume from, rather than drop it and risk the refusal
    /// that would end the subscription: it stopped probing for another half way there.
    #[tokio::test(start_paused = true)]
    async fn should_keep_a_taken_node_rather_than_risk_the_last_refusal() {
        let refused = || Err(lagging());
        let mut opens = vec![busy()];
        opens.extend((1..MAX_NODES_PASSED_OVER_IN_A_ROW).map(|_| refused()));
        opens.push(taken());
        let opens_in_all = opens.len();
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); opens_in_all]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// A source looks for a node of its own after a refusal at each place to resume from: one
    /// that did at 42, and then scanned to 45 on another node, does again when a node refuses
    /// it at 46, and reaches a free node rather than sharing.
    #[tokio::test(start_paused = true)]
    async fn should_look_for_a_node_of_its_own_again_once_its_place_moves() {
        let opens = vec![
            busy(),
            Err(Status::not_found("unknown data contract")),
            taken(),
            Ok((ending(vec![checkpoint(41), checkpoint(45)]), node_at(3))),
            Err(lagging()),
            taken(),
            Ok((silent(vec![checkpoint(45), checkpoint(50)]), node_at(4))),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert!(quiet(&mut subscription).await);
        assert!(quiet(&mut subscription).await);
        let at = |height| vec![Some(height); 3];
        assert_eq!(
            self::opens(&opened),
            [vec![Some(42)], at(42), at(46)].concat()
        );
        let mut nodes = reading(&subscription);
        nodes.sort_by_key(|node| node.as_ref().map(|address| address.uri().to_string()));
        assert_eq!(nodes, [Some(node_at(1)), Some(node_at(4))]);
    }

    /// A node refusing a source's place to resume from has the source look for a node of its
    /// own: an open on the node another source reads from is dropped, and the next node, which
    /// serves the place, is read from.
    #[tokio::test(start_paused = true)]
    async fn should_try_another_node_after_a_refusal_before_sharing() {
        let opens = vec![
            busy(),
            Err(Status::not_found("unknown data contract")),
            taken(),
            Ok((silent(vec![checkpoint(41), checkpoint(45)]), node_at(3))),
        ];
        let (mut subscription, opened) = merged_with(2, 42, opens);
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opened), vec![Some(42); 4]);
        let mut nodes = reading(&subscription);
        nodes.sort_by_key(|node| node.as_ref().map(|address| address.uri().to_string()));
        assert_eq!(nodes, [Some(node_at(1)), Some(node_at(3))]);
    }

    /// A shared node that opens the stream and then lacks a block at the place to resume from
    /// counts as a node passed over each time: the subscription ends after 8 in a row, as it
    /// does without a shared node, rather than reopening on it for ever.
    #[tokio::test(start_paused = true)]
    async fn should_end_once_a_shared_node_keeps_lacking_the_heights() {
        let lacking = || {
            let stream = ending(vec![
                checkpoint(41),
                Err(Status::failed_precondition("block 42 is pruned")),
            ]);
            Ok((stream, node_at(1)))
        };
        // 4 opens on the taken node dropped and the next read, lacking the block; the next
        // held and 1 more, the probe, landing on the taken node, so the held one is read,
        // lacking the block too; then 6 read, lacking it: the same node refusing the same place
        // again gives no more probes.
        let opens_in_all = 1
            + MAX_SHARED_NODE_OPENS as usize
            + 1
            + 1
            + 1
            + (MAX_NODES_PASSED_OVER_IN_A_ROW as usize - 2);
        let mut opens = vec![busy()];
        opens.extend((1..opens_in_all).map(|_| lacking()));
        let (mut subscription, opened) = merged_with(2, 42, opens);
        let events = events(&mut subscription, 2).await;
        assert_eq!(events[0], "checkpoint 41");
        assert!(events[1].contains("block 42 is pruned"), "{}", events[1]);
        assert_eq!(self::opens(&opened), vec![Some(42); opens_in_all]);
    }

    /// A source far ahead fills what the subscription remembers. A transition a lagging source
    /// then gives, at a lower height, is remembered as the one given last, not forgotten at
    /// once as the lowest: another source sending it next is not given it again. The one given
    /// first is forgotten instead.
    #[test]
    fn should_forget_the_transition_given_first_not_the_lowest() {
        let (mut subscription, _) = merged(2, 42, vec![]);
        let Ok(SubscriptionEvent::StateTransition(event)) =
            take_transition(transition(transfer()), false)
        else {
            panic!("a transition");
        };
        let at = |height: u64| {
            let mut event = event.clone();
            event.block_height = height;
            SubscriptionEvent::StateTransition(event)
        };
        let remembered = MAX_REMEMBERED_TRANSITIONS as u64;
        for height in 1_000..1_000 + remembered {
            assert!(subscription.merge(at(height)).is_some());
        }
        assert!(subscription.merge(at(50)).is_some());
        assert!(subscription.merge(at(50)).is_none(), "given again");
        assert!(subscription.merge(at(1_000)).is_some(), "still remembered");
    }

    /// With fewer nodes than sources, a source's opens keep landing on a node another source
    /// reads from. After [`MAX_SHARED_NODE_OPENS`] of them it reads from that node too, and the
    /// subscription goes on.
    #[tokio::test(start_paused = true)]
    async fn should_share_a_node_once_its_opens_keep_landing_on_taken_ones() {
        let opens_in_all = 2 + MAX_SHARED_NODE_OPENS as usize;
        let (mut subscription, opens) = merged(
            2,
            42,
            (0..opens_in_all)
                .map(|_| (silent(vec![checkpoint(41), checkpoint(45)]), node_at(1)))
                .collect(),
        );
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "checkpoint 45"]
        );
        assert_eq!(self::opens(&opens), vec![Some(42); opens_in_all]);
        assert_eq!(reading(&subscription), [Some(node_at(1)), Some(node_at(1))]);
    }

    /// A subscription that ended holds nothing of what its sources were doing: a source
    /// waiting for a quorum key to be fetched when another source ended the subscription
    /// drops the wait, and the fetch with it.
    #[tokio::test(start_paused = true)]
    async fn should_drop_what_every_source_had_in_progress_once_the_subscription_ends() {
        let transactions: Vec<TestTransaction> = vec![(transfer(), 0, vec![], 0)];
        let header = header_of(45, &transactions);
        let signed_by_another_quorum = StateTransitionMatch {
            matched_filters: vec![1],
            block_proof: Some(signed_proof_by([5; 32], header.clone())),
            ..subscription_match(header, &transactions, 0)
        };
        let fetching = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(signed_by_another_quorum)),
        ]);
        let undecodable = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(transition_at(
                77,
                vec![0xff, 0x00, 0x13],
            ))),
        ]);
        let (mut subscription, _) = merged(
            2,
            42,
            vec![(fetching, node_at(1)), (undecodable, node_at(2))],
        );
        let release = Arc::new(tokio::sync::Notify::new());
        let fetches = Arc::new(AtomicUsize::new(0));
        subscription.sources[0]
            .sdk
            .set_context_provider(FetchesOtherQuorumsOnRelease {
                fetched: Arc::default(),
                release: Arc::clone(&release),
                fetches: Arc::clone(&fetches),
            })
            .expect("the test provider states no requirements");

        let events = events(&mut subscription, 2).await;
        assert_eq!(events[0], "checkpoint 41");
        assert!(events[1].contains("height 77"), "{}", events[1]);
        assert_eq!(fetches.load(Ordering::SeqCst), 1, "a fetch was waited for");
        for source in &subscription.sources {
            assert!(source.terminated.is_some());
            assert!(source.stream.is_none());
            assert!(source.held.is_none());
            assert!(source.opening.is_none());
            assert!(source.verifying.is_none());
            assert!(source.retry.is_none());
            assert!(source.idle.window.is_none());
        }
        assert_eq!(subscription.resume_height(), 42);
    }

    /// What ends one source ends the subscription: a transition the quorum signed that this
    /// SDK cannot decode no node can send in a form it reads.
    #[tokio::test(start_paused = true)]
    async fn should_end_when_any_source_ends() {
        let undecodable = silent(vec![
            checkpoint(41),
            Ok(Responses::StateTransition(transition_at(
                77,
                vec![0xff, 0x00, 0x13],
            ))),
        ]);
        let (mut subscription, _) = merged(
            2,
            42,
            vec![
                (undecodable, node_at(1)),
                (silent(vec![checkpoint(41)]), node_at(2)),
            ],
        );
        let events = events(&mut subscription, 3).await;
        assert_eq!(events[0], "checkpoint 41");
        assert!(events[1].contains("height 77"), "{}", events[1]);
        assert!(
            events[2].contains("the subscription ended"),
            "{}",
            events[2]
        );
    }

    #[tokio::test]
    async fn should_refuse_a_number_of_sources_out_of_range() {
        for sources in [0, MAX_SOURCES + 1] {
            let config = SubscriptionConfig {
                sources,
                ..Default::default()
            };
            let refused = Sdk::new_mock()
                .subscribe_to_events(filters(), Some(42), Some(config))
                .await;
            assert!(
                matches!(refused, Err(Error::Config(_))),
                "{sources} sources"
            );
        }
    }

    /// A stream opens with a checkpoint, no higher than the height before the one it was
    /// opened at. A node that opens higher would move the place to resume from past blocks
    /// nobody scanned: it is at fault, and the place to resume from stays.
    #[tokio::test(start_paused = true)]
    async fn should_refuse_a_stream_that_opens_above_its_start_or_without_a_checkpoint() {
        for opening in [
            checkpoint(5_000_000),
            checkpoint(42),
            Ok(Responses::StateTransition(transition(transfer()))),
        ] {
            let first = silent(vec![opening, checkpoint(6_000_000)]);
            let second = silent(vec![checkpoint(41)]);
            let (mut subscription, opened) = subscription(42, first, vec![second]);
            assert!(matches!(
                subscription.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
            ));
            assert_eq!(opens(&opened), vec![Some(42)]);
            assert_eq!(subscription.resume_height(), 42);
        }
    }

    /// A node whose chain has not reached the height it is asked to start at starts at its
    /// own tip and says so with its opening checkpoint. The place to resume from does not
    /// follow it down: that stream's checkpoints are kept back until they reach the place to
    /// resume from, so the app is never given a checkpoint lower than one it has, and its
    /// transitions below the start are not delivered. Within the stream a checkpoint still
    /// never goes back.
    #[tokio::test(start_paused = true)]
    async fn should_keep_the_place_to_resume_from_when_a_stream_opens_below_it() {
        let below = transition_at(36, transfer());
        let first = silent(vec![
            checkpoint(30),
            checkpoint(35),
            Ok(Responses::StateTransition(below)),
            checkpoint(41),
            checkpoint(45),
            checkpoint(44),
        ]);
        let second = silent(vec![checkpoint(45)]);
        let (mut lagging, reopened) = subscription(42, first, vec![second]);

        // Neither the transition below the start, 42, nor 30 and 35 are given.
        for expected in [41, 45] {
            assert!(matches!(
                lagging.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height }) if block_height == expected
            ));
            assert_eq!(lagging.resume_height(), expected + 1);
        }
        // 44 after 45 is a node fault: the stream resumes from 46 on another node.
        assert!(matches!(
            lagging.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 45 })
        ));
        assert_eq!(opens(&reopened), vec![Some(46)]);

        // The same fault below the place to resume from: 34 after 35, and the place stays.
        let first = silent(vec![checkpoint(30), checkpoint(35), checkpoint(34)]);
        let second = silent(vec![checkpoint(41)]);
        let (mut subscription, opened) = subscription(42, first, vec![second]);
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        assert_eq!(opens(&opened), vec![Some(42)]);
        assert_eq!(subscription.resume_height(), 42);
    }

    /// A stream that opens as far below its start as a node may, and then breaks, leaves
    /// the place to resume from where it was. Were it moved down, a place within 1,000 blocks
    /// of the oldest height nodes replay would fall behind it, and the next node, which
    /// could have served the place asked for, would end the subscription. A stream that
    /// opens lower than a node may is a node fault.
    #[tokio::test(start_paused = true)]
    async fn should_reopen_where_it_asked_after_a_stream_that_opened_below() {
        let asked = 100_001;
        let lowest = asked - MAX_START_ABOVE_TIP;

        let first = ending(vec![
            checkpoint(lowest),
            checkpoint(lowest + 5),
            Err(Status::unavailable("gone")),
        ]);
        let second = silent(vec![checkpoint(asked - 1)]);
        let (mut lagging, reopened) = subscription(asked, first, vec![second]);
        assert!(matches!(
            lagging.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height }) if block_height == asked - 1
        ));
        assert_eq!(opens(&reopened), vec![Some(asked)]);
        assert_eq!(lagging.resume_height(), asked);

        for below in [lowest - 1, 0] {
            let first = silent(vec![checkpoint(below), checkpoint(asked)]);
            let second = silent(vec![checkpoint(asked - 1)]);
            let (mut subscription, opened) = subscription(asked, first, vec![second]);
            assert!(matches!(
                subscription.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height }) if block_height == asked - 1
            ));
            assert_eq!(opens(&opened), vec![Some(asked)], "opening at {below}");
            assert_eq!(subscription.resume_height(), asked);
        }
    }

    /// A node ahead of the others checkpoints at a height the next node has not reached, and
    /// the stream then breaks. The next node is 5 blocks behind that height: it starts at its
    /// own tip, so the block committed after it opens, and its match, is delivered. Its
    /// checkpoints stay below the one the app was given and are kept back.
    #[tokio::test(start_paused = true)]
    async fn should_deliver_what_is_committed_after_a_checkpoint_ahead_of_the_next_node() {
        let ahead = ending(vec![
            checkpoint(41),
            checkpoint(1_000),
            Err(Status::unavailable("gone")),
        ]);
        let committed_since = transition_at(996, transfer());
        let behind = silent(vec![
            checkpoint(995),
            Ok(Responses::StateTransition(committed_since)),
            checkpoint(996),
            checkpoint(1_000),
        ]);
        let (mut subscription, opened) = subscription(42, ahead, vec![behind]);
        for expected in [41, 1_000] {
            assert!(matches!(
                subscription.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height }) if block_height == expected
            ));
        }
        let Ok(SubscriptionEvent::StateTransition(event)) = subscription.next().await else {
            panic!("expected the transition committed since");
        };
        assert_eq!(event.block_height, 996);
        assert_eq!(opens(&opened), vec![Some(1_001)]);
        // 995 and 996 were kept back; the stream has now reached the checkpoint given.
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint {
                block_height: 1_000
            })
        ));
        assert_eq!(subscription.resume_height(), 1_001);
    }

    #[test]
    fn should_treat_batch_positions_out_of_range_as_node_faults() {
        let mut subscription = opened(42);
        let mut accept = |bytes, matched_batch_positions| {
            outcome(accepted(
                &mut subscription,
                response(Responses::StateTransition(StateTransitionMatch {
                    matched_batch_positions,
                    ..transition(bytes)
                })),
            ))
        };
        assert_eq!(accept(nested_batch(1), vec![0]), Ok(()));
        assert_eq!(accept(transfer(), vec![]), Ok(()));
        for (bytes, positions) in [(nested_batch(1), vec![1]), (transfer(), vec![0])] {
            let error = accept(bytes, positions).expect_err("out of range");
            assert!(
                error.starts_with("node fault") && error.contains("batch positions"),
                "{error}"
            );
        }
    }

    #[test]
    fn should_treat_invalid_checkpoints_filter_indexes_and_envelopes_as_node_faults() {
        let mut subscription = opened(42);
        let response = |responses| SubscribeToEventsResponse {
            version: Some(Version::V0(SubscribeToEventsResponseV0 { responses })),
        };
        let with_filters = |matched_filters| {
            response(Some(Responses::StateTransition(StateTransitionMatch {
                matched_filters,
                ..transition(transfer())
            })))
        };
        for invalid in [
            response(Some(Responses::Checkpoint(subscription_checkpoint(40)))),
            response(Some(Responses::StateTransition(StateTransitionMatch {
                state_transition_hash: vec![0; 32],
                ..transition(transfer())
            }))),
            response(Some(Responses::Checkpoint(subscription_checkpoint(
                u64::MAX,
            )))),
            with_filters(vec![]),
            with_filters(vec![2]),
            response(None),
            SubscribeToEventsResponse { version: None },
        ] {
            assert!(matches!(
                accepted(&mut subscription, invalid),
                Err(Refusal::NodeFault(_))
            ));
        }
        assert_eq!(subscription.resume_height(), 42);
    }

    /// Every match carries the proof of its block and its paths, and every checkpoint after
    /// the first the proof of its block. A missing proof, a signature the quorum did not make,
    /// or the proof of another block is the node's fault, and the place to resume from stays.
    #[test]
    fn should_refuse_what_the_quorum_did_not_sign_as_node_faults() {
        let forge = |proof: &mut Option<TenderdashBlockProof>| {
            if let Some(proof) = proof.as_mut() {
                proof.signature[5] ^= 1;
            }
        };
        let mut forged = transition(transfer());
        forge(&mut forged.block_proof);
        let mut forged_checkpoint = subscription_checkpoint(43);
        forge(&mut forged_checkpoint.block_proof);
        for invalid in [
            Responses::StateTransition(StateTransitionMatch {
                block_proof: None,
                ..transition(transfer())
            }),
            Responses::StateTransition(StateTransitionMatch {
                transaction_proof: None,
                ..transition(transfer())
            }),
            Responses::StateTransition(forged),
            Responses::StateTransition(StateTransitionMatch {
                block_height: 46,
                ..transition(transfer())
            }),
            Responses::Checkpoint(Checkpoint {
                block_height: 43,
                block_proof: None,
            }),
            Responses::Checkpoint(forged_checkpoint),
            Responses::Checkpoint(Checkpoint {
                block_height: 43,
                ..subscription_checkpoint(44)
            }),
        ] {
            let mut subscription = opened(42);
            let refused = outcome(accepted(&mut subscription, response(invalid)));
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|error| error.starts_with("node fault")),
                "{refused:?}"
            );
            assert_eq!(subscription.resume_height(), 42);
        }
    }

    /// The first checkpoint of a stream can come without a proof: it is at most the height
    /// before the one the stream was opened at, so it never moves the place to resume from. A
    /// checkpoint at 0, before every block, never needs one: it sets the place to resume from
    /// to 1 at most, which skips no block.
    #[tokio::test(start_paused = true)]
    async fn should_take_an_unproved_checkpoint_only_where_it_skips_no_block() {
        let first = silent(vec![unproved_checkpoint(41), unproved_checkpoint(43)]);
        let second = silent(vec![checkpoint(41)]);
        let (mut at_a_height, opened) = subscription(42, first, vec![second]);
        // The first 41 opens the first stream; 43 is refused, and the next stream opens at 42.
        for _ in 0..2 {
            assert!(matches!(
                at_a_height.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
            ));
        }
        assert_eq!(opens(&opened), vec![Some(42)]);

        let quiet = silent(vec![unproved_checkpoint(0), unproved_checkpoint(0)]);
        let (mut before_every_block, _) = subscription(1, quiet, vec![]);
        for _ in 0..2 {
            assert!(matches!(
                before_every_block.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height: 0 })
            ));
            assert_eq!(before_every_block.resume_height(), 1);
        }
    }

    /// Every proof is verified against the context provider the SDK has when it arrives, a
    /// proof of a block verified before included.
    #[test]
    fn should_verify_every_proof_against_the_context_provider_the_sdk_has_now() {
        let mut subscription = opened(42);
        let matched = transition(transfer());
        let checkpoint = Checkpoint {
            block_height: 45,
            block_proof: matched.block_proof.clone(),
        };
        let accept_match = accepted(
            &mut subscription,
            response(Responses::StateTransition(matched)),
        );
        assert_eq!(outcome(accept_match), Ok(()));
        subscription
            .sdk
            .set_context_provider(NoQuorumKeys(|| {
                ContextProviderError::Config("no quorum keys".to_string())
            }))
            .expect("the test provider states no requirements");
        let refused = outcome(accepted(
            &mut subscription,
            response(Responses::Checkpoint(checkpoint)),
        ))
        .expect_err("no key now");
        assert!(refused.starts_with("ends"), "{refused}");
    }

    /// A context provider that has cached no quorum key, and fetches the test quorum's once
    /// `release` lets it.
    struct FetchesOnRelease {
        cached: Arc<AtomicBool>,
        release: Arc<tokio::sync::Notify>,
    }

    impl ContextProvider for FetchesOnRelease {
        fn get_data_contract(
            &self,
            _: &Identifier,
            _: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            quorum_type: u32,
            quorum_hash: [u8; 32],
            core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            if !self.cached.load(Ordering::SeqCst) {
                return Err(ContextProviderError::InvalidQuorum(
                    "not cached".to_string(),
                ));
            }
            TestQuorum::new().get_quorum_public_key(
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
            )
        }

        fn fetch_quorum_public_key(
            &self,
            _: u32,
            quorum_hash: [u8; 32],
            _: u32,
        ) -> Option<QuorumKeyFuture> {
            let (cached, release) = (Arc::clone(&self.cached), Arc::clone(&self.release));
            Some(Box::pin(async move {
                release.notified().await;
                cached.store(true, Ordering::SeqCst);
                Ok(Some(quorum_public_key(quorum_hash)))
            }))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// A proof can name a quorum whose key the context provider has not cached: the key is
    /// fetched and the proof verified again, and no node is blamed. A call cancelled while
    /// the key is fetched does not lose the message: the next call verifies it again.
    #[tokio::test(start_paused = true)]
    async fn should_fetch_a_quorum_key_the_provider_has_not_cached_without_losing_the_message() {
        let first = silent(vec![
            unproved_checkpoint(41),
            Ok(Responses::StateTransition(transition(transfer()))),
        ]);
        let (mut subscription, opened) = subscription(42, first, vec![]);
        let release = Arc::new(tokio::sync::Notify::new());
        subscription
            .sdk
            .set_context_provider(FetchesOnRelease {
                cached: Arc::default(),
                release: Arc::clone(&release),
            })
            .expect("the test provider states no requirements");
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        // The key is being fetched when the call is cancelled.
        assert!(
            tokio::time::timeout(Duration::from_secs(5), subscription.next())
                .await
                .is_err()
        );
        release.notify_one();
        let Ok(SubscriptionEvent::StateTransition(event)) = subscription.next().await else {
            panic!("expected the transition whose key was fetched");
        };
        assert_eq!(event.block_height, 45);
        assert!(opens(&opened).is_empty(), "the stream was kept");
    }

    #[tokio::test(start_paused = true)]
    async fn should_move_a_subscription_off_a_node_whose_quorum_this_client_lacks() {
        for message in [
            Responses::Checkpoint(subscription_checkpoint(45)),
            Responses::StateTransition(transition(transfer())),
        ] {
            let mut source = opened(42);
            source
                .sdk
                .set_context_provider(NoQuorumKeys(|| {
                    ContextProviderError::QuorumHistoryNotCovered(1)
                }))
                .unwrap();
            assert!(matches!(
                accepted(&mut source, response(message.clone())),
                Err(Refusal::AskAnotherNode(_))
            ));
            assert_eq!(source.resume_height(), 42);

            let mut wrong_type = message.clone();
            let proof = match &mut wrong_type {
                Responses::Checkpoint(checkpoint) => &mut checkpoint.block_proof,
                Responses::StateTransition(matched) => &mut matched.block_proof,
            };
            proof.as_mut().unwrap().quorum_type = 1;
            assert!(matches!(
                accepted(&mut source, response(wrong_type)),
                Err(Refusal::NodeFault(_))
            ));
            source
                .sdk
                .set_context_provider(NoQuorumKeys(|| {
                    ContextProviderError::Config("missing provider".into())
                }))
                .unwrap();
            assert!(matches!(
                accepted(&mut source, response(message.clone())),
                Err(Refusal::Ends(_))
            ));
            assert_eq!(source.resume_height(), 42);

            let first = ending(vec![unproved_checkpoint(41), Ok(message.clone())]);
            let later = silent(vec![checkpoint(41), Ok(message)]);
            let (mut source, recorded) = subscription(42, first, vec![later]);
            source
                .sdk
                .set_context_provider(NoQuorumKeys(|| {
                    ContextProviderError::Generic("missing quorum".into())
                }))
                .unwrap();
            let mut addresses = source.sdk.address_list().clone();
            addresses.add(node());
            let mut addresses = addresses.with_active_set_size(1);
            assert_eq!(addresses.get_live_address(), Some(node()));
            addresses.add(node_at(2));
            assert!(matches!(
                source.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
            ));
            assert!(source.step().await.unwrap().is_none());
            assert!(source.stream.is_none());
            assert_eq!(source.resume_height(), 42);
            assert!(!addresses.is_banned(&node()));
            assert_ne!(addresses.get_live_address(), Some(node()));

            source.sdk.set_context_provider(TestQuorum::new()).unwrap();
            assert!(matches!(
                source.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
            ));
            assert_eq!(opens(&recorded), vec![Some(42)]);
            assert!(matches!(
                source.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height: 45 }
                    | SubscriptionEvent::StateTransition(_))
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_interrupt_once_when_replay_stalls_on_a_missing_quorum_key() {
        for message in [
            Responses::Checkpoint(subscription_checkpoint(45)),
            Responses::StateTransition(transition(transfer())),
        ] {
            let streams = (0..5)
                .map(|_| {
                    (
                        ending(vec![unproved_checkpoint(41), Ok(message.clone())]),
                        node(),
                    )
                })
                .collect();
            let (mut subscription, recorded) = merged(1, 42, streams);
            let sdk = &subscription.sources[0].sdk;
            sdk.set_context_provider(NoQuorumKeys(|| {
                ContextProviderError::QuorumHistoryNotCovered(1)
            }))
            .unwrap();
            let mut addresses = sdk.address_list().clone();
            addresses.add(node());

            assert_eq!(
                events(&mut subscription, 2).await,
                ["checkpoint 41", "interrupted"]
            );
            assert_eq!(opens(&recorded), vec![Some(42); 3]);
            // One more reopen and refusal, with no Resumed or second Interrupted.
            assert!(quiet(&mut subscription).await);
            assert_eq!(opens(&recorded), vec![Some(42); 4]);
            assert_eq!(subscription.resume_height(), 42);
            assert!(!addresses.is_banned(&node()));

            subscription.sources[0]
                .sdk
                .set_context_provider(TestQuorum::new())
                .unwrap();
            let (event, resume) = match message {
                Responses::Checkpoint(_) => ("checkpoint 45", 46),
                Responses::StateTransition(_) => ("transition 45", 42),
            };
            assert_eq!(events(&mut subscription, 2).await, ["resumed", event]);
            assert_eq!(opens(&recorded), vec![Some(42); 5]);
            assert_eq!(subscription.resume_height(), resume);
        }
    }

    /// A subscription resumed from 42 whose every stream names a quorum this client has no key
    /// of at block 45, while a proved read of the network, if there is one, is proved at
    /// `proved_at`.
    async fn stalled_on_a_missing_key(
        proved_at: Option<u64>,
    ) -> (StateTransitionSubscription, Opens) {
        let streams = (0..100)
            .map(|_| {
                let messages = vec![
                    unproved_checkpoint(41),
                    Ok(Responses::Checkpoint(subscription_checkpoint(45))),
                ];
                (ending(messages), node())
            })
            .collect();
        let (mut subscription, recorded) = merged(1, 42, streams);
        let sdk = &mut subscription.sources[0].sdk;
        sdk.set_context_provider(NoQuorumKeys(|| {
            ContextProviderError::Generic("missing quorum".into())
        }))
        .unwrap();
        if let Some(height) = proved_at {
            let mut mock = sdk.mock();
            mock.expect_fetch::<ExtendedEpochInfo, _>(
                current_epoch_probe_query(),
                None::<ExtendedEpochInfo>,
            )
            .await
            .unwrap()
            .set_response_height(height);
        }
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "interrupted"]
        );
        (subscription, recorded)
    }

    /// A key source that serves only recent quorums never gives the key of an old block. Once
    /// it has had time to catch up, a read of a later block verifies and the block is refused
    /// again, the subscription ends and says so, instead of staying interrupted for good.
    #[tokio::test(start_paused = true)]
    async fn should_end_when_the_quorum_key_of_a_block_does_not_come_in_time() {
        let (mut subscription, recorded) = stalled_on_a_missing_key(Some(9_000)).await;
        let stalled = tokio::time::Instant::now();
        let error = subscription.next().await.expect_err("the key did not come");
        assert!(matches!(&error, Error::InvalidRequest(reason)
            if reason.contains("height 42 is too old") && reason.contains("height 9000")));
        assert!(stalled.elapsed() < MISSING_KEY_GRACE + Duration::from_secs(60));
        assert!(stalled.elapsed() + Duration::from_secs(60) > MISSING_KEY_GRACE);

        let asked = opens(&recorded).len();
        assert!(matches!(
            subscription.next().await,
            Err(Error::Cancelled(_))
        ));
        assert_eq!(opens(&recorded).len(), asked, "it opens no stream any more");
        assert_eq!(subscription.resume_height(), 42);
    }

    /// A read of a later block does not show that the key is gone: it can have come while the
    /// read was made. The block is tried once more, and the subscription goes on.
    #[tokio::test(start_paused = true)]
    async fn should_go_on_when_the_missing_key_comes_before_the_last_try() {
        let (mut subscription, _) = stalled_on_a_missing_key(Some(9_000)).await;
        while subscription.sources[0].later_proved_at.is_none() {
            let waited = tokio::time::timeout(Duration::from_secs(1), subscription.next()).await;
            assert!(waited.is_err(), "{waited:?}");
        }
        subscription.sources[0]
            .sdk
            .set_context_provider(TestQuorum::new())
            .unwrap();
        assert_eq!(
            events(&mut subscription, 2).await,
            ["resumed", "checkpoint 45"]
        );
    }

    /// The key of the read's own quorum can be missing as well. The stream bans no node for a
    /// missing key, and neither does the read, which could ban the only node the client has.
    #[tokio::test(start_paused = true)]
    async fn should_ban_no_node_for_the_read_that_looks_for_a_later_key() {
        let (mut subscription, _) = stalled_on_a_missing_key(Some(9_000)).await;
        let sdk = subscription.sources[0].sdk.clone();
        let read = current_epoch_probe_query()
            .query(&QuerySettings {
                prove: true,
                ..sdk.query_settings()
            })
            .unwrap();
        assert!(sdk
            .mock_dapi()
            .lock()
            .await
            .last_request_settings(&read)
            .is_none());
        while subscription.sources[0].later_proved_at.is_none() {
            let waited = tokio::time::timeout(Duration::from_secs(1), subscription.next()).await;
            assert!(waited.is_err(), "{waited:?}");
        }
        let sent = sdk.mock_dapi().lock().await.last_request_settings(&read);
        assert_eq!(sent.unwrap().ban_failed_address, Some(false));
    }

    /// After the read, nodes that are behind start the stream at an earlier block whose key is
    /// missing too. However often that one is refused, the block that is stuck was not tried
    /// again: the subscription ends only once it was, and goes on when its key has come.
    #[tokio::test(start_paused = true)]
    async fn should_not_end_before_the_stuck_block_is_tried_again() {
        for key_comes in [false, true] {
            let (mut subscription, _) = stalled_on_a_missing_key(Some(9_000)).await;
            while subscription.sources[0].later_proved_at.is_none() {
                let waited =
                    tokio::time::timeout(Duration::from_secs(1), subscription.next()).await;
                assert!(waited.is_err(), "{waited:?}");
            }
            // Only the key of the earlier block's quorum stays missing, or both do.
            if key_comes {
                subscription.sources[0]
                    .sdk
                    .set_context_provider(TestQuorum::new())
                    .unwrap();
            }
            let earlier = || Ok((ending(vec![other_quorum_checkpoint(41)]), node()));
            let stuck = ending(vec![
                unproved_checkpoint(41),
                Ok(Responses::Checkpoint(subscription_checkpoint(45))),
            ]);
            let recorded = Opens::default();
            subscription.sources[0].open = opener(
                Duration::ZERO,
                vec![earlier(), earlier(), earlier(), Ok((stuck, node()))],
                recorded.clone(),
            );
            if key_comes {
                assert_eq!(
                    events(&mut subscription, 2).await,
                    ["resumed", "checkpoint 45"]
                );
            } else {
                let error = subscription.next().await.expect_err("the key did not come");
                assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
            }
            assert_eq!(opens(&recorded).len(), 4);
        }
    }

    /// One source cannot get past a block whose key is missing, and has given up on it. The
    /// other one still streams, so the subscription does not end, and the checkpoint waits for
    /// both.
    #[tokio::test(start_paused = true)]
    async fn should_not_end_while_another_source_streams() {
        let (mut subscription, _) = merged(2, 42, vec![]);
        let stuck = (0..200)
            .map(|_| {
                let messages = vec![unproved_checkpoint(41), other_quorum_checkpoint(45)];
                Ok((ending(messages), node_at(1)))
            })
            .collect();
        subscription.sources[0].open = opener(Duration::ZERO, stuck, Opens::default());
        let streams = futures::stream::iter(0..1_000).then(|sent| async move {
            if sent == 0 {
                return unproved_checkpoint(41).map(response);
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(response(Responses::Checkpoint(subscription_checkpoint(50))))
        });
        let streaming = vec![Ok((Box::pin(streams) as Messages, node_at(2)))];
        subscription.sources[1].open = opener(Duration::ZERO, streaming, Opens::default());
        subscription.sources[0]
            .sdk
            .mock()
            .expect_fetch::<ExtendedEpochInfo, _>(
                current_epoch_probe_query(),
                None::<ExtendedEpochInfo>,
            )
            .await
            .unwrap()
            .set_response_height(9_000);

        assert_eq!(events(&mut subscription, 1).await, ["checkpoint 41"]);
        let waited = tokio::time::timeout(MISSING_KEY_GRACE * 3, subscription.next()).await;
        assert!(waited.is_err(), "{waited:?}");
        assert!(subscription.sources[0].gave_up.is_some());
        assert_eq!(subscription.sources[1].resume_height(), 51);
        assert_eq!(subscription.resume_height(), 42);
    }

    /// Without a proved read above the refused block, nothing tells a key that is gone from a
    /// key source, or a node, that is behind: the subscription stays interrupted, and goes on
    /// once the key is there.
    #[tokio::test(start_paused = true)]
    async fn should_stay_interrupted_while_a_missing_quorum_key_may_still_come() {
        for proved_at in [None, Some(44), Some(45)] {
            let (mut subscription, _) = stalled_on_a_missing_key(proved_at).await;
            let waited = tokio::time::timeout(MISSING_KEY_GRACE * 3, subscription.next()).await;
            assert!(waited.is_err(), "{proved_at:?}: {waited:?}");

            subscription.sources[0]
                .sdk
                .set_context_provider(TestQuorum::new())
                .unwrap();
            assert_eq!(
                events(&mut subscription, 2).await,
                ["resumed", "checkpoint 45"]
            );
        }
    }

    /// A block signed by a quorum the test provider does not know.
    fn other_quorum_checkpoint(height: u64) -> Result<Responses, Status> {
        Ok(Responses::Checkpoint(Checkpoint {
            block_height: height,
            block_proof: Some(signed_proof_by([5; 32], header_of(height, &[]))),
        }))
    }

    async fn replay_until_key_available(
        messages: Vec<Result<Responses, Status>>,
        before: &[&str],
        after: &str,
    ) {
        let streams = (0..5).map(|_| (ending(messages.clone()), node())).collect();
        let (mut subscription, recorded) = merged(1, 42, streams);
        let mut addresses = subscription.sources[0].sdk.address_list().clone();
        addresses.add(node());
        assert_eq!(events(&mut subscription, before.len()).await, before);
        assert_eq!(opens(&recorded), vec![Some(42); 3]);
        assert!(quiet(&mut subscription).await);
        assert_eq!(opens(&recorded), vec![Some(42); 4]);
        assert!(!addresses.is_banned(&node()));

        subscription.sources[0]
            .sdk
            .set_context_provider(FetchesOtherQuorumsOnRelease {
                fetched: Arc::new(Mutex::new(vec![[5; 32]])),
                release: Arc::default(),
                fetches: Arc::default(),
            })
            .unwrap();
        assert_eq!(events(&mut subscription, 2).await, ["resumed", after]);
        assert_eq!(opens(&recorded), vec![Some(42); 5]);
    }

    #[tokio::test(start_paused = true)]
    async fn should_interrupt_despite_a_proved_opening_on_each_replay() {
        replay_until_key_available(
            vec![checkpoint(41), other_quorum_checkpoint(45)],
            &["checkpoint 41", "interrupted"],
            "checkpoint 45",
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_interrupt_despite_a_proved_match_on_each_replay() {
        let transactions = [(transfer(), 0, vec![], 0)];
        let header = header_of(45, &transactions);
        let refused = StateTransitionMatch {
            matched_filters: vec![1],
            block_proof: Some(signed_proof_by([5; 32], header.clone())),
            ..subscription_match(header, &transactions, 0)
        };
        replay_until_key_available(
            vec![
                checkpoint(41),
                Ok(Responses::StateTransition(transition_at(43, transfer()))),
                Ok(Responses::StateTransition(refused)),
            ],
            &["checkpoint 41", "transition 43", "interrupted"],
            "transition 45",
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_remember_the_highest_refusal_across_an_outage_and_a_lower_refusal() {
        let (mut subscription, recorded) = merged_with(
            1,
            42,
            vec![
                Ok((
                    ending(vec![checkpoint(41), other_quorum_checkpoint(45)]),
                    node(),
                )),
                unavailable(),
                Ok((ending(vec![other_quorum_checkpoint(41)]), node())),
                Ok((
                    ending(vec![checkpoint(41), other_quorum_checkpoint(45)]),
                    node(),
                )),
                // Advancing the resume height is progress even below the refused block.
                Ok((silent(vec![checkpoint(41), checkpoint(44)]), node())),
            ],
        );
        subscription.interrupted_after = 1;
        assert_eq!(
            events(&mut subscription, 2).await,
            ["checkpoint 41", "interrupted"]
        );
        assert_eq!(events(&mut subscription, 1).await, ["resumed"]);
        assert_eq!(opens(&recorded), vec![Some(42); 5]);
        assert_eq!(events(&mut subscription, 1).await, ["checkpoint 44"]);
        assert_eq!(subscription.resume_height(), 45);
    }

    #[tokio::test(start_paused = true)]
    async fn should_resume_for_a_new_match_below_the_refusal_but_not_its_replay() {
        let stalled = || ending(vec![checkpoint(41), other_quorum_checkpoint(45)]);
        let with_match = || {
            ending(vec![
                checkpoint(41),
                Ok(Responses::StateTransition(transition_at(43, transfer()))),
                other_quorum_checkpoint(45),
            ])
        };
        let (mut subscription, _) = merged(
            2,
            42,
            vec![
                (stalled(), node_at(1)),
                (stalled(), node_at(2)),
                (with_match(), node_at(1)),
                (with_match(), node_at(2)),
                (with_match(), node_at(1)),
                (with_match(), node_at(2)),
                (with_match(), node_at(1)),
                (with_match(), node_at(2)),
            ],
        );
        subscription.interrupted_after = 1;
        assert_eq!(
            events(&mut subscription, 3).await,
            ["checkpoint 41", "interrupted", "resumed"]
        );
        assert!(matches!(
            subscription.pending,
            Some(SubscriptionEvent::StateTransition(_))
        ));
        assert!(subscription.sources.iter().all(|source| {
            source.missing_key_refusals == 0 && source.highest_refused_height.is_none()
        }));
        assert_eq!(
            events(&mut subscription, 2).await,
            ["transition 43", "interrupted"]
        );
        assert!(quiet(&mut subscription).await);
    }

    #[tokio::test(start_paused = true)]
    async fn should_deliver_a_replay_at_or_below_the_checkpoint_without_resuming_a_key_stall() {
        for scanned in [40, 41] {
            let matched = || Ok(Responses::StateTransition(transition_at(40, transfer())));
            let first = ending(vec![
                checkpoint(39),
                matched(),
                checkpoint(scanned),
                other_quorum_checkpoint(45),
            ]);
            let lagging = ending(vec![checkpoint(39), matched(), other_quorum_checkpoint(45)]);
            let recovered = silent(vec![checkpoint(scanned), checkpoint(45)]);
            let (mut subscription, recorded) = merged(
                1,
                40,
                vec![
                    (first, node_at(1)),
                    (lagging, node_at(2)),
                    (recovered, node_at(3)),
                ],
            );
            subscription.interrupted_after = 1;
            assert_eq!(
                events(&mut subscription, 2).await,
                ["checkpoint 39", "transition 40"]
            );
            assert_eq!(
                describe(subscription.next().await),
                format!("checkpoint {scanned}")
            );
            assert_eq!(events(&mut subscription, 1).await, ["interrupted"]);

            // The checkpoint pruned this match, so even a repeat must be delivered.
            assert_eq!(events(&mut subscription, 1).await, ["transition 40"]);
            assert!(subscription.interrupted);
            assert_eq!(subscription.sources[0].missing_key_refusals, 1);
            assert_eq!(subscription.sources[0].highest_refused_height, Some(45));
            assert_eq!(subscription.resume_height(), scanned + 1);

            assert_eq!(events(&mut subscription, 1).await, ["resumed"]);
            assert_eq!(subscription.resume_height(), 46);
            assert_eq!(events(&mut subscription, 1).await, ["checkpoint 45"]);
            assert_eq!(
                opens(&recorded),
                [Some(40), Some(scanned + 1), Some(scanned + 1)]
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_wait_for_proof_when_a_missing_key_refuses_the_opening_checkpoint() {
        let (mut subscription, recorded) = merged(
            1,
            42,
            vec![
                (ending(vec![checkpoint(41)]), node()),
                (ending(vec![unproved_checkpoint(41)]), node()),
                (silent(vec![checkpoint(41)]), node()),
            ],
        );
        subscription.interrupted_after = 1;
        subscription.sources[0]
            .sdk
            .set_context_provider(NoQuorumKeys(|| {
                ContextProviderError::QuorumHistoryNotCovered(1)
            }))
            .unwrap();
        assert_eq!(events(&mut subscription, 1).await, ["interrupted"]);
        subscription.sources[0]
            .sdk
            .set_context_provider(TestQuorum::new())
            .unwrap();
        assert_eq!(events(&mut subscription, 1).await, ["resumed"]);
        assert_eq!(opens(&recorded), vec![Some(42); 3]);
        assert_eq!(events(&mut subscription, 1).await, ["checkpoint 41"]);
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_count_a_quorum_source_outage_as_a_missing_key() {
        let streams = (0..4)
            .map(|_| {
                (
                    ending(vec![unproved_checkpoint(41), checkpoint(45)]),
                    node(),
                )
            })
            .collect();
        let (mut subscription, recorded) = merged(1, 42, streams);
        subscription.sources[0]
            .sdk
            .set_context_provider(NoQuorumKeys(|| {
                ContextProviderError::QuorumSourceUnavailable("offline".into())
            }))
            .unwrap();
        assert_eq!(events(&mut subscription, 1).await, ["checkpoint 41"]);
        assert!(quiet(&mut subscription).await);
        assert_eq!(opens(&recorded), vec![Some(42); 3]);
    }

    /// A context provider that cannot give the key of any quorum.
    struct NoQuorumKeys(fn() -> ContextProviderError);

    /// What a context provider fails with, and how the subscription then takes the message.
    type ProviderFailure = (fn() -> ContextProviderError, &'static str);

    impl ContextProvider for NoQuorumKeys {
        fn get_data_contract(
            &self,
            _: &Identifier,
            _: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _: u32,
            _: [u8; 32],
            _: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err((self.0)())
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// Call `proof_refusal` directly to exercise the rule for another network's
    /// Platform type. A second node naming the same quorum lifts the first ban.
    /// For this network's Platform type, a missing key would have returned
    /// `AskAnotherNode` before `blame`. Other proof faults still ban.
    #[test]
    fn should_ban_for_a_quorum_without_a_key_only_the_node_that_alone_names_it() {
        let subscription = opened(42);
        let mut addresses = subscription.sdk.address_list().clone();
        let other: Address = "https://127.0.0.1:2".parse().expect("address");
        addresses.add(node());
        addresses.add(other.clone());
        let unknown_quorum = || {
            let refusal = proof_refusal(Error::from(
                drive_proof_verifier::Error::QuorumKeyUnavailable {
                    quorum_type: 107,
                    quorum_hash: [9; 32],
                    core_chain_locked_height: 5232,
                    error: ContextProviderError::InvalidQuorum("not listed".to_string()),
                },
            ));
            match refusal {
                Refusal::NodeFault(error) => error,
                _ => panic!("a quorum the source does not know is taken as the node's fault"),
            }
        };

        subscription.blame(Some(&node()), &unknown_quorum());
        assert!(addresses.is_banned(&node()));
        assert!(!addresses.get_live_addresses().contains(&node()));

        subscription.blame(Some(&other), &unknown_quorum());
        assert!(!addresses.is_banned(&node()), "the first ban is taken back");
        assert!(!addresses.is_banned(&other));
        assert_eq!(addresses.get_live_addresses().len(), 2);

        subscription.blame(Some(&other), &node_fault("not in the block"));
        assert!(addresses.is_banned(&other));
        assert!(!addresses.is_banned(&node()));
    }

    /// The key of the quorum that signed a block comes from this SDK's context provider. One
    /// that cannot give it is this SDK's setup, not the node's fault: the subscription ends,
    /// unless the provider's quorum source is only unavailable for now, and then the stream
    /// resumes on another node.
    #[test]
    fn should_not_blame_the_node_when_the_context_provider_cannot_give_the_quorums_key() {
        let cases: [ProviderFailure; 2] = [
            (
                || ContextProviderError::Config("no quorum keys".to_string()),
                "ends",
            ),
            (
                || ContextProviderError::QuorumSourceUnavailable("unreachable".to_string()),
                "another node",
            ),
        ];
        for (error, expected) in cases {
            let mut subscription = opened(42);
            subscription
                .sdk
                .set_context_provider(NoQuorumKeys(error))
                .expect("the test provider states no requirements");
            let refused = outcome(accepted(
                &mut subscription,
                response(Responses::StateTransition(transition(transfer()))),
            ))
            .expect_err("no key");
            assert!(refused.starts_with(expected), "{refused}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_resume_from_the_last_checkpoint_after_a_transient_error() {
        let first = ending(vec![
            checkpoint(41),
            checkpoint(43),
            Err(Status::unavailable("restarting")),
        ]);
        let second = silent(vec![checkpoint(43), checkpoint(50)]);
        let (mut subscription, opened) = subscription(42, first, vec![second]);
        for expected in [41, 43, 43, 50] {
            assert!(matches!(
                subscription.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height }) if block_height == expected
            ));
        }
        assert_eq!(opens(&opened), vec![Some(44)]);
        assert_eq!(subscription.resume_height(), 51);
    }

    #[test]
    fn should_resume_after_transient_failures_but_not_after_refusals() {
        for code in [
            Code::Unavailable,
            Code::DeadlineExceeded,
            Code::ResourceExhausted,
            Code::FailedPrecondition,
        ] {
            assert!(is_transient(&Status::new(code, "")), "{code:?}");
        }
        for code in [Code::InvalidArgument, Code::NotFound, Code::OutOfRange] {
            assert!(!is_transient(&Status::new(code, "")), "{code:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_failing_after_the_subscription_ended() {
        let first = ending(vec![
            checkpoint(41),
            Err(Status::invalid_argument("refused")),
        ]);
        let (mut subscription, opened) = subscription(42, first, vec![]);
        assert!(subscription.next().await.is_ok());
        let error = subscription.next().await.expect_err("refused");
        let later = subscription.next().await.expect_err("ended");
        assert!(later.to_string().contains(&error.to_string()), "{later}");
        assert!(opens(&opened).is_empty());
        assert!(subscription.stream.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn should_open_the_first_stream_like_a_reopen() {
        // A node that lacks the start height is skipped (and banned), not fatal.
        let (mut subscription, opened) = unopened(
            42,
            vec![
                Err(Status::failed_precondition("block 42 is pruned")),
                Ok(silent(vec![checkpoint(41)])),
            ],
        );
        subscription.reopen().await.expect("a transient failure");
        assert!(subscription.stream.is_none());
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        assert_eq!(opens(&opened), vec![Some(42), Some(42)]);

        // A refusal, a start behind every node's replay window, or a data contract no node
        // knows, fails the first open: no other source reads.
        for status in [
            Status::invalid_argument("bad filter"),
            Status::out_of_range("too far behind"),
            Status::not_found("unknown data contract"),
        ] {
            let (mut subscription, opened) = unopened(42, vec![Err(status)]);
            assert!(subscription.reopen().await.is_err());
            assert_eq!(opens(&opened), vec![Some(42)]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_reset_the_backoff_after_a_stream_that_lived_an_idle_window() {
        // A quiet chain: the checkpoint never advances, and the stream ends after 70 seconds.
        let first = repeating(41, Duration::from_secs(10), 8);
        let second = silent(vec![checkpoint(41)]);
        let (mut subscription, opened) = subscription(42, first, vec![second]);
        // As after several failures in a row.
        subscription.retry_delay = Duration::from_secs(16);
        for _ in 0..8 {
            assert!(matches!(
                subscription.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
            ));
        }
        let ended = tokio::time::Instant::now();
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        assert_eq!(ended.elapsed(), FIRST_RETRY_DELAY);
        assert_eq!(opens(&opened), vec![Some(42)]);
    }

    #[tokio::test(start_paused = true)]
    async fn should_move_the_next_stream_off_a_node_that_failed_an_open_stream() {
        for (code, ending_with, moved) in [
            (Some(Code::Unavailable), true, true),
            (Some(Code::Internal), true, true),
            (Some(Code::Unknown), true, true),
            // A clean end, and the idle watchdog, blame no node.
            (None, true, false),
            (None, false, false),
        ] {
            let failing = ending(
                std::iter::once(checkpoint(41))
                    .chain(code.map(|code| Err(Status::new(code, "cannot read the block store"))))
                    .collect(),
            );
            let first = if ending_with {
                failing
            } else {
                silent(vec![checkpoint(41)])
            };
            let (mut subscription, _) = subscription(42, first, vec![silent(vec![checkpoint(41)])]);
            // One active node, failing, and a healthy standby.
            let mut addresses = subscription.sdk.address_list().clone();
            for port in [1, 2] {
                addresses.add(
                    format!("https://127.0.0.1:{port}")
                        .parse()
                        .expect("address"),
                );
            }
            let addresses = addresses.with_active_set_size(1);
            let active = addresses.get_live_address().expect("an active node");
            subscription.stream.as_mut().expect("a stream").address = active.clone();

            for _ in 0..2 {
                assert!(subscription.next().await.is_ok(), "{code:?}");
            }
            assert!(!addresses.is_banned(&active), "{code:?}");
            assert_eq!(
                addresses.get_live_address().expect("a node") != active,
                moved,
                "{code:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_resume_a_silent_stream_after_the_idle_timeout() {
        let first = silent(vec![checkpoint(41)]);
        let second = silent(vec![checkpoint(41)]);
        let (mut subscription, opened) = subscription(42, first, vec![second]);
        assert!(subscription.next().await.is_ok());
        let started = tokio::time::Instant::now();
        // A call cancelled before the stream goes silent does not restart the idle window.
        assert!(
            tokio::time::timeout(Duration::from_secs(30), subscription.next())
                .await
                .is_err()
        );
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_secs(60) && waited <= Duration::from_secs(121),
            "{waited:?}"
        );
        assert_eq!(opens(&opened), vec![Some(42)]);
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_a_pending_open_across_cancelled_calls() {
        let (mut subscription, opened) = unopened_with(
            Duration::from_secs(10),
            SubscriptionConfig::default(),
            42,
            vec![Ok(silent(vec![checkpoint(41)]))],
        );
        let started = tokio::time::Instant::now();
        for _ in 0..5 {
            assert!(
                tokio::time::timeout(Duration::from_secs(1), subscription.next())
                    .await
                    .is_err()
            );
        }
        assert!(matches!(
            subscription.next().await,
            Ok(SubscriptionEvent::Checkpoint { block_height: 41 })
        ));
        assert_eq!(started.elapsed(), Duration::from_secs(10));
        assert_eq!(opens(&opened), vec![Some(42)]);
    }

    /// A node that no longer keeps the heights asked for, or has not reached them, serves
    /// every other request. The next stream goes elsewhere, and the node is not banned,
    /// whatever the ban setting.
    #[tokio::test(start_paused = true)]
    async fn should_move_off_a_node_lacking_heights_without_banning_it() {
        for ban_failed_address in [true, false] {
            let config = SubscriptionConfig {
                request_settings: RequestSettings {
                    ban_failed_address: Some(ban_failed_address),
                    ..RequestSettings::default()
                },
                ..SubscriptionConfig::default()
            };
            let lacks_heights = || Status::failed_precondition("block 42 is pruned");
            for streamed in [false, true] {
                let mut opens = vec![Ok(silent(vec![checkpoint(41)]))];
                if !streamed {
                    opens.insert(0, Err(lacks_heights()));
                }
                let (mut subscription, _) =
                    unopened_with(Duration::ZERO, config.clone(), 42, opens);
                if streamed {
                    let first = ending(vec![checkpoint(41), Err(lacks_heights())]);
                    subscription.stream = Some(OpenStream::new(first, node(), 42));
                }
                // The failing node is active, with a healthy standby.
                let mut addresses = subscription.sdk.address_list().clone();
                addresses.add(node());
                let mut addresses = addresses.with_active_set_size(1);
                assert_eq!(addresses.get_live_address(), Some(node()));
                addresses.add("https://127.0.0.1:2".parse().expect("address"));

                let calls = if streamed { 2 } else { 1 };
                for _ in 0..calls {
                    assert!(subscription.next().await.is_ok());
                }
                let case = format!("ban {ban_failed_address}, streamed {streamed}");
                assert!(!addresses.is_banned(&node()), "{case}");
                assert_ne!(addresses.get_live_address(), Some(node()), "{case}");
            }
        }
    }

    /// Heights pruned on every node, or a checkpoint that named a height the chain has not
    /// reached, would otherwise be retried without end, with no event and no error.
    #[tokio::test(start_paused = true)]
    async fn should_end_once_node_after_node_lacks_the_heights_asked_for() {
        let lacking = || Err(Status::failed_precondition("block 42 is not available"));
        let refusals = MAX_NODES_PASSED_OVER_IN_A_ROW as usize;

        let (mut subscription, opened) = unopened(42, (0..refusals).map(|_| lacking()).collect());
        let error = subscription
            .next()
            .await
            .expect_err("no node holds the height");
        assert!(
            error.to_string().contains("block 42 is not available"),
            "{error}"
        );
        assert_eq!(opens(&opened), vec![Some(42); refusals]);

        // A stream that moves the place to resume from starts the count again.
        let mut streams: Vec<_> = (1..refusals).map(|_| lacking()).collect();
        streams.push(Ok(ending(vec![
            checkpoint(41),
            checkpoint(50),
            Err(Status::failed_precondition("block 51 is not available")),
        ])));
        streams.extend((2..refusals).map(|_| lacking()));
        streams.push(Ok(silent(vec![checkpoint(50)])));
        let (mut subscription, opened) = unopened(42, streams);
        for expected in [41, 50, 50] {
            assert!(matches!(
                subscription.next().await,
                Ok(SubscriptionEvent::Checkpoint { block_height }) if block_height == expected
            ));
        }
        assert_eq!(opens(&opened).len(), 2 * refusals - 1);
    }

    /// A node admits a bounded number of streams. One that has no room for another answers
    /// `RESOURCE_EXHAUSTED` and still serves every other request, so opening a stream asks
    /// the client not to ban a busy node.
    #[test]
    fn should_not_ban_a_node_that_has_no_room_for_another_stream() {
        assert_eq!(
            SubscribeToEventsRequest::SETTINGS_OVERRIDES.ban_busy_address,
            Some(false)
        );
    }
}
