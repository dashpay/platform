//! Classifying the outcome of a state-transition broadcast / result wait.

use dash_sdk::dapi_client::TenderdashErrorCode;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::consensus::ConsensusError;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

pub(crate) fn carries_consensus_rejection(err: &dash_sdk::Error) -> bool {
    err.is_definite_consensus_refusal()
}

/// The consensus error a result wait's refusal carries, as the node reported it: settled as
/// Platform's, or inside the `StateTransitionResultUnconfirmed` the SDK wraps a refusal in when
/// nothing proves it or when the kind's own flow settles it (a wait after a separate broadcast
/// settles a refusal as a combined broadcast and wait does). Unproved either way: it never shows
/// that the transition did not execute.
pub(crate) fn wait_refusal_cause(err: &dash_sdk::Error) -> Option<&ConsensusError> {
    match err {
        dash_sdk::Error::StateTransitionBroadcastError(refusal) => refusal.cause.as_ref(),
        dash_sdk::Error::StateTransitionResultUnconfirmed(inner)
        | dash_sdk::Error::NoAvailableAddressesToRetry(inner) => wait_refusal_cause(inner),
        _ => None,
    }
}

/// A final consensus or server refusal, failed connection or lack of addresses can explain a
/// failed call, not establish non-delivery. Responses are unauthenticated; a reset can follow
/// delivery and the client retains only the last attempt. Timeouts, cancellation and ambiguous
/// server failures are not verdicts.
///
/// Never use this classification to release inputs or sign a replacement. Only the identity
/// shield uses it, with a durable guard on the exact signed transition. New-transition retries
/// require [`broadcast_tracking_delivery`].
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
    /// No dispatch proved the transition was left out of every mempool: a dispatch reached an
    /// endpoint, which may have kept or forwarded it, whatever it answered (a consensus verdict
    /// included, which no proof or quorum signature backs), or failed in a way that allows
    /// delivery. It may execute, so the caller waits for its result, and an unconfirmed outcome
    /// keeps what the transition spends held (a shielded spend's notes stay reserved).
    MaybeDelivered(dash_sdk::Error),
    /// The transition never left the wallet: it was refused before its first dispatch was sent,
    /// there being no address to send it to or the SDK refusing it, with no dispatch sent before.
    /// Nothing holds its bytes but the wallet, so it can never execute.
    NeverDelivered(dash_sdk::Error),
}

/// A finished broadcast ([`broadcast_tracking_delivery_checked`]).
#[derive(Debug)]
pub(crate) struct TrackedBroadcast {
    pub(crate) delivery: BroadcastDelivery,
    /// The decoded consensus refusal that ended the broadcast, when no earlier dispatch may have
    /// been delivered.
    ///
    /// No other node was given the transition, so there is no result to wait for unless the node
    /// that refused it passed it on all the same. The refusal is that node's word and not a
    /// proof: `delivery` stays [`BroadcastDelivery::MaybeDelivered`], and what the transition
    /// spends stays held.
    ///
    /// `None` after an earlier dispatch that may have been delivered: the later refusal can be
    /// its effect (the nullifiers it spent, the address nonce it used), so the result is still
    /// to be waited for and the refusal must not be shown as the reason.
    pub(crate) refusal: Option<Box<ConsensusError>>,
}

impl From<BroadcastDelivery> for TrackedBroadcast {
    fn from(delivery: BroadcastDelivery) -> Self {
        Self {
            delivery,
            refusal: None,
        }
    }
}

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

pub(crate) fn single_dispatch_settings(settings: Option<PutSettings>) -> PutSettings {
    let mut single = settings.unwrap_or_default();
    single.request_settings.retries = Some(0);
    single
}

pub(crate) async fn broadcast_tracking_delivery(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
    settings: Option<PutSettings>,
) -> BroadcastDelivery {
    broadcast_tracking_delivery_checked(sdk, state_transition, settings, || {
        Ok::<(), std::convert::Infallible>(())
    })
    .await
    .map_or_else(
        |stopped| match stopped.error {},
        |broadcast| broadcast.delivery,
    )
}

