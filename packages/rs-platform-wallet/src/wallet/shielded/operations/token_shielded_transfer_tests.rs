use super::*;
use crate::write_evidence::test_waits::full_wait;
use crate::{
    broadcast_outcome::test_sdks::cold_sdk_without_answers,
    test_support::prelude::*,
    wallet::shielded::{
        dispatch::{tests::RecordingHook, DispatchedNote, ShieldedDispatchKind},
        file_store::FileBackedShieldedStore,
        token_pool::{insert_note_for_test, TokenPoolNote},
    },
};
use dash_sdk::SdkBuilder;
use dpp::data_contract::{
    associated_token::token_configuration::{v0::TokenConfigurationV0, v1::TokenConfigurationV1},
    config::DataContractConfig,
    v1::DataContractV1,
    TokenConfiguration,
};
use drive_proof_verifier::types::{NoParamQuery, ShieldedAnchors, TokenShieldedPoolQuery};
use grovedb_commitment_tree::ProvingKey;

const WALLET_ID: [u8; 32] = [0x72; 32];
const CONTRACT_ID: [u8; 32] = [0x46; 32];

#[test]
fn should_record_a_token_spend_as_bound_only_from_protocol_version_15() {
    assert!(!token_bundle_binds_fee_bundle(
        PlatformVersion::get(14).unwrap()
    ));
    assert!(token_bundle_binds_fee_bundle(
        PlatformVersion::get(15).unwrap()
    ));
    assert!(token_bundle_binds_fee_bundle(PlatformVersion::latest()));
}

/// A prover the transfers here never reach: each stops before the build.
struct UnreachableProver;
impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

fn subwallet() -> SubwalletId {
    SubwalletId::new(WALLET_ID, 0)
}

fn token_id() -> Identifier {
    Identifier::from(calculate_token_id(&CONTRACT_ID, 0))
}

fn credit_note(value: u64, index: u8) -> ShieldedNote {
    ShieldedNote {
        position: u64::from(index),
        ..fixtures::note(
            [index.wrapping_add(1); 32],
            [0x6B ^ index; 32],
            value,
            vec![],
        )
    }
}

fn token_note(value: u64, index: u8) -> TokenPoolNote {
    TokenPoolNote {
        id: subwallet(),
        token_id: token_id(),
        position: u64::from(index),
        cmx: [index.wrapping_add(1); 32],
        nullifier: [0x9C ^ index; 32],
        value,
        note_data: vec![0; 115],
        block_height: 1,
        is_spent: false,
        reserved_by: None,
    }
}

fn token_contract() -> DataContract {
    let platform_version = PlatformVersion::latest();
    DataContract::V1(DataContractV1 {
        id: Identifier::from(CONTRACT_ID),
        version: 1,
        owner_id: Identifier::from([0x47; 32]),
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(platform_version).unwrap(),
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::from([(
            0,
            TokenConfiguration::V1(TokenConfigurationV1::from_v0(
                TokenConfigurationV0::default_most_restrictive(),
                true,
            )),
        )]),
        keywords: vec![],
        description: None,
    })
}

async fn pool_sdk() -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(Identifier::from(CONTRACT_ID), Some(token_contract()))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            TokenShieldedPoolQuery {
                token_id: token_id(),
            },
            Some(ShieldedAnchors(vec![[0xEF; 32]])),
        )
        .await
        .unwrap();
    Arc::new(sdk)
}

async fn store_with(
    dir: &tempfile::TempDir,
    credit: &[ShieldedNote],
    tokens: &[TokenPoolNote],
) -> Arc<RwLock<FileBackedShieldedStore>> {
    let store = FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100).unwrap();
    let store = Arc::new(RwLock::new(store));
    for note in credit {
        store.write().await.save_note(subwallet(), note).unwrap();
    }
    for note in tokens {
        store
            .read()
            .await
            .with_token_pool_conn(|conn| insert_note_for_test(conn, note))
            .unwrap();
    }
    store
}

