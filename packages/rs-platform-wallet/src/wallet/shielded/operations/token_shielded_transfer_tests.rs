use super::*;
use crate::wallet::shielded::file_store::FileBackedShieldedStore;
use crate::wallet::shielded::token_pool::{insert_note_for_test, TokenPoolNote};
use dash_sdk::SdkBuilder;
use dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::v1::DataContractV1;
use dpp::data_contract::TokenConfiguration;
use drive_proof_verifier::types::{NoParamQuery, ShieldedAnchors, TokenShieldedPoolQuery};
use grovedb_commitment_tree::ProvingKey;
use std::collections::BTreeMap;

const WALLET_ID: [u8; 32] = [0x72; 32];
const CONTRACT_ID: [u8; 32] = [0x46; 32];

/// A transfer signed at protocol 14 is kept as unbound and one signed at
/// 15 as bound, which the token note sweep settles it by.
#[test]
fn should_record_a_token_spend_as_bound_only_from_protocol_version_15() {
    assert!(!token_bundle_binds_fee_bundle(
        PlatformVersion::get(14).expect("protocol version 14")
    ));
    assert!(token_bundle_binds_fee_bundle(
        PlatformVersion::get(15).expect("protocol version 15")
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
        cmx: [index.wrapping_add(1); 32],
        nullifier: [0x6B ^ index; 32],
        block_height: 1,
        is_spent: false,
        value,
        note_data: vec![],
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
        config: DataContractConfig::default_for_version(platform_version)
            .expect("a contract config"),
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

/// A mock SDK answering the contract and both pools' anchor sets, with
/// anchors no note here reaches.
async fn pool_sdk() -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    sdk.mock()
        .expect_fetch(Identifier::from(CONTRACT_ID), Some(token_contract()))
        .await
        .expect("contract expectation");
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
        .await
        .expect("credit anchors expectation");
    sdk.mock()
        .expect_fetch(
            TokenShieldedPoolQuery {
                token_id: token_id(),
            },
            Some(ShieldedAnchors(vec![[0xEF; 32]])),
        )
        .await
        .expect("token anchors expectation");
    Arc::new(sdk)
}

async fn store_with(
    dir: &tempfile::TempDir,
    credit: &[ShieldedNote],
    tokens: &[TokenPoolNote],
) -> Arc<RwLock<FileBackedShieldedStore>> {
    let store = FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100)
        .expect("open store");
    let store = Arc::new(RwLock::new(store));
    for note in credit {
        store
            .write()
            .await
            .save_note(subwallet(), note)
            .expect("a credit note");
    }
    for note in tokens {
        store
            .read()
            .await
            .with_token_pool_conn(|conn| insert_note_for_test(conn, note))
            .expect("a token note");
    }
    store
}

async fn transfer(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    amount: TokenAmount,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let keys = OrchardKeySet::from_seed(&[0x43; 64], Network::Testnet, 0).expect("keys");
    let recipient = default_orchard_address(&keys.viewing_keys()).expect("an address");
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
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let keys = OrchardKeySet::from_seed(&[0x43; 64], Network::Testnet, 0).expect("keys");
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

/// Nothing is held: no credit or token note is reserved, and no record or
/// activity row exists.
async fn assert_nothing_held(store: &Arc<RwLock<FileBackedShieldedStore>>, credit: usize) {
    let store = store.read().await;
    assert_eq!(
        store.get_unspent_notes(subwallet()).expect("notes").len(),
        credit,
        "every credit note is spendable"
    );
    let held = store
        .with_token_pool_conn(|conn| token_pool::notes(conn, subwallet(), token_id()))
        .expect("token notes");
    assert!(held.iter().all(|note| note.reserved_by.is_none()));
    assert!(store
        .pending_redrives(subwallet())
        .expect("records")
        .is_empty());
    assert!(store
        .get_activity(subwallet(), 0, 10)
        .expect("activity")
        .is_empty());
}

#[tokio::test]
async fn should_refuse_a_zero_token_transfer_before_any_request() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sdk = Arc::new(SdkBuilder::new_mock().build().expect("mock sdk"));
    let store = store_with(&dir, &[], &[]).await;
    let err = transfer(&sdk, &store, 0).await.expect_err("zero");
    assert!(
        matches!(err, PlatformWalletError::ShieldedBuildError(_)),
        "got {err:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_token_transfer_its_token_notes_cannot_cover_without_reserving() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sdk = pool_sdk().await;
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;

    let err = transfer(&sdk, &store, 11)
        .await
        .expect_err("10 tokens do not cover 11");
    assert!(
        matches!(
            err,
            PlatformWalletError::TokenShieldedInsufficientBalance {
                available: 10,
                required: 11,
                ..
            }
        ),
        "got {err:?}"
    );
    assert_nothing_held(&store, 1).await;
}

/// Token notes are reserved first; when the credit notes cannot pay the
/// fee, the token notes come back.
#[tokio::test]
async fn should_release_the_token_notes_when_the_fee_cannot_be_paid() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sdk = pool_sdk().await;
    let store = store_with(&dir, &[credit_note(1, 0)], &[token_note(10, 0)]).await;

    let err = transfer(&sdk, &store, 5)
        .await
        .expect_err("one credit cannot pay the fee");
    assert!(
        matches!(err, PlatformWalletError::ShieldedInsufficientBalance { .. }),
        "got {err:?}"
    );
    assert_nothing_held(&store, 1).await;
}

/// A transfer that fails before its record is saved (here no witness of
/// the reserved fee note reaches a recorded anchor) releases the fee notes
/// and the token notes and records no activity.
#[tokio::test]
async fn should_release_both_reservations_of_a_transfer_that_fails_before_its_broadcast() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sdk = pool_sdk().await;
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;

    transfer(&sdk, &store, 5)
        .await
        .expect_err("the store holds no witness of the fee note");
    assert_nothing_held(&store, 1).await;
}

