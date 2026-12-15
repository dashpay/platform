//! Shielded transaction operations (6 transition types), multi-account.
//!
//! Each operation is a free function taking the
//! (sdk, store, persister, wallet_id, keys, account, …) tuple
//! it needs explicitly. Phase 4d.3 lifted these out of
//! `impl<S> ShieldedWallet<S>` so per-wallet shielded state on
//! `PlatformWallet` can be just the keys map without a wrapper
//! struct.
//!
//! Spends never cross account boundaries — note selection reads
//! only the given account's unspent notes.
//!
//! The six transition types are:
//! - **Shield** (Type 15): transparent platform addresses → shielded pool
//! - **ShieldFromAssetLock** (Type 18): Core L1 asset lock → shielded pool
//! - **Unshield** (Type 17): shielded pool → transparent platform address
//! - **Transfer** (Type 16): shielded pool → shielded pool (private)
//! - **Withdraw** (Type 19): shielded pool → Core L1 address
//! - **IdentityCreateFromShieldedPool** (Type 20): shielded pool → a brand-new Platform identity
//!   funded by a fixed denomination leaving the pool (any excess re-enters as a change note)
//! - **TokenPurchaseFromShieldedPool** (Type 28): shielded pool → a token bought at its direct
//!   purchase price, minted as a note to the wallet's own address in the token's shielded pool
//! - **TokenShieldedTransferWithShieldedFee** (Type 26): the wallet's notes in a token's shielded
//!   pool → an Orchard address in that pool, the fee paid from the credit pool
//! - **TokenUnshieldWithShieldedFee** (Type 27): the wallet's notes in a token's shielded pool →
//!   an identity's token balance, the fee paid from the credit pool

use super::activity::{ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection};
use super::activity_recorder::{
    build_pending_entry, changeset_for_entry, non_zero_memo, with_status, LiveEntryParams,
};
use super::anchor_cache::{fetch_recorded_anchor_set, RecordedAnchorCache};
use super::keys::{AccountViewingKeys, OrchardKeySet};
use super::note_selection::{
    ensure_allowed_denomination, ensure_plan_holds, ensure_positive_amount,
    ensure_spend_kind_active, ensure_token_purchase_count, ensure_token_unshield_amount,
    ensure_withdrawal_amount_in_range, max_token_purchase_fee_notes, select_notes_for_denomination,
    select_notes_with_fee, token_pool_spend_token_actions, ShieldedFeeKind, ShieldedSpendAmount,
    ShieldedSpendKind, ShieldedSpendPlan, TokenPoolSpendKind, SPEND_MIN_ACTIONS,
};
use super::store::{
    PendingRedrive, PrivateContactPayment, PrivatePaymentEntry, ShieldedNote, ShieldedStore,
    SpendContext, SubwalletId,
};
use super::token_pool::{self, reserve_token_notes, TokenNoteReservation, TokenPoolConnection};
use crate::broadcast_outcome::{
    broadcast_tracking_delivery, broadcast_tracking_delivery_checked, broadcast_tracking_endpoint,
    broadcast_was_refused, carries_consensus_rejection, BroadcastDelivery,
};
use crate::changeset::{PlatformWalletChangeSet, ShieldedChangeSet};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::wallet::identity::network::{refuse_keys_the_network_refuses_now, PaymentStarted};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use sha2::{Digest, Sha256};

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::broadcast::{
    identity_top_up_from_shielded_pool_requirement, shield_from_identity_requirement,
    token_purchase_from_shielded_pool_requirement,
    token_shielded_transfer_with_shielded_fee_requirement,
    token_unshield_with_shielded_fee_requirement, transition_protocol_requirement,
    BroadcastStateTransition,
};
use dash_sdk::platform::transition::identity_create_from_shielded_pool::IdentityCreateFromShieldedPool;
use dash_sdk::platform::transition::outcome::{OutcomeEvidence, TransitionOutcome};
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
    build_private_document_create_from_shielded_pool_transition_in_bucket,
    build_shield_from_identity_transition, build_shield_transition,
    build_shielded_transfer_transition, build_shielded_withdrawal_transition,
    build_token_purchase_from_shielded_pool_transition,
    build_token_shielded_transfer_with_shielded_fee_transition,
    build_token_unshield_with_shielded_fee_transition, build_unshield_transition,
    check_unshield_output_address, OrchardProver, ShieldedFeePayer, SpendableNote,
    TokenPoolSpender,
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
///
/// `build_shield_transition` builds an *output-only* bundle with a single
/// output (`build_output_only_bundle`), configured as Orchard's
/// `BundleType::Transactional { flags: SPENDS_DISABLED, bundle_required: false }`.
/// For one output and zero spends, Orchard's `num_actions` is
/// `max(max(0, 1), MIN_ACTIONS) == max(1, 2) == 2`, so the serialized bundle
/// always carries exactly two actions. Consensus prices the flat shielded fee
/// `F = compute_minimum_shielded_fee(actions.len())` from the on-wire action
/// count, so the wallet's fee reservation must use the same count.
const SHIELD_NUM_ACTIONS: usize = 2;

/// Multiplier applied to the versioned minimum shield fee when sizing the
/// planner's input-0 reserve.
///
/// Execution deducts the ACTUAL fee — the GroveDB-metered storage/processing
/// of the note/nullifier writes plus `compute_shielded_verification_fee` —
/// from input 0's post-reallocation residue, and rejects the shield when the
/// residue can't cover it. `compute_minimum_shielded_fee` estimates that
/// actual fee with a flat per-action storage term the client cannot meter
/// itself, so the reserve keeps one extra fee of headroom for metering
/// variance. The reserve is NOT what satisfies the structure gate
/// (`Σ claims ≥ amount + fee`) — `reserve_shield_fee_on_input_0` loads the
/// claimed fee for that — so it needs no allowance beyond metering variance.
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

/// Try to extract a structured `AddressesNotEnoughFundsError` from
/// a broadcast error so the shield path can format a diagnostic
/// that includes Platform's actual per-input view (nonce + balance)
/// rather than just the stringified message.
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

/// Try to extract the per-address `AddressNotEnoughFundsError` that the
/// pre-flight `fetch_inputs_with_nonce` hard balance check raises when a
/// single input is short. Mirrors [`addresses_not_enough_funds`] (the
/// plural broadcast-side variant) so the pre-broadcast failure can carry
/// the same structured `(address, balance, required)` info across the
/// FFI instead of collapsing to an opaque stringified error.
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
///
/// The values are Platform's live per-input view, not the cached planner
/// snapshot. Their `Display` rendering therefore preserves the actionable
/// available/required diagnostic while the typed variant lets the host refresh
/// preflight instead of retrying the stale amount unchanged.
fn map_shield_input_fetch_error(e: &dash_sdk::Error) -> PlatformWalletError {
    match address_not_enough_funds(e) {
        Some(short) => PlatformWalletError::PlatformShieldCapacityExceeded {
            available: short.balance(),
            required: short.required_balance(),
        },
        None => PlatformWalletError::ShieldedBuildError(format!("fetch input nonces: {e}")),
    }
}

/// Format a one-line `addresses_with_info` summary for diagnostics —
/// each entry rendered as `<bech32m_addr>=(nonce <n>, <c> credits)`,
/// matching what the wallet UI shows.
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

/// Queue a shielded changeset on the persister if one is
/// attached. No-op if the changeset is empty or no persister
/// was supplied.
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
///
/// The in-memory `save_activity` MUST happen before the persister queue so
/// the same-session scan deriver's dedupe (which reads the in-memory store)
/// sees this live row and never re-derives a coarser entry over it. A store
/// write failure is logged but does not fail the op — the persister still
/// gets the entry, and the next sync reconciles the in-memory side.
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

/// Extract the serialized Orchard actions a built shielded `StateTransition`
/// leaves in the credit pool, for live activity-entry recording and for the
/// note scan to tell a saved spend's own actions from another spend's
/// (`sync::saved_spend_inputs`).
///
/// Returns `&[]` for any non-shielded variant (none reach the recorder).
/// Each shielded variant's `actions()` comes from its own accessor /
/// methods trait, so the relevant traits are imported locally.
pub(super) fn shielded_actions(st: &StateTransition) -> &[dpp::shielded::SerializedAction] {
    // `actions()` is on each type's accessor trait; Shield exposes `actions`
    // only as a public field on its V0 struct, so match down to that
    // variant for it.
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
        // The credit pool fee bundle only: its change is what the credit pool scan, which
        // confirms activity rows, sees. The token bundle's note sits in the token's shielded
        // pool, which only the token pool scan reads, so counting it would key the entry by a
        // commitment the confirming scan never finds.
        StateTransition::TokenPurchaseFromShieldedPool(t) => t.fee_actions(),
        // The fee bundle only, as for the purchase: the scan that confirms the entry is the
        // credit pool's, and the token bundle's notes are found by the token pool scan.
        StateTransition::TokenShieldedTransferWithShieldedFee(t) => t.fee_actions(),
        StateTransition::TokenUnshieldWithShieldedFee(t) => t.fee_actions(),
        _ => &[],
    }
}

/// Record a live activity entry built from `params` for `id`, writing it
/// to the in-memory `store` and then shipping it to the host persister.
/// Returns the recorded entry so the caller can flip its status later (the
/// status flip re-records by the same `entry.id`, an upsert).
///
/// The in-memory `save_activity` MUST land before the persister queue so
/// the same-session scan deriver's dedupe (which reads the IN-MEMORY store
/// — see `coordinator::derive_activity_into_changeset`) sees this live row
/// and never re-derives a coarser entry that `save_activity` would upsert
/// over it. See [`queue_shielded_activity`].
///
/// Returns `None` (and queues nothing) when the bundle exposes no
/// wallet-visible output cmx — see [`build_pending_entry`].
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
        // Should be unreachable for bundles our own builders produced
        // (they always carry at least one wallet-visible output) — but a
        // silent skip here means the operation leaves no history, so
        // make it loud.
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
///
/// The flip is applied to the CURRENT stored row (read under the same
/// write lock as the save), not the captured pre-broadcast entry: a
/// concurrent scan pass can upgrade the row to `Confirmed` at a real
/// height between broadcast and the result-wait, and rewriting the stale
/// capture would erase that scan-learned height. A row the scan already
/// confirmed WITH a height is chain truth and is left untouched
/// entirely — nothing the result-wait knows can improve on it.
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
///
/// The snapshot shows the spend's nullifiers spent, not which transition
/// spent them. A row that reads `Failed` by the time it arrives was failed on
/// proof that this transition did not execute and never can: the note scan
/// read another transition's action for one of its inputs
/// (`sync::SavedSpendInput`), or its anchor was proven pruned with the scan
/// covering it (`NetworkShieldedCoordinator::release_stranded_spends`). Those
/// are the only writers that fail the row of a spend still waiting for its
/// result, and the snapshot contradicts neither, so the failure stays. The
/// row is read and written under one store guard, so a scan pass cannot fail
/// it in between.
///
/// A row that does not read counts as not proved failed: the write is
/// skipped and the snapshot is accepted, as before. Both writers above run
/// only on the coordinator's file store, whose read of a row cannot fail, so
/// a store whose read can fail never holds a failure this would pass over.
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

/// [`record_activity_status`], which with `keep_failed` also leaves a stored
/// row that reads `Failed` untouched. Returns whether it did.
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
        // `with_status` keeps `base.block_height` when `block_height` is
        // `None`, so a height the scan populated survives the flip.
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

/// Flip the activity row identified by `entry_id` (if present) to
/// `status`, reusing [`record_activity_status`]'s semantics — it re-reads
/// the CURRENT stored row and leaves a scan-`Confirmed`-with-height row
/// untouched. Used by the sync reconcile, which knows only the reservation's
/// stored `activity_id`, not the whole entry. No-op if no such row exists.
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

// -------------------------------------------------------------------------
// Shield: platform addresses -> shielded pool (Type 15)
// -------------------------------------------------------------------------

/// Add the flat shielded fee `fee` to the smallest-key input's claim.
///
/// The Shield fee strategy is `DeductFromInput(0)`, where "input 0" is the
/// BTreeMap-smallest address. Consensus requires the input claims to sum to at
/// least `amount + fee`; the caller's selection claims exactly `amount` and
/// reserves the fee headroom as *unclaimed* balance on input 0, so loading the
/// fee onto that same input both satisfies the `Σ inputs >= amount + fee`
/// structure check and keeps the fee-payer aligned with the fee strategy.
///
/// Errors if `inputs` is empty (no input to carry the fee) or the addition
/// overflows.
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
    /// The address the note is built for.
    address: OrchardAddress,
    /// Raw 43-byte recipient for the activity row (`Some` only for a
    /// third-party recipient).
    counterparty: Option<Vec<u8>>,
    kind: ShieldedActivityKind,
    direction: ShieldedDirection,
}

/// Resolve a shield's Orchard output address and live-activity
/// classification from the optional third-party `recipient`.
///
/// `None` is the internal shield-to-self: the note goes to the
/// account's default address and the live entry is `Shield`/`In` with
/// no counterparty. `Some` pays a THIRD-PARTY address: `Sent`/`Out`
/// with the raw 43-byte address as counterparty — the exact
/// classification the scan deriver produces for an OVK-recovered send
/// to a non-own address, so a restore derives the same row.
///
/// A `Some` address the account's own IVK recognizes (default or any
/// diversified index — the same `diversifier_index` test the scan's
/// `AccountViewingKeys::is_own_recipient` uses) is rejected instead of classified:
/// its note WOULD be spendable here, so it is not a send, and
/// recording it live as `Sent`/`Out` while a restore scan-derives a
/// self-pay row would fork the two histories. Self-shields take the
/// `None` path.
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

    // Reserve the flat shielded fee `F` on top of `amount` in the input
    // claims. Consensus `validate_structure` (rs-dpp) now rejects a Shield
    // unless `Σ inputs >= amount + F`, where
    // `F = compute_minimum_shielded_fee(num_actions)` and `num_actions` is
    // the serialized output-only bundle's action count. That bundle has a
    // single output and spends disabled, so Orchard pads it to exactly
    // SHIELD_NUM_ACTIONS == 2 actions (see the constant doc below). We
    // mirror `note_selection.rs`'s spend-side fee math.
    //
    // The fee is loaded onto the smallest-key input — the `DeductFromInput(0)`
    // fee-strategy payer (input 0 == BTreeMap-smallest address). The caller
    // (`shielded_shield_from_account`) reserves `shield_fee_reserve_credits`
    // (a small multiple of this same versioned fee) of unclaimed headroom on
    // input 0 specifically for this, so `F` always fits within the reserve.
    // Inflating the claim BEFORE the fetch lets the
    // single hard balance check below validate the fee-inclusive claim
    // against the on-chain balance in one shot — no second round-trip and
    // no claim that outruns its balance check.
    let fee = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, sdk.version())
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    let inputs = reserve_shield_fee_on_input_0(inputs, fee)?;

    // Reuse rs-sdk's canonical fetch + hard balance check rather than
    // re-implementing the fetch-and-validate dance. Unlike the old
    // warn-and-proceed path, `fetch_inputs_with_nonce` errors with
    // `AddressNotEnoughFundsError` when any input is short, so we fail
    // before paying the ~30 s Halo 2 proof for a transition drive-abci
    // would reject. It returns the *current* on-chain nonces; we apply
    // a checked increment (the canonical `nonce_inc` uses an unchecked
    // `+ 1`, which would wrap an address at u32::MAX into a replay
    // nonce — bail loudly here instead).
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
        // Encrypt the output under the account's own OVK so the wallet's
        // shielded sync can recover this send (recipient, value, memo)
        // from chain data alone.
        Some(keys.outgoing_viewing_key.clone()),
        sdk.version(),
    )
    .await
    .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

    trace!("Shield credits: state transition built, broadcasting...");
    let network = sdk.network;

    // Live activity. Kind / direction / counterparty were resolved
    // alongside the recipient above (see `resolve_shield_recipient` for
    // why the rows match what a restore's scan derives). Fee = the flat
    // shielded fee reserved above. The visible output cmx is the
    // recipient note (OVK-keyed either way), so the live and scan ids
    // line up.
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

    // What an endpoint's answer says, for the reason an unconfirmed shield
    // reports. A funds shortfall names the claimed inputs beside what the
    // endpoint says Platform sees.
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

    // Broadcast keeping what every dispatch proved, then wait for the
    // verified snapshot of the input addresses (not just a relay ACK). A
    // shield's proof authenticates those addresses as of its block, not this
    // exact shield's execution, so the host sees success only once the
    // snapshot reads every input at or past the nonce this shield signed, and
    // the activity row stays pending until the scan observes the note.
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

/// Broadcast the signed shield `state_transition`, keeping what every
/// dispatch proved ([`broadcast_tracking_delivery`]), wait for its result and
/// settle it ([`settle_shield`]).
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
    let delivery = broadcast_tracking_delivery(sdk, state_transition, None).await;
    // A transition that names no input is no shield from addresses: its
    // result then shows nothing spent, and it settles as unconfirmed.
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
///
/// Only a transition that never left the wallet
/// ([`BroadcastDelivery::NeverDelivered`]: refused before anything was sent)
/// is a failed shield
/// ([`PlatformWalletError::ShieldedBroadcastFailed`]): nothing holds its bytes
/// but the wallet, so it can never execute, its row reads failed and the host
/// may retry. Once a dispatch may have reached a node, every outcome short
/// of a verified result that reads its inputs spent
/// ([`shield_inputs_read_spent`]) is
/// [`PlatformWalletError::ShieldedSpendUnconfirmed`]: a wait that fails, a
/// result that does not show the inputs spent, an endpoint's refusal of the
/// broadcast and a consensus verdict on either call included. The endpoint
/// that sends a verdict is unauthenticated, no proof or quorum signature
/// backs it, and one that kept or forwarded the signed transition can answer
/// with any verdict, while a retry signs a second shield with the inputs'
/// next nonces, and a shield's note can be a recipient's ([`shield_to`]).
///
/// The row stays pending on every outcome but the failed one, a successful
/// one included, as a shield from an identity's does: the result proves the
/// input addresses as of its block, which does not bind this transition or
/// its note. The scan confirms the row when the note commitment appears on
/// chain.
///
/// The shield takes no note reservation and keeps no record of its signed
/// transition. What shows that an unconfirmed one can no longer execute is
/// its inputs' nonces (one of them used by another transition), which
/// nothing reads for it: until then the row stays pending.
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

    // Whatever the wait comes to, the activity row stays Pending: the scan's
    // confirmation pass flips it when the shielded note lands on-chain.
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