/// A broadcast that `check` stopped before a dispatch
/// ([`broadcast_tracking_delivery_checked`]).
#[derive(Debug)]
pub(crate) struct DispatchStopped<E> {
    pub(crate) error: E,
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
) -> Result<TrackedBroadcast, DispatchStopped<E>> {
    let dispatches = spend_broadcast_dispatches(sdk, settings.as_ref());
    let single_dispatch = single_dispatch_settings(settings);
    track_delivery_checked(state_transition, dispatches, check, || {
        state_transition.broadcast(sdk, Some(single_dispatch))
    })
    .await
}

/// Dispatch a stored pair verbatim. Only the decoded inputs are needed for
/// the address nonce check, never to reconstruct the outgoing bytes.
pub(crate) async fn broadcast_stored_checked<E>(
    sdk: &dash_sdk::Sdk,
    transition: &StateTransition,
    raw: &RawStateTransition,
    settings: Option<PutSettings>,
    check: impl FnMut() -> Result<(), E>,
    platform_version: &PlatformVersion,
) -> Result<BroadcastDelivery, DispatchStopped<E>> {
    broadcast_stored_tracked(sdk, transition, raw, settings, check, platform_version)
        .await
        .map(|broadcast| broadcast.delivery)
}

/// [`broadcast_stored_checked`], with the refusal that ended the dispatches when it is their
/// reason ([`TrackedBroadcast::refusal`]).
pub(crate) async fn broadcast_stored_tracked<E>(
    sdk: &dash_sdk::Sdk,
    transition: &StateTransition,
    raw: &RawStateTransition,
    settings: Option<PutSettings>,
    check: impl FnMut() -> Result<(), E>,
    platform_version: &PlatformVersion,
) -> Result<TrackedBroadcast, DispatchStopped<E>> {
    let dispatches = spend_broadcast_dispatches(sdk, settings.as_ref());
    let single_dispatch = single_dispatch_settings(settings);
    track_delivery_checked(transition, dispatches, check, || {
        sdk.broadcast_raw_in_version(raw, Some(single_dispatch), platform_version)
    })
    .await
}