/// The operation a token shielded transfer reports and logs under.
const TOKEN_SHIELDED_TRANSFER_OPERATION: &str = "token shielded transfer";

/// A placeholder type 26 transition for a settlement test: only its
/// bytes are saved.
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
        id: [0xE2; 32],
        kind: ShieldedActivityKind::TokenShieldedTransfer,
        direction: ShieldedDirection::Out,
        amount: 5,
        fee: Some(1_000),
        counterparty: Some(token_id().to_vec()),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![[0xC2; 32]],
        spent_nullifiers: vec![fee_note.nullifier],
    }
}

/// A transfer whose token note and fee note are reserved, its row
/// recorded and its token notes held under the row's id, saved and
/// broadcast with `outcome` and settled as [`token_shielded_transfer`]
/// does from its record on: for tests that drive a settlement without a
/// network or a prover.
async fn transfer_with_outcome(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    fee_note: &ShieldedNote,
    outcome: Result<StateTransitionProofResult, SpendFailure>,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let entry = pending_transfer_entry(fee_note);
    let (_, mut token_reservation) =
        reserve_token_notes(&*store.read().await, subwallet(), token_id(), 5, 3)
            .expect("token notes");
    let mut reservation = {
        let mut locked = store.write().await;
        locked.save_activity(subwallet(), &entry).expect("the row");
        mark_notes_pending(
            &mut *locked,
            store,
            subwallet(),
            std::slice::from_ref(fee_note),
        )
        .expect("fee notes")
    };
    token_reservation
        .rekey(&*store.read().await, entry.id, true)
        .expect("rekey");
    let pending_entry = Some(entry);
    let result = save_spend_then_broadcast(
        store,
        subwallet(),
        &pending_entry,
        [7; 32],
        0,
        std::slice::from_ref(fee_note),
        &mut reservation,
        &placeholder_transfer(),
        TOKEN_SHIELDED_TRANSFER_OPERATION,
        None,
        || Ok(()),
        move || std::future::ready(outcome),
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
        result,
    )
    .await
}

