use super::*;
use crate::test_support::prelude::*;
use crate::{
    broadcast_outcome::test_sdks::{
        sdk_accepting, sdk_refusing, sdk_refusing_connections, sdk_without_addresses,
    },
    wallet::{
        identity::network::PaymentStarted,
        shielded::{
            activity::ShieldedActivityEntry,
            rebroadcast_pace::{MAX_REBROADCASTS, REBROADCAST_REFILL_BLOCKS},
            store::InMemoryShieldedStore, FileBackedShieldedStore,
        },
    },
    PaymentDelivery,
};
use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Result as WaitResult, TransactionReceipt,
};
use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::broadcast::{
    default_wait_request, StateBeforeBlockVerification,
};
use dpp::identity::KeyID;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use drive_proof_verifier::block_proof::fixtures::{
    owner_answer, state_proofs_around, TestQuorum, CHAIN_ID,
};
use dash_sdk::{
    dapi_client::DapiClientError,
    platform::transition::broadcast_request::BroadcastRequestForStateTransition,
};
use dash_sdk::{
    dpp::{dashcore::Network, prelude::CoreBlockHeight},
    error::{ContextProviderError, StateTransitionBroadcastError},
    platform::ContextProvider,
    sdk::AddressList,
};
use dpp::identity::PartialIdentity;
use dpp::{
    consensus::{
        state::{
            shielded::{
                insufficient_pool_notes_error::InsufficientPoolNotesError,
                nullifier_already_spent_error::NullifierAlreadySpentError,
            },
            state_error::StateError,
        },
        ConsensusError,
    },
    data_contract::{DataContract, TokenConfiguration},
    data_contracts::SystemDataContract,
    serialization::PlatformSerializable,
    shielded::SerializedAction,
    state_transition::{
        private_document_create_from_shielded_pool_transition::{
            methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0,
            v1::PrivateDocumentEntriesTarget, PrivateDocumentCreateFromShieldedPoolTransition,
        },
        shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0,
        shield_transition::v0::ShieldTransitionV0,
        shielded_transfer_transition::v0::ShieldedTransferTransitionV0,
        state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0,
    },
    version::feature_initial_protocol_versions::{
        IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION,
    },
};
use futures::{poll, FutureExt};
use grovedb_commitment_tree::ProvingKey;
use std::future::Future;
use std::{str::FromStr, task::Poll};

mod dispatch;

fn identity_shield_transition(identity_id: [u8; 32], nonce: u64) -> StateTransition {
    ShieldFromIdentityTransitionV0 {
        identity_id: identity_id.into(),
        amount: 1_000,
        actions: vec![],
        anchor: [1; 32],
        proof: vec![],
        binding_signature: [0; 64],
        nonce,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: BinaryData::new(vec![]),
    }
    .into()
}

/// Signer and prover for the pre-broadcast refusals: neither is reached.
#[derive(Debug)]
struct UnreachableIdentitySigner;

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for UnreachableIdentitySigner {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        unreachable!("nothing is signed")
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, ProtocolError> {
        unreachable!("nothing is signed")
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        false
    }
}

struct UnreachableIdentityProver;
impl OrchardProver for UnreachableIdentityProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

async fn identity_shield_on_mock(
    platform_version: &'static PlatformVersion,
    proved_balance: Option<u64>,
    amount: u64,
) -> (
    WalletResult<(Written<Credits>, ResponseMetadata)>,
    Arc<RwLock<InMemoryShieldedStore>>,
    SubwalletId,
) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(platform_version)
        .build()
        .unwrap();
    identity_shield_on_sdk(sdk, proved_balance, amount).await
}

async fn identity_shield_on_sdk(
    mut sdk: dash_sdk::Sdk,
    proved_balance: Option<u64>,
    amount: u64,
) -> (
    WalletResult<(Written<Credits>, ResponseMetadata)>,
    Arc<RwLock<InMemoryShieldedStore>>,
    SubwalletId,
) {
    let identity_id = identifier(0x71);
    if let Some(balance) = proved_balance {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(identity_id, Some(balance))
            .await
            .unwrap();
    }
    let sdk = Arc::new(sdk);
    let wallet_id = [0x72; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let keys = fixtures::orchard_keys(&[0x42; 32], 0).viewing_keys();
    let identity = Identity::V0(IdentityV0 {
        id: identity_id,
        public_keys: Default::default(),
        balance: u64::MAX / 2,
        revision: 0,
    });
    let result = shield_from_identity_to(
        &sdk,
        &store,
        None,
        wallet_id,
        &keys,
        0,
        None,
        &identity,
        amount,
        [0u8; 36],
        &UnreachableIdentitySigner,
        &UnreachableIdentityProver,
    )
    .await;
    (result, store, id)
}

async fn assert_nothing_armed_or_recorded(
    store: &Arc<RwLock<InMemoryShieldedStore>>,
    id: SubwalletId,
) {
    let store = store.read().await;
    assert!(store.pending_redrives(id).unwrap().is_empty());
    assert!(store.get_activity_ids(id).unwrap().is_empty());
}

fn identity_shield_fee() -> Credits {
    compute_shielded_identity_balance_write_fee(2, PlatformVersion::latest()).unwrap()
}

#[tokio::test]
async fn should_refuse_an_identity_shield_whose_proved_balance_is_one_credit_short() {
    let amount = 1_000_000;
    let fee = identity_shield_fee();

    let (result, store, id) =
        identity_shield_on_mock(PlatformVersion::latest(), Some(amount + fee - 1), amount).await;

    let error = result.unwrap_err();
    assert_eq!(
        error.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    match error.dispatched_source() {
        PlatformWalletError::InsufficientIdentityCredits {
            required,
            available,
            ..
        } => {
            assert_eq!(*required, amount + fee);
            assert_eq!(*available, amount + fee - 1);
        }
        other => panic!("expected InsufficientIdentityCredits, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_pass_the_identity_balance_check_when_it_covers_the_amount_and_fee_exactly() {
    let amount = 1_000_000;
    let fee = identity_shield_fee();

    let (result, store, id) =
        identity_shield_on_mock(PlatformVersion::latest(), Some(amount + fee), amount).await;

    match result {
        Err(PlatformWalletError::ShieldedBuildError(reason)) => {
            assert!(reason.contains("fetch identity nonce"), "{reason}")
        }
        other => panic!("expected to reach the nonce fetch, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_refuse_an_identity_shield_below_its_activation_version() {
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1).unwrap();

    let (result, store, id) = identity_shield_on_mock(below, None, 1_000_000).await;

    match result {
        Err(PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
            required,
            pinned,
            ..
        })) => {
            assert_eq!(required, SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION);
            assert!(pinned);
        }
        other => panic!("expected the activation refusal, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

pub(in crate::wallet::shielded) async fn expect_epoch_refresh(sdk: &mut dash_sdk::Sdk) {
    use dash_sdk::platform::types::epoch::EpochQuery;
    use dash_sdk::platform::LimitQuery;
    use dash_sdk::query_types::ExtendedEpochInfos;
    use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
    use dpp::block::extended_epoch_info::ExtendedEpochInfo;

    let probe_query = LimitQuery {
        query: EpochQuery::genesis(),
        limit: Some(1),
        start_info: None,
    };
    let confirmation_query = LimitQuery {
        query: EpochQuery::ascending_from(0),
        limit: Some(2),
        start_info: None,
    };
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: dpp::version::LATEST_VERSION,
    });
    sdk.mock()
        .expect_fetch::<ExtendedEpochInfo, _>(probe_query, Some(epoch.clone()))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
            confirmation_query,
            Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn should_let_an_unpinned_sdk_seeded_below_activation_learn_the_network_s_version() {
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1).unwrap();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(below)
        .build()
        .unwrap();
    expect_epoch_refresh(&mut sdk).await;
    let amount = 1_000_000;
    let fee = identity_shield_fee();

    let (result, store, id) = identity_shield_on_sdk(sdk, Some(amount + fee), amount).await;

    match result {
        Err(PlatformWalletError::ShieldedBuildError(reason)) => {
            assert!(reason.contains("fetch identity nonce"), "{reason}")
        }
        other => panic!("expected to reach the nonce fetch, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_refuse_an_identity_shield_when_the_identity_has_no_balance_on_platform() {
    let identity_id = identifier(0x71);
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(identity_id, None)
        .await
        .unwrap();

    let (result, store, id) = identity_shield_on_sdk(sdk, None, 1_000_000).await;

    match result {
        Err(PlatformWalletError::IdentityBalanceUnavailable(found)) => {
            assert_eq!(found, identity_id)
        }
        other => panic!("expected IdentityBalanceUnavailable, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_keep_the_sdk_error_when_the_identity_balance_read_fails() {
    let (result, store, id) =
        identity_shield_on_mock(PlatformVersion::latest(), None, 1_000_000).await;

    match result {
        Err(PlatformWalletError::Sdk(error)) => assert!(
            error.to_string().contains("mock expectation not found"),
            "expected the read's own failure, got {error:?}"
        ),
        other => panic!("expected the SDK's own error, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_report_a_pending_identity_debit_before_the_activation_check() {
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1).unwrap();
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(below)
            .build()
            .unwrap(),
    );
    let identity_id = [0x75; 32];
    let wallet_id = [0x76; 32];
    let mut store = InMemoryShieldedStore::new();
    store
        .arm_redrive(
            SubwalletId::new(wallet_id, 0),
            fixtures::redrive(
                [0x77; 32],
                [1; 32],
                vec![],
                identity_shield_transition(identity_id, 3)
                    .serialize_to_bytes()
                    .unwrap(),
            ),
        )
        .unwrap();
    let store = Arc::new(RwLock::new(store));
    let keys = fixtures::orchard_keys(&[0x44; 32], 0).viewing_keys();
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from(identity_id),
        public_keys: Default::default(),
        balance: u64::MAX / 2,
        revision: 0,
    });

    let result = shield_from_identity_to(
        &sdk,
        &store,
        None,
        wallet_id,
        &keys,
        0,
        None,
        &identity,
        1_000_000,
        [0u8; 36],
        &UnreachableIdentitySigner,
        &UnreachableIdentityProver,
    )
    .await;

    match result {
        Err(PlatformWalletError::ShieldedIdentityDebitPending { identity_id: found }) => {
            assert_eq!(found, identity_id)
        }
        other => panic!("expected the pending debit, got {other:?}"),
    }
}

#[tokio::test]
async fn should_refuse_a_zero_pool_top_up_before_the_activation_check() {
    let below =
        PlatformVersion::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
            .unwrap();
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(below)
            .build()
            .unwrap(),
    );
    let wallet_id = [0x7B; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let keys = fixtures::orchard_keys(&[0x45; 32], 0);

    let result = identity_top_up_from_pool(
        &sdk,
        &store,
        &RecordedAnchorCache::new(),
        None,
        wallet_id,
        &keys,
        0,
        identifier(0x7C),
        0,
        &UnreachableIdentityProver,
    )
    .await;

    match result {
        Err(PlatformWalletError::RefusedBeforeDispatch { source }) => {
            assert!(
                source.to_string().contains("amount must be > 0"),
                "{source}"
            )
        }
        other => panic!("expected the zero-amount refusal, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_refuse_an_identity_top_up_from_the_pool_below_its_activation_version() {
    let below =
        PlatformVersion::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
            .unwrap();
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(below)
            .build()
            .unwrap(),
    );
    let wallet_id = [0x73; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let keys = fixtures::orchard_keys(&[0x43; 32], 0);

    let result = identity_top_up_from_pool_with_metadata(
        &sdk,
        &store,
        &RecordedAnchorCache::new(),
        None,
        wallet_id,
        &keys,
        0,
        identifier(0x74),
        1_000_000,
        None,
        &UnreachableIdentityProver,
        None,
    )
    .await;

    match result {
        Err(PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
            required,
            pinned,
            ..
        })) => {
            assert_eq!(
                required,
                IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION
            );
            assert!(pinned);
        }
        other => panic!("expected the activation refusal, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_release_only_explicitly_abandoned_guard_and_never_redrive_it() {
    let wallet_id = [4; 32];
    let identity_id = [5; 32];
    let id = SubwalletId::new(wallet_id, 3);
    let mut store = InMemoryShieldedStore::new();
    let archived = PendingRedrive {
        identity_user_abandoned: true,
        ..fixtures::redrive(
            [6; 32],
            [1; 32],
            vec![],
            identity_shield_transition(identity_id, 7)
                .serialize_to_bytes()
                .unwrap(),
        )
    };
    store.arm_redrive(id, archived.clone()).unwrap();
    assert!(!has_unresolved_identity_shield(&store, wallet_id, identity_id).unwrap());
    let store = Arc::new(RwLock::new(store));
    redrive_pending_identity_shields(
        &fixtures::mock_sdk(),
        &store,
        wallet_id,
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(
        store.read().await.pending_redrives(id).unwrap(),
        vec![archived.clone()]
    );
    let mut active = archived;
    active.activity_id = [7; 32];
    active.identity_user_abandoned = false;
    store
        .write()
        .await
        .arm_redrive(SubwalletId::new(wallet_id, 4), active)
        .unwrap();
    assert!(has_unresolved_identity_shield(&*store.read().await, wallet_id, identity_id).unwrap());
}

#[tokio::test]
async fn should_keep_delayed_identity_debit_guard_when_nonce_is_unused_then_finalized() {
    use dpp::identity::identity_nonce::validate_identity_nonce_update;
    let wallet_id = [4; 32];
    let identity_id = [5; 32];
    let id = SubwalletId::new(wallet_id, 3);
    let activity_id = [6; 32];
    let transition = identity_shield_transition(identity_id, 7);
    let signed_bytes = transition.serialize_to_bytes().unwrap();
    let mut store = InMemoryShieldedStore::new();
    store
        .arm_redrive(
            id,
            fixtures::redrive(activity_id, [1; 32], vec![], signed_bytes.clone()),
        )
        .unwrap();
    assert!(!reconcile_identity_shield_nonce(&mut store, id, activity_id, Some(6), 7).unwrap());
    assert!(validate_identity_nonce_update(6, 7, identity_id.into()).is_valid());
    assert!(has_unresolved_identity_shield(&store, wallet_id, identity_id).unwrap());
    let pending = store.pending_redrives(id).unwrap();
    assert_eq!(pending[0].st_bytes, signed_bytes);
    assert!(!pending[0].identity_nonce_finalized);
    // The original then executes. A new nonce would be valid too, which is
    // why nonce finality must not remove the unresolved-payment guard.
    assert!(validate_identity_nonce_update(7, 8, identity_id.into()).is_valid());
    assert!(reconcile_identity_shield_nonce(&mut store, id, activity_id, Some(7), 7).unwrap());
    assert!(has_unresolved_identity_shield(&store, wallet_id, identity_id).unwrap());
    assert!(store.pending_redrives(id).unwrap()[0].identity_nonce_finalized);
    let store = Arc::new(RwLock::new(store));
    let sdk = fixtures::mock_sdk();
    redrive_pending_identity_shields(&sdk, &store, wallet_id, &CancellationToken::new()).await;
    assert_eq!(
        store.read().await.pending_redrives(id).unwrap()[0].attempts,
        0
    );
    // The confirmation path can retire the guard, and nonce observation
    // racing behind it must not resurrect the resolved payment.
    store.write().await.clear_redrive(id, &activity_id).unwrap();
    reconcile_identity_shield_nonce(&mut *store.write().await, id, activity_id, Some(7), 7)
        .unwrap();
    assert!(!has_unresolved_identity_shield(&*store.read().await, wallet_id, identity_id).unwrap());
}

#[tokio::test]
async fn should_abort_before_broadcast_when_pending_activity_is_missing() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([4; 32], 0);
    let error = arm_identity_shield_redrive(
        &store,
        None,
        id,
        &None,
        &identity_shield_transition([5; 32], 1),
    )
    .await
    .unwrap_err();
    assert_matches!(
        &error,
        PlatformWalletError::RefusedBeforeDispatch { source }
            if matches!(**source, PlatformWalletError::ShieldedBuildError(_))
    );
    assert_eq!(
        error.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert!(store.read().await.pending_redrives(id).unwrap().is_empty());
}

#[test]
fn unresolved_identity_debit_is_found_across_shielded_accounts() {
    let wallet_id = [4; 32];
    let identity_id = [5; 32];
    let transition = identity_shield_transition(identity_id, 7);
    let mut store = InMemoryShieldedStore::new();
    store
        .arm_redrive(
            SubwalletId::new(wallet_id, 3),
            fixtures::redrive(
                [6; 32],
                [1; 32],
                vec![],
                transition.serialize_to_bytes().unwrap(),
            ),
        )
        .unwrap();

    assert!(has_unresolved_identity_shield(&store, wallet_id, identity_id).unwrap());
    assert!(!has_unresolved_identity_shield(&store, wallet_id, [9; 32]).unwrap());
}

#[test]
fn corrupt_identity_debit_guard_fails_closed() {
    let wallet_id = [7; 32];
    let mut store = InMemoryShieldedStore::new();
    store
        .arm_redrive(
            SubwalletId::new(wallet_id, 0),
            fixtures::redrive([8; 32], [1; 32], vec![], vec![0xde, 0xad]),
        )
        .unwrap();

    assert!(has_unresolved_identity_shield(&store, wallet_id, [9; 32]).unwrap());
}

#[test]
fn nullifier_already_spent_is_a_success_signal() {
    let cause = ConsensusError::StateError(StateError::NullifierAlreadySpentError(
        NullifierAlreadySpentError::new([1u8; 32]),
    ));
    let err = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 1,
        message: "state error".to_string(),
        cause: Some(cause),
        receipt: None,
        state_around_block: None,
    });
    assert!(is_nullifier_already_spent(&err));
    assert!(carries_consensus_rejection(&err));

    let other = dash_sdk::Error::TimeoutReached(Duration::from_secs(1), "waiting".to_string());
    assert!(!is_nullifier_already_spent(&other));
}

#[test]
fn redrive_broadcast_classification_matrix() {
    assert_eq!(
        classify_redrive_broadcast(&Ok(())),
        RedriveBroadcastOutcome::Accepted
    );

    let already_spent = ConsensusError::StateError(StateError::NullifierAlreadySpentError(
        NullifierAlreadySpentError::new([1u8; 32]),
    ));
    let already_spent_err =
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: 1,
            message: "state error".to_string(),
            cause: Some(already_spent),
            receipt: None,
            state_around_block: None,
        });
    assert_eq!(
        classify_redrive_broadcast(&Err(already_spent_err)),
        RedriveBroadcastOutcome::AlreadyExecuted
    );

    let other_rejection = ConsensusError::BasicError(
        dpp::consensus::basic::BasicError::ProtocolVersionParsingError(
            dpp::consensus::basic::decode::ProtocolVersionParsingError::new(
                "bad version".to_string(),
            ),
        ),
    );
    let rejection_err =
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: 1,
            message: "state error".to_string(),
            cause: Some(other_rejection),
            receipt: None,
            state_around_block: None,
        });
    assert_eq!(
        classify_redrive_broadcast(&Err(rejection_err)),
        RedriveBroadcastOutcome::Inconclusive
    );

    let timeout = dash_sdk::Error::TimeoutReached(Duration::from_secs(1), "waiting".to_string());
    assert_eq!(
        classify_redrive_broadcast(&Err(timeout)),
        RedriveBroadcastOutcome::Inconclusive
    );
}

#[tokio::test]
async fn identity_redrive_ignores_spend_anchor_and_attempt_limit() {
    let sdk = fixtures::mock_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let wallet_id = [0x45; 32];
    let previous_account = SubwalletId::new(wallet_id, 7);
    let activity_id = [0x67; 32];
    let transition = identity_shield_transition([0x89; 32], 11);
    store
        .write()
        .await
        .arm_redrive(
            previous_account,
            PendingRedrive {
                attempts: FIRST_TRIES,
                ..fixtures::redrive(
                    activity_id,
                    [0xAB; 32],
                    vec![],
                    transition.serialize_to_bytes().unwrap(),
                )
            },
        )
        .unwrap();

    redrive_pending_identity_shields(&sdk, &store, wallet_id, &CancellationToken::new()).await;

    let retained = store
        .read()
        .await
        .pending_redrives(previous_account)
        .unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].attempts, FIRST_TRIES + 1);
}

async fn assert_retained_after_fee_change(
    path: &std::path::Path,
    id: SubwalletId,
    st: &StateTransition,
) {
    let store = Arc::new(RwLock::new(restarted_store(path, id)));
    let saved = store.read().await.pending_redrives(id).unwrap();
    assert_eq!(saved.len(), 1);
    let context = saved[0].spend_context.unwrap();
    let changed = if context.operation_version == 16 {
        15
    } else {
        16
    };
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(changed).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(changed).unwrap();
    let handle = Arc::new(sdk.clone());
    let original = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(context.operation_version).unwrap())
        .build()
        .unwrap();
    assert!(
        recovery_context_holds(
            &Arc::new(original),
            &context,
            saved[0].nullifiers.len(),
            saved[0].st_bytes.len()
        ),
        "{context:?}"
    );
    let recorded = [saved[0].anchor].into_iter().collect();
    redrive_pending_spends(
        &handle,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;
    let request = st.broadcast_request_for_state_transition().unwrap();
    assert_eq!(sdk.mock().request_count(&request).await, 0);
    assert_eq!(store.read().await.pending_redrives(id).unwrap(), saved);

    // Only creations require a quote for legacy records. Older transfers
    // retain their existing recovery behavior.
    if matches!(context.fee_kind, ShieldedFeeKind::Base) {
        return;
    }
    let legacy = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let unpriced = PendingRedrive {
        spend_context: None,
        ..saved[0].clone()
    };
    legacy
        .write()
        .await
        .arm_redrive(id, unpriced.clone())
        .unwrap();
    redrive_pending_spends(
        &handle,
        &legacy,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(sdk.mock().request_count(&request).await, 0);
    assert_eq!(
        legacy.read().await.pending_redrives(id).unwrap(),
        vec![unpriced]
    );
}

#[tokio::test]
async fn should_save_a_private_payment_durably_before_its_broadcast() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let sdk = fixtures::mock_sdk();
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    let wallet_id = [0x68; 32];
    let id = SubwalletId::new(wallet_id, 0);
    for save_fails in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
        let note = fixtures::note([1; 32], [0x5F; 32], 1_000_000_000_000, vec![]);
        store.write().await.save_note(id, &note).unwrap();
        let (selected, _, _, reservation) =
            reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
                .await
                .unwrap();
        if save_fails {
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER reject_redrive_insert BEFORE INSERT ON \
                     shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected'); END;",
                )
                .unwrap();
        }
        let transition = PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            SystemDataContract::Dashpay.id(),
            "privateContactRequest".to_string(),
            vec![BinaryData::new(vec![9; 589])],
            vec![action.clone(), action.clone()],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .unwrap();
        let started = PaymentStarted::default();
        let broadcast = AtomicBool::new(false);
        let submitted = submit_private_document_payment(
            PrivateDocumentSubmission {
                store: &store,
                dispatch: None,
                persister: None,
                wallet_id,
                id,
                pending_entry: Some(ShieldedActivityEntry {
                    fee: Some(0),
                    ..fixtures::outgoing([0x77; 32], ShieldedActivityKind::ShieldedSpend, 0)
                }),
                selected_notes: &selected,
                reservation,
                spend_context: test_document_context(&transition),
                state_transition: transition.clone(),
                anchor: [7; 32],
                anchor_height: 0,
                private_contact: Some(PaidContactRequest::Private(payment)),
                journaled: Some(&[[9; 32]]),
                payment_started: &started,
            },
            |_| {
                broadcast.store(true, Ordering::SeqCst);
                let durable = FileBackedShieldedStore::open_file_view(&path, 100).unwrap();
                assert_eq!(durable.private_payment_journal(wallet_id).unwrap().len(), 1);
                assert_eq!(
                    durable
                        .private_contact_redrives_for_wallet(wallet_id)
                        .unwrap()
                        .len(),
                    1
                );
                assert!(started.is_marked());
                std::future::ready(Err(SpendFailure {
                    error: PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create from shielded pool",
                        reason: "intercepted".to_string(),
                        refusal: None,
                    },
                    never_delivered: false,
                }))
            },
        )
        .await;
        let unspent = store.read().await.get_unspent_notes(id).unwrap().len();
        if save_fails {
            assert_matches!(submitted, Err(PlatformWalletError::ShieldedStoreError(_)));
            assert!(!broadcast.load(Ordering::SeqCst));
            assert!(!started.is_marked());
            assert_eq!(unspent, 1);
            assert!(store
                .read()
                .await
                .private_payment_journal(wallet_id)
                .unwrap()
                .is_empty());
        } else {
            assert_matches!(
                submitted,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            );
            assert!(broadcast.load(Ordering::SeqCst));
            assert_eq!(unspent, 0);
            drop(store);
            assert_retained_after_fee_change(&path, id, &transition).await;
        }
    }
}

