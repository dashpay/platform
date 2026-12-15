use super::*;
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::wallet::identity::network::PaymentStarted;
use crate::wallet::shielded::activity::ShieldedActivityEntry;
use crate::wallet::shielded::store::InMemoryShieldedStore;
use crate::wallet::shielded::FileBackedShieldedStore;
use dash_sdk::dpp::dashcore::Network;
use dash_sdk::dpp::prelude::CoreBlockHeight;
use dash_sdk::error::ContextProviderError;
use dash_sdk::error::StateTransitionBroadcastError;
use dash_sdk::platform::ContextProvider;
use dash_sdk::sdk::AddressList;
use dpp::consensus::state::shielded::nullifier_already_spent_error::NullifierAlreadySpentError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::serialization::PlatformSerializable;
use dpp::shielded::SerializedAction;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
use dpp::version::feature_initial_protocol_versions::{
    IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
    SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION,
};
use dpp::version::PlatformVersion;
use futures::{poll, FutureExt};
use grovedb_commitment_tree::ProvingKey;
use std::str::FromStr;
use std::task::Poll;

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

/// Run a self-shield from an identity (`shield_from_identity_to` with no
/// recipient) on a mock SDK at `platform_version`. When `proved_balance` is
/// set the mock answers the identity's balance with it, while the managed
/// identity (the caller's possibly stale copy) claims a huge balance.
/// Returns the result and the store, to inspect what was armed or recorded.
async fn identity_shield_on_mock(
    platform_version: &'static PlatformVersion,
    proved_balance: Option<u64>,
    amount: u64,
) -> (
    Result<(Credits, ResponseMetadata), PlatformWalletError>,
    Arc<RwLock<InMemoryShieldedStore>>,
    SubwalletId,
) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(platform_version)
        .build()
        .expect("mock sdk");
    identity_shield_on_sdk(sdk, proved_balance, amount).await
}

/// [`identity_shield_on_mock`] on a mock SDK the caller built.
async fn identity_shield_on_sdk(
    mut sdk: dash_sdk::Sdk,
    proved_balance: Option<u64>,
    amount: u64,
) -> (
    Result<(Credits, ResponseMetadata), PlatformWalletError>,
    Arc<RwLock<InMemoryShieldedStore>>,
    SubwalletId,
) {
    use dpp::identity::v0::IdentityV0;

    let identity_id = Identifier::from([0x71; 32]);
    if let Some(balance) = proved_balance {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(identity_id, Some(balance))
            .await
            .expect("balance expectation");
    }
    let sdk = Arc::new(sdk);
    let wallet_id = [0x72; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0)
        .expect("keys")
        .viewing_keys();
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
    assert!(store.pending_redrives(id).unwrap().is_empty(), "no guard");
    assert!(store.get_activity_ids(id).unwrap().is_empty(), "no row");
}

fn identity_shield_fee() -> Credits {
    compute_shielded_identity_balance_write_fee(2, PlatformVersion::latest()).expect("fee")
}

#[tokio::test]
async fn should_refuse_an_identity_shield_whose_proved_balance_is_one_credit_short() {
    let amount = 1_000_000;
    let fee = identity_shield_fee();

    let (result, store, id) =
        identity_shield_on_mock(PlatformVersion::latest(), Some(amount + fee - 1), amount).await;

    let error = result.expect_err("a short balance must be refused");
    // Refused before anything was signed: `NotSent`, unlike the same
    // verdict from Platform after a broadcast.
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

    // The unconfigured mock refuses the nonce fetch that follows the check.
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
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1)
        .expect("the version before activation");

    // No balance expectation: the refusal comes before any network read.
    let (result, store, id) = identity_shield_on_mock(below, None, 1_000_000).await;

    match result {
        Err(PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
            required,
            pinned,
            ..
        })) => {
            assert_eq!(required, SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION);
            assert!(
                pinned,
                "a pinned SDK below the activation is refused as pinned"
            );
        }
        other => panic!("expected the activation refusal, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

/// Answer the proved epoch queries `refresh_protocol_version` sends. The mock
/// signs its answers with the latest protocol version, as a network that has
/// activated it would.
async fn expect_epoch_refresh(sdk: &mut dash_sdk::Sdk) {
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
        .expect("epoch probe expectation");
    sdk.mock()
        .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
            confirmation_query,
            Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
        )
        .await
        .expect("epoch refresh expectation");
}

#[tokio::test]
async fn should_let_an_unpinned_sdk_seeded_below_activation_learn_the_network_s_version() {
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1)
        .expect("the version before activation");
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(below)
        .build()
        .expect("mock sdk");
    expect_epoch_refresh(&mut sdk).await;
    let amount = 1_000_000;
    let fee = identity_shield_fee();

    let (result, store, id) = identity_shield_on_sdk(sdk, Some(amount + fee), amount).await;

    // Past the activation check and the balance check, the unconfigured mock
    // refuses the nonce fetch.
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
    let identity_id = Identifier::from([0x71; 32]);
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    // The proved answer is "no balance": `IdentityBalance::fetch` returns `Ok(None)`.
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(identity_id, None)
        .await
        .expect("absent balance expectation");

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
    // No balance expectation: the mock fails the read, past the activation check.
    let (result, store, id) =
        identity_shield_on_mock(PlatformVersion::latest(), None, 1_000_000).await;

    // The mock's own refusal of the unanswered read, kept as the cause.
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
    use dpp::identity::v0::IdentityV0;

    // A pinned SDK below the activation refuses without asking the network, standing
    // in for a probe that cannot run while offline after a restart.
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1)
        .expect("the version before activation");
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(below)
            .build()
            .expect("mock sdk"),
    );
    let identity_id = [0x75; 32];
    let wallet_id = [0x76; 32];
    let mut store = InMemoryShieldedStore::new();
    store
        .arm_redrive(
            SubwalletId::new(wallet_id, 0),
            PendingRedrive {
                spend_context: None,
                activity_id: [0x77; 32],
                anchor: [1; 32],
                nullifiers: vec![],
                st_bytes: identity_shield_transition(identity_id, 3)
                    .serialize_to_bytes()
                    .expect("identity shield should serialize"),
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                anchor_height: None,
            },
        )
        .expect("redrive should arm");
    let store = Arc::new(RwLock::new(store));
    let keys = OrchardKeySet::from_seed(&[0x44; 32], Network::Testnet, 0)
        .expect("keys")
        .viewing_keys();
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

/// The public free function refuses a zero top-up before the activation check, so a
/// pinned SDK below 14 reports the amount, not the protocol version, and an unpinned
/// one asks the network nothing.
#[tokio::test]
async fn should_refuse_a_zero_pool_top_up_before_the_activation_check() {
    let below =
        PlatformVersion::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
            .expect("the version before activation");
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(below)
            .build()
            .expect("mock sdk"),
    );
    let wallet_id = [0x7B; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let keys = OrchardKeySet::from_seed(&[0x45; 32], Network::Testnet, 0).expect("keys");

    let result = identity_top_up_from_pool(
        &sdk,
        &store,
        &RecordedAnchorCache::new(),
        None,
        wallet_id,
        &keys,
        0,
        Identifier::from([0x7C; 32]),
        0,
        &UnreachableIdentityProver,
    )
    .await;

    match result {
        Err(PlatformWalletError::ShieldedBuildError(reason)) => {
            assert!(reason.contains("amount must be > 0"), "{reason}")
        }
        other => panic!("expected the zero-amount refusal, got {other:?}"),
    }
    assert_nothing_armed_or_recorded(&store, id).await;
}

#[tokio::test]
async fn should_refuse_an_identity_top_up_from_the_pool_below_its_activation_version() {
    let below =
        PlatformVersion::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
            .expect("the version before activation");
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(below)
            .build()
            .expect("mock sdk"),
    );
    let wallet_id = [0x73; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let keys = OrchardKeySet::from_seed(&[0x43; 32], Network::Testnet, 0).expect("keys");

    let result = identity_top_up_from_pool_with_metadata(
        &sdk,
        &store,
        &RecordedAnchorCache::new(),
        None,
        wallet_id,
        &keys,
        0,
        Identifier::from([0x74; 32]),
        1_000_000,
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
            assert!(
                pinned,
                "a pinned SDK below the activation is refused as pinned"
            );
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
        activity_id: [6; 32],
        anchor: [1; 32],
        nullifiers: vec![],
        st_bytes: identity_shield_transition(identity_id, 7)
            .serialize_to_bytes()
            .unwrap(),
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: true,
        spend_context: None,
        anchor_height: None,
    };
    store.arm_redrive(id, archived.clone()).unwrap();
    assert!(!has_unresolved_identity_shield(&store, wallet_id, identity_id).unwrap());
    let store = Arc::new(RwLock::new(store));
    // No mock nonce responses: accidentally retrying would reach an unconfigured SDK.
    redrive_pending_identity_shields(
        &Arc::new(dash_sdk::Sdk::new_mock()),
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
            PendingRedrive {
                activity_id,
                anchor: [1; 32],
                nullifiers: vec![],
                st_bytes: signed_bytes.clone(),
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
        )
        .unwrap();
    // A relay returned rejection while retaining the signed debit. Its
    // accompanying genuine nonce snapshot is still six. Seven can land later.
    assert!(!reconcile_identity_shield_nonce(&mut store, id, activity_id, Some(6), 7).unwrap());
    assert!(validate_identity_nonce_update(6, 7, identity_id.into()).is_valid());
    assert!(
        has_unresolved_identity_shield(&store, wallet_id, identity_id).unwrap(),
        "fresh-nonce replacement must stay blocked"
    );
    let pending = store.pending_redrives(id).unwrap();
    assert_eq!(pending[0].st_bytes, signed_bytes);
    assert!(
        !pending[0].identity_nonce_finalized,
        "original bytes remain eligible for safe retry"
    );
    // The original then executes. A new nonce would be valid too, which is
    // why nonce finality must not remove the unresolved-payment guard.
    assert!(validate_identity_nonce_update(7, 8, identity_id.into()).is_valid());
    assert!(reconcile_identity_shield_nonce(&mut store, id, activity_id, Some(7), 7).unwrap());
    assert!(has_unresolved_identity_shield(&store, wallet_id, identity_id).unwrap());
    assert!(store.pending_redrives(id).unwrap()[0].identity_nonce_finalized);
    let store = Arc::new(RwLock::new(store));
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    redrive_pending_identity_shields(&sdk, &store, wallet_id, &CancellationToken::new()).await;
    assert_eq!(
        store.read().await.pending_redrives(id).unwrap()[0].attempts,
        0,
        "parked guard must perform no more broadcasts"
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
    let error =
        arm_identity_shield_redrive(&store, id, &None, &identity_shield_transition([5; 32], 1))
            .await
            .unwrap_err();
    assert!(matches!(error, PlatformWalletError::ShieldedBuildError(_)));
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
            PendingRedrive {
                activity_id: [6; 32],
                anchor: [1; 32],
                nullifiers: vec![],
                st_bytes: transition
                    .serialize_to_bytes()
                    .expect("identity shield should serialize"),
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
        )
        .expect("redrive should arm");

    assert!(has_unresolved_identity_shield(&store, wallet_id, identity_id).expect("guard lookup"));
    assert!(
        !has_unresolved_identity_shield(&store, wallet_id, [9; 32]).expect("guard lookup"),
        "an unrelated identity must remain usable"
    );
}

#[test]
fn corrupt_identity_debit_guard_fails_closed() {
    let wallet_id = [7; 32];
    let mut store = InMemoryShieldedStore::new();
    store
        .arm_redrive(
            SubwalletId::new(wallet_id, 0),
            PendingRedrive {
                activity_id: [8; 32],
                anchor: [1; 32],
                nullifiers: vec![],
                st_bytes: vec![0xde, 0xad],
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
        )
        .expect("redrive should arm");

    assert!(
        has_unresolved_identity_shield(&store, wallet_id, [9; 32]).expect("guard lookup"),
        "an unreadable debit marker must not permit a fresh identity nonce"
    );
}

/// On a re-broadcast of our own byte-identical transition,
/// `NullifierAlreadySpent` means the ORIGINAL executed — the
/// classification must treat it as a success signal, distinct from
/// every other consensus verdict.
#[test]
fn nullifier_already_spent_is_a_success_signal() {
    let cause = ConsensusError::StateError(StateError::NullifierAlreadySpentError(
        NullifierAlreadySpentError::new([1u8; 32]),
    ));
    let err = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 1,
        message: "state error".to_string(),
        cause: Some(cause),
    });
    assert!(is_nullifier_already_spent(&err));
    // ...and it still counts as a consensus-rejection shape, so arm
    // ordering matters: the already-spent check must run first.
    assert!(carries_consensus_rejection(&err));

    let other =
        dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(1), "waiting".to_string());
    assert!(!is_nullifier_already_spent(&other));
}