/// What the settlement left: the row's status, whether the fee note is
/// still reserved, the token note's holder, and the saved records.
async fn settled_state(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
) -> (ShieldedActivityStatus, bool, Option<[u8; 32]>, usize) {
    let store = store.read().await;
    let status = store
        .get_activity_by_entry_id(subwallet(), &[0xE2; 32])
        .expect("the row reads")
        .expect("the row")
        .status;
    let fee_reserved = store
        .get_unspent_notes(subwallet())
        .expect("notes")
        .is_empty();
    let token_holder = store
        .with_token_pool_conn(|conn| token_pool::notes(conn, subwallet(), token_id()))
        .expect("token notes")[0]
        .reserved_by;
    let records = store.pending_redrives(subwallet()).expect("records").len();
    (status, fee_reserved, token_holder, records)
}

/// A transfer Platform accepts is submitted, not confirmed: its proof
/// shows its token notes spent, which another spend of them would show
/// too. Its row stays pending, its fee note and its token note stay held
/// (the token note under the row's id) and its record stays.
#[tokio::test]
async fn should_keep_an_accepted_transfer_pending_with_its_notes_held() {
    let dir = tempfile::tempdir().expect("temp dir");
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
    .expect("accepted");
    assert_eq!(outcome, ShieldedTokenSpendOutcome::Submitted);
    assert_eq!(
        settled_state(&store).await,
        (ShieldedActivityStatus::Pending, true, Some([0xE2; 32]), 1)
    );
}

/// A result wait that ends unconfirmed keeps the transfer as the accepted
/// one is kept, and reports it unconfirmed.
#[tokio::test]
async fn should_keep_an_unconfirmed_transfer_pending_with_its_notes_held() {
    let dir = tempfile::tempdir().expect("temp dir");
    let fee_note = credit_note(1_000_000_000_000, 0);
    let store = store_with(&dir, std::slice::from_ref(&fee_note), &[token_note(10, 0)]).await;
    let err = transfer_with_outcome(
        &store,
        &fee_note,
        Err(SpendFailure::from(
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_SHIELDED_TRANSFER_OPERATION,
                reason: "the result wait timed out".to_string(),
            },
        )),
    )
    .await
    .expect_err("unconfirmed");
    assert!(
        matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. }),
        "got {err:?}"
    );
    assert_eq!(
        settled_state(&store).await,
        (ShieldedActivityStatus::Pending, true, Some([0xE2; 32]), 1)
    );
}

/// A transfer whose broadcast proves nothing left the wallet can never
/// execute: its row reads failed, its record is retired and both its fee
/// note and its token note are released.
#[tokio::test]
async fn should_release_both_reservations_of_a_transfer_never_delivered() {
    let dir = tempfile::tempdir().expect("temp dir");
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
    .expect_err("refused");
    assert!(
        matches!(err, PlatformWalletError::ShieldedBroadcastFailed(_)),
        "got {err:?}"
    );
    assert_eq!(
        settled_state(&store).await,
        (ShieldedActivityStatus::Failed, false, None, 0)
    );
}

/// An unshield refuses and releases as the transfer does: a shortfall of
/// token notes holds nothing, and a failure before its broadcast releases
/// both reservations.
#[tokio::test]
async fn should_refuse_and_release_a_token_unshield_as_the_transfer_does() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sdk = pool_sdk().await;
    let store = store_with(
        &dir,
        &[credit_note(1_000_000_000_000, 0)],
        &[token_note(10, 0)],
    )
    .await;
    let err = unshield(&sdk, &store, 11)
        .await
        .expect_err("10 do not cover 11");
    assert!(
        matches!(
            err,
            PlatformWalletError::TokenShieldedInsufficientBalance { .. }
        ),
        "got {err:?}"
    );
    assert_nothing_held(&store, 1).await;

    let sdk = pool_sdk().await;
    unshield(&sdk, &store, 5)
        .await
        .expect_err("the store holds no witness of the fee note");
    assert_nothing_held(&store, 1).await;
}