#[tokio::test]
async fn should_release_the_notes_of_a_payment_dropped_while_its_save_waits() {
    use std::task::{Context, Poll, Waker};

    let sdk = fixtures::mock_sdk();
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let wallet_id = [0x69; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let note = fixtures::note([1; 32], [0x5E; 32], 1_000_000_000_000, vec![]);
    store.write().await.save_note(id, &note).unwrap();
    let (selected, _, _, reservation) =
        reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
            .await
            .unwrap();
    let transition = PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
        SystemDataContract::Dashpay.id(),
        "privateContactRequest".to_string(),
        vec![BinaryData::new(vec![9; 589])],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .unwrap();
    let started = PaymentStarted::default();
    let mut cx = Context::from_waker(Waker::noop());

    let held = store.write().await;
    let mut submitted = Box::pin(submit_private_document_payment(
        PrivateDocumentSubmission {
            store: &store,
            dispatch: None,
            persister: None,
            wallet_id,
            id,
            pending_entry: Some(ShieldedActivityEntry {
                fee: Some(0),
                ..fixtures::outgoing([0x78; 32], ShieldedActivityKind::ShieldedSpend, 0)
            }),
            selected_notes: &selected,
            reservation,
            spend_context: test_document_context(&transition),
            state_transition: transition,
            anchor: [7; 32],
            anchor_height: 0,
            private_contact: Some(PaidContactRequest::Private(PrivateContactPayment {
                sender: [0xB1; 32],
                recipient: [0xA1; 32],
                account_reference: 5,
            })),
            journaled: Some(&[[9; 32]]),
            payment_started: &started,
        },
        |_| async { panic!("never broadcast") },
    ));
    assert!(submitted.as_mut().poll(&mut cx).is_pending());
    drop(held);
    let mut ours = Box::pin(store.write());
    assert!(ours.as_mut().poll(&mut cx).is_pending());
    assert!(submitted.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(held) = ours.as_mut().poll(&mut cx) else {
        panic!("the store is ours once the submission's anchor step is done");
    };
    drop(submitted);
    assert!(!started.is_marked());
    drop(held);
    for _ in 0..50 {
        if !store.read().await.get_unspent_notes(id).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(store.read().await.get_unspent_notes(id).unwrap().len(), 1);
    assert!(store
        .read()
        .await
        .private_payment_journal(wallet_id)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn should_not_release_a_newer_attempt_s_notes_from_a_stale_cleanup() {
    let sdk = fixtures::mock_sdk();
    let wallet_id = [0x6A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let note = fixtures::note([1; 32], [0x5D; 32], 1_000_000_000_000, vec![]);
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    for wallet_replaced in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(RwLock::new(
            FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100).unwrap(),
        ));
        store.write().await.save_note(id, &note).unwrap();
        let (_, _, _, stale) =
            reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
                .await
                .unwrap();
        let mut held = store.write().await;
        drop(stale);
        if wallet_replaced {
            held.purge_wallet(wallet_id).unwrap();
        } else {
            held.purge_subwallet(id).unwrap();
        }
        held.save_note(id, &note).unwrap();
        assert!(held.mark_pending_by(id, &note.nullifier, u64::MAX).unwrap());
        held.arm_private_contact_payment(
            id,
            fixtures::redrive([0x79; 32], [7; 32], vec![note.nullifier], vec![0xAB; 96]),
            payment,
            &[PrivatePaymentEntry::for_commitment([0xC4; 32])],
            0,
            None,
        )
        .unwrap();
        drop(held);
        for _ in 0..10 {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let store = store.read().await;
        let context = format!("wallet replaced: {wallet_replaced}");
        assert!(
            store.get_unspent_notes(id).unwrap().is_empty(),
            "{context}: the newer attempt's note stays reserved"
        );
        assert_eq!(store.pending_redrives(id).unwrap().len(), 1, "{context}");
        assert_eq!(
            store
                .private_contact_redrives_for_wallet(wallet_id)
                .unwrap()
                .len(),
            1,
            "{context}"
        );
        assert_eq!(
            store.private_payment_journal(wallet_id).unwrap().len(),
            1,
            "{context}"
        );
    }
}

fn pending_entry(id: [u8; 32]) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        fee: Some(0),
        ..fixtures::outgoing(id, ShieldedActivityKind::ShieldedSpend, 0)
    }
}

#[tokio::test]
async fn should_keep_a_private_payment_s_journal_record_unless_it_never_left() {
    let sdk = fixtures::mock_sdk();
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let entry = BinaryData::new(vec![9; 589]);
    let commitment = [9u8; 32];
    let transition = PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
        SystemDataContract::Dashpay.id(),
        "privateContactRequest".to_string(),
        vec![entry],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .unwrap();
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    let wallet_id = [0x67; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let failure = |outcome: &str| match outcome {
        "unconfirmed" => SpendFailure {
            error: PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "private document create from shielded pool",
                reason: "the result wait timed out".to_string(),
                refusal: None,
            },
            never_delivered: false,
        },
        "rejected after delivery" => SpendFailure {
            error: PlatformWalletError::ShieldedBroadcastFailed(
                "rejected on its merits".to_string(),
            ),
            never_delivered: false,
        },
        _ => SpendFailure {
            error: PlatformWalletError::ShieldedBroadcastFailed("refused at the door".to_string()),
            never_delivered: true,
        },
    };
    for outcome in [
        "unconfirmed",
        "rejected after delivery",
        "never delivered",
        "never delivered, re-broadcast claimed",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
        let note = fixtures::note([1; 32], [0x5F; 32], 1_000_000_000_000, vec![]);
        store.write().await.save_note(id, &note).unwrap();
        let (selected, _, _, reservation) =
            reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
                .await
                .unwrap();
        let started = PaymentStarted::default();
        arm_redrive_before_broadcast(
            &store,
            id,
            Some([0x77; 32]),
            [7; 32],
            selected.iter().map(|note| note.nullifier).collect(),
            &transition,
            "private document create from shielded pool",
            Some(PaidContactRequest::Private(payment)),
            Some(&started),
            0,
        )
        .await
        .unwrap();
        assert_eq!(
            store
                .read()
                .await
                .private_payment_journal(wallet_id)
                .unwrap()
                .len(),
            1,
            "{outcome}: journaled before the broadcast"
        );

        if outcome == "never delivered, re-broadcast claimed" {
            store
                .write()
                .await
                .set_redrive_attempts(id, &[0x77; 32], 1)
                .unwrap();
        }
        let settled = settle_private_document_payment(
            &store,
            None,
            wallet_id,
            id,
            &Some(pending_entry([0x77; 32])),
            reservation,
            &selected,
            Some(&[commitment]),
            &started,
            Err(failure(outcome)),
        )
        .await;
        assert!(settled.is_err(), "{outcome}: {settled:?}");
        let unspent = store.read().await.get_unspent_notes(id).unwrap().len();
        drop(store);
        let reopened = fixtures::open_store(&path);
        let journal = reopened.private_payment_journal(wallet_id).unwrap();
        let saved = reopened
            .private_contact_redrives_for_wallet(wallet_id)
            .unwrap();
        match outcome {
            "unconfirmed" | "never delivered, re-broadcast claimed" => {
                assert_matches!(
                    settled,
                    Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. }),
                    "{outcome}: {settled:?}"
                );
                assert_eq!(unspent, 0);
                assert_eq!(saved.len(), 1);
                assert_eq!(journal.len(), 1);
                assert!(started.may_have_reached_network());
            }
            "rejected after delivery" => {
                assert_eq!(unspent, 1);
                assert!(saved.is_empty());
                assert_eq!(journal.len(), 1);
                assert_eq!(journal[0].commitment, commitment);
                assert_eq!(journal[0].payment, payment);
                assert!(started.may_have_reached_network());
            }
            _ => {
                assert_eq!(unspent, 1);
                assert!(saved.is_empty());
                assert!(journal.is_empty());
                assert!(!started.may_have_reached_network());
            }
        }
    }
}

#[test]
fn should_name_one_recipient_for_a_contact_request_s_row_and_its_journal_record() {
    let contract = identifier(0x44);
    let sender = identifier(0x51);
    let recipient = identifier(0x52);

    let journaled = PrivateDocumentPurpose::ContactRequest {
        sender,
        recipient,
        account_reference: Some(9),
    };
    assert_eq!(
        journaled.activity(contract),
        (ShieldedActivityKind::PrivateContactRequest, recipient)
    );
    assert_eq!(
        journaled.journaled_payment(),
        Some(PrivateContactPayment {
            sender: sender.to_buffer(),
            recipient: recipient.to_buffer(),
            account_reference: 9,
        })
    );

    let unreferenced = PrivateDocumentPurpose::ContactRequest {
        sender,
        recipient,
        account_reference: None,
    };
    assert_eq!(
        unreferenced.activity(contract),
        (ShieldedActivityKind::PrivateContactRequest, recipient)
    );
    assert_eq!(unreferenced.journaled_payment(), None);
    assert_eq!(unreferenced.paid_contact_request(), None);

    // Its record alone names the two: no journal record is kept for it
    let through_key_exchange =
        PrivateDocumentPurpose::ContactRequestThroughKeyExchange { sender, recipient };
    assert_eq!(
        through_key_exchange.activity(contract),
        (ShieldedActivityKind::PrivateContactRequest, recipient)
    );
    assert_eq!(through_key_exchange.journaled_payment(), None);
    assert_eq!(
        through_key_exchange.paid_contact_request(),
        Some(PaidContactRequest::ThroughKeyExchange(ContactRequestPair {
            sender: sender.to_buffer(),
            recipient: recipient.to_buffer(),
        }))
    );

    assert_eq!(
        PrivateDocumentPurpose::Entry.activity(contract),
        (ShieldedActivityKind::PrivateDocumentCreate, contract)
    );
    assert_eq!(PrivateDocumentPurpose::Entry.journaled_payment(), None);
}

#[tokio::test]
async fn should_release_the_notes_of_a_spend_dropped_during_its_failure_rollback() {
    struct UnreachableProver;
    impl OrchardProver for UnreachableProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("nothing is proved")
        }
    }

    let sdk = Arc::new(fixtures::latest_sdk());
    let wallet_id = [0x65; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let note = fixtures::note([1; 32], [0x5E; 32], 1_000_000_000_000, vec![]);
    store.write().await.save_note(id, &note).unwrap();
    let keys = fixtures::orchard_keys(&[0x42; 64], 0);
    let started = PaymentStarted::default();

    let held = store.write().await;
    let mut spend = Box::pin(private_document_create_from_pool_with_metadata(
        &sdk,
        &store,
        None,
        wallet_id,
        &keys,
        0,
        PrivateDocumentAppend::ToType {
            data_contract_id: identifier(0x44),
            document_type_name: "privateContactRequest".to_string(),
            entries: vec![BinaryData::new(vec![1; 589])],
        },
        PrivateDocumentPurpose::Entry,
        &started,
        None,
        &UnreachableProver,
    ));
    assert!(poll!(&mut spend).is_pending());
    let mut again = Box::pin(store.write());
    assert!(poll!(&mut again).is_pending());
    drop(held);
    assert!(poll!(&mut spend).is_pending());
    let Poll::Ready(contended) = poll!(&mut again) else {
        panic!("the lock passes on after the reservation");
    };
    assert!(contended.get_unspent_notes(id).unwrap().is_empty());
    drop(spend);
    drop(contended);
    for _ in 0..100 {
        if !store.read().await.get_unspent_notes(id).unwrap().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        store
            .read()
            .await
            .get_unspent_notes(id)
            .unwrap()
            .iter()
            .map(|note| note.nullifier)
            .collect::<Vec<_>>(),
        vec![note.nullifier]
    );
    assert!(!started.is_marked());
}