/// The re-broadcast outcome classifier, arm order included:
/// `NullifierAlreadySpent` is itself a consensus error, so the
/// `AlreadyExecuted` arm must win over `DefinitiveRejection`.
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
        });
    assert_eq!(
        classify_redrive_broadcast(&Err(already_spent_err)),
        RedriveBroadcastOutcome::AlreadyExecuted,
        "already-spent must classify as success BEFORE the generic rejection arm"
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
        });
    assert_eq!(
        classify_redrive_broadcast(&Err(rejection_err)),
        RedriveBroadcastOutcome::Inconclusive,
        "a refused re-broadcast does not prove the original never executes"
    );

    let timeout =
        dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(1), "waiting".to_string());
    assert_eq!(
        classify_redrive_broadcast(&Err(timeout)),
        RedriveBroadcastOutcome::Inconclusive
    );
}

#[tokio::test]
async fn identity_redrive_ignores_spend_anchor_and_attempt_limit() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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
                activity_id,
                anchor: [0xAB; 32],
                nullifiers: vec![],
                st_bytes: transition.serialize_to_bytes().expect("serialize"),
                attempts: MAX_REDRIVE_ATTEMPTS,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
        )
        .expect("arm identity guard");

    redrive_pending_identity_shields(&sdk, &store, wallet_id, &CancellationToken::new()).await;

    let retained = store
        .read()
        .await
        .pending_redrives(previous_account)
        .expect("retained redrive");
    assert_eq!(
        retained.len(),
        1,
        "an endpoint error cannot clear the guard"
    );
    assert_eq!(
        retained[0].attempts,
        MAX_REDRIVE_ATTEMPTS + 1,
        "identity retries stay live beyond the note-spend attempt budget"
    );
}

/// The production payment flow saves a private contact request payment
/// durably before its broadcast runs: intercepting the broadcast, a second
/// handle on the store's file reads its journal record and redrive record,
/// and the payment is marked started. A payment whose save fails is never
/// broadcast, is not marked started, and releases its notes.
#[tokio::test]
async fn should_save_a_private_payment_durably_before_its_broadcast() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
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
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        let store = Arc::new(RwLock::new(
            FileBackedShieldedStore::open_path(&path, 100).expect("the store"),
        ));
        let note = ShieldedNote {
            position: 0,
            cmx: [1; 32],
            nullifier: [0x5F; 32],
            block_height: 1,
            is_spent: false,
            value: 1_000_000_000_000,
            note_data: vec![],
        };
        store.write().await.save_note(id, &note).expect("a note");
        let (selected, _, _, reservation) =
            reserve_notes_covering(&sdk, &store, id, 1, 2, ShieldedFeeKind::Base)
                .await
                .expect("reserved");
        if save_fails {
            rusqlite::Connection::open(&path)
                .expect("the store's file")
                .execute_batch(
                    "CREATE TRIGGER reject_redrive_insert BEFORE INSERT ON \
                         shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected'); END;",
                )
                .expect("the trigger");
        }
        let transition = PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            Identifier::from([0x44; 32]),
            "privateContactRequest".to_string(),
            vec![BinaryData::new(vec![9; 589])],
            vec![action.clone(), action.clone()],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .expect("a type 29 transition");
        let started = PaymentStarted::default();
        let broadcast = AtomicBool::new(false);
        let submitted = submit_private_document_payment(
            PrivateDocumentSubmission {
                store: &store,
                persister: None,
                wallet_id,
                id,
                pending_entry: Some(ShieldedActivityEntry {
                    id: [0x77; 32],
                    kind: ShieldedActivityKind::ShieldedSpend,
                    direction: ShieldedDirection::Out,
                    amount: 0,
                    fee: Some(0),
                    counterparty: None,
                    memo: None,
                    block_height: None,
                    status: ShieldedActivityStatus::Pending,
                    created_at_ms: 1,
                    min_note_position: None,
                    note_cmxs: vec![],
                    spent_nullifiers: vec![],
                }),
                selected_notes: &selected,
                reservation,
                state_transition: transition,
                anchor: [7; 32],
                anchor_height: 0,
                private_contact: Some(payment),
                journaled: Some(&[[9; 32]]),
                payment_started: &started,
            },
            |_| {
                broadcast.store(true, Ordering::SeqCst);
                let durable =
                    FileBackedShieldedStore::open_file_view(&path, 100).expect("a second handle");
                assert_eq!(
                    durable
                        .private_payment_journal(wallet_id)
                        .expect("the journal")
                        .len(),
                    1,
                    "the journal record is on the file"
                );
                assert_eq!(
                    durable
                        .private_contact_redrives_for_wallet(wallet_id)
                        .expect("the records")
                        .len(),
                    1,
                    "the redrive record and its association are on the file"
                );
                assert!(started.is_marked(), "marked once saved");
                std::future::ready(Err(SpendFailure {
                    error: PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create from shielded pool",
                        reason: "intercepted".to_string(),
                    },
                    never_delivered: false,
                }))
            },
        )
        .await;
        let unspent = store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .len();
        if save_fails {
            assert!(
                matches!(submitted, Err(PlatformWalletError::ShieldedStoreError(_))),
                "{submitted:?}"
            );
            assert!(!broadcast.load(Ordering::SeqCst), "never broadcast");
            assert!(!started.is_marked(), "never marked");
            assert_eq!(unspent, 1, "the notes are released");
            assert!(store
                .read()
                .await
                .private_payment_journal(wallet_id)
                .expect("the journal")
                .is_empty());
        } else {
            assert!(
                matches!(
                    submitted,
                    Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
                ),
                "{submitted:?}"
            );
            assert!(broadcast.load(Ordering::SeqCst));
            assert_eq!(unspent, 0, "the notes stay reserved");
        }
    }
}

/// A payment dropped while its recovery save waits for the store has saved
/// and broadcast nothing, and its note guard releases the notes once the
/// store frees: the notes are handed over only after the save.
#[tokio::test]
async fn should_release_the_notes_of_a_payment_dropped_while_its_save_waits() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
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
    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5E; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000_000,
        note_data: vec![],
    };
    store.write().await.save_note(id, &note).expect("a note");
    let (selected, _, _, reservation) =
        reserve_notes_covering(&sdk, &store, id, 1, 2, ShieldedFeeKind::Base)
            .await
            .expect("reserved");
    let transition = PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
        Identifier::from([0x44; 32]),
        "privateContactRequest".to_string(),
        vec![BinaryData::new(vec![9; 589])],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .expect("a type 29 transition");
    let started = PaymentStarted::default();
    let mut cx = Context::from_waker(Waker::noop());

    let held = store.write().await;
    let mut submitted = Box::pin(submit_private_document_payment(
        PrivateDocumentSubmission {
            store: &store,
            persister: None,
            wallet_id,
            id,
            pending_entry: Some(ShieldedActivityEntry {
                id: [0x78; 32],
                kind: ShieldedActivityKind::ShieldedSpend,
                direction: ShieldedDirection::Out,
                amount: 0,
                fee: Some(0),
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Pending,
                created_at_ms: 1,
                min_note_position: None,
                note_cmxs: vec![],
                spent_nullifiers: vec![],
            }),
            selected_notes: &selected,
            reservation,
            state_transition: transition,
            anchor: [7; 32],
            anchor_height: 0,
            private_contact: Some(PrivateContactPayment {
                sender: [0xB1; 32],
                recipient: [0xA1; 32],
                account_reference: 5,
            }),
            journaled: Some(&[[9; 32]]),
            payment_started: &started,
        },
        |_| async { panic!("never broadcast") },
    ));
    // The submission waits for the store before its anchor step.
    assert!(submitted.as_mut().poll(&mut cx).is_pending());
    // Freed, the lock goes to the submission first; this request queues
    // behind it, so the submission's next one, the save, waits for it.
    drop(held);
    let mut ours = Box::pin(store.write());
    assert!(ours.as_mut().poll(&mut cx).is_pending());
    assert!(submitted.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(held) = ours.as_mut().poll(&mut cx) else {
        panic!("the store is ours once the submission's anchor step is done");
    };
    // Dropped while the save waits.
    drop(submitted);
    assert!(!started.is_marked(), "nothing was saved");
    drop(held);
    for _ in 0..50 {
        if !store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .len(),
        1,
        "the guard released the notes"
    );
    assert!(store
        .read()
        .await
        .private_payment_journal(wallet_id)
        .expect("the journal")
        .is_empty());
}

