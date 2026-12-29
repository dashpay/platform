use super::*;
use crate::error::{sdk_payment_delivery, PaymentDelivery};
use crate::test_support::prelude::*;
use dash_sdk::{
    dapi_client::{transport::TransportError, DapiClientError, RequestSettings},
    dapi_grpc::tonic::{metadata::MetadataValue, Code, Status},
    platform::transition::broadcast::BroadcastStateTransition,
};
use dpp::{
    consensus::state::{address_funds::AddressInvalidNonceError, state_error::StateError},
    state_transition::{
        address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0,
        identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1,
        StateTransition,
    },
};
use std::sync::Mutex;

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

fn rejection() -> dash_sdk::Error {
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::basic::UnsupportedFeatureError;
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        dpp::consensus::ConsensusError::BasicError(BasicError::UnsupportedFeatureError(
            UnsupportedFeatureError::new("test".to_string(), 1),
        )),
    )))
}

async fn tracked(
    outcome: impl Fn(usize) -> Result<(), dash_sdk::Error>,
) -> (BroadcastDelivery, usize) {
    tracked_for(&withdrawal(), outcome).await
}

async fn tracked_for(
    transition: &StateTransition,
    outcome: impl Fn(usize) -> Result<(), dash_sdk::Error>,
) -> (BroadcastDelivery, usize) {
    let dispatched = Mutex::new(0usize);
    let delivery = track_delivery(transition, BUDGET, || {
        let mut count = dispatched.lock().unwrap();
        let result = outcome(*count);
        *count += 1;
        std::future::ready(result)
    })
    .await;
    let dispatched = *dispatched.lock().unwrap();
    (delivery, dispatched)
}

fn withdrawal() -> StateTransition {
    IdentityCreditWithdrawalTransitionV1 {
        amount: 1_000_000,
        nonce: 1,
        ..Default::default()
    }
    .into()
}

const SPENT_FROM: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
const SIGNED_NONCE: u32 = 5;

fn address_spend() -> StateTransition {
    AddressFundsTransferTransitionV0 {
        inputs: BTreeMap::from([(SPENT_FROM, (SIGNED_NONCE, 2_000_000))]),
        ..Default::default()
    }
    .into()
}

fn nonce_verdict(expected: u32) -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        dpp::consensus::ConsensusError::StateError(StateError::AddressInvalidNonceError(
            AddressInvalidNonceError::new(SPENT_FROM, SIGNED_NONCE, expected),
        )),
    )))
}

const BUDGET: usize = 6;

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
        .unwrap();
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
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
    assert_eq!(dispatched, 1);
}

#[tokio::test]
async fn should_keep_the_sdk_s_configured_retry_budget() {
    let no_retries = dash_sdk::SdkBuilder::new_mock()
        .with_settings(RequestSettings {
            retries: Some(0),
            ..RequestSettings::default()
        })
        .build()
        .unwrap();
    assert_eq!(spend_broadcast_dispatches(&no_retries, None), 1);
    let three_retries = dash_sdk::SdkBuilder::new_mock()
        .with_settings(RequestSettings {
            retries: Some(3),
            ..RequestSettings::default()
        })
        .build()
        .unwrap();
    assert_eq!(spend_broadcast_dispatches(&three_retries, None), 4);

    let dispatched = Mutex::new(0usize);
    let delivery = track_delivery(
        &withdrawal(),
        spend_broadcast_dispatches(&no_retries, None),
        || {
            *dispatched.lock().unwrap() += 1;
            std::future::ready(Err(grpc(Code::Unavailable)))
        },
    )
    .await;
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
    assert_eq!(*dispatched.lock().unwrap(), 1);
}

#[test]
fn should_send_each_dispatch_with_the_callers_settings() {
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
        .unwrap();
    assert_eq!(spend_broadcast_dispatches(&three_retries, Some(&caller)), 3);
    let no_retries_named = PutSettings::default();
    assert_eq!(
        spend_broadcast_dispatches(&three_retries, Some(&no_retries_named)),
        4
    );
}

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
            assert_matches!(
                delivery,
                BroadcastDelivery::MaybeDelivered(_),
                "{lost:?} then a refusal: {delivery:?}"
            );
        }
    }
}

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
        assert_matches!(
            delivery,
            BroadcastDelivery::MaybeDelivered(_),
            "{code:?}: {delivery:?}"
        );
        assert_eq!(dispatched, BUDGET, "{code:?}");
    }
}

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
        assert_matches!(delivery, BroadcastDelivery::NeverDelivered(_));
        assert_eq!(dispatched, 1);
    }
}