/// The preview refuses what the spend refuses on these notes: a zero
/// amount, credit notes that cannot pay the fee, and a fee needing more
/// credit notes than fit beside the token bundle; it holds nothing.
#[tokio::test]
async fn should_preview_the_refusals_a_token_pool_spend_meets_on_its_notes() {
    let platform_version = PlatformVersion::latest();
    let kind = TokenPoolSpendKind::Unshield;
    let preview = |store| async move {
        token_pool_spend_preview(store, subwallet(), token_id(), kind, 5, platform_version).await
    };

    let dir = tempfile::tempdir().expect("temp dir");
    let store = store_with(&dir, &[credit_note(1, 0)], &[token_note(10, 0)]).await;
    let err = token_pool_spend_preview(&store, subwallet(), token_id(), kind, 0, platform_version)
        .await
        .expect_err("zero");
    assert!(
        matches!(err, PlatformWalletError::ShieldedBuildError(_)),
        "got {err:?}"
    );
    let err = preview(&store)
        .await
        .expect_err("one credit cannot pay the fee");
    assert!(
        matches!(err, PlatformWalletError::ShieldedInsufficientBalance { .. }),
        "got {err:?}"
    );
    assert_nothing_held(&store, 1).await;

    // Dust notes: as many as fit beside the token bundle do not pay the
    // fee at that count, so more would be needed than fit.
    let max_fee_notes = kind.max_fee_notes(2, platform_version).expect("limit");
    let fee_at_max = kind
        .fee(2, max_fee_notes.max(2), platform_version)
        .expect("fee");
    let dust = fee_at_max / max_fee_notes as u64 - 1;
    let dust_notes: Vec<ShieldedNote> = (0..50).map(|i| credit_note(dust, i)).collect();
    let dir = tempfile::tempdir().expect("temp dir");
    let store = store_with(&dir, &dust_notes, &[token_note(10, 0)]).await;
    let err = preview(&store)
        .await
        .expect_err("the fee needs more notes than fit");
    assert!(
        matches!(
            err,
            PlatformWalletError::ShieldedTooManyNotes { max_notes, .. }
                if max_notes == max_fee_notes
        ),
        "got {err:?}"
    );
    assert_nothing_held(&store, 50).await;
}

/// The preview through an SDK refuses, as the spend does, an SDK whose
/// version is not the network version it last verified, and prices at the
/// SDK's version when they agree.
#[tokio::test]
async fn should_refuse_a_token_spend_preview_when_the_sdk_is_not_at_the_network_version() {
    let dir = tempfile::tempdir().expect("temp dir");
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
            .expect("mock sdk");
        sdk.mock_verified_protocol_version(verified)
            .expect("a mock SDK");
        sdk
    };
    let kind = TokenPoolSpendKind::Unshield;

    let skewed = sdk_at(latest.protocol_version - 1);
    let err = token_pool_spend_preview_for(&skewed, &store, subwallet(), token_id(), kind, 5)
        .await
        .expect_err("the SDK is not at the network's version");
    assert!(
        matches!(
            err,
            PlatformWalletError::ShieldedProtocolVersionMismatch { sdk_version, network_version }
                if sdk_version == latest.protocol_version
                    && network_version == latest.protocol_version - 1
        ),
        "got {err:?}"
    );

    let agreeing = sdk_at(latest.protocol_version);
    let preview = token_pool_spend_preview_for(&agreeing, &store, subwallet(), token_id(), kind, 5)
        .await
        .expect("a preview");
    assert_eq!(preview.fee, kind.fee(2, 2, latest).expect("fee"));
    assert_nothing_held(&store, 1).await;
}

/// A preview through an SDK sends nothing, so a refusal whose variant is
/// otherwise classed possibly sent (a zero amount) reports `NotSent` with
/// its diagnostic kept, and a refusal already `NotSent` is unchanged.
#[tokio::test]
async fn should_class_every_token_spend_preview_refusal_as_never_sent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = store_with(&dir, &[credit_note(1, 0)], &[token_note(10, 0)]).await;
    let latest = PlatformVersion::latest();
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(latest)
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(latest.protocol_version)
        .expect("a mock SDK");
    let kind = TokenPoolSpendKind::Unshield;

    let zero = token_pool_spend_preview_for(&sdk, &store, subwallet(), token_id(), kind, 0)
        .await
        .expect_err("a zero amount is refused");
    assert!(
        matches!(
            zero.dispatched_source(),
            PlatformWalletError::ShieldedBuildError(_)
        ),
        "got {zero:?}"
    );
    assert_eq!(
        zero.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );

    let short = token_pool_spend_preview_for(&sdk, &store, subwallet(), token_id(), kind, 5)
        .await
        .expect_err("one credit cannot pay the fee");
    assert!(
        matches!(
            short,
            PlatformWalletError::ShieldedInsufficientBalance { .. }
        ),
        "got {short:?}"
    );
    assert_eq!(
        short.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert_nothing_held(&store, 1).await;
}

