//! Classifying the outcome of a state-transition broadcast / result wait.
//!
//! Shared by every Platform money-moving path that must keep "never left the
//! wallet, safe to retry" apart from "may have reached a node, may still
//! execute, do not retry". Shielded spends that consume notes, shields from
//! Platform addresses, identity top-ups from Platform addresses and
//! masternode credit withdrawals broadcast through
//! [`broadcast_tracking_delivery`], which keeps every dispatch's outcome so an
//! earlier dispatch that may have been delivered is never hidden by a later
//! refusal: only a refusal before anything was sent reads as failed. The
//! shield from an identity keeps the SDK's own broadcast and reads its final
//! error with [`broadcast_was_refused`], which is no proof and only decides
//! whether it waits for a result: it reports unconfirmed either way. The
//! shapes are SDK-transport facts, not operation-specific, so they live here
//! rather than behind the `shielded` feature.

use dash_sdk::platform::transition::put_settings::PutSettings;

/// Whether an SDK error carries Platform's own consensus verdict on the
/// transition. Two shapes qualify:
///
/// - `Error::Protocol(ProtocolError::ConsensusError(_))` — DAPI attached the
///   serialized consensus error as gRPC metadata
///   (`dash-serialized-consensus-error-bin`), which the dapi-client decodes
///   on any failed request. This is how a CheckTx rejection of the
///   transition surfaces from `broadcast()` (rs-dapi's
///   `map_broadcast_error` decodes the consensus error from Tenderdash's
///   `info` field and `TenderdashStatus` re-attaches it as metadata);
/// - a `StateTransitionBroadcastError` whose `cause` deserialized from
///   non-empty consensus `data` — the wait-stream error envelope for a
///   transition Platform executed and rejected on its merits.
///
/// Recurses through a `NoAvailableAddressesToRetry` envelope, mirroring
/// [`crate::error::as_address_invalid_nonce`], and not through the SDK's
/// unconfirmed-outcome envelope (`StateTransitionResultUnconfirmed`): a
/// verdict under it follows an attempt that may have been delivered, so it
/// shows no refusal.
///
/// Only these prove the transition was evaluated and REJECTED. Everything
/// else — transport errors, timeouts, `AlreadyExists` (which proves the
/// opposite: the transition is already in the mempool or on chain),
/// DAPI-internal failures, cause-less broadcast envelopes (the shape DAPI
/// uses for its own wait-side timeouts) — leaves the outcome unknown.
pub(crate) fn carries_consensus_rejection(err: &dash_sdk::Error) -> bool {
    match err {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(_)) => true,
        dash_sdk::Error::StateTransitionBroadcastError(e) => e.cause.is_some(),
        dash_sdk::Error::NoAvailableAddressesToRetry(inner) => carries_consensus_rejection(inner),
        _ => false,
    }
}