/// A stale spend attempt's detached cleanup, delayed until after an
/// account purge and rebind (or the wallet's replacement) let a newer
/// attempt reserve the same notes and save its payment, releases nothing:
/// the newer attempt's notes stay reserved, and its redrive record,
/// association and journal record stay.
#[tokio::test]
async fn should_not_release_a_newer_attempt_s_notes_from_a_stale_cleanup() {
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    let wallet_id = [0x6A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5D; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000_000,
        note_data: vec![],
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    for wallet_replaced in [false, true] {
        let dir = tempfile::tempdir().expect("a directory");
        let store = Arc::new(RwLock::new(
            FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100)
                .expect("the store"),
        ));
        store.write().await.save_note(id, &note).expect("a note");
        let (_, _, _, stale) =
            reserve_notes_covering(&sdk, &store, id, 1, 2, ShieldedFeeKind::Base)
                .await
                .expect("reserved");
        // Dropped while the store is busy: its cleanup waits on a task.
        let mut held = store.write().await;
        drop(stale);
        if wallet_replaced {
            held.purge_wallet(wallet_id).expect("the wallet's purge");
        } else {
            held.purge_subwallet(id).expect("the account's purge");
        }
        held.save_note(id, &note).expect("the note again");
        assert!(held
            .mark_pending_by(id, &note.nullifier, u64::MAX)
            .expect("reserved by the newer attempt"));
        held.arm_private_contact_payment(
            id,
            PendingRedrive {
                activity_id: [0x79; 32],
                anchor: [7; 32],
                nullifiers: vec![note.nullifier],
                st_bytes: vec![0xAB; 96],
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
            payment,
            &[PrivatePaymentEntry::for_commitment([0xC4; 32])],
            0,
            None,
        )
        .expect("the newer payment saved");
        drop(held);
        // The stale cleanup gets the store now.
        for _ in 0..10 {
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let store = store.read().await;
        let context = format!("wallet replaced: {wallet_replaced}");
        assert!(
            store.get_unspent_notes(id).expect("notes").is_empty(),
            "{context}: the newer attempt's note stays reserved"
        );
        assert_eq!(
            store.pending_redrives(id).expect("records").len(),
            1,
            "{context}"
        );
        assert_eq!(
            store
                .private_contact_redrives_for_wallet(wallet_id)
                .expect("associations")
                .len(),
            1,
            "{context}"
        );
        assert_eq!(
            store
                .private_payment_journal(wallet_id)
                .expect("the journal")
                .len(),
            1,
            "{context}"
        );
    }
}

/// A pending activity entry keyed `id`, as a spend records before it
/// broadcasts.
fn pending_entry(id: [u8; 32]) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        id,
        kind: ShieldedActivityKind::ShieldedSpend,
        direction: ShieldedDirection::Out,
        amount: 0,
        fee: Some(0),
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![],
        spent_nullifiers: vec![],
    }
}

/// A private contact request payment's journal record outlives its notes'
/// and redrive record whatever the spend's outcome, except a transition
/// that provably never left the wallet. Settled unconfirmed (its
/// broadcast may have been delivered and the result wait failed), the
/// notes stay reserved and the record, association and journal record
/// survive a reopen. Rejected after delivery, the notes and record are
/// released, the journal record stays. Never delivered, the record and
/// the journal record are retired together and the payment reads as not
/// reaching the network; unless the redrive pass claimed a re-broadcast
/// of the record meanwhile, when it may leave the wallet after all and is
/// settled as unconfirmed, keeping everything.
#[tokio::test]
async fn should_keep_a_private_payment_s_journal_record_unless_it_never_left() {
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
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
        Identifier::from([0x44; 32]),
        "privateContactRequest".to_string(),
        vec![entry],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .expect("a type 29 transition");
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
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        let store = Arc::new(RwLock::new(
            FileBackedShieldedStore::open_path(&path, 100).expect("the store"),
        ));
        let note = ShieldedNote {
            position: 0,
            cmx: [1; 32],
            nullifier: [0x5F; 32],
            block_height: 1,
            is_spent: false,
            value: 1_000_000_000_000,
            note_data: vec![],
        };
        store.write().await.save_note(id, &note).expect("a note");
        let (selected, _, _, reservation) =
            reserve_notes_covering(&sdk, &store, id, 1, 2, ShieldedFeeKind::Base)
                .await
                .expect("reserved");
        let started = PaymentStarted::default();
        arm_redrive_before_broadcast(
            &store,
            id,
            Some([0x77; 32]),
            [7; 32],
            selected.iter().map(|note| note.nullifier).collect(),
            &transition,
            "private document create from shielded pool",
            Some(payment),
            Some(&started),
            0,
        )
        .await
        .expect("saved before the broadcast");
        assert_eq!(
            store
                .read()
                .await
                .private_payment_journal(wallet_id)
                .expect("journal")
                .len(),
            1,
            "{outcome}: journaled before the broadcast"
        );

        if outcome == "never delivered, re-broadcast claimed" {
            store
                .write()
                .await
                .bump_redrive_attempts(id, &[0x77; 32])
                .expect("claimed");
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
        let unspent = store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .len();
        drop(store);
        let reopened = FileBackedShieldedStore::open_path(&path, 100).expect("reopened");
        let journal = reopened
            .private_payment_journal(wallet_id)
            .expect("journal");
        let saved = reopened
            .private_contact_redrives_for_wallet(wallet_id)
            .expect("listed");
        match outcome {
            "unconfirmed" | "never delivered, re-broadcast claimed" => {
                assert!(
                    matches!(
                        settled,
                        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
                    ),
                    "{outcome}: {settled:?}"
                );
                assert_eq!(unspent, 0, "the notes stay reserved");
                assert_eq!(saved.len(), 1, "the record and its association stay");
                assert_eq!(journal.len(), 1, "the journal record stays");
                assert!(started.may_have_reached_network());
            }
            "rejected after delivery" => {
                assert_eq!(unspent, 1, "the notes are released");
                assert!(saved.is_empty(), "the record goes with them");
                assert_eq!(journal.len(), 1, "the journal record stays");
                assert_eq!(journal[0].commitment, commitment);
                assert_eq!(journal[0].payment, payment);
                assert!(started.may_have_reached_network());
            }
            _ => {
                assert_eq!(unspent, 1, "the notes are released");
                assert!(saved.is_empty(), "the record goes with them");
                assert!(journal.is_empty(), "the journal record is discharged");
                assert!(!started.may_have_reached_network());
            }
        }
    }
}

/// A private contact request's purpose names one recipient: the activity row's
/// counterparty and the journaled payment's recipient are read from the same field, and
/// the row is a contact request whether or not the send handed over an account
/// reference. Any other entry is a private document entry of its contract, with nothing
/// journaled.
#[test]
fn should_name_one_recipient_for_a_contact_request_s_row_and_its_journal_record() {
    let contract = Identifier::from([0x44; 32]);
    let sender = Identifier::from([0x51; 32]);
    let recipient = Identifier::from([0x52; 32]);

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

    assert_eq!(
        PrivateDocumentPurpose::Entry.activity(contract),
        (ShieldedActivityKind::PrivateDocumentCreate, contract)
    );
    assert_eq!(PrivateDocumentPurpose::Entry.journaled_payment(), None);
}

/// A spend that failed before anything was broadcast, here a private document payment
/// whose anchor fetch the mock refuses, and is dropped while its rollback waits for the
/// store lock another task holds, still releases its notes: the guard owns them until the
/// rollback has cleared them.
#[tokio::test]
async fn should_release_the_notes_of_a_spend_dropped_during_its_failure_rollback() {
    struct UnreachableProver;
    impl OrchardProver for UnreachableProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("nothing is proved")
        }
    }

    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock SDK"),
    );
    let wallet_id = [0x65; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5E; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000_000,
        note_data: vec![],
    };
    store.write().await.save_note(id, &note).expect("a note");
    let keys = OrchardKeySet::from_seed(&[0x42; 64], Network::Testnet, 0).expect("keys");
    let started = PaymentStarted::default();

    // The spend waits for the store behind this task; this task's next acquisition waits
    // behind the spend, so the lock passes to it right after the spend's reservation.
    let held = store.write().await;
    let mut spend = Box::pin(private_document_create_from_pool_with_metadata(
        &sdk,
        &store,
        None,
        wallet_id,
        &keys,
        0,
        Identifier::from([0x44; 32]),
        "privateContactRequest",
        None,
        vec![BinaryData::new(vec![1; 589])],
        PrivateDocumentPurpose::Entry,
        &started,
        &UnreachableProver,
    ));
    assert!(poll!(&mut spend).is_pending(), "waits to reserve");
    let mut again = Box::pin(store.write());
    assert!(poll!(&mut again).is_pending(), "queued behind the spend");
    drop(held);
    // Reserved, refused by the anchor fetch, and waiting to roll back behind `again`.
    assert!(
        poll!(&mut spend).is_pending(),
        "the rollback waits for the store"
    );
    let Poll::Ready(contended) = poll!(&mut again) else {
        panic!("the lock passes on after the reservation");
    };
    assert!(
        contended.get_unspent_notes(id).expect("notes").is_empty(),
        "reserved while the rollback waits"
    );
    drop(spend);
    drop(contended);
    for _ in 0..100 {
        if !store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .is_empty()
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .iter()
            .map(|note| note.nullifier)
            .collect::<Vec<_>>(),
        vec![note.nullifier],
        "the note is spendable again"
    );
    assert!(!started.is_marked());
}

/// A reservation dropped while the store is locked is released once the
/// lock frees, on a spawned task; one handed over stays.
#[tokio::test]
async fn should_release_a_dropped_reservation_once_the_store_frees() {
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x64; 32], 0);
    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5B; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000_000,
        note_data: vec![],
    };
    store.write().await.save_note(id, &note).expect("a note");
    let unspent = || async {
        store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .len()
    };

    let (_, _, _, reservation) =
        reserve_notes_covering(&sdk, &store, id, 1, 2, ShieldedFeeKind::Base)
            .await
            .expect("reserved");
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
    assert_eq!(unspent().await, 1, "released once the lock freed");

    let (_, _, _, mut kept) = reserve_notes_covering(&sdk, &store, id, 1, 2, ShieldedFeeKind::Base)
        .await
        .expect("reserved");
    kept.hand_over();
    drop(kept);
    assert_eq!(unspent().await, 0, "the spend owns it");
}