async fn transfer(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    amount: TokenAmount,
) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
    let keys = fixtures::orchard_keys(&[0x43; 64], 0);
    let recipient = default_orchard_address(&keys.viewing_keys()).unwrap();
    token_shielded_transfer(
        sdk,
        store,
        None,
        WALLET_ID,
        &keys,
        0,
        Identifier::from(CONTRACT_ID),
        0,
        &recipient,
        amount,
        &UnreachableProver,
    )
    .await
}

async fn unshield(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    amount: TokenAmount,
) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
    let keys = fixtures::orchard_keys(&[0x43; 64], 0);
    token_unshield(
        sdk,
        store,
        None,
        WALLET_ID,
        &keys,
        0,
        Identifier::from(CONTRACT_ID),
        0,
        Identifier::from([0x5E; 32]),
        amount,
        &UnreachableProver,
    )
    .await
}

async fn assert_nothing_held(store: &Arc<RwLock<FileBackedShieldedStore>>, credit: usize) {
    let store = store.read().await;
    assert_eq!(store.get_unspent_notes(subwallet()).unwrap().len(), credit);
    let held = store
        .with_token_pool_conn(|conn| token_pool::notes(conn, subwallet(), token_id()))
        .unwrap();
    assert!(held.iter().all(|note| note.reserved_by.is_none()));
    assert!(store.pending_redrives(subwallet()).unwrap().is_empty());
    assert!(store.get_activity(subwallet(), 0, 10).unwrap().is_empty());
}

#[tokio::test]
async fn should_refuse_a_zero_token_spend_as_not_sent_before_any_request() {
    let dir = tempfile::tempdir().unwrap();
    let sdk = Arc::new(SdkBuilder::new_mock().build().unwrap());
    let store = store_with(&dir, &[], &[]).await;
    for refused in [
        transfer(&sdk, &store, 0).await,
        unshield(&sdk, &store, 0).await,
    ] {
        let err = refused.unwrap_err();
        assert_matches!(
            err.dispatched_source(),
            PlatformWalletError::ShieldedBuildError(message) if message == "amount must be > 0"
        );
        assert_eq!(
            err.payment_delivery(),
            crate::error::PaymentDelivery::NotSent
        );
        assert!(!err.is_retryable());
    }
    assert_nothing_held(&store, 0).await;
}

#[tokio::test]
async fn should_refuse_a_token_transfer_its_token_notes_cannot_cover_without_reserving() {
    let dir = tempfile::tempdir().unwrap();
    let sdk = pool_sdk().await;
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;

    let err = transfer(&sdk, &store, 11).await.unwrap_err();
    assert_matches!(
        err,
        PlatformWalletError::TokenShieldedInsufficientBalance {
            available: 10,
            required: 11,
            ..
        }
    );
    assert_nothing_held(&store, 1).await;
}

#[tokio::test]
async fn should_release_the_token_notes_when_the_fee_cannot_be_paid() {
    let dir = tempfile::tempdir().unwrap();
    let sdk = pool_sdk().await;
    let store = store_with(&dir, &[credit_note(1, 0)], &[token_note(10, 0)]).await;

    let err = transfer(&sdk, &store, 5).await.unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedInsufficientBalance { .. });
    assert_nothing_held(&store, 1).await;
}

#[tokio::test]
async fn should_release_both_reservations_of_a_transfer_that_fails_before_its_broadcast() {
    let dir = tempfile::tempdir().unwrap();
    let sdk = pool_sdk().await;
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;

    transfer(&sdk, &store, 5).await.unwrap_err();
    assert_nothing_held(&store, 1).await;
}

const TOKEN_SHIELDED_TRANSFER_OPERATION: &str = "token shielded transfer";

fn placeholder_transfer() -> StateTransition {
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
    use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;

    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    StateTransition::TokenShieldedTransferWithShieldedFee(
        TokenShieldedTransferWithShieldedFeeTransition::V0(
            TokenShieldedTransferWithShieldedFeeTransitionV0 {
                data_contract_id: Identifier::from(CONTRACT_ID),
                token_contract_position: 0,
                token_id: token_id(),
                token_actions: vec![action.clone(), action.clone()],
                token_anchor: [7; 32],
                token_proof: vec![8; 64],
                token_binding_signature: [9; 64],
                fee_actions: vec![action.clone(), action],
                fee_anchor: [7; 32],
                fee_proof: vec![8; 64],
                fee_binding_signature: [9; 64],
                credit_amount: 2_000,
            },
        ),
    )
}