/// Whether the final error of a failed `broadcast()` call reads as a
/// refusal of the transition, rather than as a call that got no answer:
///
/// - a consensus verdict ([`carries_consensus_rejection`]): CheckTx
///   evaluated the transition and refused it;
/// - a gRPC response whose status code is a server-side rejection or a
///   connection-establishment failure: `Unavailable` is the common shape
///   of a connect-refused/offline attempt, and rejection codes
///   (`InvalidArgument`, `ResourceExhausted` = mempool full, …) say the
///   transition was refused admission;
/// - no usable DAPI addresses at all (nothing was ever sent).
///
/// This is NOT proof that the transition was left out of every mempool,
/// and it never authorizes a retry, or a release of what the transition
/// spends. An endpoint's answer is unauthenticated, and one that kept or
/// forwarded the signed transition can answer with any verdict. HTTP/2
/// stream resets after the request bytes left can surface `Unavailable`
/// too, and the dapi-client's cross-address retry only retains the LAST
/// transport error, so an earlier-attempt delivery can hide behind a
/// later attempt's final error, whatever its code. A transition reported
/// failed while it may still execute invites a second one, so every path
/// whose retry signs a new transition classifies with
/// [`broadcast_tracking_delivery`] instead: shielded spends, shields from
/// Platform addresses (to the wallet's own notes or to a recipient's),
/// identity top-ups from Platform addresses and masternode credit
/// withdrawals. The one caller left here is the shield
/// from an identity, which holds a durable guard on the exact signed
/// transition: a refusal only makes it skip the result wait for a proven
/// read of the identity nonce, and it reports unconfirmed either way.
///
/// Everything else reads as no answer, and the caller falls through to the
/// result wait: `AlreadyExists` proves
/// the tx IS in the mempool or on chain (a lost-ACK attempt was re-sent
/// by the dapi-client retry and hit tenderdash's dedupe), and
/// timeout/cancellation/no-response shapes (`TimeoutReached`,
/// `Cancelled`, gRPC `DeadlineExceeded`/`Cancelled`, plus
/// `Internal`/`Unknown`/`Aborted`/`DataLoss`, which DAPI also uses for
/// its own tenderdash-side failures that can postdate delivery) allow
/// the request to have outlived its lost ACK.
#[cfg(feature = "shielded")]
pub(crate) fn broadcast_was_refused(e: &dash_sdk::Error) -> bool {
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::Code;

    fn status_is_verdict(t: &TransportError) -> bool {
        let TransportError::Grpc(status) = t;
        !matches!(
            status.code(),
            Code::DeadlineExceeded
                | Code::Cancelled
                | Code::Unknown
                | Code::Internal
                | Code::Aborted
                | Code::DataLoss
        )
    }

    if carries_consensus_rejection(e) {
        return true;
    }
    match e {
        dash_sdk::Error::AlreadyExists(_) => false,
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(t)) => status_is_verdict(t),
        dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses) => true,
        dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(t)) => {
            status_is_verdict(t)
        }
        dash_sdk::Error::NoAvailableAddressesToRetry(inner) => broadcast_was_refused(inner),
        _ => false,
    }
}

/// What the dispatches of one transition's broadcast proved about its
/// delivery ([`broadcast_tracking_delivery`]).
#[derive(Debug)]
pub(crate) enum BroadcastDelivery {
    /// A node admitted the transition, or already held it (`AlreadyExists`).
    Admitted,
    /// No dispatch proved the transition was left out of every mempool: a
    /// dispatch reached an endpoint, which may have kept or forwarded it,
    /// whatever it answered (a consensus verdict included, which no proof
    /// or quorum signature backs), or failed in a way that allows delivery.
    /// It may execute, so the caller waits for its result, and an
    /// unconfirmed outcome keeps what the transition spends held (a shielded
    /// spend's notes stay reserved).
    MaybeDelivered(dash_sdk::Error),
    /// The transition never left the wallet: it was refused before its first
    /// dispatch was sent, there being no address to send it to or the SDK
    /// refusing it, with no dispatch sent before. Nothing holds its bytes but
    /// the wallet, so it can never execute.
    NeverDelivered(dash_sdk::Error),
}

/// How many single dispatches [`broadcast_tracking_delivery`] makes at most
/// on `sdk` under the caller's `settings`: the overall budget the SDK's
/// configuration overridden by `settings` gives, one dispatch and its
/// effective retries, so a client or a caller asking for no retries
/// dispatches once.
pub(crate) fn spend_broadcast_dispatches(
    sdk: &dash_sdk::Sdk,
    settings: Option<&PutSettings>,
) -> usize {
    let configured = *sdk.query_settings().request_settings;
    settings
        .map_or(configured, |settings| {
            configured.override_by(settings.request_settings)
        })
        .finalize()
        .retries
        .saturating_add(1)
}

