//! Classifying the outcome of a state-transition broadcast / result wait.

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
/// Platform addresses (to the wallet's own notes or to a recipient's) and
/// masternode credit withdrawals. The one caller left here is the shield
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

pub(crate) fn spend_broadcast_dispatches(sdk: &dash_sdk::Sdk) -> usize {
    sdk.query_settings()
        .request_settings
        .finalize()
        .retries
        .saturating_add(1)
}

pub(crate) async fn broadcast_tracking_delivery(
    sdk: &dash_sdk::Sdk,
    state_transition: &dpp::state_transition::StateTransition,
) -> BroadcastDelivery {
    use dash_sdk::dapi_client::RequestSettings;
    use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
    use dash_sdk::platform::transition::put_settings::PutSettings;

    let single_dispatch = PutSettings {
        request_settings: RequestSettings {
            retries: Some(0),
            ..RequestSettings::default()
        },
        ..PutSettings::default()
    };
    track_delivery(state_transition, spend_broadcast_dispatches(sdk), || {
        state_transition.broadcast(sdk, Some(single_dispatch))
    })
    .await
}

async fn track_delivery<F, Fut>(
    state_transition: &dpp::state_transition::StateTransition,
    dispatches: usize,
    mut dispatch: F,
) -> BroadcastDelivery
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), dash_sdk::Error>>,
{
    use dash_sdk::dapi_client::DapiClientError;

    let mut maybe_delivered: Option<dash_sdk::Error> = None;
    for _ in 0..dispatches.max(1) {
        let error = match dispatch().await {
            Ok(()) => return BroadcastDelivery::Admitted,
            Err(error) if node_holds_transition(&error) => return BroadcastDelivery::Admitted,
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
            return match maybe_delivered {
                Some(_) => BroadcastDelivery::MaybeDelivered(error),
                None => BroadcastDelivery::NeverDelivered(error),
            };
        }
        if carries_consensus_rejection(&error) && !is_address_nonce_ahead(state_transition, &error)
        {
            return BroadcastDelivery::MaybeDelivered(error);
        }
        maybe_delivered = Some(error);
    }
    match maybe_delivered {
        Some(error) => BroadcastDelivery::MaybeDelivered(error),
        None => BroadcastDelivery::MaybeDelivered(dash_sdk::Error::Generic(
            "no broadcast dispatch was made".to_string(),
        )),
    }
}

fn node_holds_transition(error: &dash_sdk::Error) -> bool {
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
        dash_sdk::SdkBuilder::new(addresses)
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .with_context_provider(NoKeys)
            .build()
            .unwrap()
    }

    pub(crate) fn sdk_without_addresses() -> dash_sdk::Sdk {
        sdk(AddressList::new())
    }

    /// A loopback port that refuses every connection for as long as this is
    /// held: bound, so nothing else can take it, and never listened on.
    pub(crate) struct RefusingPort {
        _bound: tokio::net::TcpSocket,
    }

    pub(crate) fn sdk_refusing_connections() -> (dash_sdk::Sdk, RefusingPort) {
        let bound = tokio::net::TcpSocket::new_v4().unwrap();
        bound
            .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
            .unwrap();
        let address = bound.local_addr().unwrap();
        (
            sdk(AddressList::from_str(&format!("http://{address}")).unwrap()),
            RefusingPort { _bound: bound },
        )
    }
}

#[cfg(test)]
mod tests;