/// A spend dropped while it fetches the anchors, before its notes have an
/// owner that frees them, leaves them spendable again: here a private
/// document payment whose anchor fetch goes to a node that accepts the
/// connection and never answers.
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

    /// A loopback node that accepts connections and never answers. Dropped,
    /// even while a failed assertion unwinds, it stops accepting, closes
    /// what it accepted and joins its thread.
    struct SilentNode {
        address: std::net::SocketAddr,
        shutdown: Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl SilentNode {
        fn start() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
            listener.set_nonblocking(true).expect("non-blocking accept");
            let address = listener.local_addr().expect("its address");
            let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = Arc::clone(&shutdown);
            let thread = std::thread::spawn(move || {
                let mut held = Vec::new();
                while !stop.load(std::sync::atomic::Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => held.push(stream),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(5));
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
        dash_sdk::SdkBuilder::new(
            AddressList::from_str(&format!("http://{address}")).expect("an address"),
        )
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .with_context_provider(NoKeys)
        .build()
        .expect("a network SDK"),
    );

    let wallet_id = [0x63; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5A; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000_000,
        note_data: vec![],
    };
    store.write().await.save_note(id, &note).expect("a note");
    let keys = OrchardKeySet::from_seed(&[0x42; 64], Network::Testnet, 0).expect("keys");
    let started = PaymentStarted::default();

    let paid = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        private_document_create_from_pool_with_metadata(
            &sdk,
            &store,
            None,
            wallet_id,
            &keys,
            0,
            Identifier::from([0x44; 32]),
            "privateContactRequest",
            None,
            vec![BinaryData::new(vec![1; 589])],
            PrivateDocumentPurpose::Entry,
            &started,
            &UnreachableProver,
        ),
    )
    .await;
    assert!(paid.is_err(), "dropped during the anchor fetch: {paid:?}");
    assert!(!started.is_marked());
    let unspent = store.read().await.get_unspent_notes(id).expect("notes");
    assert_eq!(
        unspent
            .iter()
            .map(|note| note.nullifier)
            .collect::<Vec<_>>(),
        vec![note.nullifier],
        "the note is spendable again"
    );
}

/// A private payment is marked started only once its record is saved:
/// dropped while the save waits for the store, the spend has saved
/// nothing and is not marked, so its contact request's reservation is
/// released rather than kept for a payment that never left. Once the
/// lock frees, a save marks it.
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
    assert!(
        (&mut save).now_or_never().is_none(),
        "the save waits for the store"
    );
    drop(save);
    drop(held);
    assert!(!started.is_marked(), "dropped before its record was saved");
    assert!(store
        .read()
        .await
        .pending_redrives(id)
        .expect("redrives")
        .is_empty());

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
    .expect("saved");
    assert!(started.is_marked());
    assert_eq!(
        store
            .read()
            .await
            .pending_redrives(id)
            .expect("redrives")
            .len(),
        1
    );
}

/// A spend's record is saved before its broadcast, keyed by its
/// activity entry; one with no entry to key it by is refused, nothing
/// saved.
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
    assert!(
        matches!(refused, Err(PlatformWalletError::ShieldedBuildError(_))),
        "{refused:?}"
    );
    assert!(store
        .read()
        .await
        .pending_redrives(id)
        .expect("redrives")
        .is_empty());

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
    .expect("saved");
    let saved = store.read().await.pending_redrives(id).expect("redrives");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].activity_id, [0x77; 32]);
    assert_eq!(saved[0].nullifiers, vec![[1; 32]]);
}

/// A saved pool top-up (type 22) the protocol gate refuses locally is not
/// counted against its retry budget; once the SDK can send it, the next pass
/// claims an attempt and sends the saved bytes.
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
            identity_id: Identifier::from([0x79; 32]),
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
            PendingRedrive {
                spend_context: None,
                activity_id: [0x7A; 32],
                anchor,
                nullifiers: vec![[1; 32]],
                st_bytes: top_up.serialize_to_bytes().expect("serialize"),
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                anchor_height: None,
            },
        )
        .expect("arm top-up redrive");
    let recorded = [anchor].into_iter().collect();
    let attempts = |store: &Arc<RwLock<InMemoryShieldedStore>>| {
        let store = store.clone();
        async move { store.read().await.pending_redrives(id).expect("redrives")[0].attempts }
    };

    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    let request = top_up
        .broadcast_request_for_state_transition()
        .expect("serializes");

    let below =
        PlatformVersion::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
            .expect("the version before activation");
    let mut pinned_below = dash_sdk::SdkBuilder::new_mock()
        .with_version(below)
        .build()
        .expect("mock sdk");
    let pinned_below_handle = Arc::new(pinned_below.clone());
    for _ in 0..MAX_REDRIVE_ATTEMPTS + 1 {
        redrive_pending_spends(
            &pinned_below_handle,
            &store,
            id,
            &recorded,
            &CancellationToken::new(),
        )
        .await;
    }
    assert_eq!(
        attempts(&store).await,
        0,
        "local refusals must not use up the retry budget"
    );
    assert_eq!(
        pinned_below.mock().request_count(&request).await,
        0,
        "nothing was sent"
    );

    // A compatible SDK claims an attempt and sends the saved bytes; the mock has
    // no broadcast answer, so the send is inconclusive and counted.
    let mut compatible = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    let compatible_handle = Arc::new(compatible.clone());
    redrive_pending_spends(
        &compatible_handle,
        &store,
        id,
        &recorded,
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(attempts(&store).await, 1, "a send is counted");
    assert!(
        compatible.mock().request_count(&request).await > 0,
        "the saved top-up bytes were sent"
    );
}

#[tokio::test]
async fn ordinary_redrive_pass_leaves_identity_guard_untouched() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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
            PendingRedrive {
                activity_id,
                anchor,
                nullifiers: vec![],
                st_bytes: identity_shield_transition([0xBA; 32], 3)
                    .serialize_to_bytes()
                    .expect("serialize"),
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
        )
        .expect("arm identity guard");
    let recorded = [anchor].into_iter().collect();

    redrive_pending_spends(&sdk, &store, id, &recorded, &CancellationToken::new()).await;

    let retained = store.read().await.pending_redrives(id).expect("guard");
    assert_eq!(retained.len(), 1);
    assert_eq!(
        retained[0].attempts, 0,
        "the anchor-gated spend pass must not consume identity retry state"
    );
}

/// Decision paths that must NOT touch the network (the mock SDK has
/// no broadcast expectation, so any attempt would error into the
/// inconclusive arm and bump the counter): a pruned anchor belongs
/// to the release backstop, an exhausted budget stays parked, and a
/// corrupt stored transition is kept without a broadcast, as it may be
/// the only evidence of a payment that can still execute.
#[tokio::test]
async fn should_skip_pruned_exhausted_and_undecodable_redrives_keeping_each() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let wallet_id = [5u8; 32];
    let id = SubwalletId::new(wallet_id, 0);

    let rec = |activity: u8, anchor: u8, attempts: u32| PendingRedrive {
        activity_id: [activity; 32],
        anchor: [anchor; 32],
        nullifiers: vec![[activity ^ 0xFF; 32]],
        st_bytes: vec![0xDE, 0xAD], // never deserializes
        attempts,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    {
        let mut guard = store.write().await;
        // Pruned anchor (10 not in recorded set) → untouched.
        guard.arm_redrive(id, rec(1, 10, 0)).unwrap();
        // Recorded anchor but attempts exhausted → untouched.
        guard
            .arm_redrive(id, rec(2, 11, MAX_REDRIVE_ATTEMPTS))
            .unwrap();
        // Recorded anchor, budget left, garbage bytes → kept, with no
        // broadcast.
        guard.arm_redrive(id, rec(3, 12, 0)).unwrap();
    }
    let recorded: std::collections::HashSet<[u8; 32]> =
        [[11u8; 32], [12u8; 32]].into_iter().collect();

    redrive_pending_spends(&sdk, &store, id, &recorded, &CancellationToken::new()).await;

    let left = store.read().await.pending_redrives(id).unwrap();
    let ids: Vec<[u8; 32]> = left.iter().map(|r| r.activity_id).collect();
    assert!(ids.contains(&[1u8; 32]), "pruned-anchor record left alone");
    assert!(ids.contains(&[2u8; 32]), "exhausted record left alone");
    assert!(
        ids.contains(&[3u8; 32]),
        "corrupt record kept without a broadcast attempt"
    );
    assert_eq!(
        left.iter().map(|r| r.attempts).max(),
        Some(MAX_REDRIVE_ATTEMPTS),
        "no attempt counters were bumped — nothing touched the network"
    );
}

/// A record retired while the redrive pass holds a snapshot that still
/// has it is not re-broadcast: the pass claims each re-broadcast under
/// the store write lock, from the record as it is then. Here the pass is
/// held at its claim of an earlier record while the retirement queues for
/// the lock, so it reaches the retired record with its stale snapshot.
#[tokio::test]
async fn should_not_rebroadcast_a_record_retired_after_the_pass_read_it() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dpp::serialization::PlatformSerializable;
    use std::future::Future;
    use std::task::{Context, Waker};

    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x5D; 32], 0);
    let anchor = [0x6D; 32];
    let earlier = identity_shield_transition([0xA1; 32], 3);
    let retired = identity_shield_transition([0xA2; 32], 4);
    let record = |activity: u8, transition: &StateTransition| PendingRedrive {
        activity_id: [activity; 32],
        anchor,
        nullifiers: vec![[activity ^ 0xFF; 32]],
        st_bytes: transition.serialize_to_bytes().expect("serializes"),
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    {
        let mut guard = store.write().await;
        guard.arm_redrive(id, record(1, &earlier)).expect("armed");
        guard.arm_redrive(id, record(2, &retired)).expect("armed");
    }
    let recorded: std::collections::HashSet<[u8; 32]> = [anchor].into_iter().collect();
    let sdk_handle = Arc::new(sdk.clone());
    let cancel = CancellationToken::new();

    let mut cx = Context::from_waker(Waker::noop());
    let held = store.read().await;
    let mut pass = Box::pin(redrive_pending_spends(
        &sdk_handle,
        &store,
        id,
        &recorded,
        &cancel,
    ));
    assert!(
        pass.as_mut().poll(&mut cx).is_pending(),
        "the pass read both records and waits to claim the first"
    );
    let mut retire = Box::pin(async {
        store
            .write()
            .await
            .retire_undelivered_spend(id, &[2; 32], &[])
    });
    assert!(
        retire.as_mut().poll(&mut cx).is_pending(),
        "the retirement queues behind the claim"
    );
    drop(held);
    let ((), retirement) = tokio::join!(pass, retire);
    assert!(
        retirement.expect("retired"),
        "no re-broadcast was claimed for it"
    );

    let request = |transition: &StateTransition| {
        transition
            .broadcast_request_for_state_transition()
            .expect("serializes")
    };
    assert!(
        sdk.mock().request_count(&request(&earlier)).await > 0,
        "the earlier record is re-broadcast"
    );
    assert_eq!(
        sdk.mock().request_count(&request(&retired)).await,
        0,
        "the retired record is not"
    );
    let left = store.read().await.pending_redrives(id).expect("records");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].activity_id, [1; 32]);
    assert_eq!(left[0].attempts, 1, "claimed once, before its broadcast");
}

// ── Note-consuming spends: saved before the first dispatch ─────────

/// The anchor the tests' spends are built on, and the proved height of
/// the anchor set it was read from.
const SPEND_ANCHOR: [u8; 32] = [0x6E; 32];
const SPEND_ANCHOR_HEIGHT: u64 = 5;