#[tokio::test]
async fn should_release_a_dropped_reservation_once_the_store_frees() {
    let sdk = fixtures::mock_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x64; 32], 0);
    let note = fixtures::note([1; 32], [0x5B; 32], 1_000_000_000_000, vec![]);
    store.write().await.save_note(id, &note).unwrap();
    let unspent = || async { store.read().await.get_unspent_notes(id).unwrap().len() };

    let (_, _, _, reservation) =
        reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
            .await
            .unwrap();
    assert_eq!(unspent().await, 0);
    let held = store.write().await;
    drop(reservation);
    drop(held);
    for _ in 0..100 {
        if unspent().await == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(unspent().await, 1);

    let (_, _, _, mut kept) =
        reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
            .await
            .unwrap();
    kept.hand_over();
    drop(kept);
    assert_eq!(unspent().await, 0);
}

#[tokio::test]
async fn should_release_the_notes_of_a_spend_dropped_during_its_anchor_fetch() {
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
    struct UnreachableProver;
    impl OrchardProver for UnreachableProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("nothing is proved")
        }
    }

    /// A loopback node that accepts connections and never answers. Dropped, even while a failed
    /// assertion unwinds, it stops accepting, closes what it accepted and joins its thread.
    struct SilentNode {
        address: std::net::SocketAddr,
        shutdown: Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl SilentNode {
        fn start() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap();
            let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = Arc::clone(&shutdown);
            let thread = std::thread::spawn(move || {
                let mut held = Vec::new();
                while !stop.load(std::sync::atomic::Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => held.push(stream),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
                drop(held);
            });
            Self {
                address,
                shutdown,
                thread: Some(thread),
            }
        }
    }
    impl Drop for SilentNode {
        fn drop(&mut self) {
            self.shutdown
                .store(true, std::sync::atomic::Ordering::Release);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    let node = SilentNode::start();
    let address = node.address;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new(AddressList::from_str(&format!("http://{address}")).unwrap())
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .with_context_provider(NoKeys)
            .build()
            .unwrap(),
    );

    let wallet_id = [0x63; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let note = fixtures::note([1; 32], [0x5A; 32], 1_000_000_000_000, vec![]);
    store.write().await.save_note(id, &note).unwrap();
    let keys = fixtures::orchard_keys(&[0x42; 64], 0);
    let started = PaymentStarted::default();

    let paid = tokio::time::timeout(
        Duration::from_millis(500),
        private_document_create_from_pool_with_metadata(
            &sdk,
            &store,
            None,
            wallet_id,
            &keys,
            0,
            PrivateDocumentAppend::ToType {
                data_contract_id: identifier(0x44),
                document_type_name: "privateContactRequest".to_string(),
                entries: vec![BinaryData::new(vec![1; 589])],
            },
            PrivateDocumentPurpose::Entry,
            &started,
            None,
            &UnreachableProver,
        ),
    )
    .await;
    assert!(paid.is_err(), "dropped during the anchor fetch: {paid:?}");
    assert!(!started.is_marked());
    let unspent = store.read().await.get_unspent_notes(id).unwrap();
    assert_eq!(
        unspent
            .iter()
            .map(|note| note.nullifier)
            .collect::<Vec<_>>(),
        vec![note.nullifier]
    );
}

/// A private contact request payment may append to other stores too. Its journal records are
/// kept for the entries DashPay's store gets, and for no other: a record of another entry is
/// never read back, so it would never be discharged.
#[test]
fn should_journal_only_the_entries_a_payment_appends_to_dashpay() {
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let target = |data_contract_id, document_type_name: &str, entry| PrivateDocumentEntriesTarget {
        data_contract_id,
        document_type_name: document_type_name.to_string(),
        bucket: 0,
        entries: vec![entry],
    };
    let appending_to = |targets| {
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_with_targets(
            targets,
            vec![action.clone(), action.clone()],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .unwrap()
    };
    let request = BinaryData::new(vec![9; 589]);
    let others = [
        target(
            SystemDataContract::KeyExchange.id(),
            "keyExchange",
            BinaryData::new(vec![1; 1_371]),
        ),
        target(
            identifier(0x44),
            "privateContactRequest",
            BinaryData::new(vec![2; 589]),
        ),
        target(
            SystemDataContract::Dashpay.id(),
            "privateNote",
            BinaryData::new(vec![3; 589]),
        ),
    ];
    let mut mixed = others.to_vec();
    mixed.insert(
        1,
        target(
            SystemDataContract::Dashpay.id(),
            "privateContactRequest",
            request.clone(),
        ),
    );

    let payment = appending_to(mixed);
    assert_eq!(private_document_commitments(&payment), Some(vec![[9; 32]]));
    let journaled: Vec<([u8; 32], [u8; 32])> = private_document_entries(&payment)
        .expect("the request's entry reads")
        .into_iter()
        .map(|entry| (entry.commitment, entry.entry_hash))
        .collect();
    assert_eq!(
        journaled,
        vec![([9; 32], Sha256::digest(request.as_slice()).into())]
    );

    let no_request = appending_to(others.to_vec());
    assert_eq!(private_document_commitments(&no_request), None);
    assert!(private_document_entries(&no_request).is_none());
}

#[tokio::test]
async fn should_mark_a_payment_started_only_once_its_record_is_saved() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x62; 32], 0);
    let transition = identity_shield_transition([0xBB; 32], 4);
    let started = PaymentStarted::default();

    let held = store.write().await;
    let save = arm_redrive_before_broadcast(
        &store,
        id,
        Some([0x78; 32]),
        [7; 32],
        vec![[2; 32]],
        &transition,
        "test spend",
        None,
        Some(&started),
        0,
    );
    let mut save = Box::pin(save);
    assert!((&mut save).now_or_never().is_none());
    drop(save);
    drop(held);
    assert!(!started.is_marked());
    assert!(store.read().await.pending_redrives(id).unwrap().is_empty());

    arm_redrive_before_broadcast(
        &store,
        id,
        Some([0x78; 32]),
        [7; 32],
        vec![[2; 32]],
        &transition,
        "test spend",
        None,
        Some(&started),
        0,
    )
    .await
    .unwrap();
    assert!(started.is_marked());
    assert_eq!(store.read().await.pending_redrives(id).unwrap().len(), 1);
}

#[tokio::test]
async fn should_save_a_spends_record_before_its_broadcast() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x61; 32], 0);
    let transition = identity_shield_transition([0xBA; 32], 3);

    let refused = arm_redrive_before_broadcast(
        &store,
        id,
        None,
        [7; 32],
        vec![[1; 32]],
        &transition,
        "test spend",
        None,
        None,
        0,
    )
    .await;
    assert_matches!(refused, Err(PlatformWalletError::ShieldedBuildError(_)));
    assert!(store.read().await.pending_redrives(id).unwrap().is_empty());

    arm_redrive_before_broadcast(
        &store,
        id,
        Some([0x77; 32]),
        [7; 32],
        vec![[1; 32]],
        &transition,
        "test spend",
        None,
        None,
        0,
    )
    .await
    .unwrap();
    let saved = store.read().await.pending_redrives(id).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].activity_id, [0x77; 32]);
    assert_eq!(saved[0].nullifiers, vec![[1; 32]]);
}

#[tokio::test]
async fn should_not_count_locally_refused_top_up_redrives_against_their_budget() {
    use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
    use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;

    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x55; 32], 0);
    let anchor = [0x78; 32];
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let top_up = StateTransition::IdentityTopUpFromShieldedPool(
        IdentityTopUpFromShieldedPoolTransition::V0(IdentityTopUpFromShieldedPoolTransitionV0 {
            identity_id: identifier(0x79),
            actions: vec![action.clone(), action],
            top_up_amount: 1_000,
            anchor,
            proof: vec![8; 64],
            binding_signature: [9; 64],
        }),
    );
    store
        .write()
        .await
        .arm_redrive(
            id,
            fixtures::redrive(
                [0x7A; 32],
                anchor,
                vec![[1; 32]],
                top_up.serialize_to_bytes().unwrap(),
            ),
        )
        .unwrap();
    let recorded = [anchor].into_iter().collect();
    let attempts = |store: &Arc<RwLock<InMemoryShieldedStore>>| {
        let store = store.clone();
        async move { store.read().await.pending_redrives(id).unwrap()[0].attempts }
    };

    let request = top_up.broadcast_request_for_state_transition().unwrap();

    let below =
        PlatformVersion::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
            .unwrap();
    let mut pinned_below = dash_sdk::SdkBuilder::new_mock()
        .with_version(below)
        .build()
        .unwrap();
    let pinned_below_handle = Arc::new(pinned_below.clone());
    for _ in 0..FIRST_TRIES + 1 {
        redrive_pending_spends(
            &pinned_below_handle,
            &store,
            None,
            id,
            &recorded,
            SPEND_ANCHOR_HEIGHT,
            &CancellationToken::new(),
        )
        .await;
    }
    assert_eq!(attempts(&store).await, 0);
    assert_eq!(pinned_below.mock().request_count(&request).await, 0);

    let mut compatible = dash_sdk::Sdk::new_mock();
    let compatible_handle = Arc::new(compatible.clone());
    redrive_pending_spends(
        &compatible_handle,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(attempts(&store).await, 1);
    assert!(compatible.mock().request_count(&request).await > 0);
}

#[tokio::test]
async fn ordinary_redrive_pass_leaves_identity_guard_untouched() {
    let sdk = fixtures::mock_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let wallet_id = [0x54; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let anchor = [0x76; 32];
    let activity_id = [0x98; 32];
    store
        .write()
        .await
        .arm_redrive(
            id,
            fixtures::redrive(
                activity_id,
                anchor,
                vec![],
                identity_shield_transition([0xBA; 32], 3)
                    .serialize_to_bytes()
                    .unwrap(),
            ),
        )
        .unwrap();
    let recorded = [anchor].into_iter().collect();

    redrive_pending_spends(
        &sdk,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;

    let retained = store.read().await.pending_redrives(id).unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].attempts, 0);
}

#[tokio::test]
async fn should_skip_pruned_exhausted_and_undecodable_redrives_keeping_each() {
    let sdk = fixtures::mock_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let wallet_id = [5u8; 32];
    let id = SubwalletId::new(wallet_id, 0);

    let rec = |activity: u8, anchor: u8, attempts: u32| PendingRedrive {
        attempts,
        ..fixtures::redrive(
            [activity; 32],
            [anchor; 32],
            vec![[activity ^ 0xFF; 32]],
            vec![0xDE, 0xAD],
        )
    };
    {
        let mut guard = store.write().await;
        guard.arm_redrive(id, rec(1, 10, 0)).unwrap();
        guard.arm_redrive(id, rec(2, 11, FIRST_TRIES)).unwrap();
        guard.arm_redrive(id, rec(3, 12, 0)).unwrap();
    }
    let recorded: std::collections::HashSet<[u8; 32]> =
        [[11u8; 32], [12u8; 32]].into_iter().collect();

    redrive_pending_spends(
        &sdk,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;

    let left = store.read().await.pending_redrives(id).unwrap();
    let ids: Vec<[u8; 32]> = left.iter().map(|r| r.activity_id).collect();
    assert!(ids.contains(&[1u8; 32]));
    assert!(ids.contains(&[2u8; 32]));
    assert!(ids.contains(&[3u8; 32]));
    assert_eq!(left.iter().map(|r| r.attempts).max(), Some(FIRST_TRIES));
}

#[tokio::test]
async fn should_not_rebroadcast_a_record_retired_after_the_pass_read_it() {
    use std::task::{Context, Waker};

    let mut sdk = dash_sdk::Sdk::new_mock();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x5D; 32], 0);
    let anchor = [0x6D; 32];
    let earlier = identity_shield_transition([0xA1; 32], 3);
    let retired = identity_shield_transition([0xA2; 32], 4);
    let record = |activity: u8, transition: &StateTransition| {
        fixtures::redrive(
            [activity; 32],
            anchor,
            vec![[activity ^ 0xFF; 32]],
            transition.serialize_to_bytes().unwrap(),
        )
    };
    {
        let mut guard = store.write().await;
        guard.arm_redrive(id, record(1, &earlier)).unwrap();
        guard.arm_redrive(id, record(2, &retired)).unwrap();
    }
    let recorded: std::collections::HashSet<[u8; 32]> = [anchor].into_iter().collect();
    let sdk_handle = Arc::new(sdk.clone());
    let cancel = CancellationToken::new();

    let mut cx = Context::from_waker(Waker::noop());
    let held = store.read().await;
    let mut pass = Box::pin(redrive_pending_spends(
        &sdk_handle,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &cancel,
    ));
    assert!(pass.as_mut().poll(&mut cx).is_pending());
    let mut retire = Box::pin(async {
        store
            .write()
            .await
            .retire_undelivered_spend(id, &[2; 32], &[])
    });
    assert!(retire.as_mut().poll(&mut cx).is_pending());
    drop(held);
    let ((), retirement) = tokio::join!(pass, retire);
    assert!(retirement.unwrap());

    let request =
        |transition: &StateTransition| transition.broadcast_request_for_state_transition().unwrap();
    assert!(sdk.mock().request_count(&request(&earlier)).await > 0);
    assert_eq!(sdk.mock().request_count(&request(&retired)).await, 0);
    let left = store.read().await.pending_redrives(id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].activity_id, [1; 32]);
    assert_eq!(left[0].attempts, 1);
}