#[tokio::test]
async fn should_track_the_delivery_of_a_broadcast_through_a_network_sdk() {
    let transition = withdrawal();

    let delivery =
        broadcast_tracking_delivery(&test_sdks::sdk_without_addresses(), &transition, None).await;
    assert_matches!(delivery, BroadcastDelivery::NeverDelivered(_));
    let (refusing, _port) = test_sdks::sdk_refusing_connections();
    let delivery = broadcast_tracking_delivery(&refusing, &transition, None).await;
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
}

#[tokio::test]
async fn should_return_no_node_unless_a_dispatch_shows_it_holds_the_transition() {
    let transition = withdrawal();

    let (delivery, endpoint) =
        broadcast_tracking_endpoint(&test_sdks::sdk_without_addresses(), &transition, || {
            Ok::<_, ()>(())
        })
        .await
        .unwrap();
    assert_matches!(delivery.delivery, BroadcastDelivery::NeverDelivered(_));
    assert!(endpoint.is_none());

    let (refusing, _port) = test_sdks::sdk_refusing_connections();
    let node = refusing.address_list().get_live_addresses();
    let (delivery, endpoint) =
        broadcast_tracking_endpoint(&refusing, &transition, || Ok::<_, ()>(()))
            .await
            .unwrap();
    assert_matches!(delivery.delivery, BroadcastDelivery::MaybeDelivered(_));
    assert!(endpoint.is_none());
    assert_eq!(refusing.address_list().get_live_addresses(), node);
}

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
    let (delivery, endpoint) = track_endpoint(
        &sdk,
        &withdrawal(),
        || Ok::<_, ()>(()),
        |address| {
            let mut sent = sent.lock().unwrap();
            let result = outcome(sent.len());
            sent.push(address);
            std::future::ready(result)
        },
    )
    .await
    .unwrap();
    (delivery.delivery, endpoint, sent.into_inner().unwrap())
}

#[tokio::test]
async fn should_return_the_node_that_admitted_the_transition() {
    let (delivery, endpoint, sent) = tracked_endpoint(2, |_| Ok(())).await;
    assert_matches!(delivery, BroadcastDelivery::Admitted);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].is_some());
    assert_eq!(endpoint, sent[0]);
}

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
        assert_matches!(delivery, BroadcastDelivery::Admitted);
        assert_eq!(sent.len(), 2);
        let (first, second) = (sent[0].clone(), sent[1].clone());
        assert!(first.is_some() && second.is_some());
        assert_ne!(first, second);
        assert_eq!(endpoint, second);
    }
}

#[tokio::test]
async fn should_send_a_later_dispatch_to_a_node_not_tried_wherever_the_rotation_stands() {
    const NODES: usize = 2;
    let sdk = test_sdks::sdk_with_nodes(NODES);
    let sent = Mutex::new(Vec::new());
    let (delivery, endpoint) = track_endpoint(
        &sdk,
        &withdrawal(),
        || Ok::<_, ()>(()),
        |address| {
            for _ in 1..NODES {
                sdk.address_list().get_live_address();
            }
            sent.lock().unwrap().push(address);
            std::future::ready(Err(grpc(Code::Unavailable)))
        },
    )
    .await
    .unwrap();
    assert_matches!(delivery.delivery, BroadcastDelivery::MaybeDelivered(_));
    assert!(endpoint.is_none());
    let sent = sent.into_inner().unwrap();
    assert!(sent[0].is_some() && sent[1].is_some());
    assert_ne!(sent[0], sent[1]);
}

#[tokio::test]
async fn should_keep_no_node_from_a_dispatch_through_the_shared_sdk() {
    let (delivery, endpoint, sent) = tracked_endpoint(0, |_| Ok(())).await;
    assert_matches!(delivery, BroadcastDelivery::Admitted);
    assert_eq!(sent, vec![None]);
    assert!(endpoint.is_none());
}

#[test]
fn should_read_only_an_admission_or_a_duplicate_as_the_node_holding_the_transition() {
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
        dash_sdk::Error::TimeoutReached(Duration::from_secs(1), "wait".to_string()),
        dash_sdk::Error::Generic("connection refused".to_string()),
    ] {
        assert!(!dispatch_reached_node(&Err(not_received)));
    }
}

