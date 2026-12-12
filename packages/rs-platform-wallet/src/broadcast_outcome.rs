//! Classifying the outcome of a state-transition broadcast / result wait.
//!
//! Keeps "never left the wallet, safe to retry" strictly separate from "may have reached a node,
//! may still execute, do not retry".

use std::convert::Infallible;
use std::future::Future;
#[cfg(any(test, feature = "shielded"))]
use std::sync::Mutex;

#[cfg(feature = "shielded")]
use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
#[cfg(feature = "shielded")]
use dash_sdk::dapi_grpc::tonic::Code;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
#[cfg(any(test, feature = "shielded"))]
use dash_sdk::sdk::Address;
use dash_sdk::{Error as SdkError, Sdk};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;

#[cfg(any(test, feature = "shielded"))]
use crate::util::lock_unpoisoned;

/// Whether `err` carries Platform's consensus rejection of the transition.
///
/// Recurses through `NoAvailableAddressesToRetry`, but never through
/// `StateTransitionResultUnconfirmed` (an earlier attempt may have delivered the transition).
pub(crate) fn carries_consensus_rejection(err: &SdkError) -> bool {
    !matches!(err, SdkError::StateTransitionResultUnconfirmed(_)) && err.consensus_error().is_some()
}

/// Whether a failed `broadcast()` error looks like a refusal rather than a lost answer.
///
/// Not proof that the transition stayed out of every mempool—only used to skip result-wait on
/// guarded paths (e.g. identity shield). Paths whose retry signs a new transition use
/// [`broadcast_tracking_delivery`].
#[cfg(feature = "shielded")]
pub(crate) fn broadcast_was_refused(e: &SdkError) -> bool {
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
        SdkError::AlreadyExists(_) => false,
        SdkError::DapiClientError(DapiClientError::Transport(t)) => status_is_verdict(t),
        SdkError::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(t)) => {
            status_is_verdict(t)
        }
        SdkError::DapiClientError(DapiClientError::NoAvailableAddresses) => true,
        SdkError::NoAvailableAddressesToRetry(inner) => broadcast_was_refused(inner),
        _ => false,
    }
}

/// Delivery classification across all single dispatches of a transition broadcast.
#[derive(Debug)]
pub(crate) enum BroadcastDelivery {
    /// A node admitted the transition or reported it already holds it (`AlreadyExists`).
    Admitted,
    /// At least one dispatch may have reached a node (transport error, timeout, or unauthenticated
    /// consensus verdict). Caller must keep spent resources held and wait/reconcile.
    MaybeDelivered(SdkError),
    /// Refused before any dispatch left the wallet (no addresses or inactive protocol version).
    NeverDelivered(SdkError),
}

/// Maximum single dispatches allowed by `sdk` configuration overridden by `settings` (`retries + 1`).
pub(crate) fn spend_broadcast_dispatches(sdk: &Sdk, settings: Option<&PutSettings>) -> usize {
    let configured = *sdk.query_settings().request_settings;
    settings
        .map_or(configured, |s| configured.override_by(s.request_settings))
        .finalize()
        .retries
        .saturating_add(1)
}

/// Per-dispatch settings preserving caller options while disabling inner SDK retries.
pub(crate) fn single_dispatch_settings(settings: Option<PutSettings>) -> PutSettings {
    let mut single = settings.unwrap_or_default();
    single.request_settings.retries = Some(0);
    single
}

/// Broadcast `state_transition` in single dispatches up to [`spend_broadcast_dispatches`],
/// ensuring an earlier potentially-delivered attempt is never masked by a later refusal.
pub(crate) async fn broadcast_tracking_delivery(
    sdk: &Sdk,
    state_transition: &StateTransition,
    settings: Option<PutSettings>,
) -> BroadcastDelivery {
    broadcast_tracking_delivery_checked(
        sdk,
        state_transition,
        settings,
        || Ok::<(), Infallible>(()),
    )
    .await
    .unwrap_or_else(|stopped| match stopped.error {})
}

/// Pre-dispatch check refusal from [`broadcast_tracking_delivery_checked`].
#[derive(Debug)]
pub(crate) struct DispatchStopped<E> {
    pub(crate) error: E,
    /// True if an earlier dispatch was sent before the check failed.
    pub(crate) may_have_been_delivered: bool,
}