/// The attempts a record has once its first re-broadcasts are used up.
const FIRST_TRIES: u32 = MAX_REBROADCASTS as u32;

const SPEND_ANCHOR: [u8; 32] = [0x6E; 32];
const SPEND_ANCHOR_HEIGHT: u64 = 5;

const CREATED_IDENTITY: [u8; 32] = [0x33; 32];

fn spend_action() -> SerializedAction {
    SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    }
}

fn spend_note() -> ShieldedNote {
    fixtures::note([1; 32], [0x5C; 32], 1_000_000_000_000, vec![])
}

/// The note-consuming spends, by the code that saves, broadcasts and
/// waits for them.
#[derive(Clone, Copy, Debug)]
enum SpendPath {
    Shared,
    IdentityCreate,
}

impl SpendPath {
    fn transition(self) -> StateTransition {
        match self {
            Self::Shared => ShieldedTransferTransitionV0 {
                actions: vec![spend_action(), spend_action()],
                value_balance: 1_000,
                anchor: SPEND_ANCHOR,
                proof: vec![8; 64],
                binding_signature: [9; 64],
            }
            .into(),
            Self::IdentityCreate => IdentityCreateFromShieldedPoolTransitionV0 {
                public_keys: vec![],
                denomination: 1_000_000,
                actions: vec![spend_action(), spend_action()],
                anchor: SPEND_ANCHOR,
                proof: vec![8; 64],
                binding_signature: [9; 64],
                send_to_address_on_creation_failure: PlatformAddress::P2pkh([7; 20]),
                identity_id: Identifier::from(CREATED_IDENTITY),
            }
            .into(),
        }
    }

    async fn broadcast(
        self,
        sdk: &Arc<dash_sdk::Sdk>,
        spend: &mut ReservedSpend,
        id: SubwalletId,
    ) -> Result<(), SpendFailure> {
        let transition = self.transition();
        let fee_kind = match self {
            Self::Shared => ShieldedFeeKind::Base,
            Self::IdentityCreate => ShieldedFeeKind::IdentityCreate { num_keys: 0 },
        };
        let fee = fee_kind
            .compute(spend.notes.len().max(SPEND_MIN_ACTIONS), sdk.version())
            .unwrap();
        let tx_len = transition.serialize_to_bytes().unwrap().len();
        let fee = with_archive(fee, tx_len, sdk.version()).unwrap();
        let dispatch_check = DispatchCheck {
            tx_len,
            sdk,
            platform_version: sdk.version(),
            fee_kind,
            note_count: spend.notes.len(),
            selected_fee: fee,
            built_fee: fee,
            expected_plan: None,
        };
        match self {
            Self::Shared => broadcast_shielded_spend_with_redrive(
                sdk,
                &dispatch_check,
                &spend.store,
                None,
                None,
                id,
                &spend.entry,
                SPEND_ANCHOR,
                SPEND_ANCHOR_HEIGHT,
                &spend.notes,
                &mut spend.reservation,
                &transition,
                "transfer",
                WriteStep::ShieldedTransfer,
                SpendResultWait::ExecutionProved,
                None,
            )
            .await
            .map(|_| ()),
            Self::IdentityCreate => broadcast_identity_create_with_redrive(
                sdk,
                &spend.store,
                None,
                None,
                id,
                &spend.entry,
                SPEND_ANCHOR,
                SPEND_ANCHOR_HEIGHT,
                &spend.notes,
                &mut spend.reservation,
                &transition,
                Identifier::from(CREATED_IDENTITY),
                BTreeMap::new(),
                fee,
                sdk.version(),
            )
            .await
            .map(|_| ()),
        }
    }

    async fn settle(
        self,
        spend: ReservedSpend,
        wallet_id: WalletId,
        id: SubwalletId,
        failure: SpendFailure,
    ) -> PlatformWalletError {
        let ReservedSpend {
            store,
            reservation,
            entry,
            ..
        } = spend;
        match self {
            Self::Shared => {
                settle_failed_spend(
                    &store,
                    None,
                    wallet_id,
                    id,
                    &entry,
                    reservation,
                    "transfer",
                    failure,
                )
                .await
            }
            Self::IdentityCreate => identity_create_failure(
                settle_failed_spend(
                    &store,
                    None,
                    wallet_id,
                    id,
                    &entry,
                    reservation,
                    IDENTITY_CREATE_OPERATION,
                    failure,
                )
                .await,
                Some(Identifier::from(CREATED_IDENTITY)),
            ),
        }
    }

    fn reads_unconfirmed(self, error: &PlatformWalletError) -> bool {
        match self {
            Self::Shared => matches!(
                error,
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "transfer",
                    ..
                }
            ),
            Self::IdentityCreate => matches!(
                error,
                PlatformWalletError::ShieldedBroadcastUnconfirmed { identity_id, .. }
                    if *identity_id == Identifier::from(CREATED_IDENTITY)
            ),
        }
    }
}

/// A spend right before it saves its record: its note reserved in a
/// file-backed store, and its pending activity entry recorded.
struct ReservedSpend {
    store: Arc<RwLock<FileBackedShieldedStore>>,
    notes: Vec<ShieldedNote>,
    reservation: NoteReservation<FileBackedShieldedStore>,
    entry: Option<ShieldedActivityEntry>,
}

impl ReservedSpend {
    async fn at(path: &std::path::Path, id: SubwalletId, activity_id: [u8; 32]) -> Self {
        let sdk = fixtures::mock_sdk();
        let store = Arc::new(RwLock::new(fixtures::open_store(path)));
        store.write().await.save_note(id, &spend_note()).unwrap();
        let (notes, _, _, reservation) =
            reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
                .await
                .unwrap();
        let entry = pending_entry(activity_id);
        store.write().await.save_activity(id, &entry).unwrap();
        Self {
            store,
            notes,
            reservation,
            entry: Some(entry),
        }
    }
}

fn refuse_record_saves(path: &std::path::Path) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_redrive_insert BEFORE INSERT ON \
             shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected'); END;",
        )
        .unwrap();
}

/// One redrive pass over the wallet saved at `path`, opened as after a restart, against `sdk`
/// with SPEND_ANCHOR recorded at `proven_height`. Returns how often `transition` was sent, the
/// record the pass left, read back from the file, and the notes free to spend.
async fn redrive_pass_after_restart(
    path: &std::path::Path,
    id: SubwalletId,
    mut sdk: dash_sdk::Sdk,
    transition: &StateTransition,
    recorded: &std::collections::HashSet<[u8; 32]>,
    proven_height: u64,
) -> (usize, PendingRedrive, usize) {
    let request = transition.broadcast_request_for_state_transition().unwrap();
    let before = sdk.mock().request_count(&request).await;
    let handle = Arc::new(sdk.clone());
    let store = Arc::new(RwLock::new(restarted_store(path, id)));
    redrive_pending_spends(
        &handle,
        &store,
        None,
        id,
        recorded,
        proven_height,
        &CancellationToken::new(),
    )
    .await;
    drop(store);
    let reopened = restarted_store(path, id);
    let mut records = reopened.pending_redrives(id).unwrap();
    assert_eq!(records.len(), 1, "the record stays");
    let sent = sdk.mock().request_count(&request).await - before;
    (
        sent,
        records.remove(0),
        reopened.get_unspent_notes(id).unwrap().len(),
    )
}

/// The refusal a new network gives while its pool holds too few notes: it ends by itself, later
/// than the first tries.
fn pool_too_small() -> ConsensusError {
    ConsensusError::StateError(StateError::InsufficientPoolNotesError(
        InsufficientPoolNotesError::new(3, 250),
    ))
}

