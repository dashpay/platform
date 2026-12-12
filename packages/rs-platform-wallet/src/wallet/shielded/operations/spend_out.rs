//! Shielded spend-out operations: generic `execute_note_spend` engine plus
//! Unshield (17), Transfer (16), Withdraw (19), IdentityTopUp (22), IdentityCreate (20),
//! TokenPurchase (28), TokenShieldedTransfer (26), TokenUnshield (27), and
//! PrivateDocumentCreate (29).

use std::collections::{BTreeMap, HashSet};
use std::future::{ready, Future};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::broadcast::{
    identity_top_up_from_shielded_pool_requirement, token_purchase_from_shielded_pool_requirement,
    token_shielded_transfer_with_shielded_fee_requirement,
    token_unshield_with_shielded_fee_requirement, BroadcastStateTransition,
};
use dash_sdk::platform::transition::identity_create_from_shielded_pool::IdentityCreateFromShieldedPool;
use dash_sdk::platform::transition::outcome::{OutcomeEvidence, TransitionOutcome};
use dash_sdk::platform::{ContextProvider, Fetch, ProtocolRequirement};
use dash_sdk::query_types::{ShieldedAnchors, TokenShieldedPoolQuery};
use dash_sdk::sdk::Address as SdkAddress;
use dash_sdk::Sdk;
use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v1::TokenConfigurationV1Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::fee::Credits;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::shielded::builder::{
    build_identity_create_from_shielded_pool_transition,
    build_identity_top_up_from_shielded_pool_transition,
    build_private_document_create_from_shielded_pool_transition,
    build_shielded_transfer_transition, build_shielded_withdrawal_transition,
    build_token_purchase_from_shielded_pool_transition,
    build_token_shielded_transfer_with_shielded_fee_transition,
    build_token_unshield_with_shielded_fee_transition, build_unshield_transition,
    check_unshield_output_address, OrchardProver, ShieldedFeePayer, SpendableNote,
    TokenPoolSpender,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;
use grovedb_commitment_tree::{Anchor, PaymentAddress};
use tokio::sync::RwLock;
use tracing::{debug, info, trace, warn};

use super::super::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
};
use super::super::activity_recorder::{non_zero_memo, LiveEntryParams};
use super::super::anchor_cache::{fetch_recorded_anchor_set, RecordedAnchorCache};
use super::super::keys::{AccountViewingKeys, OrchardKeySet};
use super::super::note_selection::{
    ensure_positive_amount, ensure_token_purchase_count, ensure_token_unshield_amount,
    max_token_purchase_fee_notes, select_notes_with_fee, token_pool_spend_token_actions,
    ShieldedFeeKind, ShieldedSpendKind, TokenPoolSpendKind,
};
use super::super::store::{PrivateContactPayment, ShieldedNote, ShieldedStore, SubwalletId};
use super::super::token_pool::{
    self, reserve_token_notes, TokenNoteReservation, TokenPoolConnection,
};
use super::redrive::{
    arm_redrive_before_broadcast, broadcast_shielded_spend_classified,
    broadcast_shielded_spend_with_redrive_with_metadata, definite_broadcast_failure,
    private_document_commitments, retire_undelivered_or_unconfirmed, save_spend_then_broadcast,
    settle_failed_spend, PendingSpend, SpendFailure, SpendResultWait,
};
#[cfg(test)]
use super::reservation::mark_notes_pending;
use super::reservation::{
    arm_pending_release, ensure_version_unchanged, extract_spends_and_recorded_anchor,
    reserve_notes_covering_at_most, reserve_unspent_notes, reserve_unspent_notes_for_denomination,
    select_recorded_spends, settle_affected_state_spend, DispatchCheck, NoteReservation, SpendCtx,
};
use super::{
    default_orchard_address, payment_address_to_orchard, record_activity_status,
    record_pending_activity, shielded_actions, ActivityRef,
};
use crate::broadcast_outcome::{broadcast_tracking_endpoint, BroadcastDelivery};
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::{refuse_keys_the_network_refuses_now, PaymentStarted};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

const TOKEN_PURCHASE_OP: &str = "token purchase from shielded pool";
const PRIVATE_DOC_OP: &str = "private document create from shielded pool";
pub(super) const IDENTITY_CREATE_OPERATION: &str = "identity create from shielded pool";
const IDENTITY_CREATE_FETCH_RETRIES: usize = 4;
const IDENTITY_CREATE_FETCH_RETRY_DELAY: Duration = Duration::from_secs(3);

fn build_err(e: impl std::fmt::Display) -> PlatformWalletError {
    PlatformWalletError::ShieldedBuildError(e.to_string())
}

// -------------------------------------------------------------------------
// Generic 10-step spend-out execution engine
// -------------------------------------------------------------------------

struct SpendMeta<'a> {
    kind: ShieldedSpendKind,
    amount: u64,
    expected_plan: Option<&'a [u8; 32]>,
    activity_kind: ShieldedActivityKind,
    counterparty: Vec<u8>,
    memo: Option<Vec<u8>>,
}

async fn execute_note_spend<S, P, C, CFut, B>(
    ctx: &SpendCtx<'_, S, P>,
    meta: SpendMeta<'_>,
    once_claimed: C,
    build: B,
) -> Result<(StateTransitionProofResult, ResponseMetadata), PlatformWalletError>
where
    S: ShieldedStore,
    P: OrchardProver,
    C: FnOnce() -> CFut,
    CFut: Future<Output = Result<(), PlatformWalletError>>,
    B: FnOnce(
        Vec<SpendableNote>,
        Anchor,
        &OrchardAddress,
        &PlatformVersion,
    ) -> Result<(StateTransition, Credits), ProtocolError>,
{
    let (op, label, wait, wrap) = match meta.kind {
        ShieldedSpendKind::Unshield => (
            "unshield",
            "Unshield",
            SpendResultWait::ExecutionProved,
            false,
        ),
        ShieldedSpendKind::Transfer => (
            "transfer",
            "Shielded transfer",
            SpendResultWait::ExecutionProved,
            true,
        ),
        ShieldedSpendKind::Withdrawal { .. } => (
            "withdraw",
            "Shielded withdrawal",
            SpendResultWait::ExecutionProved,
            false,
        ),
        ShieldedSpendKind::IdentityTopUp => (
            "identity top up from shielded pool",
            "IdentityTopUpFromShieldedPool",
            SpendResultWait::AffectedState,
            false,
        ),
    };
    let (views, id, pv) = (ctx.viewing_keys(), ctx.subwallet_id(), ctx.sdk.version());
    let claim = async {
        let change = default_orchard_address(&views)?;
        let (notes, total, fee, res) = reserve_unspent_notes(
            ctx.sdk,
            ctx.store,
            id,
            meta.amount,
            meta.kind,
            meta.expected_plan,
            pv,
        )
        .await?;
        if let Err(refusal) = once_claimed().await {
            res.cancel().await;
            return Err(refusal);
        }
        Ok((change, notes, total, fee, res))
    }
    .await;
    let (change, notes, total, exact_fee, mut reservation) = if wrap {
        claim.map_err(PlatformWalletError::before_dispatch)?
    } else {
        claim?
    };

    info!(
        account = ctx.account,
        credits = meta.amount,
        fee = exact_fee,
        inputs = notes.len(),
        total_input = total,
        "{label}"
    );
    let mut entry = None;
    let result = async {
        let (spends, anchor, height) = ctx.extract_spends(&notes, meta.expected_plan).await?;
        ensure_version_unchanged(ctx.sdk, pv, meta.expected_plan)?;
        let (st, fee_used) = build(spends, anchor, &change, pv).map_err(build_err)?;
        let check = DispatchCheck {
            sdk: ctx.sdk,
            platform_version: pv,
            fee_kind: meta.kind.fee_kind(),
            note_count: notes.len(),
            selected_fee: exact_fee,
            built_fee: fee_used,
            expected_plan: meta.expected_plan,
        };
        check.ensure_holds()?;
        let actions = shielded_actions(&st);
        entry = ctx
            .record_out(
                &views,
                meta.activity_kind,
                ShieldedDirection::Out,
                meta.amount,
                fee_used,
                Some(meta.counterparty),
                meta.memo,
                actions,
                &notes,
            )
            .await;
        trace!("{label}: built, saving and broadcasting...");
        let p = ctx.pending_spend(&entry, anchor.to_bytes(), height, &notes);
        broadcast_shielded_spend_with_redrive_with_metadata(
            ctx.sdk,
            &check,
            p,
            &mut reservation,
            &st,
            op,
            wait,
        )
        .await
    }
    .await;

    let out = ctx
        .settle_result(result, wait, &entry, &notes, reservation, op, label)
        .await?;
    info!(
        account = ctx.account,
        credits = meta.amount,
        "{label} broadcast succeeded"
    );
    Ok(out)
}