/// Whether `snapshot`, the verified result a shield's wait returned, reads
/// every input address of the shield at or past the nonce the shield signed
/// it with (`signed_inputs`), or why it does not.
///
/// The proof behind a shield's result authenticates its input addresses as
/// of the proof's block, not the shield's execution. An address's nonce
/// advances only when a transition signed with that nonce executes, so
/// inputs at or past their signed nonces show those nonces used. A result
/// that is no address snapshot shows nothing of the shield, and one that
/// leaves an input out, proves no state for it or reads it below its signed
/// nonce shows the shield had not executed at that block, whatever the
/// endpoint that returned it claims.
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

// -------------------------------------------------------------------------
// ShieldFromIdentity: identity balance -> shielded pool (Type 21)
// -------------------------------------------------------------------------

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
            // An empty-nullifier redrive is reserved for identity-funded
            // shielding. If it is unreadable or decodes to another transition
            // kind, fail closed because its identity cannot be recovered safely.
            Err(_) if redrive.nullifiers.is_empty() => return Ok(true),
            Ok(StateTransition::ShieldFromIdentity(_)) => {}
            Ok(_) if redrive.nullifiers.is_empty() => return Ok(true),
            _ => {}
        }
    }
    Ok(false)
}

/// Persist the exact signed identity debit before any network request. It is
/// safe to re-broadcast these bytes because their identity nonce is fixed; the
/// same record also blocks the public API from building a second debit while
/// the first outcome is unresolved.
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
                spend_context: None,
                anchor_height: None,
            },
        )
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    Ok(entry.id)
}

/// Shield credits from a Platform identity's balance straight into the shielded
/// pool, with the resulting note assigned to `account`'s default Orchard address
/// (`recipient` `None`) or to a third-party Orchard address.
///
/// Unlike [`shield_to`] there are no transparent inputs, no fee strategy, and no
/// address witnesses: the identity's TRANSFER key signs the whole transition and
/// consensus debits `amount` plus the metered fee (note writes + identity writes)
/// plus the shielded compute fee from the identity balance. `nonce` is fetched
/// from Platform here, so the caller only supplies the identity.
///
/// The activity row records no fee: the exact fee is metered at execution and
/// never returned to the wallet, and `ShieldedActivityEntry::fee` is an exact
/// value (the FFI reports it as such), so the consensus floor must not stand in
/// for it.
///
/// Before broadcast, the bundle must produce a wallet-visible activity entry
/// and the exact signed transition must be persisted. Missing activity or a
/// failed durable guard write aborts the call without broadcasting. Once
/// submitted, remote failure verdicts never authorize building
/// a replacement: an unused nonce can still execute later, and a consumed nonce
/// may belong to this payment. The row stays pending until the scan observes its
/// outputs. Proven nonce finality stops rebroadcasts while retaining the guard.
/// Further calls for the same identity return
/// [`PlatformWalletError::ShieldedIdentityDebitPending`] before building a proof.
///
/// Returns the identity's proven post-debit balance, which requires the
/// identity's own `VerifiedPartialIdentity` proof carrying a balance (the SDK's
/// `ShieldFromIdentity` check); a proof for another identity, one without a
/// balance, or any other result reports `ShieldedSpendUnconfirmed`. That balance
/// proof is an affected-state snapshot: it binds neither this transition nor the
/// created note, so it does NOT confirm the activity row. The row stays `Pending`
/// until the shielded scan observes the note commitments on-chain (the
/// coordinator's confirmation pass), exactly like the ambiguous post-broadcast
/// paths. The caller owns the managed identity and persists the balance
/// (`PlatformWallet::shielded_shield_from_identity`).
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

    // Nodes before the transition's activation reject it, and a rejected debit would
    // stay saved for a retry that can never execute: establish that the network serves
    // it before anything is proved or saved. After the pending-debit check, so a caller
    // offline after a restart still learns about the debit that may execute.
    sdk.ensure_protocol_requirement(shield_from_identity_requirement())
        .await?;

    // A self-shield funded by an identity is its own activity kind so the
    // history shows which identity paid; a third-party recipient stays `Sent`.
    let kind = match kind {
        ShieldedActivityKind::Shield => ShieldedActivityKind::ShieldFromIdentity {
            identity_id: identity_id.to_buffer(),
        },
        other => other,
    };

    // Refuse before the redrive guard is armed or anything is broadcast: consensus
    // refuses a debit the identity cannot cover (amount plus the admission floor)
    // at CheckTx, and a guard armed for a debit that never executes can never be
    // resolved by the scan. The caller's managed identity may be stale, so read the
    // proved balance.
    let fee = compute_shielded_identity_balance_write_fee(2, sdk.version()).map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("compute identity shield fee: {e}"))
    })?;
    let required = amount.saturating_add(fee);
    // A failed read keeps its typed SDK cause; no balance at all is its own refusal.
    let available = IdentityBalance::fetch(sdk, identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(identity_id))?;
    if available < required {
        // Refused before the guard is armed or anything is signed: `NotSent`,
        // unlike the same verdict from Platform after a broadcast.
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required,
            available,
        }
        .before_dispatch());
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
            // Exact fee unknown (metered at execution); see the function docs.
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
            // Unauthenticated verdict: settle it against the proven nonce.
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

    // The proof authenticates the identity's post-debit balance (an affected-state
    // snapshot, not execution evidence). Remote rejection errors are not
    // authenticated and therefore leave the debit unresolved.
    // `wait_for_affected_state` only converts the proof generically, so the variant
    // and the identity are enforced here: only this identity's balance proof is
    // accepted as the post-debit balance.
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
                // The wait-side error envelope is unauthenticated too: settle it
                // against the proven nonce before recording a failure.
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

    // Not confirmed here: the balance proof does not bind this transition or its
    // note, so the row stays `Pending` until the scan's confirmation pass observes
    // the note commitments on-chain (see the function docs).
    info!(
        account,
        credits = amount,
        identity = %identity_id,
        "ShieldFromIdentity admitted with a proven post-debit balance; the activity row \
         awaits on-chain confirmation by the shielded scan"
    );
    Ok(new_balance)
}

/// Whether a proven identity nonce word still leaves `used` available to execute.
/// This is a snapshot, not a promise of non-execution: a relayed transaction can
/// consume an unused nonce after the proof was fetched.
///
/// Platform stores the identity nonce as the highest merged value (the low
/// `IDENTITY_NONCE_VALUE_FILTER` bits) plus a bitmask of the up to
/// `MAX_MISSING_IDENTITY_REVISIONS` values below it that were skipped (bit
/// `position - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES` set means `tip - position`
/// is still missing). `used` is proven unmerged when it lies above the tip, or when it
/// lies within the window below the tip and its missing bit is set. A value older than
/// the window can no longer be told apart from a merged one, so it is treated as
/// possibly used.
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

    /// Above the tip: never merged. At the tip: merged.
    #[test]
    fn tip_comparisons() {
        assert!(
            identity_nonce_proves_unused(0, 1),
            "fresh identity, nonce 1 unused"
        );
        assert!(identity_nonce_proves_unused(5, 6));
        assert!(!identity_nonce_proves_unused(5, 5));
    }

    /// Below the tip within the window: unused only when its missing bit is set.
    #[test]
    fn window_below_tip_reads_the_missing_mask() {
        let tip = 10u64;
        // nonce 8 is two below the tip: position 2.
        assert!(!identity_nonce_proves_unused(tip, 8), "no mask: merged");
        assert!(identity_nonce_proves_unused(tip | missing_bit(2), 8));
        assert!(
            !identity_nonce_proves_unused(tip | missing_bit(3), 8),
            "a different position's bit must not count"
        );
    }

    /// Older than the window: cannot be told apart from merged, so possibly used.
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

/// Map a `ShieldFromIdentity` builder failure. The builder signs with the
/// identity signer, so a structured key-unavailable completion (the reserved
/// marker at position 0 of a `ProtocolError::Generic` payload) can surface
/// here; it is preserved verbatim under [`PlatformWalletError::Sdk`] so the
/// FFI boundary restores code 31 (`ErrorSigningKeyUnavailable`) instead of
/// flattening it into the generic build error. Every other failure keeps the
/// protocol error's own rendering as a `ShieldedBuildError`.
pub(super) fn map_shield_from_identity_build_error(error: ProtocolError) -> PlatformWalletError {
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

    /// A key-unavailable signer completion keeps its structured shape so the
    /// FFI can restore code 31; the marker must sit at position 0.
    #[test]
    fn preserves_signer_key_unavailable_completion() {
        let error = ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}transfer key not in keychain"
        ));
        let mapped = map_shield_from_identity_build_error(error);
        assert!(
            matches!(
                &mapped,
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(s)))
                    if s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
            ),
            "expected the signer completion preserved under Sdk, got {mapped:?}"
        );
    }

    /// Any other builder failure is a build error carrying the protocol
    /// error's own rendering (the SDK wrapper's "Protocol error:" prefix is
    /// not added), including a generic error that merely mentions the marker
    /// mid-string.
    #[test]
    fn stringifies_other_builder_failures() {
        let mapped = map_shield_from_identity_build_error(ProtocolError::Generic(
            "amount must be > 0".to_string(),
        ));
        assert!(
            matches!(
                &mapped,
                PlatformWalletError::ShieldedBuildError(s) if s == "Generic Error: amount must be > 0"
            ),
            "got {mapped:?}"
        );

        let mid_string = map_shield_from_identity_build_error(ProtocolError::Generic(format!(
            "signer failed: {SIGNER_KEY_UNAVAILABLE_PREFIX}not at position 0"
        )));
        assert!(
            matches!(mid_string, PlatformWalletError::ShieldedBuildError(_)),
            "a mid-string marker must not be promoted, got {mid_string:?}"
        );
    }
}

// -------------------------------------------------------------------------
// IdentityTopUpFromShieldedPool: shielded pool -> existing identity (Type 22)
// -------------------------------------------------------------------------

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

/// [`identity_top_up_from_pool`] against a plan, refused as [`transfer_with_plan`] is when it
/// moved.
#[allow(clippy::too_many_arguments)]
pub async fn identity_top_up_from_pool_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    .map(|(result, _)| result)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn identity_top_up_from_pool_with_metadata<
    S: ShieldedStore,
    P: OrchardProver,
>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    // A zero amount is refused before anything asks the network.
    ensure_positive_amount(amount)?;
    // Nodes before the transition's activation reject it: establish that the network
    // serves it before any note is reserved or anything is proved or saved.
    sdk.ensure_protocol_requirement(identity_top_up_from_shielded_pool_requirement())
        .await?;
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);

    // One protocol version selects, checks the plan and builds: the SDK's may move meanwhile.
    let platform_version = sdk.version();
    let (selected_notes, total_input, exact_fee, mut reservation) = reserve_unspent_notes(
        sdk,
        store,
        id,
        amount,
        ShieldedSpendKind::IdentityTopUp,
        expected_plan,
        platform_version,
    )
    .await?;

    info!(
        account,
        credits = amount,
        fee = exact_fee,
        inputs = selected_notes.len(),
        total_input,
        identity = %identity_id,
        "IdentityTopUpFromShieldedPool"
    );

    let mut pending_entry = None;
    let result = async {
        let (spends, anchor, anchor_height) = extract_spends_and_cached_anchor(
            sdk,
            store,
            anchor_cache,
            &selected_notes,
            expected_plan,
        )
        .await?;
        ensure_version_unchanged(sdk, platform_version, expected_plan)?;
        let anchor_bytes = anchor.to_bytes();

        let (state_transition, fee_used) = build_identity_top_up_from_shielded_pool_transition(
            spends,
            identity_id,
            amount,
            &change_addr,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            prover,
            [0u8; 36],
            platform_version,
        )
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        // The fee the builder charged must be the selected one and the one the network applies
        // at the SDK's version now; the same check runs again right before dispatch.
        let dispatch_check = DispatchCheck {
            sdk,
            platform_version,
            fee_kind: ShieldedSpendKind::IdentityTopUp.fee_kind(),
            note_count: selected_notes.len(),
            selected_fee: exact_fee,
            built_fee: fee_used,
            expected_plan,
        };
        dispatch_check.ensure_holds()?;

        pending_entry = record_pending_activity(
            store,
            persister,
            wallet_id,
            id,
            &views,
            LiveEntryParams {
                kind: ShieldedActivityKind::IdentityTopUp {
                    identity_id: identity_id.to_buffer(),
                },
                direction: ShieldedDirection::Out,
                amount,
                fee: Some(fee_used),
                counterparty: Some(identity_id.to_vec()),
                memo: None,
                actions: shielded_actions(&state_transition),
                spent_notes: &selected_notes,
            },
        )
        .await;

        trace!("IdentityTopUpFromShieldedPool: state transition built, saving and broadcasting...");
        // Type 22 is classified affected state: its nullifiers are shared with any
        // competing spend of the same notes and the identity's balance is a
        // snapshot, so the strict wait would reject every success. The snapshot
        // still proves the reserved notes are consumed and authenticates the
        // credited identity's balance; the shield, shield-from-identity and
        // identity-create paths accept the same class of outcome.
        broadcast_shielded_spend_with_redrive_with_metadata(
            sdk,
            &dispatch_check,
            store,
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            "identity top up from shielded pool",
            SpendResultWait::AffectedState,
        )
        .await
    }
    .await;
    // The anchor may have been rejected: make the retry fetch a fresh set.
    // A cache bound to another SDK was not consulted, so it is left alone.
    if result.is_err() {
        if let Some(anchor_cache) = anchor_cache.for_sdk(sdk) {
            anchor_cache.invalidate();
        }
    }

    match result {
        Ok((proof, metadata)) => {
            // Its nullifiers read spent: the outcome owns the notes, which it
            // marks spent.
            reservation.hand_over();
            // The affected-state wait returns the spent nullifiers plus the
            // credited identity as a snapshot at the proof's block. The notes are
            // spent either way; the identity's proven balance is the balance at
            // that block, never derived from the requested amount.
            //
            // The row is confirmed here on purpose. The snapshot cannot tell this
            // top-up apart from a competing spend of the same notes, but only this
            // wallet's spending key can author one and the notes were reserved
            // locally, so spent nullifiers are treated as this transition's
            // execution, the same policy the transfer, unshield and withdrawal
            // paths apply. Until the protocol stores a transition-bound receipt
            // (a follow-up that would make every nullifier-spend family
            // execution-proving), a second device on the same seed can show a
            // confirmed row for a top-up its sibling displaced; immediate
            // confirmation was chosen over a pending row for that edge case.
            // The one exception is a top-up the wallet already proved failed:
            // its row stays failed and it is reported as not executed
            // ([`settle_affected_state_spend`]).
            settle_affected_state_spend(
                store,
                persister,
                wallet_id,
                id,
                &pending_entry,
                &selected_notes,
                "identity top up from shielded pool",
            )
            .await?;
            info!(account, credits = amount, identity = %identity_id, "IdentityTopUpFromShieldedPool broadcast succeeded");
            let proven_balance = match proof {
                StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(proven, _)
                    if proven.id() == identity_id =>
                {
                    Some(proven.balance())
                }
                other => {
                    warn!(
                        account,
                        identity = %identity_id,
                        result = ?other,
                        "IdentityTopUpFromShieldedPool proof did not carry the credited \
                         identity; managed balance left for the next identity refresh"
                    );
                    None
                }
            };
            Ok((proven_balance, metadata))
        }
        Err(failure) => Err(settle_failed_spend(
            store,
            persister,
            wallet_id,
            id,
            &pending_entry,
            reservation,
            "identity top up from shielded pool",
            failure,
        )
        .await),
    }
}

// -------------------------------------------------------------------------
// TokenPurchaseFromShieldedPool: shielded pool -> a token's shielded pool (Type 28)
// -------------------------------------------------------------------------

/// The operation name a token purchase from the shielded pool reports and logs under.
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

