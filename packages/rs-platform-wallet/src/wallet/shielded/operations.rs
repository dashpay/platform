//! Shielded transaction operations (6 transition types), multi-account.

use super::activity::{ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection};
use super::activity_recorder::{
    build_pending_entry, changeset_for_entry, non_zero_memo, with_status, LiveEntryParams,
};
use super::keys::{AccountViewingKeys, OrchardKeySet};
use super::note_selection::{
    ensure_allowed_denomination, ensure_positive_amount, ensure_token_purchase_count,
    ensure_token_unshield_amount, max_token_purchase_fee_notes, select_notes_for_denomination,
    select_notes_with_fee, token_pool_spend_token_actions, ShieldedFeeKind, TokenPoolSpendKind,
};
use super::store::{
    PendingRedrive, PrivateContactPayment, PrivatePaymentEntry, ShieldedNote, ShieldedStore,
    SubwalletId,
};
use super::token_pool::{self, reserve_token_notes, TokenNoteReservation, TokenPoolConnection};
use crate::broadcast_outcome::{
    broadcast_tracking_delivery, broadcast_was_refused, carries_consensus_rejection,
    BroadcastDelivery,
};
use crate::changeset::{PlatformWalletChangeSet, ShieldedChangeSet};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::wallet::identity::network::PaymentStarted;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use sha2::{Digest, Sha256};

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::transition::broadcast::{
    identity_top_up_from_shielded_pool_requirement, shield_from_identity_requirement,
    token_purchase_from_shielded_pool_requirement,
    token_shielded_transfer_with_shielded_fee_requirement,
    token_unshield_with_shielded_fee_requirement, transition_protocol_requirement,
    BroadcastStateTransition,
};
use dash_sdk::platform::transition::identity_create_from_shielded_pool::IdentityCreateFromShieldedPool;
use dash_sdk::platform::{ContextProvider, Fetch};
use dash_sdk::query_types::{IdentityBalance, IdentityNonceFetcher};
use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, OrchardAddress, PlatformAddress,
};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v1::TokenConfigurationV1Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::fee::Credits;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_nonce::{
    IDENTITY_NONCE_VALUE_FILTER, IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES,
    MAX_MISSING_IDENTITY_REVISIONS, MISSING_IDENTITY_REVISIONS_FILTER,
};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::BinaryData;
use dpp::prelude::{AddressNonce, Identifier, IdentityNonce};
use dpp::shielded::builder::{
    build_identity_create_from_shielded_pool_transition,
    build_identity_top_up_from_shielded_pool_transition,
    build_private_document_create_from_shielded_pool_transition,
    build_shield_from_identity_transition, build_shield_transition,
    build_shielded_transfer_transition, build_shielded_withdrawal_transition,
    build_token_purchase_from_shielded_pool_transition,
    build_token_shielded_transfer_with_shielded_fee_transition,
    build_token_unshield_with_shielded_fee_transition, build_unshield_transition, OrchardProver,
    ShieldedFeePayer, SpendableNote, TokenPoolSpender,
};
use dpp::shielded::{compute_minimum_shielded_fee, compute_shielded_identity_balance_write_fee};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;
use grovedb_commitment_tree::{Anchor, PaymentAddress};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, trace, warn};

/// Number of Orchard actions in a `Shield` (Type 15) bundle.
const SHIELD_NUM_ACTIONS: usize = 2;

const SHIELD_FEE_RESERVE_MULTIPLIER: u64 = 2;

/// Versioned balance the shield planner keeps unclaimed on the
/// lexicographically first (fee-paying) input.
///
/// The preflight and the execution path both derive capacity from this one
/// value, so it directly sets three host-visible numbers: the viability
/// threshold an address must exceed to serve as input 0, the account's
/// `max_shieldable_credits`, and the residue a Max shield leaves transparent
/// (`reserve − actual fee`). Deriving it from the versioned fee formula keeps
/// all three tracking fee-constant bumps instead of freezing a magic number
/// that overstates the fee and understates capacity.
pub fn shield_fee_reserve_credits(
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    let fee = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, platform_version)
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    fee.checked_mul(SHIELD_FEE_RESERVE_MULTIPLIER)
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError("shield fee reserve overflows u64".to_string())
        })
}

fn addresses_not_enough_funds(
    e: &dash_sdk::Error,
) -> Option<&dpp::consensus::state::address_funds::AddressesNotEnoughFundsError> {
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::ProtocolError;

    let consensus: &ConsensusError = match e {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(boxed)) => boxed.as_ref(),
        dash_sdk::Error::StateTransitionBroadcastError(s) => s.cause.as_ref()?,
        _ => return None,
    };
    match consensus {
        ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(err)) => Some(err),
        _ => None,
    }
}

fn address_not_enough_funds(
    e: &dash_sdk::Error,
) -> Option<&dpp::consensus::state::address_funds::AddressNotEnoughFundsError> {
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::ProtocolError;

    let consensus: &ConsensusError = match e {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(boxed)) => boxed.as_ref(),
        dash_sdk::Error::StateTransitionBroadcastError(s) => s.cause.as_ref()?,
        _ => return None,
    };
    match consensus {
        ConsensusError::StateError(StateError::AddressNotEnoughFundsError(err)) => Some(err),
        _ => None,
    }
}

/// Promote the shield pre-broadcast hard balance check into the typed capacity
/// error the FFI and Swift layers recognize.
fn map_shield_input_fetch_error(e: &dash_sdk::Error) -> PlatformWalletError {
    match address_not_enough_funds(e) {
        Some(short) => PlatformWalletError::PlatformShieldCapacityExceeded {
            available: short.balance(),
            required: short.required_balance(),
        },
        None => PlatformWalletError::ShieldedBuildError(format!("fetch input nonces: {e}")),
    }
}

fn format_addresses_with_info(
    map: &std::collections::BTreeMap<
        dpp::address_funds::PlatformAddress,
        (dpp::prelude::AddressNonce, dpp::fee::Credits),
    >,
    network: key_wallet::Network,
) -> String {
    map.iter()
        .map(|(addr, (nonce, credits))| {
            format!(
                "{}=(nonce {nonce}, {credits} credits)",
                addr.to_bech32m_string(network)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn queue_shielded_changeset(
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    cs: ShieldedChangeSet,
) {
    if cs.is_empty() {
        return;
    }
    let Some(persister) = persister else {
        return;
    };
    let full = PlatformWalletChangeSet {
        shielded: Some(cs),
        ..Default::default()
    };
    if let Err(e) = persister.store(full) {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            error = %e,
            "Failed to queue shielded changeset"
        );
    }
}

/// Write an activity entry to the in-memory store, then queue it to the
/// host persister. For callers outside this module (the Type 18
/// orchestrator in `fund_from_asset_lock.rs`). Upserts by `entry.id`.
pub(super) async fn queue_shielded_activity<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: super::activity::ShieldedActivityEntry,
) {
    if let Err(e) = store.write().await.save_activity(id, &entry) {
        warn!(
            entry_id = %hex::encode(entry.id),
            error = %e,
            "live activity entry: in-memory save_activity failed; persister still queued"
        );
    }
    queue_shielded_changeset(persister, wallet_id, changeset_for_entry(id, entry));
}

pub(super) fn shielded_actions(st: &StateTransition) -> &[dpp::shielded::SerializedAction] {
    use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
    use dpp::state_transition::shield_transition::ShieldTransition;
    use dpp::state_transition::shielded_transfer_transition::accessors::ShieldedTransferTransitionAccessorsV0;
    use dpp::state_transition::shielded_withdrawal_transition::accessors::ShieldedWithdrawalTransitionAccessorsV0;
    use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
    use dpp::state_transition::identity_top_up_from_shielded_pool_transition::accessors::IdentityTopUpFromShieldedPoolTransitionAccessorsV0;
    use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
    use dpp::state_transition::unshield_transition::accessors::UnshieldTransitionAccessorsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
    use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
    use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
    use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;

    match st {
        StateTransition::Shield(ShieldTransition::V0(v0)) => &v0.actions,
        StateTransition::ShieldedTransfer(t) => t.actions(),
        StateTransition::Unshield(t) => t.actions(),
        StateTransition::ShieldFromAssetLock(t) => t.actions(),
        StateTransition::ShieldedWithdrawal(t) => t.actions(),
        StateTransition::IdentityCreateFromShieldedPool(t) => t.actions(),
        StateTransition::ShieldFromIdentity(t) => t.actions(),
        StateTransition::IdentityTopUpFromShieldedPool(t) => t.actions(),
        StateTransition::PrivateDocumentCreateFromShieldedPool(t) => t.actions(),
        StateTransition::TokenPurchaseFromShieldedPool(t) => t.fee_actions(),
        StateTransition::TokenShieldedTransferWithShieldedFee(t) => t.fee_actions(),
        StateTransition::TokenUnshieldWithShieldedFee(t) => t.fee_actions(),
        _ => &[],
    }
}

/// Record a live activity entry built from `params` for `id`, writing it
/// to the in-memory `store` and then shipping it to the host persister.
/// Returns the recorded entry so the caller can flip its status later (the
/// status flip re-records by the same `entry.id`, an upsert).
async fn record_pending_activity<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    keys: &AccountViewingKeys,
    params: LiveEntryParams<'_>,
) -> Option<super::activity::ShieldedActivityEntry> {
    let kind = params.kind.clone();
    let Some(entry) = build_pending_entry(keys, params) else {
        warn!(
            ?kind,
            "live activity entry skipped: no wallet-visible output cmx recovered from the bundle"
        );
        return None;
    };
    info!(
        ?kind,
        entry_id = %hex::encode(entry.id),
        cmxs = entry.note_cmxs.len(),
        "live activity entry recorded (pending)"
    );
    queue_shielded_activity(store, persister, wallet_id, id, entry.clone()).await;
    Some(entry)
}

/// Re-record `entry` with a flipped status (and optional confirmed
/// height) for `id`. Upserts by `entry.id` in the in-memory store and at
/// the persister, so a `Pending` row becomes `Confirmed` / `Failed` in
/// place. No-op when `entry` is `None` (nothing was recorded for this
/// operation).
async fn record_activity_status<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: &Option<super::activity::ShieldedActivityEntry>,
    status: ShieldedActivityStatus,
    block_height: Option<u64>,
) {
    write_activity_status(
        store,
        persister,
        wallet_id,
        id,
        entry,
        status,
        block_height,
        false,
    )
    .await;
}

/// Confirm the row of a spend whose result came back as an affected-state
/// snapshot, unless it already reads `Failed`. Returns whether the row was
/// left failed.
async fn confirm_unless_proved_failed<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: &Option<super::activity::ShieldedActivityEntry>,
) -> bool {
    write_activity_status(
        store,
        persister,
        wallet_id,
        id,
        entry,
        ShieldedActivityStatus::Confirmed,
        None,
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn write_activity_status<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: &Option<super::activity::ShieldedActivityEntry>,
    status: ShieldedActivityStatus,
    block_height: Option<u64>,
    keep_failed: bool,
) -> bool {
    let Some(entry) = entry else {
        return false;
    };
    let next = {
        let mut store = store.write().await;
        // A read FAILURE is not "no row": falling back to the captured
        // entry on Err would queue exactly the stale overwrite this
        // function exists to prevent, precisely when the invariant
        // couldn't be checked. Skip the flip instead — the scan
        // confirmation path reconciles the row's status later.
        let stored = match store.get_activity_by_entry_id(id, &entry.id) {
            Ok(stored) => stored,
            Err(e) => {
                warn!(
                    entry_id = %hex::encode(entry.id),
                    error = %e,
                    "live activity status flip: get_activity_by_entry_id failed; \
                     skipping flip to avoid clobbering a richer row"
                );
                return false;
            }
        };
        let base = stored.as_ref().unwrap_or(entry);
        if base.status == ShieldedActivityStatus::Confirmed && base.block_height.is_some() {
            return false;
        }
        if keep_failed && base.status == ShieldedActivityStatus::Failed {
            return true;
        }
        let next = with_status(base, status, block_height);
        if let Err(e) = store.save_activity(id, &next) {
            warn!(
                entry_id = %hex::encode(next.id),
                error = %e,
                "live activity status flip: in-memory save_activity failed; persister still queued"
            );
        }
        next
    };
    queue_shielded_changeset(persister, wallet_id, changeset_for_entry(id, next));
    false
}

pub(super) async fn record_activity_status_by_id<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry_id: &[u8; 32],
    status: ShieldedActivityStatus,
) {
    let entry = match store.read().await.get_activity_by_entry_id(id, entry_id) {
        Ok(entry) => entry,
        Err(e) => {
            warn!(
                entry_id = %hex::encode(entry_id),
                error = %e,
                "activity status flip by id: lookup failed; skipping"
            );
            return;
        }
    };
    record_activity_status(store, persister, wallet_id, id, &entry, status, None).await;
}

fn reserve_shield_fee_on_input_0(
    mut inputs: BTreeMap<PlatformAddress, Credits>,
    fee: Credits,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let Some((&input_0_addr, _)) = inputs.iter().next() else {
        return Err(PlatformWalletError::ShieldedBuildError(
            "shield has no inputs to carry the shielded fee".to_string(),
        ));
    };
    let claim = inputs
        .get_mut(&input_0_addr)
        .expect("input_0_addr was just read from the map");
    *claim = claim.checked_add(fee).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(
            "input 0 claim + shielded fee overflows u64".to_string(),
        )
    })?;
    Ok(inputs)
}

/// The resolved Orchard output and live-activity classification for a
/// shield — see [`resolve_shield_recipient`].
#[derive(Debug)]
struct ShieldRecipient {
    address: OrchardAddress,
    counterparty: Option<Vec<u8>>,
    kind: ShieldedActivityKind,
    direction: ShieldedDirection,
}

fn resolve_shield_recipient(
    keys: &AccountViewingKeys,
    recipient: Option<&PaymentAddress>,
) -> Result<ShieldRecipient, PlatformWalletError> {
    match recipient {
        Some(payment_address) => {
            if keys
                .incoming_viewing_key
                .diversifier_index(payment_address)
                .is_some()
            {
                return Err(PlatformWalletError::ShieldedBuildError(
                    "recipient belongs to this shielded account; use the self-shield \
                     entry point (no recipient) instead"
                        .to_string(),
                ));
            }
            Ok(ShieldRecipient {
                address: payment_address_to_orchard(payment_address)?,
                counterparty: Some(payment_address.to_raw_address_bytes().to_vec()),
                kind: ShieldedActivityKind::Sent,
                direction: ShieldedDirection::Out,
            })
        }
        None => Ok(ShieldRecipient {
            address: default_orchard_address(keys)?,
            counterparty: None,
            kind: ShieldedActivityKind::Shield,
            direction: ShieldedDirection::In,
        }),
    }
}

/// Shield credits from transparent platform addresses into the
/// shielded pool, with the resulting note assigned to `account`'s
/// default Orchard payment address derived from `keys`.
///
/// Self-shield front for [`shield_to`], preserving the pre-recipient
/// signature for existing callers.
#[allow(clippy::too_many_arguments)]
pub async fn shield<S: ShieldedStore, Sig: Signer<PlatformAddress>, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &AccountViewingKeys,
    account: u32,
    inputs: BTreeMap<PlatformAddress, Credits>,
    amount: u64,
    signer: &Sig,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    shield_to(
        sdk, store, persister, wallet_id, keys, account, None, inputs, amount,
        [0u8; 36], // empty memo
        signer, prover,
    )
    .await
}