#[tokio::test]
async fn should_send_a_spend_refused_past_its_first_tries_again_until_a_node_accepts_it() {
    let id = SubwalletId::new([0x7E; 32], 0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let (transition, record) = saved_transfer(0, None);
    restarted_store(&path, id)
        .arm_redrive(id, record.clone())
        .unwrap();
    let recorded = [SPEND_ANCHOR].into_iter().collect();
    let refill = SPEND_ANCHOR_HEIGHT + REBROADCAST_REFILL_BLOCKS;
    let refusing = || sdk_refusing(&transition, &pool_too_small());
    let pass =
        |sdk, height| redrive_pass_after_restart(&path, id, sdk, &transition, &recorded, height);

    for attempt in 1..=FIRST_TRIES {
        let (sent, left, free) = pass(refusing(), SPEND_ANCHOR_HEIGHT).await;
        assert!(sent > 0, "try {attempt}");
        assert_eq!((left.attempts, free), (attempt, 0));
    }
    for height in [SPEND_ANCHOR_HEIGHT, refill - 1] {
        let (sent, left, free) = pass(refusing(), height).await;
        assert_eq!(sent, 0, "its first tries are used up at {height}");
        assert_eq!((left.attempts, free), (FIRST_TRIES, 0));
    }

    let (sent, left, free) = pass(refusing(), refill).await;
    assert!(sent > 0, "still refused, sent once for the next blocks");
    assert_eq!((left.attempts, free), (FIRST_TRIES + 1, 0));
    let (sent, ..) = pass(refusing(), refill).await;
    assert_eq!(sent, 0, "once per stretch of blocks");

    let later = refill + REBROADCAST_REFILL_BLOCKS;
    let (sent, left, free) = pass(sdk_accepting(&transition), later).await;
    assert_eq!(sent, 1, "accepted once the refusal ended");
    assert_eq!((left.attempts, free), (FIRST_TRIES + 2, 0));
    assert_eq!(
        left,
        PendingRedrive {
            attempts: left.attempts,
            ..record
        },
        "every try sent the bytes that were signed first"
    );

    let mut store = restarted_store(&path, id);
    assert!(store.mark_spent(id, &spend_note().nullifier).unwrap());
    drop(store);
    assert!(fixtures::open_store(&path)
        .pending_redrives(id)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn should_send_a_spend_an_earlier_version_gave_up_on_again() {
    let id = SubwalletId::new([0x7F; 32], 0);
    let recorded = [SPEND_ANCHOR].into_iter().collect();
    for attempts in [FIRST_TRIES, FIRST_TRIES + 4] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let (transition, record) = saved_transfer(attempts, None);
        restarted_store(&path, id).arm_redrive(id, record).unwrap();
        let blocks = REBROADCAST_REFILL_BLOCKS * u64::from(attempts - FIRST_TRIES + 1);
        let pass = |height| {
            redrive_pass_after_restart(
                &path,
                id,
                sdk_accepting(&transition),
                &transition,
                &recorded,
                height,
            )
        };

        let (sent, left, _) = pass(SPEND_ANCHOR_HEIGHT + blocks - 1).await;
        assert_eq!((sent, left.attempts), (0, attempts));
        let (sent, left, free) = pass(SPEND_ANCHOR_HEIGHT + blocks).await;
        assert_eq!((sent, left.attempts, free), (1, attempts + 1, 0));
    }
}

#[tokio::test]
async fn should_send_a_spend_once_for_all_the_blocks_a_wallet_was_away() {
    let id = SubwalletId::new([0x80; 32], 0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let (transition, record) = saved_transfer(FIRST_TRIES, None);
    restarted_store(&path, id).arm_redrive(id, record).unwrap();
    let recorded = [SPEND_ANCHOR].into_iter().collect();
    let height = SPEND_ANCHOR_HEIGHT + 7 * REBROADCAST_REFILL_BLOCKS;

    let mut sent = 0;
    for _ in 0..3 {
        let (sent_now, left, free) = redrive_pass_after_restart(
            &path,
            id,
            sdk_accepting(&transition),
            &transition,
            &recorded,
            height,
        )
        .await;
        sent += sent_now;
        assert_eq!((left.attempts, free), (FIRST_TRIES + 7, 0));
    }
    assert_eq!(sent, 1);
}

#[tokio::test]
async fn should_send_nothing_once_the_anchor_is_pruned_or_the_notes_are_seen_spent() {
    let id = SubwalletId::new([0x81; 32], 0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let (transition, record) = saved_transfer(FIRST_TRIES, None);
    restarted_store(&path, id).arm_redrive(id, record).unwrap();
    let height = SPEND_ANCHOR_HEIGHT + 5 * REBROADCAST_REFILL_BLOCKS;

    let without_the_anchor = [[0x01; 32]].into_iter().collect();
    let (sent, left, free) = redrive_pass_after_restart(
        &path,
        id,
        sdk_accepting(&transition),
        &transition,
        &without_the_anchor,
        height,
    )
    .await;
    assert_eq!(
        (sent, left.attempts),
        (0, FIRST_TRIES),
        "its anchor is pruned"
    );
    assert_eq!(free, 0, "only the prune backstop frees the note");

    let mut store = restarted_store(&path, id);
    assert!(store.mark_spent(id, &spend_note().nullifier).unwrap());
    let store = Arc::new(RwLock::new(store));
    let mut sdk = sdk_accepting(&transition);
    let handle = Arc::new(sdk.clone());
    let recorded = [SPEND_ANCHOR].into_iter().collect();
    redrive_pending_spends(
        &handle,
        &store,
        None,
        id,
        &recorded,
        height,
        &CancellationToken::new(),
    )
    .await;
    let request = transition.broadcast_request_for_state_transition().unwrap();
    assert_eq!(sdk.mock().request_count(&request).await, 0);
}

fn restarted_store(path: &std::path::Path, id: SubwalletId) -> FileBackedShieldedStore {
    let mut store = fixtures::open_store(path);
    store.save_note(id, &spend_note()).unwrap();
    store
}

async fn spendable_and_status(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    id: SubwalletId,
    activity_id: &[u8; 32],
) -> (usize, ShieldedActivityStatus) {
    let store = store.read().await;
    (
        store.get_unspent_notes(id).unwrap().len(),
        store
            .get_activity_by_entry_id(id, activity_id)
            .unwrap()
            .unwrap()
            .status,
    )
}

#[tokio::test]
async fn should_restore_a_spend_that_exited_between_its_broadcast_and_its_result() {
    use std::task::{Context, Waker};

    let mut sdk = dash_sdk::Sdk::new_mock();
    let sdk_handle = Arc::new(sdk.clone());
    let id = SubwalletId::new([0x71; 32], 0);
    let activity_id = [0x7A; 32];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let ReservedSpend {
        store,
        notes,
        mut reservation,
        entry,
    } = ReservedSpend::at(&path, id, activity_id).await;
    let transition = SpendPath::Shared.transition();
    let signed = transition.serialize_to_bytes().unwrap();

    let mut cx = Context::from_waker(Waker::noop());
    let mut spend = Box::pin(save_spend_then_broadcast(
        &store,
        None,
        None,
        id,
        &entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &notes,
        &mut reservation,
        &transition,
        "transfer",
        None,
        None,
        || Ok(()),
        || {
            let durable = FileBackedShieldedStore::open_file_view(&path, 100).unwrap();
            let saved = durable.pending_redrives(id).unwrap();
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0].st_bytes, signed);
            std::future::pending::<Result<(), SpendFailure>>()
        },
    ));
    assert!(spend.as_mut().poll(&mut cx).is_pending());
    drop(spend);
    drop(reservation);
    assert!(store.read().await.get_unspent_notes(id).unwrap().is_empty());
    drop(store);

    let restarted = Arc::new(RwLock::new(restarted_store(&path, id)));
    {
        let store = restarted.read().await;
        assert!(store.get_unspent_notes(id).unwrap().is_empty());
        let saved = store.pending_redrives(id).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].st_bytes, signed);
        assert_eq!(saved[0].nullifiers, vec![spend_note().nullifier]);
        assert_eq!(saved[0].anchor, SPEND_ANCHOR);
        assert_eq!(saved[0].anchor_height, Some(SPEND_ANCHOR_HEIGHT));
        assert_eq!(saved[0].attempts, 0);
    }

    let recorded = [SPEND_ANCHOR].into_iter().collect();
    redrive_pending_spends(
        &sdk_handle,
        &restarted,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;
    let request = transition.broadcast_request_for_state_transition().unwrap();
    assert!(sdk.mock().request_count(&request).await > 0);
    assert_eq!(
        restarted.read().await.pending_redrives(id).unwrap()[0].attempts,
        1
    );

    assert!(restarted
        .write()
        .await
        .mark_spent(id, &spend_note().nullifier)
        .unwrap());
    drop(restarted);
    assert!(fixtures::open_store(&path)
        .pending_redrives(id)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn should_release_a_failed_spend_s_notes_only_when_its_transition_cannot_execute() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let wallet_id = [0x72; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7B; 32];
    let transition = SpendPath::Shared.transition();
    let never_delivered = || SpendFailure {
        error: PlatformWalletError::ShieldedBroadcastFailed("no address".to_string()),
        never_delivered: true,
    };
    for outcome in [
        "never delivered",
        "never delivered, re-broadcast claimed",
        "unconfirmed",
        "failed after its record was saved",
        "its record could not be saved",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        if outcome == "its record could not be saved" {
            refuse_record_saves(&path);
        }
        let dispatched = AtomicBool::new(false);
        let store = Arc::clone(&spend.store);
        let result: Result<(), SpendFailure> = save_spend_then_broadcast(
            &spend.store,
            None,
            None,
            id,
            &spend.entry,
            SPEND_ANCHOR,
            SPEND_ANCHOR_HEIGHT,
            &spend.notes,
            &mut spend.reservation,
            &transition,
            "transfer",
            None,
            None,
            || Ok(()),
            || async {
                dispatched.store(true, Ordering::SeqCst);
                Err(match outcome {
                    "never delivered" => never_delivered(),
                    "never delivered, re-broadcast claimed" => {
                        store
                            .write()
                            .await
                            .set_redrive_attempts(id, &activity_id, 1)
                            .unwrap();
                        never_delivered()
                    }
                    "unconfirmed" => PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "transfer",
                        reason: "the result wait timed out".to_string(),
                        refusal: None,
                    }
                    .into(),
                    _ => PlatformWalletError::ShieldedBuildError(
                        "its proved result did not read".to_string(),
                    )
                    .into(),
                })
            },
        )
        .await;
        let failure = result.unwrap_err();
        let settled = SpendPath::Shared
            .settle(spend, wallet_id, id, failure)
            .await;
        let (spendable, status) = spendable_and_status(&store, id, &activity_id).await;
        drop(store);
        let saved = fixtures::open_store(&path).pending_redrives(id).unwrap();
        match outcome {
            "never delivered" => {
                assert_matches!(
                    settled,
                    PlatformWalletError::ShieldedBroadcastFailed(_),
                    "{outcome}: {settled:?}"
                );
                assert_eq!(spendable, 1, "{outcome}: the notes are released");
                assert!(saved.is_empty(), "{outcome}: the record is retired");
                assert_eq!(status, ShieldedActivityStatus::Failed, "{outcome}");
            }
            "its record could not be saved" => {
                assert_matches!(
                    settled,
                    PlatformWalletError::ShieldedStoreError(_),
                    "{outcome}: {settled:?}"
                );
                assert!(!dispatched.load(Ordering::SeqCst));
                assert_eq!(spendable, 1, "{outcome}: the notes are released");
                assert!(saved.is_empty(), "{outcome}");
                assert_eq!(status, ShieldedActivityStatus::Failed, "{outcome}");
            }
            _ => {
                assert!(
                    SpendPath::Shared.reads_unconfirmed(&settled),
                    "{outcome}: {settled:?}"
                );
                assert_eq!(spendable, 0, "{outcome}: the notes stay reserved");
                assert_eq!(saved.len(), 1, "{outcome}: the record stays");
                assert_eq!(status, ShieldedActivityStatus::Pending, "{outcome}");
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn should_keep_a_spend_that_may_have_reached_a_node_until_it_resolves() {
    let wallet_id = [0x73; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7C; 32];
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let mut sdk = dash_sdk::Sdk::new_mock();
        let sdk_handle = Arc::new(sdk.clone());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        let transition = spend_path.transition();
        let request = transition.broadcast_request_for_state_transition().unwrap();

        let failure = spend_path
            .broadcast(&sdk_handle, &mut spend, id)
            .await
            .unwrap_err();
        assert!(!failure.never_delivered, "{spend_path:?}");
        let dispatches = sdk.mock().request_count(&request).await;
        assert!(dispatches > 0, "{spend_path:?}: it was dispatched");
        let store = Arc::clone(&spend.store);
        let settled = spend_path.settle(spend, wallet_id, id, failure).await;
        assert!(
            spend_path.reads_unconfirmed(&settled),
            "{spend_path:?}: {settled:?}"
        );
        assert_eq!(
            spendable_and_status(&store, id, &activity_id).await,
            (0, ShieldedActivityStatus::Pending),
            "{spend_path:?}: the notes stay reserved, the row pending"
        );
        drop(store);

        assert_retained_after_fee_change(&path, id, &transition).await;
        let restarted = Arc::new(RwLock::new(restarted_store(&path, id)));
        {
            let store = restarted.read().await;
            assert!(
                store.get_unspent_notes(id).unwrap().is_empty(),
                "{spend_path:?}: the reservation is restored from the record"
            );
            let saved = store.pending_redrives(id).unwrap();
            assert_eq!(saved.len(), 1, "{spend_path:?}");
            assert_eq!(
                saved[0].spend_context.map(|context| context.planned_fee),
                Some(
                    with_archive(
                        match spend_path {
                            SpendPath::Shared => ShieldedFeeKind::Base,
                            SpendPath::IdentityCreate =>
                                ShieldedFeeKind::IdentityCreate { num_keys: 0 },
                        }
                        .compute(SPEND_MIN_ACTIONS, sdk_handle.version())
                        .unwrap(),
                        saved[0].st_bytes.len(),
                        sdk_handle.version()
                    )
                    .unwrap()
                )
            );
            assert_eq!(
                saved[0].st_bytes,
                transition.serialize_to_bytes().unwrap(),
                "{spend_path:?}: the exact signed transition"
            );
        }
        let recorded = [SPEND_ANCHOR].into_iter().collect();
        redrive_pending_spends(
            &sdk_handle,
            &restarted,
            None,
            id,
            &recorded,
            SPEND_ANCHOR_HEIGHT,
            &CancellationToken::new(),
        )
        .await;
        assert!(
            sdk.mock().request_count(&request).await > dispatches,
            "{spend_path:?}: the redrive pass re-broadcasts it"
        );
        assert!(restarted
            .write()
            .await
            .mark_spent(id, &spend_note().nullifier)
            .unwrap());
        assert!(
            restarted
                .read()
                .await
                .pending_redrives(id)
                .unwrap()
                .is_empty(),
            "{spend_path:?}: resolved once its nullifier is seen spent"
        );
    }
}

#[tokio::test]
async fn should_retire_the_record_of_a_spend_that_never_left_the_wallet() {
    let wallet_id = [0x74; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7D; 32];
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let sdk = Arc::new(sdk_without_addresses());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;

        let failure = spend_path
            .broadcast(&sdk, &mut spend, id)
            .await
            .unwrap_err();
        assert!(
            failure.never_delivered,
            "{spend_path:?}: {:?}",
            failure.error
        );
        let store = Arc::clone(&spend.store);
        assert_eq!(
            store.read().await.pending_redrives(id).unwrap().len(),
            1,
            "{spend_path:?}: its record was saved before its dispatch"
        );
        let settled = spend_path.settle(spend, wallet_id, id, failure).await;
        assert_matches!(
            settled,
            PlatformWalletError::ShieldedBroadcastFailed(_),
            "{spend_path:?}: {settled:?}"
        );
        assert_eq!(
            spendable_and_status(&store, id, &activity_id).await,
            (1, ShieldedActivityStatus::Failed),
            "{spend_path:?}: the notes are free, the row failed"
        );
        drop(store);
        assert!(
            fixtures::open_store(&path)
                .pending_redrives(id)
                .unwrap()
                .is_empty(),
            "{spend_path:?}: no record is left"
        );
    }
}

#[tokio::test]
async fn should_not_dispatch_a_spend_whose_record_cannot_be_saved() {
    let wallet_id = [0x75; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7E; 32];
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let mut sdk = dash_sdk::Sdk::new_mock();
        let sdk_handle = Arc::new(sdk.clone());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        refuse_record_saves(&path);

        let failure = spend_path
            .broadcast(&sdk_handle, &mut spend, id)
            .await
            .unwrap_err();
        assert_matches!(
            failure.error,
            PlatformWalletError::ShieldedStoreError(_),
            "{spend_path:?}: {:?}",
            failure.error
        );
        let request = spend_path
            .transition()
            .broadcast_request_for_state_transition()
            .unwrap();
        assert_eq!(
            sdk.mock().request_count(&request).await,
            0,
            "{spend_path:?}: nothing was dispatched"
        );
        let store = Arc::clone(&spend.store);
        let settled = spend_path.settle(spend, wallet_id, id, failure).await;
        assert_matches!(
            settled,
            PlatformWalletError::ShieldedStoreError(_),
            "{spend_path:?}: {settled:?}"
        );
        assert_eq!(
            spendable_and_status(&store, id, &activity_id).await,
            (1, ShieldedActivityStatus::Failed),
            "{spend_path:?}: the notes are free, the row failed"
        );
    }
}

fn shield_transition() -> StateTransition {
    ShieldTransitionV0 {
        inputs: BTreeMap::from([(SHIELD_INPUT, (SHIELD_NONCE, 2_000_000))]),
        actions: vec![spend_action(), spend_action()],
        amount: 1_000_000,
        anchor: SPEND_ANCHOR,
        proof: vec![8; 64],
        binding_signature: [9; 64],
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        user_fee_increase: 0,
        input_witnesses: vec![],
    }
    .into()
}

fn unavailable() -> dash_sdk::Error {
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_grpc::tonic::{Code, Status};

    dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
        Status::new(Code::Unavailable, "test"),
    )))
}

fn nonce_verdict(on_the_wait: bool) -> dash_sdk::Error {
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;

    let verdict = ConsensusError::StateError(StateError::AddressInvalidNonceError(
        AddressInvalidNonceError::new(PlatformAddress::P2pkh([7; 20]), 1, 2),
    ));
    if on_the_wait {
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: 1,
            message: "rejected".to_string(),
            cause: Some(verdict),
            receipt: None,
            state_around_block: None,
        })
    } else {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(verdict)))
    }
}

fn wait_timeout() -> dash_sdk::Error {
    dash_sdk::Error::TimeoutReached(Duration::from_secs(80), "waiting".to_string())
}

const SHIELD_INPUT: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
const SHIELD_NONCE: AddressNonce = 1;

fn shield_inputs() -> BTreeMap<PlatformAddress, (AddressNonce, Credits)> {
    shield_transition().inputs().unwrap().clone()
}

fn input_snapshot(nonce: Option<AddressNonce>) -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedAddressInfos(BTreeMap::from([(
        SHIELD_INPUT,
        nonce.map(|nonce| (nonce, 1_000_000)),
    )]))
}

/// What a shield's wait returns: its proved inputs, and the receipt when the node sent one.
fn waited(
    value: StateTransitionProofResult,
    receipt: Option<VerifiedTransactionReceipt>,
) -> TypedWaitResult<StateTransitionProofResult> {
    TypedWaitResult {
        value,
        guarantee: StateTransitionProofGuarantee::AffectedState,
        owner_balance: None,
        metadata: ResponseMetadata::default(),
        receipt,
        state_before_block: StateBeforeBlockVerification::NotInResponse,
    }
}

async fn recorded_shield(
    id: SubwalletId,
    activity_id: [u8; 32],
) -> (
    Arc<RwLock<InMemoryShieldedStore>>,
    Option<ShieldedActivityEntry>,
) {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let entry = pending_entry(activity_id);
    store.write().await.save_activity(id, &entry).unwrap();
    (store, Some(entry))
}

async fn shield_status(
    store: &Arc<RwLock<InMemoryShieldedStore>>,
    id: SubwalletId,
    activity_id: &[u8; 32],
) -> ShieldedActivityStatus {
    store
        .read()
        .await
        .get_activity_by_entry_id(id, activity_id)
        .unwrap()
        .unwrap()
        .status
}

#[tokio::test]
async fn should_report_a_shield_unconfirmed_once_a_dispatch_may_have_reached_a_node() {
    let wallet_id = [0x76; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7F; 32];
    let cases = [
        (
            "a node refused the broadcast, the wait timed out",
            BroadcastDelivery::MaybeDelivered(unavailable()),
            wait_timeout(),
        ),
        (
            "the broadcast was answered with a consensus verdict",
            BroadcastDelivery::MaybeDelivered(nonce_verdict(false)),
            wait_timeout(),
        ),
        (
            "admitted, the wait was answered with a consensus verdict",
            BroadcastDelivery::Admitted,
            nonce_verdict(true),
        ),
        (
            "admitted, the wait timed out",
            BroadcastDelivery::Admitted,
            wait_timeout(),
        ),
    ];
    for (case, delivery, wait_error) in cases {
        let (store, entry) = recorded_shield(id, activity_id).await;
        let broadcast_answer = match &delivery {
            BroadcastDelivery::MaybeDelivered(e) => Some(e.to_string()),
            _ => None,
        };
        let settled = settle_shield(
            &store,
            None,
            wallet_id,
            id,
            &entry,
            &shield_inputs(),
            delivery.into(),
            |e: &dash_sdk::Error| e.to_string(),
            || std::future::ready(Err(wait_error)),
        )
        .await;
        let Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "shield",
            reason,
            ..
        }) = settled
        else {
            panic!("{case}: {settled:?}");
        };
        if let Some(answer) = broadcast_answer {
            assert!(reason.contains(&answer), "{case}: {reason}");
        }
        assert_eq!(
            shield_status(&store, id, &activity_id).await,
            ShieldedActivityStatus::Pending,
            "{case}"
        );
    }
}

#[tokio::test]
async fn should_report_a_shield_failed_only_when_nothing_was_sent() {
    use std::cell::Cell;

    let wallet_id = [0x77; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x80; 32];
    let (store, entry) = recorded_shield(id, activity_id).await;
    let waited = Cell::new(false);
    let settled = settle_shield(
        &store,
        None,
        wallet_id,
        id,
        &entry,
        &shield_inputs(),
        BroadcastDelivery::NeverDelivered(dash_sdk::Error::DapiClientError(
            DapiClientError::NoAvailableAddresses,
        ))
        .into(),
        |e: &dash_sdk::Error| e.to_string(),
        || {
            waited.set(true);
            std::future::ready(Err(wait_timeout()))
        },
    )
    .await;
    assert_matches!(
        settled,
        Err(PlatformWalletError::ShieldedBroadcastFailed(_))
    );
    assert!(!waited.get());
    assert_eq!(
        shield_status(&store, id, &activity_id).await,
        ShieldedActivityStatus::Failed
    );
}

#[tokio::test]
async fn should_accept_a_shield_whose_inputs_read_spent_and_leave_its_row_to_the_scan() {
    let wallet_id = [0x78; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x81; 32];
    for (delivery, proved_nonce) in [
        (BroadcastDelivery::Admitted, SHIELD_NONCE),
        (BroadcastDelivery::Admitted, SHIELD_NONCE + 1),
        (
            BroadcastDelivery::MaybeDelivered(unavailable()),
            SHIELD_NONCE,
        ),
        (
            BroadcastDelivery::MaybeDelivered(nonce_verdict(false)),
            SHIELD_NONCE,
        ),
    ] {
        let (store, entry) = recorded_shield(id, activity_id).await;
        let shielded = settle_shield(
            &store,
            None,
            wallet_id,
            id,
            &entry,
            &shield_inputs(),
            delivery.into(),
            |e: &dash_sdk::Error| e.to_string(),
            || std::future::ready(Ok(waited(input_snapshot(Some(proved_nonce)), None))),
        )
        .await
        .unwrap();
        // The shield hands back what its wait established, whole, beside nothing.
        assert_eq!(
            shielded,
            Written::waited(
                WriteStep::Shield,
                waited(input_snapshot(Some(proved_nonce)), None)
            )
            .map(drop),
            "nonce {proved_nonce}"
        );
        assert_eq!(
            shield_status(&store, id, &activity_id).await,
            ShieldedActivityStatus::Pending,
            "nonce {proved_nonce}"
        );
    }
}

/// A payout names its own step, so no caller of the shared spend can report a transfer as a
/// withdrawal: each kind of payout has its own, and they are the four steps of a note spend.
#[test]
fn should_read_the_step_of_a_payout_off_the_payout() {
    let recipient = OrchardAddress::from_raw_bytes(
        &fixtures::orchard_keys(&[0x43; 64], 0)
            .default_address
            .to_raw_address_bytes(),
    )
    .unwrap();
    let core_address = dashcore::Address::dummy(Network::Testnet, 1);
    let steps = [
        Payout::IdentityTopUp(identifier(1)).step(),
        Payout::Transfer {
            recipient,
            memo: [0; 36],
        }
        .step(),
        Payout::Unshield(PlatformAddress::P2pqkh([8; 32])).step(),
        Payout::Withdrawal {
            address: &core_address,
            core_fee_per_byte: 1,
        }
        .step(),
    ];
    assert_eq!(
        steps,
        [
            WriteStep::IdentityTopUpFromShieldedPool,
            WriteStep::ShieldedTransfer,
            WriteStep::Unshield,
            WriteStep::ShieldedWithdrawal,
        ]
    );
}