/// The identity the tests' identity create derives.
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

/// The note the tests' spends consume.
fn spend_note() -> ShieldedNote {
    ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5C; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000_000,
        note_data: vec![],
    }
}

/// The note-consuming spends, by the code that saves, broadcasts and
/// waits for them.
#[derive(Clone, Copy, Debug)]
enum SpendPath {
    /// Transfer, unshield, withdrawal and identity top-up
    /// ([`broadcast_shielded_spend_with_redrive_with_metadata`]): here a
    /// transfer.
    Shared,
    /// Identity create ([`broadcast_identity_create_with_redrive`]).
    IdentityCreate,
}

impl SpendPath {
    /// A signed transition of the path, as it saves and broadcasts one.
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

    /// Save, broadcast and wait for the path's transition on `sdk`, as
    /// its production flow does once the transition is built.
    async fn broadcast(
        self,
        sdk: &Arc<dash_sdk::Sdk>,
        spend: &mut ReservedSpend,
        id: SubwalletId,
    ) -> Result<(), SpendFailure> {
        let transition = self.transition();
        let fee = ShieldedFeeKind::Base
            .compute(spend.notes.len().max(SPEND_MIN_ACTIONS), sdk.version())
            .expect("a fee");
        let dispatch_check = DispatchCheck {
            sdk,
            platform_version: sdk.version(),
            fee_kind: ShieldedFeeKind::Base,
            note_count: spend.notes.len(),
            selected_fee: fee,
            built_fee: fee,
            expected_plan: None,
        };
        match self {
            Self::Shared => broadcast_shielded_spend_with_redrive_with_metadata(
                sdk,
                &dispatch_check,
                &spend.store,
                id,
                &spend.entry,
                SPEND_ANCHOR,
                SPEND_ANCHOR_HEIGHT,
                &spend.notes,
                &mut spend.reservation,
                &transition,
                "transfer",
                SpendResultWait::ExecutionProved,
            )
            .await
            .map(|_| ()),
            Self::IdentityCreate => broadcast_identity_create_with_redrive(
                sdk,
                &spend.store,
                id,
                &spend.entry,
                SPEND_ANCHOR,
                SPEND_ANCHOR_HEIGHT,
                &spend.notes,
                &mut spend.reservation,
                &transition,
                Identifier::from(CREATED_IDENTITY),
                BTreeMap::new(),
            )
            .await
            .map(|_| ()),
        }
    }

    /// Settle the path's failed spend, as its production flow does, and
    /// return the error it reports.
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

    /// Whether `error` is the path's report of a spend whose outcome is
    /// not known.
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
        let sdk = Arc::new(dash_sdk::Sdk::new_mock());
        let store = Arc::new(RwLock::new(
            FileBackedShieldedStore::open_path(path, 100).expect("the store"),
        ));
        store
            .write()
            .await
            .save_note(id, &spend_note())
            .expect("a note");
        let (notes, _, _, reservation) =
            reserve_notes_covering(&sdk, &store, id, 1, 2, ShieldedFeeKind::Base)
                .await
                .expect("reserved");
        let entry = pending_entry(activity_id);
        store
            .write()
            .await
            .save_activity(id, &entry)
            .expect("the pending row");
        Self {
            store,
            notes,
            reservation,
            entry: Some(entry),
        }
    }
}

/// Make the store at `path` refuse to save a spend's record.
fn refuse_record_saves(path: &std::path::Path) {
    rusqlite::Connection::open(path)
        .expect("the store's file")
        .execute_batch(
            "CREATE TRIGGER reject_redrive_insert BEFORE INSERT ON \
                 shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected'); END;",
        )
        .expect("the trigger");
}

/// The store at `path` as a restart opens it, the wallet's note loaded
/// into it again.
fn restarted_store(path: &std::path::Path, id: SubwalletId) -> FileBackedShieldedStore {
    let mut store = FileBackedShieldedStore::open_path(path, 100).expect("reopened");
    store
        .save_note(id, &spend_note())
        .expect("the note, loaded again");
    store
}

/// How many notes of `id` a spend can select, and the status of the
/// activity row `activity_id`.
async fn spendable_and_status(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    id: SubwalletId,
    activity_id: &[u8; 32],
) -> (usize, ShieldedActivityStatus) {
    let store = store.read().await;
    (
        store.get_unspent_notes(id).expect("notes").len(),
        store
            .get_activity_by_entry_id(id, activity_id)
            .expect("the row reads")
            .expect("the row")
            .status,
    )
}

/// A note-consuming spend saves its record durably before its first
/// dispatch, and hands its notes over only then. So a process that exits
/// between the broadcast and the result (here the spend is dropped while
/// its result wait is pending, and nothing settles it) leaves the record:
/// the store a restart opens holds the notes' reservation and the exact
/// signed transition, the redrive pass re-broadcasts it, and the scan
/// that sees its nullifier spent resolves it.
#[tokio::test]
async fn should_restore_a_spend_that_exited_between_its_broadcast_and_its_result() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use std::task::{Context, Waker};

    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    let sdk_handle = Arc::new(sdk.clone());
    let id = SubwalletId::new([0x71; 32], 0);
    let activity_id = [0x7A; 32];
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let ReservedSpend {
        store,
        notes,
        mut reservation,
        entry,
    } = ReservedSpend::at(&path, id, activity_id).await;
    let transition = SpendPath::Shared.transition();
    let signed = transition.serialize_to_bytes().expect("serializes");

    let mut cx = Context::from_waker(Waker::noop());
    let mut spend = Box::pin(save_spend_then_broadcast(
        &store,
        id,
        &entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &notes,
        &mut reservation,
        &transition,
        "transfer",
        None,
        || Ok(()),
        || {
            // Nothing is dispatched before the record is on the file.
            let durable =
                FileBackedShieldedStore::open_file_view(&path, 100).expect("a second handle");
            let saved = durable.pending_redrives(id).expect("the records");
            assert_eq!(saved.len(), 1, "saved before the first dispatch");
            assert_eq!(saved[0].st_bytes, signed);
            // Dispatched; its result never comes.
            std::future::pending::<Result<(), SpendFailure>>()
        },
    ));
    assert!(
        spend.as_mut().poll(&mut cx).is_pending(),
        "broadcast, waiting for its result"
    );
    // The process exits here: the spend never returns, nothing settles it.
    drop(spend);
    drop(reservation);
    assert!(
        store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .is_empty(),
        "the dropped spend's notes stay reserved"
    );
    drop(store);

    let restarted = Arc::new(RwLock::new(restarted_store(&path, id)));
    {
        let store = restarted.read().await;
        assert!(
            store.get_unspent_notes(id).expect("notes").is_empty(),
            "the reservation is restored from the record"
        );
        let saved = store.pending_redrives(id).expect("the records");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].st_bytes, signed, "the exact signed transition");
        assert_eq!(saved[0].nullifiers, vec![spend_note().nullifier]);
        assert_eq!(saved[0].anchor, SPEND_ANCHOR);
        assert_eq!(saved[0].anchor_height, Some(SPEND_ANCHOR_HEIGHT));
        assert_eq!(saved[0].attempts, 0);
    }

    let recorded = [SPEND_ANCHOR].into_iter().collect();
    redrive_pending_spends(
        &sdk_handle,
        &restarted,
        id,
        &recorded,
        &CancellationToken::new(),
    )
    .await;
    let request = transition
        .broadcast_request_for_state_transition()
        .expect("serializes");
    assert!(
        sdk.mock().request_count(&request).await > 0,
        "the redrive pass re-broadcasts the saved transition"
    );
    assert_eq!(
        restarted
            .read()
            .await
            .pending_redrives(id)
            .expect("records")[0]
            .attempts,
        1
    );

    // The next scan sees the spend's nullifier on chain.
    assert!(restarted
        .write()
        .await
        .mark_spent(id, &spend_note().nullifier)
        .expect("marked"));
    drop(restarted);
    assert!(
        FileBackedShieldedStore::open_path(&path, 100)
            .expect("reopened")
            .pending_redrives(id)
            .expect("records")
            .is_empty(),
        "resolved for good"
    );
}