/// The settings of each single dispatch of [`broadcast_tracking_delivery`]:
/// the caller's `settings` (timeouts, address banning, fee increase, …) with
/// no SDK retry inside the dispatch, as the tracker makes the retries.
pub(crate) fn single_dispatch_settings(settings: Option<PutSettings>) -> PutSettings {
    let mut single = settings.unwrap_or_default();
    single.request_settings.retries = Some(0);
    single
}

/// Broadcast `state_transition` (a shielded spend, a shield from Platform
/// addresses, a masternode credit withdrawal) in single dispatches (no
/// SDK retry inside a dispatch), at most the SDK's configured budget
/// ([`spend_broadcast_dispatches`]), keeping what every dispatch proved: the
/// SDK's own retry loop returns only its last error, which cannot show that
/// an earlier attempt was delivered with its response lost. Centralizing that
/// evidence in the SDK is dashpay/platform#5556; what it means for a payment's
/// notes, journal and contact stays with its caller.
///
/// Any dispatch that reached an endpoint, or failed in a way that allows it
/// (every transport error, whatever its gRPC code, a timeout, a cause-less
/// broadcast envelope, an unknown error), makes the whole broadcast
/// [`BroadcastDelivery::MaybeDelivered`]. So does a consensus verdict: an
/// endpoint's answer is unauthenticated, and one that kept or forwarded the
/// signed transition can answer with any verdict. Only a refusal before
/// anything was sent is [`BroadcastDelivery::NeverDelivered`].
///
/// A verdict ends the dispatches, with one exception
/// ([`is_address_nonce_ahead`]): a node that reads an input address's nonce
/// as ahead of its own state is behind the node the nonce was read from, so
/// the same signed bytes go to the next dispatch's node. The SDK's own
/// broadcast ends on every concrete refusal; these single dispatches go on
/// after this one, and they do not step off the answering node, so a later
/// dispatch can reach that node again and spend one of the budget's
/// dispatches on the same answer. The broadcast is maybe delivered either
/// way.
///
/// `settings` are the caller's request settings: every dispatch is sent with
/// them ([`single_dispatch_settings`]), and their retries, or the SDK's when
/// they name none, set the budget.
pub(crate) async fn broadcast_tracking_delivery(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
    settings: Option<PutSettings>,
) -> BroadcastDelivery {
    broadcast_tracking_delivery_checked(sdk, state_transition, settings, || {
        Ok::<(), std::convert::Infallible>(())
    })
    .await
    .unwrap_or_else(|stopped| match stopped.error {})
}

/// A broadcast that `check` stopped before a dispatch
/// ([`broadcast_tracking_delivery_checked`]).
#[derive(Debug)]
pub(crate) struct DispatchStopped<E> {
    /// What the check refused with.
    pub(crate) error: E,
    /// An earlier dispatch was sent, so the transition may have been delivered and may still
    /// execute. False when the check refused the very first dispatch: nothing was sent.
    pub(crate) may_have_been_delivered: bool,
}

/// [`broadcast_tracking_delivery`], running `check` immediately before every single dispatch,
/// the first one included. A refusal stops the dispatches: the transition is not sent again,
/// and the [`DispatchStopped`] says whether an earlier dispatch may have delivered it, which
/// the caller must not read as "never left the wallet".
pub(crate) async fn broadcast_tracking_delivery_checked<E>(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
    settings: Option<PutSettings>,
    check: impl FnMut() -> Result<(), E>,
) -> Result<BroadcastDelivery, DispatchStopped<E>> {
    use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;

    let dispatches = spend_broadcast_dispatches(sdk, settings.as_ref());
    let single_dispatch = single_dispatch_settings(settings);
    track_delivery_checked(state_transition, dispatches, check, || {
        state_transition.broadcast(sdk, Some(single_dispatch))
    })
    .await
}