/// An unshield moves at most `MAX_DISTRIBUTION_PARAM` tokens: one more is
/// refused before anything is read or held, the limit itself passes that
/// check, and a shielded transfer, which moves nothing out of the pool,
/// has no such bound.
#[tokio::test]
async fn should_bound_a_token_unshield_amount_and_not_a_transfer() {
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;

    let platform_version = PlatformVersion::latest();
    let dir = tempfile::tempdir().expect("temp dir");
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
                kind,
                amount,
                platform_version,
            )
            .await
        }
    };
    let over = preview(TokenPoolSpendKind::Unshield, MAX_DISTRIBUTION_PARAM + 1)
        .await
        .expect_err("past the limit");
    assert!(
        matches!(over, PlatformWalletError::InvalidParameter(_)),
        "got {over:?}"
    );
    for (kind, amount) in [
        (TokenPoolSpendKind::Unshield, MAX_DISTRIBUTION_PARAM),
        (
            TokenPoolSpendKind::ShieldedTransfer,
            MAX_DISTRIBUTION_PARAM + 1,
        ),
    ] {
        let err = preview(kind, amount)
            .await
            .expect_err("ten tokens do not cover it");
        assert!(
            matches!(
                err,
                PlatformWalletError::TokenShieldedInsufficientBalance { .. }
            ),
            "{kind:?} {amount}: got {err:?}"
        );
    }

    let sdk = pool_sdk().await;
    let err = unshield(&sdk, &store, MAX_DISTRIBUTION_PARAM + 1)
        .await
        .expect_err("past the limit");
    assert!(
        matches!(err, PlatformWalletError::InvalidParameter(_)),
        "got {err:?}"
    );
    assert_nothing_held(&store, 1).await;
}

/// The preview's fee and note counts are the ones the spend reserves on
/// the same notes.
#[tokio::test]
async fn should_preview_the_fee_and_notes_the_spend_reserves() {
    let platform_version = PlatformVersion::latest();
    let dir = tempfile::tempdir().expect("temp dir");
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
        let preview =
            token_pool_spend_preview(&store, subwallet(), token_id(), kind, 12, platform_version)
                .await
                .expect("a preview");
        let (token_notes, token_reservation) = reserve_token_notes(
            &*store.read().await,
            subwallet(),
            token_id(),
            12,
            kind.max_token_notes(platform_version).expect("limit"),
        )
        .expect("token notes");
        let token_actions = token_pool_spend_token_actions(token_notes.len());
        let (fee_notes, _, fee, reservation) = reserve_notes_covering_at_most(
            &store,
            subwallet(),
            0,
            2,
            ShieldedFeeKind::TokenPoolSpend {
                kind,
                token_actions,
            },
            kind.max_fee_notes(token_actions, platform_version)
                .expect("limit"),
            platform_version,
        )
        .await
        .expect("fee notes");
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

/// The preview picks the notes the spend would pick and prices them as
/// consensus does, refuses as the spend would, and reserves nothing.
#[tokio::test]
async fn should_preview_a_token_pool_spend_without_reserving() {
    let dir = tempfile::tempdir().expect("temp dir");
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
        let preview =
            token_pool_spend_preview(&store, subwallet(), token_id(), kind, 12, platform_version)
                .await
                .expect("a preview");
        assert_eq!((preview.token_notes, preview.fee_notes), (2, 1));
        assert_eq!(preview.fee, kind.fee(2, 2, platform_version).expect("fee"));
    }
    let err = token_pool_spend_preview(
        &store,
        subwallet(),
        token_id(),
        TokenPoolSpendKind::Unshield,
        14,
        platform_version,
    )
    .await
    .expect_err("13 tokens do not cover 14");
    assert!(
        matches!(
            err,
            PlatformWalletError::TokenShieldedInsufficientBalance { .. }
        ),
        "got {err:?}"
    );
    assert_nothing_held(&store, 1).await;
}