#[tokio::test]
async fn should_send_a_transition_a_node_is_behind_on_to_another_node() {
    let behind = SIGNED_NONCE - 1;
    let (delivery, dispatched) = tracked_for(&address_spend(), |dispatch| match dispatch {
        0 | 1 => Err(nonce_verdict(behind)),
        _ => Ok(()),
    })
    .await;
    assert_matches!(delivery, BroadcastDelivery::Admitted);
    assert_eq!(dispatched, 3);

    let (delivery, dispatched) =
        tracked_for(&address_spend(), |_| Err(nonce_verdict(behind))).await;
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
    assert_eq!(dispatched, BUDGET);
}

#[tokio::test]
async fn should_end_the_dispatches_on_a_verdict_no_other_node_changes() {
    let (delivery, dispatched) =
        tracked_for(&address_spend(), |_| Err(nonce_verdict(SIGNED_NONCE + 1))).await;
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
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
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
    assert_eq!(dispatched, 1);

    let (delivery, dispatched) = tracked(|_| Err(nonce_verdict(SIGNED_NONCE - 1))).await;
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
    assert_eq!(dispatched, 1);
}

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
        assert_matches!(
            delivery,
            BroadcastDelivery::MaybeDelivered(_),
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
    assert_matches!(delivery, BroadcastDelivery::Admitted);
    assert_eq!(dispatched, 1);
    #[cfg(feature = "shielded")]
    {
        assert!(!broadcast_was_refused(&unconfirmed(rejection())));
        assert!(!broadcast_was_refused(&unconfirmed(grpc(
            Code::InvalidArgument
        ))));
    }
}

#[tokio::test]
async fn should_count_an_admitted_or_known_dispatch_as_admitted() {
    let (delivery, _) = tracked(|dispatch| match dispatch {
        0 => Err(grpc(Code::Unavailable)),
        _ => Ok(()),
    })
    .await;
    assert_matches!(delivery, BroadcastDelivery::Admitted);
    let (delivery, _) = tracked(|dispatch| match dispatch {
        0 => Err(grpc(Code::DeadlineExceeded)),
        _ => Err(dash_sdk::Error::AlreadyExists("in the mempool".to_string())),
    })
    .await;
    assert_matches!(delivery, BroadcastDelivery::Admitted);
}

async fn tracked_with_moving_check(
    lost: dash_sdk::Error,
    moves_at_dispatch: usize,
) -> (Result<TrackedBroadcast, DispatchStopped<String>>, usize) {
    let dispatched = Mutex::new(0usize);
    let lost = &lost;
    let delivery = track_delivery_checked(
        &withdrawal(),
        BUDGET,
        || {
            if *dispatched.lock().unwrap() > moves_at_dispatch {
                Err("the context moved".to_string())
            } else {
                Ok(())
            }
        },
        || {
            *dispatched.lock().unwrap() += 1;
            std::future::ready(Err(copy(lost)))
        },
    )
    .await;
    let dispatched = *dispatched.lock().unwrap();
    (delivery, dispatched)
}

#[tokio::test]
async fn should_not_send_a_later_dispatch_the_check_stops_and_keep_the_earlier_one_maybe_delivered()
{
    for lost in [grpc(Code::Unavailable), grpc(Code::DeadlineExceeded)] {
        let (delivery, dispatched) = tracked_with_moving_check(lost, 0).await;
        assert_eq!(dispatched, 1);
        let Err(stopped) = delivery else {
            panic!("the check stops the broadcast: {delivery:?}");
        };
        assert_eq!(stopped.error, "the context moved");
        assert!(stopped.may_have_been_delivered);
    }
}

#[tokio::test]
async fn should_not_send_anything_when_the_check_refuses_the_first_dispatch() {
    let (delivery, dispatched) =
        tracked_with_moving_check(grpc(Code::Unavailable), usize::MAX).await;
    assert!(delivery.is_ok());
    assert!(dispatched > 1);

    let dispatched = Mutex::new(0usize);
    let delivery = track_delivery_checked(
        &withdrawal(),
        BUDGET,
        || Err::<(), _>("moved"),
        || {
            *dispatched.lock().unwrap() += 1;
            std::future::ready(Err(grpc(Code::Unavailable)))
        },
    )
    .await;
    let Err(stopped) = delivery else {
        panic!("the check stops the broadcast: {delivery:?}");
    };
    assert!(!stopped.may_have_been_delivered);
    assert_eq!(*dispatched.lock().unwrap(), 0);
}