fn pending_transfer_entry(
    fee_note: &ShieldedNote,
) -> super::super::activity::ShieldedActivityEntry {
    super::super::activity::ShieldedActivityEntry {
        fee: Some(1_000),
        counterparty: Some(token_id().to_vec()),
        note_cmxs: vec![[0xC2; 32]],
        spent_nullifiers: vec![fee_note.nullifier],
        ..fixtures::outgoing([0xE2; 32], ShieldedActivityKind::TokenShieldedTransfer, 5)
    }
}

async fn transfer_with_outcome(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    fee_note: &ShieldedNote,
    outcome: Result<StateTransitionProofResult, SpendFailure>,
) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
    transfer_through(store, None, fee_note, || outcome).await
}

/// A pool-paid token transfer of 5 up to its broadcast, which `broadcast` answers, with `hook`
/// as the host's.
async fn transfer_through(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    hook: Option<&dyn ShieldedDispatch>,
    fee_note: &ShieldedNote,
    broadcast: impl FnOnce() -> Result<StateTransitionProofResult, SpendFailure>,
) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
    let entry = pending_transfer_entry(fee_note);
    let (token_notes, mut token_reservation) =
        reserve_token_notes(&*store.read().await, subwallet(), token_id(), 5, 3).unwrap();
    let mut reservation = {
        let mut locked = store.write().await;
        locked.save_activity(subwallet(), &entry).unwrap();
        mark_notes_pending(
            &mut *locked,
            store,
            subwallet(),
            std::slice::from_ref(fee_note),
        )
        .unwrap()
    };
    token_reservation
        .rekey(&*store.read().await, entry.id, true)
        .unwrap();
    let pending_entry = Some(entry);
    let result = save_spend_then_broadcast(
        store,
        None,
        hook.map(|hook| SpendDispatch {
            hook,
            token_notes: &token_notes,
        }),
        subwallet(),
        &pending_entry,
        [7; 32],
        0,
        std::slice::from_ref(fee_note),
        &mut reservation,
        &placeholder_transfer(),
        TOKEN_SHIELDED_TRANSFER_OPERATION,
        None,
        None,
        || Ok(()),
        || std::future::ready(broadcast().map(full_wait)),
    )
    .await;
    settle_token_pool_spend(
        store,
        None,
        WALLET_ID,
        subwallet(),
        token_id(),
        &pending_entry,
        reservation,
        token_reservation,
        TOKEN_SHIELDED_TRANSFER_OPERATION,
        WriteStep::TokenShieldedTransferWithShieldedFee,
        result,
    )
    .await
}

async fn settled_state(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
) -> (ShieldedActivityStatus, bool, Option<[u8; 32]>, usize) {
    let store = store.read().await;
    let status = store
        .get_activity_by_entry_id(subwallet(), &[0xE2; 32])
        .unwrap()
        .unwrap()
        .status;
    let fee_reserved = store.get_unspent_notes(subwallet()).unwrap().is_empty();
    let token_holder = store
        .with_token_pool_conn(|conn| token_pool::notes(conn, subwallet(), token_id()))
        .unwrap()[0]
        .reserved_by;
    let records = store.pending_redrives(subwallet()).unwrap().len();
    (status, fee_reserved, token_holder, records)
}

/// A pool-paid token transfer is put to the host's hook with both sides of what it spends, and a
/// refusal sends nothing and frees the fee note, the token note and the record.
#[tokio::test]
async fn should_send_no_token_transfer_a_dispatch_hook_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let fee_note = credit_note(1_000_000_000_000, 0);
    let store = store_with(&dir, std::slice::from_ref(&fee_note), &[token_note(10, 0)]).await;
    let hook = RecordingHook::new(false);
    let error = transfer_through(&store, Some(&hook), &fee_note, || panic!("never broadcast"))
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::ShieldedDispatchRefused { .. });
    assert_eq!(
        settled_state(&store).await,
        (ShieldedActivityStatus::Failed, false, None, 0)
    );
    let shown = hook.shown();
    let [payload] = shown.as_slice() else {
        panic!("shown once, got {shown:?}")
    };
    assert_eq!(
        payload.kind,
        ShieldedDispatchKind::TokenTransfer {
            token_id: token_id().to_buffer()
        }
    );
    assert_eq!(payload.activity_id, [0xE2; 32]);
    assert_eq!(payload.selected_notes, [DispatchedNote::from(&fee_note)]);
    assert_eq!(
        payload.token_spend.as_ref().unwrap().selected_notes,
        [DispatchedNote::from(&token_note(10, 0))]
    );
}