/// Shield credits from transparent platform addresses into the
/// shielded pool. `recipient` selects the note's Orchard payment
/// address: `None` assigns it to `account`'s default address derived
/// from `keys` (the internal shield-to-self); `Some` pays a
/// third-party address — the note funds THAT wallet's pool and never
/// becomes spendable here (a `Some` address this account's own IVK
/// recognizes is rejected — see [`resolve_shield_recipient`]). Either
/// way the output is encrypted under our own OVK, so the scan recovers
/// the send from chain data and the live and scan-derived activity ids
/// line up.
#[allow(clippy::too_many_arguments)]
pub async fn shield_to<S: ShieldedStore, Sig: Signer<PlatformAddress>, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &AccountViewingKeys,
    account: u32,
    recipient: Option<&PaymentAddress>,
    inputs: BTreeMap<PlatformAddress, Credits>,
    amount: u64,
    memo: [u8; 36],
    signer: &Sig,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    let ShieldRecipient {
        address: recipient_addr,
        counterparty: external_counterparty,
        kind,
        direction,
    } = resolve_shield_recipient(keys, recipient)?;
    let id = SubwalletId::new(wallet_id, account);

    let fee = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, sdk.version())
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    let inputs = reserve_shield_fee_on_input_0(inputs, fee)?;

    use dash_sdk::platform::transition::fetch_inputs_with_nonce;

    let fetched = fetch_inputs_with_nonce(sdk, &inputs)
        .await
        .map_err(|error| map_shield_input_fetch_error(&error))?;

    let mut inputs_with_nonce: BTreeMap<PlatformAddress, (u32, Credits)> = BTreeMap::new();
    for (addr, (nonce, credits)) in fetched {
        let next_nonce = nonce.checked_add(1).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!(
                "input address nonce exhausted on platform: {addr:?}"
            ))
        })?;
        inputs_with_nonce.insert(addr, (next_nonce, credits));
    }

    let fee_strategy: AddressFundsFeeStrategy =
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

    info!(
        account,
        credits = amount,
        external = external_counterparty.is_some(),
        "Shield: building proof"
    );

    let claimed_inputs = inputs_with_nonce.clone();

    let state_transition = build_shield_transition(
        &recipient_addr,
        amount,
        inputs_with_nonce,
        fee_strategy,
        signer,
        0, // user_fee_increase
        prover,
        memo,
        Some(keys.outgoing_viewing_key.clone()),
        sdk.version(),
    )
    .await
    .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

    trace!("Shield credits: state transition built, broadcasting...");
    let network = sdk.network;

    let pending_entry = record_pending_activity(
        store,
        persister,
        wallet_id,
        id,
        keys,
        LiveEntryParams {
            kind,
            direction,
            amount,
            fee: Some(fee),
            counterparty: external_counterparty,
            memo: non_zero_memo(&memo),
            actions: shielded_actions(&state_transition),
            spent_notes: &[],
        },
    )
    .await;

    let describe = |e: &dash_sdk::Error| -> String {
        let Some(rich) = addresses_not_enough_funds(e) else {
            return e.to_string();
        };
        let claimed = claimed_inputs
            .iter()
            .map(|(addr, (nonce, credits))| {
                format!(
                    "{}=(nonce {nonce}, {credits} credits)",
                    addr.to_bech32m_string(network)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "addresses not enough funds: required {} credits; \
             claimed inputs [{}]; platform sees [{}]",
            rich.required_balance(),
            claimed,
            format_addresses_with_info(rich.addresses_with_info(), network),
        )
    };

    broadcast_shield(
        sdk,
        store,
        persister,
        wallet_id,
        id,
        &pending_entry,
        &state_transition,
        describe,
    )
    .await?;
    info!(
        account,
        credits = amount,
        "Shield admitted with its input addresses proved spent; the activity row awaits \
         on-chain confirmation by the shielded scan"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn broadcast_shield<S, D>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    state_transition: &StateTransition,
    describe: D,
) -> Result<(), PlatformWalletError>
where
    S: ShieldedStore,
    D: Fn(&dash_sdk::Error) -> String,
{
    let delivery = broadcast_tracking_delivery(sdk, state_transition).await;
    let no_inputs = BTreeMap::new();
    settle_shield(
        store,
        persister,
        wallet_id,
        id,
        pending_entry,
        state_transition.inputs().unwrap_or(&no_inputs),
        delivery,
        describe,
        || state_transition.wait_for_affected_state::<StateTransitionProofResult>(sdk, None),
    )
    .await
}

/// What a signed shield's broadcast (`delivery`) and result wait (`wait`, run
/// only when a dispatch may have reached a node) came to, recording it on the
/// shield's activity row (`pending_entry`). `signed_inputs` are the shield's
/// input addresses with the nonces it signed, and `describe` renders an
/// endpoint's answer for the reason an unconfirmed shield reports.
#[allow(clippy::too_many_arguments)]
async fn settle_shield<S, D, W, Fut>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    signed_inputs: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    delivery: BroadcastDelivery,
    describe: D,
    wait: W,
) -> Result<(), PlatformWalletError>
where
    S: ShieldedStore,
    D: Fn(&dash_sdk::Error) -> String,
    W: FnOnce() -> Fut,
    Fut: Future<Output = Result<StateTransitionProofResult, dash_sdk::Error>>,
{
    let broadcast_answer = match delivery {
        BroadcastDelivery::Admitted => None,
        BroadcastDelivery::NeverDelivered(e) => {
            record_activity_status(
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                ShieldedActivityStatus::Failed,
                None,
            )
            .await;
            return Err(definite_broadcast_failure(&e));
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            warn!(
                account = id.account_index,
                error = %e,
                "Shield broadcast may have been delivered; falling through to the result wait"
            );
            Some(describe(&e))
        }
    };

    let unproved = match wait().await {
        Ok(snapshot) => match shield_inputs_read_spent(signed_inputs, &snapshot) {
            Ok(()) => return Ok(()),
            Err(unproved) => {
                warn!(
                    account = id.account_index,
                    reason = %unproved,
                    "Shield result does not read its inputs spent; leaving the activity row pending"
                );
                unproved
            }
        },
        Err(wait_err) => {
            warn!(
                account = id.account_index,
                error = %wait_err,
                rejected = carries_consensus_rejection(&wait_err),
                "Shield broadcast but its result is unconfirmed; leaving the activity row pending"
            );
            describe(&wait_err)
        }
    };
    Err(PlatformWalletError::ShieldedSpendUnconfirmed {
        operation: "shield",
        reason: match broadcast_answer {
            Some(answer) => format!("{unproved}; its broadcast answered: {answer}"),
            None => unproved,
        },
    })
}

fn shield_inputs_read_spent(
    signed_inputs: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    snapshot: &StateTransitionProofResult,
) -> Result<(), String> {
    let StateTransitionProofResult::VerifiedAddressInfos(proved) = snapshot else {
        return Err(format!(
            "a proof of its input addresses was expected, received {snapshot}"
        ));
    };
    if signed_inputs.is_empty() {
        return Err("it names no input address".to_string());
    }
    for (address, (signed, _)) in signed_inputs {
        match proved.get(address) {
            Some(Some((proved, _))) if proved >= signed => {}
            Some(Some((proved, _))) => {
                return Err(format!(
                    "its result proves an input address at nonce {proved}, below the nonce \
                     {signed} it signed"
                ));
            }
            Some(None) | None => {
                return Err("its result proves no state for an input address".to_string());
            }
        }
    }
    Ok(())
}

/// Return whether this wallet already has an exact ShieldFromIdentity
/// transition whose outcome is unresolved. These records are persisted by
/// the file-backed store before broadcast, so a process restart cannot turn
/// an ambiguous debit into a fresh transition with the next identity nonce.
fn has_unresolved_identity_shield<S: ShieldedStore>(
    store: &S,
    wallet_id: WalletId,
    identity_id: [u8; 32],
) -> Result<bool, S::Error> {
    use dpp::serialization::PlatformDeserializableTrusted;
    use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;

    for (_, redrive) in store.pending_redrives_for_wallet(wallet_id)? {
        if redrive.identity_user_abandoned && redrive.nullifiers.is_empty() {
            continue;
        }
        match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
            Ok(StateTransition::ShieldFromIdentity(transition))
                if transition.identity_id().to_buffer() == identity_id =>
            {
                return Ok(true);
            }
            Err(_) if redrive.nullifiers.is_empty() => return Ok(true),
            Ok(StateTransition::ShieldFromIdentity(_)) => {}
            Ok(_) if redrive.nullifiers.is_empty() => return Ok(true),
            _ => {}
        }
    }
    Ok(false)
}

async fn arm_identity_shield_redrive<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    state_transition: &StateTransition,
) -> Result<[u8; 32], PlatformWalletError> {
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;

    let entry = pending_entry.as_ref().ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(
            "ShieldFromIdentity produced no wallet-visible activity entry".to_string(),
        )
    })?;
    let StateTransition::ShieldFromIdentity(transition) = state_transition else {
        return Err(PlatformWalletError::ShieldedBuildError(
            "expected a ShieldFromIdentity transition".to_string(),
        ));
    };
    let st_bytes = state_transition.serialize_to_bytes().map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!(
            "serialize ShieldFromIdentity retry guard: {e}"
        ))
    })?;
    store
        .write()
        .await
        .arm_redrive(
            id,
            PendingRedrive {
                activity_id: entry.id,
                anchor: transition.anchor(),
                nullifiers: vec![],
                st_bytes,
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                anchor_height: None,
            },
        )
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    Ok(entry.id)
}

/// Shield credits from a Platform identity's balance straight into the shielded
/// pool, with the resulting note assigned to `account`'s default Orchard address
/// (`recipient` `None`) or to a third-party Orchard address.
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn shield_from_identity_to<
    S: ShieldedStore,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &AccountViewingKeys,
    account: u32,
    recipient: Option<&PaymentAddress>,
    identity: &Identity,
    amount: u64,
    memo: [u8; 36],
    signer: &Sig,
    prover: &P,
) -> Result<(Credits, ResponseMetadata), PlatformWalletError> {
    let ShieldRecipient {
        address: recipient_addr,
        counterparty: external_counterparty,
        kind,
        direction,
    } = resolve_shield_recipient(keys, recipient)?;
    let id = SubwalletId::new(wallet_id, account);
    let identity_id = identity.id();

    let has_unresolved = {
        let store = store.read().await;
        has_unresolved_identity_shield(&*store, wallet_id, identity_id.to_buffer()).map_err(
            |e| {
                PlatformWalletError::ShieldedStoreError(format!(
                    "could not inspect unresolved identity debits: {e}"
                ))
            },
        )?
    };
    if has_unresolved {
        return Err(PlatformWalletError::ShieldedIdentityDebitPending {
            identity_id: identity_id.to_buffer(),
        });
    }

    sdk.ensure_protocol_requirement(shield_from_identity_requirement())
        .await?;

    let kind = match kind {
        ShieldedActivityKind::Shield => ShieldedActivityKind::ShieldFromIdentity {
            identity_id: identity_id.to_buffer(),
        },
        other => other,
    };

    let fee = compute_shielded_identity_balance_write_fee(2, sdk.version()).map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("compute identity shield fee: {e}"))
    })?;
    let required = amount.saturating_add(fee);
    let available = IdentityBalance::fetch(sdk, identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(identity_id))?;
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required,
            available,
        });
    }

    let nonce = sdk
        .get_identity_nonce(identity_id, true, None)
        .await
        .map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!("fetch identity nonce: {e}"))
        })?;

    info!(
        account,
        credits = amount,
        identity = %identity_id,
        external = external_counterparty.is_some(),
        "ShieldFromIdentity: building proof"
    );

    let state_transition = build_shield_from_identity_transition(
        identity,
        &recipient_addr,
        amount,
        nonce,
        signer,
        None,
        0, // user_fee_increase
        prover,
        memo,
        Some(keys.outgoing_viewing_key.clone()),
        sdk.version(),
    )
    .await
    .map_err(map_shield_from_identity_build_error)?;

    trace!("ShieldFromIdentity: state transition built, broadcasting...");

    let pending_entry = record_pending_activity(
        store,
        persister,
        wallet_id,
        id,
        keys,
        LiveEntryParams {
            kind,
            direction,
            amount,
            fee: None,
            counterparty: external_counterparty,
            memo: non_zero_memo(&memo),
            actions: shielded_actions(&state_transition),
            spent_notes: &[],
        },
    )
    .await;

    let activity_id =
        arm_identity_shield_redrive(store, id, &pending_entry, &state_transition).await?;

    match state_transition.broadcast(sdk, None).await {
        Ok(()) => {}
        Err(e) if broadcast_was_refused(&e) => {
            return Err(settle_identity_shield_failure(
                sdk,
                store,
                id,
                activity_id,
                identity_id,
                nonce,
                e,
            )
            .await);
        }
        Err(e) => {
            warn!(
                account,
                error = %e,
                "ShieldFromIdentity broadcast returned no verdict; the transition may have \
                 been admitted; falling through to the result wait"
            );
        }
    }

    let proof_outcome: Result<(Credits, ResponseMetadata), String> = match state_transition
        .wait_for_affected_state_with_metadata::<StateTransitionProofResult>(sdk, None)
        .await
    {
        Ok((StateTransitionProofResult::VerifiedPartialIdentity(partial), metadata))
            if partial.id == identity_id =>
        {
            partial
                .balance
                .ok_or_else(|| "the identity proof did not include the updated balance".to_string())
                .map(|balance| (balance, metadata))
        }
        Ok((StateTransitionProofResult::VerifiedPartialIdentity(partial), _)) => Err(format!(
            "the proof returned identity {} but {} initiated the shield",
            partial.id, identity_id
        )),
        Ok(other) => Err(format!(
            "an identity balance proof was expected, received {other:?}"
        )),
        Err(wait_err) => {
            if carries_consensus_rejection(&wait_err) {
                return Err(settle_identity_shield_failure(
                    sdk,
                    store,
                    id,
                    activity_id,
                    identity_id,
                    nonce,
                    wait_err,
                )
                .await);
            }
            Err(wait_err.to_string())
        }
    };
    let new_balance = match proof_outcome {
        Ok(balance) => balance,
        Err(reason) => {
            warn!(
                account,
                %reason,
                "ShieldFromIdentity broadcast accepted but result confirmation failed; \
                 leaving the activity row pending"
            );
            return Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "shield from identity",
                reason,
            });
        }
    };

    info!(
        account,
        credits = amount,
        identity = %identity_id,
        "ShieldFromIdentity admitted with a proven post-debit balance; the activity row \
         awaits on-chain confirmation by the shielded scan"
    );
    Ok(new_balance)
}

pub(crate) fn identity_nonce_proves_unused(stored: IdentityNonce, used: IdentityNonce) -> bool {
    let tip = stored & IDENTITY_NONCE_VALUE_FILTER;
    if used > tip {
        return true;
    }
    if used == tip {
        return false;
    }
    let position = tip - used;
    if position > MAX_MISSING_IDENTITY_REVISIONS {
        return false;
    }
    let missing = stored & MISSING_IDENTITY_REVISIONS_FILTER;
    missing & (1u64 << (position - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES)) != 0
}

/// Park exact-byte retries once a proof makes the nonce unavailable. Both
/// outcomes retain the payment guard: unused may execute later, while finalized
/// may already have executed. Never resurrect a guard the scan already cleared.
fn reconcile_identity_shield_nonce<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    activity_id: [u8; 32],
    stored_nonce: Option<IdentityNonce>,
    nonce: IdentityNonce,
) -> Result<bool, S::Error> {
    if stored_nonce
        .map(|stored| identity_nonce_proves_unused(stored, nonce))
        .unwrap_or(true)
    {
        return Ok(false);
    }
    if let Some(mut redrive) = store
        .pending_redrives(id)?
        .into_iter()
        .find(|redrive| redrive.activity_id == activity_id)
    {
        if !redrive.identity_nonce_finalized && !redrive.identity_user_abandoned {
            redrive.identity_nonce_finalized = true;
            store.arm_redrive(id, redrive)?;
        }
    }
    Ok(true)
}

/// A relay verdict, including an apparent consensus rejection, cannot prove
/// non-execution. A valid nonce proof may stop futile rebroadcasting but can
/// never turn that verdict into permission for a fresh-nonce replacement.
async fn settle_identity_shield_failure<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: [u8; 32],
    identity_id: Identifier,
    nonce: IdentityNonce,
    verdict: dash_sdk::Error,
) -> PlatformWalletError {
    let reason = match IdentityNonceFetcher::fetch(sdk, identity_id).await {
        Ok(fetched) => {
            let mut store = store.write().await;
            match reconcile_identity_shield_nonce(
                &mut *store,
                id,
                activity_id,
                fetched.map(|fetcher| fetcher.0),
                nonce,
            ) {
                Ok(true) => {
                    "the nonce can no longer execute; awaiting output confirmation".to_string()
                }
                Ok(false) => {
                    "the nonce is unused now, but the signed debit may still execute later"
                        .to_string()
                }
                Err(e) => format!("could not persist nonce reconciliation: {e}"),
            }
        }
        Err(e) => format!("the identity nonce could not be verified: {e}"),
    };
    PlatformWalletError::ShieldedSpendUnconfirmed {
        operation: "shield from identity",
        reason: format!("{verdict}; {reason}; the original payment remains pending"),
    }
}

#[cfg(test)]
mod identity_nonce_proves_unused_tests {
    use super::*;

    fn missing_bit(position: u64) -> u64 {
        1u64 << (position - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES)
    }

    #[test]
    fn tip_comparisons() {
        assert!(identity_nonce_proves_unused(0, 1));
        assert!(identity_nonce_proves_unused(5, 6));
        assert!(!identity_nonce_proves_unused(5, 5));
    }

    #[test]
    fn window_below_tip_reads_the_missing_mask() {
        let tip = 10u64;
        assert!(!identity_nonce_proves_unused(tip, 8));
        assert!(identity_nonce_proves_unused(tip | missing_bit(2), 8));
        assert!(!identity_nonce_proves_unused(tip | missing_bit(3), 8));
    }

    #[test]
    fn older_than_window_is_possibly_used() {
        let tip = 100u64;
        assert!(!identity_nonce_proves_unused(
            tip,
            tip - MAX_MISSING_IDENTITY_REVISIONS - 1
        ));
        assert!(identity_nonce_proves_unused(
            tip | missing_bit(MAX_MISSING_IDENTITY_REVISIONS),
            tip - MAX_MISSING_IDENTITY_REVISIONS
        ));
    }
}