/// Refuse a token without a shielded pool, from its configuration in a verified fetch of
/// `data_contract_id`: [`PlatformWalletError::TokenShieldedPoolDisabled`] when the pool is off,
/// [`PlatformWalletError::TokenConfigurationUnavailable`] when the configuration cannot be read.
/// The fetched contract is registered with the SDK's context provider, as the identity-funded
/// token paths do, so the result proof of a transition naming it can be verified.
pub(super) async fn ensure_token_has_shielded_pool(
    sdk: &Arc<dash_sdk::Sdk>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> Result<(), PlatformWalletError> {
    fetch_shielded_pool_token_contract(sdk, data_contract_id, token_contract_position)
        .await
        .map(|_| ())
}

/// [`ensure_token_has_shielded_pool`], handing back the verified contract it read, which holds
/// a token with a shielded pool at `token_contract_position`: for a caller that reads more of
/// that token's configuration and should not fetch the contract twice.
pub(super) async fn fetch_shielded_pool_token_contract(
    sdk: &Arc<dash_sdk::Sdk>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> Result<Arc<DataContract>, PlatformWalletError> {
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
    let contract = Arc::new(contract);
    if let Some(provider) = sdk.context_provider() {
        provider.register_data_contract(Arc::clone(&contract));
    }
    if !has_shielded_pool {
        return Err(PlatformWalletError::TokenShieldedPoolDisabled { token_id });
    }
    Ok(contract)
}

/// Whether a token pool transition signed at `platform_version` binds its token bundle to its
/// fee bundle (from protocol version 15), so it cannot land with another fee bundle. Kept on
/// the spend's token note hold, which the token note sweep settles it by.
pub(super) fn token_bundle_binds_fee_bundle(platform_version: &PlatformVersion) -> bool {
    platform_version
        .dpp
        .methods
        .token_pool_paid_fee_binding
        .is_some()
}

/// The protocol version a token pool transition paying from the credit pool is built and
/// signed at: the network's, which a verified answer shows (`verified_network_version`). From
/// protocol version 15 its token bundle binds the fee bundle's commitment and earlier versions
/// do not, so a transition signed at one is refused at the other; an SDK whose version is not
/// the network's is refused here, before anything is reserved or proved. Without a verified
/// answer (only an SDK that enforces no protocol gate, a mock, gets here with none) the SDK's
/// own version is taken.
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
/// The bought tokens are minted as one note to the account's own default
/// Orchard address in the token's shielded pool, encrypted to the account's
/// keys. The scan of the token's pool finds it once the wallet watches that
/// pool ([`super::token_pool`]), which the manager's purchaser arranges.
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
    // Nodes before the transition's activation reject it: establish that the network
    // serves it, then build and sign at the network's version.
    sdk.ensure_protocol_requirement(token_purchase_from_shielded_pool_requirement())
        .await?;
    ensure_token_has_shielded_pool(sdk, data_contract_id, token_contract_position).await?;
    // Read before the notes are chosen: a spend's anchor must be one of these,
    // and nothing after the version check below may ask the network.
    let (recorded_anchors, anchors_height) = fetch_recorded_anchor_set(sdk).await?;
    let platform_version = token_pool_paid_signing_version(
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )?;
    let max_notes = max_token_purchase_fee_notes(platform_version)
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

    let views = keys.viewing_keys();
    // The bought tokens and the change both go to the account's default
    // address, under the same keys.
    let own_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let token_id = Identifier::from(calculate_token_id(
        &data_contract_id.to_buffer(),
        token_contract_position,
    ));

    // The price is what is selected for, the fee comes on top. The fee bundle
    // spends the selected notes and always carries the change output, so it
    // has `max(selected, 2)` actions, the count the builder prices it at.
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
            None,
            || Ok(()),
            || {
                broadcast_shielded_spend_classified(
                    sdk,
                    &state_transition,
                    TOKEN_PURCHASE_OPERATION,
                    SpendResultWait::AffectedState,
                    || Ok(()),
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

/// Record the pending activity row of the built token purchase
/// `state_transition`, which spends `spent_notes`. The price leaves the wallet
/// for the token, whose id is the counterparty. Only the fee bundle's outputs
/// key the row (`shielded_actions`): its credit pool change, which the scan
/// finds and confirms the row by, is the one output the wallet's scan sees.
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
///
/// An accepted purchase is left pending, never confirmed here: its result is a
/// proof of the token pool's balance, which binds neither its notes nor its
/// tokens ([`ShieldedTokenPurchaseOutcome::Submitted`]). Its notes were handed
/// over when its record was saved ([`save_spend_then_broadcast`]), so they
/// stay reserved, the record stays and the row stays pending, for the scan and
/// the redrive pass to resolve as they resolve an unconfirmed spend. A failure
/// is settled as every note-consuming spend's is ([`settle_failed_spend`]).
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

/// A token purchase from `notes` whose broadcast and result wait end as
/// `outcome`, reserved, recorded pending, saved and settled as
/// [`token_purchase_from_pool`] does from its record on: for tests that drive
/// a settlement without a network or a prover.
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
        None,
        || Ok(()),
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

// -------------------------------------------------------------------------
// Token pool spends paid from the credit pool: a token pool -> the same token pool (Type 26),
// a token pool -> an identity's token balance (Type 27)
// -------------------------------------------------------------------------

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

    /// The operation name the spend reports and logs under.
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
///
/// Errors are the bare diagnostics, so their [`payment_delivery`](PlatformWalletError::payment_delivery)
/// is the variant's own class: a zero amount or a failed store read reads
/// `MaybeSent`, although a preview sends nothing.
/// [`token_pool_spend_preview_for`] reports every failure as `NotSent`.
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
///
/// A preview only reads, so every failure is `NotSent`. One whose variant is
/// otherwise classed possibly sent (a zero amount, a failed store read)
/// arrives wrapped in [`PlatformWalletError::RefusedBeforeDispatch`]: match
/// the diagnostic on [`PlatformWalletError::dispatched_source`], and read
/// delivery and retry from the outer error.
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
    )
    .map_err(PlatformWalletError::before_dispatch)?;
    token_pool_spend_preview(store, id, token_id, kind, amount, platform_version)
        .await
        .map_err(PlatformWalletError::before_dispatch)
}

/// The anchors `token_id`'s shielded pool records, read with a proof.
pub(super) async fn fetch_token_pool_anchor_set(
    sdk: &Arc<dash_sdk::Sdk>,
    token_id: Identifier,
) -> Result<HashSet<[u8; 32]>, PlatformWalletError> {
    Ok(fetch_token_pool_anchor_set_at(sdk, token_id).await?.0)
}

/// [`fetch_token_pool_anchor_set`] with the height the set was proved at.
pub(super) async fn fetch_token_pool_anchor_set_at(
    sdk: &Arc<dash_sdk::Sdk>,
    token_id: Identifier,
) -> Result<(HashSet<[u8; 32]>, u64), PlatformWalletError> {
    let (anchors, metadata) = dash_sdk::query_types::ShieldedAnchors::fetch_with_metadata(
        sdk,
        dash_sdk::query_types::TokenShieldedPoolQuery { token_id },
        None,
    )
    .await?;
    Ok((
        anchors
            .map(|dash_sdk::query_types::ShieldedAnchors(anchors)| anchors.into_iter().collect())
            .unwrap_or_default(),
        metadata.height,
    ))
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
///
/// Waits for the transfer's affected state only: its proof shows its token
/// nullifiers spent, which does not bind this transfer, so an accepted
/// transfer stays pending ([`ShieldedTokenSpendOutcome::Submitted`]).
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

/// A token pool spend paid from the credit pool, to `target`: what
/// [`token_shielded_transfer`] and [`token_unshield`] do.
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
        // Proving takes a while, and the network may have moved past the
        // version this was signed at meanwhile; from protocol version 15 the
        // token bundle must bind the fee bundle, so a transition signed at
        // another version is refused before anything is recorded, saved or
        // sent. The token pool's anchor set is read again first: a verified
        // read, it brings the network version the SDK knows up to date, and
        // it shows the spend's token anchor is still recorded. A version that
        // changes in the moment between this read and the broadcast is
        // refused by Platform at admission, unpaid.
        let token_anchors_now = fetch_token_pool_anchor_set(sdk, token_id).await?;
        if !token_anchors_now.contains(&token_anchor.to_bytes()) {
            return Err(PlatformWalletError::ShieldedNoRecordedAnchor(format!(
                "the shielded pool of token {token_id} no longer records the root this \
                 spend was built on; sync the shielded pools and retry"
            ))
            .into());
        }
        // The fee bundle's anchor too: a write to the credit pool during
        // proving may have pruned it.
        let (credit_anchors_now, _) = fetch_recorded_anchor_set(sdk)
            .await
            .map_err(PlatformWalletError::from)?;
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
                // To one of this account's own addresses only the fee leaves
                // the wallet; the tokens stay in its notes.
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
        // The token notes are held under the record's id from here on, so
        // once this spend has settled the record keeps them held.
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
            None,
            || Ok(()),
            || {
                broadcast_shielded_spend_classified(
                    sdk,
                    &state_transition,
                    operation,
                    SpendResultWait::AffectedState,
                    || Ok(()),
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
///
/// An accepted spend is left pending, never confirmed here
/// ([`ShieldedTokenSpendOutcome::Submitted`]): its fee notes and record stay
/// for the scan and the redrive pass, and its token notes stay held under the
/// record's id. A failure is settled as every note-consuming spend's is
/// ([`settle_failed_spend`]); its token notes are released exactly when that
/// releases the fee notes, that is unless the spend may still be on the
/// network.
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

// -------------------------------------------------------------------------
// PrivateDocumentCreateFromShieldedPool: shielded pool -> entries of a
// private document type's store (Type 29)
// -------------------------------------------------------------------------

/// Append `entries` to the store of the private document type
/// `document_type_name` of `data_contract_id` (`PrivateDocumentCreateFromShieldedPool`,
/// type 29), paying the fee from `account`'s notes, the change going back to
/// the account. Nothing but the fee leaves the pool. Every entry must take the
/// type's `entrySize`, as `platform_encryption::seal_private_document_entry`
/// builds them.
///
/// Waits for the spent nullifiers to be proven before marking the notes
/// spent, and returns the metadata of that proof. `payment_started` is
/// marked right before the transition is broadcast.
///
/// `purpose` says what the entries are for: it names the spend's activity row
/// ([`record_pending_private_document_create`]) and, for a private contact
/// request, the payment its journal records are kept for
/// ([`PrivateDocumentPurpose::journaled_payment`]).
///
/// The entries go to bucket `bucket` of the type when one is named: version 1
/// of the transition, which names the bucket and binds it into the bundle's
/// sighash, from protocol version 16 (the builder refuses it before). `None`
/// builds version 0, which appends to bucket 0, the one store a type without
/// buckets has. The fee, the notes reserved, the saved record and the
/// settlement are the same for both.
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
    bucket: Option<u16>,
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

    // The journal records of a private contact request payment, keyed by
    // these commitments, are discharged here only when the transition never
    // left the wallet.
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
        let (state_transition, fee_used) = match bucket {
            None => build_private_document_create_from_shielded_pool_transition(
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
            ),
            Some(bucket) => build_private_document_create_from_shielded_pool_transition_in_bucket(
                spends,
                data_contract_id,
                document_type_name.to_string(),
                bucket,
                entries,
                &change_addr,
                &keys.full_viewing_key,
                &keys.spend_auth_key,
                anchor,
                prover,
                sdk.version(),
            ),
        }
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
            // Nothing was saved or broadcast.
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
    // Type 29 proves its spent nullifiers as a snapshot, which a competing
    // spend of the same notes shares, as type 22's does: the affected-state
    // wait accepts it (see `identity_top_up_from_pool_with_metadata`).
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
                || Ok(()),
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
        /// The identity sending the request.
        sender: Identifier,
        /// The identity it is to.
        recipient: Identifier,
        /// The request's account reference, when the send handed it over:
        /// with it the payment is journaled, so a restart restores the pair's
        /// reservation without opening the entry.
        account_reference: Option<u32>,
    },
}

impl PrivateDocumentPurpose {
    /// The payment a private contact request's journal records are kept for.
    /// `None` for any other entry, and for a request whose send handed over
    /// no account reference.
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

    /// The kind and counterparty of the spend's activity row: a private
    /// contact request to its recipient, or a private document entry of
    /// `data_contract_id`.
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

/// Record the pending activity row of the built private document create
/// `state_transition`, which spends `spent_notes` and pays `fee`.
///
/// The row names the operation by its `purpose`
/// ([`PrivateDocumentPurpose::activity`]). It is recorded before the
/// broadcast, as every spend's row is: a payment that is then refused keeps
/// its row, as Failed, with its counterparty. Nothing but the fee leaves the
/// pool, so the row's amount is the fee: a host that shows the amount of a
/// row shows what the wallet paid, not zero. Its only outputs are change,
/// which the credit pool scan finds and confirms the row by.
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
    /// The spend's activity entry, recorded pending; it keys its records.
    pending_entry: Option<super::activity::ShieldedActivityEntry>,
    selected_notes: &'a [ShieldedNote],
    reservation: NoteReservation<S>,
    state_transition: StateTransition,
    anchor: [u8; 32],
    /// The proved height of the recorded-anchor set `anchor` was chosen from.
    anchor_height: u64,
    private_contact: Option<PrivateContactPayment>,
    journaled: Option<&'a [[u8; 32]]>,
    payment_started: &'a PaymentStarted,
}

/// Record, save and broadcast a built private document create, then settle
/// its notes and saved record ([`settle_private_document_payment`]).
/// `broadcast` sends the transition and waits for its result: the production
/// flow passes the classified broadcast, a test intercepts it.
///
/// Saved before the broadcast, not after an unconfirmed wait: a process that
/// exits once the node admitted the transition, before the wait returns,
/// still leaves the record a restart restores the request's reservation from,
/// and the redrive resolves. The payment is marked started once the record is
/// saved, with nothing awaited in between, and the notes are handed over only
/// then: a send dropped while the save waits for the store has saved and
/// broadcast nothing, and its guard releases the notes. A save that fails
/// stops the payment before the broadcast.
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
    // The wallet holds the pair before the payment is journaled, beyond its
    // sender identity, until the journal records are discharged.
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
            // Each reservation carries its anchor: a pruned anchor releases it.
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
    /// Hold `payment`'s pair for `commitments`, the entries it appends, on
    /// `persister`. Holds nothing for a payment that is not for a private
    /// contact request.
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

    /// The journal records were saved: the hold stays until they are
    /// discharged.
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
///
/// A payment that executed marks its notes spent; one that may have executed
/// (unconfirmed) keeps them reserved and its saved record, which the redrive
/// pass resolves; one that did not execute releases them, and its record with
/// them. The private payment journal's records of a private contact request
/// payment (`journaled`, its entries' commitments) outlive all of that: they
/// are discharged here only when the transition never left the wallet
/// ([`SpendFailure::never_delivered`]), as nothing else can then execute it,
/// and `payment_started` tells the caller so
/// ([`PaymentStarted::note_never_delivered`]). Otherwise they stay until the
/// entry is read back.
///
/// A transition that never left the wallet has its saved record, keyed by
/// its activity entry's id (`pending_entry`), retired with the journal
/// records in one durable write, under the store lock the redrive pass claims
/// each re-broadcast under ([`NoteReservation::retire_undelivered`]). One
/// whose record a redrive pass claimed a re-broadcast of meanwhile, or that
/// cannot be retired, may leave the wallet after all: it is settled as
/// unconfirmed, keeping its notes, record and journal records.
///
/// A retirement is published at once, with nothing awaited in between: the
/// discharged commitments on `persister` and the never-delivered notice on
/// `payment_started`. The activity row is updated after, so a settlement
/// cancelled while it waits for the store still leaves the pair free.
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
            // Its nullifiers read spent: the outcome owns the notes, which it
            // marks spent. A payment the wallet already proved failed keeps
            // its failed row and is reported as not executed; its journal
            // records and the pair they hold stay, as for any payment that
            // left the wallet.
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
            // It may have executed: the reservation stays, released by sync.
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
                // It may leave the wallet after all: everything stays, as for
                // an unconfirmed payment.
                return Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create from shielded pool",
                    reason: format!(
                        "its broadcast was refused before delivery ({error}), but its saved \
                         transition was claimed for a re-broadcast or could not be retired"
                    ),
                });
            }
            // Published before anything is awaited: retired, nothing can
            // execute it, and a settlement dropped from here on must still
            // leave its pair free.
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
            // It did not execute: the guard owns the notes until they are
            // released, so a drop on the way still releases them.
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
    /// Refused before anything was delivered.
    RefusedBeforeDelivery,
    /// Delivered, its result wait timed out.
    Unconfirmed,
}

/// A private document payment from `notes` whose broadcast ends as `outcome`,
/// saved and settled as the private flow does
/// ([`submit_private_document_payment`]): for tests outside this module that
/// drive a settlement through a contact request's pair.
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
    // Reserved and recorded pending, as the private flow does before it
    // submits.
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

// -------------------------------------------------------------------------
// ShieldFromAssetLock: Core L1 asset lock -> shielded pool (Type 18)
// (orchestrated entry point lives in `wallet/shielded/fund_from_asset_lock.rs`)
// -------------------------------------------------------------------------

// -------------------------------------------------------------------------
// Unshield: shielded pool -> platform address (Type 17)
// -------------------------------------------------------------------------

/// Unshield funds from `account`'s shielded notes to a
/// transparent platform address.
#[allow(clippy::too_many_arguments)]
pub async fn unshield<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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