/// A pool-paid token transfer whose hook accepts it goes on to its broadcast.
#[tokio::test]
async fn should_broadcast_a_token_transfer_its_dispatch_hook_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let fee_note = credit_note(1_000_000_000_000, 0);
    let store = store_with(&dir, std::slice::from_ref(&fee_note), &[token_note(10, 0)]).await;
    let hook = RecordingHook::new(true);
    let outcome = transfer_through(&store, Some(&hook), &fee_note, || {
        assert_eq!(hook.shown().len(), 1, "the hook runs before the broadcast");
        Ok(StateTransitionProofResult::VerifiedShieldedNullifiers(
            vec![],
        ))
    })
    .await
    .unwrap();
    assert_eq!(outcome.value, ShieldedTokenSpendOutcome::Submitted);
}

/// A token pool spend paid from the credit pool is reported under the step of the transition
/// its target makes: a transfer inside the pool and an unshield to an identity each their own.
#[test]
fn should_read_the_step_of_a_token_pool_spend_off_its_target() {
    let keys = fixtures::orchard_keys(&[0x43; 64], 0);
    let recipient = default_orchard_address(&keys.viewing_keys()).unwrap();

    assert_eq!(
        TokenPoolSpendTarget::ShieldedTransfer {
            recipient: &recipient
        }
        .step(),
        WriteStep::TokenShieldedTransferWithShieldedFee
    );
    assert_eq!(
        TokenPoolSpendTarget::Unshield {
            recipient_id: Identifier::from([0x5E; 32])
        }
        .step(),
        WriteStep::TokenUnshieldWithShieldedFee
    );
}

#[tokio::test]
async fn should_keep_an_accepted_transfer_pending_with_its_notes_held() {
    let dir = tempfile::tempdir().unwrap();
    let fee_note = credit_note(1_000_000_000_000, 0);
    let store = store_with(&dir, std::slice::from_ref(&fee_note), &[token_note(10, 0)]).await;
    let outcome = transfer_with_outcome(
        &store,
        &fee_note,
        Ok(StateTransitionProofResult::VerifiedShieldedNullifiers(
            vec![],
        )),
    )
    .await
    .unwrap();
    // An accepted transfer hands back what its wait established, whole, under its own step.
    // The wait shows the state the transfer affects, not that it executed: it stays pending.
    assert_eq!(
        outcome,
        Written::waited(
            WriteStep::TokenShieldedTransferWithShieldedFee,
            full_wait(ShieldedTokenSpendOutcome::Submitted)
        )
    );
    assert_eq!(
        settled_state(&store).await,
        (ShieldedActivityStatus::Pending, true, Some([0xE2; 32]), 1)
    );
}

#[tokio::test]
async fn should_keep_an_unconfirmed_transfer_pending_with_its_notes_held() {
    let dir = tempfile::tempdir().unwrap();
    let fee_note = credit_note(1_000_000_000_000, 0);
    let store = store_with(&dir, std::slice::from_ref(&fee_note), &[token_note(10, 0)]).await;
    let err = transfer_with_outcome(
        &store,
        &fee_note,
        Err(SpendFailure::from(
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_SHIELDED_TRANSFER_OPERATION,
                reason: "the result wait timed out".to_string(),
                refusal: None,
            },
        )),
    )
    .await
    .unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. });
    assert_eq!(
        settled_state(&store).await,
        (ShieldedActivityStatus::Pending, true, Some([0xE2; 32]), 1)
    );
}