fn map_shield_from_identity_build_error(error: ProtocolError) -> PlatformWalletError {
    preserve_signer_key_unavailable_or(dash_sdk::Error::Protocol(error), |e| match e {
        dash_sdk::Error::Protocol(protocol_error) => {
            PlatformWalletError::ShieldedBuildError(protocol_error.to_string())
        }
        other => PlatformWalletError::ShieldedBuildError(other.to_string()),
    })
}

#[cfg(test)]
mod shield_from_identity_build_error_tests {
    use super::*;
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;

    #[test]
    fn preserves_signer_key_unavailable_completion() {
        let error = ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}transfer key not in keychain"
        ));
        let mapped = map_shield_from_identity_build_error(error);
        std::assert_matches!(
                &mapped,
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(s)))
                    if s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX),
            "expected the signer completion preserved under Sdk, got {mapped:?}");
    }

    #[test]
    fn stringifies_other_builder_failures() {
        let mapped = map_shield_from_identity_build_error(ProtocolError::Generic(
            "amount must be > 0".to_string(),
        ));
        std::assert_matches!(
                &mapped,
                PlatformWalletError::ShieldedBuildError(s) if s == "Generic Error: amount must be > 0",
            "got {mapped:?}");

        let mid_string = map_shield_from_identity_build_error(ProtocolError::Generic(format!(
            "signer failed: {SIGNER_KEY_UNAVAILABLE_PREFIX}not at position 0"
        )));
        std::assert_matches!(
            mid_string,
            PlatformWalletError::ShieldedBuildError(_),
            "a mid-string marker must not be promoted, got {mid_string:?}"
        );
    }
}

/// Top up an existing Platform identity's balance from `account`'s shielded
/// notes. Mirrors [`unshield`]: notes are reserved for `amount + fee` under
/// [`ShieldedFeeKind::IdentityTopUp`], the spend bundle binds the identity and
/// gross amount into its sighash, and the broadcast is redrive-safe. The
/// identity receives `amount` (the fee is carved from the value balance).
/// Waits for proven execution before marking notes spent.
///
/// Returns the identity's proof-attested post-top-up balance when the result
/// proof carried this identity (`None` only if the proven result had an
/// unexpected shape, which is logged). The caller persists it for a managed
/// identity (`PlatformWallet::shielded_identity_top_up_from_pool`).
#[allow(clippy::too_many_arguments)]
pub async fn identity_top_up_from_pool<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    identity_id: Identifier,
    amount: u64,
    prover: &P,
) -> Result<Option<Credits>, PlatformWalletError> {
    identity_top_up_from_pool_with_metadata(
        sdk,
        store,
        persister,
        wallet_id,
        keys,
        account,
        identity_id,
        amount,
        prover,
    )
    .await
    .map(|(result, _)| result)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn identity_top_up_from_pool_with_metadata<
    S: ShieldedStore,
    P: OrchardProver,
>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    identity_id: Identifier,
    amount: u64,
    prover: &P,
) -> Result<(Option<Credits>, ResponseMetadata), PlatformWalletError> {
    ensure_positive_amount(amount)?;
    sdk.ensure_protocol_requirement(identity_top_up_from_shielded_pool_requirement())
        .await?;
    let (proof, metadata) = execute_payout(
        sdk,
        store,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::IdentityTopUp(identity_id),
        prover,
        || async { Ok(()) },
    )
    .await?;
    let balance = match proof {
        StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(proven, _)
            if proven.id() == identity_id =>
        {
            Some(proven.balance())
        }
        other => {
            warn!(account, identity = %identity_id, result = ?other,
                "IdentityTopUpFromShieldedPool proof did not carry the credited identity; managed balance left for the next identity refresh");
            None
        }
    };
    Ok((balance, metadata))
}

const TOKEN_PURCHASE_OPERATION: &str = "token purchase from shielded pool";

/// How a token purchase from the shielded pool ([`token_purchase_from_pool`]) ended when it
/// returned no error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTokenPurchaseOutcome {
    /// Platform accepted the purchase and answered with a proof of the token pool's balance.
    /// That proof binds neither the notes the purchase spent nor the tokens it minted, so it
    /// does not show that this purchase executed. The purchase is kept exactly as a spend whose
    /// result could not be read is: its notes stay reserved, its recovery record stays saved and
    /// its activity row stays pending. Once the purchase lands, a shielded sync confirms the row
    /// when it finds the change note of the purchase's fee bundle, and marks the notes spent
    /// (dropping the record) when it finds their nullifiers; until then the row stays pending.
    /// A purchase another device on the same seed displaced, by spending one of its notes
    /// first, also stays pending: a known limitation of every pending spend kind, tracked
    /// separately.
    Submitted,
}

/// Whether a token's direct purchase can be paid from the shielded pool, as the token's
/// verified configuration says ([`token_shielded_purchase_availability`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTokenPurchaseAvailability {
    /// The token has a shielded pool to mint the bought tokens into.
    Available,
    /// The token's configuration has no shielded pool, which is fixed at creation.
    NoShieldedPool,
    /// The token's configuration could not be read (its contract did not fetch or verify, is
    /// not on Platform, or has no token at the position); a later read may succeed.
    ConfigurationUnreadable,
}

/// Whether the token at `token_contract_position` of `data_contract_id` can be bought with
/// [`token_purchase_from_pool`]: the same verified read of its configuration that purchase
/// refuses on, for a form that offers the shielded payment only when it can go through.
pub async fn token_shielded_purchase_availability(
    sdk: &Arc<dash_sdk::Sdk>,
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

pub(super) async fn ensure_token_has_shielded_pool(
    sdk: &Arc<dash_sdk::Sdk>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> Result<(), PlatformWalletError> {
    let token_id = Identifier::from(calculate_token_id(
        &data_contract_id.to_buffer(),
        token_contract_position,
    ));
    let unavailable =
        |reason: String| PlatformWalletError::TokenConfigurationUnavailable { token_id, reason };
    let contract = DataContract::fetch(sdk, data_contract_id)
        .await
        .map_err(|e| unavailable(format!("fetching contract {data_contract_id} failed: {e}")))?
        .ok_or_else(|| unavailable(format!("contract {data_contract_id} is not on Platform")))?;
    let has_shielded_pool = contract
        .tokens()
        .get(&token_contract_position)
        .map(|configuration| configuration.has_shielded_pool())
        .ok_or_else(|| {
            unavailable(format!(
                "contract {data_contract_id} has no token at position {token_contract_position}"
            ))
        })?;
    if let Some(provider) = sdk.context_provider() {
        provider.register_data_contract(Arc::new(contract));
    }
    if !has_shielded_pool {
        return Err(PlatformWalletError::TokenShieldedPoolDisabled { token_id });
    }
    Ok(())
}

pub(super) fn token_bundle_binds_fee_bundle(platform_version: &PlatformVersion) -> bool {
    platform_version
        .dpp
        .methods
        .token_pool_paid_fee_binding
        .is_some()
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

/// Buy `token_count` tokens of the token at `token_contract_position` of
/// `data_contract_id` at its direct purchase price
/// (`TokenPurchaseFromShieldedPool`, type 28), paying `total_agreed_price`
/// plus the fee from `account`'s notes, the change going back to the account.
/// No identity is involved. `total_agreed_price` is the price the buyer agreed
/// to: Drive refuses the purchase unless it covers the token's configured
/// price for `token_count`. A zero price is allowed.
///
/// Before any note is reserved it refuses: a token count basic structure
/// refuses; a network or SDK that does not serve type 28 (protocol version
/// 14); a token without a shielded pool, or whose configuration cannot be
/// read ([`ensure_token_has_shielded_pool`]); an SDK whose version is not the
/// network's ([`token_pool_paid_signing_version`]); a purchase needing more
/// notes than one transition can spend ([`max_token_purchase_fee_notes`]).
/// Every network read it makes (the activation check, the contract, the
/// recorded anchor set) comes before the version check, as each verified
/// answer can raise the network version the SDK knows: from the check on, only
/// local work remains before the transition is built and signed at the
/// version it chose.
///
/// Waits for the token pool's state at the proof's block: type 28 proves the
/// affected state only, so the strict wait would reject every success. That
/// state binds nothing of this purchase, so an accepted purchase stays pending
/// until a shielded sync confirms it once it lands
/// ([`ShieldedTokenPurchaseOutcome::Submitted`]).
#[allow(clippy::too_many_arguments)]
pub async fn token_purchase_from_pool<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    sdk.ensure_protocol_requirement(token_purchase_from_shielded_pool_requirement())
        .await?;
    ensure_token_has_shielded_pool(sdk, data_contract_id, token_contract_position).await?;
    let (recorded_anchors, anchors_height) = fetch_recorded_anchor_set(sdk).await?;
    let platform_version = token_pool_paid_signing_version(
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )?;
    let max_notes = max_token_purchase_fee_notes(platform_version)
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

    let views = keys.viewing_keys();
    let own_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let token_id = Identifier::from(calculate_token_id(
        &data_contract_id.to_buffer(),
        token_contract_position,
    ));

    let (selected_notes, _total_input, exact_fee, mut reservation) =
        reserve_notes_covering_at_most(
            store,
            id,
            total_agreed_price,
            2,
            ShieldedFeeKind::TokenPurchase,
            max_notes,
            platform_version,
        )
        .await?;

    info!(account, token = %token_id, "TokenPurchaseFromShieldedPool: notes reserved, building");

    let mut pending_entry = None;
    let result = async {
        let (spends, anchor) =
            select_recorded_spends(&*store.read().await, &selected_notes, &recorded_anchors)?;
        let anchor_height = anchors_height;
        let anchor_bytes = anchor.to_bytes();

        let (state_transition, fee_used) = build_token_purchase_from_shielded_pool_transition(
            token_id,
            data_contract_id,
            token_contract_position,
            &own_addr,
            &keys.full_viewing_key,
            token_count,
            total_agreed_price,
            [0u8; 36],
            ShieldedFeePayer {
                spends,
                change_address: &own_addr,
                fvk: &keys.full_viewing_key,
                ask: &keys.spend_auth_key,
                anchor,
            },
            prover,
            platform_version,
        )
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        debug_assert_eq!(
            fee_used, exact_fee,
            "builder fee must match the reserved token purchase fee"
        );

        pending_entry = record_pending_token_purchase(
            store,
            persister,
            wallet_id,
            id,
            &views,
            token_id,
            total_agreed_price,
            fee_used,
            &state_transition,
            &selected_notes,
        )
        .await;

        trace!("TokenPurchaseFromShieldedPool: state transition built, saving and broadcasting...");
        save_spend_then_broadcast(
            store,
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            TOKEN_PURCHASE_OPERATION,
            || {
                broadcast_shielded_spend_classified(
                    sdk,
                    &state_transition,
                    TOKEN_PURCHASE_OPERATION,
                    SpendResultWait::AffectedState,
                )
            },
        )
        .await
    }
    .await;

    settle_token_purchase(
        store,
        persister,
        wallet_id,
        id,
        token_id,
        &pending_entry,
        reservation,
        result.map(|(proof, _metadata)| proof),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn record_pending_token_purchase<S: ShieldedStore>(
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
) -> Option<super::activity::ShieldedActivityEntry> {
    record_pending_activity(
        store,
        persister,
        wallet_id,
        id,
        views,
        LiveEntryParams {
            kind: ShieldedActivityKind::TokenPurchase,
            direction: ShieldedDirection::Out,
            amount: total_agreed_price,
            fee: Some(fee),
            counterparty: Some(token_id.to_vec()),
            memo: None,
            actions: shielded_actions(state_transition),
            spent_notes,
        },
    )
    .await
}

/// Settle a token purchase from the shielded pool once its save, broadcast
/// and result wait returned `result`.
#[allow(clippy::too_many_arguments)]
async fn settle_token_purchase<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    token_id: Identifier,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    reservation: NoteReservation<S>,
    result: Result<StateTransitionProofResult, SpendFailure>,
) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
    match result {
        Ok(proof) => {
            match proof {
                StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(proven, _)
                    if proven == token_id =>
                {
                    info!(
                        account = id.account_index,
                        token = %token_id,
                        "TokenPurchaseFromShieldedPool accepted; pending until a shielded sync \
                         confirms it"
                    );
                }
                other => {
                    warn!(
                        account = id.account_index,
                        token = %token_id,
                        result = ?other,
                        "TokenPurchaseFromShieldedPool accepted with an unexpected result; \
                         pending until a shielded sync confirms it"
                    );
                }
            }
            Ok(ShieldedTokenPurchaseOutcome::Submitted)
        }
        Err(failure) => Err(settle_failed_spend(
            store,
            persister,
            wallet_id,
            id,
            pending_entry,
            reservation,
            TOKEN_PURCHASE_OPERATION,
            failure,
        )
        .await),
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
async fn purchase_token_with_outcome<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
    pending_entry: super::activity::ShieldedActivityEntry,
    state_transition: StateTransition,
    token_id: Identifier,
    outcome: Result<StateTransitionProofResult, SpendFailure>,
) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
    let mut reservation = {
        let mut locked = store.write().await;
        locked
            .save_activity(id, &pending_entry)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        mark_notes_pending(&mut *locked, store, id, notes)?
    };
    let pending_entry = Some(pending_entry);
    let result = save_spend_then_broadcast(
        store,
        id,
        &pending_entry,
        [7; 32],
        0,
        notes,
        &mut reservation,
        &state_transition,
        TOKEN_PURCHASE_OPERATION,
        move || std::future::ready(outcome),
    )
    .await;
    settle_token_purchase(
        store,
        None,
        wallet_id,
        id,
        token_id,
        &pending_entry,
        reservation,
        result,
    )
    .await
}

/// Where a token pool spend paid from the credit pool sends its tokens.
#[derive(Debug, Clone, Copy)]
enum TokenPoolSpendTarget<'a> {
    /// To an Orchard address in the same pool (type 26).
    ShieldedTransfer { recipient: &'a OrchardAddress },
    /// Out of the pool into an identity's token balance (type 27).
    Unshield { recipient_id: Identifier },
}

impl TokenPoolSpendTarget<'_> {
    fn kind(&self) -> TokenPoolSpendKind {
        match self {
            Self::ShieldedTransfer { .. } => TokenPoolSpendKind::ShieldedTransfer,
            Self::Unshield { .. } => TokenPoolSpendKind::Unshield,
        }
    }

    fn operation(&self) -> &'static str {
        match self {
            Self::ShieldedTransfer { .. } => "token shielded transfer",
            Self::Unshield { .. } => "token unshield",
        }
    }

    fn requirement(&self) -> dash_sdk::platform::ProtocolRequirement {
        match self {
            Self::ShieldedTransfer { .. } => {
                token_shielded_transfer_with_shielded_fee_requirement()
            }
            Self::Unshield { .. } => token_unshield_with_shielded_fee_requirement(),
        }
    }

    fn activity_kind(&self) -> ShieldedActivityKind {
        match self {
            Self::ShieldedTransfer { .. } => ShieldedActivityKind::TokenShieldedTransfer,
            Self::Unshield { recipient_id } => ShieldedActivityKind::TokenUnshield {
                identity_id: Some(recipient_id.to_buffer()),
            },
        }
    }
}

/// How a token pool spend paid from the credit pool (a shielded token transfer,
/// [`token_shielded_transfer`], or a token unshield, [`token_unshield`]) ended
/// when it returned no error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTokenSpendOutcome {
    /// Platform accepted the spend. Its proof does not show that this spend
    /// executed: a transfer's proof shows its token notes spent, which another
    /// spend of the same notes would show too, and an unshield's shows the
    /// recipient's token balance at the proof's block, which binds nothing of
    /// the unshield. So it is kept as a spend whose
    /// result could not be read: its token notes and fee notes stay reserved,
    /// its recovery record stays saved and its activity row stays pending.
    /// Once it lands, the token pool scan marks the token notes spent and
    /// finds the change, and the credit pool scan confirms the row from the fee
    /// bundle's change note and marks the fee notes spent.
    Submitted,
}

/// What a token pool spend would take from an account, from its local state
/// alone ([`token_pool_spend_preview`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedTokenSpendPreview {
    /// The token notes it would spend.
    pub token_notes: usize,
    /// The credit pool notes that would pay its fee.
    pub fee_notes: usize,
    /// Its fee, in credits, paid from the credit pool.
    pub fee: Credits,
}