/// A failed spend is settled by what is known about its transition. One
/// that never left the wallet has its record retired and its notes
/// released together, unless a redrive pass claimed a re-broadcast of the
/// record meanwhile: it may then leave the wallet after all, and is kept
/// as unconfirmed. One whose record was saved and that may have reached a
/// node keeps its notes and its record whatever error ended it, and reads
/// as unconfirmed. One whose record could not be saved was never
/// dispatched, and releases its notes.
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
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        if outcome == "its record could not be saved" {
            refuse_record_saves(&path);
        }
        let dispatched = AtomicBool::new(false);
        let store = Arc::clone(&spend.store);
        let result: Result<(), SpendFailure> = save_spend_then_broadcast(
            &spend.store,
            id,
            &spend.entry,
            SPEND_ANCHOR,
            SPEND_ANCHOR_HEIGHT,
            &spend.notes,
            &mut spend.reservation,
            &transition,
            "transfer",
            None,
            || Ok(()),
            || async {
                dispatched.store(true, Ordering::SeqCst);
                Err(match outcome {
                    "never delivered" => never_delivered(),
                    "never delivered, re-broadcast claimed" => {
                        // A redrive pass re-broadcast the saved record
                        // while the spend's own broadcast ran.
                        store
                            .write()
                            .await
                            .bump_redrive_attempts(id, &activity_id)
                            .expect("claimed");
                        never_delivered()
                    }
                    "unconfirmed" => PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "transfer",
                        reason: "the result wait timed out".to_string(),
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
        let failure = result.expect_err("the spend failed");
        let settled = SpendPath::Shared
            .settle(spend, wallet_id, id, failure)
            .await;
        let (spendable, status) = spendable_and_status(&store, id, &activity_id).await;
        drop(store);
        let saved = FileBackedShieldedStore::open_path(&path, 100)
            .expect("reopened")
            .pending_redrives(id)
            .expect("records");
        match outcome {
            "never delivered" => {
                assert!(
                    matches!(settled, PlatformWalletError::ShieldedBroadcastFailed(_)),
                    "{outcome}: {settled:?}"
                );
                assert_eq!(spendable, 1, "{outcome}: the notes are released");
                assert!(saved.is_empty(), "{outcome}: the record is retired");
                assert_eq!(status, ShieldedActivityStatus::Failed, "{outcome}");
            }
            "its record could not be saved" => {
                assert!(
                    matches!(settled, PlatformWalletError::ShieldedStoreError(_)),
                    "{outcome}: {settled:?}"
                );
                assert!(!dispatched.load(Ordering::SeqCst), "never dispatched");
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

/// Each note-consuming spend path, on an SDK whose node answers every
/// request with an error: a dispatch may have reached the node, so the
/// spend is unconfirmed, never failed. Its notes stay reserved and its
/// record stays, across a restart too, where the redrive pass
/// re-broadcasts the exact signed transition and the scan that sees its
/// nullifier spent resolves it.
#[tokio::test(start_paused = true)]
async fn should_keep_a_spend_that_may_have_reached_a_node_until_it_resolves() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;

    let wallet_id = [0x73; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7C; 32];
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let sdk_handle = Arc::new(sdk.clone());
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        let transition = spend_path.transition();
        let request = transition
            .broadcast_request_for_state_transition()
            .expect("serializes");

        let failure = spend_path
            .broadcast(&sdk_handle, &mut spend, id)
            .await
            .expect_err("its result is not proved");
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

        let restarted = Arc::new(RwLock::new(restarted_store(&path, id)));
        {
            let store = restarted.read().await;
            assert!(
                store.get_unspent_notes(id).expect("notes").is_empty(),
                "{spend_path:?}: the reservation is restored from the record"
            );
            let saved = store.pending_redrives(id).expect("the records");
            assert_eq!(saved.len(), 1, "{spend_path:?}");
            assert_eq!(
                saved[0].spend_context.map(|context| context.planned_fee),
                match spend_path {
                    SpendPath::Shared => Some(
                        ShieldedFeeKind::Base
                            .compute(SPEND_MIN_ACTIONS, sdk_handle.version())
                            .expect("a fee")
                    ),
                    SpendPath::IdentityCreate => None,
                },
                "{spend_path:?}: the record keeps the context its spend was checked against"
            );
            assert_eq!(
                saved[0].st_bytes,
                transition.serialize_to_bytes().expect("serializes"),
                "{spend_path:?}: the exact signed transition"
            );
        }
        let recorded = [SPEND_ANCHOR].into_iter().collect();
        redrive_pending_spends(
            &sdk_handle,
            &restarted,
            id,
            &recorded,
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
            .expect("marked"));
        assert!(
            restarted
                .read()
                .await
                .pending_redrives(id)
                .expect("records")
                .is_empty(),
            "{spend_path:?}: resolved once its nullifier is seen spent"
        );
    }
}

/// Each note-consuming spend path, on an SDK with no address to send to:
/// the transition never left the wallet. Its record was saved before the
/// dispatch that was refused; the settlement retires it and frees the
/// notes, and the spend reads as failed.
#[tokio::test]
async fn should_retire_the_record_of_a_spend_that_never_left_the_wallet() {
    let wallet_id = [0x74; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7D; 32];
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let sdk = Arc::new(sdk_without_addresses());
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;

        let failure = spend_path
            .broadcast(&sdk, &mut spend, id)
            .await
            .expect_err("nothing to send it to");
        assert!(
            failure.never_delivered,
            "{spend_path:?}: {:?}",
            failure.error
        );
        let store = Arc::clone(&spend.store);
        assert_eq!(
            store
                .read()
                .await
                .pending_redrives(id)
                .expect("records")
                .len(),
            1,
            "{spend_path:?}: its record was saved before its dispatch"
        );
        let settled = spend_path.settle(spend, wallet_id, id, failure).await;
        assert!(
            matches!(settled, PlatformWalletError::ShieldedBroadcastFailed(_)),
            "{spend_path:?}: {settled:?}"
        );
        assert_eq!(
            spendable_and_status(&store, id, &activity_id).await,
            (1, ShieldedActivityStatus::Failed),
            "{spend_path:?}: the notes are free, the row failed"
        );
        drop(store);
        assert!(
            FileBackedShieldedStore::open_path(&path, 100)
                .expect("reopened")
                .pending_redrives(id)
                .expect("records")
                .is_empty(),
            "{spend_path:?}: no record is left"
        );
    }
}

/// Each note-consuming spend path whose record cannot be saved dispatches
/// nothing: the spend is refused, and its notes are released.
#[tokio::test]
async fn should_not_dispatch_a_spend_whose_record_cannot_be_saved() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;

    let wallet_id = [0x75; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7E; 32];
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let sdk_handle = Arc::new(sdk.clone());
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        refuse_record_saves(&path);

        let failure = spend_path
            .broadcast(&sdk_handle, &mut spend, id)
            .await
            .expect_err("its record is not saved");
        assert!(
            matches!(failure.error, PlatformWalletError::ShieldedStoreError(_)),
            "{spend_path:?}: {:?}",
            failure.error
        );
        let request = spend_path
            .transition()
            .broadcast_request_for_state_transition()
            .expect("serializes");
        assert_eq!(
            sdk.mock().request_count(&request).await,
            0,
            "{spend_path:?}: nothing was dispatched"
        );
        let store = Arc::clone(&spend.store);
        let settled = spend_path.settle(spend, wallet_id, id, failure).await;
        assert!(
            matches!(settled, PlatformWalletError::ShieldedStoreError(_)),
            "{spend_path:?}: {settled:?}"
        );
        assert_eq!(
            spendable_and_status(&store, id, &activity_id).await,
            (1, ShieldedActivityStatus::Failed),
            "{spend_path:?}: the notes are free, the row failed"
        );
    }
}

// ── Shields from Platform addresses ────────────────────────────────

/// A signed shield from a Platform address (type 15).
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

/// A node's refusal of a dispatch, as an offline or overloaded endpoint
/// answers one.
fn unavailable() -> dash_sdk::Error {
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::{Code, Status};

    dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
        Status::new(Code::Unavailable, "test"),
    )))
}

/// A stale-nonce verdict on the shield's input, as a broadcast or as the
/// result wait returns one.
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
        })
    } else {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(verdict)))
    }
}

fn wait_timeout() -> dash_sdk::Error {
    dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(80), "waiting".to_string())
}

/// The input address of [`shield_transition`] and the nonce it signed.
const SHIELD_INPUT: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
const SHIELD_NONCE: AddressNonce = 1;

/// What [`shield_transition`] signed: its input addresses and nonces.
fn shield_inputs() -> BTreeMap<PlatformAddress, (AddressNonce, Credits)> {
    shield_transition()
        .inputs()
        .expect("a shield spends from addresses")
        .clone()
}

/// A verified result reading the shield's input address at `nonce`, or
/// with no state when `None`.
fn input_snapshot(nonce: Option<AddressNonce>) -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedAddressInfos(BTreeMap::from([(
        SHIELD_INPUT,
        nonce.map(|nonce| (nonce, 1_000_000)),
    )]))
}

/// An in-memory store holding the pending activity row `activity_id` of a
/// shield of `id`, and the row's entry.
async fn recorded_shield(
    id: SubwalletId,
    activity_id: [u8; 32],
) -> (
    Arc<RwLock<InMemoryShieldedStore>>,
    Option<ShieldedActivityEntry>,
) {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let entry = pending_entry(activity_id);
    store
        .write()
        .await
        .save_activity(id, &entry)
        .expect("the pending row");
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
        .expect("the row reads")
        .expect("the row")
        .status
}

/// Once a dispatch may have reached a node, a shield whose result is not
/// proved is unconfirmed and its row stays pending, never failed: a node's
/// refusal of the broadcast and a consensus verdict on either call
/// included (here a stale nonce, which used to read as a retryable nonce
/// mismatch), as no proof backs an endpoint's answer and a retry signs a
/// second shield. The reason keeps what the broadcast was answered with.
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
            delivery,
            |e: &dash_sdk::Error| e.to_string(),
            || std::future::ready(Err(wait_error)),
        )
        .await;
        let Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "shield",
            reason,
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

/// Only a shield whose transition never left the wallet is failed, its
/// row with it, and nothing waits for its result.
#[tokio::test]
async fn should_report_a_shield_failed_only_when_nothing_was_sent() {
    use dash_sdk::dapi_client::DapiClientError;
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
        )),
        |e: &dash_sdk::Error| e.to_string(),
        || {
            waited.set(true);
            std::future::ready(Err(wait_timeout()))
        },
    )
    .await;
    assert!(
        matches!(
            settled,
            Err(PlatformWalletError::ShieldedBroadcastFailed(_))
        ),
        "{settled:?}"
    );
    assert!(!waited.get(), "nothing was sent, so nothing is waited for");
    assert_eq!(
        shield_status(&store, id, &activity_id).await,
        ShieldedActivityStatus::Failed
    );
}

/// A shield succeeds once its verified result reads every input address
/// at or past the nonce it signed, whatever its broadcast was answered
/// with. Its row stays pending: the result proves the input addresses,
/// not this shield or its note, which the scan confirms.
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
        settle_shield(
            &store,
            None,
            wallet_id,
            id,
            &entry,
            &shield_inputs(),
            delivery,
            |e: &dash_sdk::Error| e.to_string(),
            || std::future::ready(Ok(input_snapshot(Some(proved_nonce)))),
        )
        .await
        .expect("its inputs read spent");
        assert_eq!(
            shield_status(&store, id, &activity_id).await,
            ShieldedActivityStatus::Pending,
            "nonce {proved_nonce}"
        );
    }
}

/// A verified result that does not read the shield's inputs spent shows
/// the shield had not executed at its block, whatever the endpoint that
/// returned it claims: a result of another kind, one that leaves an input
/// out or proves no state for it, and an input still below the nonce the
/// shield signed leave it unconfirmed, its row pending.
#[tokio::test]
async fn should_report_a_shield_unconfirmed_when_its_result_does_not_read_its_inputs_spent() {
    let wallet_id = [0x7A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x83; 32];
    let cases = [
        (
            "a result of another kind",
            StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::from([1; 32])),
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
            BroadcastDelivery::Admitted,
            |e: &dash_sdk::Error| e.to_string(),
            || std::future::ready(Ok(snapshot)),
        )
        .await;
        assert!(
            matches!(
                settled,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "shield",
                    ..
                })
            ),
            "{case}: {settled:?}"
        );
        assert_eq!(
            shield_status(&store, id, &activity_id).await,
            ShieldedActivityStatus::Pending,
            "{case}"
        );
    }

    // A transition that names no input shows nothing spent.
    let (store, entry) = recorded_shield(id, activity_id).await;
    let settled = settle_shield(
        &store,
        None,
        wallet_id,
        id,
        &entry,
        &BTreeMap::new(),
        BroadcastDelivery::Admitted,
        |e: &dash_sdk::Error| e.to_string(),
        || std::future::ready(Ok(input_snapshot(Some(SHIELD_NONCE)))),
    )
    .await;
    assert!(
        matches!(
            settled,
            Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
        ),
        "no input: {settled:?}"
    );
}