#[tokio::test]
async fn should_stop_endpoint_retries_when_the_fee_schedule_moves() {
    let sdk = test_sdks::sdk_with_nodes(2);
    let mut checks = 0;
    let sent = Mutex::new(0);
    let result = track_endpoint(
        &sdk,
        &withdrawal(),
        || {
            checks += 1;
            if checks == 1 {
                Ok(())
            } else {
                Err(())
            }
        },
        |_| {
            *sent.lock().unwrap() += 1;
            std::future::ready(Err(grpc(Code::Unavailable)))
        },
    )
    .await;
    assert_matches!(
        result,
        Err(DispatchStopped {
            may_have_been_delivered: true,
            ..
        })
    );
    assert_eq!(sent.into_inner().unwrap(), 1);
}

#[tokio::test]
async fn should_not_treat_witnesses_forbidden_after_a_timeout_as_definite() {
    let (delivery, count) = tracked(|index| {
        if index == 0 {
            return Err(grpc(Code::DeadlineExceeded));
        }
        let code = TenderdashErrorCode::WitnessesForbidden;
        let mut status = Status::new(code.grpc_code(), "node refusal");
        status
            .metadata_mut()
            .insert("code", (code as i32).to_string().parse().unwrap());
        Err(dash_sdk::Error::DapiClientError(
            DapiClientError::Transport(TransportError::Grpc(status)),
        ))
    })
    .await;
    assert_eq!(count, 2);
    let BroadcastDelivery::MaybeDelivered(error) = delivery else {
        panic!("the first dispatch may have reached a node");
    };
    assert!(!error.is_witnesses_forbidden());
    assert_eq!(error.tenderdash_code(), None);
    assert_matches!(error, dash_sdk::Error::StateTransitionResultUnconfirmed(inner)
        if matches!(&*inner, dash_sdk::Error::DapiClientError(
            DapiClientError::Transport(TransportError::Grpc(status))
        ) if status.code() == Code::DeadlineExceeded));
}

#[tokio::test]
async fn should_stop_on_typed_witness_refusals_and_check_committed_by_proof() {
    for code in [
        TenderdashErrorCode::TxMalformed,
        TenderdashErrorCode::WitnessesForbidden,
        TenderdashErrorCode::TxAlreadyCommitted,
    ] {
        let (delivery, count) = tracked(|_| {
            let mut status = Status::new(code.grpc_code(), "node hint");
            status
                .metadata_mut()
                .insert("code", (code as i32).to_string().parse().unwrap());
            let error = dash_sdk::Error::DapiClientError(DapiClientError::Transport(
                TransportError::Grpc(status),
            ));
            Err(if code == TenderdashErrorCode::TxAlreadyCommitted {
                dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
            } else {
                error
            })
        })
        .await;
        assert_eq!(count, 1);
        if code == TenderdashErrorCode::TxAlreadyCommitted {
            assert!(matches!(delivery, BroadcastDelivery::Admitted));
        } else {
            assert!(
                matches!(delivery, BroadcastDelivery::MaybeDelivered(error) if error.tenderdash_code() == Some(code))
            );
        }
    }
}

#[tokio::test]
async fn should_stop_stored_replay_on_indexed_consensus_refusal() {
    for uncertain in [false, true] {
        let (outcome, count) = tracked(|_| {
            let mut status = Status::invalid_argument("indexed rejection");
            status
                .metadata_mut()
                .insert("dash-batch-item-index", "1".parse().unwrap());
            status.metadata_mut().insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(&[1]),
            );
            let error = dash_sdk::Error::DapiClientError(DapiClientError::Transport(
                TransportError::Grpc(status),
            ));
            Err(if uncertain {
                dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
            } else {
                error
            })
        })
        .await;
        assert!(matches!(outcome, BroadcastDelivery::MaybeDelivered(_)));
        assert_eq!(count, if uncertain { BUDGET } else { 1 });
    }
}