/// What a token pool spend of `kind` moving `amount` of `token_id` would take
/// from `id`'s notes, chosen as the spend chooses them, at
/// `platform_version`: for a form to show the fee before sending. Reads the
/// store only, reserves nothing, and refuses as the spend would refuse on
/// these notes: a zero amount, an unshield above the most one transition
/// moves (`MAX_DISTRIBUTION_PARAM`), too few tokens
/// ([`PlatformWalletError::TokenShieldedInsufficientBalance`]), too few
/// credits for the fee ([`PlatformWalletError::ShieldedInsufficientBalance`]),
/// or more notes than fit ([`PlatformWalletError::ShieldedTooManyNotes`]).
/// The spend itself may still be refused for what this does not read: the
/// network, the token's configuration, the anchors.
pub async fn token_pool_spend_preview<S>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    token_id: Identifier,
    kind: TokenPoolSpendKind,
    amount: TokenAmount,
    platform_version: &PlatformVersion,
) -> Result<ShieldedTokenSpendPreview, PlatformWalletError>
where
    S: ShieldedStore + TokenPoolConnection,
{
    ensure_positive_amount(amount)?;
    if kind == TokenPoolSpendKind::Unshield {
        ensure_token_unshield_amount(amount)?;
    }
    let build = |e: ProtocolError| PlatformWalletError::ShieldedBuildError(e.to_string());
    let max_token_notes = kind.max_token_notes(platform_version).map_err(build)?;
    let store = store.read().await;
    let token_notes = store.with_token_pool_conn(|conn| {
        token_pool::select_token_notes(conn, id, token_id, amount, max_token_notes)
    })?;
    let token_actions = token_pool_spend_token_actions(token_notes.len());
    let max_fee_notes = kind
        .max_fee_notes(token_actions, platform_version)
        .map_err(build)?;
    let unspent = store
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    let (selected, _, fee) = select_notes_with_fee(
        &unspent,
        0,
        2,
        ShieldedFeeKind::TokenPoolSpend {
            kind,
            token_actions,
        },
        platform_version,
    )?;
    if selected.len() > max_fee_notes {
        return Err(PlatformWalletError::ShieldedTooManyNotes {
            required_notes: selected.len(),
            max_notes: max_fee_notes,
        });
    }
    Ok(ShieldedTokenSpendPreview {
        token_notes: token_notes.len(),
        fee_notes: selected.len(),
        fee,
    })
}

/// [`token_pool_spend_preview`] at the protocol version a spend through `sdk`
/// would sign at, chosen as the spend chooses it
/// ([`token_pool_paid_signing_version`]) from the network version `sdk` last
/// verified, with no network read: an SDK whose version is not that one is
/// refused here as the spend refuses it
/// ([`PlatformWalletError::ShieldedProtocolVersionMismatch`]).
pub async fn token_pool_spend_preview_for<S>(
    sdk: &dash_sdk::Sdk,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    token_id: Identifier,
    kind: TokenPoolSpendKind,
    amount: TokenAmount,
) -> Result<ShieldedTokenSpendPreview, PlatformWalletError>
where
    S: ShieldedStore + TokenPoolConnection,
{
    let platform_version = token_pool_paid_signing_version(
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )?;
    token_pool_spend_preview(store, id, token_id, kind, amount, platform_version).await
}

async fn fetch_token_pool_anchor_set(
    sdk: &Arc<dash_sdk::Sdk>,
    token_id: Identifier,
) -> Result<HashSet<[u8; 32]>, PlatformWalletError> {
    let anchors = dash_sdk::query_types::ShieldedAnchors::fetch(
        sdk,
        dash_sdk::query_types::TokenShieldedPoolQuery { token_id },
    )
    .await?;
    Ok(anchors
        .map(|dash_sdk::query_types::ShieldedAnchors(anchors)| anchors.into_iter().collect())
        .unwrap_or_default())
}

/// Send `amount` of the token at `token_contract_position` of
/// `data_contract_id` from `account`'s notes in the token's shielded pool to
/// `recipient`, an Orchard address in the same pool
/// (`TokenShieldedTransferWithShieldedFee`, type 26). The change goes back to
/// the account's default address in the token pool, and the fee is paid from
/// the account's credit pool notes, their change going back there. No identity
/// is involved.
///
/// Before any note is reserved it refuses: a zero amount; a network or SDK
/// that does not serve type 26 (protocol version 14); a token without a
/// shielded pool, or whose configuration cannot be read; an SDK whose version
/// is not the network's (from protocol version 15 the token bundle binds the
/// fee bundle). Every network read (the activation check, the contract, both
/// pools' anchor sets) comes before that version check.
///
/// It then reserves the account's token notes covering `amount`, largest
/// first, and credit pool notes covering the fee for the token bundle's action
/// count, each bounded by what fits one transition. The token notes' Merkle
/// paths come from the leaves the token pool scan kept, and their root must be
/// an anchor the token pool records; otherwise the spend is refused with
/// [`PlatformWalletError::ShieldedNoRecordedAnchor`] and a shielded sync
/// fixes it.
#[allow(clippy::too_many_arguments)]
pub async fn token_shielded_transfer<S, P>(
    sdk: &Arc<dash_sdk::Sdk>,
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
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: ShieldedStore + TokenPoolConnection,
    P: OrchardProver,
{
    token_pool_spend(
        sdk,
        store,
        persister,
        wallet_id,
        keys,
        account,
        data_contract_id,
        token_contract_position,
        TokenPoolSpendTarget::ShieldedTransfer { recipient },
        amount,
        prover,
    )
    .await
}

/// Move `amount` of the token at `token_contract_position` of
/// `data_contract_id` from `account`'s notes in the token's shielded pool
/// into `recipient_id`'s token balance (`TokenUnshieldWithShieldedFee`, type
/// 27). The change goes back to the account's default address in the token
/// pool, and the fee is paid from the account's credit pool notes. The
/// recipient only has to be an existing identity; Platform refuses one that
/// is not.
///
/// Refuses, reserves, proves and settles as [`token_shielded_transfer`] does,
/// at type 27's activation (protocol version 14) and with its fee, which also
/// prices the recipient's token balance write. It also refuses, before
/// anything is reserved, an amount above the most one transition moves out of
/// a token pool (`MAX_DISTRIBUTION_PARAM`), which the unshield's structure
/// validation refuses. Its proof is the recipient's
/// token balance at the proof's block, which binds nothing of this unshield,
/// so an accepted unshield stays pending
/// ([`ShieldedTokenSpendOutcome::Submitted`]).
#[allow(clippy::too_many_arguments)]
pub async fn token_unshield<S, P>(
    sdk: &Arc<dash_sdk::Sdk>,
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
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: ShieldedStore + TokenPoolConnection,
    P: OrchardProver,
{
    token_pool_spend(
        sdk,
        store,
        persister,
        wallet_id,
        keys,
        account,
        data_contract_id,
        token_contract_position,
        TokenPoolSpendTarget::Unshield { recipient_id },
        amount,
        prover,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn token_pool_spend<S, P>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    target: TokenPoolSpendTarget<'_>,
    amount: TokenAmount,
    prover: &P,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: ShieldedStore + TokenPoolConnection,
    P: OrchardProver,
{
    let kind = target.kind();
    let operation = target.operation();
    ensure_positive_amount(amount)?;
    if kind == TokenPoolSpendKind::Unshield {
        ensure_token_unshield_amount(amount)?;
    }
    sdk.ensure_protocol_requirement(target.requirement())
        .await?;
    ensure_token_has_shielded_pool(sdk, data_contract_id, token_contract_position).await?;
    let token_id = Identifier::from(calculate_token_id(
        &data_contract_id.to_buffer(),
        token_contract_position,
    ));
    let (recorded_anchors, anchors_height) = fetch_recorded_anchor_set(sdk).await?;
    let token_anchors = fetch_token_pool_anchor_set(sdk, token_id).await?;
    let platform_version = token_pool_paid_signing_version(
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )?;
    let max_token_notes = kind
        .max_token_notes(platform_version)
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

    let views = keys.viewing_keys();
    let own_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);

    let (token_notes, mut token_reservation) =
        reserve_token_notes(&*store.read().await, id, token_id, amount, max_token_notes)?;
    let token_actions = token_pool_spend_token_actions(token_notes.len());
    let max_fee_notes = kind
        .max_fee_notes(token_actions, platform_version)
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()));
    let fee_reserved = match max_fee_notes {
        Ok(max_fee_notes) => {
            reserve_notes_covering_at_most(
                store,
                id,
                0,
                2,
                ShieldedFeeKind::TokenPoolSpend {
                    kind,
                    token_actions,
                },
                max_fee_notes,
                platform_version,
            )
            .await
        }
        Err(e) => Err(e),
    };
    let (selected_notes, _total_input, exact_fee, mut reservation) = match fee_reserved {
        Ok(reserved) => reserved,
        Err(e) => {
            token_reservation.release(&*store.read().await);
            return Err(e);
        }
    };

    info!(
        account,
        token = %token_id,
        token_notes = token_notes.len(),
        "{operation}: notes reserved, building"
    );

    let mut pending_entry = None;
    let result = async {
        let (fee_spends, fee_anchor) =
            select_recorded_spends(&*store.read().await, &selected_notes, &recorded_anchors)?;
        let (paths, token_anchor) = store
            .read()
            .await
            .with_token_pool_conn(|conn| token_pool::spend_paths(conn, token_id, &token_notes))?;
        if !token_anchors.contains(&token_anchor.to_bytes()) {
            return Err(PlatformWalletError::ShieldedNoRecordedAnchor(format!(
                "the shielded pool of token {token_id} does not record the root of the notes \
                 this wallet scanned; sync the shielded pools and retry"
            ))
            .into());
        }
        let token_spends = token_notes
            .iter()
            .zip(paths)
            .map(|(note, (_, merkle_path))| {
                deserialize_note(&note.note_data)
                    .map(|note| SpendableNote { note, merkle_path })
                    .ok_or_else(|| {
                        PlatformWalletError::ShieldedBuildError(format!(
                            "the token note at position {} does not deserialize",
                            note.position
                        ))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let spender = TokenPoolSpender {
            spends: token_spends,
            change_address: &own_addr,
            fvk: &keys.full_viewing_key,
            ask: &keys.spend_auth_key,
            anchor: token_anchor,
        };
        let fee_payer = ShieldedFeePayer {
            spends: fee_spends,
            change_address: &own_addr,
            fvk: &keys.full_viewing_key,
            ask: &keys.spend_auth_key,
            anchor: fee_anchor,
        };
        let (state_transition, fee_used) = match target {
            TokenPoolSpendTarget::ShieldedTransfer { recipient } => {
                build_token_shielded_transfer_with_shielded_fee_transition(
                    token_id,
                    data_contract_id,
                    token_contract_position,
                    spender,
                    recipient,
                    amount,
                    [0u8; 36],
                    fee_payer,
                    prover,
                    platform_version,
                )
            }
            TokenPoolSpendTarget::Unshield { recipient_id } => {
                build_token_unshield_with_shielded_fee_transition(
                    token_id,
                    data_contract_id,
                    token_contract_position,
                    spender,
                    recipient_id,
                    amount,
                    [0u8; 36],
                    fee_payer,
                    prover,
                    platform_version,
                )
            }
        }
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        debug_assert_eq!(
            fee_used, exact_fee,
            "builder fee must match the reserved token pool spend fee"
        );
        let token_anchors_now = fetch_token_pool_anchor_set(sdk, token_id).await?;
        if !token_anchors_now.contains(&token_anchor.to_bytes()) {
            return Err(PlatformWalletError::ShieldedNoRecordedAnchor(format!(
                "the shielded pool of token {token_id} no longer records the root this \
                 spend was built on; sync the shielded pools and retry"
            ))
            .into());
        }
        let (credit_anchors_now, _) = fetch_recorded_anchor_set(sdk).await?;
        if !credit_anchors_now.contains(&fee_anchor.to_bytes()) {
            return Err(PlatformWalletError::ShieldedNoRecordedAnchor(
                "the credit pool no longer records the anchor this spend's fee was built \
                 on; sync and retry"
                    .to_string(),
            )
            .into());
        }
        let network_now = token_pool_paid_signing_version(
            sdk.version(),
            sdk.protocol_version_info().verified_version,
        )?;
        if network_now.protocol_version != platform_version.protocol_version {
            return Err(PlatformWalletError::ShieldedProtocolVersionMismatch {
                sdk_version: platform_version.protocol_version,
                network_version: network_now.protocol_version,
            }
            .into());
        }

        pending_entry = record_pending_activity(
            store,
            persister,
            wallet_id,
            id,
            &views,
            LiveEntryParams {
                kind: target.activity_kind(),
                direction: match target {
                    TokenPoolSpendTarget::ShieldedTransfer { recipient }
                        if keys
                            .full_viewing_key
                            .scope_for_address(&PaymentAddress::from(recipient))
                            .is_some() =>
                    {
                        ShieldedDirection::SelfTransfer
                    }
                    _ => ShieldedDirection::Out,
                },
                amount,
                fee: Some(fee_used),
                counterparty: Some(token_id.to_vec()),
                memo: None,
                actions: shielded_actions(&state_transition),
                spent_notes: &selected_notes,
            },
        )
        .await;
        if let Some(entry) = &pending_entry {
            token_reservation.rekey(
                &*store.read().await,
                entry.id,
                token_bundle_binds_fee_bundle(platform_version),
            )?;
        }

        save_spend_then_broadcast(
            store,
            id,
            &pending_entry,
            fee_anchor.to_bytes(),
            anchors_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            operation,
            || {
                broadcast_shielded_spend_classified(
                    sdk,
                    &state_transition,
                    operation,
                    SpendResultWait::AffectedState,
                )
            },
        )
        .await
    }
    .await;

    settle_token_pool_spend(
        store,
        persister,
        wallet_id,
        id,
        token_id,
        &pending_entry,
        reservation,
        token_reservation,
        operation,
        result.map(|(proof, _metadata)| proof),
    )
    .await
}

/// Settle a token pool spend paid from the credit pool once its save,
/// broadcast and result wait returned `result`.
#[allow(clippy::too_many_arguments)]
async fn settle_token_pool_spend<S>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    token_id: Identifier,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    reservation: NoteReservation<S>,
    token_reservation: TokenNoteReservation,
    operation: &'static str,
    result: Result<StateTransitionProofResult, SpendFailure>,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: ShieldedStore + TokenPoolConnection,
{
    match result {
        Ok(proof) => {
            info!(
                account = id.account_index,
                token = %token_id,
                result = ?std::mem::discriminant(&proof),
                "{operation} accepted; pending until a shielded sync confirms it"
            );
            Ok(ShieldedTokenSpendOutcome::Submitted)
        }
        Err(failure) => {
            let error = settle_failed_spend(
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                reservation,
                operation,
                failure,
            )
            .await;
            if !matches!(
                error,
                PlatformWalletError::ShieldedSpendUnconfirmed { .. }
                    | PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }
            ) {
                token_reservation.release(&*store.read().await);
            }
            Err(error)
        }
    }
}

/// Append `entries` to the store of the private document type
/// `document_type_name` of `data_contract_id` (`PrivateDocumentCreateFromShieldedPool`,
/// type 29), paying the fee from `account`'s notes, the change going back to
/// the account. Nothing but the fee leaves the pool. Every entry must take the
/// type's `entrySize`, as `platform_encryption::seal_private_document_entry`
/// builds them.
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn private_document_create_from_pool_with_metadata<
    S: ShieldedStore,
    P: OrchardProver,
>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    let private_contact = purpose.journaled_payment();
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let fee_kind = ShieldedFeeKind::PrivateDocumentCreate {
        entry_count: entries.len(),
        entry_size: entries.first().map_or(0, |entry| entry.len() as u32),
    };

    let (selected_notes, total_input, exact_fee, reservation) =
        reserve_notes_covering(sdk, store, id, 0, 2, fee_kind).await?;

    info!(
        account,
        fee = exact_fee,
        entries = entries.len(),
        inputs = selected_notes.len(),
        total_input,
        data_contract = %data_contract_id,
        document_type = document_type_name,
        "PrivateDocumentCreateFromShieldedPool"
    );

    let journaled = private_contact.map(|_| {
        entries
            .iter()
            .filter_map(|entry| {
                entry
                    .as_slice()
                    .get(..32)
                    .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
            })
            .collect::<Vec<[u8; 32]>>()
    });
    let built = async {
        let (spends, anchor, anchor_height) =
            extract_spends_and_recorded_anchor(sdk, store, &selected_notes).await?;
        let (state_transition, fee_used) =
            build_private_document_create_from_shielded_pool_transition(
                spends,
                data_contract_id,
                document_type_name.to_string(),
                entries,
                &change_addr,
                &keys.full_viewing_key,
                &keys.spend_auth_key,
                anchor,
                prover,
                sdk.version(),
            )
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        debug_assert_eq!(
            fee_used, exact_fee,
            "builder fee must match the reserved private document create fee"
        );
        Ok::<_, PlatformWalletError>((state_transition, fee_used, anchor.to_bytes(), anchor_height))
    }
    .await;
    let (state_transition, fee_used, anchor_bytes, anchor_height) = match built {
        Ok(built) => built,
        Err(e) => {
            reservation.cancel().await;
            return Err(e);
        }
    };
    let pending_entry = record_pending_private_document_create(
        store,
        persister,
        wallet_id,
        id,
        &views,
        data_contract_id,
        purpose,
        fee_used,
        &state_transition,
        &selected_notes,
    )
    .await;
    submit_private_document_payment(
        PrivateDocumentSubmission {
            store,
            persister,
            wallet_id,
            id,
            pending_entry,
            selected_notes: &selected_notes,
            reservation,
            state_transition,
            anchor: anchor_bytes,
            anchor_height,
            private_contact,
            journaled: journaled.as_deref(),
            payment_started,
        },
        |state_transition| async move {
            broadcast_shielded_spend_classified(
                sdk,
                &state_transition,
                "private document create from shielded pool",
                SpendResultWait::AffectedState,
            )
            .await
        },
    )
    .await
}

/// What a private document create from the shielded pool pays for. The one
/// value names the spend's activity row and, for a private contact request,
/// the payment its journal records are kept for, so the two cannot name
/// different recipients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wallet) enum PrivateDocumentPurpose {
    /// An entry of a private document type, with nothing journaled.
    Entry,
    /// A DashPay private contact request from `sender` to `recipient`, or
    /// the private request sent back to accept one.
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
            Self::Entry | Self::ContactRequest { .. } => None,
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
pub(super) async fn record_pending_private_document_create<S: ShieldedStore>(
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
) -> Option<super::activity::ShieldedActivityEntry> {
    let (kind, counterparty) = purpose.activity(data_contract_id);
    record_pending_activity(
        store,
        persister,
        wallet_id,
        id,
        views,
        LiveEntryParams {
            kind,
            direction: ShieldedDirection::Out,
            amount: fee,
            fee: Some(fee),
            counterparty: Some(counterparty.to_vec()),
            memo: None,
            actions: shielded_actions(state_transition),
            spent_notes,
        },
    )
    .await
}

/// A built private document create, and everything submitting it takes
/// ([`submit_private_document_payment`]).
struct PrivateDocumentSubmission<'a, S: ShieldedStore> {
    store: &'a Arc<RwLock<S>>,
    persister: Option<&'a WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: Option<super::activity::ShieldedActivityEntry>,
    selected_notes: &'a [ShieldedNote],
    reservation: NoteReservation<S>,
    state_transition: StateTransition,
    anchor: [u8; 32],
    anchor_height: u64,
    private_contact: Option<PrivateContactPayment>,
    journaled: Option<&'a [[u8; 32]]>,
    payment_started: &'a PaymentStarted,
}

async fn submit_private_document_payment<S, B, Fut>(
    submission: PrivateDocumentSubmission<'_, S>,
    broadcast: B,
) -> Result<ResponseMetadata, PlatformWalletError>
where
    S: ShieldedStore,
    B: FnOnce(StateTransition) -> Fut,
    Fut: Future<Output = Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure>>,
{
    let PrivateDocumentSubmission {
        store,
        persister,
        wallet_id,
        id,
        pending_entry,
        selected_notes,
        mut reservation,
        state_transition,
        anchor,
        anchor_height,
        private_contact,
        journaled,
        payment_started,
    } = submission;
    let mut pair_hold = JournaledPairHold::note(persister, private_contact, journaled);
    let result = async {
        let anchored = arm_pending_release(
            store,
            id,
            anchor,
            anchor_height,
            &pending_entry,
            selected_notes,
        )
        .await?;
        arm_redrive_before_broadcast(
            store,
            id,
            pending_entry.as_ref().map(|entry| entry.id),
            anchor,
            selected_notes.iter().map(|note| note.nullifier).collect(),
            &state_transition,
            "private document create from shielded pool",
            private_contact,
            Some(payment_started),
            anchor_height,
        )
        .await?;
        pair_hold.saved();
        if anchored {
            reservation.hand_over();
        }
        trace!("PrivateDocumentCreateFromShieldedPool: state transition saved, broadcasting...");
        broadcast(state_transition).await
    }
    .await;

    drop(pair_hold);
    settle_private_document_payment(
        store,
        persister,
        wallet_id,
        id,
        &pending_entry,
        reservation,
        selected_notes,
        journaled,
        payment_started,
        result.map(|(_proof, metadata)| metadata),
    )
    .await
}

/// The wallet's hold on a private contact request payment's pair, noted
/// before the payment's journal records are saved
/// ([`WalletPersister::note_journaled_private_payments`]), so the pairs held
/// cover every record the journal keeps. Dropped before [`Self::saved`], the
/// records were not saved and nothing was paid: the hold is forgotten.
struct JournaledPairHold<'a> {
    persister: Option<&'a WalletPersister>,
    commitments: &'a [[u8; 32]],
    saved: bool,
}

impl<'a> JournaledPairHold<'a> {
    fn note(
        persister: Option<&'a WalletPersister>,
        payment: Option<PrivateContactPayment>,
        commitments: Option<&'a [[u8; 32]]>,
    ) -> Self {
        let (Some(persister), Some(payment), Some(commitments)) = (persister, payment, commitments)
        else {
            return Self {
                persister: None,
                commitments: &[],
                saved: true,
            };
        };
        let (sender, recipient) = (
            Identifier::from(payment.sender),
            Identifier::from(payment.recipient),
        );
        persister.note_journaled_private_payments(
            commitments
                .iter()
                .map(|commitment| (*commitment, sender, recipient)),
        );
        Self {
            persister: Some(persister),
            commitments,
            saved: false,
        }
    }

    fn saved(&mut self) {
        self.saved = true;
    }
}

impl Drop for JournaledPairHold<'_> {
    fn drop(&mut self) {
        if self.saved {
            return;
        }
        if let Some(persister) = self.persister {
            persister.forget_journaled_private_payments(self.commitments);
        }
    }
}