#[tokio::test]
async fn should_release_both_reservations_of_a_transfer_never_delivered() {
    let dir = tempfile::tempdir().unwrap();
    let fee_note = credit_note(1_000_000_000_000, 0);
    let store = store_with(&dir, std::slice::from_ref(&fee_note), &[token_note(10, 0)]).await;
    let err = transfer_with_outcome(
        &store,
        &fee_note,
        Err(SpendFailure {
            error: PlatformWalletError::ShieldedBroadcastFailed("refused".to_string()),
            never_delivered: true,
        }),
    )
    .await
    .unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedBroadcastFailed(_));
    assert_eq!(
        settled_state(&store).await,
        (ShieldedActivityStatus::Failed, false, None, 0)
    );
}

#[tokio::test]
async fn should_refuse_and_release_a_token_unshield_as_the_transfer_does() {
    let dir = tempfile::tempdir().unwrap();
    let sdk = pool_sdk().await;
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;
    let err = unshield(&sdk, &store, 11).await.unwrap_err();
    assert_matches!(
        err,
        PlatformWalletError::TokenShieldedInsufficientBalance { .. }
    );
    assert_nothing_held(&store, 1).await;

    let sdk = pool_sdk().await;
    unshield(&sdk, &store, 5).await.unwrap_err();
    assert_nothing_held(&store, 1).await;
}

#[tokio::test]
async fn should_preview_the_refusals_a_token_pool_spend_meets_on_its_notes() {
    let platform_version = PlatformVersion::latest();
    let kind = TokenPoolSpendKind::Unshield;
    let preview = |store| async move {
        token_pool_spend_preview(store, subwallet(), token_id(), 0, kind, 5, platform_version).await
    };

    let dir = tempfile::tempdir().unwrap();
    let store = store_with(&dir, &[credit_note(1, 0)], &[token_note(10, 0)]).await;
    let err = token_pool_spend_preview(
        &store,
        subwallet(),
        token_id(),
        0,
        kind,
        0,
        platform_version,
    )
    .await
    .unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedBuildError(_));
    let err = preview(&store).await.unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedInsufficientBalance { .. });
    assert_nothing_held(&store, 1).await;

    // Dust notes: as many as fit beside the token bundle do not pay the
    // fee at that count, so more would be needed than fit.
    let max_fee_notes = kind.max_fee_notes(2, platform_version).unwrap();
    let fee_at_max = kind.fee(2, max_fee_notes.max(2), platform_version).unwrap();
    let dust = fee_at_max / max_fee_notes as u64 - 1;
    let dust_notes: Vec<ShieldedNote> = (0..50).map(|i| credit_note(dust, i)).collect();
    let dir = tempfile::tempdir().unwrap();
    let store = store_with(&dir, &dust_notes, &[token_note(10, 0)]).await;
    let err = preview(&store).await.unwrap_err();
    assert_matches!(
            err,
            PlatformWalletError::ShieldedTooManyNotes { max_notes, .. }
                if max_notes == max_fee_notes);
    assert_nothing_held(&store, 50).await;
}

#[tokio::test]
async fn should_refuse_a_token_spend_preview_when_the_sdk_is_not_at_the_network_version() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;
    let latest = PlatformVersion::latest();
    let sdk_at = |verified: u32| {
        let sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(latest)
            .build()
            .unwrap();
        sdk.mock_verified_protocol_version(verified).unwrap();
        sdk
    };
    let kind = TokenPoolSpendKind::Unshield;

    let skewed = sdk_at(latest.protocol_version - 1);
    let err = token_pool_spend_preview_for(&skewed, &store, subwallet(), token_id(), 0, kind, 5)
        .await
        .unwrap_err();
    assert_matches!(
            err,
            PlatformWalletError::ShieldedProtocolVersionMismatch { sdk_version, network_version }
                if sdk_version == latest.protocol_version
                    && network_version == latest.protocol_version - 1);

    let agreeing = sdk_at(latest.protocol_version);
    let preview =
        token_pool_spend_preview_for(&agreeing, &store, subwallet(), token_id(), 0, kind, 5)
            .await
            .unwrap();
    assert_eq!(preview.fee, quoted_token_fee(kind, 5, latest));
    assert_nothing_held(&store, 1).await;
}