/// [`unshield`] against a plan, refused as [`transfer_with_plan`] is when it moved.
#[allow(clippy::too_many_arguments)]
pub async fn unshield_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);

    // One protocol version selects, checks the plan and builds: the SDK's may move meanwhile.
    let platform_version = sdk.version();
    // Before any note is reserved or any anchor read: an unshield to an address type this
    // version does not have is not built (dpp says why), so say that rather than a later error.
    check_unshield_output_address(to_address, platform_version)
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    // Reserve against the 2-action floor: Orchard's BundleType::DEFAULT pads single-spend
    // bundles to 2 actions, and the builder prices the fee at spends.len().max(2). Reserving
    // for 1 would under-fee a single-note transition and the builder would reject it locally.
    // Unshield is carved with `compute_shielded_unshield_fee` (the base fee PLUS the flat storage
    // cost of the single `AddBalanceToAddress` write crediting the net to the output address), so
    // reserve against `ShieldedFeeKind::Unshield` — reserving the base fee here would under-fund the
    // address-write cost and the builder would reject the spend (and the built-fee check below
    // would refuse it).
    let (selected_notes, total_input, exact_fee, mut reservation) = reserve_unspent_notes(
        sdk,
        store,
        id,
        amount,
        ShieldedSpendKind::Unshield,
        expected_plan,
        platform_version,
    )
    .await?;

    info!(
        account,
        credits = amount,
        fee = exact_fee,
        inputs = selected_notes.len(),
        total_input,
        "Unshield"
    );

    // From here on an error before the spend's record is saved releases the
    // reservation taken by `reserve_unspent_notes`; once it is saved, only a
    // transition that never left the wallet does (`settle_failed_spend`).
    //
    // `pending_entry` is recorded once the transition is built (so we
    // have its output cmxs) and flipped to Confirmed / Failed in the
    // outer match. It lives outside the async block so the flip can see
    // it. A build failure leaves it `None` and records nothing.
    let mut pending_entry = None;
    let result = async {
        let (spends, anchor, anchor_height) = extract_spends_and_cached_anchor(
            sdk,
            store,
            anchor_cache,
            &selected_notes,
            expected_plan,
        )
        .await?;
        ensure_version_unchanged(sdk, platform_version, expected_plan)?;
        // Capture the recorded anchor before the builder consumes it, so a
        // broadcast-accepted-but-unconfirmed spend can be auto-released once
        // this anchor is pruned from Platform's recorded set.
        let anchor_bytes = anchor.to_bytes();

        // The builder computes and returns the fee authoritatively; `exact_fee` (== the
        // minimum) was already used above for note reservation.
        let (state_transition, fee_used) = build_unshield_transition(
            spends,
            *to_address,
            amount,
            &change_addr,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            prover,
            [0u8; 36],
            platform_version,
        )
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        // The fee the builder charged must be the selected one and the one the network applies
        // at the SDK's version now; the same check runs again right before dispatch.
        let dispatch_check = DispatchCheck {
            sdk,
            platform_version,
            fee_kind: ShieldedSpendKind::Unshield.fee_kind(),
            note_count: selected_notes.len(),
            selected_fee: exact_fee,
            built_fee: fee_used,
            expected_plan,
        };
        dispatch_check.ensure_holds()?;

        // Live activity: a confirmed Unshield is `direction out`,
        // counterparty = the 21-byte serialized PlatformAddress, exact
        // fee = the builder's metered fee.
        pending_entry = record_pending_activity(
            store,
            persister,
            wallet_id,
            id,
            &views,
            LiveEntryParams {
                kind: ShieldedActivityKind::Unshield,
                direction: ShieldedDirection::Out,
                amount,
                fee: Some(fee_used),
                counterparty: Some(to_address.to_bytes()),
                memo: None,
                actions: shielded_actions(&state_transition),
                spent_notes: &selected_notes,
            },
        )
        .await;

        trace!("Unshield: state transition built, saving and broadcasting...");
        broadcast_shielded_spend_with_redrive(
            sdk,
            &dispatch_check,
            store,
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            "unshield",
            SpendResultWait::ExecutionProved,
        )
        .await
    }
    .await;
    // The anchor may have been rejected: make the retry fetch a fresh set.
    // A cache bound to another SDK was not consulted, so it is left alone.
    if result.is_err() {
        if let Some(anchor_cache) = anchor_cache.for_sdk(sdk) {
            anchor_cache.invalidate();
        }
    }

    match result {
        Ok(_) => {
            // It executed: the outcome owns the notes, which it marks spent.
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
            // Broadcast already succeeded; spent-state bookkeeping is
            // best-effort. Surfacing a local write failure as a send
            // failure here would invite duplicate retries — the next
            // note scan reconciles any drift (scan-based spend
            // detection re-marks the note from its on-chain nullifier).
            //
            // No double-spend follows from this downgrade: the
            // authoritative no-reuse guarantee is the on-chain nullifier
            // set, not this local mark. Worst case, before the next note
            // scan runs the note is re-selected and a second spend is
            // built + proven, then rejected at broadcast with a
            // nullifier-already-used error — wasted ~30 s proof, never
            // fund loss. (A restart restores the reservation only while
            // the spend's saved record is still there; the on-chain set
            // protects either way.)
            if let Err(e) = finalize_pending(store, persister, wallet_id, id, &selected_notes).await
            {
                warn!(
                    account,
                    error = %e,
                    "Unshield broadcast succeeded but local spent-state update failed; \
                     will heal on next sync"
                );
            }
            info!(account, credits = amount, "Unshield broadcast succeeded");
            Ok(())
        }
        // A spend that may have reached a node keeps its reservation, its
        // saved record and its `Pending` activity row: a later scan that
        // finds the spend marks the notes spent and flips the row to
        // Confirmed (its id matches), and the saved record restores the
        // reservation after a restart. Releasing the notes would invite
        // re-selecting notes whose nullifiers may already be consumed on
        // chain. Only a spend that failed before its record was saved, or
        // whose transition never left the wallet, releases them.
        Err(failure) => Err(settle_failed_spend(
            store,
            persister,
            wallet_id,
            id,
            &pending_entry,
            reservation,
            "unshield",
            failure,
        )
        .await),
    }
}

// -------------------------------------------------------------------------
// Transfer: shielded pool -> shielded pool (Type 16)
// -------------------------------------------------------------------------

/// Transfer funds privately from `account`'s shielded notes to
/// another Orchard payment address.
#[allow(clippy::too_many_arguments)]
pub async fn transfer<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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

/// [`transfer`], refused with [`PlatformWalletError::ShieldedPlanChanged`] before anything is
/// reserved or built when `expected_plan` is given and its notes no longer select the
/// [`ShieldedSpendPlan::digest`] it names ([`plan_spend`]).
#[allow(clippy::too_many_arguments)]
pub async fn transfer_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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
        || async { Ok(()) },
    )
    .await
}

/// [`transfer_with_plan`], with `once_claimed` run right after the notes are reserved
/// and before anything is built, recorded or sent. The wait for the store
/// that reserving takes can be as long as a scan, so a caller whose
/// permission to spend the account can lapse meanwhile (a tip paid from an
/// identity's account, [`PlatformWallet::send_shielded_tip`]) checks it
/// here, with the notes already its own: an `Err` releases them and is
/// returned, with nothing sent.
///
/// A refusal of the addresses, the note reservation or `once_claimed` is
/// returned through [`PlatformWalletError::before_dispatch`]: `NotSent`, and
/// one whose variant is otherwise classed possibly sent comes wrapped, with
/// its diagnostic at [`PlatformWalletError::dispatched_source`]. A later
/// failure keeps its own class, even one before the build: a failed
/// recorded-anchor fetch is an SDK error, classed possibly sent.
///
/// [`PlatformWallet::send_shielded_tip`]: crate::wallet::platform_wallet::PlatformWallet::send_shielded_tip
#[allow(clippy::too_many_arguments)]
pub(crate) async fn transfer_once_claimed<S, P, C, CFut>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    let views = keys.viewing_keys();
    let id = SubwalletId::new(wallet_id, account);
    // One protocol version selects, checks the plan and builds: the SDK's may move meanwhile.
    let platform_version = sdk.version();
    // Nothing is built, recorded or sent until this block returns, so each
    // of its refusals (an address, the note reservation, `once_claimed`)
    // is proven before the dispatch.
    let (recipient_addr, change_addr, selected_notes, total_input, exact_fee, mut reservation) =
        async {
            let recipient_addr = payment_address_to_orchard(to_address)?;
            let change_addr = default_orchard_address(&views)?;
            // ShieldedTransfer is carved with the base `compute_minimum_shielded_fee`, so
            // reserve against `ShieldedFeeKind::Base`.
            let (selected_notes, total_input, exact_fee, reservation) = reserve_unspent_notes(
                sdk,
                store,
                id,
                amount,
                ShieldedSpendKind::Transfer,
                expected_plan,
                platform_version,
            )
            .await?;
            // A refusal only gives the notes back.
            if let Err(refusal) = once_claimed().await {
                reservation.cancel().await;
                return Err(refusal);
            }
            Ok((
                recipient_addr,
                change_addr,
                selected_notes,
                total_input,
                exact_fee,
                reservation,
            ))
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;

    info!(
        account,
        credits = amount,
        fee = exact_fee,
        inputs = selected_notes.len(),
        total_input,
        "Shielded transfer"
    );

    let mut pending_entry = None;
    let result = async {
        let (spends, anchor, anchor_height) = extract_spends_and_cached_anchor(
            sdk,
            store,
            anchor_cache,
            &selected_notes,
            expected_plan,
        )
        .await?;
        ensure_version_unchanged(sdk, platform_version, expected_plan)?;
        // Capture the recorded anchor before the builder consumes it, so a
        // broadcast-accepted-but-unconfirmed spend can be auto-released once
        // this anchor is pruned from Platform's recorded set.
        let anchor_bytes = anchor.to_bytes();

        // The builder computes and returns the fee authoritatively; `exact_fee` (== the
        // minimum) was already used above for note reservation.
        let (state_transition, fee_used) = build_shielded_transfer_transition(
            spends,
            &recipient_addr,
            amount,
            &change_addr,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            prover,
            memo,
            platform_version,
        )
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        // The fee the builder charged must be the selected one and the one the network applies
        // at the SDK's version now; the same check runs again right before dispatch.
        let dispatch_check = DispatchCheck {
            sdk,
            platform_version,
            fee_kind: ShieldedSpendKind::Transfer.fee_kind(),
            note_count: selected_notes.len(),
            selected_fee: exact_fee,
            built_fee: fee_used,
            expected_plan,
        };
        dispatch_check.ensure_holds()?;

        // Live activity: a confirmed transfer is a `Sent` (direction out),
        // counterparty = the recipient's 43-byte raw Orchard address, memo
        // attached when non-zero.
        pending_entry = record_pending_activity(
            store,
            persister,
            wallet_id,
            id,
            &views,
            LiveEntryParams {
                kind: ShieldedActivityKind::Sent,
                direction: ShieldedDirection::Out,
                amount,
                fee: Some(fee_used),
                counterparty: Some(to_address.to_raw_address_bytes().to_vec()),
                memo: non_zero_memo(&memo),
                actions: shielded_actions(&state_transition),
                spent_notes: &selected_notes,
            },
        )
        .await;

        trace!("Shielded transfer: state transition built, saving and broadcasting...");
        broadcast_shielded_spend_with_redrive(
            sdk,
            &dispatch_check,
            store,
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            "transfer",
            SpendResultWait::ExecutionProved,
        )
        .await
    }
    .await;
    // The anchor may have been rejected: make the retry fetch a fresh set.
    // A cache bound to another SDK was not consulted, so it is left alone.
    if result.is_err() {
        if let Some(anchor_cache) = anchor_cache.for_sdk(sdk) {
            anchor_cache.invalidate();
        }
    }

    match result {
        Ok(_) => {
            // It executed: the outcome owns the notes, which it marks spent.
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
            // Best-effort post-broadcast bookkeeping (see unshield).
            if let Err(e) = finalize_pending(store, persister, wallet_id, id, &selected_notes).await
            {
                warn!(
                    account,
                    error = %e,
                    "Shielded transfer broadcast succeeded but local spent-state update \
                     failed; will heal on next sync"
                );
            }
            info!(
                account,
                credits = amount,
                "Shielded transfer broadcast succeeded"
            );
            Ok(())
        }
        // See `unshield`'s outer match.
        Err(failure) => Err(settle_failed_spend(
            store,
            persister,
            wallet_id,
            id,
            &pending_entry,
            reservation,
            "transfer",
            failure,
        )
        .await),
    }
}

// -------------------------------------------------------------------------
// Withdraw: shielded pool -> Core L1 address (Type 19)
// -------------------------------------------------------------------------

/// Withdraw funds from `account`'s shielded notes to a Core L1 address.
#[allow(clippy::too_many_arguments)]
pub async fn withdraw<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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

/// [`withdraw`] against a plan, refused as [`transfer_with_plan`] is when it moved.
#[allow(clippy::too_many_arguments)]
pub async fn withdraw_with_plan<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let output_script = CoreScript::from_bytes(to_address.script_pubkey().to_bytes());

    // One protocol version selects, checks the plan and builds: the SDK's may move meanwhile.
    let platform_version = sdk.version();
    // The amount is the reserve for Core: `reserve_unspent_notes` refuses it outside the
    // protocol bounds for this Core fee rate before any note is reserved.
    let kind = ShieldedSpendKind::Withdrawal { core_fee_per_byte };
    // Reserve against the 2-action floor: Orchard's BundleType::DEFAULT pads single-spend
    // bundles to 2 actions, and the builder prices the fee at spends.len().max(2). Reserving
    // for 1 would under-fee a single-note transition and the builder would reject it locally.
    // ShieldedWithdrawal is carved with `compute_shielded_withdrawal_fee` (the base fee PLUS the
    // flat Core withdrawal-document storage cost), so reserve against
    // `ShieldedFeeKind::Withdrawal` — reserving the base fee here would under-fund the document
    // cost and the builder would reject the spend (and the built-fee check below would refuse
    // it).
    let (selected_notes, total_input, exact_fee, mut reservation) = reserve_unspent_notes(
        sdk,
        store,
        id,
        amount,
        kind,
        expected_plan,
        platform_version,
    )
    .await?;

    info!(
        account,
        credits = amount,
        fee = exact_fee,
        inputs = selected_notes.len(),
        total_input,
        "Shielded withdrawal"
    );

    // Capture the Core output script bytes for the activity counterparty
    // (the same bytes that fed `output_script` above) before the builder
    // consumes `output_script`.
    let counterparty_script = to_address.script_pubkey().to_bytes();

    let mut pending_entry = None;
    let result = async {
        let (spends, anchor, anchor_height) = extract_spends_and_cached_anchor(
            sdk,
            store,
            anchor_cache,
            &selected_notes,
            expected_plan,
        )
        .await?;
        ensure_version_unchanged(sdk, platform_version, expected_plan)?;
        // Capture the recorded anchor before the builder consumes it, so a
        // broadcast-accepted-but-unconfirmed spend can be auto-released once
        // this anchor is pruned from Platform's recorded set.
        let anchor_bytes = anchor.to_bytes();

        // The builder computes and returns the fee authoritatively; `exact_fee` (== the
        // minimum) was already used above for note reservation.
        let (state_transition, fee_used) = build_shielded_withdrawal_transition(
            spends,
            amount,
            output_script,
            core_fee_per_byte,
            // Consensus pins shielded-withdrawal pooling to Never (validate_structure).
            Pooling::Never,
            &change_addr,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            prover,
            [0u8; 36],
            platform_version,
        )
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        // The fee the builder charged must be the selected one and the one the network applies
        // at the SDK's version now; the same check runs again right before dispatch.
        let dispatch_check = DispatchCheck {
            sdk,
            platform_version,
            fee_kind: kind.fee_kind(),
            note_count: selected_notes.len(),
            selected_fee: exact_fee,
            built_fee: fee_used,
            expected_plan,
        };
        dispatch_check.ensure_holds()?;

        // Live activity: a Withdrawal (direction out), counterparty = the
        // Core output script bytes, exact metered fee.
        pending_entry = record_pending_activity(
            store,
            persister,
            wallet_id,
            id,
            &views,
            LiveEntryParams {
                kind: ShieldedActivityKind::Withdrawal,
                direction: ShieldedDirection::Out,
                amount,
                fee: Some(fee_used),
                counterparty: Some(counterparty_script.clone()),
                memo: None,
                actions: shielded_actions(&state_transition),
                spent_notes: &selected_notes,
            },
        )
        .await;

        trace!("Shielded withdrawal: state transition built, saving and broadcasting...");
        broadcast_shielded_spend_with_redrive(
            sdk,
            &dispatch_check,
            store,
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            "withdraw",
            SpendResultWait::ExecutionProved,
        )
        .await
    }
    .await;
    // The anchor may have been rejected: make the retry fetch a fresh set.
    // A cache bound to another SDK was not consulted, so it is left alone.
    if result.is_err() {
        if let Some(anchor_cache) = anchor_cache.for_sdk(sdk) {
            anchor_cache.invalidate();
        }
    }

    match result {
        Ok(_) => {
            // It executed: the outcome owns the notes, which it marks spent.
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
            // Best-effort post-broadcast bookkeeping (see unshield).
            if let Err(e) = finalize_pending(store, persister, wallet_id, id, &selected_notes).await
            {
                warn!(
                    account,
                    error = %e,
                    "Shielded withdrawal broadcast succeeded but local spent-state update \
                     failed; will heal on next sync"
                );
            }
            info!(
                account,
                credits = amount,
                "Shielded withdrawal broadcast succeeded"
            );
            Ok(())
        }
        // See `unshield`'s outer match.
        Err(failure) => Err(settle_failed_spend(
            store,
            persister,
            wallet_id,
            id,
            &pending_entry,
            reservation,
            "withdraw",
            failure,
        )
        .await),
    }
}

// -------------------------------------------------------------------------
// IdentityCreateFromShieldedPool: shielded pool -> brand-new identity (Type 20)
// -------------------------------------------------------------------------

/// Create a brand-new Platform identity funded directly from `account`'s shielded notes.
///
/// Spends notes covering `denomination` (a member of the versioned exit-denomination set); the whole
/// denomination leaves the pool (`value_balance == denomination` EXACTLY, the ShieldedTransfer
/// exact-equality model) and the metered fee is taken FROM the denomination at execution, so the new
/// identity is created holding `denomination - total_fee`. Any spent value above the denomination
/// re-enters the pool as a single change note to `account`'s default Orchard address.
///
/// `public_keys` is the new identity's key set (each entry is the `IdentityPublicKey` and its
/// `IdentityPublicKeyInCreation` form); `identity_signer` produces each key's proof-of-possession
/// signature over the transition's signable bytes. Authorization is 100% the Orchard proof +
/// per-action spend-auth signatures + binding signature (which commits the derived id + denomination
/// + full key set) + the per-key PoP — there is NO platform identity signature.
///
/// Returns the new identity's id (`double_sha256(sorted nullifiers)`, derived deterministically
/// from the spent notes' nullifiers) together with the proof-verified [`Identity`] returned by the
/// SDK broadcast. The caller registers that `Identity` in its local `IdentityManager` so the host
/// persister emits the row, mirroring the address-funded registration path.
#[allow(clippy::too_many_arguments)]
pub async fn identity_create_from_shielded_pool<S, P, IS>(
    sdk: &Arc<dash_sdk::Sdk>,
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
    // The canonical record of the key set the transition commits to (the binding signature
    // covers it), keyed by `KeyID`: checked here, before anything is reserved or proved, as the
    // keys the admission check below judges are these, and the transition carries their
    // in-creation halves. It is also the defensive fallback if the proof-verified identity comes
    // back with an empty `public_keys()` map, the pattern register_from_addresses uses for its
    // address-funded `put_*` stub.
    let submitted_public_keys = submitted_identity_create_keys(&public_keys)?;
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let num_keys = public_keys.len();

    // Exact-equality model: reserve notes covering the denomination itself (NOT denomination + fee
    // — the fee is metered FROM the denomination at execution). The reservation also gates on
    // `denomination > predicted_fee` so the new identity can't be created with a non-positive
    // balance. Orchard's BundleType::DEFAULT pads single-spend bundles to a 2-action floor.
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

    // From here on an error before the create's record is saved releases the reservation taken
    // above; once it is saved, only a transition that never left the wallet does
    // (`settle_failed_spend`).
    //
    // `pending_entry` is recorded once the bundle is built (so we know the
    // identity id + output cmxs) and flipped to Confirmed / Failed in the
    // outer match; it lives here so the flip can see it. So does
    // `derived_identity_id`, which an unconfirmed create reports.
    let mut pending_entry = None;
    let mut derived_identity_id = None;
    let result = async {
        // Platform's admission rules for the keys, at the protocol version the network proves
        // now, checked before anything is proved, saved or sent: from protocol version 16 it
        // refuses a lasting classical master key. A refusal, the version not being provable
        // included, releases the reservation above and is marked as made before anything was
        // dispatched.
        refuse_keys_the_network_refuses_now(sdk, submitted_public_keys.values()).await?;
        let (spends, anchor, anchor_height) =
            extract_spends_and_cached_anchor(sdk, store, anchor_cache, &selected_notes, None)
                .await?;
        // Capture the recorded anchor before the builder consumes it, so a
        // broadcast-accepted-but-unconfirmed create can be auto-released once
        // this anchor is pruned from Platform's recorded set.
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

        // Live activity: IdentityCreate carries the created identity id.
        // The display amount is the denomination LESS the metered fee (the
        // credits the new identity is created holding); the exact fee is the
        // predicted fee reserved above (the builder meters the same value).
        // The output cmxs are taken from the bundle the transition is built
        // from (the change note re-entering the pool, if any).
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

        // The transition is built once from the PoP-signed keys + bundle params (preserving the
        // per-key signatures); the binding signature already committed `identity_id`, the
        // denomination, and the full key set. It is built before its record is saved, which
        // keeps these exact bytes.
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
    // The anchor may have been rejected: make the retry fetch a fresh set.
    // A cache bound to another SDK was not consulted, so it is left alone.
    if result.is_err() {
        if let Some(anchor_cache) = anchor_cache.for_sdk(sdk) {
            anchor_cache.invalidate();
        }
    }

    match result {
        Ok((identity_id, identity)) => {
            // It executed: the outcome owns the notes, which it marks spent.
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
            // Best-effort post-broadcast bookkeeping (see `unshield`): mark the spent notes so the
            // local balance reflects the exit immediately; any drift heals on the next nullifier
            // sync. The on-chain nullifier set — not this local mark — is the authoritative
            // no-reuse guarantee.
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
        // A create that may have reached a node keeps its reservation, its saved record and its
        // `Pending` activity row (see `unshield`'s outer match), and reports the derived id: the
        // identity may already exist on chain, so the caller holds its registration slot.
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

/// The `IdentityPublicKey` halves of an identity create's keys from the shielded pool, keyed by
/// key id, once each pair is shown to be one key: the in-creation half the transition carries is
/// the same key as the `IdentityPublicKey` half Platform's admission rules are checked against
/// (`IdentityPublicKey::from` the in-creation half equals it), and no key id is used twice, which
/// a map keyed by id would hide. Refused otherwise as
/// [`PlatformWalletError::InvalidIdentityData`], marked as made before anything was dispatched.
fn submitted_identity_create_keys(
    public_keys: &[(IdentityPublicKey, IdentityPublicKeyInCreation)],
) -> Result<BTreeMap<u32, IdentityPublicKey>, PlatformWalletError> {
    let mut submitted = BTreeMap::new();
    for (key, in_creation) in public_keys {
        if IdentityPublicKey::from(in_creation) != *key {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "identity key {} and the key the identity create would carry for it differ; \
                 nothing was spent",
                key.id()
            ))
            .before_dispatch());
        }
        if submitted.insert(key.id(), key.clone()).is_some() {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "identity key id {} is used twice; nothing was spent",
                key.id()
            ))
            .before_dispatch());
        }
    }
    Ok(submitted)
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