/// Track the admitting node while checking the creation fee schedule before each attempt.
#[cfg(any(test, feature = "shielded"))]
pub(crate) async fn broadcast_tracking_endpoint<E>(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
    check: impl FnMut() -> Result<(), E>,
) -> Result<(TrackedBroadcast, Option<dash_sdk::sdk::Address>), DispatchStopped<E>> {
    let single_dispatch = single_dispatch_settings(None);
    track_endpoint(sdk, state_transition, check, |address| async move {
        match address {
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

#[cfg(any(test, feature = "shielded"))]
pub(crate) async fn track_endpoint<E, F, Fut>(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
    check: impl FnMut() -> Result<(), E>,
    dispatch: F,
) -> Result<(TrackedBroadcast, Option<dash_sdk::sdk::Address>), DispatchStopped<E>>
where
    F: Fn(Option<dash_sdk::sdk::Address>) -> Fut,
    Fut: std::future::Future<Output = Result<(), dash_sdk::Error>>,
{
    let reached: std::sync::Mutex<Option<dash_sdk::sdk::Address>> = std::sync::Mutex::new(None);
    let tried: std::sync::Mutex<Vec<dash_sdk::sdk::Address>> = std::sync::Mutex::new(Vec::new());
    let (reached_ref, tried_ref, dispatch_ref) = (&reached, &tried, &dispatch);
    let broadcast = track_delivery_checked(
        state_transition,
        spend_broadcast_dispatches(sdk, None),
        check,
        || async move {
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
    .await?;
    let endpoint = match broadcast.delivery {
        BroadcastDelivery::NeverDelivered(_) => None,
        BroadcastDelivery::Admitted | BroadcastDelivery::MaybeDelivered(_) => {
            reached.into_inner().ok().flatten()
        }
    };
    Ok((broadcast, endpoint))
}

#[cfg(test)]
pub(crate) async fn track_delivery<F, Fut>(
    state_transition: &dpp::state_transition::StateTransition,
    dispatches: usize,
    dispatch: F,
) -> BroadcastDelivery
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), dash_sdk::Error>>,
{
    track_broadcast(state_transition, dispatches, dispatch)
        .await
        .delivery
}

/// [`track_delivery`], with the refusal that is the reason ([`TrackedBroadcast::refusal`]).
#[cfg(test)]
pub(crate) async fn track_broadcast<F, Fut>(
    state_transition: &dpp::state_transition::StateTransition,
    dispatches: usize,
    dispatch: F,
) -> TrackedBroadcast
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

async fn track_delivery_checked<E, C, F, Fut>(
    state_transition: &dpp::state_transition::StateTransition,
    dispatches: usize,
    mut check: C,
    mut dispatch: F,
) -> Result<TrackedBroadcast, DispatchStopped<E>>
where
    C: FnMut() -> Result<(), E>,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), dash_sdk::Error>>,
{
    use dash_sdk::dapi_client::DapiClientError;

    let mut maybe_delivered: Option<dash_sdk::Error> = None;
    for _ in 0..dispatches.max(1) {
        if let Err(error) = check() {
            return Err(DispatchStopped {
                error,
                may_have_been_delivered: maybe_delivered.is_some(),
            });
        }
        let error = match dispatch().await {
            Ok(()) => return Ok(BroadcastDelivery::Admitted.into()),
            Err(error) if node_holds_transition(&error) => {
                return Ok(BroadcastDelivery::Admitted.into())
            }
            Err(error) => error,
        };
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
            }
            .into());
        }
        // A later refusal cannot rule out delivery by an earlier dispatch.
        // Preserve that uncertainty for callers considering a legacy signature.
        if maybe_delivered.is_some() && error.is_witnesses_forbidden() {
            return Ok(BroadcastDelivery::MaybeDelivered(
                dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                    maybe_delivered.take().unwrap_or(error),
                )),
            )
            .into());
        }
        if matches!(
            error.tenderdash_code(),
            Some(TenderdashErrorCode::TxMalformed | TenderdashErrorCode::WitnessesForbidden)
        ) || carries_consensus_rejection(&error)
            // A node behind on the nonce is no reason to stop while another can be asked.
            && (dispatches <= 1 || !is_address_nonce_ahead(state_transition, &error))
        {
            let refusal = match &maybe_delivered {
                Some(_) => None,
                None => error.consensus_error().cloned().map(Box::new),
            };
            return Ok(TrackedBroadcast {
                delivery: BroadcastDelivery::MaybeDelivered(error),
                refusal,
            });
        }
        maybe_delivered = Some(error);
    }
    Ok(match maybe_delivered {
        Some(error) => BroadcastDelivery::MaybeDelivered(error),
        None => BroadcastDelivery::MaybeDelivered(dash_sdk::Error::Generic(
            "no broadcast dispatch was made".to_string(),
        )),
    }
    .into())
}

#[cfg(any(test, feature = "shielded"))]
pub(crate) fn dispatch_reached_node(result: &Result<(), dash_sdk::Error>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => node_holds_transition(error),
    }
}

fn node_holds_transition(error: &dash_sdk::Error) -> bool {
    if error.tenderdash_code() == Some(TenderdashErrorCode::TxAlreadyCommitted) {
        return true;
    }
    match error {
        dash_sdk::Error::AlreadyExists(_) => true,
        dash_sdk::Error::StateTransitionResultUnconfirmed(inner)
        | dash_sdk::Error::NoAvailableAddressesToRetry(inner) => node_holds_transition(inner),
        _ => false,
    }
}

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