#[tokio::test]
async fn should_class_every_token_spend_preview_refusal_as_never_sent() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with(&dir, &[credit_note(1, 0)], &[token_note(10, 0)]).await;
    let latest = PlatformVersion::latest();
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(latest)
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest.protocol_version)
        .unwrap();
    let kind = TokenPoolSpendKind::Unshield;

    let zero = token_pool_spend_preview_for(&sdk, &store, subwallet(), token_id(), 0, kind, 0)
        .await
        .unwrap_err();
    assert_matches!(
        zero.dispatched_source(),
        PlatformWalletError::ShieldedBuildError(_)
    );
    assert_eq!(
        zero.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );

    let short = token_pool_spend_preview_for(&sdk, &store, subwallet(), token_id(), 0, kind, 5)
        .await
        .unwrap_err();
    assert_matches!(
        short,
        PlatformWalletError::ShieldedInsufficientBalance { .. }
    );
    assert_eq!(
        short.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert_nothing_held(&store, 1).await;
}

#[tokio::test]
async fn should_bound_a_token_unshield_amount_and_not_a_transfer() {
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;

    let platform_version = PlatformVersion::latest();
    let dir = tempfile::tempdir().unwrap();
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;
    let preview = |kind, amount| {
        let store = &store;
        async move {
            token_pool_spend_preview(
                store,
                subwallet(),
                token_id(),
                0,
                kind,
                amount,
                platform_version,
            )
            .await
        }
    };
    let over = preview(TokenPoolSpendKind::Unshield, MAX_DISTRIBUTION_PARAM + 1)
        .await
        .unwrap_err();
    assert_matches!(over, PlatformWalletError::InvalidParameter(_));
    for (kind, amount) in [
        (TokenPoolSpendKind::Unshield, MAX_DISTRIBUTION_PARAM),
        (
            TokenPoolSpendKind::ShieldedTransfer,
            MAX_DISTRIBUTION_PARAM + 1,
        ),
    ] {
        let err = preview(kind, amount).await.unwrap_err();
        assert_matches!(
            err,
            PlatformWalletError::TokenShieldedInsufficientBalance { .. },
            "{kind:?} {amount}: got {err:?}"
        );
    }

    let sdk = pool_sdk().await;
    let err = unshield(&sdk, &store, MAX_DISTRIBUTION_PARAM + 1)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::InvalidParameter(_));
    assert_nothing_held(&store, 1).await;
}

#[tokio::test]
async fn should_preview_the_fee_and_notes_the_spend_reserves() {
    let platform_version = PlatformVersion::latest();
    let dir = tempfile::tempdir().unwrap();
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0), credit_note(5, 1)],
        &[token_note(10, 0), token_note(3, 1)],
    )
    .await;
    for kind in [
        TokenPoolSpendKind::ShieldedTransfer,
        TokenPoolSpendKind::Unshield,
    ] {
        let preview = token_pool_spend_preview(
            &store,
            subwallet(),
            token_id(),
            0,
            kind,
            12,
            platform_version,
        )
        .await
        .unwrap();
        let (token_notes, token_reservation) = reserve_token_notes(
            &*store.read().await,
            subwallet(),
            token_id(),
            12,
            kind.max_token_notes(platform_version).unwrap(),
        )
        .unwrap();
        let token_actions = token_pool_spend_token_actions(token_notes.len());
        let (fee_notes, _, fee, reservation) = reserve_notes_covering_at_most(
            &store,
            subwallet(),
            0,
            2,
            token_spend_fee(kind, token_actions, 0, 12),
            kind.max_fee_notes(token_actions, platform_version).unwrap(),
            platform_version,
        )
        .await
        .unwrap();
        assert_eq!(
            (preview.token_notes, preview.fee_notes, preview.fee),
            (token_notes.len(), fee_notes.len(), fee),
            "{kind:?}"
        );
        reservation.cancel().await;
        token_reservation.release(&*store.read().await);
    }
    assert_nothing_held(&store, 2).await;
}