/// Settle a private document payment's notes and saved record once its
/// broadcast and result wait returned `result`, as
/// [`private_document_create_from_pool_with_metadata`] does.
#[allow(clippy::too_many_arguments)]
async fn settle_private_document_payment<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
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
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                selected_notes,
                "private document create from shielded pool",
            )
            .await?;
            info!(
                account = id.account_index,
                "PrivateDocumentCreateFromShieldedPool broadcast succeeded"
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
            let commitments = journaled.unwrap_or_default();
            let retired = match pending_entry.as_ref().map(|entry| entry.id) {
                Some(activity_id) => {
                    reservation
                        .retire_undelivered(&activity_id, commitments)
                        .await
                }
                None => {
                    reservation.hand_over();
                    false
                }
            };
            if !retired {
                return Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create from shielded pool",
                    reason: format!(
                        "its broadcast was refused before delivery ({error}), but its saved \
                         transition was claimed for a re-broadcast or could not be retired"
                    ),
                });
            }
            if journaled.is_some() {
                if let Some(persister) = persister {
                    persister.note_discharged_private_entries(commitments.iter().copied());
                }
                payment_started.note_never_delivered();
            }
            record_activity_status(
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                ShieldedActivityStatus::Failed,
                None,
            )
            .await;
            Err(error)
        }
        Err(SpendFailure { error, .. }) => {
            reservation.reclaim();
            record_activity_status(
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                ShieldedActivityStatus::Failed,
                None,
            )
            .await;
            reservation.cancel().await;
            Err(error)
        }
    }
}

/// How the broadcast of [`pay_private_document_with_outcome`]'s payment ends.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum TestBroadcastOutcome {
    RefusedBeforeDelivery,
    Unconfirmed,
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn pay_private_document_with_outcome<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
    pending_entry: super::activity::ShieldedActivityEntry,
    state_transition: StateTransition,
    private_contact: PrivateContactPayment,
    payment_started: &PaymentStarted,
    outcome: TestBroadcastOutcome,
) -> Result<ResponseMetadata, PlatformWalletError> {
    let reservation = {
        let mut locked = store.write().await;
        locked
            .save_activity(id, &pending_entry)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        mark_notes_pending(&mut *locked, store, id, notes)?
    };
    let journaled = private_document_commitments(&state_transition).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError("the payment's entries do not read".to_string())
    })?;
    submit_private_document_payment(
        PrivateDocumentSubmission {
            store,
            persister,
            wallet_id,
            id,
            pending_entry: Some(pending_entry),
            selected_notes: notes,
            reservation,
            state_transition,
            anchor: [7; 32],
            anchor_height: 0,
            private_contact: Some(private_contact),
            journaled: Some(&journaled),
            payment_started,
        },
        move |_| {
            std::future::ready(Err(match outcome {
                TestBroadcastOutcome::RefusedBeforeDelivery => SpendFailure {
                    error: PlatformWalletError::ShieldedBroadcastFailed(
                        "refused before delivery".to_string(),
                    ),
                    never_delivered: true,
                },
                TestBroadcastOutcome::Unconfirmed => SpendFailure {
                    error: PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create from shielded pool",
                        reason: "the result wait timed out".to_string(),
                    },
                    never_delivered: false,
                },
            }))
        },
    )
    .await
}

/// Unshield funds from `account`'s shielded notes to a
/// transparent platform address.
#[allow(clippy::too_many_arguments)]
pub async fn unshield<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PlatformAddress,
    amount: u64,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    execute_payout(
        sdk,
        store,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::Unshield(*to_address),
        prover,
        || async { Ok(()) },
    )
    .await
    .map(drop)
}

/// Transfer funds privately from `account`'s shielded notes to
/// another Orchard payment address.
#[allow(clippy::too_many_arguments)]
pub async fn transfer<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PaymentAddress,
    amount: u64,
    memo: [u8; 36],
    prover: &P,
) -> Result<(), PlatformWalletError> {
    transfer_once_claimed(
        sdk,
        store,
        persister,
        wallet_id,
        keys,
        account,
        to_address,
        amount,
        memo,
        prover,
        || async { Ok(()) },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn transfer_once_claimed<S, P, C, CFut>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PaymentAddress,
    amount: u64,
    memo: [u8; 36],
    prover: &P,
    once_claimed: C,
) -> Result<(), PlatformWalletError>
where
    S: ShieldedStore,
    P: OrchardProver,
    C: FnOnce() -> CFut,
    CFut: Future<Output = Result<(), PlatformWalletError>>,
{
    execute_payout(
        sdk,
        store,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::Transfer {
            recipient: payment_address_to_orchard(to_address)?,
            memo,
        },
        prover,
        once_claimed,
    )
    .await
    .map(drop)
}

/// Withdraw funds from `account`'s shielded notes to a Core L1 address.
#[allow(clippy::too_many_arguments)]
pub async fn withdraw<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &dashcore::Address,
    amount: u64,
    core_fee_per_byte: u32,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    execute_payout(
        sdk,
        store,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::Withdrawal {
            address: to_address,
            core_fee_per_byte,
        },
        prover,
        || async { Ok(()) },
    )
    .await
    .map(drop)
}

enum Payout<'a> {
    IdentityTopUp(Identifier),
    Transfer {
        recipient: OrchardAddress,
        memo: [u8; 36],
    },
    Unshield(PlatformAddress),
    Withdrawal {
        address: &'a dashcore::Address,
        core_fee_per_byte: u32,
    },
}

impl Payout<'_> {
    fn terms(&self) -> (&'static str, ShieldedFeeKind, ShieldedActivityKind) {
        match self {
            Self::IdentityTopUp(identity) => (
                "identity top up from shielded pool",
                ShieldedFeeKind::IdentityTopUp,
                ShieldedActivityKind::IdentityTopUp {
                    identity_id: identity.to_buffer(),
                },
            ),
            Self::Transfer { .. } => (
                "transfer",
                ShieldedFeeKind::Base,
                ShieldedActivityKind::Sent,
            ),
            Self::Unshield(_) => (
                "unshield",
                ShieldedFeeKind::Unshield,
                ShieldedActivityKind::Unshield,
            ),
            Self::Withdrawal { .. } => (
                "withdraw",
                ShieldedFeeKind::Withdrawal,
                ShieldedActivityKind::Withdrawal,
            ),
        }
    }

    fn counterparty(&self) -> Vec<u8> {
        match self {
            Self::IdentityTopUp(identity) => identity.to_vec(),
            Self::Transfer { recipient, .. } => recipient.to_raw_bytes().to_vec(),
            Self::Unshield(address) => address.to_bytes(),
            Self::Withdrawal { address, .. } => address.script_pubkey().to_bytes(),
        }
    }

    fn memo(&self) -> [u8; 36] {
        match self {
            Self::Transfer { memo, .. } => *memo,
            _ => [0; 36],
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        spends: Vec<SpendableNote>,
        amount: u64,
        change: &OrchardAddress,
        keys: &OrchardKeySet,
        anchor: Anchor,
        prover: &impl OrchardProver,
        platform_version: &PlatformVersion,
    ) -> Result<(StateTransition, u64), PlatformWalletError> {
        let viewing = &keys.full_viewing_key;
        let auth = &keys.spend_auth_key;
        match self {
            Self::IdentityTopUp(identity) => build_identity_top_up_from_shielded_pool_transition(
                spends,
                *identity,
                amount,
                change,
                viewing,
                auth,
                anchor,
                prover,
                self.memo(),
                platform_version,
            ),
            Self::Transfer { recipient, memo } => build_shielded_transfer_transition(
                spends,
                recipient,
                amount,
                change,
                viewing,
                auth,
                anchor,
                prover,
                *memo,
                platform_version,
            ),
            Self::Unshield(address) => build_unshield_transition(
                spends,
                *address,
                amount,
                change,
                viewing,
                auth,
                anchor,
                prover,
                self.memo(),
                platform_version,
            ),
            Self::Withdrawal {
                address,
                core_fee_per_byte,
            } => build_shielded_withdrawal_transition(
                spends,
                amount,
                CoreScript::from_bytes(address.script_pubkey().to_bytes()),
                *core_fee_per_byte,
                Pooling::Never,
                change,
                viewing,
                auth,
                anchor,
                prover,
                self.memo(),
                platform_version,
            ),
        }
        .map_err(|error| PlatformWalletError::ShieldedBuildError(error.to_string()))
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_payout<S: ShieldedStore, P: OrchardProver, Fut>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    id: SubwalletId,
    keys: &OrchardKeySet,
    amount: u64,
    payout: Payout<'_>,
    prover: &P,
    once_claimed: impl FnOnce() -> Fut,
) -> Result<(StateTransitionProofResult, ResponseMetadata), PlatformWalletError>
where
    Fut: Future<Output = Result<(), PlatformWalletError>>,
{
    let wallet_id = id.wallet_id;
    let account = id.account_index;
    let views = keys.viewing_keys();
    let change = default_orchard_address(&views)?;
    let (operation, fee_kind, kind) = payout.terms();
    let (notes, total_input, exact_fee, mut reservation) =
        reserve_unspent_notes(sdk, store, id, amount, 2, fee_kind).await?;
    if let Err(refusal) = once_claimed().await {
        reservation.cancel().await;
        return Err(refusal);
    }
    info!(
        operation,
        account,
        credits = amount,
        fee = exact_fee,
        inputs = notes.len(),
        total_input,
        "Shielded payout"
    );
    let mut pending = None;
    let result = async {
        let (spends, anchor, height) =
            extract_spends_and_recorded_anchor(sdk, store, &notes).await?;
        let root = anchor.to_bytes();
        let (transition, fee) =
            payout.build(spends, amount, &change, keys, anchor, prover, sdk.version())?;
        debug_assert_eq!(
            fee, exact_fee,
            "builder fee must match the reserved {operation} fee"
        );
        pending = record_pending_activity(
            store,
            persister,
            wallet_id,
            id,
            &views,
            LiveEntryParams {
                kind,
                direction: ShieldedDirection::Out,
                amount,
                fee: Some(fee),
                counterparty: Some(payout.counterparty()),
                memo: non_zero_memo(&payout.memo()),
                actions: shielded_actions(&transition),
                spent_notes: &notes,
            },
        )
        .await;
        broadcast_shielded_spend_with_redrive_with_metadata(
            sdk,
            store,
            id,
            &pending,
            root,
            height,
            &notes,
            &mut reservation,
            &transition,
            operation,
            match payout {
                Payout::IdentityTopUp(_) => SpendResultWait::AffectedState,
                _ => SpendResultWait::ExecutionProved,
            },
        )
        .await
    }
    .await;
    let receipt = match result {
        Ok(receipt) => receipt,
        Err(failure) => {
            return Err(settle_failed_spend(
                store,
                persister,
                wallet_id,
                id,
                &pending,
                reservation,
                operation,
                failure,
            )
            .await)
        }
    };
    reservation.hand_over();
    if matches!(payout, Payout::IdentityTopUp(_)) {
        settle_affected_state_spend(store, persister, wallet_id, id, &pending, &notes, operation)
            .await?;
        return Ok(receipt);
    }
    record_activity_status(
        store,
        persister,
        wallet_id,
        id,
        &pending,
        ShieldedActivityStatus::Confirmed,
        None,
    )
    .await;
    if let Err(error) = finalize_pending(store, persister, wallet_id, id, &notes).await {
        warn!(operation, account, %error, "Broadcast succeeded; next sync will reconcile local spent state");
    }
    info!(
        operation,
        account,
        credits = amount,
        "Shielded payout broadcast succeeded"
    );
    Ok(receipt)
}

/// Create a brand-new Platform identity funded directly from `account`'s shielded notes.
///
/// Returns the new identity's id (`double_sha256(sorted nullifiers)`, derived deterministically
/// from the spent notes' nullifiers) together with the proof-verified [`Identity`] returned by the
/// SDK broadcast. The caller registers that `Identity` in its local `IdentityManager` so the host
/// persister emits the row, mirroring the address-funded registration path.
#[allow(clippy::too_many_arguments)]
pub async fn identity_create_from_shielded_pool<S, P, IS>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    public_keys: Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>,
    denomination: u64,
    send_to_address_on_creation_failure: PlatformAddress,
    identity_signer: &IS,
    prover: &P,
) -> Result<(Identifier, Identity), PlatformWalletError>
where
    S: ShieldedStore,
    P: OrchardProver,
    IS: Signer<IdentityPublicKey>,
{
    if public_keys.is_empty() {
        return Err(PlatformWalletError::ShieldedBuildError(
            "identity-create-from-shielded-pool requires at least one public key".to_string(),
        ));
    }
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let num_keys = public_keys.len();

    let (selected_notes, total_input, predicted_fee, mut reservation) =
        reserve_unspent_notes_for_denomination(sdk, store, id, denomination, 2, num_keys).await?;

    info!(
        account,
        denomination,
        predicted_fee,
        inputs = selected_notes.len(),
        total_input,
        keys = num_keys,
        "IdentityCreateFromShieldedPool"
    );

    let submitted_public_keys: BTreeMap<u32, IdentityPublicKey> = public_keys
        .iter()
        .map(|(key, _)| (key.id(), key.clone()))
        .collect();

    let mut pending_entry = None;
    let mut derived_identity_id = None;
    let result = async {
        let (spends, anchor, anchor_height) =
            extract_spends_and_recorded_anchor(sdk, store, &selected_notes).await?;
        let anchor_bytes = anchor.to_bytes();

        let build = build_identity_create_from_shielded_pool_transition(
            public_keys,
            denomination,
            send_to_address_on_creation_failure,
            spends,
            &change_addr,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            prover,
            identity_signer,
            [0u8; 36],
            sdk.version(),
        )
        .await
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

        let identity_id = build.identity_id;
        derived_identity_id = Some(identity_id);

        pending_entry = record_pending_activity(
            store,
            persister,
            wallet_id,
            id,
            &views,
            LiveEntryParams {
                kind: ShieldedActivityKind::IdentityCreate {
                    identity_id: identity_id.to_buffer(),
                },
                direction: ShieldedDirection::Out,
                amount: denomination.saturating_sub(predicted_fee),
                fee: Some(predicted_fee),
                counterparty: Some(identity_id.to_buffer().to_vec()),
                memo: None,
                actions: &build.bundle.actions,
                spent_notes: &selected_notes,
            },
        )
        .await;

        let st = sdk
            .identity_create_from_shielded_pool_transition(
                build.public_keys,
                denomination,
                send_to_address_on_creation_failure,
                build.bundle,
            )
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

        trace!("IdentityCreateFromShieldedPool: built, saving and broadcasting via SDK...");
        broadcast_identity_create_with_redrive(
            sdk,
            store,
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &st,
            identity_id,
            submitted_public_keys,
        )
        .await
    }
    .await;

    match result {
        Ok((identity_id, identity)) => {
            reservation.hand_over();
            record_activity_status(
                store,
                persister,
                wallet_id,
                id,
                &pending_entry,
                ShieldedActivityStatus::Confirmed,
                None,
            )
            .await;
            if let Err(e) = finalize_pending(store, persister, wallet_id, id, &selected_notes).await
            {
                warn!(
                    account,
                    error = %e,
                    "IdentityCreateFromShieldedPool broadcast succeeded but local spent-state \
                     update failed; will heal on next sync"
                );
            }
            info!(
                account,
                denomination,
                identity_id = %identity_id,
                "IdentityCreateFromShieldedPool broadcast succeeded"
            );
            Ok((identity_id, identity))
        }
        Err(failure) => {
            let error = settle_failed_spend(
                store,
                persister,
                wallet_id,
                id,
                &pending_entry,
                reservation,
                IDENTITY_CREATE_OPERATION,
                failure,
            )
            .await;
            Err(identity_create_failure(error, derived_identity_id))
        }
    }
}