/// The broadcast of a signed shield through a network SDK: a node that
/// refuses the connection leaves it unconfirmed and its row pending, as a
/// transport failure cannot show that nothing was sent, and an SDK with
/// no address to send to leaves it failed.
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
    )
    .await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "shield",
                ..
            })
        ),
        "{refused:?}"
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
    )
    .await;
    assert!(
        matches!(
            never_sent,
            Err(PlatformWalletError::ShieldedBroadcastFailed(_))
        ),
        "{never_sent:?}"
    );
    assert_eq!(
        shield_status(&store, id, &activity_id).await,
        ShieldedActivityStatus::Failed
    );
}

// ── Identity create: inputs consumed without the identity ──────────

/// The identity a mock read returns for the tests' identity create.
fn created_identity() -> Identity {
    Identity::new_with_id_and_keys(
        Identifier::from(CREATED_IDENTITY),
        BTreeMap::new(),
        PlatformVersion::latest(),
    )
    .expect("an identity")
}

/// An outcome read the SDK could not prove.
fn unproved() -> dash_sdk::Error {
    dash_sdk::Error::Generic("no proof".to_string())
}

/// The identity create is settled as unable to execute only when every
/// nullifier is spent and the identity is proven absent at or above the
/// height they were spent by. An identity found means it executed,
/// whatever the outcome read says; anything else proves nothing.
#[test]
fn should_judge_an_identity_create_consumed_only_when_its_notes_are_spent_and_its_identity_absent()
{
    let spent_by = |height| {
        Ok(TransitionOutcome::ExecutedOrSuperseded {
            consumed_by_height: height,
        })
    };
    let absent_at = |height| Ok((None, height));

    assert!(matches!(
        judge_identity_create_reads(spent_by(10), absent_at(10)),
        IdentityCreateProbe::InputsConsumed {
            consumed_by_height: 10
        }
    ));
    assert!(matches!(
        judge_identity_create_reads(spent_by(10), absent_at(12)),
        IdentityCreateProbe::InputsConsumed {
            consumed_by_height: 10
        }
    ));
    assert!(
        matches!(
            judge_identity_create_reads(spent_by(10), absent_at(9)),
            IdentityCreateProbe::Unknown
        ),
        "an identity read older than the spend proves nothing"
    );
    assert!(
        matches!(
            judge_identity_create_reads(spent_by(10), Err(unproved())),
            IdentityCreateProbe::Unknown
        ),
        "an identity read that failed proves nothing"
    );
    let still_possible = Ok(TransitionOutcome::StillPossible {
        checked_at_height: 10,
        anchors_recorded_at: None,
        until_height: None,
    });
    assert!(
        matches!(
            judge_identity_create_reads(still_possible, absent_at(10)),
            IdentityCreateProbe::Unknown
        ),
        "unspent notes: it may still execute"
    );
    assert!(
        matches!(
            judge_identity_create_reads(
                Ok(TransitionOutcome::CannotExecute(
                    dash_sdk::platform::transition::outcome::CannotExecuteReason::InputUsed
                )),
                absent_at(10)
            ),
            IdentityCreateProbe::Unknown
        ),
        "a note left free: not this outcome"
    );
    assert!(
        matches!(
            judge_identity_create_reads(Err(unproved()), absent_at(10)),
            IdentityCreateProbe::Unknown
        ),
        "no proven outcome"
    );
    assert!(matches!(
        judge_identity_create_reads(spent_by(10), Ok((Some(created_identity()), 10))),
        IdentityCreateProbe::Created(_)
    ));
    assert!(matches!(
        judge_identity_create_reads(Err(unproved()), Ok((Some(created_identity()), 3))),
        IdentityCreateProbe::Created(_)
    ));
}

/// The nullifier of the explicit dummy spend that pads the tests'
/// identity create to the two actions a bundle carries at least.
const DUMMY_NULLIFIER: [u8; 32] = [0xD0; 32];

/// The node the tests' identity creates are delivered to.
const ENDPOINT: &str = "http://127.0.0.1:3010";

/// An identity create spending exactly `notes`: one action per note,
/// carrying its nullifier, padded with one dummy spend to two actions.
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

/// The nullifiers `transition`'s actions carry, as its outcome read names them.
fn transition_nullifiers(transition: &StateTransition) -> Vec<[u8; 32]> {
    shielded_actions(transition)
        .iter()
        .map(|action| action.nullifier)
        .collect()
}

/// A mock SDK whose node `ENDPOINT` is in its address list, and whose
/// proven reads show `transition`'s anchor recorded, each of its
/// nullifiers spent where `spent` says so, and its identity absent, or
/// `created`. Every answer of
/// a mock SDK is at height 0.
async fn sdk_reading(
    transition: &StateTransition,
    spent: impl Fn(&[u8; 32]) -> bool,
    created: bool,
) -> dash_sdk::Sdk {
    use dash_sdk::query_types::{
        MostRecentShieldedAnchor, NoParamQuery, ShieldedAnchors, ShieldedNullifierStatus,
        ShieldedNullifierStatuses, ShieldedNullifiersQuery,
    };

    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    // The clone shares the SDK's list (`AddressList` holds it behind an `Arc`).
    let mut addresses = sdk.address_list().clone();
    addresses.add(ENDPOINT.parse().expect("an address"));
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![SPEND_ANCHOR])))
        .await
        .expect("the anchor set");
    sdk.mock()
        .expect_fetch(
            NoParamQuery {},
            Some(MostRecentShieldedAnchor(SPEND_ANCHOR)),
        )
        .await
        .expect("the newest anchor");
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
        .expect("the nullifier statuses");
    sdk.mock()
        .expect_fetch(
            Identifier::from(CREATED_IDENTITY),
            created.then(created_identity),
        )
        .await
        .expect("the identity");
    sdk
}

/// An identity create whose result wait fails, with its identity not
/// found, is probed at the node known to hold it: its notes spent and its
/// identity absent report inputs consumed. With no node known to hold it,
/// nothing naming it is read (its result, its identity, its outcome): it
/// stays unconfirmed.
#[tokio::test(start_paused = true)]
async fn should_report_inputs_consumed_only_from_reads_at_the_node_holding_the_create() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::query_types::ShieldedNullifiersQuery;

    let transition = identity_create_spending(&[spend_note()]);
    let node: dash_sdk::sdk::Address = ENDPOINT.parse().expect("an address");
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
        .expect_err("the create did not execute");
        let outcome_read: dash_sdk::dapi_grpc::platform::v0::GetShieldedNullifiersRequest =
            dash_sdk::platform::Query::query(
                &ShieldedNullifiersQuery(transition_nullifiers(&transition)),
                &sdk.query_settings(),
            )
            .expect("a request");
        let reads = sdk.mock().request_count(&outcome_read).await;
        if !known {
            assert_eq!(reads, 0, "no node holds it, so its outcome is not read");
            let result_wait = transition
                .wait_for_state_transition_result_request()
                .expect("a request");
            assert_eq!(
                sdk.mock().request_count(&result_wait).await,
                0,
                "no node holds it, so its result is not waited for"
            );
            let identity_read: dash_sdk::platform::types::identity::IdentityRequest =
                dash_sdk::platform::Query::query(
                    &Identifier::from(CREATED_IDENTITY),
                    &sdk.query_settings(),
                )
                .expect("a request");
            assert_eq!(
                sdk.mock().request_count(&identity_read).await,
                0,
                "no node holds it, so its identity is not fetched"
            );
            assert!(
                matches!(
                    failure.error,
                    PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }
                ),
                "{:?}",
                failure.error
            );
            continue;
        }
        assert!(reads > 0, "the outcome is read at the node");
        assert!(
            matches!(
                failure.error,
                PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
                    identity_id,
                    consumed_by_height: 0,
                    ..
                } if identity_id == Identifier::from(CREATED_IDENTITY)
            ),
            "{:?}",
            failure.error
        );
    }
}

/// A delivered identity create reported as inputs consumed keeps its notes
/// reserved, its record and its pending row for the scan, as an
/// unconfirmed one does. The report keeps its type.
#[tokio::test(start_paused = true)]
async fn should_keep_an_identity_create_reported_inputs_consumed_for_the_scan() {
    let wallet_id = [0x74; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7D; 32];
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let mut spend = ReservedSpend::at(&path, id, activity_id).await;
    let transition = identity_create_spending(&spend.notes);
    // Saved and possibly delivered: the mock answers nothing.
    broadcast_identity_create_with_redrive(
        &Arc::new(dash_sdk::Sdk::new_mock()),
        &spend.store,
        id,
        &spend.entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &spend.notes,
        &mut spend.reservation,
        &transition,
        Identifier::from(CREATED_IDENTITY),
        BTreeMap::new(),
    )
    .await
    .expect_err("the create did not execute");
    let store = Arc::clone(&spend.store);
    let consumed = SpendFailure::from(PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
        identity_id: Identifier::from(CREATED_IDENTITY),
        consumed_by_height: 0,
        reason: "result wait failed".to_string(),
    });
    let settled = SpendPath::IdentityCreate
        .settle(spend, wallet_id, id, consumed)
        .await;

    assert!(
        matches!(
            settled,
            PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. }
        ),
        "{settled:?}"
    );
    let notes = store.read().await.get_all_notes(id).expect("notes");
    assert_eq!(notes.len(), 1, "the input note stays in the store");
    assert!(
        !notes[0].is_spent,
        "the scan marks the note spent, not the report"
    );
    assert_eq!(
        spendable_and_status(&store, id, &activity_id).await,
        (0, ShieldedActivityStatus::Pending),
        "the input stays reserved and the report does not write the row"
    );
    drop(store);
    let records = FileBackedShieldedStore::open_path(&path, 100)
        .expect("reopened")
        .pending_redrives(id)
        .expect("records");
    assert_eq!(records.len(), 1, "the record stays for the scan");
}

/// The probe reads the create's outcome and its identity with proofs: its
/// nullifiers spent and its identity absent is inputs consumed, its
/// identity found is created, its nullifiers free is not settled, and
/// reads that fail prove nothing. Its note spent while the dummy
/// nullifier that pads a single-note create stays free, as another
/// transition spending that note leaves it, is not settled either.
#[tokio::test]
async fn should_probe_an_identity_create_by_its_proven_nullifiers_and_identity() {
    let transition = identity_create_spending(&[spend_note()]);
    let identity_id = Identifier::from(CREATED_IDENTITY);

    let spent = sdk_reading(&transition, |_| true, false).await;
    assert!(matches!(
        probe_identity_create(&spent, &transition, identity_id).await,
        IdentityCreateProbe::InputsConsumed {
            consumed_by_height: 0
        }
    ));
    let created = sdk_reading(&transition, |_| true, true).await;
    assert!(matches!(
        probe_identity_create(&created, &transition, identity_id).await,
        IdentityCreateProbe::Created(_)
    ));
    let free = sdk_reading(&transition, |_| false, false).await;
    assert!(matches!(
        probe_identity_create(&free, &transition, identity_id).await,
        IdentityCreateProbe::Unknown
    ));
    let note_spent_elsewhere = sdk_reading(
        &transition,
        |nullifier| *nullifier != DUMMY_NULLIFIER,
        false,
    )
    .await;
    assert!(matches!(
        probe_identity_create(&note_spent_elsewhere, &transition, identity_id).await,
        IdentityCreateProbe::Unknown
    ));
    let unanswered = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    assert!(matches!(
        probe_identity_create(&unanswered, &transition, identity_id).await,
        IdentityCreateProbe::Unknown
    ));
}