#[cfg(test)]
pub(crate) mod test_sdks {
    use dash_sdk::dapi_client::transport::{TransportError, TransportRequest};
    use dash_sdk::dapi_client::{
        DapiClientError, DumpData, ExecutionError, ExecutionResponse, ExecutionResult,
    };
    use dash_sdk::dapi_grpc::platform::v0::{
        BroadcastStateTransitionRequest, BroadcastStateTransitionResponse,
    };
    use dash_sdk::dapi_grpc::tonic::metadata::{MetadataMap, MetadataValue};
    use dash_sdk::dapi_grpc::tonic::{Code, Status};
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::prelude::CoreBlockHeight;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::platform::ContextProvider;
    use dash_sdk::sdk::AddressList;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::platform_value::string_encoding::{encode, Encoding};
    use dpp::platform_value::{platform_value, Value};
    use dpp::prelude::Identifier;
    use dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dpp::state_transition::StateTransition;
    use dpp::version::PlatformVersion;
    use std::path::Path;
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

    pub(crate) fn sdk(addresses: AddressList) -> dash_sdk::Sdk {
        builder(addresses)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap()
    }

    fn builder(addresses: AddressList) -> dash_sdk::SdkBuilder {
        dash_sdk::SdkBuilder::new(addresses)
            .with_network(Network::Testnet)
            .with_context_provider(NoKeys)
    }

    /// An SDK pinned to protocol version `version`, with no node to ask.
    pub(crate) fn sdk_pinned_at(version: u32) -> dash_sdk::Sdk {
        builder(AddressList::new())
            .with_version(PlatformVersion::get(version).unwrap())
            .build()
            .unwrap()
    }

    pub(crate) fn sdk_without_addresses() -> dash_sdk::Sdk {
        sdk(AddressList::new())
    }

    pub(crate) fn sdk_with_nodes(nodes: usize) -> dash_sdk::Sdk {
        sdk((0..nodes)
            .map(|n| {
                dash_sdk::sdk::Address::from_str(&format!("http://127.0.0.1:{}", 20_001 + n))
                    .unwrap()
            })
            .collect::<AddressList>())
    }

    /// What a node answers a broadcast it refuses with `refusal` as it arrives.
    pub(crate) fn refusal_status(refusal: &ConsensusError) -> Status {
        let bytes = refusal
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .unwrap();
        let mut metadata = MetadataMap::new();
        metadata.insert_bin(
            "dash-serialized-consensus-error-bin",
            MetadataValue::from_bytes(&bytes),
        );
        Status::with_metadata(Code::InvalidArgument, refusal.to_string(), metadata)
    }

    /// A mock SDK whose node refuses `transition` with `refusal` as it is sent, and answers
    /// nothing else.
    #[cfg(feature = "shielded")]
    pub(crate) fn sdk_refusing(
        transition: &StateTransition,
        refusal: &ConsensusError,
    ) -> dash_sdk::Sdk {
        sdk_answering(
            transition,
            Err(ExecutionError {
                inner: DapiClientError::Transport(TransportError::Grpc(refusal_status(refusal))),
                possibly_accepted: false,
                retries: 0,
                address: None,
            }),
        )
    }

    /// A mock SDK whose node takes `transition`, and answers nothing else.
    #[cfg(feature = "shielded")]
    pub(crate) fn sdk_accepting(transition: &StateTransition) -> dash_sdk::Sdk {
        sdk_answering(transition, Ok(ExecutionResponse::default()))
    }

    /// DAPI's answer when Drive failed to evaluate the CheckTx of the bytes just sent.
    fn failed_check_tx_status() -> Status {
        let cbor = |value: Value| value.to_cbor_buffer().unwrap();
        let info = encode(
            &cbor(platform_value!({ "message": "storage: identity: drive failed" })),
            Encoding::Base64,
        );
        let mut metadata = MetadataMap::new();
        metadata.insert("code", MetadataValue::from_static("13"));
        metadata.insert_bin(
            "drive-error-data-bin",
            MetadataValue::from_bytes(&cbor(platform_value!({ "code": 13, "message": info }))),
        );
        Status::with_metadata(Code::Internal, "drive failed", metadata)
    }