/// Save the built identity create `st`'s recovery record durably, then
/// broadcast it and wait for its result ([`save_spend_then_broadcast`],
/// [`broadcast_identity_create`]): the identity create's counterpart of
/// [`broadcast_shielded_spend_with_redrive_with_metadata`].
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
        None,
        || Ok(()),
        || broadcast_identity_create(sdk, st, identity_id, submitted_public_keys),
    )
    .await
}

/// What an identity create is named in the errors its record's save and its
/// settlement report.
const IDENTITY_CREATE_OPERATION: &str = "identity create from shielded pool";

/// Broadcast the built identity create `st`, whose record is already saved
/// ([`save_spend_then_broadcast`]), and wait for its result.
///
/// The broadcast and the result wait are staged separately so the two failure shapes can be
/// told apart:
///   - a transition that never left the wallet ([`BroadcastDelivery::NeverDelivered`]: refused
///     before anything was sent) can never execute, so its record is retired and its notes are
///     released ([`SpendFailure::never_delivered`]);
///   - every other failure may have delivered it. With a node known to hold it, it falls
///     through to the result wait at that node, and a wait that fails falls back to fetching
///     the identity there by its pre-derived id before the create is reported unconfirmed
///     ([`PlatformWalletError::ShieldedBroadcastUnconfirmed`]), its notes and record kept.
///     With none known, nothing is read and it is reported unconfirmed at once (see below). That includes a `StateTransitionBroadcastError` with a
///     consensus `cause`: the endpoint that reports it is unauthenticated, no proof or quorum
///     signature backs it, and one that kept or forwarded the transition can answer with any
///     verdict. It also includes cause-less ones, as DAPI encodes its own wait-side failures
///     (timeouts, internal errors) that way.
///
///   - a wait that fails, with the identity not found, at the node a dispatch showed holds the
///     transition ([`broadcast_tracking_endpoint`]), is judged by proven reads at that node
///     ([`probe_identity_create`]): its nullifiers all spent and its identity absent at or above
///     the height they were spent by is
///     [`PlatformWalletError::ShieldedIdentityCreateInputsConsumed`]: it can never execute and
///     did not create its identity. Its notes, record and pending row are kept as for an
///     unconfirmed create ([`settle_failed_spend`]): the report describes what the reads proved,
///     not what history shows, and the scan may still confirm the row from the outputs the paid
///     failure path appends. Its paid failure path spends every nullifier it carries. For a
///     create of two or more notes, this wallet's notes spent by another transition (another
///     device with the same keys) read the same; a single-note create also publishes the
///     nullifier of the dummy action that pads it, which no other transition spends, so such a
///     spend leaves it [`IdentityCreateProbe::Unknown`] (unconfirmed).
///
/// Every read after the broadcast names the transition (its hash, its nullifiers, its identity
/// id), so with a node known to hold it each goes only to that node, through an SDK scoped to it.
/// With none known (a dispatch that timed out, or went through the shared SDK), nothing is read
/// about it: it is reported unconfirmed at once, and the sync-time pass resolves it.
///
/// Nothing here reports a failed create once a dispatch may have reached a node, unless proven
/// reads show it can no longer execute: a create reported failed while it may still execute is
/// the orphaned-identity hazard this staging exists to avoid.
async fn broadcast_identity_create(
    sdk: &Arc<dash_sdk::Sdk>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_public_keys: BTreeMap<u32, IdentityPublicKey>,
) -> Result<(Identifier, Identity), SpendFailure> {
    let (delivery, endpoint) = broadcast_tracking_endpoint(sdk, st).await;
    match delivery {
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
    await_identity_create(
        sdk,
        endpoint.as_ref(),
        st,
        identity_id,
        submitted_public_keys,
    )
    .await
}

/// Wait for the result of the identity create `st`, broadcast and possibly delivered
/// ([`broadcast_identity_create`]). `endpoint` is the node known to hold it, if any: every read
/// goes only there. With none known, nothing is read and the create is unconfirmed.
async fn await_identity_create(
    sdk: &Arc<dash_sdk::Sdk>,
    endpoint: Option<&dash_sdk::sdk::Address>,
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
    // Each read names the transition, so another node must not see it: with no node known to
    // hold it, none is made.
    let Some(endpoint) = endpoint else {
        warn!(
            derived_id = %identity_id,
            "IdentityCreateFromShieldedPool: no node is known to hold the transition; reporting \
             it unconfirmed without reading its result"
        );
        return Err(unconfirmed(
            "no node is known to hold the transition, so its result was not read".to_string(),
        ));
    };
    // The node known to hold the transition answers every read about it. A fresh scoped copy
    // per read: a node a failed read banned is banned only in that read's copy.
    let reader = || Arc::new(sdk.scoped_to_address(endpoint.clone()));

    // An identity-create-from-shielded-pool proof authenticates the spent
    // nullifiers and resulting identity as a snapshot; it cannot bind the
    // complete Orchard request, so accept the affected-state outcome.
    let proof_result = match st
        .wait_for_affected_state::<StateTransitionProofResult>(&reader(), None)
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
            // Fetch the identity directly. The id is committed in the sighash and derived
            // deterministically from the spent nullifiers, so if the transition landed the row
            // is queryable. A freshly-included identity can take a moment to index on the DAPI
            // node we hit, so retry a few times with a short, fixed backoff before concluding
            // it's truly absent: long enough to ride out routine indexing/replica lag, short
            // enough not to wedge the caller's UI for minutes.
            let found = match fetch_identity_with_retries(reader, identity_id).await {
                Some(identity) => Some(identity),
                // Not found: proven reads at its node tell a create that can no longer execute
                // from an unknown outcome.
                None => match probe_identity_create(&reader(), st, identity_id).await {
                    IdentityCreateProbe::Created(identity) => Some(identity),
                    IdentityCreateProbe::InputsConsumed { consumed_by_height } => {
                        warn!(
                            derived_id = %identity_id,
                            consumed_by_height,
                            error = %wait_err,
                            "IdentityCreateFromShieldedPool: every nullifier proven spent and identity \
                             proven absent; the create can no longer execute"
                        );
                        return Err(SpendFailure::from(
                            PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
                                identity_id,
                                consumed_by_height,
                                reason: wait_err.to_string(),
                            },
                        ));
                    }
                    IdentityCreateProbe::Unknown => None,
                },
            };
            return match found {
                Some(mut identity) => {
                    info!(
                        derived_id = %identity_id,
                        "IdentityCreateFromShieldedPool: result confirmation failed but the \
                         identity was found on chain by its derived id; treating as success"
                    );
                    // Same defensive empty-`public_keys` fill as the proven-result path below,
                    // so downstream auth-key checks see the committed key set immediately.
                    if identity.public_keys().is_empty() {
                        identity.set_public_keys(submitted_public_keys);
                    }
                    Ok((identity.id(), identity))
                }
                // The saved record resolves it: the sync-time pass re-checks the nullifiers,
                // then re-broadcasts this byte-identical transition up to
                // MAX_REDRIVE_ATTEMPTS times.
                None => Err(unconfirmed(wait_err.to_string())),
            };
        }
    };

    // Pull the verified `Identity` out of the proof result. The expected variant is
    // `VerifiedIdentityWithShieldedNullifiers`; if drive-abci ever returns a different one the
    // broadcast still SUCCEEDED, so we don't turn it into a failed create: we synthesize the
    // identity from the derived id + submitted keys (the binding signature committed both) and
    // warn, so the local row is still created.
    let identity = match proof_result {
        StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(
            mut identity,
            _nullifiers,
        ) => {
            // The proof-verified id is authoritative: it's recomputed from the proven nullifier
            // set, while `identity_id` was derived pre-broadcast. They should match (the derived
            // id is committed in the sighash), but trust the verified one.
            if identity.id() != identity_id {
                warn!(
                    derived_id = %identity_id,
                    verified_id = %identity.id(),
                    "IdentityCreateFromShieldedPool: derived id differs from proof-verified id; \
                     using the proof-verified id"
                );
            }
            // Defensive: a proof result can hand back an identity whose `public_keys` map is
            // empty. Fill it from the submitted set so downstream auth-key checks see the keys
            // immediately without waiting for the next identity-fetch round (the transition
            // committed exactly these keys, so id reproducibility is preserved).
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
            // The create executed. An identity that cannot be synthesized leaves it
            // unconfirmed, its notes and record kept for the next sync, never failed.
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

/// Number of times [`identity_create_from_shielded_pool`] re-fetches the new identity by its
/// derived id after a post-broadcast result-confirmation failure, before declaring the broadcast
/// unconfirmed.
const IDENTITY_CREATE_FETCH_RETRIES: usize = 4;

/// Fixed backoff between identity fetch attempts. Four attempts ~3 s apart (~9 s of fetch window
/// total) is enough to ride out routine DAPI indexing / replica lag for a freshly-included identity
/// without wedging the caller's UI for minutes.
const IDENTITY_CREATE_FETCH_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// Fetch an identity by id with a few fixed-interval retries.
///
/// Used only on the ambiguous post-broadcast path: the result-proof fetch failed, so we don't know
/// whether the transition executed. The identity id is derived deterministically from the spent
/// notes' nullifiers and committed in the transition sighash, so a successful fetch is positive
/// proof the transition landed. Returns `Some(identity)` on the first hit, or `None` if every
/// attempt comes back empty or errors (transport hiccup, not-yet-indexed, …) — the caller then
/// surfaces `ShieldedBroadcastUnconfirmed` rather than a hard failure.
///
/// `sdk` gives the SDK for each attempt: with a node known to hold the create, a fresh copy
/// scoped to it, so a transport failure that bans the node in one attempt's copy does not end
/// the later attempts.
async fn fetch_identity_with_retries(
    sdk: impl Fn() -> Arc<dash_sdk::Sdk>,
    identity_id: Identifier,
) -> Option<Identity> {
    use dash_sdk::platform::Fetch;

    for attempt in 0..IDENTITY_CREATE_FETCH_RETRIES {
        match Identity::fetch(&sdk(), identity_id).await {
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
        // Skip the trailing sleep after the final attempt — nothing follows it.
        if attempt + 1 < IDENTITY_CREATE_FETCH_RETRIES {
            tokio::time::sleep(IDENTITY_CREATE_FETCH_RETRY_DELAY).await;
        }
    }
    None
}

/// What proven reads show about a shielded identity create (Type 20) whose outcome is not known.
#[derive(Debug)]
enum IdentityCreateProbe {
    /// The identity exists: the create executed.
    Created(Identity),
    /// Every nullifier the create spends is spent at or before `consumed_by_height`, and its
    /// identity is proven absent at a height at or above it: the create can no longer execute,
    /// and did not create the identity. The reads do not show what spent the notes: Platform's
    /// paid failure path for a Type 20 (a key-state check that fails in the block) does, and, for
    /// a create of two or more notes, so does another transition spending the same notes (another
    /// device with this wallet's keys). A single-note create also carries the nullifier of the
    /// dummy action that pads it, which no other transition spends, so it reads as
    /// [`Self::Unknown`] after such a spend.
    InputsConsumed { consumed_by_height: u64 },
    /// The reads prove neither: a read failed, a nullifier is still free, or the identity read
    /// is older than the height the nullifiers were spent by.
    Unknown,
}

/// Read, with proofs, whether the identity create `st` can still execute
/// ([`dash_sdk::Sdk::state_transition_outcome`]), then whether its identity `identity_id`
/// exists, and judge the two ([`judge_identity_create_reads`]). The outcome is read first: a
/// nullifier spent at height `h` proves the create cannot execute after `h`, so only an identity
/// read at or above `h` that misses the identity shows it never created it. An SDK that does not
/// verify proofs gets no outcome, so the probe is [`IdentityCreateProbe::Unknown`] there.
///
/// `sdk` must send its requests only to a node that already holds the transition
/// ([`dash_sdk::Sdk::scoped_to_address`]): the reads name its nullifiers and its identity.
async fn probe_identity_create(
    sdk: &dash_sdk::Sdk,
    st: &StateTransition,
    identity_id: Identifier,
) -> IdentityCreateProbe {
    let outcome = sdk
        .state_transition_outcome(st, OutcomeEvidence::default())
        .await;
    let identity = Identity::fetch_with_metadata(sdk, identity_id, None)
        .await
        .map(|(identity, metadata)| (identity, metadata.height));
    if let Err(e) = &outcome {
        debug!(derived_id = %identity_id, error = %e, "identity create outcome read failed");
    }
    if let Err(e) = &identity {
        debug!(derived_id = %identity_id, error = %e, "identity create identity read failed");
    }
    judge_identity_create_reads(outcome, identity)
}

/// Judge an identity create by its transition's proven `outcome` and the proven read of its
/// identity, taken after it: the identity and the height it was read at.
fn judge_identity_create_reads(
    outcome: Result<TransitionOutcome, dash_sdk::Error>,
    identity: Result<(Option<Identity>, u64), dash_sdk::Error>,
) -> IdentityCreateProbe {
    match (outcome, identity) {
        (_, Ok((Some(identity), _))) => IdentityCreateProbe::Created(identity),
        (
            Ok(TransitionOutcome::ExecutedOrSuperseded { consumed_by_height }),
            Ok((None, read_at)),
        ) if read_at >= consumed_by_height => {
            IdentityCreateProbe::InputsConsumed { consumed_by_height }
        }
        (
            Ok(
                TransitionOutcome::ExecutedOrSuperseded { .. }
                | TransitionOutcome::CannotExecute(_)
                | TransitionOutcome::StillPossible { .. },
            )
            | Err(_),
            Ok((None, _)) | Err(_),
        ) => IdentityCreateProbe::Unknown,
    }
}

// -------------------------------------------------------------------------
// Internal helpers (free fns)
// -------------------------------------------------------------------------

/// Convert `keys`'s default `PaymentAddress` to an `OrchardAddress`.
pub(super) fn default_orchard_address(
    keys: &AccountViewingKeys,
) -> Result<OrchardAddress, PlatformWalletError> {
    payment_address_to_orchard(&keys.default_address)
}

/// Checkpoint depths probed for a Platform-recorded anchor. Kept equal to the
/// commitment tree's `max_checkpoints` retention (the store is opened with
/// `100` — see `PlatformWalletManager`) so the probe reaches every checkpoint
/// the tree still holds and no further: deeper checkpoints are pruned, so
/// probing past this bound is wasted work. Coupled by convention — if that
/// retention changes, update this in lockstep.
const MAX_ANCHOR_PROBE_DEPTH: usize = 100;

/// Extract `SpendableNote` structs with Merkle witnesses and an anchor
/// Platform has recorded.
///
/// A shielded spend's proof is accepted only if its anchor is a
/// commitment-tree root Platform recorded (`validate_anchor_exists`).
/// Platform records one anchor per block, but an index-chunk sync routinely
/// leaves the wallet's tree mid-block, so the depth-0 (current) root is
/// frequently a value Platform never recorded — building against it
/// unconditionally is what made such spends fail and never land.
///
/// This obtains Platform's recorded anchor set — from `anchor_cache` when it
/// holds a usable one, otherwise fetched (outside the store lock) — then
/// selects the shallowest checkpoint depth whose root is in that set — depth 0
/// being the fully-synced fast path — witnessing every note at that same depth
/// so the anchor and the authentication paths agree (the builder derives the
/// anchor from the witnesses via `MerklePath::root`, so a per-note disagreement
/// would surface downstream as `AnchorMismatch`). When no probed depth has a
/// recorded root it returns the retryable
/// [`PlatformWalletError::ShieldedNoRecordedAnchor`] rather than broadcasting a
/// spend Platform is guaranteed to reject.
///
/// Returns the proved height of the recorded anchor set the anchor was chosen
/// from too: the anchor was in the set at that height, so a set proved at or
/// above it that lacks the anchor shows it pruned rather than newer.
///
/// A spend checked against a confirmed plan (`expected_plan`) never reuses a cached set: the
/// fetch is the verified answer that teaches the SDK the network's current protocol version
/// before the plan's version check runs. A set cached under an earlier version would let the
/// spend build at the version, and so the fee, the plan was confirmed at after the network
/// had already moved to another fee schedule.
async fn extract_spends_and_cached_anchor<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    notes: &[ShieldedNote],
    expected_plan: Option<&[u8; 32]>,
) -> Result<(Vec<SpendableNote>, Anchor, u64), PlatformWalletError> {
    // Nothing selected — fail before the network round-trip.
    if notes.is_empty() {
        return Err(PlatformWalletError::ShieldedBuildError(
            "no spendable notes selected — anchor undefined".to_string(),
        ));
    }

    // A cache bound to another SDK, or one that cannot reuse a set now (a
    // zero TTL, or a provider reporting no policy revision), is skipped
    // without reading the tree size for it, and so is any cache for a
    // plan-checked spend.
    let Some(anchor_cache) = anchor_cache
        .for_sdk(sdk)
        .filter(|anchor_cache| expected_plan.is_none() && anchor_cache.can_reuse())
    else {
        return extract_spends_and_recorded_anchor(sdk, store, notes).await;
    };
    select_spends_with_anchor_cache(store, anchor_cache, notes, || async {
        Ok(fetch_recorded_anchor_set(sdk).await?)
    })
    .await
}

/// [`extract_spends_and_cached_anchor`]'s anchor-set sourcing, with the network fetch
/// injected so the cache policy is testable without an SDK.
///
/// 1. If the store lock is free and `anchor_cache` holds a set that is younger
///    than its TTL and was fetched at the tree's current size, probe against
///    it under that one read guard. A selection, or any error other than
///    `ShieldedNoRecordedAnchor`, is final — no network round trip.
/// 2. Otherwise (no usable set, the lock is contended, or the cached set
///    covers none of the checkpoints) `fetch` a fresh set OUTSIDE the store
///    lock, record it in the cache when the pre-fetch tree size was read,
///    and probe against it.
///
/// See [`RecordedAnchorCache`] for why a cached set selects the same anchor a
/// fresh fetch from an equally current node would.
async fn select_spends_with_anchor_cache<S, F, Fut>(
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    notes: &[ShieldedNote],
    fetch: F,
) -> Result<(Vec<SpendableNote>, Anchor, u64), PlatformWalletError>
where
    S: ShieldedStore,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(HashSet<[u8; 32]>, u64), PlatformWalletError>>,
{
    // `try_read`, not `read().await`: when a writer (a sync's append or
    // commit, another spend) holds the store, waiting here would serialize the lock wait in front of the fetch below, which
    // otherwise overlaps it. A contended lock simply takes the fetch path
    // and leaves the cache untouched (no pre-fetch tree size to pin).
    let tree_size_before_fetch = match store.try_read() {
        Ok(guard) => match guard.tree_size() {
            Ok(tree_size) => {
                if let Some((recorded, height)) = anchor_cache.get(tree_size) {
                    match select_recorded_spends(&*guard, notes, &recorded) {
                        Err(PlatformWalletError::ShieldedNoRecordedAnchor(_)) => {
                            debug!(
                                tree_size,
                                "cached recorded-anchor set covers no checkpoint; refetching"
                            );
                        }
                        selected => {
                            return selected.map(|(spends, anchor)| (spends, anchor, height))
                        }
                    }
                }
                Some(tree_size)
            }
            Err(e) => {
                debug!(error = %e, "tree_size unavailable; skipping the recorded-anchor cache");
                None
            }
        },
        Err(_) => None,
    };

    // Fetch the recorded anchor set OUTSIDE the store lock so the network
    // round-trip doesn't serialize with other store users, and so the lock is
    // held only for the mutually-consistent depth/witness probe below.
    let fetch_started = anchor_cache.stamp();
    let (recorded, height) = fetch().await?;
    let recorded = Arc::new(recorded);
    if let Some(tree_size) = tree_size_before_fetch {
        anchor_cache.insert(Arc::clone(&recorded), fetch_started, tree_size, height);
    }

    // Hold a single read lock across the whole probe so the checkpoint depths
    // and the per-note witnesses stay mutually consistent: a concurrent sync
    // checkpointing mid-probe would otherwise shift the depth indices out from
    // under us.
    let store = store.read().await;
    select_recorded_spends(&*store, notes, &recorded)
        .map(|(spends, anchor)| (spends, anchor, height))
}

/// [`extract_spends_and_cached_anchor`] without the cache: always fetches the
/// recorded anchor set. Same selection and the same returned proved height.
async fn extract_spends_and_recorded_anchor<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    notes: &[ShieldedNote],
) -> Result<(Vec<SpendableNote>, Anchor, u64), PlatformWalletError> {
    // Nothing selected — fail before the network round-trip.
    if notes.is_empty() {
        return Err(PlatformWalletError::ShieldedBuildError(
            "no spendable notes selected — anchor undefined".to_string(),
        ));
    }

    // Fetch the recorded anchor set OUTSIDE the store lock so the network
    // round-trip doesn't serialize with other store users, and so the lock is
    // held only for the mutually-consistent depth/witness probe below.
    let (recorded, height) = fetch_recorded_anchor_set(sdk).await?;

    // Hold a single read lock across the whole probe so the checkpoint depths
    // and the per-note witnesses stay mutually consistent: a concurrent sync
    // checkpointing mid-probe would otherwise shift the depth indices out from
    // under us.
    let store = store.read().await;
    select_recorded_spends(&*store, notes, &recorded)
        .map(|(spends, anchor)| (spends, anchor, height))
}

/// Pick the shallowest checkpoint depth whose tree root is in `recorded`,
/// witnessing every note at that depth. Pure (no SDK, no async), so the depth
/// walk can be unit-tested against a real commitment tree.
///
/// Depth 0 is the current tree state (the fully-synced fast path). Deeper
/// checkpoints are older and hold strictly fewer positions, so the probe stops
/// as soon as a selected note is no longer witnessable at a depth — no deeper
/// checkpoint could contain it. Returns
/// [`PlatformWalletError::ShieldedNoRecordedAnchor`] when no probed depth has a
/// recorded root (a clean, retryable outcome — nothing is broadcast).
fn select_recorded_spends<S: ShieldedStore>(
    store: &S,
    notes: &[ShieldedNote],
    recorded: &HashSet<[u8; 32]>,
) -> Result<(Vec<SpendableNote>, Anchor), PlatformWalletError> {
    use grovedb_commitment_tree::ExtractedNoteCommitment;

    // Deserialize each note and decode its commitment ONCE — both are
    // independent of the checkpoint depth, so hoisting them out of the probe
    // keeps the depth walk cheap (each probed depth only re-witnesses).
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

    // Build every selected note's `SpendableNote` plus the shared anchor at a
    // single checkpoint `depth`.
    //
    // `strict` (depth 0 only): a note no checkpoint covers yet (`Ok(None)`) is
    // `ShieldedMerkleWitnessUnavailable`, which the next sync's checkpoint
    // resolves; a store failure (`Err`: an unreadable store, a poisoned
    // mutex, a position the tree does not hold, a tree that cannot produce a
    // path for a covered position) is
    // `ShieldedStoreError`, which no sync repairs. At depth > 0, `Ok(None)`
    // means the note post-dates
    // this older checkpoint, so the depth is unusable — return `Ok(None)` and
    // let the caller stop probing deeper; a genuine store `Err` (poisoned mutex,
    // IO, tree corruption) is logged — the probe would otherwise discard the
    // message — and likewise treated as an unusable depth rather than aborting,
    // so a transient read can't strand a spend a shallower depth already
    // covered. An anchor disagreement across notes is always a hard error (the
    // spend builder would reject it downstream).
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
                        "no checkpoint of the commitment tree covers the note at position {position} yet; \
                         try again after the next shielded sync, which checkpoints the tree"
                    )));
                }
                Err(e) if strict => {
                    return Err(PlatformWalletError::ShieldedStoreError(format!(
                        "witness for the note at position {position}: {e}"
                    )));
                }
                // depth > 0: the note isn't witnessable at this older checkpoint
                // (appended after it, or the depth doesn't exist).
                Ok(None) => return Ok(None),
                // depth > 0: a genuine store failure. Log it so the operator sees
                // it (the anchor probe otherwise swallows the message), then treat
                // the depth as unusable — never a mid-probe abort.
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

            // The anchor is derived from the witness path itself
            // (`MerklePath::root(cmx)`); all selected notes must agree on it, or
            // the store handed back witnesses from different checkpoints and the
            // spend builder would reject the mismatch downstream.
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

        // `notes` is non-empty (the caller checked), so `anchor` is set.
        let anchor = anchor.ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "no spendable notes selected — anchor undefined".to_string(),
            )
        })?;
        Ok(Some((spends, anchor)))
    };

    // Fast path: a fully-synced wallet's depth-0 root is a recorded anchor.
    let (spends, anchor) = match build_at_depth(0, true)? {
        Some(pair) => pair,
        // Unreachable — a strict build returns `Some` or errors — but stay
        // fund-safe (a clean error, never a panic) if that invariant breaks.
        None => {
            return Err(PlatformWalletError::ShieldedBuildError(
                "depth-0 witness probe returned no witness for a selected note".to_string(),
            ));
        }
    };
    if recorded.contains(&anchor.to_bytes()) {
        return Ok((spends, anchor));
    }

    // Otherwise walk older checkpoints newest→oldest for the shallowest
    // recorded root.
    for depth in 1..MAX_ANCHOR_PROBE_DEPTH {
        match build_at_depth(depth, false)? {
            Some((spends, anchor)) if recorded.contains(&anchor.to_bytes()) => {
                return Ok((spends, anchor));
            }
            // A root exists at this depth but Platform didn't record it — try an
            // older checkpoint.
            Some(_) => continue,
            // A selected note isn't witnessable this deep; every deeper
            // checkpoint is older still, so none can cover it either.
            None => break,
        }
    }

    Err(PlatformWalletError::ShieldedNoRecordedAnchor(
        "no recorded anchor covers the selected notes; wait for the next shielded sync".to_string(),
    ))
}