/// [`broadcast_tracking_delivery`], with each dispatch sent to one node the
/// SDK's address list selects, through an SDK scoped to it
/// ([`dash_sdk::Sdk::scoped_to_address`]). The node is returned only when it
/// is known to hold the transition ([`dispatch_reached_node`]): it admitted
/// it, or answered that it already holds it. That node alone may be asked
/// about the transition afterwards (see the privacy note of
/// `Sdk::state_transition_outcome`). A dispatch that may have been delivered
/// without that answer (a transport failure, a timeout, a verdict) returns no
/// node. The shared SDK's address list is not changed. With no live address
/// to select, a dispatch goes through the shared SDK, which reports why, and
/// keeps no node.
pub(crate) async fn broadcast_tracking_endpoint(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
) -> (BroadcastDelivery, Option<dash_sdk::sdk::Address>) {
    use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;

    let single_dispatch = single_dispatch_settings(None);
    track_endpoint(sdk, state_transition, |address| async move {
        match address {
            // With no live address to select, the shared SDK reports why.
            None => state_transition.broadcast(sdk, Some(single_dispatch)).await,
            Some(address) => {
                let scoped = sdk.scoped_to_address(address);
                state_transition
                    .broadcast(&scoped, Some(single_dispatch))
                    .await
            }
        }
    })
    .await
}

/// The node selection and classification [`broadcast_tracking_endpoint`]
/// makes, over the outcomes `dispatch` returns: one call per single
/// dispatch, with the node it is sent to, or `None` when there is no live
/// address to select and the dispatch goes through the shared SDK, which
/// keeps no node.
pub(crate) async fn track_endpoint<F, Fut>(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
    dispatch: F,
) -> (BroadcastDelivery, Option<dash_sdk::sdk::Address>)
where
    F: Fn(Option<dash_sdk::sdk::Address>) -> Fut,
    Fut: std::future::Future<Output = Result<(), dash_sdk::Error>>,
{
    let reached: std::sync::Mutex<Option<dash_sdk::sdk::Address>> = std::sync::Mutex::new(None);
    let tried: std::sync::Mutex<Vec<dash_sdk::sdk::Address>> = std::sync::Mutex::new(Vec::new());
    let (reached_ref, tried_ref, dispatch_ref) = (&reached, &tried, &dispatch);
    let delivery = track_delivery(
        state_transition,
        spend_broadcast_dispatches(sdk, None),
        || async move {
            // A later dispatch goes to a node no earlier one went to, while
            // there is one: a node that failed is banned only in its scoped
            // copy, so the shared rotation could select it again.
            let address = {
                let mut tried = tried_ref.lock().unwrap_or_else(|e| e.into_inner());
                let address = if tried.is_empty() {
                    sdk.address_list().get_live_address()
                } else {
                    sdk.address_list()
                        .get_live_addresses()
                        .into_iter()
                        .find(|address| !tried.contains(address))
                        .or_else(|| sdk.address_list().get_live_address())
                };
                if let Some(address) = &address {
                    tried.push(address.clone());
                }
                address
            };
            let result = dispatch_ref(address.clone()).await;
            if let Some(address) = address {
                if dispatch_reached_node(&result) {
                    if let Ok(mut reached) = reached_ref.lock() {
                        *reached = Some(address);
                    }
                }
            }
            result
        },
    )
    .await;
    let endpoint = match delivery {
        BroadcastDelivery::NeverDelivered(_) => None,
        BroadcastDelivery::Admitted | BroadcastDelivery::MaybeDelivered(_) => {
            reached.into_inner().ok().flatten()
        }
    };
    (delivery, endpoint)
}

/// The classification [`broadcast_tracking_delivery`] makes of
/// `state_transition`'s broadcast, over the outcomes `dispatch` returns, one
/// call per single dispatch, at most `dispatches` of them.
pub(crate) async fn track_delivery<F, Fut>(
    state_transition: &dpp::state_transition::StateTransition,
    dispatches: usize,
    dispatch: F,
) -> BroadcastDelivery
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), dash_sdk::Error>>,
{
    track_delivery_checked(
        state_transition,
        dispatches,
        || Ok::<(), std::convert::Infallible>(()),
        dispatch,
    )
    .await
    .unwrap_or_else(|stopped| match stopped.error {})
}