/// A shield pays what Platform metered, which only the receipt of its execution proves
/// (dashpay/platform#7749: 247,522,910 credits, where the wallet computed 241,181,750). Its row has
/// no fee until then, and none without a receipt or with one that proves no execution.
#[tokio::test]
async fn should_give_a_shield_the_fee_its_receipt_proves_and_no_other() {
    let id = SubwalletId::new([0x78; 32], 0);
    let activity_id = [0x86; 32];
    const CHARGED: i64 = 247_522_910;
    let receipt = |code, gas_used| {
        Some(VerifiedTransactionReceipt {
            block_height: 2702,
            code,
            gas_used,
        })
    };
    for (case, receipt, expected) in [
        ("executed", receipt(0, CHARGED), Some(CHARGED as Credits)),
        ("no receipt", None, None),
        ("refused, and charged for it", receipt(1, CHARGED), None),
        ("not an amount of credits", receipt(0, -1), None),
    ] {
        for scanned_at in [None, Some(2703)] {
            let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
            let pending = ShieldedActivityEntry {
                fee: None,
                ..pending_entry(activity_id)
            };
            store.write().await.save_activity(id, &pending).unwrap();
            let (host, persister) = host_for(id);
            settle_shield(
                &store,
                Some(&persister),
                id.wallet_id,
                id,
                &Some(pending.clone()),
                &shield_inputs(),
                BroadcastDelivery::Admitted.into(),
                |e: &dash_sdk::Error| e.to_string(),
                || async {
                    // A scan may confirm the row while the result is waited for.
                    if let Some(height) = scanned_at {
                        let confirmed =
                            with_status(&pending, ShieldedActivityStatus::Confirmed, Some(height));
                        store.write().await.save_activity(id, &confirmed).unwrap();
                    }
                    Ok(waited(input_snapshot(Some(SHIELD_NONCE)), receipt))
                },
            )
            .await
            .unwrap();

            let row = store
                .read()
                .await
                .get_activity_by_entry_id(id, &activity_id)
                .unwrap()
                .unwrap();
            assert_eq!(row.fee, expected, "{case}, scanned at {scanned_at:?}");
            assert_eq!(row.block_height, scanned_at, "{case}: the scan's height");
            assert_eq!(
                row.status,
                match scanned_at {
                    Some(_) => ShieldedActivityStatus::Confirmed,
                    None => ShieldedActivityStatus::Pending,
                },
                "{case}: the status is the scan's"
            );
            // Committed, not only buffered: a stop now must not lose the fee.
            let on_disk: Vec<_> = host
                .committed(&id.wallet_id)
                .into_iter()
                .filter_map(|changeset| changeset.shielded)
                .flat_map(|shielded| shielded.activity_entries.into_values().flatten())
                .collect();
            let expected_rows = if expected.is_some() {
                vec![row]
            } else {
                vec![]
            };
            assert_eq!(on_disk, expected_rows, "{case}: what the host has on disk");
        }
    }
}

#[tokio::test]
async fn should_report_a_shield_unconfirmed_when_its_result_does_not_read_its_inputs_spent() {
    let wallet_id = [0x7A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x83; 32];
    let cases = [
        (
            "a result of another kind",
            StateTransitionProofResult::VerifiedTokenBalanceAbsence(identifier(1)),
        ),
        (
            "an input left out",
            StateTransitionProofResult::VerifiedAddressInfos(BTreeMap::from([(
                PlatformAddress::P2pkh([8; 20]),
                Some((SHIELD_NONCE, 1_000_000)),
            )])),
        ),
        ("an input with no state", input_snapshot(None)),
        (
            "an input below its signed nonce",
            input_snapshot(Some(SHIELD_NONCE - 1)),
        ),
    ];
    for (case, snapshot) in cases {
        let (store, entry) = recorded_shield(id, activity_id).await;
        let settled = settle_shield(
            &store,
            None,
            wallet_id,
            id,
            &entry,
            &shield_inputs(),
            BroadcastDelivery::Admitted.into(),
            |e: &dash_sdk::Error| e.to_string(),
            || std::future::ready(Ok(waited(snapshot, None))),
        )
        .await;
        assert_matches!(
            settled,
            Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "shield",
                ..
            }),
            "{case}: {settled:?}"
        );
        assert_eq!(
            shield_status(&store, id, &activity_id).await,
            ShieldedActivityStatus::Pending,
            "{case}"
        );
    }

    let (store, entry) = recorded_shield(id, activity_id).await;
    let settled = settle_shield(
        &store,
        None,
        wallet_id,
        id,
        &entry,
        &BTreeMap::new(),
        BroadcastDelivery::Admitted.into(),
        |e: &dash_sdk::Error| e.to_string(),
        || std::future::ready(Ok(waited(input_snapshot(Some(SHIELD_NONCE)), None))),
    )
    .await;
    assert_matches!(
        settled,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
}

#[tokio::test]
async fn should_report_a_shield_unconfirmed_when_its_node_refuses_the_connection() {
    let wallet_id = [0x79; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x82; 32];
    let transition = shield_transition();

    let (store, entry) = recorded_shield(id, activity_id).await;
    let (refusing, _port) = sdk_refusing_connections();
    let refused = broadcast_shield(
        &Arc::new(refusing),
        &store,
        None,
        wallet_id,
        id,
        &entry,
        &transition,
        |e: &dash_sdk::Error| e.to_string(),
        PlatformVersion::latest(),
    )
    .await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "shield",
            ..
        })
    );
    assert_eq!(
        shield_status(&store, id, &activity_id).await,
        ShieldedActivityStatus::Pending
    );

    let (store, entry) = recorded_shield(id, activity_id).await;
    let never_sent = broadcast_shield(
        &Arc::new(sdk_without_addresses()),
        &store,
        None,
        wallet_id,
        id,
        &entry,
        &transition,
        |e: &dash_sdk::Error| e.to_string(),
        PlatformVersion::latest(),
    )
    .await;
    assert_matches!(
        never_sent,
        Err(PlatformWalletError::ShieldedBroadcastFailed(_))
    );
    assert_eq!(
        shield_status(&store, id, &activity_id).await,
        ShieldedActivityStatus::Failed
    );
}

fn created_identity() -> Identity {
    Identity::new_with_id_and_keys(
        Identifier::from(CREATED_IDENTITY),
        BTreeMap::new(),
        PlatformVersion::latest(),
    )
    .unwrap()
}

fn unproved() -> dash_sdk::Error {
    dash_sdk::Error::Generic("no proof".to_string())
}

#[test]
fn should_judge_an_identity_create_consumed_only_when_its_notes_are_spent_and_its_identity_absent()
{
    let spent_by = |height| {
        Ok(TransitionOutcome::ExecutedOrSuperseded {
            consumed_by_height: height,
        })
    };
    let absent_at = |height| Ok((None, height));

    assert_matches!(
        judge_identity_create_reads(spent_by(10), absent_at(10)),
        IdentityCreateProbe::InputsConsumed {
            consumed_by_height: 10
        }
    );
    assert_matches!(
        judge_identity_create_reads(spent_by(10), absent_at(12)),
        IdentityCreateProbe::InputsConsumed {
            consumed_by_height: 10
        }
    );
    assert_matches!(
        judge_identity_create_reads(spent_by(10), absent_at(9)),
        IdentityCreateProbe::Unknown
    );
    assert_matches!(
        judge_identity_create_reads(spent_by(10), Err(unproved())),
        IdentityCreateProbe::Unknown
    );
    let still_possible = Ok(TransitionOutcome::StillPossible {
        checked_at_height: 10,
        anchors_recorded_at: None,
        until_height: None,
    });
    assert_matches!(
        judge_identity_create_reads(still_possible, absent_at(10)),
        IdentityCreateProbe::Unknown
    );
    assert_matches!(
        judge_identity_create_reads(
            Ok(TransitionOutcome::CannotExecute(
                dash_sdk::platform::transition::outcome::CannotExecuteReason::InputUsed
            )),
            absent_at(10)
        ),
        IdentityCreateProbe::Unknown
    );
    assert_matches!(
        judge_identity_create_reads(Err(unproved()), absent_at(10)),
        IdentityCreateProbe::Unknown
    );
    assert_matches!(
        judge_identity_create_reads(spent_by(10), Ok((Some(created_identity()), 10))),
        IdentityCreateProbe::Created(_)
    );
    assert_matches!(
        judge_identity_create_reads(Err(unproved()), Ok((Some(created_identity()), 3))),
        IdentityCreateProbe::Created(_)
    );
}

const DUMMY_NULLIFIER: [u8; 32] = [0xD0; 32];

const ENDPOINT: &str = "http://127.0.0.1:3010";

fn identity_create_spending(notes: &[ShieldedNote]) -> StateTransition {
    let mut actions: Vec<SerializedAction> = notes
        .iter()
        .map(|note| SerializedAction {
            nullifier: note.nullifier,
            ..spend_action()
        })
        .collect();
    while actions.len() < 2 {
        actions.push(SerializedAction {
            nullifier: DUMMY_NULLIFIER,
            ..spend_action()
        });
    }
    IdentityCreateFromShieldedPoolTransitionV0 {
        public_keys: vec![],
        denomination: 1_000_000,
        actions,
        anchor: SPEND_ANCHOR,
        proof: vec![8; 64],
        binding_signature: [9; 64],
        send_to_address_on_creation_failure: PlatformAddress::P2pkh([7; 20]),
        identity_id: Identifier::from(CREATED_IDENTITY),
    }
    .into()
}

fn transition_nullifiers(transition: &StateTransition) -> Vec<[u8; 32]> {
    shielded_actions(transition)
        .iter()
        .map(|action| action.nullifier)
        .collect()
}

async fn sdk_reading(
    transition: &StateTransition,
    spent: impl Fn(&[u8; 32]) -> bool,
    created: bool,
) -> dash_sdk::Sdk {
    use dash_sdk::query_types::{
        MostRecentShieldedAnchor, NoParamQuery, ShieldedAnchors, ShieldedNullifierStatus,
        ShieldedNullifierStatuses, ShieldedNullifiersQuery,
    };

    let mut sdk = fixtures::latest_sdk();
    let mut addresses = sdk.address_list().clone();
    addresses.add(ENDPOINT.parse().unwrap());
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![SPEND_ANCHOR])))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            NoParamQuery {},
            Some(MostRecentShieldedAnchor(SPEND_ANCHOR)),
        )
        .await
        .unwrap();
    let nullifiers = transition_nullifiers(transition);
    let statuses = nullifiers
        .iter()
        .map(|nullifier| ShieldedNullifierStatus {
            nullifier: *nullifier,
            is_spent: spent(nullifier),
        })
        .collect();
    sdk.mock()
        .expect_fetch(
            ShieldedNullifiersQuery(nullifiers),
            Some(ShieldedNullifierStatuses(statuses)),
        )
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            Identifier::from(CREATED_IDENTITY),
            created.then(created_identity),
        )
        .await
        .unwrap();
    sdk
}

#[tokio::test(start_paused = true)]
async fn should_report_inputs_consumed_only_from_reads_at_the_node_holding_the_create() {
    use dash_sdk::query_types::ShieldedNullifiersQuery;

    let transition = identity_create_spending(&[spend_note()]);
    let node: dash_sdk::sdk::Address = ENDPOINT.parse().unwrap();
    for known in [true, false] {
        let mut sdk = sdk_reading(&transition, |_| true, false).await;
        let failure = await_identity_create(
            &Arc::new(sdk.clone()),
            known.then_some(&node),
            &transition,
            Identifier::from(CREATED_IDENTITY),
            BTreeMap::new(),
        )
        .await
        .unwrap_err();
        let outcome_read: dash_sdk::dapi_grpc::platform::v0::GetShieldedNullifiersRequest =
            dash_sdk::platform::Query::query(
                &ShieldedNullifiersQuery(transition_nullifiers(&transition)),
                &sdk.query_settings(),
            )
            .unwrap();
        let reads = sdk.mock().request_count(&outcome_read).await;
        if !known {
            assert_eq!(reads, 0);
            let result_wait =
                default_wait_request(transition.transaction_id().unwrap(), sdk.version());
            assert_eq!(sdk.mock().request_count(&result_wait).await, 0);
            let identity_read: dash_sdk::platform::types::identity::IdentityRequest =
                dash_sdk::platform::Query::query(
                    &Identifier::from(CREATED_IDENTITY),
                    &sdk.query_settings(),
                )
                .unwrap();
            assert_eq!(sdk.mock().request_count(&identity_read).await, 0);
            assert_matches!(
                failure.error,
                PlatformWalletError::ShieldedBroadcastUnconfirmed { .. },
                "{:?}",
                failure.error
            );
            continue;
        }
        assert!(reads > 0);
        assert_matches!(
                failure.error,
                PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
                    identity_id,
                    consumed_by_height: 0,
                    ..
                } if identity_id == Identifier::from(CREATED_IDENTITY),
            "{:?}",
            failure.error);
    }
}

#[tokio::test(start_paused = true)]
async fn should_keep_an_identity_create_reported_inputs_consumed_for_the_scan() {
    let wallet_id = [0x74; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7D; 32];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let mut spend = ReservedSpend::at(&path, id, activity_id).await;
    let transition = identity_create_spending(&spend.notes);
    let sdk = fixtures::mock_sdk();
    broadcast_identity_create_with_redrive(
        &sdk,
        &spend.store,
        None,
        None,
        id,
        &spend.entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &spend.notes,
        &mut spend.reservation,
        &transition,
        Identifier::from(CREATED_IDENTITY),
        BTreeMap::new(),
        ShieldedFeeKind::IdentityCreate { num_keys: 0 }
            .compute(SPEND_MIN_ACTIONS, sdk.version())
            .unwrap(),
        sdk.version(),
    )
    .await
    .unwrap_err();
    let store = Arc::clone(&spend.store);
    let consumed = SpendFailure::from(PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
        identity_id: Identifier::from(CREATED_IDENTITY),
        consumed_by_height: 0,
        reason: "result wait failed".to_string(),
    });
    let settled = SpendPath::IdentityCreate
        .settle(spend, wallet_id, id, consumed)
        .await;

    assert_matches!(
        settled,
        PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. }
    );
    let notes = store.read().await.get_all_notes(id).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(!notes[0].is_spent);
    assert_eq!(
        spendable_and_status(&store, id, &activity_id).await,
        (0, ShieldedActivityStatus::Pending)
    );
    drop(store);
    let records = fixtures::open_store(&path).pending_redrives(id).unwrap();
    assert_eq!(records.len(), 1);
}

#[tokio::test]
async fn should_probe_an_identity_create_by_its_proven_nullifiers_and_identity() {
    let transition = identity_create_spending(&[spend_note()]);
    let identity_id = Identifier::from(CREATED_IDENTITY);

    let spent = sdk_reading(&transition, |_| true, false).await;
    assert_matches!(
        probe_identity_create(&spent, &transition, identity_id).await,
        IdentityCreateProbe::InputsConsumed {
            consumed_by_height: 0
        }
    );
    let created = sdk_reading(&transition, |_| true, true).await;
    assert_matches!(
        probe_identity_create(&created, &transition, identity_id).await,
        IdentityCreateProbe::Created(_)
    );
    let free = sdk_reading(&transition, |_| false, false).await;
    assert_matches!(
        probe_identity_create(&free, &transition, identity_id).await,
        IdentityCreateProbe::Unknown
    );
    let note_spent_elsewhere = sdk_reading(
        &transition,
        |nullifier| *nullifier != DUMMY_NULLIFIER,
        false,
    )
    .await;
    assert_matches!(
        probe_identity_create(&note_spent_elsewhere, &transition, identity_id).await,
        IdentityCreateProbe::Unknown
    );
    let unanswered = dash_sdk::Sdk::new_mock();
    assert_matches!(
        probe_identity_create(&unanswered, &transition, identity_id).await,
        IdentityCreateProbe::Unknown
    );
}

fn pinned_v13_sdk() -> (dash_sdk::Sdk, Arc<dash_sdk::Sdk>) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(13).unwrap())
        .build()
        .unwrap();
    let handle = Arc::new(sdk.clone());
    (sdk, handle)
}

fn transfer_context(version: u32, network: Option<u32>, fee_drift: u64) -> SpendContext {
    SpendContext {
        operation_version: version,
        network_version: network,
        fee_kind: ShieldedFeeKind::Base,
        planned_fee: ShieldedFeeKind::Base
            .compute(SPEND_MIN_ACTIONS, PlatformVersion::get(version).unwrap())
            .unwrap()
            + fee_drift,
    }
}