/// Mark the selected notes as spent for `id`. Also queues a
/// shielded changeset on the persister so the spent flag reaches
/// durable storage immediately rather than waiting for the next
/// note scan to rediscover the spend (scan-based spend detection).
/// Also drops any matching pending reservation so the
/// confirmed-spent state and the in-flight-spend state can't
/// disagree.
///
/// The changeset carries each note itself, marked spent, not only its
/// nullifier. A note a sync pass just found can be spent before the
/// pass's receipt round reaches the host; the host then has no row for
/// `nullifiers_spent` to flip, and the receipt would land unspent. A
/// spent row saved here is kept by the host whatever arrives later
/// ([`ShieldedChangeSet::notes_saved`]). The saved copy is the store's,
/// read under the same guard: a sync pass may have re-saved the note
/// with newer metadata since `notes` were selected.
///
/// The round is queued before that guard drops, downgraded to a read guard
/// so balance reads can run alongside the host I/O, unless a writer has
/// queued ahead of them. Until the round has reached the host, no writer
/// gets in:
/// - a sync pass can't commit a newer copy of a note and have its round
///   overtake this one, which would roll the host back to older metadata;
/// - a Clear can't purge the store and return. The host deletes its rows
///   once Clear returns, so a round landing after that would put a deleted
///   note back.
pub(super) async fn mark_notes_spent<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> Result<(), PlatformWalletError> {
    let mut changeset = ShieldedChangeSet::default();
    let mut store = store.write().await;
    for note in notes {
        if store
            .mark_spent(id, &note.nullifier)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?
        {
            if let Some(stored) = stored_note_to_save(&*store, id, &note.nullifier) {
                changeset.record_note(id, stored);
            }
            changeset.record_nullifier_spent(id, note.nullifier);
        }
    }
    let _round_guard = store.downgrade();
    queue_shielded_changeset(persister, wallet_id, changeset);
    Ok(())
}

/// `id`'s stored copy of the note with `nullifier`, for a spend's round to
/// save. A failed read is logged and skipped rather than failing the spend:
/// the note is already marked spent, and the round still carries its
/// nullifier.
fn stored_note_to_save<S: ShieldedStore>(
    store: &S,
    id: SubwalletId,
    nullifier: &[u8; 32],
) -> Option<ShieldedNote> {
    store.get_note(id, nullifier).unwrap_or_else(|e| {
        tracing::warn!(
            wallet_id = %hex::encode(id.wallet_id),
            account = id.account_index,
            error = %e,
            "Could not read a spent note to save it with its spend"
        );
        None
    })
}

/// Select unspent notes and reserve them against an in-flight
/// spend in one write-locked critical section.
///
/// Combining selection and reservation under a single write lock
/// is the only thing that prevents two overlapping spend calls
/// from picking the same notes: with separate read-then-write
/// phases, the second caller would observe the same
/// `unspent_notes()` between the first caller's read and write
/// and proceed to build a duplicate proof that's only rejected
/// ~30 s later at broadcast time.
///
/// The reservation is held in memory until the spend saves its record
/// ([`save_spend_then_broadcast`]), which restores it after a restart: see
/// [`ShieldedStore::mark_pending`]. Callers must pair this with
/// [`finalize_pending`] (on proven execution) or [`settle_failed_spend`]
/// (on failure); until the notes are handed over
/// ([`NoteReservation::hand_over`]), the returned guard releases them when
/// the spend is dropped.
///
/// With `expected_plan`, a selection that does not match that [`ShieldedSpendPlan::digest`]
/// is refused with [`PlatformWalletError::ShieldedPlanChanged`] before any note is reserved.
///
/// `platform_version` is the version the spend captured once: it selects here, checks the plan
/// and builds the transition at it, so an SDK whose version moves meanwhile cannot change the fee.
///
/// A network whose protocol version `sdk` already verified and has no tables for is refused
/// here with [`PlatformWalletError::NetworkProtocolVersionUnsupported`], first: before any
/// check priced at `platform_version`, any note is reserved or the network is asked for
/// anything; one learned later, during the anchor fetch, is refused by
/// [`ensure_version_unchanged`].
async fn reserve_unspent_notes<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    kind: ShieldedSpendKind,
    expected_plan: Option<&[u8; 32]>,
    platform_version: &PlatformVersion,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    // An unsupported network version first: the checks below are priced at the SDK's version,
    // which the network does not run, so their verdicts would be wrong.
    ensure_verified_network_version_supported(sdk)?;
    // All amount-based spends reject zero before waiting on a concurrent sync's store lock, and
    // a transition their protocol version does not activate.
    ensure_positive_amount(amount)?;
    ensure_spend_kind_active(kind, platform_version)?;
    // A withdrawal's amount is the reserve for Core: outside the protocol bounds for its Core
    // fee rate consensus rejects the transition after the proof.
    if let ShieldedSpendKind::Withdrawal { core_fee_per_byte } = kind {
        ensure_withdrawal_amount_in_range(amount, core_fee_per_byte, platform_version)?;
    }
    reserve_notes_matching(
        Some(sdk),
        store,
        id,
        amount,
        SPEND_MIN_ACTIONS,
        kind.fee_kind(),
        expected_plan.map(|digest| (kind, digest)),
        usize::MAX,
        platform_version,
    )
    .await
}

/// Refuse a spend when the network version `sdk` last verified is one this SDK has no tables
/// for: it cannot be priced at that version, and a retry does not change that.
fn ensure_verified_network_version_supported(
    sdk: &Arc<dash_sdk::Sdk>,
) -> Result<(), PlatformWalletError> {
    match sdk.protocol_version_info().verified_version {
        Some(network) if PlatformVersion::get(network).is_err() => {
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported: PlatformVersion::latest().protocol_version,
            })
        }
        _ => Ok(()),
    }
}

/// Refuse a spend, before anything is built, saved or broadcast, when the protocol version
/// the network applies is no longer `platform_version`, the one the spend captured to select
/// its notes and check its plan: the SDK's own version moved (the anchor fetch that precedes
/// the build can teach it a newer one), or the SDK's last verified network observation differs
/// from it. The two are not the same: a version pinned with `SdkBuilder::with_version` never
/// moves, while verified answers still advance the observation, and the network then applies
/// its fee at its own version whatever the SDK builds at. The pin is never overridden; the
/// spend is refused instead. With `expected_plan` the refusal is
/// [`PlatformWalletError::ShieldedPlanChanged`] with no fresh selection: repricing the notes
/// already selected is not what a new plan at that version would select. Without one, a build
/// error naming both versions. A network
/// version this SDK has no tables for is
/// [`PlatformWalletError::NetworkProtocolVersionUnsupported`] either way: it cannot be priced.
fn ensure_version_unchanged(
    sdk: &Arc<dash_sdk::Sdk>,
    platform_version: &PlatformVersion,
    expected_plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    let captured = platform_version.protocol_version;
    if network_applies_version(sdk, captured) {
        return Ok(());
    }
    let current = sdk.version();
    let network = sdk.protocol_version_info().verified_version;
    // What the network applies: its verified version when the SDK has one, else the SDK's.
    let applied_version = match network {
        Some(n) => PlatformVersion::get(n).map_err(|_| {
            PlatformWalletError::NetworkProtocolVersionUnsupported {
                network: n,
                latest_supported: PlatformVersion::latest().protocol_version,
            }
        })?,
        None => current,
    };
    if expected_plan.is_none() {
        return Err(PlatformWalletError::ShieldedBuildError(format!(
            "the protocol version moved from {captured} to {} while the spend was prepared",
            applied_version.protocol_version
        )));
    }
    Err(PlatformWalletError::ShieldedPlanChanged {
        fresh_selection: None,
    })
}