// -------------------------------------------------------------------------
// Unshield (17), Transfer (16), Withdraw (19), IdentityTopUp (22)
// -------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub async fn unshield<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PlatformAddress,
    amount: u64,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    unshield_with_plan(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        to_address,
        amount,
        prover,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn unshield_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PlatformAddress,
    amount: u64,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    check_unshield_output_address(to_address, sdk.version()).map_err(build_err)?;
    let ctx = SpendCtx::new(
        sdk,
        store,
        Some(anchor_cache),
        persister,
        wallet_id,
        keys,
        account,
        prover,
    );
    let meta = SpendMeta {
        kind: ShieldedSpendKind::Unshield,
        amount,
        expected_plan,
        activity_kind: ShieldedActivityKind::Unshield,
        counterparty: to_address.to_bytes(),
        memo: None,
    };
    let (fvk, ask) = (&keys.full_viewing_key, &keys.spend_auth_key);
    execute_note_spend(
        &ctx,
        meta,
        || ready(Ok(())),
        |sp, a, ch, pv| {
            build_unshield_transition(
                sp,
                *to_address,
                amount,
                ch,
                fvk,
                ask,
                a,
                prover,
                [0u8; 36],
                pv,
            )
        },
    )
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub async fn transfer<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PaymentAddress,
    amount: u64,
    memo: [u8; 36],
    prover: &P,
) -> Result<(), PlatformWalletError> {
    transfer_with_plan(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        to_address,
        amount,
        memo,
        prover,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn transfer_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PaymentAddress,
    amount: u64,
    memo: [u8; 36],
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    transfer_once_claimed(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        to_address,
        amount,
        memo,
        prover,
        expected_plan,
        || ready(Ok(())),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn transfer_once_claimed<S, P, C, CFut>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PaymentAddress,
    amount: u64,
    memo: [u8; 36],
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
    once_claimed: C,
) -> Result<(), PlatformWalletError>
where
    S: ShieldedStore,
    P: OrchardProver,
    C: FnOnce() -> CFut,
    CFut: Future<Output = Result<(), PlatformWalletError>>,
{
    let dest =
        payment_address_to_orchard(to_address).map_err(PlatformWalletError::before_dispatch)?;
    let ctx = SpendCtx::new(
        sdk,
        store,
        Some(anchor_cache),
        persister,
        wallet_id,
        keys,
        account,
        prover,
    );
    let meta = SpendMeta {
        kind: ShieldedSpendKind::Transfer,
        amount,
        expected_plan,
        activity_kind: ShieldedActivityKind::Sent,
        counterparty: to_address.to_raw_address_bytes().to_vec(),
        memo: non_zero_memo(&memo),
    };
    let (fvk, ask) = (&keys.full_viewing_key, &keys.spend_auth_key);
    execute_note_spend(&ctx, meta, once_claimed, |sp, a, ch, pv| {
        build_shielded_transfer_transition(sp, &dest, amount, ch, fvk, ask, a, prover, memo, pv)
    })
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub async fn withdraw<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &dashcore::Address,
    amount: u64,
    core_fee_per_byte: u32,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    withdraw_with_plan(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        to_address,
        amount,
        core_fee_per_byte,
        prover,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn withdraw_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &dashcore::Address,
    amount: u64,
    core_fee_per_byte: u32,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    let script = to_address.script_pubkey().to_bytes();
    let out_script = CoreScript::from_bytes(script.clone());
    let ctx = SpendCtx::new(
        sdk,
        store,
        Some(anchor_cache),
        persister,
        wallet_id,
        keys,
        account,
        prover,
    );
    let meta = SpendMeta {
        kind: ShieldedSpendKind::Withdrawal { core_fee_per_byte },
        amount,
        expected_plan,
        activity_kind: ShieldedActivityKind::Withdrawal,
        counterparty: script,
        memo: None,
    };
    let (fvk, ask) = (&keys.full_viewing_key, &keys.spend_auth_key);
    execute_note_spend(
        &ctx,
        meta,
        || ready(Ok(())),
        |sp, a, ch, pv| {
            build_shielded_withdrawal_transition(
                sp,
                amount,
                out_script,
                core_fee_per_byte,
                Pooling::Never,
                ch,
                fvk,
                ask,
                a,
                prover,
                [0u8; 36],
                pv,
            )
        },
    )
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub async fn identity_top_up_from_pool<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    identity_id: Identifier,
    amount: u64,
    prover: &P,
) -> Result<Option<Credits>, PlatformWalletError> {
    identity_top_up_from_pool_with_plan(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        identity_id,
        amount,
        prover,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn identity_top_up_from_pool_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    identity_id: Identifier,
    amount: u64,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> Result<Option<Credits>, PlatformWalletError> {
    identity_top_up_from_pool_with_metadata(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        identity_id,
        amount,
        prover,
        expected_plan,
    )
    .await
    .map(|(r, _)| r)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn identity_top_up_from_pool_with_metadata<
    S: ShieldedStore,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    identity_id: Identifier,
    amount: u64,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> Result<(Option<Credits>, ResponseMetadata), PlatformWalletError> {
    ensure_positive_amount(amount)?;
    sdk.ensure_protocol_requirement(identity_top_up_from_shielded_pool_requirement())
        .await?;
    let ctx = SpendCtx::new(
        sdk,
        store,
        Some(anchor_cache),
        persister,
        wallet_id,
        keys,
        account,
        prover,
    );
    let meta = SpendMeta {
        kind: ShieldedSpendKind::IdentityTopUp,
        amount,
        expected_plan,
        activity_kind: ShieldedActivityKind::IdentityTopUp {
            identity_id: identity_id.to_buffer(),
        },
        counterparty: identity_id.to_vec(),
        memo: None,
    };
    let (fvk, ask) = (&keys.full_viewing_key, &keys.spend_auth_key);
    let (proof, metadata) = execute_note_spend(
        &ctx,
        meta,
        || ready(Ok(())),
        |sp, a, ch, pv| {
            build_identity_top_up_from_shielded_pool_transition(
                sp,
                identity_id,
                amount,
                ch,
                fvk,
                ask,
                a,
                prover,
                [0u8; 36],
                pv,
            )
        },
    )
    .await?;

    let proven = match proof {
        StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(id, _)
            if id.id() == identity_id =>
        {
            Some(id.balance())
        }
        other => {
            warn!(account, identity = %identity_id, result = ?other, "top-up proof omitted credited identity");
            None
        }
    };
    Ok((proven, metadata))
}

// -------------------------------------------------------------------------
// TokenPurchaseFromShieldedPool (28) & TokenPoolSpends (26, 27)
// -------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTokenPurchaseOutcome {
    Submitted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTokenPurchaseAvailability {
    Available,
    NoShieldedPool,
    ConfigurationUnreadable,
}

pub async fn token_shielded_purchase_availability(
    sdk: &Arc<Sdk>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> ShieldedTokenPurchaseAvailability {
    match ensure_token_has_shielded_pool(sdk, data_contract_id, token_contract_position).await {
        Ok(()) => ShieldedTokenPurchaseAvailability::Available,
        Err(PlatformWalletError::TokenShieldedPoolDisabled { .. }) => {
            ShieldedTokenPurchaseAvailability::NoShieldedPool
        }
        Err(e) => {
            debug!(error = %e, "token shielded purchase availability: configuration unreadable");
            ShieldedTokenPurchaseAvailability::ConfigurationUnreadable
        }
    }
}

pub(in crate::wallet::shielded) async fn ensure_token_has_shielded_pool(
    sdk: &Arc<Sdk>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> Result<(), PlatformWalletError> {
    fetch_shielded_pool_token_contract(sdk, data_contract_id, token_contract_position)
        .await
        .map(|_| ())
}

pub(in crate::wallet::shielded) async fn fetch_shielded_pool_token_contract(
    sdk: &Arc<Sdk>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> Result<Arc<DataContract>, PlatformWalletError> {
    let token_id = Identifier::from(calculate_token_id(
        &data_contract_id.to_buffer(),
        token_contract_position,
    ));
    let unavail =
        |reason: String| PlatformWalletError::TokenConfigurationUnavailable { token_id, reason };
    let contract = DataContract::fetch(sdk, data_contract_id)
        .await
        .map_err(|e| unavail(format!("fetching contract {data_contract_id} failed: {e}")))?
        .ok_or_else(|| unavail(format!("contract {data_contract_id} is not on Platform")))?;
    let has_pool = contract
        .tokens()
        .get(&token_contract_position)
        .map(|c| c.has_shielded_pool())
        .ok_or_else(|| {
            unavail(format!(
                "contract {data_contract_id} has no token at position {token_contract_position}"
            ))
        })?;
    let contract = Arc::new(contract);
    if let Some(p) = sdk.context_provider() {
        p.register_data_contract(Arc::clone(&contract));
    }
    if !has_pool {
        return Err(PlatformWalletError::TokenShieldedPoolDisabled { token_id });
    }
    Ok(contract)
}

pub(in crate::wallet::shielded) fn token_bundle_binds_fee_bundle(pv: &PlatformVersion) -> bool {
    pv.dpp.methods.token_pool_paid_fee_binding.is_some()
}

pub(crate) fn token_pool_paid_signing_version(
    sdk_version: &'static PlatformVersion,
    verified_network_version: Option<u32>,
) -> Result<&'static PlatformVersion, PlatformWalletError> {
    match verified_network_version {
        Some(network) if network != sdk_version.protocol_version => {
            Err(PlatformWalletError::ShieldedProtocolVersionMismatch {
                sdk_version: sdk_version.protocol_version,
                network_version: network,
            })
        }
        _ => Ok(sdk_version),
    }
}

struct PreparedTokenPoolSpend {
    token_id: Identifier,
    recorded_anchors: HashSet<[u8; 32]>,
    anchors_height: u64,
    token_anchors: HashSet<[u8; 32]>,
    pv: &'static PlatformVersion,
    views: AccountViewingKeys,
    own_addr: OrchardAddress,
}

impl PreparedTokenPoolSpend {
    fn fee_payer<'a>(
        &'a self,
        keys: &'a OrchardKeySet,
        spends: Vec<SpendableNote>,
        anchor: Anchor,
    ) -> ShieldedFeePayer<'a> {
        ShieldedFeePayer {
            spends,
            change_address: &self.own_addr,
            fvk: &keys.full_viewing_key,
            ask: &keys.spend_auth_key,
            anchor,
        }
    }
}

async fn prepare_token_pool_spend<S: ShieldedStore, P: OrchardProver>(
    ctx: &SpendCtx<'_, S, P>,
    requirement: ProtocolRequirement,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    fetch_token_anchors: bool,
) -> Result<PreparedTokenPoolSpend, PlatformWalletError> {
    ctx.sdk.ensure_protocol_requirement(requirement).await?;
    ensure_token_has_shielded_pool(ctx.sdk, data_contract_id, token_contract_position).await?;
    let token_id = Identifier::from(calculate_token_id(
        &data_contract_id.to_buffer(),
        token_contract_position,
    ));
    let (recorded_anchors, anchors_height) = fetch_recorded_anchor_set(ctx.sdk).await?;
    let token_anchors = if fetch_token_anchors {
        fetch_token_pool_anchor_set(ctx.sdk, token_id).await?
    } else {
        HashSet::new()
    };
    let pv = token_pool_paid_signing_version(
        ctx.sdk.version(),
        ctx.sdk.protocol_version_info().verified_version,
    )?;
    let views = ctx.viewing_keys();
    let own_addr = default_orchard_address(&views)?;
    Ok(PreparedTokenPoolSpend {
        token_id,
        recorded_anchors,
        anchors_height,
        token_anchors,
        pv,
        views,
        own_addr,
    })
}

async fn run_token_fee_spend<S, P, F, Fut>(
    ctx: &SpendCtx<'_, S, P>,
    prep: &PreparedTokenPoolSpend,
    selected_notes: &[ShieldedNote],
    mut reservation: NoteReservation<S>,
    operation: &'static str,
    build_and_record: F,
) -> Result<StateTransitionProofResult, PlatformWalletError>
where
    S: ShieldedStore,
    P: OrchardProver,
    F: FnOnce(Vec<SpendableNote>, Anchor) -> Fut,
    Fut: Future<Output = Result<(StateTransition, Option<ShieldedActivityEntry>), SpendFailure>>,
{
    let mut pending_entry = None;
    let result = async {
        let (spends, anchor) = select_recorded_spends(
            &*ctx.store.read().await,
            selected_notes,
            &prep.recorded_anchors,
        )?;
        let (st, entry) = build_and_record(spends, anchor).await?;
        pending_entry = entry;
        let pending = ctx.pending_spend(
            &pending_entry,
            anchor.to_bytes(),
            prep.anchors_height,
            selected_notes,
        );
        save_spend_then_broadcast(
            pending,
            &mut reservation,
            &st,
            operation,
            None,
            || Ok(()),
            || {
                broadcast_shielded_spend_classified(
                    ctx.sdk,
                    &st,
                    operation,
                    SpendResultWait::AffectedState,
                    || Ok(()),
                )
            },
        )
        .await
        .map(|(proof, _)| proof)
    }
    .await;
    match result {
        Ok(proof) => Ok(proof),
        Err(failure) => Err(settle_failed_spend(
            ctx.activity_ref(),
            &pending_entry,
            reservation,
            operation,
            failure,
        )
        .await),
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn token_purchase_from_pool<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    token_count: TokenAmount,
    total_agreed_price: Credits,
    prover: &P,
) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
    ensure_token_purchase_count(token_count)?;
    let ctx = SpendCtx::new(
        sdk, store, None, persister, wallet_id, keys, account, prover,
    );
    let req = token_purchase_from_shielded_pool_requirement();
    let prep =
        prepare_token_pool_spend(&ctx, req, data_contract_id, token_contract_position, false)
            .await?;
    let max_notes = max_token_purchase_fee_notes(prep.pv).map_err(build_err)?;
    let (notes, _, exact_fee, res) = reserve_notes_covering_at_most(
        store,
        ctx.subwallet_id(),
        total_agreed_price,
        2,
        ShieldedFeeKind::TokenPurchase,
        max_notes,
        prep.pv,
    )
    .await?;

    info!(account, token = %prep.token_id, "TokenPurchaseFromShieldedPool: notes reserved, building");
    let proof = run_token_fee_spend(
        &ctx,
        &prep,
        &notes,
        res,
        TOKEN_PURCHASE_OP,
        |spends, anchor| {
            let (ctx, notes, prep) = (&ctx, &notes, &prep);
            async move {
                let (st, fee_used) = build_token_purchase_from_shielded_pool_transition(
                    prep.token_id,
                    data_contract_id,
                    token_contract_position,
                    &prep.own_addr,
                    &keys.full_viewing_key,
                    token_count,
                    total_agreed_price,
                    [0u8; 36],
                    prep.fee_payer(keys, spends, anchor),
                    prover,
                    prep.pv,
                )
                .map_err(build_err)?;
                debug_assert_eq!(fee_used, exact_fee);
                let entry = ctx
                    .record_out(
                        &prep.views,
                        ShieldedActivityKind::TokenPurchase,
                        ShieldedDirection::Out,
                        total_agreed_price,
                        fee_used,
                        Some(prep.token_id.to_vec()),
                        None,
                        shielded_actions(&st),
                        notes,
                    )
                    .await;
                Ok((st, entry))
            }
        },
    )
    .await?;
    log_token_purchase_proof(account, prep.token_id, proof);
    Ok(ShieldedTokenPurchaseOutcome::Submitted)
}

fn log_token_purchase_proof(account: u32, token_id: Identifier, proof: StateTransitionProofResult) {
    match proof {
        StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(p, _) if p == token_id => {
            info!(account, token = %token_id, "TokenPurchaseFromShieldedPool accepted; awaiting sync");
        }
        other => {
            warn!(account, token = %token_id, result = ?other, "TokenPurchaseFromShieldedPool unexpected result; awaiting sync")
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(in crate::wallet::shielded) async fn record_pending_token_purchase<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    views: &AccountViewingKeys,
    token_id: Identifier,
    total_agreed_price: Credits,
    fee: Credits,
    state_transition: &StateTransition,
    spent_notes: &[ShieldedNote],
) -> Option<ShieldedActivityEntry> {
    let params = LiveEntryParams {
        kind: ShieldedActivityKind::TokenPurchase,
        direction: ShieldedDirection::Out,
        amount: total_agreed_price,
        fee: Some(fee),
        counterparty: Some(token_id.to_vec()),
        memo: None,
        actions: shielded_actions(state_transition),
        spent_notes,
    };
    record_pending_activity(
        ActivityRef::new(store, persister, wallet_id, id),
        views,
        params,
    )
    .await
}

#[derive(Debug, Clone, Copy)]
enum TokenPoolSpendTarget<'a> {
    ShieldedTransfer { recipient: &'a OrchardAddress },
    Unshield { recipient_id: Identifier },
}

impl TokenPoolSpendTarget<'_> {
    fn spec(
        &self,
    ) -> (
        TokenPoolSpendKind,
        &'static str,
        ProtocolRequirement,
        ShieldedActivityKind,
    ) {
        match self {
            Self::ShieldedTransfer { .. } => (
                TokenPoolSpendKind::ShieldedTransfer,
                "token shielded transfer",
                token_shielded_transfer_with_shielded_fee_requirement(),
                ShieldedActivityKind::TokenShieldedTransfer,
            ),
            Self::Unshield { recipient_id } => (
                TokenPoolSpendKind::Unshield,
                "token unshield",
                token_unshield_with_shielded_fee_requirement(),
                ShieldedActivityKind::TokenUnshield {
                    identity_id: Some(recipient_id.to_buffer()),
                },
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTokenSpendOutcome {
    Submitted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedTokenSpendPreview {
    pub token_notes: usize,
    pub fee_notes: usize,
    pub fee: Credits,
}

fn validate_token_spend_amount(
    kind: TokenPoolSpendKind,
    amount: TokenAmount,
) -> Result<(), PlatformWalletError> {
    ensure_positive_amount(amount)?;
    if kind == TokenPoolSpendKind::Unshield {
        ensure_token_unshield_amount(amount)?;
    }
    Ok(())
}

pub async fn token_pool_spend_preview<S: ShieldedStore + TokenPoolConnection>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    token_id: Identifier,
    kind: TokenPoolSpendKind,
    amount: TokenAmount,
    platform_version: &PlatformVersion,
) -> Result<ShieldedTokenSpendPreview, PlatformWalletError> {
    validate_token_spend_amount(kind, amount)?;
    let max_tok = kind.max_token_notes(platform_version).map_err(build_err)?;
    let store = store.read().await;
    let tok_notes = store.with_token_pool_conn(|c| {
        token_pool::select_token_notes(c, id, token_id, amount, max_tok)
    })?;
    let tok_actions = token_pool_spend_token_actions(tok_notes.len());
    let max_fee = kind
        .max_fee_notes(tok_actions, platform_version)
        .map_err(build_err)?;
    let unspent = store
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    let (sel, _, fee) = select_notes_with_fee(
        &unspent,
        0,
        2,
        ShieldedFeeKind::TokenPoolSpend {
            kind,
            token_actions: tok_actions,
        },
        platform_version,
    )?;
    if sel.len() > max_fee {
        return Err(PlatformWalletError::ShieldedTooManyNotes {
            required_notes: sel.len(),
            max_notes: max_fee,
        });
    }
    Ok(ShieldedTokenSpendPreview {
        token_notes: tok_notes.len(),
        fee_notes: sel.len(),
        fee,
    })
}

pub async fn token_pool_spend_preview_for<S: ShieldedStore + TokenPoolConnection>(
    sdk: &Sdk,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    token_id: Identifier,
    kind: TokenPoolSpendKind,
    amount: TokenAmount,
) -> Result<ShieldedTokenSpendPreview, PlatformWalletError> {
    let pv = token_pool_paid_signing_version(
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )
    .map_err(PlatformWalletError::before_dispatch)?;
    token_pool_spend_preview(store, id, token_id, kind, amount, pv)
        .await
        .map_err(PlatformWalletError::before_dispatch)
}

pub(in crate::wallet::shielded) async fn fetch_token_pool_anchor_set(
    sdk: &Arc<Sdk>,
    token_id: Identifier,
) -> Result<HashSet<[u8; 32]>, PlatformWalletError> {
    Ok(fetch_token_pool_anchor_set_at(sdk, token_id).await?.0)
}

pub(in crate::wallet::shielded) async fn fetch_token_pool_anchor_set_at(
    sdk: &Arc<Sdk>,
    token_id: Identifier,
) -> Result<(HashSet<[u8; 32]>, u64), PlatformWalletError> {
    let (anchors, meta) =
        ShieldedAnchors::fetch_with_metadata(sdk, TokenShieldedPoolQuery { token_id }, None)
            .await?;
    Ok((
        anchors
            .map(|ShieldedAnchors(a)| a.into_iter().collect())
            .unwrap_or_default(),
        meta.height,
    ))
}

#[allow(clippy::too_many_arguments)]
pub async fn token_shielded_transfer<S: ShieldedStore + TokenPoolConnection, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    recipient: &OrchardAddress,
    amount: TokenAmount,
    prover: &P,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let ctx = SpendCtx::new(
        sdk, store, None, persister, wallet_id, keys, account, prover,
    );
    token_pool_spend(
        &ctx,
        data_contract_id,
        token_contract_position,
        TokenPoolSpendTarget::ShieldedTransfer { recipient },
        amount,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn token_unshield<S: ShieldedStore + TokenPoolConnection, P: OrchardProver>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    recipient_id: Identifier,
    amount: TokenAmount,
    prover: &P,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let ctx = SpendCtx::new(
        sdk, store, None, persister, wallet_id, keys, account, prover,
    );
    token_pool_spend(
        &ctx,
        data_contract_id,
        token_contract_position,
        TokenPoolSpendTarget::Unshield { recipient_id },
        amount,
    )
    .await
}

async fn verify_token_spend_fresh(
    sdk: &Arc<Sdk>,
    token_id: Identifier,
    token_anchor: Anchor,
    fee_anchor: Anchor,
    pv: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    if !fetch_token_pool_anchor_set(sdk, token_id)
        .await?
        .contains(&token_anchor.to_bytes())
    {
        return Err(PlatformWalletError::ShieldedNoRecordedAnchor(format!(
            "the shielded pool of token {token_id} no longer records the root this spend was built on; sync and retry"
        )));
    }
    if !fetch_recorded_anchor_set(sdk)
        .await?
        .0
        .contains(&fee_anchor.to_bytes())
    {
        return Err(PlatformWalletError::ShieldedNoRecordedAnchor(
            "the credit pool no longer records the anchor this spend's fee was built on; sync and retry".to_string(),
        ));
    }
    let now = token_pool_paid_signing_version(
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )?;
    if now.protocol_version != pv.protocol_version {
        return Err(PlatformWalletError::ShieldedProtocolVersionMismatch {
            sdk_version: pv.protocol_version,
            network_version: now.protocol_version,
        });
    }
    Ok(())
}

async fn token_pool_spend<S: ShieldedStore + TokenPoolConnection, P: OrchardProver>(
    ctx: &SpendCtx<'_, S, P>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    target: TokenPoolSpendTarget<'_>,
    amount: TokenAmount,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let (kind, op, req, act_kind) = target.spec();
    validate_token_spend_amount(kind, amount)?;
    let prep =
        prepare_token_pool_spend(ctx, req, data_contract_id, token_contract_position, true).await?;
    let id = ctx.subwallet_id();
    let max_tok = kind.max_token_notes(prep.pv).map_err(build_err)?;
    let (tok_notes, mut tok_res) =
        reserve_token_notes(&*ctx.store.read().await, id, prep.token_id, amount, max_tok)?;
    let ta = token_pool_spend_token_actions(tok_notes.len());
    let fee_res = match kind.max_fee_notes(ta, prep.pv).map_err(build_err) {
        Ok(mf) => {
            reserve_notes_covering_at_most(
                ctx.store,
                id,
                0,
                2,
                ShieldedFeeKind::TokenPoolSpend {
                    kind,
                    token_actions: ta,
                },
                mf,
                prep.pv,
            )
            .await
        }
        Err(e) => Err(e),
    };
    let (notes, _, exact_fee, res) = match fee_res {
        Ok(r) => r,
        Err(e) => {
            tok_res.release(&*ctx.store.read().await);
            return Err(e);
        }
    };

    info!(account = ctx.account, token = %prep.token_id, token_notes = tok_notes.len(), "{op}: building");
    let tok_res_ref = &mut tok_res;
    let outcome = run_token_fee_spend(ctx, &prep, &notes, res, op, |fee_spends, fee_anchor| {
        let (notes, prep) = (&notes, &prep);
        async move {
            let (tok_spends, tok_anchor) = token_pool::prepare_token_spends(
                ctx.store.as_ref(),
                prep.token_id,
                &tok_notes,
                &prep.token_anchors,
            )
            .await?;
            let spender = TokenPoolSpender {
                spends: tok_spends,
                change_address: &prep.own_addr,
                fvk: &ctx.keys.full_viewing_key,
                ask: &ctx.keys.spend_auth_key,
                anchor: tok_anchor,
            };
            let payer = prep.fee_payer(ctx.keys, fee_spends, fee_anchor);
            let (st, fee_used) = match target {
                TokenPoolSpendTarget::ShieldedTransfer { recipient } => {
                    build_token_shielded_transfer_with_shielded_fee_transition(
                        prep.token_id,
                        data_contract_id,
                        token_contract_position,
                        spender,
                        recipient,
                        amount,
                        [0u8; 36],
                        payer,
                        ctx.prover,
                        prep.pv,
                    )
                }
                TokenPoolSpendTarget::Unshield { recipient_id } => {
                    build_token_unshield_with_shielded_fee_transition(
                        prep.token_id,
                        data_contract_id,
                        token_contract_position,
                        spender,
                        recipient_id,
                        amount,
                        [0u8; 36],
                        payer,
                        ctx.prover,
                        prep.pv,
                    )
                }
            }
            .map_err(build_err)?;
            debug_assert_eq!(fee_used, exact_fee);
            verify_token_spend_fresh(ctx.sdk, prep.token_id, tok_anchor, fee_anchor, prep.pv)
                .await?;
            let dir = match target {
                TokenPoolSpendTarget::ShieldedTransfer { recipient }
                    if ctx
                        .keys
                        .full_viewing_key
                        .scope_for_address(&PaymentAddress::from(recipient))
                        .is_some() =>
                {
                    ShieldedDirection::SelfTransfer
                }
                _ => ShieldedDirection::Out,
            };
            let entry = ctx
                .record_out(
                    &prep.views,
                    act_kind,
                    dir,
                    amount,
                    fee_used,
                    Some(prep.token_id.to_vec()),
                    None,
                    shielded_actions(&st),
                    notes,
                )
                .await;
            if let Some(e) = &entry {
                tok_res_ref.rekey(
                    &*ctx.store.read().await,
                    e.id,
                    token_bundle_binds_fee_bundle(prep.pv),
                )?;
            }
            Ok((st, entry))
        }
    })
    .await;

    match outcome {
        Ok(proof) => {
            info!(account = ctx.account, token = %prep.token_id, result = ?std::mem::discriminant(&proof), "{op} accepted; awaiting sync");
            Ok(ShieldedTokenSpendOutcome::Submitted)
        }
        Err(error) => {
            release_token_on_definite_error(ctx.store, tok_res, &error).await;
            Err(error)
        }
    }
}

async fn release_token_on_definite_error<S: ShieldedStore + TokenPoolConnection>(
    store: &Arc<RwLock<S>>,
    tok_res: TokenNoteReservation,
    error: &PlatformWalletError,
) {
    if !matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            | PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }
    ) {
        tok_res.release(&*store.read().await);
    }
}

// -------------------------------------------------------------------------
// PrivateDocumentCreateFromShieldedPool (Type 29)
// -------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn private_document_create_from_pool_with_metadata<
    S: ShieldedStore,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    data_contract_id: Identifier,
    document_type_name: &str,
    entries: Vec<BinaryData>,
    purpose: PrivateDocumentPurpose,
    payment_started: &PaymentStarted,
    prover: &P,
) -> Result<ResponseMetadata, PlatformWalletError> {
    let (private_contact, views, id) = (
        purpose.journaled_payment(),
        keys.viewing_keys(),
        SubwalletId::new(wallet_id, account),
    );
    let change = default_orchard_address(&views)?;
    let fk = ShieldedFeeKind::PrivateDocumentCreate {
        entry_count: entries.len(),
        entry_size: entries.first().map_or(0, |e| e.len() as u32),
    };
    let (notes, total, exact_fee, res) =
        reserve_notes_covering_at_most(store, id, 0, 2, fk, usize::MAX, sdk.version()).await?;
    info!(account, fee = exact_fee, entries = entries.len(), inputs = notes.len(), total_input = total, data_contract = %data_contract_id, document_type = document_type_name, "PrivateDocumentCreateFromShieldedPool");

    let built = async {
        let (spends, anchor, height) =
            extract_spends_and_recorded_anchor(sdk, store, &notes).await?;
        let (st, fee_used) = build_private_document_create_from_shielded_pool_transition(
            spends,
            data_contract_id,
            document_type_name.to_string(),
            entries,
            &change,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            prover,
            sdk.version(),
        )
        .map_err(build_err)?;
        debug_assert_eq!(fee_used, exact_fee);
        Ok::<_, PlatformWalletError>((st, fee_used, anchor.to_bytes(), height))
    }
    .await;
    let (st, fee_used, anchor, anchor_height) = match built {
        Ok(b) => b,
        Err(e) => {
            res.cancel().await;
            return Err(e);
        }
    };
    let journaled = private_contact.map(|_| private_document_commitments(&st).unwrap_or_default());
    let pending_entry = record_pending_private_document_create(
        store,
        persister,
        wallet_id,
        id,
        &views,
        data_contract_id,
        purpose,
        fee_used,
        &st,
        &notes,
    )
    .await;
    let sub = PrivateDocumentSubmission {
        target: ActivityRef::new(store, persister, wallet_id, id),
        pending_entry,
        selected_notes: &notes,
        reservation: res,
        state_transition: st,
        anchor,
        anchor_height,
        private_contact,
        journaled: journaled.as_deref(),
        payment_started,
    };
    submit_private_document_payment(sub, |st| async move {
        broadcast_shielded_spend_classified(
            sdk,
            &st,
            PRIVATE_DOC_OP,
            SpendResultWait::AffectedState,
            || Ok(()),
        )
        .await
    })
    .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wallet) enum PrivateDocumentPurpose {
    Entry,
    ContactRequest {
        sender: Identifier,
        recipient: Identifier,
        account_reference: Option<u32>,
    },
}

impl PrivateDocumentPurpose {
    fn journaled_payment(self) -> Option<PrivateContactPayment> {
        match self {
            Self::ContactRequest {
                sender,
                recipient,
                account_reference: Some(account_reference),
            } => Some(PrivateContactPayment {
                sender: sender.to_buffer(),
                recipient: recipient.to_buffer(),
                account_reference,
            }),
            _ => None,
        }
    }

    fn activity(self, data_contract_id: Identifier) -> (ShieldedActivityKind, Identifier) {
        match self {
            Self::ContactRequest { recipient, .. } => {
                (ShieldedActivityKind::PrivateContactRequest, recipient)
            }
            Self::Entry => (
                ShieldedActivityKind::PrivateDocumentCreate,
                data_contract_id,
            ),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet::shielded) async fn record_pending_private_document_create<
    S: ShieldedStore,
>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    views: &AccountViewingKeys,
    data_contract_id: Identifier,
    purpose: PrivateDocumentPurpose,
    fee: Credits,
    state_transition: &StateTransition,
    spent_notes: &[ShieldedNote],
) -> Option<ShieldedActivityEntry> {
    let (kind, counterparty) = purpose.activity(data_contract_id);
    let params = LiveEntryParams {
        kind,
        direction: ShieldedDirection::Out,
        amount: fee,
        fee: Some(fee),
        counterparty: Some(counterparty.to_vec()),
        memo: None,
        actions: shielded_actions(state_transition),
        spent_notes,
    };
    record_pending_activity(
        ActivityRef::new(store, persister, wallet_id, id),
        views,
        params,
    )
    .await
}

pub(super) struct PrivateDocumentSubmission<'a, S: ShieldedStore> {
    pub(super) target: ActivityRef<'a, S>,
    pub(super) pending_entry: Option<ShieldedActivityEntry>,
    pub(super) selected_notes: &'a [ShieldedNote],
    pub(super) reservation: NoteReservation<S>,
    pub(super) state_transition: StateTransition,
    pub(super) anchor: [u8; 32],
    pub(super) anchor_height: u64,
    pub(super) private_contact: Option<PrivateContactPayment>,
    pub(super) journaled: Option<&'a [[u8; 32]]>,
    pub(super) payment_started: &'a PaymentStarted,
}

pub(super) async fn submit_private_document_payment<S: ShieldedStore, B, Fut>(
    mut sub: PrivateDocumentSubmission<'_, S>,
    broadcast: B,
) -> Result<ResponseMetadata, PlatformWalletError>
where
    B: FnOnce(StateTransition) -> Fut,
    Fut: Future<Output = Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure>>,
{
    let t = sub.target;
    let mut hold = JournaledPairHold::note(t.persister, sub.private_contact, sub.journaled);
    let result = async {
        let anchored = arm_pending_release(
            t.store,
            t.id,
            sub.anchor,
            sub.anchor_height,
            &sub.pending_entry,
            sub.selected_notes,
        )
        .await?;
        let aid = sub.pending_entry.as_ref().map(|e| e.id);
        let nfs = sub.selected_notes.iter().map(|n| n.nullifier).collect();
        arm_redrive_before_broadcast(
            t.store,
            t.id,
            aid,
            sub.anchor,
            nfs,
            &sub.state_transition,
            PRIVATE_DOC_OP,
            sub.private_contact,
            Some(sub.payment_started),
            sub.anchor_height,
        )
        .await?;
        hold.saved = true;
        if anchored {
            sub.reservation.hand_over();
        }
        trace!("PrivateDocumentCreateFromShieldedPool: saved, broadcasting...");
        broadcast(sub.state_transition).await
    }
    .await;
    drop(hold);
    settle_private_document_payment(
        t,
        &sub.pending_entry,
        sub.reservation,
        sub.selected_notes,
        sub.journaled,
        sub.payment_started,
        result.map(|(_, m)| m),
    )
    .await
}

struct JournaledPairHold<'a> {
    persister: Option<&'a WalletPersister>,
    commitments: &'a [[u8; 32]],
    saved: bool,
}

impl<'a> JournaledPairHold<'a> {
    fn note(
        persister: Option<&'a WalletPersister>,
        payment: Option<PrivateContactPayment>,
        cms: Option<&'a [[u8; 32]]>,
    ) -> Self {
        let (Some(p), Some(pay), Some(cs)) = (persister, payment, cms) else {
            return Self {
                persister: None,
                commitments: &[],
                saved: true,
            };
        };
        let (s, r) = (
            Identifier::from(pay.sender),
            Identifier::from(pay.recipient),
        );
        p.note_journaled_private_payments(cs.iter().map(|c| (*c, s, r)));
        Self {
            persister: Some(p),
            commitments: cs,
            saved: false,
        }
    }
}

impl Drop for JournaledPairHold<'_> {
    fn drop(&mut self) {
        if let (false, Some(p)) = (self.saved, self.persister) {
            p.forget_journaled_private_payments(self.commitments);
        }
    }
}

async fn settle_private_document_payment<S: ShieldedStore>(
    t: ActivityRef<'_, S>,
    pending_entry: &Option<ShieldedActivityEntry>,
    mut reservation: NoteReservation<S>,
    selected_notes: &[ShieldedNote],
    journaled: Option<&[[u8; 32]]>,
    payment_started: &PaymentStarted,
    result: Result<ResponseMetadata, SpendFailure>,
) -> Result<ResponseMetadata, PlatformWalletError> {
    match result {
        Ok(metadata) => {
            reservation.hand_over();
            settle_affected_state_spend(
                t.store,
                t.persister,
                t.wallet_id,
                t.id,
                pending_entry,
                selected_notes,
                PRIVATE_DOC_OP,
            )
            .await?;
            info!(
                account = t.id.account_index,
                "PrivateDocumentCreateFromShieldedPool succeeded"
            );
            Ok(metadata)
        }
        Err(SpendFailure {
            error: e @ PlatformWalletError::ShieldedSpendUnconfirmed { .. },
            ..
        }) => {
            reservation.hand_over();
            Err(e)
        }
        Err(SpendFailure {
            error,
            never_delivered: true,
        }) => {
            let cs = journaled.unwrap_or_default();
            retire_undelivered_or_unconfirmed(
                pending_entry,
                reservation,
                cs,
                PRIVATE_DOC_OP,
                &error,
            )
            .await?;
            if journaled.is_some() {
                if let Some(p) = t.persister {
                    p.note_discharged_private_entries(cs.iter().copied());
                }
                payment_started.note_never_delivered();
            }
            record_activity_status(t, pending_entry, ShieldedActivityStatus::Failed, None).await;
            Err(error)
        }
        Err(SpendFailure { error, .. }) => {
            reservation.reclaim();
            record_activity_status(t, pending_entry, ShieldedActivityStatus::Failed, None).await;
            reservation.cancel().await;
            Err(error)
        }
    }
}

// -------------------------------------------------------------------------
// IdentityCreateFromShieldedPool (Type 20)
// -------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub async fn identity_create_from_shielded_pool<
    S: ShieldedStore,
    P: OrchardProver,
    IS: Signer<IdentityPublicKey>,
>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    public_keys: Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>,
    denomination: u64,
    send_to_address_on_creation_failure: PlatformAddress,
    identity_signer: &IS,
    prover: &P,
) -> Result<(Identifier, Identity), PlatformWalletError> {
    if public_keys.is_empty() {
        return Err(build_err(
            "identity-create-from-shielded-pool requires at least one public key",
        ));
    }
    let submitted_keys = submitted_identity_create_keys(&public_keys)?;
    let ctx = SpendCtx::new(
        sdk,
        store,
        Some(anchor_cache),
        persister,
        wallet_id,
        keys,
        account,
        prover,
    );
    let views = ctx.viewing_keys();
    let change = default_orchard_address(&views)?;
    let (notes, total, predicted_fee, mut res) = reserve_unspent_notes_for_denomination(
        sdk,
        store,
        ctx.subwallet_id(),
        denomination,
        2,
        public_keys.len(),
    )
    .await?;
    info!(
        account,
        denomination,
        predicted_fee,
        inputs = notes.len(),
        total_input = total,
        keys = public_keys.len(),
        "IdentityCreateFromShieldedPool"
    );

    let (mut entry, mut derived_id) = (None, None);
    let result = async {
        refuse_keys_the_network_refuses_now(sdk, submitted_keys.values()).await?;
        let (spends, anchor, height) = ctx.extract_spends(&notes, None).await?;
        let build = build_identity_create_from_shielded_pool_transition(
            public_keys,
            denomination,
            send_to_address_on_creation_failure,
            spends,
            &change,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            prover,
            identity_signer,
            [0u8; 36],
            sdk.version(),
        )
        .await
        .map_err(build_err)?;
        let identity_id = build.identity_id;
        derived_id = Some(identity_id);
        let kind = ShieldedActivityKind::IdentityCreate {
            identity_id: identity_id.to_buffer(),
        };
        let (amt, cp) = (
            denomination.saturating_sub(predicted_fee),
            Some(identity_id.to_buffer().to_vec()),
        );
        entry = ctx
            .record_out(
                &views,
                kind,
                ShieldedDirection::Out,
                amt,
                predicted_fee,
                cp,
                None,
                &build.bundle.actions,
                &notes,
            )
            .await;
        let st = sdk
            .identity_create_from_shielded_pool_transition(
                build.public_keys,
                denomination,
                send_to_address_on_creation_failure,
                build.bundle,
            )
            .map_err(build_err)?;
        let p = ctx.pending_spend(&entry, anchor.to_bytes(), height, &notes);
        broadcast_identity_create_with_redrive(sdk, p, &mut res, &st, identity_id, submitted_keys)
            .await
    }
    .await;

    let out = ctx
        .settle_result(
            result,
            SpendResultWait::ExecutionProved,
            &entry,
            &notes,
            res,
            IDENTITY_CREATE_OPERATION,
            "IdentityCreateFromShieldedPool",
        )
        .await
        .map_err(|e| identity_create_failure(e, derived_id))?;
    info!(account, denomination, identity_id = %out.0, "IdentityCreateFromShieldedPool succeeded");
    Ok(out)
}

fn submitted_identity_create_keys(
    public_keys: &[(IdentityPublicKey, IdentityPublicKeyInCreation)],
) -> Result<BTreeMap<u32, IdentityPublicKey>, PlatformWalletError> {
    let mut submitted = BTreeMap::new();
    for (key, in_creation) in public_keys {
        if IdentityPublicKey::from(in_creation) != *key {
            let msg = format!("identity key {} and the key the identity create would carry for it differ; nothing was spent", key.id());
            return Err(PlatformWalletError::InvalidIdentityData(msg).before_dispatch());
        }
        if submitted.insert(key.id(), key.clone()).is_some() {
            let msg = format!(
                "identity key id {} is used twice; nothing was spent",
                key.id()
            );
            return Err(PlatformWalletError::InvalidIdentityData(msg).before_dispatch());
        }
    }
    Ok(submitted)
}

pub(super) fn identity_create_failure(
    error: PlatformWalletError,
    identity_id: Option<Identifier>,
) -> PlatformWalletError {
    match (error, identity_id) {
        (PlatformWalletError::ShieldedSpendUnconfirmed { reason, .. }, Some(identity_id)) => {
            PlatformWalletError::ShieldedBroadcastUnconfirmed {
                identity_id,
                reason,
            }
        }
        (error, _) => error,
    }
}

pub(super) async fn broadcast_identity_create_with_redrive<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    spend: PendingSpend<'_, S>,
    reservation: &mut NoteReservation<S>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_keys: BTreeMap<u32, IdentityPublicKey>,
) -> Result<(Identifier, Identity), SpendFailure> {
    save_spend_then_broadcast(spend, reservation, st, IDENTITY_CREATE_OPERATION, None, || Ok(()), || async {
        let (delivery, endpoint) = broadcast_tracking_endpoint(sdk, st).await;
        match delivery {
            BroadcastDelivery::Admitted => {}
            BroadcastDelivery::NeverDelivered(e) => return Err(SpendFailure { error: definite_broadcast_failure(&e), never_delivered: true }),
            BroadcastDelivery::MaybeDelivered(e) => warn!(derived_id = %identity_id, error = %e, "IdentityCreateFromShieldedPool may have been delivered; waiting"),
        }
        await_identity_create(sdk, endpoint.as_ref(), st, identity_id, submitted_keys).await
    })
    .await
}

fn fill_keys(mut id: Identity, keys: BTreeMap<u32, IdentityPublicKey>) -> (Identifier, Identity) {
    if id.public_keys().is_empty() {
        id.set_public_keys(keys);
    }
    (id.id(), id)
}

async fn await_identity_create(
    sdk: &Arc<Sdk>,
    endpoint: Option<&SdkAddress>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_keys: BTreeMap<u32, IdentityPublicKey>,
) -> Result<(Identifier, Identity), SpendFailure> {
    let unconfirmed = |reason: String| {
        SpendFailure::from(PlatformWalletError::ShieldedBroadcastUnconfirmed {
            identity_id,
            reason,
        })
    };
    let Some(ep) = endpoint else {
        warn!(derived_id = %identity_id, "IdentityCreateFromShieldedPool: no holding node known");
        return Err(unconfirmed(
            "no node is known to hold the transition, so its result was not read".to_string(),
        ));
    };
    let reader = || Arc::new(sdk.scoped_to_address(ep.clone()));

    let proof = match st
        .wait_for_affected_state::<StateTransitionProofResult>(&reader(), None)
        .await
    {
        Ok(r) => r,
        Err(wait_err) => {
            warn!(derived_id = %identity_id, error = %wait_err, "IdentityCreateFromShieldedPool wait failed; falling back");
            let found = match fetch_identity_with_retries(reader, identity_id).await {
                Some(id) => Some(id),
                None => match probe_identity_create(&reader(), st, identity_id).await {
                    IdentityCreateProbe::Created(id) => Some(id),
                    IdentityCreateProbe::InputsConsumed { consumed_by_height } => {
                        return Err(PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
                            identity_id,
                            consumed_by_height,
                            reason: wait_err.to_string(),
                        }
                        .into());
                    }
                    IdentityCreateProbe::Unknown => None,
                },
            };
            return found
                .map(|id| fill_keys(id, submitted_keys))
                .ok_or_else(|| unconfirmed(wait_err.to_string()));
        }
    };

    match proof {
        StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(id, _) => {
            if id.id() != identity_id {
                warn!(derived_id = %identity_id, verified_id = %id.id(), "using proof-verified id");
            }
            Ok(fill_keys(id, submitted_keys))
        }
        other => {
            warn!(derived_id = %identity_id, result = %other, "unexpected proof variant; synthesizing identity");
            let id = Identity::new_with_id_and_keys(identity_id, submitted_keys, sdk.version())
                .map_err(|e| {
                    unconfirmed(format!(
                        "its result was proved, but the identity could not be read from it: {e}"
                    ))
                })?;
            Ok((id.id(), id))
        }
    }
}

async fn fetch_identity_with_retries(
    sdk: impl Fn() -> Arc<Sdk>,
    id: Identifier,
) -> Option<Identity> {
    for attempt in 0..IDENTITY_CREATE_FETCH_RETRIES {
        match Identity::fetch(&sdk(), id).await {
            Ok(Some(identity)) => return Some(identity),
            Ok(None) => trace!(%id, attempt, "identity create fetch: not found yet"),
            Err(e) => trace!(%id, attempt, error = %e, "identity create fetch errored"),
        }
        if attempt + 1 < IDENTITY_CREATE_FETCH_RETRIES {
            tokio::time::sleep(IDENTITY_CREATE_FETCH_RETRY_DELAY).await;
        }
    }
    None
}

#[derive(Debug)]
enum IdentityCreateProbe {
    Created(Identity),
    InputsConsumed { consumed_by_height: u64 },
    Unknown,
}

async fn probe_identity_create(
    sdk: &Sdk,
    st: &StateTransition,
    id: Identifier,
) -> IdentityCreateProbe {
    let outcome = sdk
        .state_transition_outcome(st, OutcomeEvidence::default())
        .await;
    let identity = Identity::fetch_with_metadata(sdk, id, None)
        .await
        .map(|(i, m)| (i, m.height));
    if let Err(e) = &outcome {
        debug!(derived_id = %id, error = %e, "identity create outcome read failed");
    }
    if let Err(e) = &identity {
        debug!(derived_id = %id, error = %e, "identity create identity read failed");
    }
    judge_identity_create_reads(outcome, identity)
}

fn judge_identity_create_reads(
    outcome: Result<TransitionOutcome, dash_sdk::Error>,
    identity: Result<(Option<Identity>, u64), dash_sdk::Error>,
) -> IdentityCreateProbe {
    match (outcome, identity) {
        (_, Ok((Some(id), _))) => IdentityCreateProbe::Created(id),
        (
            Ok(TransitionOutcome::ExecutedOrSuperseded { consumed_by_height }),
            Ok((None, read_at)),
        ) if read_at >= consumed_by_height => {
            IdentityCreateProbe::InputsConsumed { consumed_by_height }
        }
        _ => IdentityCreateProbe::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use std::net::{SocketAddr, TcpListener};
    use std::slice;
    use std::str::FromStr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll, Waker};
    use std::thread::JoinHandle;

    use dash_sdk::dapi_grpc::platform::v0::GetShieldedNullifiersRequest;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::platform::transition::outcome::CannotExecuteReason;
    use dash_sdk::platform::types::identity::IdentityRequest;
    use dash_sdk::platform::Query;
    use dash_sdk::query_types::{
        MostRecentShieldedAnchor, NoParamQuery, ShieldedNullifierStatus,
        ShieldedNullifierStatuses, ShieldedNullifiersQuery,
    };
    use dash_sdk::sdk::AddressList;
    use dash_sdk::SdkBuilder;
    use dashcore::Network;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::v1::DataContractV1;
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::CoreBlockHeight;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    use dpp::state_transition::proof_result::StateTransitionProofResult as Proof;
    use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
    use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
    use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
    use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
    use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
    use dpp::version::feature_initial_protocol_versions::IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;
    use dpp::version::PlatformVersion as Pv;
    use futures::poll;
    use tempfile::TempDir;

    use super::ShieldedTokenPurchaseAvailability as Avail;
    use super::*;
    use crate::error::{PaymentDelivery, PlatformWalletError as E};
    use crate::wallet::shielded::activity::{
        ShieldedActivityKind as ActKind, ShieldedActivityStatus as St, ShieldedDirection as Dir,
    };
    use crate::wallet::shielded::file_store::FileBackedShieldedStore;
    use crate::wallet::shielded::note_selection::{
        compute_token_purchase_from_pool_fee, TokenPoolSpendKind as TpKind,
    };
    use crate::wallet::shielded::operations::test_helpers::{
        credit_note, disk_redrives, dummy_action, mem_store_with, nd_fail, pending_spend_entry,
        redrives, refuse_record_saves, reserve_base, row_status, sdk_at, td, testnet_sdk, unc,
        unspent_len, wait_unspent,
    };
    use crate::wallet::shielded::store::InMemoryShieldedStore;
    use crate::wallet::shielded::test_kit::{
        activity, note, open_file_store, test_keys, UnreachableProver,
    };
    use crate::wallet::shielded::token_pool::{insert_note_for_test, TokenPoolNote};

    const CID: [u8; 32] = [0x44; 32];
    const CREATED: [u8; 32] = [0x33; 32];
    const DUMMY_NF: [u8; 32] = [0xD0; 32];
    const ENDPOINT: &str = "http://127.0.0.1:3010";
    const ANCHOR: [u8; 32] = [0x6E; 32];
    const TP_W: [u8; 32] = [0x72; 32];
    const TP_C: [u8; 32] = [0x46; 32];
    const TP_ID: SubwalletId = SubwalletId {
        wallet_id: TP_W,
        account_index: 0,
    };

    fn tok_contract(id: [u8; 32], pool: bool) -> DataContract {
        let cfg = TokenConfiguration::V1(TokenConfigurationV1::from_v0(
            TokenConfigurationV0::default_most_restrictive(),
            pool,
        ));
        DataContract::V1(DataContractV1 {
            id: Identifier::from(id),
            version: 1,
            owner_id: Identifier::from([0x45; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(Pv::latest()).unwrap(),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::from([(0, cfg)]),
            keywords: vec![],
            description: None,
        })
    }

    fn doc_st() -> StateTransition {
        let a = dummy_action([1; 32]);
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            Identifier::from(CID),
            "privateContactRequest".to_string(),
            vec![BinaryData::new(vec![9; 589])],
            vec![a.clone(), a],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            Pv::latest(),
        )
        .unwrap()
    }

    fn created_id() -> Identity {
        Identity::new_with_id_and_keys(Identifier::from(CREATED), BTreeMap::new(), Pv::latest())
            .unwrap()
    }

    fn ic_st(notes: &[ShieldedNote]) -> StateTransition {
        let mut actions: Vec<SerializedAction> =
            notes.iter().map(|n| dummy_action(n.nullifier)).collect();
        while actions.len() < 2 {
            actions.push(dummy_action(DUMMY_NF));
        }
        IdentityCreateFromShieldedPoolTransitionV0 {
            public_keys: vec![],
            denomination: 1_000_000,
            actions,
            anchor: ANCHOR,
            proof: vec![8; 64],
            binding_signature: [9; 64],
            send_to_address_on_creation_failure: PlatformAddress::P2pkh([7; 20]),
            identity_id: Identifier::from(CREATED),
        }
        .into()
    }

    fn st_nfs(st: &StateTransition) -> Vec<[u8; 32]> {
        shielded_actions(st).iter().map(|a| a.nullifier).collect()
    }

    async fn file_reserved(
        id: SubwalletId,
        n: &ShieldedNote,
    ) -> (
        TempDir,
        Arc<RwLock<FileBackedShieldedStore>>,
        Vec<ShieldedNote>,
        NoteReservation<FileBackedShieldedStore>,
    ) {
        let dir = td();
        let store = Arc::new(RwLock::new(open_file_store(dir.path())));
        store.write().await.save_note(id, n).unwrap();
        let (sel, res) = reserve_base(&store, id).await;
        (dir, store, sel, res)
    }

    async fn ic_sdk(st: &StateTransition, spent: impl Fn(&[u8; 32]) -> bool, created: bool) -> Sdk {
        let mut sdk = sdk_at(Pv::latest());
        sdk.address_list().clone().add(ENDPOINT.parse().unwrap());
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![ANCHOR])))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(MostRecentShieldedAnchor(ANCHOR)))
            .await
            .unwrap();
        let nfs = st_nfs(st);
        let sts = nfs
            .iter()
            .map(|nf| ShieldedNullifierStatus {
                nullifier: *nf,
                is_spent: spent(nf),
            })
            .collect();
        sdk.mock()
            .expect_fetch(
                ShieldedNullifiersQuery(nfs),
                Some(ShieldedNullifierStatuses(sts)),
            )
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(Identifier::from(CREATED), created.then(created_id))
            .await
            .unwrap();
        sdk
    }

    #[tokio::test]
    async fn should_refuse_zero_and_inactive_identity_top_up_before_reserving() {
        let below =
            Pv::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1).unwrap();
        let (sdk, wid, k, c) = (
            Arc::new(sdk_at(below)),
            [0x7B; 32],
            test_keys(0x45, 0),
            RecordedAnchorCache::new(),
        );
        let id = SubwalletId::new(wid, 0);
        let store = mem_store_with(id, &[]).await;

        let z = identity_top_up_from_pool(
            &sdk,
            &store,
            &c,
            None,
            wid,
            &k,
            0,
            Identifier::from([0x7C; 32]),
            0,
            &UnreachableProver,
        )
        .await;
        assert!(matches!(z, Err(E::ShieldedBuildError(ref r)) if r.contains("amount must be > 0")));
        let r = identity_top_up_from_pool_with_metadata(
            &sdk,
            &store,
            &c,
            None,
            wid,
            &k,
            0,
            Identifier::from([0x74; 32]),
            1_000_000,
            &UnreachableProver,
            None,
        )
        .await;
        assert!(
            matches!(r, Err(E::Sdk(dash_sdk::Error::ProtocolVersionNotActive { required, pinned: true, .. })) if required == IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION)
        );
        assert!(
            redrives(&store, id).await.is_empty()
                && store.read().await.get_activity_ids(id).unwrap().is_empty()
        );
    }

    #[test]
    fn should_judge_identity_create_reads_accurately() {
        let (spent, absent, err) = (
            |h| {
                Ok(TransitionOutcome::ExecutedOrSuperseded {
                    consumed_by_height: h,
                })
            },
            |h| Ok((None, h)),
            || dash_sdk::Error::Generic("no proof".to_string()),
        );
        let still = Ok(TransitionOutcome::StillPossible {
            checked_at_height: 10,
            anchors_recorded_at: None,
            until_height: None,
        });
        for h in [10, 12] {
            assert!(matches!(
                judge_identity_create_reads(spent(10), absent(h)),
                IdentityCreateProbe::InputsConsumed {
                    consumed_by_height: 10
                }
            ));
        }
        let cannot = Ok(TransitionOutcome::CannotExecute(
            CannotExecuteReason::InputUsed,
        ));
        for (o, i) in [
            (spent(10), absent(9)),
            (spent(10), Err(err())),
            (still, absent(10)),
            (cannot, absent(10)),
            (Err(err()), absent(10)),
        ] {
            assert!(matches!(
                judge_identity_create_reads(o, i),
                IdentityCreateProbe::Unknown
            ));
        }
        for o in [spent(10), Err(err())] {
            assert!(matches!(
                judge_identity_create_reads(o, Ok((Some(created_id()), 10))),
                IdentityCreateProbe::Created(_)
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_probe_and_settle_identity_create_inputs_consumed_conservatively() {
        let input = note(0, 1_000_000_000_000, 0x5C);
        let st = ic_st(slice::from_ref(&input));
        let (iid, node) = (
            Identifier::from(CREATED),
            ENDPOINT.parse::<SdkAddress>().unwrap(),
        );

        for known in [true, false] {
            let mut sdk = ic_sdk(&st, |_| true, false).await;
            let f = await_identity_create(
                &Arc::new(sdk.clone()),
                known.then_some(&node),
                &st,
                iid,
                BTreeMap::new(),
            )
            .await
            .unwrap_err();
            let q: GetShieldedNullifiersRequest =
                Query::query(&ShieldedNullifiersQuery(st_nfs(&st)), &sdk.query_settings()).unwrap();
            let reads = sdk.mock().request_count(&q).await;
            if !known {
                let (wr, ir): (_, IdentityRequest) = (
                    st.wait_for_state_transition_result_request().unwrap(),
                    Query::query(&iid, &sdk.query_settings()).unwrap(),
                );
                let wr_count = sdk.mock().request_count(&wr).await;
                let ir_count = sdk.mock().request_count(&ir).await;
                assert!(
                    (reads, wr_count, ir_count) == (0, 0, 0)
                        && matches!(f.error, E::ShieldedBroadcastUnconfirmed { .. })
                );
            } else {
                assert!(
                    reads > 0
                        && matches!(f.error, E::ShieldedIdentityCreateInputsConsumed { identity_id: g, consumed_by_height: 0, .. } if g == iid)
                );
            }
        }

        assert!(matches!(
            probe_identity_create(&ic_sdk(&st, |_| true, false).await, &st, iid).await,
            IdentityCreateProbe::InputsConsumed {
                consumed_by_height: 0
            }
        ));
        assert!(matches!(
            probe_identity_create(&ic_sdk(&st, |_| true, true).await, &st, iid).await,
            IdentityCreateProbe::Created(_)
        ));
        for sdk in [
            ic_sdk(&st, |_| false, false).await,
            ic_sdk(&st, |nf| *nf != DUMMY_NF, false).await,
            SdkBuilder::new_mock().build().unwrap(),
        ] {
            assert!(matches!(
                probe_identity_create(&sdk, &st, iid).await,
                IdentityCreateProbe::Unknown
            ));
        }

        let (wid, aid) = ([0x74; 32], [0x7D; 32]);
        let id = SubwalletId::new(wid, 0);
        let (dir, store, notes, mut res) = file_reserved(id, &input).await;
        let entry = Some(pending_spend_entry(aid));
        store
            .write()
            .await
            .save_activity(id, entry.as_ref().unwrap())
            .unwrap();
        let p = PendingSpend {
            store: &store,
            id,
            pending_entry: &entry,
            anchor: ANCHOR,
            anchor_height: 5,
            notes: &notes,
        };
        broadcast_identity_create_with_redrive(
            &Arc::new(Sdk::new_mock()),
            p,
            &mut res,
            &st,
            iid,
            BTreeMap::new(),
        )
        .await
        .unwrap_err();
        let err = E::ShieldedIdentityCreateInputsConsumed {
            identity_id: iid,
            consumed_by_height: 0,
            reason: "wait".to_string(),
        };
        let settled = identity_create_failure(
            settle_failed_spend(
                ActivityRef::new(&store, None, wid, id),
                &entry,
                res,
                IDENTITY_CREATE_OPERATION,
                err.into(),
            )
            .await,
            Some(iid),
        );
        let all = store.read().await.get_all_notes(id).unwrap();
        assert!(matches!(
            settled,
            E::ShieldedIdentityCreateInputsConsumed { .. }
        ));
        assert_eq!(
            (
                all.len(),
                all[0].is_spent,
                unspent_len(&store, id).await,
                row_status(&store, id, &aid).await
            ),
            (1, false, 0, St::Pending)
        );
        drop(store);
        assert_eq!(disk_redrives(dir.path(), id).len(), 1);
    }

    #[test]
    fn should_name_one_recipient_for_a_contact_request_s_row_and_its_journal_record() {
        let (c, s, r) = (
            Identifier::from(CID),
            Identifier::from([0x51; 32]),
            Identifier::from([0x52; 32]),
        );
        let j = PrivateDocumentPurpose::ContactRequest {
            sender: s,
            recipient: r,
            account_reference: Some(9),
        };
        let exp = Some(PrivateContactPayment {
            sender: s.to_buffer(),
            recipient: r.to_buffer(),
            account_reference: 9,
        });
        let u = PrivateDocumentPurpose::ContactRequest {
            sender: s,
            recipient: r,
            account_reference: None,
        };
        let e = PrivateDocumentPurpose::Entry;
        assert_eq!(
            (j.activity(c), j.journaled_payment()),
            ((ActKind::PrivateContactRequest, r), exp)
        );
        assert_eq!(
            (u.activity(c), u.journaled_payment()),
            ((ActKind::PrivateContactRequest, r), None)
        );
        assert_eq!(
            (e.activity(c), e.journaled_payment()),
            ((ActKind::PrivateDocumentCreate, c), None)
        );
    }

    fn doc_sub<'a, S: ShieldedStore>(
        store: &'a Arc<RwLock<S>>,
        id: SubwalletId,
        eid: [u8; 32],
        notes: &'a [ShieldedNote],
        res: NoteReservation<S>,
        pay: PrivateContactPayment,
        started: &'a PaymentStarted,
    ) -> PrivateDocumentSubmission<'a, S> {
        PrivateDocumentSubmission {
            target: ActivityRef::new(store, None, id.wallet_id, id),
            pending_entry: Some(pending_spend_entry(eid)),
            selected_notes: notes,
            reservation: res,
            state_transition: doc_st(),
            anchor: [7; 32],
            anchor_height: 0,
            private_contact: Some(pay),
            journaled: Some(&[[9; 32]]),
            payment_started: started,
        }
    }

    #[tokio::test]
    async fn private_payment_durability_journal_and_cancellation_invariants() {
        let pay = PrivateContactPayment {
            sender: [0xB1; 32],
            recipient: [0xA1; 32],
            account_reference: 5,
        };
        let (wid, big) = ([0x68; 32], note(0, 1_000_000_000_000, 0x5E));
        let id = SubwalletId::new(wid, 0);

        for save_fails in [false, true] {
            let (dir, store, sel, res) = file_reserved(id, &big).await;
            let path = dir.path().join("tree.sqlite");
            if save_fails {
                refuse_record_saves(dir.path());
            }
            let (started, bcast) = (PaymentStarted::default(), AtomicBool::new(false));
            let out = submit_private_document_payment(
                doc_sub(&store, id, [0x77; 32], &sel, res, pay, &started),
                |_| {
                    bcast.store(true, Ordering::SeqCst);
                    let d = FileBackedShieldedStore::open_file_view(&path, 100).unwrap();
                    assert!(
                        started.is_marked()
                            && d.private_payment_journal(wid).unwrap().len() == 1
                            && d.private_contact_redrives_for_wallet(wid).unwrap().len() == 1
                    );
                    ready(Err(unc(PRIVATE_DOC_OP)))
                },
            )
            .await;
            let u = unspent_len(&store, id).await;
            if save_fails {
                assert!(
                    matches!(out, Err(E::ShieldedStoreError(_)))
                        && !bcast.load(Ordering::SeqCst)
                        && !started.is_marked()
                        && u == 1
                );
                assert!(store
                    .read()
                    .await
                    .private_payment_journal(wid)
                    .unwrap()
                    .is_empty());
            } else {
                assert!(
                    matches!(out, Err(E::ShieldedSpendUnconfirmed { .. }))
                        && bcast.load(Ordering::SeqCst)
                        && u == 0
                );
            }
        }

        let cm = [9u8; 32];
        for outcome in ["unconfirmed", "rejected", "never", "claimed"] {
            let (dir, store, sel, res) = file_reserved(id, &big).await;
            let started = PaymentStarted::default();
            let nfs = sel.iter().map(|n| n.nullifier).collect();
            arm_redrive_before_broadcast(
                &store,
                id,
                Some([0x77; 32]),
                [7; 32],
                nfs,
                &doc_st(),
                PRIVATE_DOC_OP,
                Some(pay),
                Some(&started),
                0,
            )
            .await
            .unwrap();
            if outcome == "claimed" {
                store
                    .write()
                    .await
                    .bump_redrive_attempts(id, &[0x77; 32])
                    .unwrap();
            }
            let fail = match outcome {
                "unconfirmed" => unc(PRIVATE_DOC_OP),
                "rejected" => SpendFailure {
                    error: E::ShieldedBroadcastFailed("r".to_string()),
                    never_delivered: false,
                },
                _ => nd_fail(),
            };
            let settled = settle_private_document_payment(
                ActivityRef::new(&store, None, wid, id),
                &Some(pending_spend_entry([0x77; 32])),
                res,
                &sel,
                Some(&[cm]),
                &started,
                Err(fail),
            )
            .await;
            let u = unspent_len(&store, id).await;
            drop(store);
            let re = open_file_store(dir.path());
            let (j, s) = (
                re.private_payment_journal(wid).unwrap(),
                re.private_contact_redrives_for_wallet(wid).unwrap().len(),
            );
            match outcome {
                "unconfirmed" | "claimed" => assert!(
                    matches!(settled, Err(E::ShieldedSpendUnconfirmed { .. }))
                        && started.may_have_reached_network()
                        && (u, s, j.len()) == (0, 1, 1)
                ),
                "rejected" => assert!(
                    settled.is_err()
                        && started.may_have_reached_network()
                        && (u, s, j.len(), j[0].commitment, j[0].payment) == (1, 0, 1, cm, pay)
                ),
                _ => assert!(
                    settled.is_err()
                        && !started.may_have_reached_network()
                        && (u, s, j.len()) == (1, 0, 0)
                ),
            }
        }

        let mem = mem_store_with(id, &[big]).await;
        let (sel, res) = reserve_base(&mem, id).await;
        let (started, mut cx) = (
            PaymentStarted::default(),
            Context::from_waker(Waker::noop()),
        );
        let held = mem.write().await;
        let mut sub = Box::pin(submit_private_document_payment(
            doc_sub(&mem, id, [0x78; 32], &sel, res, pay, &started),
            |_| async { panic!("never") },
        ));
        assert!(sub.as_mut().poll(&mut cx).is_pending());
        drop(held);
        let mut ours = Box::pin(mem.write());
        assert!(
            ours.as_mut().poll(&mut cx).is_pending() && sub.as_mut().poll(&mut cx).is_pending()
        );
        let Poll::Ready(held) = ours.as_mut().poll(&mut cx) else {
            panic!("lock")
        };
        drop(sub);
        assert!(!started.is_marked());
        drop(held);
        wait_unspent(&mem, id, 1).await;
        assert!(mem
            .read()
            .await
            .private_payment_journal(wid)
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn should_release_notes_when_private_spend_dropped_during_rollback_or_anchor_fetch() {
        struct NoKeys;
        impl ContextProvider for NoKeys {
            fn get_data_contract(
                &self,
                _: &Identifier,
                _: &PlatformVersion,
            ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
                Ok(None)
            }
            fn get_token_configuration(
                &self,
                _: &Identifier,
            ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
                Ok(None)
            }
            fn get_quorum_public_key(
                &self,
                _: u32,
                _: [u8; 32],
                _: u32,
            ) -> Result<[u8; 48], ContextProviderError> {
                Err(ContextProviderError::Generic("no keys".to_string()))
            }
            fn get_platform_activation_height(
                &self,
            ) -> Result<CoreBlockHeight, ContextProviderError> {
                Ok(1)
            }
        }
        struct Silent(SocketAddr, Arc<AtomicBool>, Option<JoinHandle<()>>);
        impl Silent {
            fn start() -> Self {
                let l = TcpListener::bind("127.0.0.1:0").unwrap();
                l.set_nonblocking(true).unwrap();
                let (addr, stop) = (l.local_addr().unwrap(), Arc::new(AtomicBool::new(false)));
                let s = Arc::clone(&stop);
                let t = std::thread::spawn(move || {
                    let mut held = Vec::new();
                    while !s.load(Ordering::Acquire) {
                        match l.accept() {
                            Ok((c, _)) => held.push(c),
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                std::thread::sleep(Duration::from_millis(5))
                            }
                            Err(_) => break,
                        }
                    }
                });
                Self(addr, stop, Some(t))
            }
        }
        impl Drop for Silent {
            fn drop(&mut self) {
                self.1.store(true, Ordering::Release);
                if let Some(t) = self.2.take() {
                    let _ = t.join();
                }
            }
        }

        let (k, big, wid) = (
            test_keys(0x42, 0),
            note(0, 1_000_000_000_000, 0x5E),
            [0x65; 32],
        );
        let id = SubwalletId::new(wid, 0);
        let store = mem_store_with(id, slice::from_ref(&big)).await;
        async fn run_doc(
            sdk: Arc<Sdk>,
            store: Arc<RwLock<InMemoryShieldedStore>>,
            wid: WalletId,
            k: &OrchardKeySet,
            st: &PaymentStarted,
        ) -> Result<ResponseMetadata, E> {
            let e = vec![BinaryData::new(vec![1; 589])];
            private_document_create_from_pool_with_metadata(
                &sdk,
                &store,
                None,
                wid,
                k,
                0,
                Identifier::from(CID),
                "privateContactRequest",
                e,
                PrivateDocumentPurpose::Entry,
                st,
                &UnreachableProver,
            )
            .await
        }

        let started = PaymentStarted::default();
        let held = store.write().await;
        let mut sp = Box::pin(run_doc(
            Arc::new(sdk_at(Pv::latest())),
            Arc::clone(&store),
            wid,
            &k,
            &started,
        ));
        assert!(poll!(&mut sp).is_pending());
        let mut again = Box::pin(store.write());
        assert!(poll!(&mut again).is_pending());
        drop(held);
        assert!(poll!(&mut sp).is_pending());
        let Poll::Ready(cont) = poll!(&mut again) else {
            panic!("lock")
        };
        assert!(cont.get_unspent_notes(id).unwrap().is_empty());
        drop((sp, cont));
        wait_unspent(&store, id, 1).await;
        assert!(!started.is_marked());

        let node = Silent::start();
        let list = AddressList::from_str(&format!("http://{}", node.0)).unwrap();
        let net = Arc::new(
            SdkBuilder::new(list)
                .with_network(Network::Testnet)
                .with_version(Pv::latest())
                .with_context_provider(NoKeys)
                .build()
                .unwrap(),
        );
        let started2 = PaymentStarted::default();
        let paid = tokio::time::timeout(
            Duration::from_millis(500),
            run_doc(net, Arc::clone(&store), wid, &k, &started2),
        )
        .await;
        assert!(
            paid.is_err()
                && !started2.is_marked()
                && store.read().await.get_unspent_notes(id).unwrap()[0].nullifier == big.nullifier
        );
    }

    fn tp_tid() -> Identifier {
        Identifier::from(calculate_token_id(&TP_C, 0))
    }
    fn tp_cn(val: u64, i: u8) -> ShieldedNote {
        credit_note(i, val, 0x6B ^ i)
    }
    fn tp_tn(val: u64, i: u8) -> TokenPoolNote {
        TokenPoolNote {
            id: TP_ID,
            token_id: tp_tid(),
            position: u64::from(i),
            cmx: [i.wrapping_add(1); 32],
            nullifier: [0x9C ^ i; 32],
            value: val,
            note_data: vec![0; 115],
            block_height: 1,
            is_spent: false,
            reserved_by: None,
        }
    }
    async fn tp_sdk() -> Arc<Sdk> {
        let mut sdk = testnet_sdk(Pv::latest());
        sdk.mock()
            .expect_fetch(Identifier::from(TP_C), Some(tok_contract(TP_C, true)))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                TokenShieldedPoolQuery { token_id: tp_tid() },
                Some(ShieldedAnchors(vec![[0xEF; 32]])),
            )
            .await
            .unwrap();
        Arc::new(sdk)
    }
    async fn tp_store(
        dir: &TempDir,
        cn: &[ShieldedNote],
        tn: &[TokenPoolNote],
    ) -> Arc<RwLock<FileBackedShieldedStore>> {
        let s = Arc::new(RwLock::new(open_file_store(dir.path())));
        for n in cn {
            s.write().await.save_note(TP_ID, n).unwrap();
        }
        for n in tn {
            s.read()
                .await
                .with_token_pool_conn(|c| insert_note_for_test(c, n))
                .unwrap();
        }
        s
    }
    async fn tp_clean(s: &Arc<RwLock<FileBackedShieldedStore>>, c_cnt: usize) {
        let g = s.read().await;
        let held = g
            .with_token_pool_conn(|c| token_pool::notes(c, TP_ID, tp_tid()))
            .unwrap();
        assert!(
            g.get_unspent_notes(TP_ID).unwrap().len() == c_cnt
                && held.iter().all(|n| n.reserved_by.is_none())
                && g.pending_redrives(TP_ID).unwrap().is_empty()
                && g.get_activity(TP_ID, 0, 10).unwrap().is_empty()
        );
    }
    async fn tp_prev(
        s: &Arc<RwLock<FileBackedShieldedStore>>,
        k: TpKind,
        a: u64,
    ) -> Result<ShieldedTokenSpendPreview, E> {
        token_pool_spend_preview(s, TP_ID, tp_tid(), k, a, Pv::latest()).await
    }

    async fn run_saved_token_tx<S: ShieldedStore>(
        s: &Arc<RwLock<S>>,
        id: SubwalletId,
        e: ShieldedActivityEntry,
        n: &ShieldedNote,
        st: &StateTransition,
        op: &'static str,
        out: Result<Proof, SpendFailure>,
    ) -> Result<Proof, E> {
        let ns = [n.clone()];
        let mut res = {
            let mut g = s.write().await;
            g.save_activity(id, &e).unwrap();
            mark_notes_pending(&mut *g, s, id, &ns).unwrap()
        };
        let pe = Some(e);
        let p = PendingSpend {
            store: s,
            id,
            pending_entry: &pe,
            anchor: [7; 32],
            anchor_height: 0,
            notes: &ns,
        };
        match save_spend_then_broadcast(p, &mut res, st, op, None, || Ok(()), move || ready(out))
            .await
        {
            Ok(proof) => Ok(proof),
            Err(f) => Err(settle_failed_spend(
                ActivityRef::new(s, None, id.wallet_id, id),
                &pe,
                res,
                op,
                f,
            )
            .await),
        }
    }

    #[test]
    fn should_record_a_token_spend_as_bound_only_from_protocol_version_15() {
        assert!(
            !token_bundle_binds_fee_bundle(Pv::get(14).unwrap())
                && token_bundle_binds_fee_bundle(Pv::get(15).unwrap())
                && token_bundle_binds_fee_bundle(Pv::latest())
        );
    }

    #[tokio::test]
    async fn token_pool_spend_refusals_settlement_and_preview_matrix() {
        let keys = test_keys(0x43, 0);
        let rec = default_orchard_address(&keys.viewing_keys()).unwrap();
        let xfer = |sdk: Arc<Sdk>, s: Arc<RwLock<FileBackedShieldedStore>>, a: u64| {
            let (k, r) = (&keys, &rec);
            async move {
                token_shielded_transfer(
                    &sdk,
                    &s,
                    None,
                    TP_W,
                    k,
                    0,
                    Identifier::from(TP_C),
                    0,
                    r,
                    a,
                    &UnreachableProver,
                )
                .await
            }
        };
        let unsh = |sdk: Arc<Sdk>, s: Arc<RwLock<FileBackedShieldedStore>>, a: u64| {
            let k = &keys;
            async move {
                token_unshield(
                    &sdk,
                    &s,
                    None,
                    TP_W,
                    k,
                    0,
                    Identifier::from(TP_C),
                    0,
                    Identifier::from([0x5E; 32]),
                    a,
                    &UnreachableProver,
                )
                .await
            }
        };

        // 1. Refusals & rollback invariants.
        let (d0, d1, d2) = (td(), td(), td());
        assert!(matches!(
            xfer(
                Arc::new(SdkBuilder::new_mock().build().unwrap()),
                tp_store(&d0, &[], &[]).await,
                0
            )
            .await,
            Err(E::ShieldedBuildError(_))
        ));
        let s = tp_store(&d1, &[tp_cn(1_000_000_000_000, 0)], &[tp_tn(10, 0)]).await;
        assert!(matches!(
            xfer(tp_sdk().await, s.clone(), 11).await,
            Err(E::TokenShieldedInsufficientBalance {
                available: 10,
                required: 11,
                ..
            })
        ));
        tp_clean(&s, 1).await;
        let sf = tp_store(&d2, &[tp_cn(1, 0)], &[tp_tn(10, 0)]).await;
        assert!(matches!(
            xfer(tp_sdk().await, sf.clone(), 5).await,
            Err(E::ShieldedInsufficientBalance { .. })
        ));
        tp_clean(&sf, 1).await;
        xfer(tp_sdk().await, s.clone(), 5).await.unwrap_err();
        tp_clean(&s, 1).await;
        assert!(matches!(
            unsh(tp_sdk().await, s.clone(), 11).await,
            Err(E::TokenShieldedInsufficientBalance { .. })
        ));
        tp_clean(&s, 1).await;
        unsh(tp_sdk().await, s.clone(), 5).await.unwrap_err();
        tp_clean(&s, 1).await;

        // 2. Settlement matrix (accepted / unconfirmed / never delivered).
        let a = dummy_action([1; 32]);
        let st = StateTransition::TokenShieldedTransferWithShieldedFee(
            TokenShieldedTransferWithShieldedFeeTransition::V0(
                TokenShieldedTransferWithShieldedFeeTransitionV0 {
                    data_contract_id: Identifier::from(TP_C),
                    token_contract_position: 0,
                    token_id: tp_tid(),
                    token_actions: vec![a.clone(), a.clone()],
                    token_anchor: [7; 32],
                    token_proof: vec![8; 64],
                    token_binding_signature: [9; 64],
                    fee_actions: vec![a.clone(), a],
                    fee_anchor: [7; 32],
                    fee_proof: vec![8; 64],
                    fee_binding_signature: [9; 64],
                    credit_amount: 2_000,
                },
            ),
        );
        for (lbl, out, exp) in [
            (
                "ok",
                Ok(Proof::VerifiedShieldedNullifiers(vec![])),
                (St::Pending, true, Some([0xE2; 32]), 1),
            ),
            (
                "unc",
                Err(unc("token shielded transfer")),
                (St::Pending, true, Some([0xE2; 32]), 1),
            ),
            ("nd", Err(nd_fail()), (St::Failed, false, None, 0)),
        ] {
            let (dir, cn) = (td(), tp_cn(1_000_000_000_000, 0));
            let s = tp_store(&dir, slice::from_ref(&cn), &[tp_tn(10, 0)]).await;
            let mut e = activity(
                [0xE2; 32],
                Dir::Out,
                ActKind::TokenShieldedTransfer,
                5,
                St::Pending,
            );
            (e.fee, e.counterparty, e.note_cmxs, e.spent_nullifiers) = (
                Some(1_000),
                Some(tp_tid().to_vec()),
                vec![[0xC2; 32]],
                vec![cn.nullifier],
            );
            let (_, mut tr) = reserve_token_notes(&*s.read().await, TP_ID, tp_tid(), 5, 3).unwrap();
            tr.rekey(&*s.read().await, e.id, true).unwrap();
            let settled =
                match run_saved_token_tx(&s, TP_ID, e, &cn, &st, "token shielded transfer", out)
                    .await
                {
                    Ok(_) => Ok(ShieldedTokenSpendOutcome::Submitted),
                    Err(err) => {
                        release_token_on_definite_error(&s, tr, &err).await;
                        Err(err)
                    }
                };
            match lbl {
                "ok" => assert_eq!(settled.unwrap(), ShieldedTokenSpendOutcome::Submitted),
                "unc" => assert!(matches!(
                    settled.unwrap_err(),
                    E::ShieldedSpendUnconfirmed { .. }
                )),
                _ => assert!(matches!(
                    settled.unwrap_err(),
                    E::ShieldedBroadcastFailed(_)
                )),
            }
            let g = s.read().await;
            let got = (
                g.get_activity_by_entry_id(TP_ID, &[0xE2; 32])
                    .unwrap()
                    .unwrap()
                    .status,
                g.get_unspent_notes(TP_ID).unwrap().is_empty(),
                g.with_token_pool_conn(|c| token_pool::notes(c, TP_ID, tp_tid()))
                    .unwrap()[0]
                    .reserved_by,
                g.pending_redrives(TP_ID).unwrap().len(),
            );
            assert_eq!(got, exp, "{lbl}");
        }

        // 3. Preview refusals, bounds, version checks & reservation parity.
        let (pv, d3, d4) = (Pv::latest(), td(), td());
        assert!(matches!(
            tp_prev(&sf, TpKind::Unshield, 0).await,
            Err(E::ShieldedBuildError(_))
        ));
        assert!(matches!(
            tp_prev(&sf, TpKind::Unshield, 5).await,
            Err(E::ShieldedInsufficientBalance { .. })
        ));
        tp_clean(&sf, 1).await;

        let max_f = TpKind::Unshield.max_fee_notes(2, pv).unwrap();
        let dust = TpKind::Unshield.fee(2, max_f.max(2), pv).unwrap() / max_f as u64 - 1;
        let dust_ns: Vec<_> = (0..50).map(|i| tp_cn(dust, i)).collect();
        let dusty = tp_store(&d3, &dust_ns, &[tp_tn(10, 0)]).await;
        assert!(
            matches!(tp_prev(&dusty, TpKind::Unshield, 5).await, Err(E::ShieldedTooManyNotes { max_notes, .. }) if max_notes == max_f)
        );
        tp_clean(&dusty, 50).await;

        let funded = tp_store(
            &d4,
            &[tp_cn(1_000_000_000_000, 0), tp_cn(5, 1)],
            &[tp_tn(10, 0), tp_tn(3, 1)],
        )
        .await;
        let ver_sdk = |v: u32| {
            let s = testnet_sdk(pv);
            s.mock_verified_protocol_version(v).unwrap();
            s
        };
        let r = token_pool_spend_preview_for(
            &ver_sdk(pv.protocol_version - 1),
            &funded,
            TP_ID,
            tp_tid(),
            TpKind::Unshield,
            5,
        )
        .await;
        assert!(
            matches!(r, Err(E::ShieldedProtocolVersionMismatch { sdk_version, network_version }) if sdk_version == pv.protocol_version && network_version == pv.protocol_version - 1)
        );
        let ok_sdk = ver_sdk(pv.protocol_version);
        assert_eq!(
            token_pool_spend_preview_for(&ok_sdk, &funded, TP_ID, tp_tid(), TpKind::Unshield, 5)
                .await
                .unwrap()
                .fee,
            TpKind::Unshield.fee(2, 2, pv).unwrap()
        );
        let z = token_pool_spend_preview_for(&ok_sdk, &sf, TP_ID, tp_tid(), TpKind::Unshield, 0)
            .await
            .unwrap_err();
        assert!(
            z.payment_delivery() == PaymentDelivery::NotSent
                && matches!(z.dispatched_source(), E::ShieldedBuildError(_))
        );
        let se = token_pool_spend_preview_for(&ok_sdk, &sf, TP_ID, tp_tid(), TpKind::Unshield, 5)
            .await
            .unwrap_err();
        assert!(
            se.payment_delivery() == PaymentDelivery::NotSent
                && matches!(se, E::ShieldedInsufficientBalance { .. })
        );

        assert!(matches!(
            tp_prev(&funded, TpKind::Unshield, MAX_DISTRIBUTION_PARAM + 1).await,
            Err(E::InvalidParameter(_))
        ));
        for (k, amt) in [
            (TpKind::Unshield, MAX_DISTRIBUTION_PARAM),
            (TpKind::ShieldedTransfer, MAX_DISTRIBUTION_PARAM + 1),
        ] {
            assert!(matches!(
                tp_prev(&funded, k, amt).await,
                Err(E::TokenShieldedInsufficientBalance { .. })
            ));
        }
        assert!(matches!(
            unsh(tp_sdk().await, funded.clone(), MAX_DISTRIBUTION_PARAM + 1).await,
            Err(E::InvalidParameter(_))
        ));

        for k in [TpKind::ShieldedTransfer, TpKind::Unshield] {
            let p = tp_prev(&funded, k, 12).await.unwrap();
            let (tn, tr) = reserve_token_notes(
                &*funded.read().await,
                TP_ID,
                tp_tid(),
                12,
                k.max_token_notes(pv).unwrap(),
            )
            .unwrap();
            let ta = token_pool_spend_token_actions(tn.len());
            let fk = ShieldedFeeKind::TokenPoolSpend {
                kind: k,
                token_actions: ta,
            };
            let (fn_, _, fee, res) = reserve_notes_covering_at_most(
                &funded,
                TP_ID,
                0,
                2,
                fk,
                k.max_fee_notes(ta, pv).unwrap(),
                pv,
            )
            .await
            .unwrap();
            assert_eq!(
                (p.token_notes, p.fee_notes, p.fee),
                (tn.len(), fn_.len(), fee)
            );
            assert_eq!((p.token_notes, p.fee_notes), (2, 1));
            res.cancel().await;
            tr.release(&*funded.read().await);
        }
        assert!(matches!(
            tp_prev(&funded, TpKind::Unshield, 14).await,
            Err(E::TokenShieldedInsufficientBalance { .. })
        ));
        tp_clean(&funded, 2).await;
    }

    #[tokio::test]
    async fn token_purchase_preflight_version_availability_and_settlement() {
        let (wid, keys, tid) = (
            [0x71; 32],
            test_keys(0x42, 0),
            Identifier::from(calculate_token_id(&CID, 0)),
        );
        let sub = SubwalletId::new(wid, 0);
        let mk = |v: u64, i: u8| credit_note(i, v, 0x5B ^ i);
        let sdk_for = |pv: &'static Pv, c: Option<DataContract>, ver: Option<u32>, anc: bool| async move {
            let mut s = testnet_sdk(pv);
            if let Some(v) = ver {
                s.mock_verified_protocol_version(v).unwrap();
            }
            if let Some(c) = c {
                s.mock()
                    .expect_fetch(Identifier::from(CID), Some(c))
                    .await
                    .unwrap();
            }
            if anc {
                s.mock()
                    .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
                    .await
                    .unwrap();
            }
            Arc::new(s)
        };
        let clean = |s: Arc<RwLock<InMemoryShieldedStore>>, exp: Vec<ShieldedNote>| async move {
            let g = s.read().await;
            let (mut got, mut want): (Vec<_>, Vec<_>) = (
                g.get_unspent_notes(sub)
                    .unwrap()
                    .iter()
                    .map(|n| n.nullifier)
                    .collect(),
                exp.iter().map(|n| n.nullifier).collect(),
            );
            got.sort();
            want.sort();
            assert!(
                got == want
                    && g.pending_redrives(sub).unwrap().is_empty()
                    && g.get_activity(sub, 0, 10).unwrap().is_empty()
            );
        };
        let buy = |sdk: Arc<Sdk>, s: Arc<RwLock<InMemoryShieldedStore>>, cnt: u64, pr: u64| {
            let k = &keys;
            async move {
                token_purchase_from_pool(
                    &sdk,
                    &s,
                    None,
                    wid,
                    k,
                    0,
                    Identifier::from(CID),
                    0,
                    cnt,
                    pr,
                    &UnreachableProver,
                )
                .await
            }
        };

        let pool = sdk_for(Pv::latest(), Some(tok_contract(CID, true)), None, true).await;
        let fee = compute_token_purchase_from_pool_fee(2, pool.version()).unwrap();
        let short = mk(1_000_000 + fee - 1, 0);
        let s = mem_store_with(sub, slice::from_ref(&short)).await;
        assert!(
            matches!(buy(pool.clone(), s.clone(), 10, 1_000_000).await, Err(E::ShieldedInsufficientBalance { available, required }) if available == 1_000_000 + fee - 1 && required == 1_000_000 + fee)
        );
        clean(s, vec![short]).await;

        let funded = mk(1_000_000_000_000, 0);
        let s = mem_store_with(sub, slice::from_ref(&funded)).await;
        for (c, pr) in [(10, 0), (MAX_DISTRIBUTION_PARAM, 1_000)] {
            assert!(!matches!(
                buy(pool.clone(), s.clone(), c, pr).await.unwrap_err(),
                E::InvalidParameter(_)
            ));
        }
        let empty = sdk_for(Pv::latest(), None, None, true).await;
        for bad in [0, MAX_DISTRIBUTION_PARAM + 1, u64::MAX] {
            assert!(matches!(
                buy(empty.clone(), s.clone(), bad, 1_000).await,
                Err(E::InvalidParameter(_))
            ));
        }
        clean(s, vec![funded.clone()]).await;

        let v15 = Pv::get(15).unwrap();
        assert_eq!(
            (
                max_token_purchase_fee_notes(Pv::latest()).unwrap(),
                max_token_purchase_fee_notes(v15).unwrap()
            ),
            (16, 3)
        );
        let sdk15 = sdk_for(v15, Some(tok_contract(CID, true)), None, true).await;
        let val = compute_token_purchase_from_pool_fee(4, v15).unwrap() * 10;
        let (n3, n4): (Vec<_>, Vec<_>) = (
            (0..3).map(|i| mk(val, i)).collect(),
            (0..4).map(|i| mk(val, i)).collect(),
        );
        let (s3, s4) = (
            mem_store_with(sub, &n3).await,
            mem_store_with(sub, &n4).await,
        );
        assert!(!matches!(
            buy(sdk15.clone(), s3.clone(), 10, 2 * val)
                .await
                .unwrap_err(),
            E::ShieldedTooManyNotes { .. }
        ));
        clean(s3, n3).await;
        assert!(matches!(
            buy(sdk15, s4.clone(), 10, 3 * val).await,
            Err(E::ShieldedTooManyNotes {
                required_notes: 4,
                max_notes: 3
            })
        ));
        clean(s4, n4).await;

        let (v13, v14) = (Pv::get(13).unwrap(), Pv::get(14).unwrap());
        let s = mem_store_with(sub, slice::from_ref(&funded)).await;
        let sdk13 = sdk_for(v13, Some(tok_contract(CID, true)), None, true).await;
        assert!(matches!(
            buy(sdk13, s.clone(), 10, 1_000).await,
            Err(E::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required: 14,
                ..
            }))
        ));
        for (sv, net) in [(v14, 15), (v15, 14)] {
            let sdk = sdk_for(sv, Some(tok_contract(CID, true)), Some(net), true).await;
            assert!(
                matches!(buy(sdk, s.clone(), 10, 1_000).await, Err(E::ShieldedProtocolVersionMismatch { sdk_version, network_version }) if sdk_version == sv.protocol_version && network_version == net)
            );
        }
        assert!(matches!(
            buy(
                sdk_for(v14, Some(tok_contract(CID, true)), Some(15), false).await,
                s.clone(),
                10,
                1_000
            )
            .await,
            Err(E::Sdk(_))
        ));
        for ver in [None, Some(15)] {
            assert_eq!(
                token_pool_paid_signing_version(v15, ver)
                    .unwrap()
                    .protocol_version,
                15
            );
        }
        assert!(matches!(
            token_pool_paid_signing_version(v15, Some(16)),
            Err(E::ShieldedProtocolVersionMismatch {
                sdk_version: 15,
                network_version: 16
            })
        ));

        let no_pool = sdk_for(Pv::latest(), Some(tok_contract(CID, false)), None, true).await;
        assert!(
            matches!(buy(no_pool.clone(), s.clone(), 10, 1_000).await, Err(E::TokenShieldedPoolDisabled { token_id: t }) if t == tid)
        );
        let unrd = sdk_for(Pv::latest(), None, None, true).await;
        assert!(
            matches!(buy(unrd.clone(), s.clone(), 10, 1_000).await, Err(E::TokenConfigurationUnavailable { token_id: t, .. }) if t == tid)
        );
        clean(s, vec![funded.clone()]).await;

        let cid = Identifier::from(CID);
        let av = (
            token_shielded_purchase_availability(&pool, cid, 0).await,
            token_shielded_purchase_availability(&no_pool, cid, 0).await,
            token_shielded_purchase_availability(&unrd, cid, 0).await,
            token_shielded_purchase_availability(&pool, cid, 1).await,
        );
        assert_eq!(
            av,
            (
                Avail::Available,
                Avail::NoShieldedPool,
                Avail::ConfigurationUnreadable,
                Avail::ConfigurationUnreadable
            )
        );

        let a = dummy_action([1; 32]);
        let st = StateTransition::TokenPurchaseFromShieldedPool(
            TokenPurchaseFromShieldedPoolTransition::V0(
                TokenPurchaseFromShieldedPoolTransitionV0 {
                    data_contract_id: cid,
                    token_contract_position: 0,
                    token_id: tid,
                    token_count: 10,
                    total_agreed_price: 1_000,
                    token_actions: vec![a.clone(), a.clone()],
                    token_anchor: [7; 32],
                    token_proof: vec![8; 64],
                    token_binding_signature: [9; 64],
                    fee_actions: vec![a.clone(), a],
                    fee_anchor: [7; 32],
                    fee_proof: vec![8; 64],
                    fee_binding_signature: [9; 64],
                    credit_amount: 2_000,
                },
            ),
        );
        let mut entry = activity(
            [0xE1; 32],
            Dir::Out,
            ActKind::TokenPurchase,
            1_000,
            St::Pending,
        );
        (
            entry.fee,
            entry.counterparty,
            entry.note_cmxs,
            entry.spent_nullifiers,
        ) = (
            Some(1_000),
            Some(tid.to_vec()),
            vec![[0xC1; 32]],
            vec![funded.nullifier],
        );

        for (ok, out) in [
            (
                true,
                Ok(Proof::VerifiedTokenShieldedPoolBalance(tid, 5_000)),
            ),
            (false, Err(unc(TOKEN_PURCHASE_OP))),
        ] {
            let st_store = mem_store_with(sub, slice::from_ref(&funded)).await;
            let settled = run_saved_token_tx(
                &st_store,
                sub,
                entry.clone(),
                &funded,
                &st,
                TOKEN_PURCHASE_OP,
                out,
            )
            .await
            .map(|proof| {
                log_token_purchase_proof(0, tid, proof);
                ShieldedTokenPurchaseOutcome::Submitted
            });
            if ok {
                assert_eq!(settled.unwrap(), ShieldedTokenPurchaseOutcome::Submitted);
                assert!(st_store
                    .read()
                    .await
                    .get_all_notes(sub)
                    .unwrap()
                    .iter()
                    .all(|n| !n.is_spent));
            } else {
                assert!(matches!(
                    settled.unwrap_err(),
                    E::ShieldedSpendUnconfirmed { .. }
                ));
            }
            assert_eq!(
                (
                    row_status(&st_store, sub, &entry.id).await,
                    unspent_len(&st_store, sub).await,
                    redrives(&st_store, sub).await[0].activity_id
                ),
                (St::Pending, 0, entry.id)
            );
        }
    }
}