/// The error an identity create reports for `error`, what [`settle_failed_spend`] settled its
/// failure as. A create settled as unconfirmed carries the derived `identity_id`
/// ([`PlatformWalletError::ShieldedBroadcastUnconfirmed`]): the identity may already exist on
/// chain, so the caller must hold its registration slot rather than read a failed create.
fn identity_create_failure(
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

#[allow(clippy::too_many_arguments)]
async fn broadcast_identity_create_with_redrive<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    reservation: &mut NoteReservation<S>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_public_keys: BTreeMap<u32, IdentityPublicKey>,
) -> Result<(Identifier, Identity), SpendFailure> {
    save_spend_then_broadcast(
        store,
        id,
        pending_entry,
        anchor,
        anchor_height,
        notes,
        reservation,
        st,
        IDENTITY_CREATE_OPERATION,
        || broadcast_identity_create(sdk, st, identity_id, submitted_public_keys),
    )
    .await
}

const IDENTITY_CREATE_OPERATION: &str = "identity create from shielded pool";

/// Broadcast the built identity create `st`, whose record is already saved
/// ([`save_spend_then_broadcast`]), and wait for its result.
async fn broadcast_identity_create(
    sdk: &Arc<dash_sdk::Sdk>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_public_keys: BTreeMap<u32, IdentityPublicKey>,
) -> Result<(Identifier, Identity), SpendFailure> {
    let unconfirmed = |reason: String| {
        SpendFailure::from(PlatformWalletError::ShieldedBroadcastUnconfirmed {
            identity_id,
            reason,
        })
    };

    match broadcast_tracking_delivery(sdk, st).await {
        BroadcastDelivery::Admitted => {}
        BroadcastDelivery::NeverDelivered(e) => {
            return Err(SpendFailure {
                error: definite_broadcast_failure(&e),
                never_delivered: true,
            });
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            warn!(
                derived_id = %identity_id,
                error = %e,
                "IdentityCreateFromShieldedPool: broadcast may have been delivered; falling \
                 through to the result wait"
            );
        }
    }

    let proof_result = match st
        .wait_for_affected_state::<StateTransitionProofResult>(sdk, None)
        .await
    {
        Ok(result) => result,
        Err(wait_err) => {
            warn!(
                derived_id = %identity_id,
                error = %wait_err,
                "IdentityCreateFromShieldedPool: broadcast accepted but result confirmation \
                 failed; falling back to fetching the identity by its derived id"
            );
            return match fetch_identity_with_retries(sdk, identity_id).await {
                Some(mut identity) => {
                    info!(
                        derived_id = %identity_id,
                        "IdentityCreateFromShieldedPool: result confirmation failed but the \
                         identity was found on chain by its derived id; treating as success"
                    );
                    if identity.public_keys().is_empty() {
                        identity.set_public_keys(submitted_public_keys);
                    }
                    Ok((identity.id(), identity))
                }
                None => Err(unconfirmed(wait_err.to_string())),
            };
        }
    };

    let identity = match proof_result {
        StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(
            mut identity,
            _nullifiers,
        ) => {
            if identity.id() != identity_id {
                warn!(
                    derived_id = %identity_id,
                    verified_id = %identity.id(),
                    "IdentityCreateFromShieldedPool: derived id differs from proof-verified id; \
                     using the proof-verified id"
                );
            }
            if identity.public_keys().is_empty() {
                identity.set_public_keys(submitted_public_keys);
            }
            identity
        }
        other => {
            warn!(
                derived_id = %identity_id,
                result = %other,
                "IdentityCreateFromShieldedPool: unexpected proof-result variant; synthesizing \
                 the identity from the derived id + submitted keys so the local row still lands"
            );
            Identity::new_with_id_and_keys(identity_id, submitted_public_keys, sdk.version())
                .map_err(|e| {
                    unconfirmed(format!(
                        "its result was proved, but the identity could not be read from it: {e}"
                    ))
                })?
        }
    };

    Ok((identity.id(), identity))
}

const IDENTITY_CREATE_FETCH_RETRIES: usize = 4;

const IDENTITY_CREATE_FETCH_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// Fetch an identity by id with a few fixed-interval retries.
async fn fetch_identity_with_retries(
    sdk: &Arc<dash_sdk::Sdk>,
    identity_id: Identifier,
) -> Option<Identity> {
    use dash_sdk::platform::Fetch;

    for attempt in 0..IDENTITY_CREATE_FETCH_RETRIES {
        match Identity::fetch(sdk, identity_id).await {
            Ok(Some(identity)) => return Some(identity),
            Ok(None) => {
                trace!(
                    %identity_id,
                    attempt,
                    "IdentityCreateFromShieldedPool confirmation fetch: not found yet"
                );
            }
            Err(e) => {
                trace!(
                    %identity_id,
                    attempt,
                    error = %e,
                    "IdentityCreateFromShieldedPool confirmation fetch errored; will retry"
                );
            }
        }
        if attempt + 1 < IDENTITY_CREATE_FETCH_RETRIES {
            tokio::time::sleep(IDENTITY_CREATE_FETCH_RETRY_DELAY).await;
        }
    }
    None
}

fn default_orchard_address(
    keys: &AccountViewingKeys,
) -> Result<OrchardAddress, PlatformWalletError> {
    payment_address_to_orchard(&keys.default_address)
}

const MAX_ANCHOR_PROBE_DEPTH: usize = 100;

/// Extract `SpendableNote` structs with Merkle witnesses and an anchor
/// Platform has recorded.
async fn extract_spends_and_recorded_anchor<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    notes: &[ShieldedNote],
) -> Result<(Vec<SpendableNote>, Anchor, u64), PlatformWalletError> {
    if notes.is_empty() {
        return Err(PlatformWalletError::ShieldedBuildError(
            "no spendable notes selected — anchor undefined".to_string(),
        ));
    }

    let (recorded, height) = fetch_recorded_anchor_set(sdk).await?;

    let store = store.read().await;
    select_recorded_spends(&*store, notes, &recorded)
        .map(|(spends, anchor)| (spends, anchor, height))
}

async fn fetch_recorded_anchor_set(
    sdk: &Arc<dash_sdk::Sdk>,
) -> Result<(HashSet<[u8; 32]>, u64), PlatformWalletError> {
    let (dash_sdk::query_types::ShieldedAnchors(recorded_anchors), metadata) =
        dash_sdk::query_types::ShieldedAnchors::fetch_current_with_metadata(sdk).await?;
    Ok((recorded_anchors.into_iter().collect(), metadata.height))
}

fn select_recorded_spends<S: ShieldedStore>(
    store: &S,
    notes: &[ShieldedNote],
    recorded: &HashSet<[u8; 32]>,
) -> Result<(Vec<SpendableNote>, Anchor), PlatformWalletError> {
    use grovedb_commitment_tree::ExtractedNoteCommitment;

    let prepared: Vec<(u64, grovedb_commitment_tree::Note, ExtractedNoteCommitment)> = notes
        .iter()
        .map(|note| {
            let orchard_note = deserialize_note(&note.note_data).ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "Failed to deserialize note at position {}",
                    note.position
                ))
            })?;
            let cmx = ExtractedNoteCommitment::from_bytes(&note.cmx)
                .into_option()
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "invalid stored cmx for note at position {}",
                        note.position
                    ))
                })?;
            Ok((note.position, orchard_note, cmx))
        })
        .collect::<Result<_, PlatformWalletError>>()?;

    let build_at_depth = |depth: usize,
                          strict: bool|
     -> Result<Option<(Vec<SpendableNote>, Anchor)>, PlatformWalletError> {
        let mut spends = Vec::with_capacity(prepared.len());
        let mut anchor: Option<Anchor> = None;
        for (position, note, cmx) in &prepared {
            let merkle_path = match store.witness_at_depth(*position, depth) {
                Ok(Some(path)) => path,
                Ok(None) if strict => {
                    return Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(format!(
                        "no witness available for note at position {position} (not marked, or pruned past this position)"
                    )));
                }
                Err(e) if strict => {
                    return Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(
                        e.to_string(),
                    ));
                }
                Ok(None) => return Ok(None),
                Err(e) => {
                    tracing::warn!(
                        position = *position,
                        depth,
                        error = %e,
                        "shielded anchor probe: witness_at_depth failed at depth > 0; skipping depth"
                    );
                    return Ok(None);
                }
            };

            let witness_anchor = merkle_path.root(*cmx);
            match &anchor {
                None => anchor = Some(witness_anchor),
                Some(prev) if prev.to_bytes() != witness_anchor.to_bytes() => {
                    return Err(PlatformWalletError::ShieldedBuildError(format!(
                        "witness anchor mismatch across selected notes (position {position})"
                    )));
                }
                _ => {}
            }

            spends.push(SpendableNote {
                note: *note,
                merkle_path,
            });
        }

        let anchor = anchor.ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "no spendable notes selected — anchor undefined".to_string(),
            )
        })?;
        Ok(Some((spends, anchor)))
    };

    let (spends, anchor) = match build_at_depth(0, true)? {
        Some(pair) => pair,
        // Unreachable — a strict build returns `Some` or errors — but stay
        // fund-safe (a clean error, never a panic) if that invariant breaks.
        None => {
            return Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(
                "depth-0 witness probe returned no witness for a selected note".to_string(),
            ));
        }
    };
    if recorded.contains(&anchor.to_bytes()) {
        return Ok((spends, anchor));
    }

    for depth in 1..MAX_ANCHOR_PROBE_DEPTH {
        match build_at_depth(depth, false)? {
            Some((spends, anchor)) if recorded.contains(&anchor.to_bytes()) => {
                return Ok((spends, anchor));
            }
            Some(_) => continue,
            None => break,
        }
    }

    Err(PlatformWalletError::ShieldedNoRecordedAnchor(
        "no recorded anchor covers the selected notes; wait for the next shielded sync".to_string(),
    ))
}

async fn mark_notes_spent<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> Result<(), PlatformWalletError> {
    let mut changeset = ShieldedChangeSet::default();
    {
        let mut store = store.write().await;
        for note in notes {
            if store
                .mark_spent(id, &note.nullifier)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?
            {
                changeset.record_nullifier_spent(id, note.nullifier);
            }
        }
    }
    queue_shielded_changeset(persister, wallet_id, changeset);
    Ok(())
}

/// Select unspent notes and reserve them against an in-flight
/// spend in one write-locked critical section.
async fn reserve_unspent_notes<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: ShieldedFeeKind,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    ensure_positive_amount(amount)?;
    reserve_notes_covering(sdk, store, id, amount, outputs, fee_kind).await
}

/// Select and reserve, in one write-locked critical section, notes covering
/// `amount` plus the fee of `fee_kind`, which [`reserve_unspent_notes`] does
/// for a positive amount. A spend paying only its fee (an
/// `PrivateDocumentCreateFromShieldedPool`) reserves with an `amount` of 0.
/// Callers must pair this with [`finalize_pending`] / [`NoteReservation::cancel`], and
/// hand the guard over once they own the reservation.
async fn reserve_notes_covering<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: ShieldedFeeKind,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    reserve_notes_covering_at_most(
        store,
        id,
        amount,
        outputs,
        fee_kind,
        usize::MAX,
        sdk.version(),
    )
    .await
}

async fn reserve_notes_covering_at_most<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: ShieldedFeeKind,
    max_notes: usize,
    platform_version: &PlatformVersion,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    let mut guard = store.write().await;
    let unspent = guard
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    let (selected, total_input, exact_fee) =
        select_notes_with_fee(&unspent, amount, outputs, fee_kind, platform_version)?.into_owned();
    if selected.len() > max_notes {
        return Err(PlatformWalletError::ShieldedTooManyNotes {
            required_notes: selected.len(),
            max_notes,
        });
    }
    let reservation = mark_notes_pending(&mut *guard, store, id, &selected)?;
    Ok((selected, total_input, exact_fee, reservation))
}

pub(super) fn mark_notes_pending<S: ShieldedStore>(
    locked: &mut S,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> Result<NoteReservation<S>, PlatformWalletError> {
    let reservation = next_note_reservation();
    let mut marked = Vec::with_capacity(notes.len());
    for note in notes {
        if let Err(e) = locked.mark_pending_by(id, &note.nullifier, reservation) {
            release_reserved_notes(locked, id, &marked, reservation);
            return Err(PlatformWalletError::ShieldedStoreError(e.to_string()));
        }
        marked.push(note.nullifier);
    }
    Ok(NoteReservation {
        store: Arc::clone(store),
        id,
        nullifiers: marked,
        reservation,
        handed_over: false,
    })
}

fn next_note_reservation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, AtomicOrdering::Relaxed)
}