/// Whether the protocol version the network applies is `captured`: the SDK builds at it, and
/// the network version it last verified, if any, is it ([`ensure_version_unchanged`]).
fn network_applies_version(sdk: &Arc<dash_sdk::Sdk>, captured: u32) -> bool {
    sdk.version().protocol_version == captured
        && !matches!(sdk.protocol_version_info().verified_version, Some(n) if n != captured)
}

/// Whether the `context` a saved spend of `note_count` notes was priced and built in still
/// holds, for a recovery broadcast of it: the network applies the version it was built at
/// ([`network_applies_version`]), the network version it was saved under was that one, and the
/// fee at it is the planned one. A saved context is never overridden or repaired: a spend
/// whose context does not hold is not broadcast.
fn recovery_context_holds(
    sdk: &Arc<dash_sdk::Sdk>,
    context: &SpendContext,
    note_count: usize,
) -> bool {
    network_applies_version(sdk, context.operation_version)
        && !matches!(context.network_version, Some(n) if n != context.operation_version)
        && context
            .fee_kind
            .compute(note_count.max(SPEND_MIN_ACTIONS), sdk.version())
            .is_ok_and(|fee| fee == context.planned_fee)
}

/// Refuse to plan a spend, whose fee is priced at the `captured` version, when the SDK has
/// verified a different network version or builds at another one now: the network would apply
/// its fee at its own, and the SDK's version is a pin that is not overridden here. Plan again
/// once the SDK builds at the version the network runs.
fn ensure_plan_version_matches_network(
    sdk: &Arc<dash_sdk::Sdk>,
    captured: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let version = captured.protocol_version;
    let network = sdk
        .protocol_version_info()
        .verified_version
        .filter(|network| *network != version)
        .or_else(|| {
            (sdk.version().protocol_version != version).then(|| sdk.version().protocol_version)
        });
    match network {
        Some(network) if PlatformVersion::get(network).is_err() => {
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported: PlatformVersion::latest().protocol_version,
            })
        }
        Some(network) => Err(PlatformWalletError::ShieldedBuildError(format!(
            "the SDK builds at protocol version {version} but the network runs {network}, \
             so a spend would be priced at a version the network does not apply"
        ))),
        None => Ok(()),
    }
}

/// Refuse, before it is broadcast, a built spend whose fee is not `selected_fee`, the fee its
/// `note_count` notes were selected (and, with `expected_plan`, confirmed) for, or whose
/// `applied_fee` is not: the fee the network carves from the signed gross amount at the SDK's
/// version now, so that the recipient receives what was confirmed. With a plan the refusal is
/// [`PlatformWalletError::ShieldedPlanChanged`] with no fresh selection (the same notes
/// repriced are not a selection), without one a build error.
fn ensure_built_fee(
    built_fee: Credits,
    selected_fee: Credits,
    applied_fee: Credits,
    expected_plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    if built_fee == selected_fee && applied_fee == selected_fee {
        return Ok(());
    }
    Err(match expected_plan {
        Some(_) => PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: None,
        },
        None => PlatformWalletError::ShieldedBuildError(format!(
            "the built fee {built_fee} and the fee the network applies {applied_fee} are not \
             the selected fee {selected_fee}"
        )),
    })
}

/// What a built shielded spend must still match when it is dispatched: the protocol version
/// it captured, and the fee it was selected, confirmed and built at. Checked once the
/// transition is built and again by [`save_spend_then_broadcast`] after every awaited write
/// that follows, because the SDK's version can advance at any `.await` (a verified query of
/// another task) while the build and the writes were made at the captured one.
struct DispatchCheck<'a> {
    sdk: &'a Arc<dash_sdk::Sdk>,
    /// The version the spend captured to select its notes, check its plan and build.
    platform_version: &'a PlatformVersion,
    fee_kind: ShieldedFeeKind,
    note_count: usize,
    /// The fee the notes were selected (and, with a plan, confirmed) for.
    selected_fee: Credits,
    /// The fee the builder charged, which the signed gross amount carries.
    built_fee: Credits,
    expected_plan: Option<&'a [u8; 32]>,
}

impl DispatchCheck<'_> {
    /// What the spend's recovery record keeps of this check, so that no recovery broadcast
    /// dispatches the saved transition once it no longer holds ([`SpendContext`]).
    fn spend_context(&self) -> SpendContext {
        SpendContext {
            operation_version: self.platform_version.protocol_version,
            network_version: self.sdk.protocol_version_info().verified_version,
            fee_kind: self.fee_kind,
            planned_fee: self.selected_fee,
        }
    }

    /// The SDK's version is the captured one, and the fee the network applies at it is the
    /// selected and built one, so the recipient receives the amount that was confirmed.
    fn ensure_holds(&self) -> Result<(), PlatformWalletError> {
        ensure_version_unchanged(self.sdk, self.platform_version, self.expected_plan)?;
        let applied_fee = self
            .fee_kind
            .compute(self.note_count.max(SPEND_MIN_ACTIONS), self.sdk.version())
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        ensure_built_fee(
            self.built_fee,
            self.selected_fee,
            applied_fee,
            self.expected_plan,
        )
    }
}

/// Plan a `kind` spend of `amount` from `account`'s notes: the notes the spend would select
/// now and their exact fee ([`note_selection::plan_spend`](super::note_selection::plan_spend)).
/// Reads the store only; nothing is reserved.
///
/// Errors are the bare diagnostics, so their [`payment_delivery`](PlatformWalletError::payment_delivery)
/// is the variant's own class: a zero amount or a spend kind not active at this protocol version
/// reads `MaybeSent`, although planning sends nothing. A caller that needs the operation's
/// delivery class calls [`PlatformWallet::shielded_plan_spend`](crate::PlatformWallet::shielded_plan_spend),
/// which reports every planning failure as `NotSent`.
pub async fn plan_spend<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    wallet_id: WalletId,
    account: u32,
    kind: ShieldedSpendKind,
    amount: ShieldedSpendAmount,
) -> Result<ShieldedSpendPlan, PlatformWalletError> {
    // The pricing version is captured once; the store read is an await, during which another
    // task can verify a different network version, so it is checked again right before the
    // notes are planned at it.
    let version = sdk.version();
    ensure_plan_version_matches_network(sdk, version)?;
    let unspent = store
        .read()
        .await
        .get_unspent_notes(SubwalletId::new(wallet_id, account))
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    ensure_plan_version_matches_network(sdk, version)?;
    super::note_selection::plan_spend(&unspent, kind, amount, version)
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
    reserve_notes_matching(
        None,
        store,
        id,
        amount,
        outputs,
        fee_kind,
        None,
        usize::MAX,
        sdk.version(),
    )
    .await
}

/// [`reserve_notes_covering`] for a spend that can spend at most `max_notes`
/// notes, its fee computed at `platform_version`: a selection needing more is
/// refused with [`PlatformWalletError::ShieldedTooManyNotes`] before anything
/// is reserved. The selection takes the largest notes first, so no smaller set
/// covers the amount and fee when it needs more.
async fn reserve_notes_covering_at_most<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: ShieldedFeeKind,
    max_notes: usize,
    platform_version: &PlatformVersion,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    reserve_notes_matching(
        None,
        store,
        id,
        amount,
        outputs,
        fee_kind,
        None,
        max_notes,
        platform_version,
    )
    .await
}

/// [`reserve_notes_covering`], refusing with [`PlatformWalletError::ShieldedPlanChanged`],
/// before any note is reserved, a selection that does not match `expected_plan`: the plan
/// digest of a spend of that kind. With a plan, a selection the notes can no longer make (they
/// were spent or reserved since, no longer cover it, or no longer fit one transition) is a
/// changed plan too.
///
/// With `network_version_gate` (the four spends [`reserve_unspent_notes`] serves, which gate
/// on it before waiting too), a network version that SDK verified while the spend waited for
/// the store, and has no tables for, is refused with
/// [`PlatformWalletError::NetworkProtocolVersionUnsupported`] once the lock is held, before any
/// note is selected or reserved. A selection needing more than `max_notes` notes is refused
/// with [`PlatformWalletError::ShieldedTooManyNotes`] before anything is reserved.
#[allow(clippy::too_many_arguments)]
async fn reserve_notes_matching<S: ShieldedStore>(
    network_version_gate: Option<&Arc<dash_sdk::Sdk>>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: ShieldedFeeKind,
    expected_plan: Option<(ShieldedSpendKind, &[u8; 32])>,
    max_notes: usize,
    platform_version: &PlatformVersion,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    let mut guard = store.write().await;
    // A verified response can record another network version while the spend waits for the
    // store: refuse it before selecting at the old tables or marking notes. A plan-checked
    // spend refuses any move, as a changed plan with no fresh selection, so it never quotes a
    // selection made at a version the network no longer applies; a spend without a plan only
    // a version this SDK has no tables for.
    if let Some(sdk) = network_version_gate {
        match expected_plan {
            Some((_, expected)) => ensure_version_unchanged(sdk, platform_version, Some(expected))?,
            None => ensure_verified_network_version_supported(sdk)?,
        }
    }
    let unspent = guard
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    let selection =
        match select_notes_with_fee(&unspent, amount, outputs, fee_kind, platform_version) {
            // The notes no longer make the confirmed selection: spent or reserved since, no
            // longer covering it, or now needing more actions than one transition fits.
            Err(
                PlatformWalletError::ShieldedNoUnspentNotes
                | PlatformWalletError::ShieldedInsufficientBalance { .. }
                | PlatformWalletError::ShieldedSpendTooManyNotes { .. },
            ) if expected_plan.is_some() => {
                return Err(PlatformWalletError::ShieldedPlanChanged {
                    fresh_selection: None,
                })
            }
            other => other?,
        };
    if let Some((kind, expected)) = expected_plan {
        let (selected, _, exact_fee) = &selection;
        ensure_plan_holds(
            expected,
            kind,
            amount,
            *exact_fee,
            selected,
            platform_version,
        )?;
    }
    let (selected, total_input, exact_fee) = selection.into_owned();
    if selected.len() > max_notes {
        return Err(PlatformWalletError::ShieldedTooManyNotes {
            required_notes: selected.len(),
            max_notes,
        });
    }
    let reservation = mark_notes_pending(&mut *guard, store, id, &selected)?;
    Ok((selected, total_input, exact_fee, reservation))
}

/// Mark `notes` pending under the held store lock, returning the guard that
/// releases them unless handed over. A failure part way releases those
/// already marked.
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

/// A spend attempt's reservation id, unique in the process: what its note
/// reservations are owned by ([`ShieldedStore::mark_pending_by`]).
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
    /// The spend owns the reservation from now on.
    pub(super) fn hand_over(&mut self) {
        self.handed_over = true;
    }

    /// Own the reservation again, for a spend now known not to have executed: dropped from
    /// here on, the guard releases the notes, whatever owned them before.
    pub(super) fn reclaim(&mut self) {
        self.handed_over = false;
    }

    /// For a spend whose transition never left the wallet: retire its saved
    /// record `activity_id` with the journal records of `commitments` in one
    /// durable write ([`ShieldedStore::retire_undelivered_spend`]), and
    /// release the notes under the same store guard. Returns whether it was
    /// retired.
    ///
    /// When it was not (a redrive pass claimed a re-broadcast of the record,
    /// the record is gone, or the write failed), nothing changed and the
    /// notes stay reserved, handed over to the spend's resolution. So do they
    /// when the call is dropped while it waits for the store: the record may
    /// still be saved, and a note released under a saved transition could be
    /// spent twice.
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

    /// Release the notes now, for a spend that did not execute.
    /// The guard owns them until the release is done: a spend dropped while it waits for the
    /// store lock still releases them on drop.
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

/// Clear the reservations of `nullifiers` the spend attempt `reservation`
/// still holds ([`ShieldedStore::clear_pending_reserved_by`]).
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
    // Reject zero or any other non-member before waiting on a concurrent sync's store lock.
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

/// Settle the activity row and notes of a note spend whose result came back
/// as an affected-state snapshot: an identity top-up (type 22) or a private
/// document create (type 29), named by `operation`.
///
/// The snapshot proves every nullifier of the transition spent at its block
/// (the verifier refuses one that does not), and not which transition spent
/// them. Two things follow:
///
/// - The notes are spent on chain whichever transition spent them, so they
///   are marked spent in every case.
/// - The row is confirmed at once, without waiting for a scan, unless the
///   wallet already holds proof that this transition did not execute
///   ([`confirm_unless_proved_failed`]). Then the row stays failed and the
///   spend is reported as [`PlatformWalletError::ShieldedSpendNotExecuted`]:
///   the snapshot shows other transitions spent its notes.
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

/// Promote a successful broadcast: mark the notes spent (which
/// also clears any matching pending reservation, see
/// [`SubwalletState::mark_spent`]) and queue the changeset for
/// the host persister.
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
///
/// No-op when no activity entry was recorded (an output-less bundle —
/// unreachable for our own builders, which always carry a visible
/// output). A success (`finalize_pending`) or a definite failure
/// (`NoteReservation::cancel`) removes the entry, so only an ambiguous
/// unconfirmed outcome leaves it carrying the anchor.
///
/// Returns whether every reservation now carries the anchor, with
/// `anchor_height`, the proved height of the anchor set it was read from, so
/// an anchor proven pruned releases each. A store write that fails stops the spend before it
/// is broadcast ([`PlatformWalletError::ShieldedStoreError`]): the caller's
/// reservation guard still owns the notes, so they are released, rather
/// than a spend that may execute leaving reservations no pruned anchor
/// frees.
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

/// Maximum sync-time re-broadcast attempts for a spend whose outcome is
/// not known before the re-drive stops and the anchor-prune release
/// backstop owns the reservation.
pub(super) const MAX_REDRIVE_ATTEMPTS: u32 = 3;

/// Save a built shielded spend's recovery record, broadcast it and wait for
/// its result ([`broadcast_shielded_spend_with_redrive_with_metadata`]),
/// returning the proven result without its metadata.
#[allow(clippy::too_many_arguments)]
async fn broadcast_shielded_spend_with_redrive<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    dispatch_check: &DispatchCheck<'_>,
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
) -> Result<StateTransitionProofResult, SpendFailure> {
    broadcast_shielded_spend_with_redrive_with_metadata(
        sdk,
        dispatch_check,
        store,
        id,
        pending_entry,
        anchor,
        anchor_height,
        notes,
        reservation,
        state_transition,
        operation,
        wait,
    )
    .await
    .map(|(result, _)| result)
}

/// Save a built shielded spend's recovery record ([`PendingRedrive`])
/// durably, then broadcast it and wait for its result
/// ([`save_spend_then_broadcast`], [`broadcast_shielded_spend_classified`]).
///
/// The record is what resolves a spend whose outcome is not known: the next
/// scan detects a landing via the nullifiers; otherwise the byte-identical
/// transition is re-broadcast up to [`MAX_REDRIVE_ATTEMPTS`] times
/// (identical nullifiers cannot be spent twice); only if every attempt stays
/// silent does the anchor-prune release backstop take over. Saved before the
/// first dispatch, it also covers a process that exits during the dispatches
/// or the result wait: a restart restores the notes' reservation from it.
#[allow(clippy::too_many_arguments)]
async fn broadcast_shielded_spend_with_redrive_with_metadata<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    dispatch_check: &DispatchCheck<'_>,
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
        Some(dispatch_check.spend_context()),
        || dispatch_check.ensure_holds(),
        || {
            broadcast_shielded_spend_classified(sdk, state_transition, operation, wait, || {
                dispatch_check.ensure_holds()
            })
        },
    )
    .await
}

/// Save the recovery record of the built note-consuming spend
/// `state_transition` durably, hand its notes over, and only then run
/// `broadcast`, which sends it and waits for its result: the production flows
/// pass their classified broadcast, a test intercepts it.
///
/// Each of `notes`' reservations first carries the spend's `anchor`
/// ([`arm_pending_release`]), so a pruned anchor releases it; the record is
/// then saved, keyed by `pending_entry` ([`arm_redrive_before_broadcast`]). A
/// spend with no entry to key its record by, or whose record cannot be saved,
/// is refused with nothing broadcast, and `reservation` still owns the notes:
/// the caller releases them ([`settle_failed_spend`]), and so does a spend
/// dropped while a save waits for the store.
///
/// The record carries `context`, when the spend has one, so that a recovery broadcast of it
/// ([`redrive_pending_spends`]) holds to the same check: it is dispatchable by recovery from
/// the moment it is saved, before `still_dispatchable` has run, and after a restart.
///
/// Right after the record is saved, `still_dispatchable` is the last check before dispatch:
/// a spend that no longer matches what it was built and confirmed for is refused with nothing
/// broadcast, as one whose transition never left the wallet ([`settle_failed_spend`]).
///
/// Once the record is saved and checked the notes are handed over, with nothing awaited
/// in between: from then on they belong to the spend's resolution, whatever
/// happens to this call. An exit or a drop during the dispatches or the
/// result wait leaves the reservation and the record, which a restart
/// restores and the redrive pass resolves.
#[allow(clippy::too_many_arguments)]
async fn save_spend_then_broadcast<S, R, B, Fut, T>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    pending_entry: &Option<super::activity::ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    reservation: &mut NoteReservation<S>,
    state_transition: &StateTransition,
    operation: &'static str,
    context: Option<SpendContext>,
    still_dispatchable: R,
    broadcast: B,
) -> Result<T, SpendFailure>
where
    S: ShieldedStore,
    R: FnOnce() -> Result<(), PlatformWalletError>,
    B: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, SpendFailure>>,
{
    arm_pending_release(store, id, anchor, anchor_height, pending_entry, notes).await?;
    arm_redrive_with_context(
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
        context,
    )
    .await?;
    // The last check, after every write awaited above: what the spend was built and
    // confirmed for (`still_dispatchable`) must still hold. When it does not, nothing is
    // sent and the spend fails as one that never left the wallet, which retires the record
    // just saved, releases the notes and fails the activity row.
    if let Err(error) = still_dispatchable() {
        return Err(SpendFailure {
            error,
            never_delivered: true,
        });
    }
    // Saved: the notes are the spend's resolution's from here on.
    reservation.hand_over();
    broadcast().await
}