#[tokio::test]
async fn should_preview_a_token_pool_spend_without_reserving() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0), token_note(3, 1)],
    )
    .await;
    let platform_version = PlatformVersion::latest();
    for kind in [
        TokenPoolSpendKind::ShieldedTransfer,
        TokenPoolSpendKind::Unshield,
    ] {
        let preview = token_pool_spend_preview(
            &store,
            subwallet(),
            token_id(),
            0,
            kind,
            12,
            platform_version,
        )
        .await
        .unwrap();
        assert_eq!((preview.token_notes, preview.fee_notes), (2, 1));
        assert_eq!(preview.fee, quoted_token_fee(kind, 12, platform_version));
    }
    let err = token_pool_spend_preview(
        &store,
        subwallet(),
        token_id(),
        0,
        TokenPoolSpendKind::Unshield,
        14,
        platform_version,
    )
    .await
    .unwrap_err();
    assert_matches!(
        err,
        PlatformWalletError::TokenShieldedInsufficientBalance { .. }
    );
    assert_nothing_held(&store, 1).await;
}

fn quoted_token_fee(kind: TokenPoolSpendKind, amount: u64, pv: &PlatformVersion) -> u64 {
    let spend = token_spend_fee(kind, 2, 0, amount).1.unwrap();
    spend
        .quote(
            2,
            kind.fee(2, 2, pv).unwrap(),
            0.into(),
            StateTransitionForm::Legacy,
            pv,
        )
        .unwrap()
        .fee
}

#[tokio::test]
async fn should_preview_archive_spends_at_position_zero_with_exact_fee_notes() {
    let pv = PlatformVersion::latest();
    for kind in [
        TokenPoolSpendKind::ShieldedTransfer,
        TokenPoolSpendKind::Unshield,
    ] {
        let spend = match kind {
            TokenPoolSpendKind::ShieldedTransfer => PoolSpend::TokenTransfer {
                actions: 2,
                position: 0,
            },
            TokenPoolSpendKind::Unshield => PoolSpend::TokenUnshield {
                actions: 2,
                position: 0,
                amount: 5,
            },
        };
        let fee = spend
            .quote(
                2,
                kind.fee(2, 2, pv).unwrap(),
                0.into(),
                StateTransitionForm::Legacy,
                pv,
            )
            .unwrap()
            .fee;
        let dir = tempfile::tempdir().unwrap();
        let store = store_with(&dir, &[credit_note(fee, 0)], &[token_note(10, 0)]).await;
        let preview = token_pool_spend_preview(&store, subwallet(), token_id(), 0, kind, 5, pv)
            .await
            .unwrap();
        assert_eq!((preview.fee, preview.fee_notes), (fee, 1));
        assert_nothing_held(&store, 1).await;
    }
}

#[tokio::test]
async fn should_quote_a_token_spend_at_the_network_s_version_before_any_other_proved_read() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;
    let v14 = PlatformVersion::get(14).unwrap();
    let latest = PlatformVersion::latest();
    let kind = TokenPoolSpendKind::Unshield;
    let quote = |sdk: dash_sdk::Sdk| {
        let store = &store;
        async move {
            token_pool_spend_preview_for(&sdk, store, subwallet(), token_id(), 0, kind, 5)
                .await
                .unwrap()
                .fee
        }
    };
    assert!(quoted_token_fee(kind, 5, v14) < quoted_token_fee(kind, 5, latest));

    let behind = fixtures::sdk_behind_its_network(14, latest.protocol_version).await;
    assert_eq!(quote(behind).await, quoted_token_fee(kind, 5, latest));

    // No node answers: the preview still does, at the version the SDK starts from.
    let offline = SdkBuilder::new_mock()
        .with_initial_version(v14)
        .build()
        .unwrap();
    assert_eq!(quote(offline).await, quoted_token_fee(kind, 5, v14));
}

#[tokio::test(start_paused = true)]
async fn should_stop_waiting_for_a_node_that_never_answers() {
    let (sdk, _node) = cold_sdk_without_answers();
    let version = sdk.protocol_version_number();
    let started = tokio::time::Instant::now();

    learn_network_version(&sdk).await;

    let waited = started.elapsed();
    assert!(waited >= NETWORK_VERSION_WAIT, "{waited:?}");
    assert!(waited < NETWORK_VERSION_WAIT * 2, "{waited:?}");
    assert_eq!(sdk.protocol_version_number(), version);
    assert_eq!(sdk.protocol_version_info().verified_version, None);
}