#[tokio::test]
async fn should_take_a_refusal_as_the_reason_only_when_nothing_was_sent_before_it() {
    async fn refusal(
        outcome: impl Fn(usize) -> dash_sdk::Error,
    ) -> Option<dpp::consensus::ConsensusError> {
        let mut dispatched = 0;
        let broadcast = track_delivery_checked(
            &withdrawal(),
            BUDGET,
            || Ok::<_, ()>(()),
            || {
                dispatched += 1;
                std::future::ready(Err(outcome(dispatched)))
            },
        )
        .await
        .unwrap();
        assert_matches!(broadcast.delivery, BroadcastDelivery::MaybeDelivered(_));
        broadcast.refusal.map(|refusal| *refusal)
    }

    assert_eq!(
        refusal(|_| rejection()).await.as_ref(),
        rejection().consensus_error()
    );
    assert_eq!(
        refusal(|dispatch| match dispatch {
            1 => grpc(Code::DeadlineExceeded),
            _ => rejection(),
        })
        .await,
        None
    );
    assert_eq!(refusal(|_| grpc(Code::Unavailable)).await, None);
    assert_eq!(
        refusal(|_| dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(rejection()))).await,
        None
    );
}

#[tokio::test]
async fn should_keep_the_refusal_of_a_node_behind_on_the_nonce_when_no_other_is_asked() {
    let behind = || nonce_verdict(SIGNED_NONCE - 1);
    for (budget, reason) in [(1, true), (BUDGET, false)] {
        let mut dispatched = 0;
        let broadcast = track_delivery_checked(
            &address_spend(),
            budget,
            || Ok::<_, ()>(()),
            || {
                dispatched += 1;
                std::future::ready(Err(behind()))
            },
        )
        .await
        .unwrap();

        assert_matches!(broadcast.delivery, BroadcastDelivery::MaybeDelivered(_));
        assert_eq!(broadcast.refusal.is_some(), reason, "budget {budget}");
        assert_eq!(dispatched, budget);
    }
}

/// A waited refusal is read inside the unconfirmed and retry envelopes whatever proof the SDK
/// put on it: with its receipt and the state around the receipt's block, as without them.
#[test]
fn should_read_a_waited_refusal_that_carries_its_receipt_and_the_state_around_its_block() {
    use dash_sdk::dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
    use dash_sdk::platform::transition::broadcast::{RefusalStateAroundBlock, StateBeforeBlock};
    use dpp::identity::PartialIdentity;
    use dpp::prelude::Identifier;
    use dpp::state_transition::proof_result::StateTransitionProofResult;

    let side = |height| StateBeforeBlock {
        state: StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
            id: Identifier::from([1; 32]),
            loaded_public_keys: Default::default(),
            balance: Some(height),
            revision: None,
            not_found_public_keys: Default::default(),
        }),
        owner_balance: None,
        metadata: ResponseMetadata {
            height,
            ..Default::default()
        },
        proof: Proof::default(),
    };
    let cause = ConsensusError::StateError(StateError::AddressInvalidNonceError(
        AddressInvalidNonceError::new(PlatformAddress::P2pkh([8; 20]), 1, 2),
    ));
    let refusal = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 40000,
        message: "refused".into(),
        cause: Some(cause.clone()),
        receipt: Some(VerifiedTransactionReceipt {
            block_height: 42,
            code: 40000,
            gas_used: 7,
        }),
        state_around_block: Some(Box::new(RefusalStateAroundBlock {
            before: side(41),
            after: side(42),
        })),
    });
    let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
        dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(refusal)),
    ));

    assert_eq!(wait_refusal_cause(&wrapped), Some(&cause));
    assert!(wrapped.refusal_state_around_block().is_some());
}

/// A failed CheckTx is one node's word that it did not take this delivery, so it releases no
/// inputs and authorizes no replacement.
#[tokio::test]
async fn should_keep_a_payment_maybe_sent_after_a_failed_check_tx() {
    let transition = withdrawal();
    let sdk = test_sdks::sdk_failing_check_tx(&transition, false);

    let error = transition.broadcast(&sdk, None).await.unwrap_err();
    assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
    assert_eq!(sdk_payment_delivery(&error), PaymentDelivery::MaybeSent);
    #[cfg(feature = "shielded")]
    assert!(!broadcast_was_refused(&error));

    let delivery = broadcast_tracking_delivery(&sdk, &transition, None).await;
    assert_matches!(delivery, BroadcastDelivery::MaybeDelivered(_));
}