/// [`track_delivery`], running `check` before every dispatch
/// ([`broadcast_tracking_delivery_checked`]).
async fn track_delivery_checked<E, C, F, Fut>(
    state_transition: &dpp::state_transition::StateTransition,
    dispatches: usize,
    mut check: C,
    mut dispatch: F,
) -> Result<BroadcastDelivery, DispatchStopped<E>>
where
    C: FnMut() -> Result<(), E>,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), dash_sdk::Error>>,
{
    use dash_sdk::dapi_client::DapiClientError;

    let mut maybe_delivered: Option<dash_sdk::Error> = None;
    for _ in 0..dispatches.max(1) {
        // Immediately before every dispatch, nothing awaited in between: the context the
        // transition was built in must still hold. Any earlier dispatch that got here was
        // sent and did not prove the transition left out of every mempool.
        if let Err(error) = check() {
            return Err(DispatchStopped {
                error,
                may_have_been_delivered: maybe_delivered.is_some(),
            });
        }
        let error = match dispatch().await {
            Ok(()) => return Ok(BroadcastDelivery::Admitted),
            Err(error) if node_holds_transition(&error) => return Ok(BroadcastDelivery::Admitted),
            Err(error) => error,
        };
        // Refused before anything was sent: no address, or the SDK's own
        // refusal of a kind the network does not serve yet.
        let never_sent = matches!(
            error,
            dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses)
                | dash_sdk::Error::ProtocolVersionNotActive { .. }
        ) || matches!(
            &error,
            dash_sdk::Error::NoAvailableAddressesToRetry(inner)
                if matches!(
                    **inner,
                    dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses)
                )
        );
        if never_sent {
            return Ok(match maybe_delivered {
                Some(_) => BroadcastDelivery::MaybeDelivered(error),
                None => BroadcastDelivery::NeverDelivered(error),
            });
        }
        // An endpoint's verdict ends the dispatches, and proves nothing. The
        // verdict of a node that is behind does not end them: the same bytes
        // go to the next dispatch's node.
        if carries_consensus_rejection(&error) && !is_address_nonce_ahead(state_transition, &error)
        {
            return Ok(BroadcastDelivery::MaybeDelivered(error));
        }
        maybe_delivered = Some(error);
    }
    Ok(match maybe_delivered {
        Some(error) => BroadcastDelivery::MaybeDelivered(error),
        // Unreachable: every pass sets it or returns.
        None => BroadcastDelivery::MaybeDelivered(dash_sdk::Error::Generic(
            "no broadcast dispatch was made".to_string(),
        )),
    })
}

/// Whether a single dispatch's `result` shows its node holds the transition:
/// it admitted it, or answered that it already holds it
/// ([`node_holds_transition`]). Only such a node may be asked about the
/// transition. Every other outcome, a failed connection or a timeout
/// included, does not show the node received it.
pub(crate) fn dispatch_reached_node(result: &Result<(), dash_sdk::Error>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => node_holds_transition(error),
    }
}

/// Whether `error` says a node already holds the transition
/// (`AlreadyExists`): bare, or under the SDK's unconfirmed-outcome envelope
/// (`StateTransitionResultUnconfirmed`), which the SDK puts a duplicate
/// answer under as it may follow a delivery, or under its retry envelope.
fn node_holds_transition(error: &dash_sdk::Error) -> bool {
    match error {
        dash_sdk::Error::AlreadyExists(_) => true,
        dash_sdk::Error::StateTransitionResultUnconfirmed(inner)
        | dash_sdk::Error::NoAvailableAddressesToRetry(inner) => node_holds_transition(inner),
        _ => false,
    }
}