/// Settle the notes, saved record and activity row of a note-consuming spend
/// (transfer, unshield, withdrawal, identity top-up, identity create) that
/// ended with `failure`, and return the error it reports.
///
/// - Its transition never left the wallet ([`SpendFailure::never_delivered`]:
///   refused before anything was sent), so nothing can execute it: its record
///   is retired and its notes are released under one store guard
///   ([`NoteReservation::retire_undelivered`]), and the activity row reads
///   failed. When the record cannot be retired (a redrive pass claimed a
///   re-broadcast of it meanwhile, or the write failed), the transition may
///   leave the wallet after all: everything stays and the spend reads as
///   unconfirmed.
/// - Its record was saved (`reservation` is handed over,
///   [`save_spend_then_broadcast`]) and a dispatch may have reached a node:
///   it may execute. The notes stay reserved and the record stays, for the
///   scan and the redrive pass to resolve, and the activity row stays
///   pending. It reads as unconfirmed, whatever error ended it, except an
///   identity create proven unable to execute
///   ([`PlatformWalletError::ShieldedIdentityCreateInputsConsumed`]): it is
///   reported as such, and its notes, record and pending row are kept the
///   same way.
/// - It failed before its record was saved: nothing was broadcast. The notes
///   are released and the activity row reads failed.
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
            // An identity create proven unable to execute is kept the same
            // way: the report describes what its reads proved, not the row,
            // which the scan resolves.
            kept @ (PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            | PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }
            | PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. }) => kept,
            other => {
                // The reported error keeps the cause's text alone: its type
                // goes to the log.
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
    // The guard owns the notes until they are released, so a drop on the
    // way still releases them.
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

/// Save the re-drivable record of a spend durably before it is broadcast,
/// as identity-funded shields arm theirs: an exit after the node admitted
/// the transition, before its result returns, leaves the record. The record
/// is keyed by the spend's `activity_id` and carries its `nullifiers`, and
/// the private contact request the spend pays for when it does. A spend
/// paying for one is a private document create (type 29), and the private
/// payment journal keeps a record of each entry it appends, read from the
/// transition, in the same durable write ([`ShieldedStore::arm_private_contact_payment`]).
/// A spend whose record cannot be saved, or whose entries do not read, is
/// refused before anything is broadcast, as the unknown outcome could then
/// not be recovered. `payment_started`, when given, is marked right after
/// the record is saved, under the same store lock: dropped while it waits
/// for the lock, the spend leaves neither a record nor a mark.
/// `anchor_recorded_at` is the proved height of the recorded-anchor set the
/// spend's anchor was chosen from, kept in the journal record: an expiry
/// proof needs the anchor absent from a set proved at or above it.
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
    arm_redrive_with_context(
        store,
        id,
        activity_id,
        anchor,
        nullifiers,
        state_transition,
        operation,
        private_contact,
        payment_started,
        anchor_recorded_at,
        None,
    )
    .await
}

/// [`arm_redrive_before_broadcast`], keeping `spend_context` with the record
/// ([`PendingRedrive::spend_context`]).
#[allow(clippy::too_many_arguments)]
async fn arm_redrive_with_context<S: ShieldedStore>(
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
    spend_context: Option<SpendContext>,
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
        spend_context,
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

/// Discharge `wallet_id`'s journal records of the private contact request
/// entries a private sync read back and recorded durably, as `persister`
/// noted them (`WalletPersister::note_read_back_private_entries`). One whose
/// discharge fails is noted again for the next call.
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

/// [`private_document_commitments`], each with the SHA-256 of its whole entry,
/// as a private contact request payment's journal records keep them.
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

/// The commitments of the entries the private document create (type 29)
/// `state_transition` appends, each entry's first 32 bytes; `None` for
/// another transition, one appending no entry, or an entry shorter than its
/// commitment.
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

/// Bump a redrive attempt counter, logging (rather than discarding) a
/// persistence failure. On `Err` the durable counter did not advance and
/// the file store's persist-first ordering leaves memory untouched, so
/// the same attempt slot is retried on the next pass — the log line is
/// what makes that visible.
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
///
/// The live record's saved context is checked under the same lock, before the
/// counter moves: a network version learned while the claim waited for the store
/// claims nothing, so the record stays retirable by the spend that saved it
/// (`attempts == 0`) instead of holding its notes until the prune backstop.
async fn claim_redrive_attempt<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    redrive: &PendingRedrive,
) -> Option<u32> {
    let mut store = store.write().await;
    let live = store.pending_redrives(id).ok().and_then(|current| {
        current.into_iter().find(|record| {
            record.activity_id == redrive.activity_id
                && record.st_bytes == redrive.st_bytes
                && record.attempts < MAX_REDRIVE_ATTEMPTS
        })
    });
    let Some(live) = live else {
        debug!("redrive: the record was retired or changed since it was read; not re-broadcast");
        return None;
    };
    if let Some(context) = &live.spend_context {
        if !recovery_context_holds(sdk, context, live.nullifiers.len()) {
            warn!(
                saved = ?context,
                "redrive: the context the spend was priced in stopped holding while the claim \
                 waited; claiming no attempt and keeping the record"
            );
            return None;
        }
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
        // A stop ends the pass between records: no new request starts
        // once cancelled. A request already on the wire is left to
        // finish on its own (its outcome is handled conservatively).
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
        // The nonce read is the one wait here a stop can cut short: it
        // is read-only, so dropping it mid-flight loses nothing.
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
        // Last check before a broadcast starts; a broadcast already
        // submitted cannot be cancelled by this check.
        if cancel.is_cancelled() {
            debug!("identity redrive: pass cancelled before the re-broadcast");
            return;
        }
        // Unused or unverified state permits only the original signed bytes.
        // Even an apparently definitive rejection cannot release the guard:
        // this request, or an earlier relay, may deliver the debit afterward.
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
        // A stop ends the pass between records: no new re-broadcast starts
        // once cancelled. One already submitted is left to finish and is
        // classified as usual — its outcome handling stays conservative.
        if cancel.is_cancelled() {
            debug!("redrive: pass cancelled; remaining records wait for the next pass");
            return;
        }
        // Empty-nullifier identity debits are wallet-wide and are driven by
        // `redrive_pending_identity_shields`, independently of spending anchors.
        if redrive.nullifiers.is_empty() {
            continue;
        }
        // A pruned anchor is the release pass's call, not ours; an
        // exhausted budget means we've said our three pieces.
        if !recorded.contains(&redrive.anchor) || redrive.attempts >= MAX_REDRIVE_ATTEMPTS {
            continue;
        }
        // A record saved with the context it was priced and built in is re-broadcast only
        // while that still holds. It is kept, unclaimed, never retired from here: whether
        // the foreground spend dispatched it before the context changed is not known, and
        // the spend that saved it settles it as it ends, or the scan or the prune backstop
        // resolves it.
        if let Some(context) = &redrive.spend_context {
            if !recovery_context_holds(sdk, context, redrive.nullifiers.len()) {
                warn!(
                    saved = ?context,
                    "redrive: the context the spend was priced in no longer holds; keeping the \
                     record without re-broadcasting it"
                );
                continue;
            }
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
        let Some(attempts) = claim_redrive_attempt(sdk, store, id, &redrive).await else {
            continue;
        };
        // The context is checked immediately before every dispatch, the first one included
        // (the claim waited for the store, and another task can verify a newer network
        // version meanwhile, or while an earlier dispatch is in flight), and the SDK's own
        // retries are not used: no attempt is sent unchecked. A refusal sends nothing more.
        // The claimed attempt stays counted and the record stays, unretired.
        let broadcast_result = match broadcast_tracking_delivery_checked(sdk, &st, None, || {
            match &redrive.spend_context {
                Some(context)
                    if !recovery_context_holds(sdk, context, redrive.nullifiers.len()) =>
                {
                    Err(())
                }
                _ => Ok(()),
            }
        })
        .await
        {
            Ok(BroadcastDelivery::Admitted) => Ok(()),
            // Recovery never retires a record from here: a spend that was never delivered is
            // resolved by the spend that saved it, the scan or the prune backstop.
            Ok(BroadcastDelivery::MaybeDelivered(e) | BroadcastDelivery::NeverDelivered(e)) => {
                Err(e)
            }
            Err(stopped) => {
                warn!(
                    saved = ?redrive.spend_context,
                    may_have_been_delivered = stopped.may_have_been_delivered,
                    "redrive: the context the spend was priced in stopped holding before a \
                     dispatch; not sending it again, keeping the record and its notes (an \
                     earlier dispatch, if any, may have been delivered)"
                );
                continue;
            }
        };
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
                // `AlreadyExists` (still in a mempool after a lost-ACK
                // retry) or transport noise: inconclusive; counts toward
                // the cap.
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
pub(super) enum SpendResultWait {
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
pub(super) struct SpendFailure {
    pub(super) error: PlatformWalletError,
    /// The broadcast proved nothing was delivered
    /// ([`BroadcastDelivery::NeverDelivered`]): nothing holds the transition's
    /// bytes but the wallet, so it can never execute.
    pub(super) never_delivered: bool,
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
/// - `still_dispatchable` runs immediately before every dispatch. When it refuses the first,
///   nothing was sent and the spend never left the wallet (the check's error,
///   [`SpendFailure::never_delivered`] set); when it refuses a later one, an earlier dispatch
///   may have been delivered, so no further one is sent and the spend reads as unconfirmed;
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
/// surfaced directly. The scan, the redrive pass or the pruned-anchor check
/// resolves it later; no single sync is sure to.
pub(super) async fn broadcast_shielded_spend_classified(
    sdk: &Arc<dash_sdk::Sdk>,
    state_transition: &StateTransition,
    operation: &'static str,
    wait: SpendResultWait,
    still_dispatchable: impl FnMut() -> Result<(), PlatformWalletError>,
) -> Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure> {
    let delivery =
        match broadcast_tracking_delivery_checked(sdk, state_transition, None, still_dispatchable)
            .await
        {
            Ok(delivery) => delivery,
            // The check refused a dispatch: the transition is not sent again, whatever the
            // build, the writes and the earlier dispatches were made under.
            Err(stopped) if !stopped.may_have_been_delivered => {
                return Err(SpendFailure {
                    error: stopped.error,
                    never_delivered: true,
                });
            }
            // An earlier dispatch may have been delivered and may still execute: the outcome
            // stays unconfirmed, with the notes reserved and the record saved, for the scan
            // and the redrive pass (which holds to the same context) to resolve.
            Err(stopped) => {
                warn!(
                    operation,
                    error = %stopped.error,
                    "Shielded spend not dispatched again: its context no longer holds, and an \
                     earlier dispatch may have been delivered"
                );
                return Err(SpendFailure::from(
                    PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation,
                        reason: format!(
                            "a later dispatch was not sent because its context no longer \
                             holds ({}), and an earlier one may have been delivered",
                            stopped.error
                        ),
                    },
                ));
            }
        };
    match delivery {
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

    // The verifier's classification of the family decides the wait: a
    // proof-binding family rejects a snapshot outcome, an affected-state family
    // accepts it. Either way the proven result is returned so callers that
    // credit a known identity can apply its proof-attested balance.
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
///
/// A consensus verdict on the wait ([`carries_consensus_rejection`]) is no
/// proof either: the endpoint that sends it is unauthenticated, no proof or
/// quorum signature backs it, and one that kept or forwarded the signed
/// transition can answer with any verdict. DAPI also encodes its own
/// wait-side failures (timeouts, internal errors; see
/// `build_wait_for_state_transition_error_response` in rs-dapi) as
/// `StateTransitionBroadcastError`s with EMPTY consensus data. A spend
/// reported failed while it may still execute could be paid again with other
/// notes; one that never executes is released by the redrive and prune
/// passes once its anchor is pruned.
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

/// Convert a `PaymentAddress` to an `OrchardAddress` for the DPP builder.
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
///
/// Format: `recipient(43) || value(8 LE) || rho(32) || rseed(32)`.
/// Must be kept in sync with `serialize_note()` in sync.rs.
pub(super) fn deserialize_note(data: &[u8]) -> Option<grovedb_commitment_tree::Note> {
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
mod shield_recipient_tests {
    use super::*;
    use crate::wallet::shielded::keys::OrchardKeySet;
    use dashcore::Network;

    fn keyset(seed_byte: u8) -> OrchardKeySet {
        OrchardKeySet::from_seed(&[seed_byte; 32], Network::Testnet, 0)
            .expect("ZIP-32 derivation from a fixed seed should succeed")
    }

    /// `None` = the self-shield: the default address, `Shield`/`In`,
    /// no counterparty — exactly what the pre-recipient path produced.
    #[test]
    fn no_recipient_resolves_to_the_default_address_as_shield_in() {
        let keys = keyset(0x42).viewing_keys();

        let resolved =
            resolve_shield_recipient(&keys, None).expect("self-shield must always resolve");

        assert_eq!(
            resolved.address.to_raw_bytes(),
            keys.default_address.to_raw_address_bytes(),
            "the self-shield note must go to the account's default address"
        );
        assert_eq!(resolved.counterparty, None);
        assert_eq!(resolved.kind, ShieldedActivityKind::Shield);
        assert_eq!(resolved.direction, ShieldedDirection::In);
    }

    /// A third-party address resolves to `Sent`/`Out` with the raw
    /// 43-byte address as counterparty — the classification the scan
    /// deriver produces for an OVK-recovered send to a non-own address,
    /// so live and restored rows agree.
    #[test]
    fn external_recipient_resolves_as_sent_out_with_raw_counterparty() {
        let keys = keyset(0x42).viewing_keys();
        let external = keyset(0x24).viewing_keys().default_address;

        let resolved = resolve_shield_recipient(&keys, Some(&external))
            .expect("a third-party recipient must resolve");

        assert_eq!(
            resolved.address.to_raw_bytes(),
            external.to_raw_address_bytes(),
            "the note must be built for the recipient's address"
        );
        assert_eq!(
            resolved.counterparty,
            Some(external.to_raw_address_bytes().to_vec()),
            "the activity row must carry the recipient as raw 43 bytes"
        );
        assert_eq!(resolved.kind, ShieldedActivityKind::Sent);
        assert_eq!(resolved.direction, ShieldedDirection::Out);
    }

    /// The account's own default address is not a third party: a
    /// `Sent`/`Out` live row for it would diverge from the self-pay row
    /// a restore's scan derives, so it must be rejected up front.
    #[test]
    fn own_default_address_as_recipient_is_rejected() {
        let keys = keyset(0x42).viewing_keys();
        let own = keys.default_address;

        let error = resolve_shield_recipient(&keys, Some(&own))
            .expect_err("the account's own address must be rejected");
        assert!(
            error
                .to_string()
                .contains("belongs to this shielded account"),
            "unexpected error: {error}"
        );
    }

    /// Orchard addresses are diversified, so ownership cannot be a
    /// fixed-address comparison: a non-default diversified index of the
    /// SAME account must also be recognized (via the IVK) and rejected.
    #[test]
    fn own_diversified_address_as_recipient_is_rejected() {
        let ks = keyset(0x42);
        let diversified = ks.address_at(7);
        let keys = ks.viewing_keys();
        assert_ne!(
            diversified.to_raw_address_bytes(),
            keys.default_address.to_raw_address_bytes(),
            "test needs a non-default diversified address"
        );

        resolve_shield_recipient(&keys, Some(&diversified))
            .expect_err("an own diversified address must be rejected");
    }
}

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
        assert!(matches!(
            &mapped,
            PlatformWalletError::PlatformShieldCapacityExceeded { available, required }
                if *available == 3_623_849_220 && *required == 3_623_849_221
        ));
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
        // Input 0 is the BTreeMap-smallest address (addr(1)); the fee must
        // land there, matching the `DeductFromInput(0)` fee strategy.
        let mut inputs = BTreeMap::new();
        inputs.insert(addr(2), 5_000_000u64);
        inputs.insert(addr(1), 1_000_000u64);

        let fee = 123_097_600u64;
        let out = reserve_shield_fee_on_input_0(inputs, fee).expect("non-empty inputs");

        assert_eq!(out.get(&addr(1)), Some(&(1_000_000 + fee)));
        assert_eq!(
            out.get(&addr(2)),
            Some(&5_000_000),
            "other inputs untouched"
        );
        // Σ claims grew by exactly `fee`, satisfying `Σ inputs >= amount + F`.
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

        assert!(
            smallest_fee_inclusive_claim >= min_input_amount,
            "adding the fee must lift even input 0's smallest positive base claim above the protocol minimum"
        );
        assert!(
            reserve >= shield_fee,
            "the retained input-0 headroom must cover the versioned shield fee"
        );
        assert!(
            reserve <= shield_fee.saturating_mul(4),
            "the reserve must stay a small multiple of the versioned fee — an oversized \
             reserve silently understates preflight capacity and strands the excess \
             below the input-0 viability threshold after a Max shield"
        );
    }

    #[test]
    fn errors_on_empty_inputs() {
        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        let err = reserve_shield_fee_on_input_0(inputs, 1).expect_err("empty must reject");
        assert!(matches!(err, PlatformWalletError::ShieldedBuildError(_)));
    }

    #[test]
    fn errors_on_claim_plus_fee_overflow() {
        let mut inputs = BTreeMap::new();
        inputs.insert(addr(1), u64::MAX);
        let err = reserve_shield_fee_on_input_0(inputs, 1).expect_err("overflow must reject");
        assert!(matches!(err, PlatformWalletError::ShieldedBuildError(_)));
    }
}

/// A snapshot result that arrives after a spend was proved failed leaves
/// its row failed.
#[cfg(test)]
mod affected_state_result_tests;

#[cfg(test)]
mod identity_create_key_admission_tests;

#[cfg(test)]
mod record_activity_status_tests;

/// Unit tests for the pure anchor-selection probe ([`select_recorded_spends`])
/// against a real SQLite-backed commitment tree — no SDK, no network.
///
/// These pin the fix for the shielded-withdrawal "never lands" root cause:
/// the wallet must build a spend against a Platform-recorded anchor, not the
/// bleeding-edge depth-0 root a mid-block index-chunk sync leaves behind. They
/// reuse the block-boundary tree shape from the `file_store` reproduction test.
#[cfg(test)]
mod select_recorded_spends_tests;

#[cfg(test)]
mod spend_plan_tests;

#[cfg(test)]
mod token_shielded_transfer_tests;

#[cfg(test)]
mod token_purchase_from_pool_tests;
