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
    assert_eq!(spend_broadcast_dispatches(&no_retries), 1);
    let three_retries = dash_sdk::SdkBuilder::new_mock()
        .with_settings(RequestSettings {
            retries: Some(3),
            ..RequestSettings::default()
        })
        .build()
        .expect("an SDK");
    assert_eq!(spend_broadcast_dispatches(&three_retries), 4);

    let dispatched = Mutex::new(0usize);
    let delivery = track_delivery(
        &withdrawal(),
        spend_broadcast_dispatches(&no_retries),
        || {
            *dispatched.lock().expect("count") += 1;
            std::future::ready(Err(grpc(Code::Unavailable)))
        },
    )
    .await;
    assert!(matches!(delivery, BroadcastDelivery::MaybeDelivered(_)));
    assert_eq!(*dispatched.lock().expect("count"), 1);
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
        dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(dash_sdk::Error::DapiClientError(
            DapiClientError::NoAvailableAddresses,
        ))),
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
        broadcast_tracking_delivery(&test_sdks::sdk_without_addresses(), &transition).await;
    assert!(
        matches!(delivery, BroadcastDelivery::NeverDelivered(_)),
        "{delivery:?}"
    );
    let (refusing, _port) = test_sdks::sdk_refusing_connections();
    let delivery = broadcast_tracking_delivery(&refusing, &transition).await;
    assert!(
        matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
        "{delivery:?}"
    );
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
    let (delivery, dispatched) = tracked_for(&address_spend(), |_| Err(another_address())).await;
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
    let unconfirmed =
        |inner: dash_sdk::Error| dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(inner));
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