    /// A mock SDK whose node answers `transition` with [`failed_check_tx_status`]. The mock
    /// runs no retry loop, so the history of the call is what the transport says of this one
    /// answer, or `sent_before` for an earlier attempt that may have been accepted.
    pub(crate) fn sdk_failing_check_tx(
        transition: &StateTransition,
        sent_before: bool,
    ) -> dash_sdk::Sdk {
        let request = transition.broadcast_request_for_state_transition().unwrap();
        let mut sdk = dash_sdk::Sdk::new_mock();
        let directory = tempfile::tempdir().unwrap();
        save_failed_check_tx(directory.path(), &request, sent_before);
        sdk.mock().load_expectations_sync(directory.path()).unwrap();
        sdk
    }

    /// The expectation of [`sdk_failing_check_tx`], for a mock SDK that expects more.
    pub(crate) fn save_failed_check_tx(
        directory: &Path,
        request: &BroadcastStateTransitionRequest,
        sent_before: bool,
    ) {
        let error = TransportError::Grpc(failed_check_tx_status());
        let answer: ExecutionResult<BroadcastStateTransitionResponse, DapiClientError> =
            Err(ExecutionError {
                possibly_accepted: sent_before || request.classify_error(&error).possibly_accepted,
                inner: DapiClientError::Transport(error),
                retries: 0,
                address: None,
            });
        let dump = DumpData::new(request, &answer);
        dump.save(&directory.join(dump.filename().unwrap()))
            .unwrap();
    }

    #[cfg(feature = "shielded")]
    fn sdk_answering(
        transition: &StateTransition,
        answer: ExecutionResult<BroadcastStateTransitionResponse, DapiClientError>,
    ) -> dash_sdk::Sdk {
        let request = transition.broadcast_request_for_state_transition().unwrap();
        let dump = DumpData::new(&request, &answer);
        let directory = tempfile::tempdir().unwrap();
        dump.save(&directory.path().join(dump.filename().unwrap()))
            .unwrap();
        let mut sdk = dash_sdk::Sdk::new_mock();
        sdk.mock().load_expectations_sync(directory.path()).unwrap();
        sdk
    }

    /// A loopback port that refuses every connection for as long as this is
    /// held: bound, so nothing else can take it, and never listened on.
    pub(crate) struct RefusingPort {
        _bound: tokio::net::TcpSocket,
    }

    pub(crate) fn sdk_refusing_connections() -> (dash_sdk::Sdk, RefusingPort) {
        let (addresses, port) = refusing_port();
        (sdk(addresses), port)
    }

    pub(crate) fn cold_sdk_refusing_connections() -> (dash_sdk::Sdk, RefusingPort) {
        let (addresses, port) = refusing_port();
        (builder(addresses).build().unwrap(), port)
    }

    /// An unpinned SDK whose only node takes the connection and never answers, for as long as the
    /// listener is held.
    pub(crate) fn cold_sdk_without_answers() -> (dash_sdk::Sdk, std::net::TcpListener) {
        let node = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = node.local_addr().unwrap();
        let addresses = AddressList::from_str(&format!("http://{address}")).unwrap();
        (builder(addresses).build().unwrap(), node)
    }

    fn refusing_port() -> (AddressList, RefusingPort) {
        let bound = tokio::net::TcpSocket::new_v4().unwrap();
        bound
            .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
            .unwrap();
        let address = bound.local_addr().unwrap();
        (
            AddressList::from_str(&format!("http://{address}")).unwrap(),
            RefusingPort { _bound: bound },
        )
    }
}

#[cfg(test)]
mod tests;