fn saved_transfer(
    attempts: u32,
    spend_context: Option<SpendContext>,
) -> (StateTransition, PendingRedrive) {
    let transition = SpendPath::Shared.transition();
    let record = PendingRedrive {
        attempts,
        anchor_height: Some(SPEND_ANCHOR_HEIGHT),
        spend_context,
        ..fixtures::redrive(
            [0x7D; 32],
            SPEND_ANCHOR,
            vec![spend_note().nullifier],
            transition.serialize_to_bytes().unwrap(),
        )
    };
    (transition, record)
}

#[tokio::test]
async fn should_not_rebroadcast_a_saved_spend_whose_captured_context_no_longer_holds() {
    #[allow(clippy::type_complexity)]
    let cases: [(&str, Option<SpendContext>, Option<u32>, u32, bool); 7] = [
        ("holds", Some(transfer_context(13, None, 0)), None, 0, true),
        (
            "holds, the network verified the same version",
            Some(transfer_context(13, Some(13), 0)),
            Some(13),
            0,
            true,
        ),
        ("no context", None, None, 0, true),
        (
            "the network verified another version",
            Some(transfer_context(13, None, 0)),
            Some(PlatformVersion::latest().protocol_version),
            0,
            false,
        ),
        (
            "claimed before, the network verified another version",
            Some(transfer_context(13, None, 0)),
            Some(PlatformVersion::latest().protocol_version),
            1,
            false,
        ),
        (
            "captured at another operation version",
            Some(transfer_context(14, None, 0)),
            None,
            0,
            false,
        ),
        (
            "the fee is not the planned one",
            Some(transfer_context(13, None, 1)),
            None,
            0,
            false,
        ),
    ];
    for (name, context, verified, attempts, rebroadcast) in cases {
        let (mut sdk, handle) = pinned_v13_sdk();
        if let Some(network) = verified {
            handle.mock_verified_protocol_version(network).unwrap();
        }
        let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        let id = SubwalletId::new([0x5E; 32], 0);
        let (transition, record) = saved_transfer(attempts, context);
        store.write().await.arm_redrive(id, record).unwrap();
        let recorded = [SPEND_ANCHOR].into_iter().collect();

        redrive_pending_spends(
            &handle,
            &store,
            None,
            id,
            &recorded,
            SPEND_ANCHOR_HEIGHT,
            &CancellationToken::new(),
        )
        .await;

        let request = transition.broadcast_request_for_state_transition().unwrap();
        let sent = sdk.mock().request_count(&request).await;
        let left = store.read().await.pending_redrives(id).unwrap();
        assert_eq!(left.len(), 1, "{name}: the record stays");
        if rebroadcast {
            assert!(sent > 0, "{name}: re-broadcast");
            assert_eq!(left[0].attempts, attempts + 1, "{name}");
        } else {
            assert_eq!(sent, 0, "{name}: nothing is sent");
            assert_eq!(left[0].attempts, attempts, "{name}: no attempt is claimed");
        }
    }
}

#[tokio::test]
async fn should_not_rebroadcast_a_saved_spend_whose_context_moved_while_the_claim_waited() {
    use std::task::{Context, Poll, Waker};

    let (mut sdk, handle) = pinned_v13_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x5F; 32], 0);
    let (transition, record) = saved_transfer(0, Some(transfer_context(13, None, 0)));
    store.write().await.arm_redrive(id, record).unwrap();
    let recorded = [SPEND_ANCHOR].into_iter().collect();

    let reader = store.read().await;
    let cancel = CancellationToken::new();
    let mut recovery = Box::pin(redrive_pending_spends(
        &handle,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &cancel,
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(recovery.as_mut().poll(&mut cx).is_pending());
    handle
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    drop(reader);
    let Poll::Ready(()) = recovery.as_mut().poll(&mut cx) else {
        panic!("the pass finishes once the claim lock is free");
    };

    let request = transition.broadcast_request_for_state_transition().unwrap();
    assert_eq!(sdk.mock().request_count(&request).await, 0);
    assert_eq!(store.read().await.pending_redrives(id).unwrap().len(), 1);
    assert_eq!(
        store.read().await.pending_redrives(id).unwrap()[0].attempts,
        0
    );
}

#[tokio::test]
async fn should_rebroadcast_a_saved_spend_in_single_checked_dispatches() {
    use crate::broadcast_outcome::spend_broadcast_dispatches;

    let (mut sdk, handle) = pinned_v13_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x60; 32], 0);
    let (transition, record) = saved_transfer(0, Some(transfer_context(13, None, 0)));
    store.write().await.arm_redrive(id, record).unwrap();
    let recorded = [SPEND_ANCHOR].into_iter().collect();

    redrive_pending_spends(
        &handle,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;

    let request = transition.broadcast_request_for_state_transition().unwrap();
    assert_eq!(
        sdk.mock().request_count(&request).await,
        spend_broadcast_dispatches(&handle, None)
    );
    let left = store.read().await.pending_redrives(id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].attempts, 1);
}

#[tokio::test]
async fn should_not_send_another_recovery_attempt_when_the_version_is_learned_during_the_first() {
    use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};

    let (mut sdk, handle) = pinned_v13_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x61; 32], 0);
    let (transition, record) = saved_transfer(0, Some(transfer_context(13, None, 0)));
    store.write().await.arm_redrive(id, record).unwrap();
    let recorded = [SPEND_ANCHOR].into_iter().collect();

    let learner = Arc::clone(&handle);
    let learned = std::sync::atomic::AtomicBool::new(false);
    let _recording = RecordingGuard::install(RecordedEvents::with_hook(move |message| {
        if message == "mock execute" && !learned.swap(true, std::sync::atomic::Ordering::SeqCst) {
            learner
                .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
                .unwrap();
        }
    }));

    redrive_pending_spends(
        &handle,
        &store,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;

    let request = transition.broadcast_request_for_state_transition().unwrap();
    assert_eq!(sdk.mock().request_count(&request).await, 1);
    let left = store.read().await.pending_redrives(id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].attempts, 1);
}

#[tokio::test]
async fn should_report_a_spend_unconfirmed_when_the_context_moves_after_a_dispatch() {
    let (_sdk, handle) = pinned_v13_sdk();
    let transition = SpendPath::Shared.transition();
    let moved = || PlatformWalletError::ShieldedBuildError("the context moved".to_string());

    let calls = std::cell::Cell::new(0usize);
    let failure = broadcast_shielded_spend_classified(
        &handle,
        &transition,
        "transfer",
        SpendResultWait::ExecutionProved,
        || {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Ok(())
            } else {
                Err(moved())
            }
        },
    )
    .await
    .unwrap_err();
    assert_eq!(calls.get(), 2);
    assert!(!failure.never_delivered);
    assert_matches!(
        failure.error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "transfer",
            ..
        },
        "{:?}",
        failure.error
    );

    let failure = broadcast_shielded_spend_classified(
        &handle,
        &transition,
        "transfer",
        SpendResultWait::ExecutionProved,
        || Err(moved()),
    )
    .await
    .unwrap_err();
    assert!(failure.never_delivered);
    assert_matches!(failure.error, PlatformWalletError::ShieldedBuildError(_));
}

#[tokio::test]
async fn should_not_redrive_after_a_restart_a_spend_refused_right_after_its_record_was_saved() {
    use std::task::{Context, Waker};

    let id = SubwalletId::new([0x74; 32], 0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let ReservedSpend {
        store,
        notes,
        mut reservation,
        entry,
    } = ReservedSpend::at(&path, id, [0x7E; 32]).await;
    let transition = SpendPath::Shared.transition();
    let context = transfer_context(13, None, 0);
    let moved = PlatformWalletError::ShieldedPlanChanged {
        fresh_selection: None,
    };

    let mut cx = Context::from_waker(Waker::noop());
    let mut spend = Box::pin(save_spend_then_broadcast(
        &store,
        None,
        None,
        id,
        &entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &notes,
        &mut reservation,
        &transition,
        "transfer",
        None,
        Some(context),
        || Err(moved),
        || async {
            Err::<(), SpendFailure>(
                PlatformWalletError::ShieldedBuildError("dispatched".to_string()).into(),
            )
        },
    ));
    let std::task::Poll::Ready(Err(failure)) = spend.as_mut().poll(&mut cx) else {
        panic!("the spend is refused when its record is saved");
    };
    assert!(failure.never_delivered);
    drop(spend);
    reservation.hand_over();
    drop(reservation);
    drop(store);

    let (mut restarted_sdk, restarted_handle) = pinned_v13_sdk();
    restarted_handle
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let restarted = Arc::new(RwLock::new(restarted_store(&path, id)));
    assert_eq!(
        restarted.read().await.pending_redrives(id).unwrap()[0].spend_context,
        Some(context)
    );

    let recorded = [SPEND_ANCHOR].into_iter().collect();
    redrive_pending_spends(
        &restarted_handle,
        &restarted,
        None,
        id,
        &recorded,
        SPEND_ANCHOR_HEIGHT,
        &CancellationToken::new(),
    )
    .await;

    let request = transition.broadcast_request_for_state_transition().unwrap();
    assert_eq!(restarted_sdk.mock().request_count(&request).await, 0);
    let left = restarted.read().await.pending_redrives(id).unwrap();
    assert_eq!((left.len(), left[0].attempts), (1, 0));
}

#[tokio::test]
async fn should_stop_an_address_shield_pinned_below_the_verified_version() {
    let wallet_id = [0x79; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x82; 32];
    let (store, entry) = recorded_shield(id, activity_id).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(15).unwrap())
            .build()
            .unwrap(),
    );
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let result = broadcast_shield(
        &sdk,
        &store,
        None,
        wallet_id,
        id,
        &entry,
        &shield_transition(),
        |e| e.to_string(),
        sdk.version(),
    )
    .await;
    assert_matches!(result, Err(PlatformWalletError::ShieldedBuildError(_)));
    assert_eq!(
        shield_status(&store, id, &activity_id).await,
        ShieldedActivityStatus::Failed
    );
}

/// The host's persister, and the ids of the Pending rows it was handed, each with whether its
/// spend's record is saved on disk.
fn host_for(
    id: SubwalletId,
) -> (
    Arc<crate::test_support::RecordingPersister>,
    WalletPersister,
) {
    let host = Arc::new(crate::test_support::RecordingPersister::new());
    let persister = WalletPersister::new(id.wallet_id, Arc::clone(&host) as _);
    (host, persister)
}

fn pending_rows_handed_over(
    host: &crate::test_support::RecordingPersister,
    path: &std::path::Path,
    id: SubwalletId,
) -> Vec<([u8; 32], bool)> {
    let records = FileBackedShieldedStore::open_file_view(path, 100)
        .unwrap()
        .pending_redrives(id)
        .unwrap();
    host.stored_changesets()
        .into_iter()
        .flat_map(|changeset| changeset.shielded)
        .flat_map(|shielded| shielded.activity_entries.into_values().flatten())
        .filter(|row| row.status == ShieldedActivityStatus::Pending)
        .map(|row| {
            let saved = records.iter().any(|record| record.activity_id == row.id);
            (row.id, saved)
        })
        .collect()
}

/// Where a spend is stopped before or after its record is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordStop {
    DroppedWaitingForTheStore,
    RecordNotSaved,
    DroppedWaitingForTheBroadcast,
}

const RECORD_STOPS: [RecordStop; 3] = [
    RecordStop::DroppedWaitingForTheStore,
    RecordStop::RecordNotSaved,
    RecordStop::DroppedWaitingForTheBroadcast,
];

#[tokio::test]
async fn should_hand_a_spend_s_pending_row_to_the_host_only_once_its_record_is_saved() {
    use std::task::{Context, Waker};

    let wallet_id = [0x73; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7C; 32];
    let transition = SpendPath::Shared.transition();
    for stop in RECORD_STOPS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let (host, persister) = host_for(id);
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        if stop == RecordStop::RecordNotSaved {
            refuse_record_saves(&path);
        }
        let store = Arc::clone(&spend.store);
        let held = match stop {
            RecordStop::DroppedWaitingForTheStore => Some(store.write().await),
            RecordStop::RecordNotSaved | RecordStop::DroppedWaitingForTheBroadcast => None,
        };
        let mut cx = Context::from_waker(Waker::noop());
        let mut attempt = Box::pin(save_spend_then_broadcast(
            &spend.store,
            Some(&persister),
            None,
            id,
            &spend.entry,
            SPEND_ANCHOR,
            SPEND_ANCHOR_HEIGHT,
            &spend.notes,
            &mut spend.reservation,
            &transition,
            "transfer",
            None,
            None,
            || Ok(()),
            || {
                assert_eq!(
                    pending_rows_handed_over(&host, &path, id),
                    vec![(activity_id, true)],
                    "the row reaches the host, after its record, before the broadcast"
                );
                std::future::pending::<Result<(), SpendFailure>>()
            },
        ));
        let polled = attempt.as_mut().poll(&mut cx);
        drop(attempt);
        drop(held);
        let handed_over = pending_rows_handed_over(&host, &path, id);
        match stop {
            RecordStop::DroppedWaitingForTheStore => {
                assert!(polled.is_pending(), "{stop:?}");
                assert_eq!(handed_over, vec![], "{stop:?}");
            }
            RecordStop::RecordNotSaved => {
                assert!(matches!(polled, Poll::Ready(Err(_))), "{stop:?}");
                assert_eq!(handed_over, vec![], "{stop:?}");
            }
            RecordStop::DroppedWaitingForTheBroadcast => {
                assert!(polled.is_pending(), "{stop:?}");
                assert_eq!(handed_over, vec![(activity_id, true)], "{stop:?}");
            }
        }
    }
}

#[tokio::test]
async fn should_hand_shield_from_identity_s_pending_row_to_the_host_only_once_its_guard_is_saved() {
    let id = SubwalletId::new([0x74; 32], 0);
    let entry = Some(pending_entry([0x7D; 32]));
    for refused in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
        store
            .write()
            .await
            .save_activity(id, entry.as_ref().unwrap())
            .unwrap();
        if refused {
            refuse_record_saves(&path);
        }
        let (host, persister) = host_for(id);
        let armed = arm_identity_shield_redrive(
            &store,
            Some(&persister),
            id,
            &entry,
            &identity_shield_transition([5; 32], 1),
        )
        .await;
        let handed_over = pending_rows_handed_over(&host, &path, id);
        let status = store
            .read()
            .await
            .get_activity_by_entry_id(id, &[0x7D; 32])
            .unwrap()
            .unwrap()
            .status;
        if refused {
            assert!(armed.is_err());
            assert_eq!(handed_over, vec![]);
            assert_eq!(status, ShieldedActivityStatus::Failed, "nothing was sent");
        } else {
            assert_eq!(status, ShieldedActivityStatus::Pending);
            assert_eq!(armed.unwrap(), [0x7D; 32]);
            assert_eq!(handed_over, vec![([0x7D; 32], true)]);
        }
    }
}

#[tokio::test]
async fn should_hand_a_private_payment_s_pending_row_to_the_host_only_once_its_record_is_saved() {
    use std::task::{Context, Waker};

    let sdk = fixtures::mock_sdk();
    let wallet_id = [0x76; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7F; 32];
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    for stop in RECORD_STOPS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
        let note = fixtures::note([1; 32], [0x5E; 32], 1_000_000_000_000, vec![]);
        store.write().await.save_note(id, &note).unwrap();
        let (selected, _, _, reservation) =
            reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
                .await
                .unwrap();
        let entry = pending_entry(activity_id);
        store.write().await.save_activity(id, &entry).unwrap();
        if stop == RecordStop::RecordNotSaved {
            refuse_record_saves(&path);
        }
        let transition = PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            SystemDataContract::Dashpay.id(),
            "privateContactRequest".to_string(),
            vec![BinaryData::new(vec![9; 589])],
            vec![action.clone(), action.clone()],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .unwrap();
        let (host, persister) = host_for(id);
        let started = PaymentStarted::default();
        let held = match stop {
            RecordStop::DroppedWaitingForTheStore => Some(store.write().await),
            RecordStop::RecordNotSaved | RecordStop::DroppedWaitingForTheBroadcast => None,
        };
        let mut cx = Context::from_waker(Waker::noop());
        let mut submitted = Box::pin(submit_private_document_payment(
            PrivateDocumentSubmission {
                store: &store,
                dispatch: None,
                persister: Some(&persister),
                wallet_id,
                id,
                pending_entry: Some(entry),
                selected_notes: &selected,
                reservation,
                spend_context: test_document_context(&transition),
                state_transition: transition,
                anchor: [7; 32],
                anchor_height: 0,
                private_contact: Some(PaidContactRequest::Private(PrivateContactPayment {
                    sender: [0xB1; 32],
                    recipient: [0xA1; 32],
                    account_reference: 5,
                })),
                journaled: Some(&[[9; 32]]),
                payment_started: &started,
            },
            |_| {
                assert_eq!(
                    pending_rows_handed_over(&host, &path, id),
                    vec![(activity_id, true)],
                    "the row reaches the host, after its record, before the broadcast"
                );
                std::future::pending::<
                    Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure>,
                >()
            },
        ));
        let polled = submitted.as_mut().poll(&mut cx);
        drop(submitted);
        drop(held);
        let handed_over = pending_rows_handed_over(&host, &path, id);
        match stop {
            RecordStop::DroppedWaitingForTheBroadcast => {
                assert!(polled.is_pending(), "{stop:?}");
                assert_eq!(handed_over, vec![(activity_id, true)], "{stop:?}");
            }
            RecordStop::DroppedWaitingForTheStore => {
                assert!(polled.is_pending(), "{stop:?}");
                assert_eq!(handed_over, vec![], "{stop:?}");
            }
            RecordStop::RecordNotSaved => {
                assert!(!polled.is_pending(), "{stop:?}");
                assert_eq!(handed_over, vec![], "{stop:?}");
            }
        }
    }
}