/// Whether `error` is a node refusing `transition` because one of its input
/// addresses' nonces is ahead of what that node has: the answer of a node
/// that is behind the one the nonce was read from, which another node may
/// admit. A nonce the node already passed, one of an address the transition
/// does not spend from, or one other than the transition's, is not.
fn is_address_nonce_ahead(
    transition: &dpp::state_transition::StateTransition,
    error: &dash_sdk::Error,
) -> bool {
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;

    let dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(consensus)) = error else {
        return false;
    };
    matches!(consensus.as_ref(),
        ConsensusError::StateError(StateError::AddressInvalidNonceError(nonce_error))
            if nonce_error.provided_nonce() > nonce_error.expected_nonce()
                && transition.inputs().and_then(|inputs| inputs.get(nonce_error.address()))
                    .is_some_and(|(nonce, _)| *nonce == nonce_error.provided_nonce())
    )
}

/// Network SDKs for the tests of the flows that broadcast through
/// [`broadcast_tracking_delivery`].
#[cfg(test)]
pub(crate) mod test_sdks {
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::prelude::CoreBlockHeight;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::ContextProvider;
    use dash_sdk::sdk::AddressList;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;
    use std::str::FromStr;
    use std::sync::Arc;

    /// A context provider that knows no contract and no quorum key: the
    /// tests' requests fail before a proof is verified.
    struct NoKeys;

    impl ContextProvider for NoKeys {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Generic("no quorum keys".to_string()))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    fn sdk(addresses: AddressList) -> dash_sdk::Sdk {
        builder(addresses)
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a network SDK")
    }

    fn builder(addresses: AddressList) -> dash_sdk::SdkBuilder {
        dash_sdk::SdkBuilder::new(addresses)
            .with_network(Network::Testnet)
            .with_context_provider(NoKeys)
    }

    /// A network SDK with no address to send to: every dispatch is refused
    /// before anything is sent.
    pub(crate) fn sdk_without_addresses() -> dash_sdk::Sdk {
        sdk(AddressList::new())
    }

    /// A network SDK with `nodes` addresses, never connected to: for tests
    /// that replace the dispatch.
    pub(crate) fn sdk_with_nodes(nodes: usize) -> dash_sdk::Sdk {
        sdk((0..nodes)
            .map(|n| {
                dash_sdk::sdk::Address::from_str(&format!("http://127.0.0.1:{}", 20_001 + n))
                    .expect("an address")
            })
            .collect::<AddressList>())
    }

    /// A loopback port that refuses every connection for as long as this is
    /// held: bound, so nothing else can take it, and never listened on.
    pub(crate) struct RefusingPort {
        _bound: tokio::net::TcpSocket,
    }

    /// A network SDK whose only node refuses the connection, and the port
    /// that does so while it is held: every dispatch fails in transport, the
    /// way an offline attempt does.
    pub(crate) fn sdk_refusing_connections() -> (dash_sdk::Sdk, RefusingPort) {
        let (addresses, port) = refusing_port();
        (sdk(addresses), port)
    }

    /// [`sdk_refusing_connections`], unpinned and still at its starting protocol version, as an
    /// SDK is before its first proved read: a query for the network's version fails in
    /// transport, so no verified answer can show it.
    pub(crate) fn cold_sdk_refusing_connections() -> (dash_sdk::Sdk, RefusingPort) {
        let (addresses, port) = refusing_port();
        (builder(addresses).build().expect("a network SDK"), port)
    }

    /// The address of a loopback port that refuses every connection, and the port.
    fn refusing_port() -> (AddressList, RefusingPort) {
        let bound = tokio::net::TcpSocket::new_v4().expect("a socket");
        bound
            .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
            .expect("a loopback port");
        let address = bound.local_addr().expect("its address");
        (
            AddressList::from_str(&format!("http://{address}")).expect("an address"),
            RefusingPort { _bound: bound },
        )
    }
}

#[cfg(test)]
mod tests;