/// Like [`broadcast_tracking_delivery`], running `check` immediately before each dispatch.
pub(crate) async fn broadcast_tracking_delivery_checked<E>(
    sdk: &Sdk,
    state_transition: &StateTransition,
    settings: Option<PutSettings>,
    check: impl FnMut() -> Result<(), E>,
) -> Result<BroadcastDelivery, DispatchStopped<E>> {
    let dispatches = spend_broadcast_dispatches(sdk, settings.as_ref());
    let single_dispatch = single_dispatch_settings(settings);
    track_delivery_checked(state_transition, dispatches, check, || {
        state_transition.broadcast(sdk, Some(single_dispatch))
    })
    .await
}

/// Like [`broadcast_tracking_delivery`], targeting one node per dispatch via
/// `Sdk::scoped_to_address` and returning the node only when proven to hold the transition.
#[cfg(any(test, feature = "shielded"))]
pub(crate) async fn broadcast_tracking_endpoint(
    sdk: &Sdk,
    state_transition: &StateTransition,
) -> (BroadcastDelivery, Option<Address>) {
    let single_dispatch = single_dispatch_settings(None);
    track_endpoint(sdk, state_transition, |address| async move {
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

/// Node selection and classification for [`broadcast_tracking_endpoint`] over a custom `dispatch`.
#[cfg(any(test, feature = "shielded"))]
pub(crate) async fn track_endpoint<F, Fut>(
    sdk: &Sdk,
    state_transition: &StateTransition,
    dispatch: F,
) -> (BroadcastDelivery, Option<Address>)
where
    F: Fn(Option<Address>) -> Fut,
    Fut: Future<Output = Result<(), SdkError>>,
{
    let reached: Mutex<Option<Address>> = Mutex::new(None);
    let tried: Mutex<Vec<Address>> = Mutex::new(Vec::new());
    let (reached_ref, tried_ref, dispatch_ref) = (&reached, &tried, &dispatch);
    let delivery = track_delivery(
        state_transition,
        spend_broadcast_dispatches(sdk, None),
        || async move {
            let address = {
                let mut tried = lock_unpoisoned(tried_ref);
                let address = if tried.is_empty() {
                    sdk.address_list().get_live_address()
                } else {
                    sdk.address_list()
                        .get_live_addresses()
                        .into_iter()
                        .find(|addr| !tried.contains(addr))
                        .or_else(|| sdk.address_list().get_live_address())
                };
                if let Some(addr) = &address {
                    tried.push(addr.clone());
                }
                address
            };
            let result = dispatch_ref(address.clone()).await;
            if let Some(addr) = address.filter(|_| dispatch_reached_node(&result)) {
                *lock_unpoisoned(reached_ref) = Some(addr);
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

/// Delivery classification over custom single-dispatch outcomes.
#[cfg(any(test, feature = "shielded"))]
pub(crate) async fn track_delivery<F, Fut>(
    state_transition: &StateTransition,
    dispatches: usize,
    dispatch: F,
) -> BroadcastDelivery
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), SdkError>>,
{
    track_delivery_checked(
        state_transition,
        dispatches,
        || Ok::<(), Infallible>(()),
        dispatch,
    )
    .await
    .unwrap_or_else(|stopped| match stopped.error {})
}

async fn track_delivery_checked<E, C, F, Fut>(
    state_transition: &StateTransition,
    dispatches: usize,
    mut check: C,
    mut dispatch: F,
) -> Result<BroadcastDelivery, DispatchStopped<E>>
where
    C: FnMut() -> Result<(), E>,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), SdkError>>,
{
    let mut maybe_delivered: Option<SdkError> = None;
    for _ in 0..dispatches.max(1) {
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
        if is_never_sent(&error) {
            return Ok(match maybe_delivered {
                Some(_) => BroadcastDelivery::MaybeDelivered(error),
                None => BroadcastDelivery::NeverDelivered(error),
            });
        }
        // A consensus verdict stops retries unless the node is merely behind on an input nonce.
        if carries_consensus_rejection(&error) && !is_address_nonce_ahead(state_transition, &error)
        {
            return Ok(BroadcastDelivery::MaybeDelivered(error));
        }
        maybe_delivered = Some(error);
    }
    Ok(BroadcastDelivery::MaybeDelivered(
        maybe_delivered
            .unwrap_or_else(|| SdkError::Generic("no broadcast dispatch was made".into())),
    ))
}

fn is_never_sent(error: &SdkError) -> bool {
    matches!(
        error,
        SdkError::DapiClientError(DapiClientError::NoAvailableAddresses)
            | SdkError::ProtocolVersionNotActive { .. }
    ) || matches!(
        error,
        SdkError::NoAvailableAddressesToRetry(inner)
            if matches!(**inner, SdkError::DapiClientError(DapiClientError::NoAvailableAddresses))
    )
}

/// Whether `result` proves the answering node holds the transition (admitted or `AlreadyExists`).
#[cfg(any(test, feature = "shielded"))]
pub(crate) fn dispatch_reached_node(result: &Result<(), SdkError>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => node_holds_transition(error),
    }
}

fn node_holds_transition(error: &SdkError) -> bool {
    match error {
        SdkError::AlreadyExists(_) => true,
        SdkError::StateTransitionResultUnconfirmed(inner)
        | SdkError::NoAvailableAddressesToRetry(inner) => node_holds_transition(inner),
        _ => false,
    }
}

/// Whether `error` rejects `transition` only because the answering node lags behind an input nonce.
fn is_address_nonce_ahead(transition: &StateTransition, error: &SdkError) -> bool {
    let SdkError::Protocol(ProtocolError::ConsensusError(consensus)) = error else {
        return false;
    };
    matches!(
        consensus.as_ref(),
        ConsensusError::StateError(StateError::AddressInvalidNonceError(e))
            if e.provided_nonce() > e.expected_nonce()
                && transition
                    .inputs()
                    .and_then(|inputs| inputs.get(e.address()))
                    .is_some_and(|(nonce, _)| *nonce == e.provided_nonce())
    )
}

/// Network SDKs for tests exercising [`broadcast_tracking_delivery`].
#[cfg(test)]
pub(crate) mod test_sdks {
    use std::net::SocketAddr;
    use std::str::FromStr;
    use std::sync::Arc;

    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::prelude::CoreBlockHeight;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::ContextProvider;
    use dash_sdk::sdk::{Address, AddressList};
    use dash_sdk::{Sdk, SdkBuilder};
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;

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

    fn builder(addresses: AddressList) -> SdkBuilder {
        SdkBuilder::new(addresses)
            .with_network(Network::Testnet)
            .with_context_provider(NoKeys)
    }

    fn sdk(addresses: AddressList) -> Sdk {
        builder(addresses)
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a network SDK")
    }

    pub(crate) fn sdk_without_addresses() -> Sdk {
        sdk(AddressList::new())
    }

    pub(crate) fn sdk_with_nodes(nodes: usize) -> Sdk {
        sdk((0..nodes)
            .map(|n| Address::from_str(&format!("http://127.0.0.1:{}", 20_001 + n)).expect("addr"))
            .collect::<AddressList>())
    }

    pub(crate) struct RefusingPort {
        _bound: tokio::net::TcpSocket,
    }

    pub(crate) fn sdk_refusing_connections() -> (Sdk, RefusingPort) {
        let (addresses, port) = refusing_port();
        (sdk(addresses), port)
    }

    pub(crate) fn cold_sdk_refusing_connections() -> (Sdk, RefusingPort) {
        let (addresses, port) = refusing_port();
        (builder(addresses).build().expect("a network SDK"), port)
    }

    fn refusing_port() -> (AddressList, RefusingPort) {
        let bound = tokio::net::TcpSocket::new_v4().expect("socket");
        bound
            .bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .expect("bind");
        let addr = bound.local_addr().expect("local_addr");
        (
            AddressList::from_str(&format!("http://{addr}")).expect("addr"),
            RefusingPort { _bound: bound },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::future::ready;
    use std::time::Duration;

    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::{DapiClientError, RequestSettings};
    use dash_sdk::dapi_grpc::tonic::metadata::{MetadataMap, MetadataValue};
    use dash_sdk::dapi_grpc::tonic::{Code, Status};
    use dash_sdk::SdkBuilder;
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::basic::{BasicError, UnsupportedFeatureError};
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;
    use dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use dpp::version::PlatformVersion;

    use super::*;

    const BUDGET: usize = 6;
    const SPENT_FROM: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
    const SIGNED_NONCE: u32 = 5;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Kind {
        Admitted,
        MaybeDelivered,
        NeverDelivered,
    }

    impl BroadcastDelivery {
        fn kind(&self) -> Kind {
            match self {
                Self::Admitted => Kind::Admitted,
                Self::MaybeDelivered(_) => Kind::MaybeDelivered,
                Self::NeverDelivered(_) => Kind::NeverDelivered,
            }
        }
    }

    /// Compact scripted dispatch driver replacing per-test outcome closures and manual `copy()`.
    struct ScriptedDispatches {
        outcomes: VecDeque<Box<dyn Fn() -> Result<(), SdkError>>>,
        fallback: Box<dyn Fn() -> Result<(), SdkError>>,
        count: usize,
    }

    impl ScriptedDispatches {
        fn repeating(f: impl Fn() -> Result<(), SdkError> + 'static) -> Self {
            Self {
                outcomes: VecDeque::new(),
                fallback: Box::new(f),
                count: 0,
            }
        }

        fn then(mut self, f: impl Fn() -> Result<(), SdkError> + 'static) -> Self {
            self.outcomes.push_back(Box::new(f));
            self
        }

        fn next(&mut self) -> Result<(), SdkError> {
            self.count += 1;
            self.outcomes
                .pop_front()
                .map_or_else(|| (self.fallback)(), |f| f())
        }

        async fn run(mut self, transition: &StateTransition) -> (BroadcastDelivery, usize) {
            let delivery = track_delivery(transition, BUDGET, || ready(self.next())).await;
            (delivery, self.count)
        }
    }

    fn grpc(code: Code) -> SdkError {
        SdkError::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
            Status::new(code, "test"),
        )))
    }

    fn rejection() -> SdkError {
        SdkError::Protocol(ProtocolError::ConsensusError(Box::new(
            ConsensusError::BasicError(BasicError::UnsupportedFeatureError(
                UnsupportedFeatureError::new("test".into(), 1),
            )),
        )))
    }

    fn unconfirmed(inner: SdkError) -> SdkError {
        SdkError::StateTransitionResultUnconfirmed(Box::new(inner))
    }

    fn already_exists() -> SdkError {
        SdkError::AlreadyExists("state transition already in mempool".into())
    }

    fn no_addrs() -> SdkError {
        SdkError::DapiClientError(DapiClientError::NoAvailableAddresses)
    }

    fn nonce_verdict(addr: PlatformAddress, expected: u32) -> SdkError {
        SdkError::Protocol(ProtocolError::ConsensusError(Box::new(
            ConsensusError::StateError(StateError::AddressInvalidNonceError(
                AddressInvalidNonceError::new(addr, SIGNED_NONCE, expected),
            )),
        )))
    }

    fn withdrawal() -> StateTransition {
        IdentityCreditWithdrawalTransitionV1 {
            amount: 1_000_000,
            nonce: 1,
            ..Default::default()
        }
        .into()
    }

    fn address_spend() -> StateTransition {
        AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(SPENT_FROM, (SIGNED_NONCE, 2_000_000))]),
            ..Default::default()
        }
        .into()
    }

    fn mock_sdk_with_retries(retries: usize) -> Sdk {
        SdkBuilder::new_mock()
            .with_settings(RequestSettings {
                retries: Some(retries),
                ..RequestSettings::default()
            })
            .build()
            .expect("sdk")
    }

    #[tokio::test]
    async fn should_keep_a_broadcast_an_endpoint_refused_maybe_delivered() {
        let verdict = || {
            let bytes = ConsensusError::BasicError(BasicError::UnsupportedFeatureError(
                UnsupportedFeatureError::new("test".into(), 1),
            ))
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("serialized");
            let mut metadata = MetadataMap::new();
            metadata.insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(&bytes),
            );
            SdkError::from(DapiClientError::Transport(TransportError::Grpc(
                Status::with_metadata(Code::InvalidArgument, "rejected", metadata),
            )))
        };
        assert!(carries_consensus_rejection(&verdict()));
        let (delivery, n) = ScriptedDispatches::repeating(move || Err(verdict()))
            .run(&withdrawal())
            .await;
        assert_eq!((delivery.kind(), n), (Kind::MaybeDelivered, 1));
    }

    #[tokio::test]
    async fn should_respect_sdk_and_caller_retry_budget_and_settings() {
        let no_retries = mock_sdk_with_retries(0);
        let three_retries = mock_sdk_with_retries(3);
        assert_eq!(spend_broadcast_dispatches(&no_retries, None), 1);
        assert_eq!(spend_broadcast_dispatches(&three_retries, None), 4);

        let mut count = 0usize;
        let delivery = track_delivery(
            &withdrawal(),
            spend_broadcast_dispatches(&no_retries, None),
            || {
                count += 1;
                ready(Err(grpc(Code::Unavailable)))
            },
        )
        .await;
        assert_eq!((delivery.kind(), count), (Kind::MaybeDelivered, 1));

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
        let req = single.request_settings;
        assert_eq!(
            (
                req.connect_timeout,
                req.timeout,
                req.retries,
                req.ban_failed_address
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
        assert_eq!(spend_broadcast_dispatches(&three_retries, Some(&caller)), 3);
        assert_eq!(
            spend_broadcast_dispatches(&three_retries, Some(&PutSettings::default())),
            4
        );
    }

    #[tokio::test]
    async fn should_classify_delivery_matrix() {
        let tx = withdrawal();
        fn rep(f: impl Fn() -> Result<(), SdkError> + 'static) -> ScriptedDispatches {
            ScriptedDispatches::repeating(f)
        }
        let check = |label: &'static str, script: ScriptedDispatches, kind: Kind, n: usize| {
            let tx = tx.clone();
            async move {
                let (d, c) = script.run(&tx).await;
                assert_eq!((d.kind(), c), (kind, n), "{label}: {d:?}");
            }
        };

        for code in [
            Code::Unavailable,
            Code::ResourceExhausted,
            Code::Unimplemented,
            Code::InvalidArgument,
            Code::Internal,
        ] {
            check(
                "grpc",
                rep(move || Err(grpc(code))),
                Kind::MaybeDelivered,
                BUDGET,
            )
            .await;
        }
        for unconf in [
            rep(|| Err(unconfirmed(grpc(Code::Unavailable)))),
            rep(|| Err(unconfirmed(no_addrs()))),
            rep(|| Err(unconfirmed(rejection()))),
        ] {
            check("unconfirmed", unconf, Kind::MaybeDelivered, BUDGET).await;
        }

        let cases: Vec<(&str, ScriptedDispatches, Kind, usize)> = vec![
            (
                "ambiguous->reject",
                rep(|| Err(rejection())).then(|| Err(grpc(Code::Unavailable))),
                Kind::MaybeDelivered,
                2,
            ),
            (
                "deadline->exhausted",
                rep(|| Err(grpc(Code::ResourceExhausted)))
                    .then(|| Err(grpc(Code::DeadlineExceeded))),
                Kind::MaybeDelivered,
                BUDGET,
            ),
            (
                "ambiguous->no_addrs",
                rep(|| Err(no_addrs())).then(|| Err(grpc(Code::Unavailable))),
                Kind::MaybeDelivered,
                2,
            ),
            (
                "pv inactive",
                rep(|| {
                    Err(SdkError::ProtocolVersionNotActive {
                        method: "broadcast_state_transition",
                        required: 15,
                        feature: None,
                        network: 14,
                        pinned: false,
                        cause: None,
                    })
                }),
                Kind::NeverDelivered,
                1,
            ),
            ("no_addrs", rep(|| Err(no_addrs())), Kind::NeverDelivered, 1),
            (
                "wrapped no_addrs",
                rep(|| Err(SdkError::NoAvailableAddressesToRetry(Box::new(no_addrs())))),
                Kind::NeverDelivered,
                1,
            ),
            (
                "unconf already_exists",
                rep(|| Err(unconfirmed(already_exists()))),
                Kind::Admitted,
                1,
            ),
            (
                "unavail->ok",
                rep(|| Ok(())).then(|| Err(grpc(Code::Unavailable))),
                Kind::Admitted,
                2,
            ),
            (
                "deadline->exists",
                rep(|| Err(already_exists())).then(|| Err(grpc(Code::DeadlineExceeded))),
                Kind::Admitted,
                2,
            ),
        ];
        for (label, script, kind, n) in cases {
            check(label, script, kind, n).await;
        }

        #[cfg(feature = "shielded")]
        {
            assert!(!broadcast_was_refused(&unconfirmed(rejection())));
            assert!(!broadcast_was_refused(&unconfirmed(grpc(
                Code::InvalidArgument
            ))));
        }
    }

    #[tokio::test]
    async fn should_retry_only_when_answering_node_is_behind_on_input_nonce() {
        let spend = address_spend();
        let behind = SIGNED_NONCE - 1;

        let (d, n) = ScriptedDispatches::repeating(|| Ok(()))
            .then(move || Err(nonce_verdict(SPENT_FROM, behind)))
            .then(move || Err(nonce_verdict(SPENT_FROM, behind)))
            .run(&spend)
            .await;
        assert_eq!((d.kind(), n), (Kind::Admitted, 3));

        let (d, n) = ScriptedDispatches::repeating(move || Err(nonce_verdict(SPENT_FROM, behind)))
            .run(&spend)
            .await;
        assert_eq!((d.kind(), n), (Kind::MaybeDelivered, BUDGET));

        // Non-retryable verdicts stop on first dispatch.
        for (label, tx, err_fn) in [
            (
                "node ahead",
                spend.clone(),
                Box::new(|| nonce_verdict(SPENT_FROM, SIGNED_NONCE + 1))
                    as Box<dyn Fn() -> SdkError>,
            ),
            (
                "unrelated address",
                spend,
                Box::new(move || nonce_verdict(PlatformAddress::P2pkh([8; 20]), behind)),
            ),
            (
                "no address inputs",
                withdrawal(),
                Box::new(move || nonce_verdict(SPENT_FROM, behind)),
            ),
        ] {
            let (d, n) = ScriptedDispatches::repeating(move || Err(err_fn()))
                .run(&tx)
                .await;
            assert_eq!((d.kind(), n), (Kind::MaybeDelivered, 1), "{label}");
        }
    }

    #[tokio::test]
    async fn should_track_delivery_and_endpoint_through_network_sdks() {
        let tx = withdrawal();
        let delivery =
            broadcast_tracking_delivery(&test_sdks::sdk_without_addresses(), &tx, None).await;
        assert_eq!(delivery.kind(), Kind::NeverDelivered);

        let (refusing, _port) = test_sdks::sdk_refusing_connections();
        assert_eq!(
            broadcast_tracking_delivery(&refusing, &tx, None)
                .await
                .kind(),
            Kind::MaybeDelivered
        );

        let (d, ep) = broadcast_tracking_endpoint(&test_sdks::sdk_without_addresses(), &tx).await;
        assert_eq!(d.kind(), Kind::NeverDelivered);
        assert!(ep.is_none());

        let (refusing_ep, _port_ep) = test_sdks::sdk_refusing_connections();
        let nodes_before = refusing_ep.address_list().get_live_addresses();
        let (d, ep) = broadcast_tracking_endpoint(&refusing_ep, &tx).await;
        assert_eq!(d.kind(), Kind::MaybeDelivered);
        assert!(ep.is_none());
        assert_eq!(
            refusing_ep.address_list().get_live_addresses(),
            nodes_before
        );
    }

    async fn tracked_endpoint(
        nodes: usize,
        outcome: impl Fn(usize) -> Result<(), SdkError>,
    ) -> (BroadcastDelivery, Option<Address>, Vec<Option<Address>>) {
        let sdk = test_sdks::sdk_with_nodes(nodes);
        let sent = Mutex::new(Vec::new());
        let (delivery, endpoint) = track_endpoint(&sdk, &withdrawal(), |address| {
            let mut sent = lock_unpoisoned(&sent);
            let result = outcome(sent.len());
            sent.push(address);
            ready(result)
        })
        .await;
        (delivery, endpoint, sent.into_inner().expect("sent"))
    }

    #[tokio::test]
    async fn should_track_endpoint_selection_and_rotation() {
        let (d, ep, sent) = tracked_endpoint(2, |_| Ok(())).await;
        assert_eq!(d.kind(), Kind::Admitted);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].is_some());
        assert_eq!(ep, sent[0]);

        for admission in [|| Ok(()), || Err(already_exists())] {
            let (d, ep, sent) = tracked_endpoint(2, |i| match i {
                0 => Err(grpc(Code::Unavailable)),
                _ => admission(),
            })
            .await;
            assert_eq!(d.kind(), Kind::Admitted);
            assert_eq!(sent.len(), 2);
            assert!(sent[0].is_some() && sent[1].is_some() && sent[0] != sent[1]);
            assert_eq!(ep, sent[1]);
        }

        // Rotation moving externally between dispatches still picks an untried node.
        let sdk = test_sdks::sdk_with_nodes(2);
        let sent = Mutex::new(Vec::new());
        let (d, ep) = track_endpoint(&sdk, &withdrawal(), |address| {
            sdk.address_list().get_live_address();
            lock_unpoisoned(&sent).push(address);
            ready(Err(grpc(Code::Unavailable)))
        })
        .await;
        assert_eq!(d.kind(), Kind::MaybeDelivered);
        assert!(ep.is_none());
        let sent = sent.into_inner().expect("sent");
        assert!(sent[0].is_some() && sent[1].is_some() && sent[0] != sent[1]);

        // Zero addresses uses shared SDK and records no endpoint.
        let (d, ep, sent) = tracked_endpoint(0, |_| Ok(())).await;
        assert_eq!((d.kind(), ep, sent), (Kind::Admitted, None, vec![None]));
    }

    #[test]
    fn should_read_only_admission_or_duplicate_as_reached() {
        assert!(dispatch_reached_node(&Ok(())));
        assert!(dispatch_reached_node(&Err(already_exists())));
        assert!(dispatch_reached_node(&Err(unconfirmed(already_exists()))));
        for err in [
            no_addrs(),
            SdkError::TimeoutReached(Duration::from_secs(1), "wait".into()),
            SdkError::Generic("connection refused".into()),
        ] {
            assert!(!dispatch_reached_node(&Err(err)));
        }
    }

    #[tokio::test]
    async fn should_honor_pre_dispatch_check_before_and_between_dispatches() {
        use std::cell::Cell;

        for code in [Code::Unavailable, Code::DeadlineExceeded] {
            let dispatched = Cell::new(0usize);
            let res = track_delivery_checked(
                &withdrawal(),
                BUDGET,
                || {
                    if dispatched.get() > 0 {
                        Err("moved")
                    } else {
                        Ok(())
                    }
                },
                || {
                    dispatched.set(dispatched.get() + 1);
                    ready(Err(grpc(code)))
                },
            )
            .await;
            let Err(stopped) = res else {
                panic!("expected stop: {res:?}");
            };
            assert_eq!(
                (
                    dispatched.get(),
                    stopped.error,
                    stopped.may_have_been_delivered
                ),
                (1, "moved", true)
            );
        }

        let dispatched = Cell::new(0usize);
        let res = track_delivery_checked(
            &withdrawal(),
            BUDGET,
            || Err::<(), _>("moved"),
            || {
                dispatched.set(dispatched.get() + 1);
                ready(Err(grpc(Code::Unavailable)))
            },
        )
        .await;
        let Err(stopped) = res else {
            panic!("expected stop: {res:?}");
        };
        assert_eq!(
            (dispatched.get(), stopped.may_have_been_delivered),
            (0, false)
        );

        // Passing check runs full budget unchanged.
        let dispatched = Cell::new(0usize);
        let res = track_delivery_checked(
            &withdrawal(),
            BUDGET,
            || Ok::<(), &str>(()),
            || {
                dispatched.set(dispatched.get() + 1);
                ready(Err(grpc(Code::Unavailable)))
            },
        )
        .await;
        assert!(res.is_ok());
        assert_eq!(dispatched.get(), BUDGET);
    }
}
