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
mod tests {
    use super::*;
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::{Code, Status};
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use dpp::state_transition::StateTransition;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::time::Duration;

    /// Another error of the same shape as `error`, which is not `Clone`.
    fn copy(error: &dash_sdk::Error) -> dash_sdk::Error {
        match error {
            dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                status,
            ))) => grpc(status.code()),
            dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses) => {
                dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses)
            }
            dash_sdk::Error::NoAvailableAddressesToRetry(inner) => {
                dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(copy(inner)))
            }
            dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(_)) => rejection(),
            dash_sdk::Error::ProtocolVersionNotActive {
                method,
                required,
                feature,
                network,
                pinned,
                ..
            } => dash_sdk::Error::ProtocolVersionNotActive {
                method,
                required: *required,
                feature: *feature,
                network: *network,
                pinned: *pinned,
                cause: None,
            },
            other => dash_sdk::Error::Generic(other.to_string()),
        }
    }

    fn grpc(code: Code) -> dash_sdk::Error {
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
            Status::new(code, "test"),
        )))
    }

    /// A consensus rejection, as DAPI attaches one to a refused broadcast.
    fn rejection() -> dash_sdk::Error {
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::basic::UnsupportedFeatureError;
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            dpp::consensus::ConsensusError::BasicError(BasicError::UnsupportedFeatureError(
                UnsupportedFeatureError::new("test".to_string(), 1),
            )),
        )))
    }

    /// What [`track_delivery`] makes of dispatches whose outcome `outcome`
    /// gives by dispatch number, from 0, and how many dispatches it made:
    /// of a transition with no address input, which no node can be behind on.
    async fn tracked(
        outcome: impl Fn(usize) -> Result<(), dash_sdk::Error>,
    ) -> (BroadcastDelivery, usize) {
        tracked_for(&withdrawal(), outcome).await
    }

    /// [`tracked`], of `transition`.
    async fn tracked_for(
        transition: &StateTransition,
        outcome: impl Fn(usize) -> Result<(), dash_sdk::Error>,
    ) -> (BroadcastDelivery, usize) {
        let dispatched = Mutex::new(0usize);
        let delivery = track_delivery(transition, BUDGET, || {
            let mut count = dispatched.lock().expect("count");
            let result = outcome(*count);
            *count += 1;
            std::future::ready(result)
        })
        .await;
        let dispatched = *dispatched.lock().expect("count");
        (delivery, dispatched)
    }

    /// An identity credit withdrawal, which is broadcast in every build and
    /// spends from no Platform address.
    fn withdrawal() -> StateTransition {
        IdentityCreditWithdrawalTransitionV1 {
            amount: 1_000_000,
            nonce: 1,
            ..Default::default()
        }
        .into()
    }

    /// The Platform address [`address_spend`] spends from, and the nonce it
    /// signed.
    const SPENT_FROM: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
    const SIGNED_NONCE: u32 = 5;

    /// A transition that spends from a Platform address, as a shield does.
    fn address_spend() -> StateTransition {
        AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(SPENT_FROM, (SIGNED_NONCE, 2_000_000))]),
            ..Default::default()
        }
        .into()
    }

    /// A node's verdict that `SPENT_FROM` was spent with `SIGNED_NONCE` where
    /// the node expects `expected`.
    fn nonce_verdict(expected: u32) -> dash_sdk::Error {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            dpp::consensus::ConsensusError::StateError(StateError::AddressInvalidNonceError(
                AddressInvalidNonceError::new(SPENT_FROM, SIGNED_NONCE, expected),
            )),
        )))
    }

    /// The dispatch budget the tests run with.
    const BUDGET: usize = 6;

    /// An endpoint that kept or forwarded the transition can answer the
    /// first dispatch with a consensus verdict, as serialized metadata the
    /// SDK decodes with no proof behind it: the broadcast stays maybe
    /// delivered, so its payment stays unconfirmed with its notes, journal
    /// record and contact hold, and the dispatches end there.
    #[tokio::test]
    async fn should_keep_a_broadcast_an_endpoint_refused_maybe_delivered() {
        use dash_sdk::dapi_grpc::tonic::metadata::{MetadataMap, MetadataValue};
        use dpp::serialization::PlatformSerializableWithPlatformVersion;
        use dpp::version::PlatformVersion;

        let verdict = || {
            let bytes = dpp::consensus::ConsensusError::BasicError(
                dpp::consensus::basic::BasicError::UnsupportedFeatureError(
                    dpp::consensus::basic::UnsupportedFeatureError::new("test".to_string(), 1),
                ),
            )
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("serialized");
            let mut metadata = MetadataMap::new();
            metadata.insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(&bytes),
            );
            dash_sdk::Error::from(DapiClientError::Transport(TransportError::Grpc(
                Status::with_metadata(Code::InvalidArgument, "rejected", metadata),
            )))
        };
        assert!(carries_consensus_rejection(&verdict()), "{:?}", verdict());
        let (delivery, dispatched) = tracked(|_| Err(verdict())).await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "{delivery:?}"
        );
        assert_eq!(dispatched, 1);
    }

    /// The tracker keeps the SDK's configured budget: a client configured
    /// with no retries dispatches once, one with three retries four times.
    #[tokio::test]
    async fn should_keep_the_sdk_s_configured_retry_budget() {
        use dash_sdk::dapi_client::RequestSettings;

        let no_retries = dash_sdk::SdkBuilder::new_mock()
            .with_settings(RequestSettings {
                retries: Some(0),
                ..RequestSettings::default()
            })
            .build()
            .expect("an SDK");
        assert_eq!(spend_broadcast_dispatches(&no_retries, None), 1);
        let three_retries = dash_sdk::SdkBuilder::new_mock()
            .with_settings(RequestSettings {
                retries: Some(3),
                ..RequestSettings::default()
            })
            .build()
            .expect("an SDK");
        assert_eq!(spend_broadcast_dispatches(&three_retries, None), 4);

        let dispatched = Mutex::new(0usize);
        let delivery = track_delivery(
            &withdrawal(),
            spend_broadcast_dispatches(&no_retries, None),
            || {
                *dispatched.lock().expect("count") += 1;
                std::future::ready(Err(grpc(Code::Unavailable)))
            },
        )
        .await;
        assert!(matches!(delivery, BroadcastDelivery::MaybeDelivered(_)));
        assert_eq!(*dispatched.lock().expect("count"), 1);
    }

    /// The caller's settings reach every dispatch: its request fields and fee
    /// increase are kept, only the per-dispatch retries are forced to none,
    /// and its retries set the budget over the SDK's.
    #[test]
    fn should_send_each_dispatch_with_the_callers_settings() {
        use dash_sdk::dapi_client::RequestSettings;

        let caller = PutSettings {
            request_settings: RequestSettings {
                connect_timeout: Some(Duration::from_secs(3)),
                timeout: Some(Duration::from_secs(7)),
                retries: Some(2),
                ban_failed_address: Some(false),
                ..RequestSettings::default()
            },
            user_fee_increase: Some(5),
            wait_timeout: Some(Duration::from_secs(11)),
            ..PutSettings::default()
        };

        let single = single_dispatch_settings(Some(caller));
        let request = single.request_settings;
        assert_eq!(
            (
                request.connect_timeout,
                request.timeout,
                request.retries,
                request.ban_failed_address
            ),
            (
                Some(Duration::from_secs(3)),
                Some(Duration::from_secs(7)),
                Some(0),
                Some(false)
            )
        );
        assert_eq!(single.user_fee_increase, Some(5));
        assert_eq!(single.wait_timeout, Some(Duration::from_secs(11)));
        assert_eq!(
            single_dispatch_settings(None).request_settings.retries,
            Some(0)
        );

        let three_retries = dash_sdk::SdkBuilder::new_mock()
            .with_settings(RequestSettings {
                retries: Some(3),
                ..RequestSettings::default()
            })
            .build()
            .expect("an SDK");
        assert_eq!(spend_broadcast_dispatches(&three_retries, Some(&caller)), 3);
        let no_retries_named = PutSettings::default();
        assert_eq!(
            spend_broadcast_dispatches(&three_retries, Some(&no_retries_named)),
            4
        );
    }

    /// An attempt admitted with its response lost, then retries refused for
    /// any reason, leaves the broadcast maybe delivered: the last error
    /// alone cannot show the transition never left.
    #[tokio::test]
    async fn should_keep_an_earlier_ambiguous_dispatch_over_later_refusals() {
        for lost in [Code::Unavailable, Code::DeadlineExceeded] {
            for refusal in [
                grpc(Code::ResourceExhausted),
                grpc(Code::Unimplemented),
                grpc(Code::InvalidArgument),
                rejection(),
            ] {
                let refusal = &refusal;
                let (delivery, _) = tracked(|dispatch| match dispatch {
                    0 => Err(grpc(lost)),
                    _ => Err(copy(refusal)),
                })
                .await;
                assert!(
                    matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
                    "{lost:?} then a refusal: {delivery:?}"
                );
            }
        }
    }

    /// Every transport-level failure may have delivered the transition,
    /// whatever its code, so a broadcast that only ever fails so is maybe
    /// delivered after the whole budget.
    #[tokio::test]
    async fn should_treat_every_transport_failure_as_maybe_delivered() {
        for code in [
            Code::Unavailable,
            Code::ResourceExhausted,
            Code::Unimplemented,
            Code::InvalidArgument,
            Code::Internal,
        ] {
            let (delivery, dispatched) = tracked(|_| Err(grpc(code))).await;
            assert!(
                matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
                "{code:?}: {delivery:?}"
            );
            assert_eq!(dispatched, BUDGET, "{code:?}");
        }
    }

    /// Only a refusal before anything was sent, nowhere to send the
    /// transition or the SDK refusing it, with no dispatch sent before,
    /// shows it never left.
    #[tokio::test]
    async fn should_count_a_broadcast_never_delivered_only_without_an_earlier_ambiguity() {
        for first in [
            dash_sdk::Error::ProtocolVersionNotActive {
                method: "broadcast_state_transition",
                required: 15,
                feature: None,
                network: 14,
                pinned: false,
                cause: None,
            },
            dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses),
            dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses),
            )),
        ] {
            let first = &first;
            let (delivery, dispatched) = tracked(|_| Err(copy(first))).await;
            assert!(
                matches!(delivery, BroadcastDelivery::NeverDelivered(_)),
                "{delivery:?}"
            );
            assert_eq!(dispatched, 1);
        }
    }

    /// The broadcast of a signed transition through a network SDK: with no
    /// address to send it to it never left, and a node that refuses the
    /// connection leaves it maybe delivered, as a transport failure cannot
    /// show nothing was sent. Here an identity credit withdrawal, which is
    /// broadcast in every build.
    #[tokio::test]
    async fn should_track_the_delivery_of_a_broadcast_through_a_network_sdk() {
        let transition = withdrawal();

        let delivery =
            broadcast_tracking_delivery(&test_sdks::sdk_without_addresses(), &transition, None)
                .await;
        assert!(
            matches!(delivery, BroadcastDelivery::NeverDelivered(_)),
            "{delivery:?}"
        );
        let (refusing, _port) = test_sdks::sdk_refusing_connections();
        let delivery = broadcast_tracking_delivery(&refusing, &transition, None).await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "{delivery:?}"
        );
    }

    /// A broadcast that tracks its node returns a node only when one is known
    /// to hold the transition: never for a broadcast never delivered, nor for
    /// a dispatch whose connection failed. The shared SDK's list stays as it
    /// was.
    #[tokio::test]
    async fn should_return_no_node_unless_a_dispatch_shows_it_holds_the_transition() {
        let transition = withdrawal();

        let (delivery, endpoint) =
            broadcast_tracking_endpoint(&test_sdks::sdk_without_addresses(), &transition).await;
        assert!(
            matches!(delivery, BroadcastDelivery::NeverDelivered(_)),
            "{delivery:?}"
        );
        assert!(endpoint.is_none());

        let (refusing, _port) = test_sdks::sdk_refusing_connections();
        let node = refusing.address_list().get_live_addresses();
        let (delivery, endpoint) = broadcast_tracking_endpoint(&refusing, &transition).await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "{delivery:?}"
        );
        assert!(endpoint.is_none(), "a failed connection delivered nothing");
        assert_eq!(
            refusing.address_list().get_live_addresses(),
            node,
            "the shared list neither loses nor bans the node"
        );
    }

    /// The nodes [`track_endpoint`] sends `transition`'s dispatches to, in
    /// order, the outcome `outcome` gives each by dispatch number, from 0,
    /// and what it returns, over an SDK with `nodes` addresses.
    async fn tracked_endpoint(
        nodes: usize,
        outcome: impl Fn(usize) -> Result<(), dash_sdk::Error>,
    ) -> (
        BroadcastDelivery,
        Option<dash_sdk::sdk::Address>,
        Vec<Option<dash_sdk::sdk::Address>>,
    ) {
        let sdk = test_sdks::sdk_with_nodes(nodes);
        let sent = Mutex::new(Vec::new());
        let (delivery, endpoint) = track_endpoint(&sdk, &withdrawal(), |address| {
            let mut sent = sent.lock().expect("sent");
            let result = outcome(sent.len());
            sent.push(address);
            std::future::ready(result)
        })
        .await;
        (delivery, endpoint, sent.into_inner().expect("sent"))
    }

    /// A node that admits the first dispatch is the node returned: the
    /// success path every identity create from the shielded pool reads its
    /// outcome through.
    #[tokio::test]
    async fn should_return_the_node_that_admitted_the_transition() {
        let (delivery, endpoint, sent) = tracked_endpoint(2, |_| Ok(())).await;
        assert!(
            matches!(delivery, BroadcastDelivery::Admitted),
            "{delivery:?}"
        );
        assert_eq!(sent.len(), 1);
        assert!(sent[0].is_some(), "the dispatch went to a selected node");
        assert_eq!(endpoint, sent[0]);
    }

    /// A dispatch that may have been delivered without an answer keeps no
    /// node; the next goes to a node not tried yet, and the node that admits
    /// it, or answers that it already holds it, is the node returned.
    #[tokio::test]
    async fn should_return_the_later_node_that_admitted_after_an_ambiguous_dispatch() {
        let admissions = [
            || Ok(()),
            || {
                Err(dash_sdk::Error::AlreadyExists(
                    "state transition already in mempool".to_string(),
                ))
            },
        ];
        for admission in admissions {
            let (delivery, endpoint, sent) = tracked_endpoint(2, |dispatch| match dispatch {
                0 => Err(grpc(Code::Unavailable)),
                _ => admission(),
            })
            .await;
            assert!(
                matches!(delivery, BroadcastDelivery::Admitted),
                "{delivery:?}"
            );
            assert_eq!(sent.len(), 2);
            let (first, second) = (sent[0].clone(), sent[1].clone());
            assert!(first.is_some() && second.is_some());
            assert_ne!(first, second, "the second dispatch went to another node");
            assert_eq!(endpoint, second, "the node that admitted it, not the first");
        }
    }

    /// A later dispatch goes to a node no earlier one went to, while there is
    /// one, wherever the shared rotation stands: other requests move it
    /// between the dispatches, here back to the node of the first.
    #[tokio::test]
    async fn should_send_a_later_dispatch_to_a_node_not_tried_wherever_the_rotation_stands() {
        const NODES: usize = 2;
        let sdk = test_sdks::sdk_with_nodes(NODES);
        let sent = Mutex::new(Vec::new());
        let (delivery, endpoint) = track_endpoint(&sdk, &withdrawal(), |address| {
            for _ in 1..NODES {
                sdk.address_list().get_live_address();
            }
            sent.lock().expect("sent").push(address);
            std::future::ready(Err(grpc(Code::Unavailable)))
        })
        .await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "{delivery:?}"
        );
        assert!(endpoint.is_none());
        let sent = sent.into_inner().expect("sent");
        assert!(sent[0].is_some() && sent[1].is_some());
        assert_ne!(
            sent[0], sent[1],
            "the second dispatch repeated a tried node"
        );
    }

    /// With no live address, the dispatch goes through the shared SDK and
    /// keeps no node, even when it is admitted.
    #[tokio::test]
    async fn should_keep_no_node_from_a_dispatch_through_the_shared_sdk() {
        let (delivery, endpoint, sent) = tracked_endpoint(0, |_| Ok(())).await;
        assert!(
            matches!(delivery, BroadcastDelivery::Admitted),
            "{delivery:?}"
        );
        assert_eq!(sent, vec![None]);
        assert!(endpoint.is_none());
    }

    /// Only an admission or a node's answer that it already holds the
    /// transition shows the node received it.
    #[test]
    fn should_read_only_an_admission_or_a_duplicate_as_the_node_holding_the_transition() {
        use dash_sdk::dapi_client::DapiClientError;

        assert!(dispatch_reached_node(&Ok(())));
        assert!(dispatch_reached_node(&Err(dash_sdk::Error::AlreadyExists(
            "held".to_string()
        ))));
        assert!(dispatch_reached_node(&Err(
            dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::AlreadyExists("held".to_string())
            ))
        )));
        for not_received in [
            dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses),
            dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(1), "wait".to_string()),
            dash_sdk::Error::Generic("connection refused".to_string()),
        ] {
            assert!(
                !dispatch_reached_node(&Err(not_received)),
                "a dispatch that does not show the node holds it keeps no node"
            );
        }
    }

    /// A node that reads an input address's nonce as ahead of its own state
    /// is behind the node the nonce was read from: the same signed
    /// transition goes to the next dispatch's node, as the SDK's own
    /// broadcast sends it, and a node that admits it ends the dispatches.
    #[tokio::test]
    async fn should_send_a_transition_a_node_is_behind_on_to_another_node() {
        let behind = SIGNED_NONCE - 1;
        let (delivery, dispatched) = tracked_for(&address_spend(), |dispatch| match dispatch {
            0 | 1 => Err(nonce_verdict(behind)),
            _ => Ok(()),
        })
        .await;
        assert!(
            matches!(delivery, BroadcastDelivery::Admitted),
            "{delivery:?}"
        );
        assert_eq!(dispatched, 3);

        // Every node behind: the budget ends the dispatches, and the
        // transition stays maybe delivered, as every node that answered holds
        // its bytes.
        let (delivery, dispatched) =
            tracked_for(&address_spend(), |_| Err(nonce_verdict(behind))).await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "{delivery:?}"
        );
        assert_eq!(dispatched, BUDGET);
    }

    /// Every other verdict ends the dispatches: a nonce the node has already
    /// passed, a nonce of an address the transition does not spend from, and
    /// the same verdict on a transition that spends from no address.
    #[tokio::test]
    async fn should_end_the_dispatches_on_a_verdict_no_other_node_changes() {
        let (delivery, dispatched) =
            tracked_for(&address_spend(), |_| Err(nonce_verdict(SIGNED_NONCE + 1))).await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "a nonce the node has passed: {delivery:?}"
        );
        assert_eq!(dispatched, 1);

        let another_address = || {
            dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
                dpp::consensus::ConsensusError::StateError(StateError::AddressInvalidNonceError(
                    AddressInvalidNonceError::new(
                        PlatformAddress::P2pkh([8; 20]),
                        SIGNED_NONCE,
                        SIGNED_NONCE - 1,
                    ),
                )),
            )))
        };
        let (delivery, dispatched) =
            tracked_for(&address_spend(), |_| Err(another_address())).await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "another address: {delivery:?}"
        );
        assert_eq!(dispatched, 1);

        let (delivery, dispatched) = tracked(|_| Err(nonce_verdict(SIGNED_NONCE - 1))).await;
        assert!(
            matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
            "no address input: {delivery:?}"
        );
        assert_eq!(dispatched, 1);
    }

    /// The SDK puts a dispatch that may have been delivered under its
    /// unconfirmed-outcome envelope (`StateTransitionResultUnconfirmed`): it
    /// is maybe delivered whatever it wraps, never a refusal before anything
    /// was sent, and does not end the dispatches as a verdict would; a node
    /// that holds the transition under it is admitted.
    #[tokio::test]
    async fn should_read_the_sdk_s_unconfirmed_outcome_as_maybe_delivered() {
        let unconfirmed = |inner: dash_sdk::Error| {
            dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(inner))
        };
        for inner in [
            grpc(Code::Unavailable),
            dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses),
            rejection(),
        ] {
            let inner = &inner;
            let (delivery, dispatched) = tracked(|_| Err(unconfirmed(copy(inner)))).await;
            assert!(
                matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
                "{inner:?}: {delivery:?}"
            );
            assert_eq!(dispatched, BUDGET, "{inner:?}");
        }
        let (delivery, dispatched) = tracked(|_| {
            Err(unconfirmed(dash_sdk::Error::AlreadyExists(
                "state transition already in mempool".to_string(),
            )))
        })
        .await;
        assert!(
            matches!(delivery, BroadcastDelivery::Admitted),
            "{delivery:?}"
        );
        assert_eq!(dispatched, 1);
        #[cfg(feature = "shielded")]
        {
            assert!(!broadcast_was_refused(&unconfirmed(rejection())));
            assert!(!broadcast_was_refused(&unconfirmed(grpc(
                Code::InvalidArgument
            ))));
        }
    }

    /// A dispatch a node admitted, or already holds, is admitted, after any
    /// number of failed ones.
    #[tokio::test]
    async fn should_count_an_admitted_or_known_dispatch_as_admitted() {
        let (delivery, _) = tracked(|dispatch| match dispatch {
            0 => Err(grpc(Code::Unavailable)),
            _ => Ok(()),
        })
        .await;
        assert!(
            matches!(delivery, BroadcastDelivery::Admitted),
            "{delivery:?}"
        );
        let (delivery, _) = tracked(|dispatch| match dispatch {
            0 => Err(grpc(Code::DeadlineExceeded)),
            _ => Err(dash_sdk::Error::AlreadyExists("in the mempool".to_string())),
        })
        .await;
        assert!(
            matches!(delivery, BroadcastDelivery::Admitted),
            "{delivery:?}"
        );
    }

    /// What [`track_delivery_checked`] makes of dispatches that fail as `lost` says, when
    /// `check` refuses once `moved` is set (which the first dispatch does), and how many
    /// dispatches it made.
    async fn tracked_with_moving_check(
        lost: dash_sdk::Error,
        moves_at_dispatch: usize,
    ) -> (Result<BroadcastDelivery, DispatchStopped<String>>, usize) {
        let dispatched = Mutex::new(0usize);
        let lost = &lost;
        let delivery = track_delivery_checked(
            &withdrawal(),
            BUDGET,
            || {
                if *dispatched.lock().expect("count") > moves_at_dispatch {
                    Err("the context moved".to_string())
                } else {
                    Ok(())
                }
            },
            || {
                *dispatched.lock().expect("count") += 1;
                std::future::ready(Err(copy(lost)))
            },
        )
        .await;
        let dispatched = *dispatched.lock().expect("count");
        (delivery, dispatched)
    }

    /// The check runs before every dispatch: one that moves after a failed first dispatch stops
    /// the second, which is not sent, and the stop says the first may have been delivered.
    #[tokio::test]
    async fn should_not_send_a_later_dispatch_the_check_stops_and_keep_the_earlier_one_maybe_delivered(
    ) {
        for lost in [grpc(Code::Unavailable), grpc(Code::DeadlineExceeded)] {
            let (delivery, dispatched) = tracked_with_moving_check(lost, 0).await;
            assert_eq!(dispatched, 1, "the second dispatch is not sent");
            let Err(stopped) = delivery else {
                panic!("the check stops the broadcast: {delivery:?}");
            };
            assert_eq!(stopped.error, "the context moved");
            assert!(stopped.may_have_been_delivered);
        }
    }

    /// A check that refuses before the first dispatch sends nothing, and the stop says nothing
    /// could have been delivered.
    #[tokio::test]
    async fn should_not_send_anything_when_the_check_refuses_the_first_dispatch() {
        let (delivery, dispatched) =
            tracked_with_moving_check(grpc(Code::Unavailable), usize::MAX).await;
        assert!(delivery.is_ok());
        assert!(dispatched > 1, "a check that holds changes nothing");

        let dispatched = Mutex::new(0usize);
        let delivery = track_delivery_checked(
            &withdrawal(),
            BUDGET,
            || Err::<(), _>("moved"),
            || {
                *dispatched.lock().expect("count") += 1;
                std::future::ready(Err(grpc(Code::Unavailable)))
            },
        )
        .await;
        let Err(stopped) = delivery else {
            panic!("the check stops the broadcast: {delivery:?}");
        };
        assert!(!stopped.may_have_been_delivered);
        assert_eq!(*dispatched.lock().expect("count"), 0);
    }
}