// ── A saved spend is re-broadcast only while its captured context holds ──

/// A mock SDK pinned to v13, and a handle to it.
fn pinned_v13_sdk() -> (dash_sdk::Sdk, Arc<dash_sdk::Sdk>) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(13).expect("v13"))
        .build()
        .expect("mock sdk");
    let handle = Arc::new(sdk.clone());
    (sdk, handle)
}

/// The context of a one-note transfer priced and built at `version`, whose fee is the
/// fee at `version` plus `fee_drift`.
fn transfer_context(version: u32, network: Option<u32>, fee_drift: u64) -> SpendContext {
    SpendContext {
        operation_version: version,
        network_version: network,
        fee_kind: ShieldedFeeKind::Base,
        planned_fee: ShieldedFeeKind::Base
            .compute(
                SPEND_MIN_ACTIONS,
                PlatformVersion::get(version).expect("a version"),
            )
            .expect("a fee")
            + fee_drift,
    }
}

fn saved_transfer(
    attempts: u32,
    spend_context: Option<SpendContext>,
) -> (StateTransition, PendingRedrive) {
    let transition = SpendPath::Shared.transition();
    let record = PendingRedrive {
        activity_id: [0x7D; 32],
        anchor: SPEND_ANCHOR,
        nullifiers: vec![spend_note().nullifier],
        st_bytes: transition.serialize_to_bytes().expect("serializes"),
        attempts,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context,
        anchor_height: Some(SPEND_ANCHOR_HEIGHT),
    };
    (transition, record)
}

/// The recovery pass re-broadcasts a saved spend only while the context it was priced and
/// built in still holds: the SDK builds at the captured version, the network it verified
/// runs that version, and the fee at it is the planned one. Otherwise (the network moved
/// to another version, the SDK's version differs from the captured one, or the fee is not
/// the planned one) nothing is sent, the attempt is not claimed and the record stays with
/// its notes, as a spend that was claimed before stays as it was. A record with no
/// context is re-broadcast as ever.
#[tokio::test]
async fn should_not_rebroadcast_a_saved_spend_whose_captured_context_no_longer_holds() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;

    // The case, the saved context, the network version the SDK verified, the attempts
    // already claimed, and whether recovery re-broadcasts.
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
            handle
                .mock_verified_protocol_version(network)
                .expect("a mock SDK");
        }
        let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        let id = SubwalletId::new([0x5E; 32], 0);
        let (transition, record) = saved_transfer(attempts, context);
        store.write().await.arm_redrive(id, record).expect("armed");
        let recorded = [SPEND_ANCHOR].into_iter().collect();

        redrive_pending_spends(&handle, &store, id, &recorded, &CancellationToken::new()).await;

        let request = transition
            .broadcast_request_for_state_transition()
            .expect("serializes");
        let sent = sdk.mock().request_count(&request).await;
        let left = store.read().await.pending_redrives(id).expect("records");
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

/// The network version another task verifies while the recovery pass waits for the claim
/// lock of a saved spend is not broadcast around: the context is checked again once the
/// claim is held, right before the broadcast, so the saved bytes are not sent under a fee
/// schedule the spend was not priced in.
#[tokio::test]
async fn should_not_rebroadcast_a_saved_spend_whose_context_moved_while_the_claim_waited() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use std::task::{Context, Poll, Waker};

    let (mut sdk, handle) = pinned_v13_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x5F; 32], 0);
    let (transition, record) = saved_transfer(0, Some(transfer_context(13, None, 0)));
    store.write().await.arm_redrive(id, record).expect("armed");
    let recorded = [SPEND_ANCHOR].into_iter().collect();

    // A reader lets the pass load its records, and holds its claim (a write) back.
    let reader = store.read().await;
    let cancel = CancellationToken::new();
    let mut recovery = Box::pin(redrive_pending_spends(
        &handle, &store, id, &recorded, &cancel,
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(
        recovery.as_mut().poll(&mut cx).is_pending(),
        "the pass waits for the claim lock"
    );
    // Another task verifies a newer protocol version meanwhile.
    handle
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .expect("a mock SDK");
    drop(reader);
    let Poll::Ready(()) = recovery.as_mut().poll(&mut cx) else {
        panic!("the pass finishes once the claim lock is free");
    };

    let request = transition
        .broadcast_request_for_state_transition()
        .expect("serializes");
    assert_eq!(
        sdk.mock().request_count(&request).await,
        0,
        "nothing is sent"
    );
    assert_eq!(
        store
            .read()
            .await
            .pending_redrives(id)
            .expect("records")
            .len(),
        1,
        "the record stays"
    );
    assert_eq!(
        store.read().await.pending_redrives(id).expect("records")[0].attempts,
        0,
        "no attempt is claimed, so the spend that saved the record can still retire it"
    );
}

/// Recovery re-broadcasts a saved spend in single dispatches, as the foreground spend
/// does, at the SDK's configured budget: none of them is left to the SDK's own retry
/// loop, which no check runs inside of.
#[tokio::test]
async fn should_rebroadcast_a_saved_spend_in_single_checked_dispatches() {
    use crate::broadcast_outcome::spend_broadcast_dispatches;
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;

    let (mut sdk, handle) = pinned_v13_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x60; 32], 0);
    let (transition, record) = saved_transfer(0, Some(transfer_context(13, None, 0)));
    store.write().await.arm_redrive(id, record).expect("armed");
    let recorded = [SPEND_ANCHOR].into_iter().collect();

    redrive_pending_spends(&handle, &store, id, &recorded, &CancellationToken::new()).await;

    let request = transition
        .broadcast_request_for_state_transition()
        .expect("serializes");
    assert_eq!(
        sdk.mock().request_count(&request).await,
        spend_broadcast_dispatches(&handle, None),
        "every failed dispatch is followed by another, up to the budget"
    );
    let left = store.read().await.pending_redrives(id).expect("records");
    assert_eq!(left.len(), 1, "the record stays");
    assert_eq!(left[0].attempts, 1, "one attempt is claimed for the pass");
}

/// The SDK learns a newer verified network version during recovery's first, failed
/// transport attempt: no second attempt is sent under the fee schedule the spend was not
/// priced in, whatever the SDK's retry budget. The first attempt may have been delivered,
/// so the record stays with its notes reserved, and its attempt stays counted.
#[tokio::test]
async fn should_not_send_another_recovery_attempt_when_the_version_is_learned_during_the_first() {
    use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;

    let (mut sdk, handle) = pinned_v13_sdk();
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = SubwalletId::new([0x61; 32], 0);
    let (transition, record) = saved_transfer(0, Some(transfer_context(13, None, 0)));
    store.write().await.arm_redrive(id, record).expect("armed");
    let recorded = [SPEND_ANCHOR].into_iter().collect();

    // The mock transport logs each execution after counting it and before it answers:
    // the first one is where the SDK learns the newer version.
    let learner = Arc::clone(&handle);
    let learned = std::sync::atomic::AtomicBool::new(false);
    let _recording = RecordingGuard::install(RecordedEvents::with_hook(move |message| {
        if message == "mock execute" && !learned.swap(true, std::sync::atomic::Ordering::SeqCst) {
            learner
                .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
                .expect("a mock SDK");
        }
    }));

    redrive_pending_spends(&handle, &store, id, &recorded, &CancellationToken::new()).await;

    let request = transition
        .broadcast_request_for_state_transition()
        .expect("serializes");
    assert_eq!(
        sdk.mock().request_count(&request).await,
        1,
        "the first attempt is the only one sent"
    );
    let left = store.read().await.pending_redrives(id).expect("records");
    assert_eq!(left.len(), 1, "the record stays");
    assert_eq!(left[0].attempts, 1, "the claimed attempt stays counted");
}

/// A shielded spend's dispatches check the context before each one, and a check that
/// refuses a later dispatch after an earlier one may have been delivered reads as an
/// unconfirmed spend, which keeps the notes reserved; refused before the first dispatch
/// it reads as a spend that never left the wallet.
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
    .expect_err("the second dispatch is refused");
    assert_eq!(calls.get(), 2, "the check runs before each dispatch");
    assert!(!failure.never_delivered);
    assert!(
        matches!(
            failure.error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "transfer",
                ..
            }
        ),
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
    .expect_err("the first dispatch is refused");
    assert!(failure.never_delivered);
    assert!(matches!(
        failure.error,
        PlatformWalletError::ShieldedBuildError(_)
    ));
}

/// A spend whose context stopped holding right after its record was saved is refused as
/// never delivered, and the process exits before that settles it: the record is still in
/// the store a restart opens, with its context, and the redrive pass of the restarted
/// wallet does not broadcast it once the network it verifies runs another version.
#[tokio::test]
async fn should_not_redrive_after_a_restart_a_spend_refused_right_after_its_record_was_saved() {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use std::task::{Context, Waker};

    let id = SubwalletId::new([0x74; 32], 0);
    let dir = tempfile::tempdir().expect("a directory");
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
        id,
        &entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &notes,
        &mut reservation,
        &transition,
        "transfer",
        Some(context),
        // The network moved after the record was saved.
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
    // The process exits before the failure settles: nothing runs, not even the
    // reservation's release of the notes and their record. Handed over, the
    // guard drops without releasing them, and with it goes the last handle
    // on the store, whose file the restart opens.
    drop(spend);
    reservation.hand_over();
    drop(reservation);
    drop(store);

    let (mut restarted_sdk, restarted_handle) = pinned_v13_sdk();
    restarted_handle
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .expect("a mock SDK");
    let restarted = Arc::new(RwLock::new(restarted_store(&path, id)));
    assert_eq!(
        restarted
            .read()
            .await
            .pending_redrives(id)
            .expect("records")[0]
            .spend_context,
        Some(context),
        "the record kept its context across the restart"
    );

    let recorded = [SPEND_ANCHOR].into_iter().collect();
    redrive_pending_spends(
        &restarted_handle,
        &restarted,
        id,
        &recorded,
        &CancellationToken::new(),
    )
    .await;

    let request = transition
        .broadcast_request_for_state_transition()
        .expect("serializes");
    assert_eq!(
        restarted_sdk.mock().request_count(&request).await,
        0,
        "the redrive does not broadcast it"
    );
    let left = restarted
        .read()
        .await
        .pending_redrives(id)
        .expect("records");
    assert_eq!((left.len(), left[0].attempts), (1, 0), "kept, unclaimed");
}