/// Notes one spend reserved ([`ShieldedStore::mark_pending`]), released when
/// dropped before the spend hands them over ([`Self::hand_over`]): a spend
/// future dropped before its notes have an owner that frees them (an anchor
/// on each reservation, which a pruned anchor releases, or the outcome
/// handling that finalizes or cancels them) leaves them spendable again, as
/// [`NoteReservation::cancel`] would, rather than excluded for the rest of the
/// session. The release takes the store lock when it is free, and otherwise
/// runs on a spawned task once it frees; outside a runtime the notes stay
/// reserved until restart.
pub(super) struct NoteReservation<S: ShieldedStore> {
    store: Arc<RwLock<S>>,
    id: SubwalletId,
    nullifiers: Vec<[u8; 32]>,
    /// The attempt that owns the reservations: a release clears a note
    /// only while it still holds it, so a cleanup that runs after a purge,
    /// a rebind or a wallet's replacement never releases a newer attempt's
    /// notes or deletes its records.
    reservation: u64,
    handed_over: bool,
}

impl<S: ShieldedStore> NoteReservation<S> {
    pub(super) fn hand_over(&mut self) {
        self.handed_over = true;
    }

    pub(super) fn reclaim(&mut self) {
        self.handed_over = false;
    }

    /// For a spend whose transition never left the wallet: retire its saved
    /// record `activity_id` with the journal records of `commitments` in one
    /// durable write ([`ShieldedStore::retire_undelivered_spend`]), and
    /// release the notes under the same store guard. Returns whether it was
    /// retired.
    pub(super) async fn retire_undelivered(
        mut self,
        activity_id: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> bool {
        self.handed_over = true;
        let mut store = self.store.write().await;
        match store.retire_undelivered_spend(self.id, activity_id, commitments) {
            Ok(true) => {
                release_reserved_notes(&mut *store, self.id, &self.nullifiers, self.reservation);
                self.nullifiers.clear();
                true
            }
            Ok(false) => false,
            Err(e) => {
                warn!(
                    error = %e,
                    "a never-delivered spend's record was not retired; it is kept with its notes"
                );
                false
            }
        }
    }

    pub(super) async fn cancel(mut self) {
        self.handed_over = false;
        let mut store = self.store.write().await;
        release_reserved_notes(&mut *store, self.id, &self.nullifiers, self.reservation);
        self.nullifiers.clear();
    }
}

impl<S: ShieldedStore> Drop for NoteReservation<S> {
    fn drop(&mut self) {
        if self.handed_over || self.nullifiers.is_empty() {
            return;
        }
        let (id, reservation) = (self.id, self.reservation);
        let nullifiers = std::mem::take(&mut self.nullifiers);
        if let Ok(mut store) = self.store.try_write() {
            release_reserved_notes(&mut *store, id, &nullifiers, reservation);
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            warn!(
                "a dropped spend's notes were reserved outside a runtime; they stay until restart"
            );
            return;
        };
        let store = Arc::clone(&self.store);
        runtime.spawn(async move {
            let mut store = store.write().await;
            release_reserved_notes(&mut *store, id, &nullifiers, reservation);
        });
    }
}

fn release_reserved_notes<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    nullifiers: &[[u8; 32]],
    reservation: u64,
) {
    for nullifier in nullifiers {
        if let Err(e) = store.clear_pending_reserved_by(id, nullifier, reservation) {
            warn!(
                error = %e,
                "releasing a dropped spend's note failed; the next note scan will reconcile"
            );
        }
    }
}

/// Exact-equality sibling of [`reserve_unspent_notes`] for
/// `IdentityCreateFromShieldedPool`: select + reserve notes covering exactly `denomination`
/// (the fee is metered FROM the denomination, not added to the target) in one write-locked
/// critical section, gating on `denomination > predicted_fee` via
/// [`select_notes_for_denomination`]. Returns the selected notes, total input value, and the
/// predicted fee. Callers must pair this with [`finalize_pending`] / [`NoteReservation::cancel`], and
/// hand the guard over once they own the reservation.
async fn reserve_unspent_notes_for_denomination<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    denomination: u64,
    min_actions: usize,
    num_keys: usize,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    ensure_allowed_denomination(denomination, sdk.version())?;

    let mut guard = store.write().await;
    let unspent = guard
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    let (selected, total_input, predicted_fee) = select_notes_for_denomination(
        &unspent,
        denomination,
        min_actions,
        num_keys,
        sdk.version(),
    )?
    .into_owned();
    let reservation = mark_notes_pending(&mut *guard, store, id, &selected)?;
    Ok((selected, total_input, predicted_fee, reservation))
}

pub(super) async fn settle_affected_state_spend<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    selected_notes: &[ShieldedNote],
    operation: &'static str,
) -> Result<(), PlatformWalletError> {
    let proved_failed =
        confirm_unless_proved_failed(store, persister, wallet_id, id, pending_entry).await;
    if let Err(e) = finalize_pending(store, persister, wallet_id, id, selected_notes).await {
        warn!(
            account = id.account_index,
            operation,
            error = %e,
            "Shielded spend result arrived but the local spent-state update failed; will heal \
             on next sync"
        );
    }
    if proved_failed {
        warn!(
            account = id.account_index,
            operation,
            "Shielded spend result arrived for a spend already proved not to have executed; \
             its row stays failed"
        );
        return Err(PlatformWalletError::ShieldedSpendNotExecuted { operation });
    }
    Ok(())
}

async fn finalize_pending<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> Result<(), PlatformWalletError> {
    mark_notes_spent(store, persister, wallet_id, id, notes).await
}

/// Record the recorded `anchor` the spend was built against and the
/// linked activity entry on every selected note's reservation, so a
/// spend that ends broadcast-accepted-but-unconfirmed can be released
/// on a later sync once that anchor is pruned from Platform's recorded
/// set (see `NetworkShieldedCoordinator::release_stranded_spends`).
async fn arm_pending_release<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    anchor: [u8; 32],
    anchor_height: u64,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    notes: &[ShieldedNote],
) -> Result<bool, PlatformWalletError> {
    let Some(entry) = pending_entry else {
        return Ok(false);
    };
    let mut store = store.write().await;
    for note in notes {
        store
            .set_pending_spend(id, &note.nullifier, anchor, entry.id, Some(anchor_height))
            .map_err(|e| {
                PlatformWalletError::ShieldedStoreError(format!(
                    "the spend's note reservation could not carry its anchor, so it is not \
                     broadcast: {e}"
                ))
            })?;
    }
    Ok(true)
}

pub(super) const MAX_REDRIVE_ATTEMPTS: u32 = 3;

#[allow(clippy::too_many_arguments)]
async fn broadcast_shielded_spend_with_redrive_with_metadata<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    reservation: &mut NoteReservation<S>,
    state_transition: &StateTransition,
    operation: &'static str,
    wait: SpendResultWait,
) -> Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure> {
    save_spend_then_broadcast(
        store,
        id,
        pending_entry,
        anchor,
        anchor_height,
        notes,
        reservation,
        state_transition,
        operation,
        || broadcast_shielded_spend_classified(sdk, state_transition, operation, wait),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn save_spend_then_broadcast<S, B, Fut, T>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    reservation: &mut NoteReservation<S>,
    state_transition: &StateTransition,
    operation: &'static str,
    broadcast: B,
) -> Result<T, SpendFailure>
where
    S: ShieldedStore,
    B: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, SpendFailure>>,
{
    arm_pending_release(store, id, anchor, anchor_height, pending_entry, notes).await?;
    arm_redrive_before_broadcast(
        store,
        id,
        pending_entry.as_ref().map(|entry| entry.id),
        anchor,
        notes.iter().map(|note| note.nullifier).collect(),
        state_transition,
        operation,
        None,
        None,
        anchor_height,
    )
    .await?;
    reservation.hand_over();
    broadcast().await
}

/// Settle the notes, saved record and activity row of a note-consuming spend
/// (transfer, unshield, withdrawal, identity top-up, identity create) that
/// ended with `failure`, and return the error it reports.
#[allow(clippy::too_many_arguments)]
async fn settle_failed_spend<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    mut reservation: NoteReservation<S>,
    operation: &'static str,
    failure: SpendFailure,
) -> PlatformWalletError {
    let SpendFailure {
        error,
        never_delivered,
    } = failure;
    if never_delivered {
        let retired = match pending_entry.as_ref().map(|entry| entry.id) {
            Some(activity_id) => reservation.retire_undelivered(&activity_id, &[]).await,
            None => {
                reservation.hand_over();
                false
            }
        };
        if !retired {
            return PlatformWalletError::ShieldedSpendUnconfirmed {
                operation,
                reason: format!(
                    "its broadcast was refused before delivery ({error}), but its saved \
                     transition was claimed for a re-broadcast or could not be retired"
                ),
            };
        }
        record_activity_status(
            store,
            persister,
            wallet_id,
            id,
            pending_entry,
            ShieldedActivityStatus::Failed,
            None,
        )
        .await;
        return error;
    }
    if reservation.handed_over {
        return match error {
            unconfirmed @ (PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            | PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }) => unconfirmed,
            other => {
                warn!(
                    account = id.account_index,
                    operation,
                    cause = ?other,
                    "Shielded spend ended with its record saved; reporting it unconfirmed"
                );
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation,
                    reason: other.to_string(),
                }
            }
        };
    }
    record_activity_status(
        store,
        persister,
        wallet_id,
        id,
        pending_entry,
        ShieldedActivityStatus::Failed,
        None,
    )
    .await;
    reservation.cancel().await;
    error
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn arm_redrive_before_broadcast<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: Option<[u8; 32]>,
    anchor: [u8; 32],
    nullifiers: Vec<[u8; 32]>,
    state_transition: &StateTransition,
    operation: &'static str,
    private_contact: Option<PrivateContactPayment>,
    payment_started: Option<&PaymentStarted>,
    anchor_recorded_at: u64,
) -> Result<(), PlatformWalletError> {
    use dpp::serialization::PlatformSerializable;

    let activity_id = activity_id.ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "{operation}: no activity entry keys the record of this spend, so it is not \
             broadcast"
        ))
    })?;
    let st_bytes = state_transition.serialize_to_bytes().map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!(
            "{operation}: the transition does not serialize for its record, so it is not \
             broadcast: {e}"
        ))
    })?;
    let journal = match private_contact {
        Some(payment) => Some((
            payment,
            private_document_entries(state_transition).ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "{operation}: the entries this private contact request payment appends do \
                     not read, so it is not broadcast"
                ))
            })?,
        )),
        None => None,
    };
    let redrive = PendingRedrive {
        activity_id,
        anchor,
        nullifiers,
        st_bytes,
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        anchor_height: Some(anchor_recorded_at),
    };
    let mut store = store.write().await;
    match journal {
        Some((payment, entries)) => store.arm_private_contact_payment(
            id,
            redrive,
            payment,
            &entries,
            anchor_recorded_at,
            payment_started.and_then(PaymentStarted::store_position),
        ),
        None => store.arm_redrive(id, redrive),
    }
    .map_err(|e| {
        PlatformWalletError::ShieldedStoreError(format!(
            "{operation}: the record of this spend could not be saved, so it is not broadcast: \
             {e}"
        ))
    })?;
    if let Some(payment_started) = payment_started {
        payment_started.mark();
    }
    Ok(())
}

pub(crate) fn discharge_read_back_private_payments<S: ShieldedStore>(
    store: &mut S,
    persister: &WalletPersister,
    wallet_id: WalletId,
) {
    let mut kept = Vec::new();
    let mut discharged = Vec::new();
    for commitment in persister.take_read_back_private_entries() {
        match store.discharge_private_payment(wallet_id, &commitment) {
            Ok(_) => discharged.push(commitment),
            Err(e) => {
                warn!(
                    error = %e,
                    "a read-back private payment's journal record was not discharged; retried \
                     later"
                );
                kept.push(commitment);
            }
        }
    }
    persister.note_discharged_private_entries(discharged);
    if !kept.is_empty() {
        persister.note_read_back_private_entries(kept);
    }
}

pub(crate) fn private_document_entries(
    state_transition: &StateTransition,
) -> Option<Vec<PrivatePaymentEntry>> {
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;

    let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = state_transition
    else {
        return None;
    };
    let commitments = private_document_commitments(state_transition)?;
    Some(
        commitments
            .into_iter()
            .zip(transition.entries())
            .map(|(commitment, entry)| PrivatePaymentEntry {
                commitment,
                entry_hash: Sha256::digest(entry.as_slice()).into(),
            })
            .collect(),
    )
}

pub(crate) fn private_document_commitments(
    state_transition: &StateTransition,
) -> Option<Vec<[u8; 32]>> {
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;

    let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = state_transition
    else {
        return None;
    };
    if transition.entries().is_empty() {
        return None;
    }
    transition
        .entries()
        .iter()
        .map(|entry| {
            entry
                .as_slice()
                .get(..32)
                .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
        })
        .collect()
}

/// Whether an SDK error is Platform's `NullifierAlreadySpentError` —
/// on a RE-broadcast of our own byte-identical transition this means
/// the ORIGINAL broadcast executed: the nullifiers are consumed by the
/// very spend being re-driven, so it is a success signal (the next scan
/// confirms the notes spent), never a failure.
fn is_nullifier_already_spent(e: &dash_sdk::Error) -> bool {
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;

    let consensus: Option<&ConsensusError> = match e {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(c)) => Some(c),
        dash_sdk::Error::StateTransitionBroadcastError(b) => b.cause.as_ref(),
        _ => None,
    };
    matches!(
        consensus,
        Some(ConsensusError::StateError(
            StateError::NullifierAlreadySpentError(_)
        ))
    )
}

/// Pure outcome classification for one re-broadcast attempt. Extracted
/// from the redrive loop so the arm ORDER — `AlreadyExecuted` must win
/// over the generic consensus-rejection check, since
/// `NullifierAlreadySpent` is itself a consensus error — is pinned by
/// unit tests without needing a broadcast-mockable network seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedriveBroadcastOutcome {
    /// Relay accepted the re-broadcast; the next scan detects a landing.
    Accepted,
    /// `NullifierAlreadySpent`: the ORIGINAL broadcast executed — a
    /// success signal, never a failure.
    AlreadyExecuted,
    /// Any other outcome, a consensus verdict included: the original's
    /// broadcast was ambiguous, so a refusal of the re-broadcast does not
    /// prove it can never execute.
    Inconclusive,
}

fn classify_redrive_broadcast(result: &Result<(), dash_sdk::Error>) -> RedriveBroadcastOutcome {
    match result {
        Ok(()) => RedriveBroadcastOutcome::Accepted,
        Err(e) if is_nullifier_already_spent(e) => RedriveBroadcastOutcome::AlreadyExecuted,
        Err(_) => RedriveBroadcastOutcome::Inconclusive,
    }
}

async fn bump_redrive_attempts_logged<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: &[u8; 32],
) -> u32 {
    match store.write().await.bump_redrive_attempts(id, activity_id) {
        Ok(attempts) => attempts,
        Err(e) => {
            warn!(
                error = %e,
                "redrive: failed to persist the attempt counter; the attempt will be \
                 retried on the next pass"
            );
            0
        }
    }
}

/// Claim one re-broadcast of `redrive`, durably, from the record as it is now,
/// under the store write lock a never-delivered spend's retirement takes
/// ([`ShieldedStore::retire_undelivered_spend`]): the attempt is counted
/// before the broadcast starts, so a retirement after the claim sees it and
/// refuses. A record retired, armed again with other bytes, or out of attempts
/// since `redrive` was read is not claimed, and not broadcast. Returns the
/// attempt count, or `None` when nothing was claimed: a counter that fails to
/// persist claims nothing.
async fn claim_redrive_attempt<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    redrive: &PendingRedrive,
) -> Option<u32> {
    let mut store = store.write().await;
    let live = store.pending_redrives(id).is_ok_and(|current| {
        current.iter().any(|record| {
            record.activity_id == redrive.activity_id
                && record.st_bytes == redrive.st_bytes
                && record.attempts < MAX_REDRIVE_ATTEMPTS
        })
    });
    if !live {
        debug!("redrive: the record was retired or changed since it was read; not re-broadcast");
        return None;
    }
    match store.bump_redrive_attempts(id, &redrive.activity_id) {
        Ok(attempts) if attempts > 0 => Some(attempts),
        Ok(_) => None,
        Err(e) => {
            warn!(
                error = %e,
                "redrive: the attempt could not be counted, so it is not re-broadcast; the next \
                 pass retries"
            );
            None
        }
    }
}