/// A spend stopped before its record was saved, then a restart from what the host kept: after
/// the first completed pass no row of it is Pending, in the store or on the host.
#[tokio::test]
async fn should_leave_no_pending_row_after_a_restart_from_a_spend_stopped_before_its_record() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
    use crate::wallet::shielded::{activity::compute_activity_id, NetworkShieldedCoordinator};
    use std::task::{Context, Waker};

    let wallet_id = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let host = Arc::new(crate::test_support::RecordingPersister::new());
    let open = || async {
        let coordinator = NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            Network::Testnet,
            path.clone(),
            fixtures::open_store(&path),
        );
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0u32, views.clone())]),
                WalletPersister::new(wallet_id, Arc::clone(&host) as _),
            )
            .await
            .unwrap();
        coordinator
    };

    let coordinator = open().await;
    let store = Arc::clone(coordinator.store());
    store.write().await.save_note(id, &spend_note()).unwrap();
    let sdk = fixtures::mock_sdk();
    let (notes, _, _, mut reservation) =
        reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
            .await
            .unwrap();
    let change = [0x7E; 32];
    let entry = ShieldedActivityEntry {
        fee: Some(0),
        note_cmxs: vec![change],
        spent_nullifiers: notes.iter().map(|note| note.nullifier).collect(),
        ..fixtures::outgoing(
            compute_activity_id(&[change]),
            ShieldedActivityKind::ShieldedSpend,
            0,
        )
    };
    store.write().await.save_activity(id, &entry).unwrap();
    let persister = WalletPersister::new(wallet_id, Arc::clone(&host) as _);
    let transition = SpendPath::Shared.transition();
    let pending = Some(entry.clone());
    {
        let held = store.write().await;
        let mut cx = Context::from_waker(Waker::noop());
        let mut attempt = Box::pin(save_spend_then_broadcast(
            &store,
            Some(&persister),
            None,
            id,
            &pending,
            SPEND_ANCHOR,
            SPEND_ANCHOR_HEIGHT,
            &notes,
            &mut reservation,
            &transition,
            "transfer",
            None,
            None,
            || Ok(()),
            std::future::pending::<Result<(), SpendFailure>>,
        ));
        assert!(attempt.as_mut().poll(&mut cx).is_pending());
        drop(attempt);
        drop(held);
    }
    drop(reservation);
    drop(store);
    drop(coordinator);

    let kept: Vec<ShieldedActivityEntry> = host
        .stored_changesets()
        .into_iter()
        .flat_map(|changeset| changeset.shielded)
        .flat_map(|shielded| shielded.activity_entries.into_values().flatten())
        .collect();
    let coordinator = open().await;
    coordinator
        .restore_for_wallet(
            wallet_id,
            &ShieldedSyncStartState {
                per_subwallet: BTreeMap::from([(
                    id,
                    ShieldedSubwalletStartState {
                        notes: vec![spend_note()],
                        activity: kept,
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    coordinator
        .settle_activity(
            &coordinator.epoch_watch(),
            &[(id, views.clone())],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
            None,
            &CancellationToken::new(),
        )
        .await;

    let stored = coordinator
        .store()
        .read()
        .await
        .get_activity_by_entry_id(id, &entry.id)
        .unwrap();
    assert!(
        stored
            .as_ref()
            .is_none_or(|row| row.status != ShieldedActivityStatus::Pending),
        "{stored:?}"
    );
    let host_last = host
        .stored_changesets()
        .into_iter()
        .flat_map(|changeset| changeset.shielded)
        .flat_map(|shielded| shielded.activity_entries.into_values().flatten())
        .filter(|row| row.id == entry.id)
        .map(|row| row.status)
        .next_back();
    assert_ne!(host_last, Some(ShieldedActivityStatus::Pending));
}

#[test]
fn should_report_a_spend_whose_activity_row_was_not_saved_as_not_sent() {
    assert_eq!(
        unsaved_pending_row(&"injected").payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
}

/// The keys [`await_identity_create_at_revision`] has the create name.
fn named_keys() -> BTreeMap<KeyID, IdentityPublicKey> {
    Identity::random_identity(2, Some(41), PlatformVersion::latest())
        .unwrap()
        .public_keys()
        .clone()
}

/// Wait for a shielded identity create at protocol version 16 whose proof shows its named keys
/// at `revision`, with a receipt proving it executed when `receipt` says so, and whose identity a
/// whole read finds as `read` (absent when `None`).
async fn await_identity_create_at_revision(
    revision: u64,
    receipt: bool,
    read: Option<Identity>,
) -> Result<Written<(Identifier, Identity)>, SpendFailure> {
    let transition = identity_create_spending(&[spend_note()]);
    let node: dash_sdk::sdk::Address = ENDPOINT.parse().unwrap();
    let mut sdk = fixtures::latest_sdk();
    sdk.set_context_provider(TestQuorum::new()).unwrap();
    sdk.mock()
        .expect_fetch(Identifier::from(CREATED_IDENTITY), read)
        .await
        .unwrap();
    let created = PartialIdentity {
        id: Identifier::from(CREATED_IDENTITY),
        loaded_public_keys: named_keys(),
        balance: Some(990_000),
        revision: Some(revision),
        not_found_public_keys: Default::default(),
    };
    let transaction = transition
        .broadcast_request_for_state_transition()
        .unwrap()
        .state_transition;
    // The receipt of the create's inclusion with code 0 at height 42. A proof of that height
    // is signed under the receipt's block id, as a node's is.
    let receipt = receipt.then(|| {
        let mut block = owner_answer(42, &[(transaction, 0, vec![], 123)], &[0]);
        let tx = block.transactions.pop().unwrap();
        TransactionReceipt {
            code: 0,
            result_data: tx.result_data,
            gas_used: tx.gas_used,
            block_proof: block.proof,
            transaction_proof: tx.proof,
        }
    });
    let proof = receipt
        .as_ref()
        .and_then(|receipt| receipt.block_proof.as_ref())
        .map(|block| state_proofs_around(block).1)
        .unwrap_or_default();
    let answer = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Proof(proof)),
        metadata: Some(ResponseMetadata {
            height: 42,
            chain_id: CHAIN_ID.into(),
            protocol_version: PlatformVersion::latest().protocol_version,
            ..Default::default()
        }),
        transaction_receipt: receipt,
        ..Default::default()
    };
    sdk.mock()
        .expect_batch_wait(
            &transition,
            answer.into(),
            Some(StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedCreatedIdentityWithShieldedNullifiers(
                    created,
                    vec![(DUMMY_NULLIFIER.to_vec(), true)],
                ),
            )),
        )
        .await
        .unwrap();

    await_identity_create(
        &Arc::new(sdk.clone()),
        Some(&node),
        &transition,
        Identifier::from(CREATED_IDENTITY),
        BTreeMap::new(),
    )
    .await
}

/// The failure a create whose identity could not be read whole is reported with: unconfirmed,
/// from the read, not from a wait that failed.
fn assert_unread(result: Result<Written<(Identifier, Identity)>, SpendFailure>) {
    let Err(failure) = result else {
        panic!("the identity could not be read whole");
    };
    assert_matches!(
        &failure.error,
        PlatformWalletError::ShieldedBroadcastUnconfirmed { identity_id, reason, refusal: None }
            if *identity_id == Identifier::from(CREATED_IDENTITY)
                && reason.contains("proved created but is proved absent now"),
        "{:?}",
        failure.error
    );
}

/// From protocol version 16 the proof of a shielded identity create holds the keys it names,
/// not the identity's whole key set. When the wait's receipt proves this create executed, at
/// revision 0, where no update has added a key, those keys are all it holds and the identity is
/// built from them without a read (a read here would answer that it is absent). At a later
/// revision it is read whole, and a read that fails reports the create unconfirmed.
#[tokio::test(start_paused = true)]
async fn should_build_a_created_identity_from_its_keys_only_when_its_create_is_proved_executed() {
    let Ok(created) = await_identity_create_at_revision(0, true, None).await else {
        panic!("the proved keys of a proved create are all it holds at revision 0");
    };
    // The wait that proved the create is the evidence handed back with the identity.
    let waited = created
        .evidence
        .wait_of(WriteStep::IdentityCreateFromShieldedPool)
        .expect("the create was waited for");
    assert!(waited.is_execution_proved());
    assert_eq!(created.evidence.steps().len(), 1);
    let (identity_id, identity) = created.value;
    assert_eq!(identity_id, Identifier::from(CREATED_IDENTITY));
    assert_eq!(identity.public_keys(), &named_keys());
    assert_eq!(identity.balance(), 990_000);
    assert_eq!(identity.revision(), 0);

    assert_unread(await_identity_create_at_revision(1, true, None).await);
}

/// The identity takes its id from the notes the create spends, not from its keys, so another
/// holder of those notes (another device, a restored wallet) may have created it with more
/// keys. Without a receipt proving this create executed, the identity is read whole even at
/// revision 0, keeping the key the other create added, and a read that fails reports the create
/// unconfirmed rather than saving the shorter key set.
#[tokio::test(start_paused = true)]
async fn should_read_a_created_identity_whole_without_proof_that_its_create_executed() {
    let mut other_device =
        Identity::random_identity(3, Some(43), PlatformVersion::latest()).unwrap();
    other_device.set_id(Identifier::from(CREATED_IDENTITY));
    assert!(other_device.public_keys().len() > named_keys().len());

    let Ok(created) = await_identity_create_at_revision(0, false, Some(other_device.clone())).await
    else {
        panic!("the identity is read whole");
    };
    // The wait returned, without proof that this create executed: it is the evidence all the
    // same, and says so.
    let waited = created
        .evidence
        .wait_of(WriteStep::IdentityCreateFromShieldedPool)
        .expect("the create was waited for");
    assert!(!waited.is_execution_proved());
    let (_, identity) = created.value;
    assert_eq!(identity, other_device);

    assert_unread(await_identity_create_at_revision(0, false, None).await);
}

/// The id of a create of two or more notes says which notes were spent, not by whom: another
/// device with the seed that spends the same notes makes the same id with its own slot's keys.
/// The identity found under the id is this create's only while it holds every key submitted;
/// keys it gained since do not matter. One with other keys leaves the create unconfirmed.
#[tokio::test(start_paused = true)]
async fn should_not_take_an_identity_another_create_of_the_same_notes_made() {
    let identity_id = Identifier::from(CREATED_IDENTITY);
    let transition = identity_create_spending(&[spend_note()]);
    let node: dash_sdk::sdk::Address = ENDPOINT.parse().unwrap();
    let submitted = named_keys();
    let other = Identity::random_identity(3, Some(43), PlatformVersion::latest())
        .unwrap()
        .public_keys()
        .clone();
    let mut later = submitted.clone();
    let added = other.iter().find(|(id, _)| !submitted.contains_key(id));
    later.extend(added.map(|(id, key)| (*id, key.clone())));
    assert_eq!(later.len(), submitted.len() + 1);
    let mut one_differs = submitted.clone();
    one_differs.insert(0, other[&0].clone());
    let mut one_missing = submitted.clone();
    one_missing.pop_last();

    for (what, on_chain, own) in [
        ("its own", submitted.clone(), true),
        ("its own, a key added since", later, true),
        ("another create's", other, false),
        ("one key differs", one_differs, false),
        ("one key missing", one_missing, false),
    ] {
        let mut sdk = fixtures::latest_sdk();
        let on_chain =
            Identity::new_with_id_and_keys(identity_id, on_chain, sdk.version()).unwrap();
        sdk.mock()
            .expect_fetch(identity_id, Some(on_chain.clone()))
            .await
            .unwrap();
        let result = await_identity_create(
            &Arc::new(sdk),
            Some(&node),
            &transition,
            identity_id,
            submitted.clone(),
        )
        .await;
        if own {
            let created = result.map_err(|failure| failure.error).unwrap();
            assert_eq!(created.value, (identity_id, on_chain), "{what}");
            // No wait is answered here, only the read of the identity that follows it.
            assert_eq!(
                created.evidence,
                WriteEvidence::absent(
                    WriteStep::IdentityCreateFromShieldedPool,
                    AbsentWait::ProvedByLaterRead
                ),
                "{what}: confirmed by the read made after the wait returned nothing"
            );
            continue;
        }
        let Err(failure) = result else {
            panic!("{what}: not this create's identity");
        };
        assert!(!failure.never_delivered, "{what}: it was sent");
        assert_matches!(
            &failure.error,
            PlatformWalletError::ShieldedBroadcastUnconfirmed { reason, .. }
                if reason.contains("other keys than the ones submitted"),
            "{what}: {:?}",
            failure.error
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_end_a_refused_spend_without_waiting_and_keep_its_reason_and_its_notes() {
    let wallet_id = [0x75; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7C; 32];
    let refusal = ConsensusError::StateError(StateError::NullifierAlreadySpentError(
        NullifierAlreadySpentError::new([1; 32]),
    ));
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let transition = spend_path.transition();
        let mut sdk = sdk_refusing(&transition, &refusal);
        let handle = Arc::new(sdk.clone());
        let dir = tempfile::tempdir().unwrap();
        let mut spend = ReservedSpend::at(&dir.path().join("tree.sqlite"), id, activity_id).await;

        let failure = spend_path
            .broadcast(&handle, &mut spend, id)
            .await
            .unwrap_err();
        assert!(!failure.never_delivered, "{spend_path:?}");
        let store = Arc::clone(&spend.store);
        let error = spend_path.settle(spend, wallet_id, id, failure).await;

        assert!(
            spend_path.reads_unconfirmed(&error),
            "{spend_path:?}: {error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(error.consensus_error(), Some(&refusal), "{spend_path:?}");
        assert!(error.to_string().contains(&refusal.to_string()), "{error}");
        assert_eq!(
            spendable_and_status(&store, id, &activity_id).await,
            (0, ShieldedActivityStatus::Pending),
            "{spend_path:?}: the notes stay held"
        );
        assert_eq!(
            store.read().await.pending_redrives(id).unwrap().len(),
            1,
            "{spend_path:?}: the record stays for a sync to settle"
        );
        let wait = default_wait_request(transition.transaction_id().unwrap(), sdk.version());
        assert_eq!(
            sdk.mock().request_count(&wait).await,
            0,
            "{spend_path:?}: no result is waited for"
        );
    }
}

#[tokio::test]
async fn should_wait_for_a_shield_refused_after_an_earlier_dispatch_and_give_no_reason() {
    let wallet_id = [0x79; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let refusal = nonce_verdict(false)
        .consensus_error()
        .cloned()
        .map(Box::new);
    assert!(refusal.is_some());
    for (refusal, waits) in [(refusal, false), (None, true)] {
        let (store, entry) = recorded_shield(id, [0x85; 32]).await;
        let waited = std::cell::Cell::new(false);
        let error = settle_shield(
            &store,
            None,
            wallet_id,
            id,
            &entry,
            &shield_inputs(),
            TrackedBroadcast {
                delivery: BroadcastDelivery::MaybeDelivered(nonce_verdict(false)),
                refusal,
            },
            |e: &dash_sdk::Error| e.to_string(),
            || {
                waited.set(true);
                std::future::ready(Err(wait_timeout()))
            },
        )
        .await
        .unwrap_err();

        assert_eq!(waited.get(), waits);
        assert_eq!(error.consensus_error().is_none(), waits);
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
}