/// Re-broadcast every unresolved ShieldFromIdentity transition for `wallet_id`.
/// These records have no nullifiers or spending anchor, so they must not depend
/// on the note-spend stranded-release pass. Exact-byte retries remain safe even
/// after the ordinary spend attempt budget is exhausted: the fixed identity
/// nonce prevents the same transition from debiting twice, while continuing
/// retries lets a wallet recover after switching away from a failing endpoint.
pub(super) async fn redrive_pending_identity_shields<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    wallet_id: WalletId,
    cancel: &CancellationToken,
) {
    use dpp::serialization::PlatformDeserializableTrusted;
    use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;

    let redrives = match store.read().await.pending_redrives_for_wallet(wallet_id) {
        Ok(redrives) => redrives,
        Err(e) => {
            warn!(error = %e, "identity redrive: guard lookup failed");
            return;
        }
    };
    for (id, redrive) in redrives {
        if cancel.is_cancelled() {
            debug!("identity redrive: pass cancelled; remaining guards wait for the next pass");
            return;
        }
        if !redrive.nullifiers.is_empty()
            || redrive.identity_nonce_finalized
            || redrive.identity_user_abandoned
        {
            continue;
        }
        let state_transition =
            match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
                Ok(state_transition @ StateTransition::ShieldFromIdentity(_)) => state_transition,
                _ => {
                    warn!("identity redrive: unreadable debit; retaining its retry guard");
                    continue;
                }
            };
        let StateTransition::ShieldFromIdentity(identity_transition) = &state_transition else {
            continue;
        };
        let Some(fetched) = cancel
            .run_until_cancelled(IdentityNonceFetcher::fetch(
                sdk,
                identity_transition.identity_id(),
            ))
            .await
        else {
            debug!("identity redrive: pass cancelled during the nonce read");
            return;
        };
        if let Ok(fetched) = fetched {
            let result = {
                let mut store = store.write().await;
                reconcile_identity_shield_nonce(
                    &mut *store,
                    id,
                    redrive.activity_id,
                    fetched.map(|fetcher| fetcher.0),
                    identity_transition.nonce(),
                )
            };
            match result {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    warn!(error = %e, "identity redrive: could not persist nonce finality");
                    continue;
                }
            }
        }
        // A refusal by the protocol gate sends nothing: do not count it. Checked
        // before the live-record check below, so a Stop Retrying that lands while
        // the check waits on the network is seen before anything is sent.
        match cancel
            .run_until_cancelled(
                sdk.ensure_protocol_requirement(shield_from_identity_requirement()),
            )
            .await
        {
            None => {
                debug!("identity redrive: pass cancelled during the protocol check");
                return;
            }
            Some(Err(e)) => {
                debug!(
                    error = %e,
                    "identity redrive: cannot be sent at this protocol version; not counted"
                );
                continue;
            }
            Some(Ok(())) => {}
        }

        // A host recovery decision may have archived this snapshot while the
        // nonce request or the protocol check was in flight. Do not initiate a
        // new broadcast from it.
        // Already submitted network requests cannot be cancelled by this check.
        let still_active = store
            .read()
            .await
            .pending_redrives(id)
            .map(|current| {
                current.iter().any(|record| {
                    record.activity_id == redrive.activity_id
                        && record.st_bytes == redrive.st_bytes
                        && !record.identity_user_abandoned
                        && !record.identity_nonce_finalized
                })
            })
            .unwrap_or(false);
        if !still_active {
            continue;
        }
        if cancel.is_cancelled() {
            debug!("identity redrive: pass cancelled before the re-broadcast");
            return;
        }
        if let Err(e) = state_transition.broadcast(sdk, None).await {
            debug!(error = %e, "identity redrive: original payment remains pending");
        }
        bump_redrive_attempts_logged(store, id, &redrive.activity_id).await;
    }
}

/// Sync-time re-drive for `id`'s armed unconfirmed spends: for each
/// [`PendingRedrive`] whose anchor is still in Platform's `recorded`
/// set and whose attempt budget remains, re-broadcast the stored
/// byte-identical transition (relay-ACK only — the landing itself is
/// detected by the NEXT scan's nullifier reconcile) and classify:
///
/// - accepted / inconclusive → count the attempt; wait for the next scan;
/// - `NullifierAlreadySpent` → the original executed; the next scan
///   confirms — touch nothing;
/// - any other consensus verdict → inconclusive too: a node refusing the
///   re-broadcast does not show that no other node holds the original,
///   whose broadcast was ambiguous, so the notes stay reserved;
/// - pruned anchor / exhausted attempts → leave it to the
///   prune-backstop release pass, which releases the notes once the
///   anchor is pruned and the spend can never execute.
///
/// A record whose transition does not decode is kept, never dropped: it
/// may be the only evidence of a payment that can still execute. Its notes
/// stay reserved until the spend lands or the prune backstop releases them.
///
/// Runs after the scan's spent-note reconcile (a landed spend's record
/// was already dropped by the `mark_spent` hook, so anything still
/// armed here is genuinely unresolved).
pub(super) async fn redrive_pending_spends<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    recorded: &std::collections::HashSet<[u8; 32]>,
    cancel: &CancellationToken,
) {
    use dpp::serialization::PlatformDeserializableTrusted;

    let redrives = match store.read().await.pending_redrives(id) {
        Ok(r) => r,
        Err(e) => {
            warn!(
                error = %e,
                "redrive: pending_redrives failed; skipping subwallet"
            );
            return;
        }
    };
    for redrive in redrives {
        if cancel.is_cancelled() {
            debug!("redrive: pass cancelled; remaining records wait for the next pass");
            return;
        }
        if redrive.nullifiers.is_empty() {
            continue;
        }
        if !recorded.contains(&redrive.anchor) || redrive.attempts >= MAX_REDRIVE_ATTEMPTS {
            continue;
        }
        let st = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
            Ok(st) => st,
            Err(e) => {
                warn!(
                    error = %e,
                    "redrive: stored transition failed to deserialize; keeping the record \
                     without re-broadcasting it (the prune backstop still frees the notes)"
                );
                continue;
            }
        };
        // A kind the network or this SDK does not run yet is refused by the broadcast
        // gate without being sent; check it before claiming an attempt, so local
        // refusals do not use up the record's budget.
        if let Some(requirement) = transition_protocol_requirement(&st) {
            match cancel
                .run_until_cancelled(sdk.ensure_protocol_requirement(requirement))
                .await
            {
                None => {
                    debug!("redrive: pass cancelled during the protocol check");
                    return;
                }
                Some(Err(e)) => {
                    debug!(
                        error = %e,
                        "redrive: the transition cannot be sent at this protocol version; \
                         no attempt claimed"
                    );
                    continue;
                }
                Some(Ok(())) => {}
            }
        }
        let Some(attempts) = claim_redrive_attempt(store, id, &redrive).await else {
            continue;
        };
        let broadcast_result = st.broadcast(sdk, None).await;
        let err_display = broadcast_result
            .as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        match classify_redrive_broadcast(&broadcast_result) {
            RedriveBroadcastOutcome::Accepted => {
                info!(
                    attempts,
                    max = MAX_REDRIVE_ATTEMPTS,
                    "redrive: re-broadcast accepted; the next scan detects the landing"
                );
            }
            RedriveBroadcastOutcome::AlreadyExecuted => {
                // Success signal, but the attempt still counts: the scan
                // normally confirms the landing and drops the record, and
                // if it lags, this arm must not re-broadcast unboundedly
                // on every pass. The cap parks the record for the scan /
                // prune passes to settle.
                info!(
                    attempts,
                    max = MAX_REDRIVE_ATTEMPTS,
                    "redrive: transition already executed on-chain; the next scan confirms \
                     the notes spent"
                );
            }
            RedriveBroadcastOutcome::Inconclusive => {
                debug!(
                    attempts,
                    max = MAX_REDRIVE_ATTEMPTS,
                    error = %err_display,
                    "redrive: re-broadcast inconclusive"
                );
            }
        }
    }
}

/// How [`broadcast_shielded_spend_classified`] waits for an already-broadcast
/// spend's result, mirroring the verifier's classification of the family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpendResultWait {
    /// The family is classified execution-proving (transfer, unshield,
    /// withdrawal): a snapshot outcome is an error.
    ExecutionProved,
    /// The proof only authenticates the affected keys' state at the proof's
    /// block (identity top-up: the spent nullifiers are shared with any
    /// competing spend of the same notes and the credited identity's balance
    /// is a snapshot). Accepted as that snapshot.
    AffectedState,
}

/// A failed note-consuming spend: the error it reports, and whether its
/// transition never left the wallet. Every failure before the broadcast, and
/// every one after a dispatch that may have reached a node, is built from its
/// error alone ([`From`]), with `never_delivered` false.
struct SpendFailure {
    error: PlatformWalletError,
    /// The broadcast proved nothing was delivered
    /// ([`BroadcastDelivery::NeverDelivered`]): nothing holds the transition's
    /// bytes but the wallet, so it can never execute.
    never_delivered: bool,
}

impl From<PlatformWalletError> for SpendFailure {
    fn from(error: PlatformWalletError) -> Self {
        Self {
            error,
            never_delivered: false,
        }
    }
}

/// Broadcast a built shielded spend transition and wait for its proven
/// result, telling a failure whose transition never left the wallet from one
/// that may have reached the network:
///
/// - refused before anything was sent ([`BroadcastDelivery::NeverDelivered`]):
///   [`PlatformWalletError::ShieldedBroadcastFailed`], with
///   [`SpendFailure::never_delivered`] set, so the caller retires the saved
///   record and releases the notes;
/// - any dispatch that may have reached a node falls through to the result
///   wait, which either proves the outcome or leaves it unknown;
/// - any wait failure, a consensus verdict included
///   ([`classify_spend_wait_failure`]):
///   [`PlatformWalletError::ShieldedSpendUnconfirmed`], and the caller leaves
///   the reservations and the saved record in place.
///
/// A spend leaves no artifact as cheaply queryable as the identity row
/// [`broadcast_identity_create`] falls back to, so an unknown outcome is
/// surfaced directly and resolved by the next nullifier sync and the redrive
/// pass.
async fn broadcast_shielded_spend_classified(
    sdk: &Arc<dash_sdk::Sdk>,
    state_transition: &StateTransition,
    operation: &'static str,
    wait: SpendResultWait,
) -> Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure> {
    match broadcast_tracking_delivery(sdk, state_transition).await {
        BroadcastDelivery::Admitted => {}
        BroadcastDelivery::NeverDelivered(e) => {
            return Err(SpendFailure {
                error: definite_broadcast_failure(&e),
                never_delivered: true,
            });
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            warn!(
                operation,
                error = %e,
                "Shielded spend broadcast may have been delivered; falling through to the \
                 result wait"
            );
        }
    }

    let waited = match wait {
        SpendResultWait::ExecutionProved => {
            state_transition
                .wait_for_response_with_metadata::<StateTransitionProofResult>(sdk, None)
                .await
        }
        SpendResultWait::AffectedState => {
            state_transition
                .wait_for_affected_state_with_metadata::<StateTransitionProofResult>(sdk, None)
                .await
        }
    };
    waited
        .map_err(|wait_err| classify_spend_wait_failure(operation, &wait_err))
        .map_err(SpendFailure::from)
}

/// The error a spend whose transition never left the wallet
/// ([`BroadcastDelivery::NeverDelivered`], refused before anything was sent)
/// is reported as: a failed broadcast. Its notes are released. Every
/// broadcast that reached an endpoint waits for its result instead, and
/// reads as unconfirmed when that wait fails.
fn definite_broadcast_failure(e: &dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::ShieldedBroadcastFailed(e.to_string())
}

/// Classify a `wait_for_response` failure for an already-broadcast
/// shielded spend (see [`broadcast_shielded_spend_classified`]): unconfirmed, whatever
/// it is, the notes staying reserved.
fn classify_spend_wait_failure(
    operation: &'static str,
    wait_err: &dash_sdk::Error,
) -> PlatformWalletError {
    warn!(
        operation,
        error = %wait_err,
        rejected = carries_consensus_rejection(wait_err),
        "Shielded spend broadcast but its result is unconfirmed; leaving the note reservations \
         in place"
    );
    PlatformWalletError::ShieldedSpendUnconfirmed {
        operation,
        reason: wait_err.to_string(),
    }
}

/// Helper to clone selection results out from under the store lock.
trait SelectionResultOwned {
    fn into_owned(self) -> (Vec<ShieldedNote>, u64, u64);
}

impl SelectionResultOwned for (Vec<&ShieldedNote>, u64, u64) {
    fn into_owned(self) -> (Vec<ShieldedNote>, u64, u64) {
        let (refs, total, fee) = self;
        let owned: Vec<ShieldedNote> = refs.into_iter().cloned().collect();
        (owned, total, fee)
    }
}

fn payment_address_to_orchard(
    addr: &PaymentAddress,
) -> Result<OrchardAddress, PlatformWalletError> {
    let raw = addr.to_raw_address_bytes();
    OrchardAddress::from_raw_bytes(&raw).map_err(|_| {
        PlatformWalletError::ShieldedBuildError(
            "Failed to convert PaymentAddress to OrchardAddress".to_string(),
        )
    })
}

/// Deserialize an Orchard Note from 115 bytes.
fn deserialize_note(data: &[u8]) -> Option<grovedb_commitment_tree::Note> {
    use grovedb_commitment_tree::{Note, NoteValue, RandomSeed, Rho};

    const SERIALIZED_NOTE_LEN: usize = 43 + 8 + 32 + 32;

    if data.len() != SERIALIZED_NOTE_LEN {
        return None;
    }

    let recipient_bytes: [u8; 43] = data[0..43].try_into().ok()?;
    let recipient = PaymentAddress::from_raw_address_bytes(&recipient_bytes).into_option()?;

    let value_bytes: [u8; 8] = data[43..51].try_into().ok()?;
    let value = NoteValue::from_raw(u64::from_le_bytes(value_bytes));

    let rho_bytes: [u8; 32] = data[51..83].try_into().ok()?;
    let rho = Rho::from_bytes(&rho_bytes).into_option()?;

    let rseed_bytes: [u8; 32] = data[83..115].try_into().ok()?;
    let rseed = RandomSeed::from_bytes(rseed_bytes, &rho).into_option()?;

    Note::from_parts(recipient, value, rho, rseed).into_option()
}

#[cfg(test)]
mod shield_recipient_tests;

#[cfg(test)]
mod redrive_tests;

#[cfg(test)]
mod classify_spend_wait_failure_tests;

#[cfg(test)]
mod shield_input_fetch_error_tests {
    use super::*;
    use dpp::consensus::state::address_funds::AddressNotEnoughFundsError;

    #[test]
    fn live_address_shortfall_maps_to_typed_shield_capacity_error() {
        let sdk_error = dash_sdk::Error::from(AddressNotEnoughFundsError::new(
            PlatformAddress::P2pkh([7; 20]),
            3_623_849_220,
            3_623_849_221,
        ));

        let mapped = map_shield_input_fetch_error(&sdk_error);
        std::assert_matches!(
            &mapped,
            PlatformWalletError::PlatformShieldCapacityExceeded { available, required }
                if *available == 3_623_849_220 && *required == 3_623_849_221);
        assert_eq!(
            mapped.to_string(),
            "Platform shield capacity exceeded: available 3623849220, required 3623849221"
        );
    }
}

#[cfg(test)]
mod reserve_shield_fee_tests {
    use super::*;
    use dpp::version::LATEST_PLATFORM_VERSION;

    fn addr(b: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([b; 20])
    }

    #[test]
    fn loads_fee_onto_smallest_key_input() {
        let mut inputs = BTreeMap::new();
        inputs.insert(addr(2), 5_000_000u64);
        inputs.insert(addr(1), 1_000_000u64);

        let fee = 123_097_600u64;
        let out = reserve_shield_fee_on_input_0(inputs, fee).unwrap();

        assert_eq!(out.get(&addr(1)), Some(&(1_000_000 + fee)));
        assert_eq!(out.get(&addr(2)), Some(&5_000_000));
        assert_eq!(out.values().sum::<u64>(), 6_000_000 + fee);
    }

    #[test]
    fn versioned_fee_keeps_input_zero_valid_and_reserve_tracks_the_fee() {
        let min_input_amount = LATEST_PLATFORM_VERSION
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount;
        let shield_fee = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, LATEST_PLATFORM_VERSION)
            .expect("latest shield fee must be computable");
        let reserve = shield_fee_reserve_credits(LATEST_PLATFORM_VERSION)
            .expect("latest shield fee reserve must be computable");
        let smallest_fee_inclusive_claim = shield_fee
            .checked_add(1)
            .expect("latest shield fee plus one credit must fit");

        assert!(smallest_fee_inclusive_claim >= min_input_amount);
        assert!(reserve >= shield_fee);
        assert!(reserve <= shield_fee.saturating_mul(4));
    }

    #[test]
    fn errors_on_empty_inputs() {
        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        let err = reserve_shield_fee_on_input_0(inputs, 1).unwrap_err();
        std::assert_matches!(err, PlatformWalletError::ShieldedBuildError(_));
    }

    #[test]
    fn errors_on_claim_plus_fee_overflow() {
        let mut inputs = BTreeMap::new();
        inputs.insert(addr(1), u64::MAX);
        let err = reserve_shield_fee_on_input_0(inputs, 1).unwrap_err();
        std::assert_matches!(err, PlatformWalletError::ShieldedBuildError(_));
    }
}

#[cfg(test)]
mod affected_state_result_tests;

#[cfg(test)]
mod record_activity_status_tests;

#[cfg(test)]
mod select_recorded_spends_tests;

#[cfg(test)]
mod token_shielded_transfer_tests;

#[cfg(test)]
mod token_purchase_from_pool_tests;
