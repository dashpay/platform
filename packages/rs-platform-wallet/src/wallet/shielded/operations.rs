//! Multi-account shielded transactions.

use super::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
};
use super::activity_recorder::{
    build_pending_entry, changeset_for_entry, non_zero_memo, with_status, LiveEntryParams,
};
use super::anchor_cache::{fetch_recorded_anchor_set, RecordedAnchorCache};
use super::dispatch::{ShieldedDispatch, ShieldedDispatchPayload, SpendDispatch};
use super::keys::{AccountViewingKeys, OrchardKeySet};
use super::note_selection::{self, select_priced_notes, SelectionFee};
use super::note_selection::{
    ensure_allowed_denomination, ensure_plan_holds, ensure_positive_amount,
    ensure_spend_kind_active, ensure_token_purchase_count, ensure_token_unshield_amount,
    ensure_withdrawal_amount_in_range, max_token_purchase_fee_notes, select_notes_for_denomination,
    token_pool_spend_token_actions, PrivateDocumentTargetSizes, ShieldedFeeKind,
    ShieldedSpendAmount, ShieldedSpendKind, ShieldedSpendPlan, TokenPoolSpendKind,
    SPEND_MIN_ACTIONS,
};
use super::store::{
    ContactRequestPair, PaidContactRequest, PendingRedrive, PrivateContactPayment,
    PrivatePaymentEntry, ShieldedNote, ShieldedStore, SpendContext, SubwalletId, TipStage,
};
use super::token_pool::{self, reserve_token_notes, TokenNoteReservation, TokenPoolConnection};
use crate::broadcast_outcome::{
    broadcast_tracking_delivery_checked, broadcast_tracking_endpoint, broadcast_was_refused,
    carries_consensus_rejection, wait_refusal_cause, BroadcastDelivery, TrackedBroadcast,
};
use crate::changeset::{PlatformWalletChangeSet, ShieldedChangeSet};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::wallet::asset_lock::orchestration::refuse_uncreditable_addresses;
use crate::wallet::identity::network::{
    refuse_keys_the_network_refuses_now, PaymentStarted, TokenPoolWrite,
};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use crate::write_evidence::{
    split_typed_wait, split_wait, WaitResult, WriteEvidence, WriteStep, Written,
};
use crate::AbsentWait;
use crate::WalletResult;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::pricing::{PoolSpend, SpendAmount};
use dpp::state_transition::split_form::StateTransitionForm;
use sha2::{Digest, Sha256};

use std::collections::{BTreeMap, HashSet};
use std::fmt::Display;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast::{
    identity_top_up_from_shielded_pool_requirement, shield_from_identity_requirement,
    token_purchase_from_shielded_pool_requirement,
    token_shielded_transfer_with_shielded_fee_requirement,
    token_unshield_with_shielded_fee_requirement, transition_protocol_requirement,
    BroadcastStateTransition, TypedWaitResult,
};
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::transition::identity_create_from_shielded_pool::identity_create_from_shielded_pool_transition_at;
use dash_sdk::platform::transition::outcome::{OutcomeEvidence, TransitionOutcome};
use dash_sdk::platform::transition::put_identity::identity_from_created_keys;
use dash_sdk::platform::{ContextProvider, Fetch};
use dash_sdk::query_types::{IdentityBalance, IdentityNonceFetcher};
use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, OrchardAddress,
    PlatformAddress,
};
use dpp::balances::credits::TokenAmount;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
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
use dpp::identity::{Identity, IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use dpp::prelude::{AddressNonce, Identifier, IdentityNonce};
use dpp::shielded::builder::{
    build_identity_create_from_shielded_pool_transition,
    build_identity_top_up_from_shielded_pool_transition,
    build_private_document_create_from_shielded_pool_transition,
    build_private_document_create_from_shielded_pool_transition_for_targets,
    build_shield_from_identity_transition, build_shield_transition,
    build_shielded_transfer_transition, build_shielded_withdrawal_transition,
    build_token_purchase_from_shielded_pool_transition,
    build_token_shielded_transfer_with_shielded_fee_transition,
    build_token_unshield_with_shielded_fee_transition, build_unshield_transition,
    check_unshield_output_address, IdentityCreateFromShieldedPoolBuildResult, OrchardProver,
    ShieldedFeePayer, SpendableNote, TokenPoolSpender,
};
use dpp::shielded::shielded_transition_archive_fee;
use dpp::shielded::{compute_minimum_shielded_fee, compute_shielded_identity_balance_write_fee};
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::accessors::IdentityTopUpFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shielded_withdrawal_transition::accessors::ShieldedWithdrawalTransitionAccessorsV0;
use dpp::state_transition::unshield_transition::accessors::UnshieldTransitionAccessorsV0;
use dpp::state_transition::{StateTransition, StateTransitionType};
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;
use grovedb_commitment_tree::{Anchor, PaymentAddress, Proof};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, trace, warn};

mod activity_log;
mod documents;
mod notes;
mod payout;
mod redrive;

pub(super) use activity_log::*;
#[cfg(test)]
use documents::test_document_context;
pub(in crate::wallet) use documents::*;
#[cfg(test)]
pub(crate) use documents::{pay_private_document_with_outcome, TestBroadcastOutcome};
pub(super) use notes::*;
use payout::{execute_payout, Payout};
pub(crate) use redrive::*;

const SHIELD_NUM_ACTIONS: usize = 2;

const SHIELD_FEE_RESERVE_MULTIPLIER: u64 = 2;

/// Max reserve for a single classical input. Use the input-aware quote
/// for a selection with more inputs or post-quantum witnesses.
pub fn shield_fee_reserve_credits(platform_version: &PlatformVersion) -> WalletResult<Credits> {
    shield_fee_reserve_for_inputs([PlatformAddress::P2pkh([0; 20])], platform_version)
}

/// Keep the processing and storage cushion separate from the one archive
/// charge. A key hash does not identify its scheme or whether the signer
/// will supply the stored-key form, so budget the largest full PQ witness.
pub(crate) fn shield_fee_reserve_for_inputs(
    addresses: impl IntoIterator<Item = PlatformAddress>,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    let fee = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, platform_version)
        .map_err(PlatformWalletError::shielded_build)?;
    let archive = shield_archive_reserve(addresses, platform_version)?;
    fee.checked_mul(SHIELD_FEE_RESERVE_MULTIPLIER)
        .and_then(|base| base.checked_add(archive))
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError("shield fee reserve overflows u64".to_string())
        })
}

fn shield_archive_reserve(
    addresses: impl IntoIterator<Item = PlatformAddress>,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(0);
    }
    let largest_witnesses = addresses
        .into_iter()
        .map(|address| (address, KeyType::SLH_DSA_SHA2_128S));
    shielded_transition_archive_fee(
        &shield_template(largest_witnesses)?.into(),
        StateTransitionForm::Legacy,
        platform_version,
    )
    .map_err(PlatformWalletError::shielded_build)
}

/// A shield from `addresses` with the largest value in every field, for every input the full
/// witness of the key type given with it (which a `P2pkh` address ignores), and no proof:
/// what the fee reserve and the size of a shield are budgeted from before anything is signed.
fn shield_template(
    addresses: impl IntoIterator<Item = (PlatformAddress, KeyType)>,
) -> WalletResult<ShieldTransitionV0> {
    let key_types: BTreeMap<_, _> = addresses.into_iter().collect();
    let inputs: BTreeMap<_, _> = key_types
        .keys()
        .map(|address| (*address, (AddressNonce::MAX, Credits::MAX)))
        .collect();
    let input_witnesses = key_types
        .iter()
        .map(|(address, key_type)| {
            AddressWitness::unsigned_placeholder(address, Some(*key_type)).ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError("unknown shield witness size".into())
            })
        })
        .collect::<WalletResult<_>>()?;
    Ok(ShieldTransitionV0 {
        inputs,
        actions: vec![note_selection::largest_action(); SHIELD_NUM_ACTIONS],
        amount: Credits::MAX,
        anchor: [0; 32],
        proof: vec![],
        binding_signature: [0; 64],
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        user_fee_increase: 0,
        input_witnesses,
    })
}

/// The most bytes a signed shield from `addresses` serializes to, with its proof and, for
/// every input, the full witness of the key type given with it: what a plan holds against the
/// largest transition a node takes. Unlike the fee reserve, which budgets the largest
/// post-quantum witness, this takes the key type the wallet derived the address with: the
/// reserve may be generous, while a shield planned too small leaves credits behind.
pub(crate) fn shield_size_budget_for_inputs(
    addresses: impl IntoIterator<Item = (PlatformAddress, KeyType)>,
) -> WalletResult<u64> {
    let mut template = shield_template(addresses)?;
    template.proof = vec![0; Proof::expected_proof_size(SHIELD_NUM_ACTIONS)];
    StateTransition::from(template)
        .serialize_to_bytes()
        .map(|bytes| bytes.len() as u64)
        .map_err(PlatformWalletError::shielded_build)
}

/// The least a signed shield from addresses must be able to pay: the flat minimum and the archive
/// fee of its bytes. Not what Platform charges, which meters the storage and processing of the
/// shield's writes and is known only once it executed ([`charged_fee`]).
fn signed_shield_fee(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    let base = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, platform_version)
        .map_err(PlatformWalletError::shielded_build)?;
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(base);
    }
    let bytes = transition
        .serialize_to_bytes()
        .map_err(PlatformWalletError::shielded_build)?;
    with_archive(base, bytes.len(), platform_version).map_err(PlatformWalletError::shielded_build)
}

/// The fee Platform charged for a transition, read from the receipt its wait verified: Drive
/// reports the whole charge (storage, processing and archive) as the transaction's gas, and the
/// receipt proves that number under the block's quorum signature. A difference of proved balances
/// would not do, as another payment can touch the same address. `None` without a receipt, which a
/// node leaves out when it cannot build it, and below protocol version 16.
fn charged_fee(receipt: Option<VerifiedTransactionReceipt>) -> Option<Credits> {
    receipt
        .filter(|receipt| receipt.code == 0)
        .and_then(|receipt| Credits::try_from(receipt.gas_used).ok())
}

fn addresses_not_enough_funds(
    e: &dash_sdk::Error,
) -> Option<&dpp::consensus::state::address_funds::AddressesNotEnoughFundsError> {
    use dpp::consensus::state::state_error::StateError;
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

fn reserve_shield_fee_on_input_0(
    mut inputs: BTreeMap<PlatformAddress, Credits>,
    fee: Credits,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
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
) -> WalletResult<ShieldRecipient> {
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

/// Shield credits from transparent platform addresses into the shielded pool, with the resulting
/// note assigned to `account`'s default Orchard payment address derived from `keys`.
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
) -> WalletResult<Written<()>> {
    shield_to(
        sdk, store, persister, wallet_id, keys, account, None, inputs, amount,
        [0u8; 36], // empty memo
        signer, prover,
    )
    .await
}

/// Shield credits from transparent platform addresses into the shielded pool. `recipient` selects
/// the note's Orchard payment address: `None` assigns it to `account`'s default address derived
/// from `keys` (the internal shield-to-self); `Some` pays a third-party address — the note funds
/// THAT wallet's pool and never becomes spendable here (a `Some` address this account's own IVK
/// recognizes is rejected — see [`resolve_shield_recipient`]). Either way the output is encrypted
/// under our own OVK, so the scan recovers the send from chain data and the live and scan-derived
/// activity ids line up.
///
/// A shield is one state transition, and it succeeds only once its wait returned and read its
/// inputs spent: it comes back with what that wait established ([`WriteStep::Shield`]).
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
) -> WalletResult<Written<()>> {
    shield_to_at_version(
        sdk,
        store,
        persister,
        wallet_id,
        keys,
        account,
        recipient,
        inputs,
        amount,
        memo,
        signer,
        prover,
        sdk.version(),
    )
    .await
}

/// [`shield_to`], built and priced at `platform_version`: the version the caller chose `inputs`
/// and their fee reserve at. A network that applies another version by the time the shield is
/// built is refused before anything is fetched or signed, as a version that moves while it is
/// prepared is.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn shield_to_at_version<
    S: ShieldedStore,
    Sig: Signer<PlatformAddress>,
    P: OrchardProver,
>(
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
    platform_version: &PlatformVersion,
) -> WalletResult<Written<()>> {
    let ShieldRecipient {
        address: recipient_addr,
        counterparty: external_counterparty,
        kind,
        direction,
    } = resolve_shield_recipient(keys, recipient).map_err(PlatformWalletError::before_dispatch)?;
    let id = SubwalletId::new(wallet_id, account);

    let version = platform_version;
    ensure_plan_version_matches_network(sdk, version)
        .map_err(PlatformWalletError::before_dispatch)?;
    let base = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, version)
        .map_err(PlatformWalletError::shielded_build)?;
    // For caller-supplied script or PQ addresses only the signer knows
    // the witness form. Check their exact archive cost after signing.
    let archive = if inputs
        .keys()
        .all(|a| matches!(a, PlatformAddress::P2pkh(_)))
    {
        shield_archive_reserve(inputs.keys().copied(), version)?
    } else {
        0
    };
    let claimed_fee = base
        .checked_add(archive)
        .ok_or(PlatformWalletError::InputSumOverflow)?;
    let inputs = reserve_shield_fee_on_input_0(inputs, claimed_fee)?;

    let fetched = fetch_inputs_with_nonce(sdk, &inputs)
        .await
        .map_err(|error| map_shield_input_fetch_error(&error))?;

    ensure_version_unchanged(sdk, version, None).map_err(PlatformWalletError::before_dispatch)?;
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
        version,
    )
    .await
    .map_err(PlatformWalletError::shielded_build)?;

    let minimum_fee = signed_shield_fee(&state_transition, version)?;
    if minimum_fee > claimed_fee {
        // Drive consumes the principal first and charges input zero's
        // remaining balance. Verify that residue without signing twice.
        let required = reserve_shield_fee_on_input_0(inputs, minimum_fee - claimed_fee)?;
        fetch_inputs_with_nonce(sdk, &required)
            .await
            .map_err(|error| map_shield_input_fetch_error(&error))?;
    }
    ensure_version_unchanged(sdk, version, None)?;
    trace!("Shield credits: state transition built, broadcasting...");
    let network = sdk.network;

    let pending_entry = stage_pending_activity(
        store,
        id,
        keys,
        LiveEntryParams {
            kind,
            direction,
            amount,
            // Known once Platform charged it ([`settle_shield`]).
            fee: None,
            counterparty: external_counterparty,
            memo: non_zero_memo(&memo),
            actions: shielded_actions(&state_transition),
            spent_notes: &[],
        },
    )
    .await?;
    // A shield spends no note and saves no record: its row is the host's from the start.
    queue_pending_row(persister, id, &pending_entry);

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

    let shielded = broadcast_shield(
        sdk,
        store,
        persister,
        wallet_id,
        id,
        &pending_entry,
        &state_transition,
        describe,
        version,
    )
    .await?;
    info!(
        account,
        credits = amount,
        "Shield admitted with its input addresses proved spent; the activity row awaits \
         on-chain confirmation by the shielded scan"
    );
    Ok(shielded)
}

#[allow(clippy::too_many_arguments)]
async fn broadcast_shield<S, D>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    state_transition: &StateTransition,
    describe: D,
    platform_version: &PlatformVersion,
) -> WalletResult<Written<()>>
where
    S: ShieldedStore,
    D: Fn(&dash_sdk::Error) -> String,
{
    let broadcast = match broadcast_tracking_delivery_checked(sdk, state_transition, None, || {
        ensure_version_unchanged(sdk, platform_version, None)
    })
    .await
    {
        Ok(broadcast) => broadcast,
        Err(stopped) if stopped.may_have_been_delivered => {
            // An earlier attempt may still execute. Keep waiting for its proof.
            BroadcastDelivery::MaybeDelivered(dash_sdk::Error::Config(stopped.error.to_string()))
                .into()
        }
        Err(stopped) => {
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
            return Err(stopped.error);
        }
    };
    let no_inputs = BTreeMap::new();
    settle_shield(
        store,
        persister,
        wallet_id,
        id,
        pending_entry,
        state_transition.inputs().unwrap_or(&no_inputs),
        broadcast,
        describe,
        || {
            state_transition
                .wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(sdk, None)
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn settle_shield<S, D, W, Fut>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    signed_inputs: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    broadcast: TrackedBroadcast,
    describe: D,
    wait: W,
) -> WalletResult<Written<()>>
where
    S: ShieldedStore,
    D: Fn(&dash_sdk::Error) -> String,
    W: FnOnce() -> Fut,
    Fut: Future<Output = Result<TypedWaitResult<StateTransitionProofResult>, dash_sdk::Error>>,
{
    let TrackedBroadcast { delivery, refusal } = broadcast;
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
            if let Some(refusal) = refusal {
                warn!(
                    account = id.account_index,
                    code = refusal.code(),
                    error = %refusal,
                    "Shield refused by the node it was sent to; leaving the activity row pending"
                );
                return Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "shield",
                    reason: node_refusal_reason(&refusal, describe(&e)),
                    refusal: Some(refusal),
                });
            }
            warn!(
                account = id.account_index,
                error = %e,
                "Shield broadcast may have been delivered; falling through to the result wait"
            );
            Some(describe(&e))
        }
    };

    let unproved = match wait().await {
        Ok(waited) => match shield_inputs_read_spent(signed_inputs, &waited.value) {
            Ok(()) => {
                if let Some(fee) = charged_fee(waited.receipt) {
                    record_charged_fee(store, persister, id, pending_entry, fee).await;
                }
                return Ok(Written::waited(WriteStep::Shield, waited).map(drop));
            }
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
        refusal: None,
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

/// Save ShieldFromIdentity's retry guard durably, then hand its Pending row to the host
/// ([`queue_pending_row`]) under a store read guard, downgraded from the write guard the retry
/// guard was saved under, so no writer gets in between. A stop before the save leaves no Pending
/// row on the host, and a pass that settles the retry guard writes the store after the Pending row
/// reached the host, so the host takes the rows in the store's order. A guard that is not saved
/// fails the row: nothing was sent.
async fn arm_identity_shield_redrive<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    state_transition: &StateTransition,
) -> WalletResult<[u8; 32]> {
    match save_identity_shield_guard(store, id, pending_entry, state_transition).await {
        Ok((activity_id, saved)) => {
            // Writers wait while the host persists, which keeps the order. A reader gets in as
            // long as no writer is waiting.
            let _saved = saved.downgrade();
            queue_pending_row(persister, id, pending_entry);
            Ok(activity_id)
        }
        Err(e) => {
            record_activity_status(
                store,
                persister,
                id.wallet_id,
                id,
                pending_entry,
                ShieldedActivityStatus::Failed,
                None,
            )
            .await;
            // The row says nothing was sent, and so does the error.
            Err(e.before_dispatch())
        }
    }
}

/// Returns the guard's activity id and the store write guard it was saved under.
async fn save_identity_shield_guard<'a, S: ShieldedStore>(
    store: &'a Arc<RwLock<S>>,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    state_transition: &StateTransition,
) -> WalletResult<([u8; 32], tokio::sync::RwLockWriteGuard<'a, S>)> {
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
    let mut saved = store.write().await;
    saved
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
        .map_err(PlatformWalletError::shielded_store)?;
    Ok((entry.id, saved))
}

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
) -> WalletResult<(Written<Credits>, ResponseMetadata)> {
    let ShieldRecipient {
        address: recipient_addr,
        counterparty: external_counterparty,
        kind,
        direction,
    } = resolve_shield_recipient(keys, recipient).map_err(PlatformWalletError::before_dispatch)?;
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

    // Only the signed transition fixes the actual key, nonce and proof lengths.
    let priced_fee = state_transition
        .serialize_to_bytes()
        .and_then(|bytes| {
            let version = sdk.version();
            let flat = compute_shielded_identity_balance_write_fee(2, version)?;
            with_archive(flat, bytes.len(), version)
        })
        .map_err(map_shield_from_identity_build_error)?;
    let required = amount.saturating_add(priced_fee);
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required,
            available,
        }
        .before_dispatch());
    }

    trace!("ShieldFromIdentity: state transition built, broadcasting...");

    let pending_entry = stage_pending_activity(
        store,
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
    .await?;

    let activity_id =
        arm_identity_shield_redrive(store, persister, id, &pending_entry, &state_transition)
            .await?;

    match state_transition.broadcast(sdk, None).await {
        Ok(()) => {}
        Err(e) if broadcast_was_refused(&e) => {
            let refusal = e.consensus_error().cloned().map(Box::new);
            return Err(settle_identity_shield_failure(
                sdk,
                store,
                id,
                activity_id,
                identity_id,
                nonce,
                e,
                refusal,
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

    let proof_outcome: Result<(Written<Credits>, ResponseMetadata), String> = match state_transition
        .wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(sdk, None)
        .await
        .map(split_typed_wait)
    {
        Ok((StateTransitionProofResult::VerifiedPartialIdentity(partial), wait))
            if partial.id == identity_id =>
        {
            partial
                .balance
                .ok_or_else(|| "the identity proof did not include the updated balance".to_string())
                .map(|balance| {
                    let metadata = wait.metadata.clone();
                    let evidence = WriteEvidence::waited(WriteStep::ShieldFromIdentity, wait);
                    (
                        Written {
                            value: balance,
                            evidence,
                        },
                        metadata,
                    )
                })
        }
        Ok((StateTransitionProofResult::VerifiedPartialIdentity(partial), _)) => Err(format!(
            "the proof returned identity {} but {} initiated the shield",
            partial.id, identity_id
        )),
        Ok((result, wait)) => {
            // Worded as before the wait's evidence was kept: the result and the metadata.
            let other = (result, wait.metadata);
            Err(format!(
                "an identity balance proof was expected, received {other:?}"
            ))
        }
        Err(wait_err) => {
            // A refusal the wait reported, which the SDK leaves unconfirmed for a payment out
            // of an identity's credits, still lets the nonce be checked
            if carries_consensus_rejection(&wait_err) || wait_refusal_cause(&wait_err).is_some() {
                return Err(settle_identity_shield_failure(
                    sdk,
                    store,
                    id,
                    activity_id,
                    identity_id,
                    nonce,
                    wait_err,
                    None,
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
                refusal: None,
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
///
/// `refusal` is the consensus error of a verdict the broadcast got, `None` for one the result wait
/// reported.
#[allow(clippy::too_many_arguments)]
async fn settle_identity_shield_failure<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: [u8; 32],
    identity_id: Identifier,
    nonce: IdentityNonce,
    verdict: dash_sdk::Error,
    refusal: Option<Box<ConsensusError>>,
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
        refusal,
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
/// notes. V0 authorizes `amount` plus the quoted fee. The identity receives
/// that total less the fee at execution, which can change while queued.
///
/// The proven balance comes with what the wait for the top-up established
/// ([`WriteStep::IdentityTopUpFromShieldedPool`]). The wait's proof shows the state the top-up
/// affects, not that this transition executed; a receipt in the evidence shows that.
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
) -> WalletResult<Written<Option<Credits>>> {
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
) -> WalletResult<Written<Option<Credits>>> {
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
        None,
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
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> WalletResult<(Written<Option<Credits>>, ResponseMetadata)> {
    ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
    sdk.ensure_protocol_requirement(identity_top_up_from_shielded_pool_requirement())
        .await?;
    let ProvedSpend {
        proof,
        metadata,
        evidence,
        ..
    } = execute_payout(
        sdk,
        store,
        anchor_cache,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::IdentityTopUp(identity_id),
        dispatch,
        prover,
        expected_plan,
        || async { Ok(()) },
        None,
    )
    .await?;
    let proven_balance = match proof {
        StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(proven, _)
            if proven.id() == identity_id =>
        {
            Some(proven.balance())
        }
        // A node that names the keys it proves proves the balance and the revision alone
        StateTransitionProofResult::VerifiedPartialIdentityWithShieldedNullifiers(proven, _)
            if proven.id == identity_id =>
        {
            proven.balance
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
    Ok((
        Written {
            value: proven_balance,
            evidence,
        },
        metadata,
    ))
}

const TOKEN_PURCHASE_OPERATION: &str = "token purchase from shielded pool";

/// How a token purchase from the shielded pool ([`token_purchase_from_pool`]) ended when it
/// returned no error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTokenPurchaseOutcome {
    /// Platform accepted the purchase and answered with a proof of the token pool's balance. That
    /// proof binds neither the notes the purchase spent nor the tokens it minted, so it does not
    /// show that this purchase executed. The purchase is kept exactly as a spend whose result could
    /// not be read is: its notes stay reserved, its recovery record stays saved and its activity
    /// row stays pending. Once the purchase lands, a shielded sync confirms the row when it finds
    /// the change note of the purchase's fee bundle, and marks the notes spent (dropping the
    /// record) when it finds their nullifiers; until then the row stays pending. A purchase another
    /// device on the same seed displaced, by spending one of its notes first, also stays pending: a
    /// known limitation of every pending spend kind, tracked separately.
    ///
    /// The outcome comes with what the purchase's wait established
    /// ([`WriteStep::TokenPurchaseFromShieldedPool`]), as it came. Its proof shows the state
    /// the purchase affects, which alone does not prove that it executed; a verified receipt
    /// of its success, when the node sent one, does
    /// ([`TypedWaitResult::is_execution_proved`]). The wallet keeps the purchase pending
    /// until a sync confirms it either way.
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
) -> WalletResult<()> {
    fetch_shielded_pool_token_contract(sdk, data_contract_id, token_contract_position)
        .await
        .map(|_| ())
}

pub(super) async fn fetch_shielded_pool_token_contract(
    sdk: &Arc<dash_sdk::Sdk>,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> WalletResult<Arc<DataContract>> {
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
) -> WalletResult<&'static PlatformVersion> {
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

/// Buy `token_count` tokens of the token at `token_contract_position` of `data_contract_id` at its
/// direct purchase price (`TokenPurchaseFromShieldedPool`, type 28), paying `total_agreed_price`
/// plus the fee from `account`'s notes, the change going back to the account.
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
) -> WalletResult<Written<ShieldedTokenPurchaseOutcome>> {
    token_purchase_from_pool_dispatched(
        sdk,
        store,
        persister,
        wallet_id,
        keys,
        account,
        data_contract_id,
        token_contract_position,
        token_count,
        total_agreed_price,
        None,
        prover,
    )
    .await
}

/// [`token_purchase_from_pool`], with the spend shown to the host's hook `dispatch` before its
/// first broadcast when there is one ([`ShieldedDispatch`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_purchase_from_pool_dispatched<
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
    token_contract_position: TokenContractPosition,
    token_count: TokenAmount,
    total_agreed_price: Credits,
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
) -> WalletResult<Written<ShieldedTokenPurchaseOutcome>> {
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
        .map_err(PlatformWalletError::shielded_build)?;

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
            SelectionFee(
                ShieldedFeeKind::TokenPurchase,
                Some(PoolSpend::Purchase {
                    actions: 2,
                    position: token_contract_position,
                    count: token_count,
                    price: total_agreed_price,
                }),
            ),
            max_notes,
            platform_version,
        )
        .await
        .map_err(PlatformWalletError::before_dispatch)?;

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
        .map_err(PlatformWalletError::shielded_build)?;
        debug_assert_eq!(
            fee_used, exact_fee,
            "builder fee must match the reserved token purchase fee"
        );

        pending_entry = record_pending_token_purchase(
            store,
            id,
            &views,
            token_id,
            total_agreed_price,
            fee_used,
            &state_transition,
            &selected_notes,
        )
        .await?;

        trace!("TokenPurchaseFromShieldedPool: state transition built, saving and broadcasting...");
        save_spend_then_broadcast(
            store,
            persister,
            dispatch.map(SpendDispatch::of_credit_spend),
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            TOKEN_PURCHASE_OPERATION,
            None,
            None,
            || Ok(()),
            || {
                broadcast_shielded_spend_waited(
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
        result,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn record_pending_token_purchase<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    views: &AccountViewingKeys,
    token_id: Identifier,
    total_agreed_price: Credits,
    fee: Credits,
    state_transition: &StateTransition,
    spent_notes: &[ShieldedNote],
) -> WalletResult<Option<ShieldedActivityEntry>> {
    stage_pending_activity(
        store,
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

#[allow(clippy::too_many_arguments)]
async fn settle_token_purchase<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    token_id: Identifier,
    pending_entry: &Option<ShieldedActivityEntry>,
    reservation: NoteReservation<S>,
    result: Result<TypedWaitResult<StateTransitionProofResult>, SpendFailure>,
) -> WalletResult<Written<ShieldedTokenPurchaseOutcome>> {
    match result.map(split_typed_wait) {
        Ok((proof, wait)) => {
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
            Ok(Written {
                value: ShieldedTokenPurchaseOutcome::Submitted,
                evidence: WriteEvidence::waited(
                    TokenPoolWrite::PurchaseFromCreditPool.step(),
                    wait,
                ),
            })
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
    pending_entry: ShieldedActivityEntry,
    state_transition: StateTransition,
    token_id: Identifier,
    outcome: Result<TypedWaitResult<StateTransitionProofResult>, SpendFailure>,
) -> Result<Written<ShieldedTokenPurchaseOutcome>, PlatformWalletError> {
    let mut reservation = {
        let mut locked = store.write().await;
        locked
            .save_activity(id, &pending_entry)
            .map_err(PlatformWalletError::shielded_store)?;
        mark_notes_pending(&mut *locked, store, id, notes)?
    };
    let pending_entry = Some(pending_entry);
    let result = save_spend_then_broadcast(
        store,
        None,
        None,
        id,
        &pending_entry,
        [7; 32],
        0,
        notes,
        &mut reservation,
        &state_transition,
        TOKEN_PURCHASE_OPERATION,
        None,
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

/// Where a token pool spend paid from the credit pool sends its tokens.
#[derive(Debug, Clone, Copy)]
pub(in crate::wallet) enum TokenPoolSpendTarget<'a> {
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

    /// The step an accepted spend to this target is reported under, with what its wait
    /// established.
    fn step(&self) -> WriteStep {
        match self {
            Self::ShieldedTransfer { .. } => TokenPoolWrite::TransferWithShieldedFee.step(),
            Self::Unshield { .. } => TokenPoolWrite::UnshieldWithShieldedFee.step(),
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
    /// Platform accepted the spend. It comes with what the spend's wait established, under
    /// the step of its transition ([`WriteStep::TokenShieldedTransferWithShieldedFee`] and
    /// [`WriteStep::TokenUnshieldWithShieldedFee`] for a spend paid from the credit pool,
    /// [`WriteStep::TokenShieldedTransfer`], [`WriteStep::TokenUnshield`] and
    /// [`WriteStep::TokenBurnFromPool`] for one an identity signs), as it came. Its proof
    /// shows the state the spend affects, which alone does not prove that it executed; a
    /// verified receipt of its success, when the node sent one, does
    /// ([`TypedWaitResult::is_execution_proved`]). The wallet keeps the spend pending until
    /// a sync confirms it either way.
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

/// What a token pool spend of `kind` moving `amount` of `token_id` would take from `id`'s notes,
/// chosen as the spend chooses them, at `platform_version`: for a form to show the fee before
/// sending. Reads the store only, reserves nothing, and refuses as the spend would refuse on these
/// notes: a zero amount, an unshield above the most one transition moves
/// (`MAX_DISTRIBUTION_PARAM`), too few tokens
/// ([`PlatformWalletError::TokenShieldedInsufficientBalance`]), too few credits for the fee
/// ([`PlatformWalletError::ShieldedInsufficientBalance`], or
/// [`PlatformWalletError::ShieldedBalanceHeld`] while others are held), or more notes than fit
/// ([`PlatformWalletError::ShieldedTooManyNotes`]). The spend itself may still be refused for what
/// this does not read: the network, the token's configuration, the anchors.
pub async fn token_pool_spend_preview<S>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    token_id: Identifier,
    token_contract_position: TokenContractPosition,
    kind: TokenPoolSpendKind,
    amount: TokenAmount,
    platform_version: &PlatformVersion,
) -> WalletResult<ShieldedTokenSpendPreview>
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
        .map_err(PlatformWalletError::shielded_store)?;
    let (selected, _, fee) = select_priced_notes(
        &unspent,
        0,
        2,
        token_spend_fee(kind, token_actions, token_contract_position, amount),
        platform_version,
    )
    .map_err(|e| name_held_credits(e, &*store, id))?;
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

fn token_spend_fee(
    kind: TokenPoolSpendKind,
    token_actions: usize,
    token_contract_position: TokenContractPosition,
    amount: TokenAmount,
) -> SelectionFee<'static> {
    SelectionFee(
        ShieldedFeeKind::TokenPoolSpend {
            kind,
            token_actions,
        },
        Some(match kind {
            TokenPoolSpendKind::ShieldedTransfer => PoolSpend::TokenTransfer {
                actions: token_actions,
                position: token_contract_position,
            },
            TokenPoolSpendKind::Unshield => PoolSpend::TokenUnshield {
                actions: token_actions,
                position: token_contract_position,
                amount,
            },
        }),
    )
}

/// [`token_pool_spend_preview`] at the protocol version a spend through `sdk` would sign at, chosen
/// as the spend chooses it ([`token_pool_paid_signing_version`]) from the network version `sdk`
/// last verified, which it learns first when none was ([`learn_network_version`]). An SDK whose
/// version is not that one is refused here as the
/// spend refuses it ([`PlatformWalletError::ShieldedProtocolVersionMismatch`]).
pub async fn token_pool_spend_preview_for<S>(
    sdk: &dash_sdk::Sdk,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    token_id: Identifier,
    token_contract_position: TokenContractPosition,
    kind: TokenPoolSpendKind,
    amount: TokenAmount,
) -> WalletResult<ShieldedTokenSpendPreview>
where
    S: ShieldedStore + TokenPoolConnection,
{
    learn_network_version(sdk).await;
    let platform_version = token_pool_paid_signing_version(
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )
    .map_err(PlatformWalletError::before_dispatch)?;
    token_pool_spend_preview(
        store,
        id,
        token_id,
        token_contract_position,
        kind,
        amount,
        platform_version,
    )
    .await
    .map_err(PlatformWalletError::before_dispatch)
}

pub(super) async fn fetch_token_pool_anchor_set(
    sdk: &Arc<dash_sdk::Sdk>,
    token_id: Identifier,
) -> WalletResult<HashSet<[u8; 32]>> {
    Ok(fetch_token_pool_anchor_set_at(sdk, token_id).await?.0)
}

pub(super) async fn fetch_token_pool_anchor_set_at(
    sdk: &Arc<dash_sdk::Sdk>,
    token_id: Identifier,
) -> WalletResult<(HashSet<[u8; 32]>, u64)> {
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

/// Send `amount` of the token at `token_contract_position` of `data_contract_id` from `account`'s
/// notes in the token's shielded pool to `recipient`, an Orchard address in the same pool
/// (`TokenShieldedTransferWithShieldedFee`, type 26).
///
/// It then reserves the account's token notes covering `amount`, largest first, and credit pool
/// notes covering the fee for the token bundle's action count, each bounded by what fits one
/// transition. The token notes' Merkle paths come from the leaves the token pool scan kept, and
/// their root must be an anchor the token pool records; otherwise the spend is refused with
/// [`PlatformWalletError::ShieldedNoRecordedAnchor`] and a shielded sync fixes it.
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
) -> WalletResult<Written<ShieldedTokenSpendOutcome>>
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
        None,
        prover,
    )
    .await
}

/// Move `amount` of the token at `token_contract_position` of `data_contract_id` from `account`'s
/// notes in the token's shielded pool into `recipient_id`'s token balance
/// (`TokenUnshieldWithShieldedFee`, type 27).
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
) -> WalletResult<Written<ShieldedTokenSpendOutcome>>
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
        None,
        prover,
    )
    .await
}

/// [`token_shielded_transfer`] or [`token_unshield`], as `target` says, with the spend shown to
/// the host's hook `dispatch` before its first broadcast when there is one ([`ShieldedDispatch`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_pool_spend<S, P>(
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
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
) -> WalletResult<Written<ShieldedTokenSpendOutcome>>
where
    S: ShieldedStore + TokenPoolConnection,
    P: OrchardProver,
{
    let kind = target.kind();
    let operation = target.operation();
    ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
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
        .map_err(PlatformWalletError::shielded_build)?;

    let views = keys.viewing_keys();
    let own_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);

    let (token_notes, mut token_reservation) =
        reserve_token_notes(&*store.read().await, id, token_id, amount, max_token_notes)
            .map_err(PlatformWalletError::before_dispatch)?;
    let token_actions = token_pool_spend_token_actions(token_notes.len());
    let max_fee_notes = kind
        .max_fee_notes(token_actions, platform_version)
        .map_err(PlatformWalletError::shielded_build);
    let fee_reserved = match max_fee_notes {
        Ok(max_fee_notes) => {
            reserve_notes_covering_at_most(
                store,
                id,
                0,
                2,
                token_spend_fee(kind, token_actions, token_contract_position, amount),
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
            return Err(e.before_dispatch());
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
        .map_err(PlatformWalletError::shielded_build)?;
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

        pending_entry = stage_pending_activity(
            store,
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
        .await?;
        if let Some(entry) = &pending_entry {
            token_reservation.rekey(
                &*store.read().await,
                entry.id,
                token_bundle_binds_fee_bundle(platform_version),
            )?;
        }

        save_spend_then_broadcast(
            store,
            persister,
            dispatch.map(|hook| SpendDispatch {
                hook,
                token_notes: &token_notes,
            }),
            id,
            &pending_entry,
            fee_anchor.to_bytes(),
            anchors_height,
            &selected_notes,
            &mut reservation,
            &state_transition,
            operation,
            None,
            None,
            || Ok(()),
            || {
                broadcast_shielded_spend_waited(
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
        target.step(),
        result,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn settle_token_pool_spend<S>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    token_id: Identifier,
    pending_entry: &Option<ShieldedActivityEntry>,
    reservation: NoteReservation<S>,
    token_reservation: TokenNoteReservation,
    operation: &'static str,
    step: WriteStep,
    result: Result<TypedWaitResult<StateTransitionProofResult>, SpendFailure>,
) -> WalletResult<Written<ShieldedTokenSpendOutcome>>
where
    S: ShieldedStore + TokenPoolConnection,
{
    match result.map(split_typed_wait) {
        Ok((proof, wait)) => {
            info!(
                account = id.account_index,
                token = %token_id,
                result = ?std::mem::discriminant(&proof),
                "{operation} accepted; pending until a shielded sync confirms it"
            );
            Ok(Written {
                value: ShieldedTokenSpendOutcome::Submitted,
                evidence: WriteEvidence::waited(step, wait),
            })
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

/// Refuse a pool spend that credits `address` when dpp's credited-address rule refuses it at the
/// SDK's version or at `network_version`, the one the caller already knows the network to run:
/// before the proof, and as made before anything was dispatched. Platform would refuse it only
/// after the proof, and a refusal from a node leaves the notes reserved
/// ([`classify_spend_wait_failure`]).
async fn refuse_uncreditable_address(
    address: &PlatformAddress,
    transition_type: StateTransitionType,
    sdk_version: &PlatformVersion,
    network_version: u32,
) -> WalletResult<()> {
    refuse_uncreditable_addresses(&[address], transition_type, sdk_version, true, || {
        std::future::ready(Ok(network_version))
    })
    .await
    .map_err(PlatformWalletError::before_dispatch)
}

/// Unshield funds from `account`'s shielded notes to a
/// transparent platform address. V0 authorizes `amount` plus the quoted fee.
/// The address receives that total less the execution block's fee, which
/// can change while queued.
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
) -> WalletResult<Written<()>> {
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
) -> WalletResult<Written<()>> {
    unshield_dispatched(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        to_address,
        amount,
        None,
        prover,
        expected_plan,
    )
    .await
}

/// [`unshield_with_plan`], with the spend shown to the host's hook `dispatch` before its first
/// broadcast when there is one ([`ShieldedDispatch`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn unshield_dispatched<S: ShieldedStore, P: OrchardProver>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    to_address: &PlatformAddress,
    amount: u64,
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> WalletResult<Written<()>> {
    execute_payout(
        sdk,
        store,
        anchor_cache,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::Unshield(*to_address),
        dispatch,
        prover,
        expected_plan,
        || async { Ok(()) },
        None,
    )
    .await
    .map(|spend| Written {
        value: (),
        evidence: spend.evidence,
    })
}

/// Transfer funds privately from `account`'s shielded notes to
/// another Orchard payment address.
///
/// A transfer, an unshield and a withdrawal are each one state transition and succeed only
/// once their wait returned: each comes back with what that wait established, under its own
/// step ([`WriteStep::ShieldedTransfer`], [`WriteStep::Unshield`],
/// [`WriteStep::ShieldedWithdrawal`]). A spend whose wait failed is an error that keeps its
/// notes reserved, as before, and hands out nothing.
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
) -> WalletResult<Written<()>> {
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
) -> WalletResult<Written<()>> {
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
        None,
        prover,
        expected_plan,
        || async { Ok(()) },
        None,
    )
    .await
    .map(|spend| Written {
        value: (),
        evidence: spend.evidence,
    })
}

/// A plan that no longer holds is refused at the reservation, before any note is claimed;
/// `once_claimed` then runs all the same, and its refusal is returned instead, so the plan is the
/// last check either way.
///
/// Returns the transfer's history id ([`ProvedSpend::activity_id`]).
///
/// `tip`, for a transfer that pays a tip, is staged with the transfer's record
/// ([`ShieldedStore::arm_tip_redrive`]), and decided with it.
///
/// `dispatch` is the host's hook, shown the spend before its first broadcast when there is one
/// ([`ShieldedDispatch`]).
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
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
    once_claimed: C,
    tip: Option<&TipStage>,
) -> WalletResult<Written<[u8; 32]>>
where
    S: ShieldedStore,
    P: OrchardProver,
    C: FnOnce() -> CFut,
    CFut: Future<Output = WalletResult<()>>,
{
    let recipient =
        payment_address_to_orchard(to_address).map_err(PlatformWalletError::before_dispatch)?;
    execute_payout(
        sdk,
        store,
        anchor_cache,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::Transfer { recipient, memo },
        dispatch,
        prover,
        expected_plan,
        once_claimed,
        tip,
    )
    .await
    .map(|spend| Written {
        value: spend.activity_id,
        evidence: spend.evidence,
    })
}

/// Withdraw funds from `account`'s shielded notes to a Core L1 address.
/// V0 signs the gross debit. The fee schedule at execution determines the
/// reserve available for the Core withdrawal.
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
) -> WalletResult<Written<()>> {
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
) -> WalletResult<Written<()>> {
    withdraw_dispatched(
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
        None,
        prover,
        expected_plan,
    )
    .await
}

/// [`withdraw_with_plan`], with the spend shown to the host's hook `dispatch` before its first
/// broadcast when there is one ([`ShieldedDispatch`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn withdraw_dispatched<S: ShieldedStore, P: OrchardProver>(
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
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
) -> WalletResult<Written<()>> {
    execute_payout(
        sdk,
        store,
        anchor_cache,
        persister,
        SubwalletId::new(wallet_id, account),
        keys,
        amount,
        Payout::Withdrawal {
            address: to_address,
            core_fee_per_byte,
        },
        dispatch,
        prover,
        expected_plan,
        || async { Ok(()) },
        None,
    )
    .await
    .map(|spend| Written {
        value: (),
        evidence: spend.evidence,
    })
}

/// Create a brand-new Platform identity funded directly from `account`'s shielded notes.
///
/// The identity comes with the evidence of the create
/// ([`WriteStep::IdentityCreateFromShieldedPool`]): what its wait established, or, when that
/// wait returned no result and proved reads then found an identity at the id the create
/// derives that holds every submitted key, the reason there is none
/// ([`AbsentWait::ProvedByLaterRead`]). Those reads show that such an identity exists. They do
/// not show which transition created it: the id commits to the spent notes, so another device
/// with the same seed that spends the same notes for the same keys makes the same identity.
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
) -> WalletResult<Written<(Identifier, Identity)>>
where
    S: ShieldedStore,
    P: OrchardProver,
    IS: Signer<IdentityPublicKey>,
{
    identity_create_from_shielded_pool_dispatched(
        sdk,
        store,
        anchor_cache,
        persister,
        wallet_id,
        keys,
        account,
        public_keys,
        denomination,
        send_to_address_on_creation_failure,
        identity_signer,
        None,
        prover,
    )
    .await
}

/// [`identity_create_from_shielded_pool`], with the spend shown to the host's hook `dispatch`
/// before its first broadcast when there is one ([`ShieldedDispatch`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn identity_create_from_shielded_pool_dispatched<S, P, IS>(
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
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
) -> WalletResult<Written<(Identifier, Identity)>>
where
    S: ShieldedStore,
    P: OrchardProver,
    IS: Signer<IdentityPublicKey>,
{
    if public_keys.is_empty() {
        return Err(PlatformWalletError::ShieldedBuildError(
            "identity-create-from-shielded-pool requires at least one public key".to_string(),
        )
        .before_dispatch());
    }
    let submitted_public_keys = submitted_identity_create_keys(&public_keys)?;
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let num_keys = public_keys.len();

    let platform_version = sdk.version();
    ensure_version_unchanged(sdk, platform_version, None)
        .map_err(PlatformWalletError::before_dispatch)?;
    let (selected_notes, total_input, predicted_fee, mut reservation) =
        reserve_unspent_notes_for_denomination(
            sdk,
            store,
            id,
            denomination,
            2,
            &public_keys,
            send_to_address_on_creation_failure,
            platform_version,
        )
        .await
        .map_err(PlatformWalletError::before_dispatch)?;

    info!(
        account,
        denomination,
        predicted_fee,
        inputs = selected_notes.len(),
        total_input,
        keys = num_keys,
        "IdentityCreateFromShieldedPool"
    );

    let mut pending_entry = None;
    let mut derived_identity_id = None;
    let result = async {
        let network_version =
            refuse_keys_the_network_refuses_now(sdk, submitted_public_keys.values()).await?;
        refuse_uncreditable_address(
            &send_to_address_on_creation_failure,
            StateTransitionType::IdentityCreateFromShieldedPool,
            platform_version,
            network_version,
        )
        .await?;
        ensure_version_unchanged(sdk, platform_version, None)
            .map_err(PlatformWalletError::before_dispatch)?;
        let (spends, anchor, anchor_height) =
            extract_spends_and_cached_anchor(sdk, store, anchor_cache, &selected_notes, None)
                .await?;
        ensure_version_unchanged(sdk, platform_version, None)
            .map_err(PlatformWalletError::before_dispatch)?;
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
            platform_version,
        )
        .await
        .map_err(PlatformWalletError::shielded_build)?;

        ensure_version_unchanged(sdk, platform_version, None)
            .map_err(PlatformWalletError::before_dispatch)?;
        ensure_built_fee(build.predicted_fee, predicted_fee, predicted_fee, None)
            .map_err(PlatformWalletError::before_dispatch)?;
        let identity_id = build.identity_id;
        derived_identity_id = Some(identity_id);

        pending_entry = stage_pending_activity(
            store,
            id,
            &views,
            identity_create_activity(&build, denomination, &selected_notes),
        )
        .await?;

        let st = identity_create_from_shielded_pool_transition_at(
            build.public_keys,
            denomination,
            send_to_address_on_creation_failure,
            build.bundle,
            platform_version,
        )
        .map_err(PlatformWalletError::shielded_build)?;

        trace!("IdentityCreateFromShieldedPool: built, saving and broadcasting via SDK...");
        broadcast_identity_create_with_redrive(
            sdk,
            store,
            persister,
            dispatch,
            id,
            &pending_entry,
            anchor_bytes,
            anchor_height,
            &selected_notes,
            &mut reservation,
            &st,
            identity_id,
            submitted_public_keys,
            predicted_fee,
            platform_version,
        )
        .await
    }
    .await;
    if result.is_err() {
        if let Some(anchor_cache) = anchor_cache.for_sdk(sdk) {
            anchor_cache.invalidate();
        }
    }

    match result {
        Ok(created) => {
            let identity_id = created.value.0;
            reservation.hand_over();
            let confirmed = record_activity_status(
                store,
                persister,
                wallet_id,
                id,
                &pending_entry,
                ShieldedActivityStatus::Confirmed,
                None,
            )
            .await;
            if let Err(e) =
                finalize_pending(store, persister, wallet_id, id, &selected_notes, confirmed).await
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
            Ok(created)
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

fn identity_create_activity<'a>(
    build: &'a IdentityCreateFromShieldedPoolBuildResult,
    denomination: u64,
    selected_notes: &'a [ShieldedNote],
) -> LiveEntryParams<'a> {
    let identity_id = build.identity_id;
    LiveEntryParams {
        kind: ShieldedActivityKind::IdentityCreate {
            identity_id: identity_id.to_buffer(),
        },
        direction: ShieldedDirection::Out,
        amount: denomination.saturating_sub(build.predicted_fee),
        fee: Some(build.predicted_fee),
        counterparty: Some(identity_id.to_buffer().to_vec()),
        memo: None,
        actions: &build.bundle.actions,
        spent_notes: selected_notes,
    }
}

fn submitted_identity_create_keys(
    public_keys: &[(IdentityPublicKey, IdentityPublicKeyInCreation)],
) -> WalletResult<BTreeMap<u32, IdentityPublicKey>> {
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
        (
            PlatformWalletError::ShieldedSpendUnconfirmed {
                reason, refusal, ..
            },
            Some(identity_id),
        ) => PlatformWalletError::ShieldedBroadcastUnconfirmed {
            identity_id,
            reason,
            refusal,
        },
        (error, _) => error,
    }
}

#[allow(clippy::too_many_arguments)]
async fn broadcast_identity_create_with_redrive<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    dispatch: Option<&dyn ShieldedDispatch>,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    reservation: &mut NoteReservation<S>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_public_keys: BTreeMap<u32, IdentityPublicKey>,
    predicted_fee: Credits,
    platform_version: &PlatformVersion,
) -> Result<Written<(Identifier, Identity)>, SpendFailure> {
    save_spend_then_broadcast(
        store,
        persister,
        dispatch.map(SpendDispatch::of_credit_spend),
        id,
        pending_entry,
        anchor,
        anchor_height,
        notes,
        reservation,
        st,
        IDENTITY_CREATE_OPERATION,
        None,
        Some(SpendContext::capture(
            sdk,
            ShieldedFeeKind::IdentityCreate {
                num_keys: submitted_public_keys.len(),
            },
            predicted_fee,
            platform_version,
        )),
        || {
            ensure_version_unchanged(sdk, platform_version, None)
                .map_err(PlatformWalletError::before_dispatch)
        },
        || {
            broadcast_identity_create(
                sdk,
                st,
                identity_id,
                submitted_public_keys,
                platform_version,
            )
        },
    )
    .await
}

const IDENTITY_CREATE_OPERATION: &str = "identity create from shielded pool";

async fn broadcast_identity_create(
    sdk: &Arc<dash_sdk::Sdk>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_public_keys: BTreeMap<u32, IdentityPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<Written<(Identifier, Identity)>, SpendFailure> {
    let (TrackedBroadcast { delivery, refusal }, endpoint) =
        broadcast_tracking_endpoint(sdk, st, || {
            ensure_version_unchanged(sdk, platform_version, None)
        })
        .await
        .map_err(|stopped| SpendFailure {
            error: if stopped.may_have_been_delivered {
                PlatformWalletError::ShieldedBroadcastUnconfirmed {
                    identity_id,
                    reason: stopped.error.to_string(),
                    refusal: None,
                }
            } else {
                stopped.error.before_dispatch()
            },
            never_delivered: !stopped.may_have_been_delivered,
        })?;
    match delivery {
        BroadcastDelivery::Admitted => {}
        BroadcastDelivery::NeverDelivered(e) => {
            return Err(SpendFailure {
                error: definite_broadcast_failure(&e),
                never_delivered: true,
            });
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            if let Some(refusal) = refusal {
                warn!(
                    derived_id = %identity_id,
                    code = refusal.code(),
                    error = %refusal,
                    "IdentityCreateFromShieldedPool: refused by the node it was sent to"
                );
                return Err(SpendFailure::from(
                    PlatformWalletError::ShieldedBroadcastUnconfirmed {
                        identity_id,
                        reason: node_refusal_reason(&refusal, &refusal),
                        refusal: Some(refusal),
                    },
                ));
            }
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

/// [`read_created_identity`], for an identity that holds each of the submitted keys only: one
/// that does not was made by another transition.
///
/// The id commits to the spent nullifiers, not to the keys. A bundle of two or more notes has
/// no padding, so another device with the same seed that spends the same notes makes the same
/// id, for its own identity slot and keys. When its create executes first, this one's wait
/// returns that identity. Recorded at this create's slot, the slot's keys cannot sign for it,
/// and the slot whose keys it holds looks free.
///
/// The create reads as unconfirmed: its notes and record stay for the scan, which settles
/// them, and an identity discovery finds the identity at its own slot.
async fn await_identity_create(
    sdk: &Arc<dash_sdk::Sdk>,
    endpoint: Option<&dash_sdk::sdk::Address>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_public_keys: BTreeMap<u32, IdentityPublicKey>,
) -> Result<Written<(Identifier, Identity)>, SpendFailure> {
    let submitted = submitted_public_keys.clone();
    let created =
        read_created_identity(sdk, endpoint, st, identity_id, submitted_public_keys).await?;
    let identity = &created.value.1;
    let own = submitted.iter().all(|(key_id, key)| {
        (identity.public_keys().get(key_id))
            .is_some_and(|held| held.key_type() == key.key_type() && held.data() == key.data())
    });
    if own {
        return Ok(created);
    }
    warn!(
        derived_id = %identity_id,
        "IdentityCreateFromShieldedPool: the identity on chain holds other keys than the ones \
         submitted; another transition spending the same notes created it"
    );
    Err(SpendFailure::from(
        PlatformWalletError::ShieldedBroadcastUnconfirmed {
            identity_id,
            reason: "the identity holds other keys than the ones submitted: another transition \
                     spending the same notes created it"
                .to_string(),
            refusal: None,
        },
    ))
}

async fn read_created_identity(
    sdk: &Arc<dash_sdk::Sdk>,
    endpoint: Option<&dash_sdk::sdk::Address>,
    st: &StateTransition,
    identity_id: Identifier,
    submitted_public_keys: BTreeMap<u32, IdentityPublicKey>,
) -> Result<Written<(Identifier, Identity)>, SpendFailure> {
    let unconfirmed = |reason: String| {
        SpendFailure::from(PlatformWalletError::ShieldedBroadcastUnconfirmed {
            identity_id,
            reason,
            refusal: None,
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
    let reader = || Arc::new(sdk.scoped_to_address(endpoint.clone()));

    // The wait result, not only its proof result: its receipt, when the node includes one, is
    // the evidence that this create executed
    let wait = match st
        .wait_for_outcome(
            &reader(),
            StateTransitionProofGuarantee::AffectedState,
            None,
        )
        .await
    {
        Ok(wait) => wait,
        Err(wait_err) => {
            warn!(
                derived_id = %identity_id,
                error = %wait_err,
                "IdentityCreateFromShieldedPool: broadcast accepted but result confirmation \
                 failed; falling back to fetching the identity by its derived id"
            );
            let found = match fetch_identity_with_retries(reader, identity_id).await {
                Some(identity) => Some(identity),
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
                    if identity.public_keys().is_empty() {
                        identity.set_public_keys(submitted_public_keys);
                    }
                    // The wait returned no result. Proved reads made after it found an
                    // identity at the derived id; the caller keeps it only when it holds every
                    // submitted key. The reads do not show which transition created it.
                    Ok(Written {
                        value: (identity.id(), identity),
                        evidence: WriteEvidence::absent(
                            WriteStep::IdentityCreateFromShieldedPool,
                            AbsentWait::ProvedByLaterRead,
                        ),
                    })
                }
                None => Err(unconfirmed(wait_err.to_string())),
            };
        }
    };

    // From protocol version 16 the proof holds the keys the create names, not the identity's
    // whole key set. The SDK owns when those keys are the whole identity and how it is read
    // otherwise, re-reads included ([`identity_from_created_keys`]); a read that never counts
    // leaves the create unconfirmed, as a result that could not be read does.
    let created = wait.created_identity_keys();
    let (result, wait) = split_wait(wait);
    let created_by_this_wait = |identity: Identity| Written {
        value: (identity.id(), identity),
        evidence: WriteEvidence::waited(WriteStep::IdentityCreateFromShieldedPool, wait),
    };
    if let Some(created) = created {
        let identity = identity_from_created_keys(&reader(), created)
            .await
            .map_err(|error| unconfirmed(error.to_string()))?;
        return Ok(created_by_this_wait(identity));
    }
    let identity = match result {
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

    Ok(created_by_this_wait(identity))
}

const IDENTITY_CREATE_FETCH_RETRIES: usize = 4;

const IDENTITY_CREATE_FETCH_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

async fn fetch_identity_with_retries(
    sdk: impl Fn() -> Arc<dash_sdk::Sdk>,
    identity_id: Identifier,
) -> Option<Identity> {
    for attempt in 0..IDENTITY_CREATE_FETCH_RETRIES {
        match fetch_large_identity(&sdk(), identity_id, None).await {
            Ok((Some(identity), _)) => return Some(identity),
            Ok((None, _)) => {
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
async fn probe_identity_create(
    sdk: &dash_sdk::Sdk,
    st: &StateTransition,
    identity_id: Identifier,
) -> IdentityCreateProbe {
    let outcome = sdk
        .state_transition_outcome(st, OutcomeEvidence::default())
        .await;
    let identity = fetch_large_identity(sdk, identity_id, None)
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

fn ensure_verified_network_version_supported(sdk: &Arc<dash_sdk::Sdk>) -> WalletResult<()> {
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

/// Refuse a spend, before anything is built, saved or broadcast, when the protocol version the
/// network applies is no longer `platform_version`, the one the spend captured to select its notes
/// and check its plan: the SDK's own version moved (the anchor fetch that precedes the build can
/// teach it a newer one), or the SDK's last verified network observation differs from it. The two
/// are not the same: a version pinned with `SdkBuilder::with_version` never moves, while verified
/// answers still advance the observation, and the network then applies its fee at its own version
/// whatever the SDK builds at. The pin is never overridden; the spend is refused instead. With
/// `expected_plan` the refusal is [`PlatformWalletError::ShieldedPlanChanged`] with no fresh
/// selection: repricing the notes already selected is not what a new plan at that version would
/// select. Without one, a build error naming both versions. A network version this SDK has no
/// tables for is [`PlatformWalletError::NetworkProtocolVersionUnsupported`] either way: it cannot
/// be priced.
fn ensure_version_unchanged(
    sdk: &Arc<dash_sdk::Sdk>,
    platform_version: &PlatformVersion,
    expected_plan: Option<&[u8; 32]>,
) -> WalletResult<()> {
    let captured = platform_version.protocol_version;
    if network_applies_version(sdk, captured) {
        return Ok(());
    }
    let current = sdk.version();
    let network = sdk.protocol_version_info().verified_version;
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
    tx_len: usize,
) -> bool {
    network_applies_version(sdk, context.operation_version)
        && !matches!(context.network_version, Some(n) if n != context.operation_version)
        && context
            .fee_kind
            .compute(note_count.max(SPEND_MIN_ACTIONS), sdk.version())
            .and_then(|flat| with_archive(flat, tx_len, sdk.version()))
            .is_ok_and(|fee| fee == context.planned_fee)
}

fn ensure_plan_version_matches_network(
    sdk: &Arc<dash_sdk::Sdk>,
    captured: &PlatformVersion,
) -> WalletResult<()> {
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

fn ensure_built_fee(
    built_fee: Credits,
    selected_fee: Credits,
    applied_fee: Credits,
    expected_plan: Option<&[u8; 32]>,
) -> WalletResult<()> {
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

fn spend_amount(net: Credits, total: Credits, fee: Credits, pv: &PlatformVersion) -> SpendAmount {
    if pv.dpp.methods.archive_fee.is_some() && total.checked_sub(fee) == Some(net) {
        SpendAmount::Gross(total)
    } else {
        SpendAmount::Net(net)
    }
}

fn with_archive(
    flat: Credits,
    tx_len: usize,
    pv: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    flat.checked_add(archive_fee(
        ArchiveBytes {
            tx_bytes: tx_len as u64,
            declared_witness_bytes: 0,
        },
        pv,
    )?)
    .ok_or(ProtocolError::Overflow("shielded fee"))
}

/// What a built shielded spend must still match when it is dispatched: the protocol version
/// it captured, and the fee it was selected, confirmed and built at. Checked once the
/// transition is built and again by [`save_spend_then_broadcast`] after every awaited write
/// that follows, because the SDK's version can advance at any `.await` (a verified query of
/// another task) while the build and the writes were made at the captured one.
struct DispatchCheck<'a> {
    tx_len: usize,
    sdk: &'a Arc<dash_sdk::Sdk>,
    platform_version: &'a PlatformVersion,
    fee_kind: ShieldedFeeKind,
    note_count: usize,
    selected_fee: Credits,
    built_fee: Credits,
    expected_plan: Option<&'a [u8; 32]>,
}

impl SpendContext {
    fn capture(
        sdk: &dash_sdk::Sdk,
        fee_kind: ShieldedFeeKind,
        planned_fee: Credits,
        platform_version: &PlatformVersion,
    ) -> Self {
        Self {
            operation_version: platform_version.protocol_version,
            network_version: sdk.protocol_version_info().verified_version,
            fee_kind,
            planned_fee,
        }
    }
}

impl DispatchCheck<'_> {
    fn spend_context(&self) -> SpendContext {
        SpendContext::capture(
            self.sdk,
            self.fee_kind,
            self.selected_fee,
            self.platform_version,
        )
    }

    /// The SDK's version is the captured one, and the fee the network applies at it is the
    /// selected and built one up to dispatch. The schedule can still change before execution.
    fn ensure_holds(&self) -> WalletResult<()> {
        ensure_version_unchanged(self.sdk, self.platform_version, self.expected_plan)?;
        let applied_fee = self
            .fee_kind
            .compute(self.note_count.max(SPEND_MIN_ACTIONS), self.sdk.version())
            .and_then(|flat| with_archive(flat, self.tx_len, self.sdk.version()))
            .map_err(PlatformWalletError::shielded_build)?;
        ensure_built_fee(
            self.built_fee,
            self.selected_fee,
            applied_fee,
            self.expected_plan,
        )
    }
}

/// Plan a `kind` spend of `amount` from `account`'s notes: the notes the spend would select
/// now and their fee ([`note_selection::plan_spend`]). Withdrawal estimates assume P2PKH.
/// Use [`plan_withdrawal`] to confirm a plan for another destination script.
pub async fn plan_spend<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    wallet_id: WalletId,
    account: u32,
    kind: ShieldedSpendKind,
    amount: ShieldedSpendAmount,
) -> WalletResult<ShieldedSpendPlan> {
    let PlanningNotes {
        unspent,
        held,
        version,
    } = planning_notes(sdk, store, SubwalletId::new(wallet_id, account)).await?;
    note_selection::plan_spend(&unspent, kind, amount, version)
        .map_err(|e| with_held_credits(e, held))
}

/// Plan the same Core output that [`withdraw_with_plan`] will price.
pub async fn plan_withdrawal<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    to_address: &dashcore::Address,
    amount: ShieldedSpendAmount,
    core_fee_per_byte: u32,
) -> WalletResult<ShieldedSpendPlan> {
    let PlanningNotes {
        unspent,
        held,
        version,
    } = planning_notes(sdk, store, id).await?;
    let script = CoreScript::from_bytes(to_address.script_pubkey().to_bytes());
    note_selection::plan_withdrawal(&unspent, &script, amount, core_fee_per_byte, version)
        .map_err(|e| with_held_credits(e, held))
}

/// How long a fee preview waits to learn the network's protocol version.
const NETWORK_VERSION_WAIT: Duration = Duration::from_secs(5);

/// Learn the network's protocol version, whose fees a preview quotes, unless a proved answer has
/// shown it already. Until one has, `sdk` prices at the version it starts from, which can be older
/// and cheaper.
///
/// One proved read ([`dash_sdk::Sdk::refresh_protocol_version`]), given up after
/// [`NETWORK_VERSION_WAIT`]. A failure is logged and leaves the SDK's version, so a preview still
/// answers while no node can be reached; nothing can be sent then either, and a spend checks the
/// version again itself. The next preview asks again, so the right fee shows as soon as a node
/// answers.
///
/// A pinned SDK builds and prices at its pin whatever the network runs, so it asks nothing.
pub(crate) async fn learn_network_version(sdk: &dash_sdk::Sdk) {
    if sdk.protocol_version_info().verified_version.is_some() {
        return;
    }
    // Boxed: the read is rare, and inlined it would grow every preview's future.
    let learned = Box::pin(sdk.refresh_protocol_version());
    if tokio::time::timeout(NETWORK_VERSION_WAIT, learned)
        .await
        .is_err()
    {
        warn!(
            version = sdk.protocol_version_number(),
            "the network's protocol version was not learned in time; shielded fees are quoted at \
             the SDK's own"
        );
    }
}

/// What a spend is planned from, read under one store guard.
struct PlanningNotes {
    /// The notes the spend can select.
    unspent: Vec<ShieldedNote>,
    /// The credits of the account's other unspent notes, which pending spends reserve.
    held: u64,
    /// The version to price at, the network's ([`learn_network_version`]).
    version: &'static PlatformVersion,
}

async fn planning_notes<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
) -> WalletResult<PlanningNotes> {
    learn_network_version(sdk).await;
    let version = sdk.version();
    ensure_plan_version_matches_network(sdk, version)?;
    let (unspent, held) = {
        let store = store.read().await;
        let unspent = store
            .get_unspent_notes(id)
            .map_err(PlatformWalletError::shielded_store)?;
        // Read for the text of a refusal only: a sum that does not read holds back no plan.
        (unspent, store.reserved_balance(id).unwrap_or(0))
    };
    ensure_plan_version_matches_network(sdk, version)?;
    Ok(PlanningNotes {
        unspent,
        held,
        version,
    })
}

fn payment_address_to_orchard(addr: &PaymentAddress) -> WalletResult<OrchardAddress> {
    let raw = addr.to_raw_address_bytes();
    OrchardAddress::from_raw_bytes(&raw).map_err(|_| {
        PlatformWalletError::ShieldedBuildError(
            "Failed to convert PaymentAddress to OrchardAddress".to_string(),
        )
    })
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

    #[test]
    fn no_recipient_resolves_to_the_default_address_as_shield_in() {
        let keys = keyset(0x42).viewing_keys();

        let resolved = resolve_shield_recipient(&keys, None).unwrap();

        assert_eq!(
            resolved.address.to_raw_bytes(),
            keys.default_address.to_raw_address_bytes()
        );
        assert_eq!(resolved.counterparty, None);
        assert_eq!(resolved.kind, ShieldedActivityKind::Shield);
        assert_eq!(resolved.direction, ShieldedDirection::In);
    }

    #[test]
    fn external_recipient_resolves_as_sent_out_with_raw_counterparty() {
        let keys = keyset(0x42).viewing_keys();
        let external = keyset(0x24).viewing_keys().default_address;

        let resolved = resolve_shield_recipient(&keys, Some(&external))
            .expect("a third-party recipient must resolve");

        assert_eq!(
            resolved.address.to_raw_bytes(),
            external.to_raw_address_bytes()
        );
        assert_eq!(
            resolved.counterparty,
            Some(external.to_raw_address_bytes().to_vec())
        );
        assert_eq!(resolved.kind, ShieldedActivityKind::Sent);
        assert_eq!(resolved.direction, ShieldedDirection::Out);
    }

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

    #[test]
    fn own_diversified_address_as_recipient_is_rejected() {
        let ks = keyset(0x42);
        let diversified = ks.address_at(7);
        let keys = ks.viewing_keys();
        assert_ne!(
            diversified.to_raw_address_bytes(),
            keys.default_address.to_raw_address_bytes()
        );

        resolve_shield_recipient(&keys, Some(&diversified))
            .expect_err("an own diversified address must be rejected");
    }
}

#[cfg(test)]
mod redrive_tests;
#[cfg(test)]
pub(super) use redrive_tests::expect_epoch_refresh;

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
    use grovedb_commitment_tree::Proof;

    fn addr(b: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([b; 20])
    }

    #[test]
    fn should_price_full_and_stored_pq_witnesses_in_the_signed_shield() {
        let pv = PlatformVersion::latest();
        let address = PlatformAddress::P2pqkh([1; 32]);
        let base = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, pv).unwrap();
        let quote = shield_fee_reserve_for_inputs([address], pv).unwrap();
        for key_type in [KeyType::ML_DSA_65, KeyType::SLH_DSA_SHA2_128S] {
            let full = AddressWitness::unsigned_placeholder(&address, Some(key_type)).unwrap();
            let AddressWitness::P2pqkh { ref signature, .. } = full else {
                unreachable!()
            };
            let stored = AddressWitness::P2pqkhStoredKey {
                key_type,
                signature: signature.clone(),
            };
            let price = |witness| {
                let transition: StateTransition = ShieldTransitionV0 {
                    inputs: BTreeMap::from([(address, (1, 1_000_000_000))]),
                    actions: vec![note_selection::largest_action(); SHIELD_NUM_ACTIONS],
                    amount: 100_000_000,
                    anchor: [0; 32],
                    proof: vec![0; Proof::expected_proof_size(SHIELD_NUM_ACTIONS)],
                    binding_signature: [0; 64],
                    fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                    user_fee_increase: 0,
                    input_witnesses: vec![witness],
                }
                .into();
                let fee = signed_shield_fee(&transition, pv).unwrap();
                let bytes = transition.serialize_to_bytes().unwrap().len() as u64;
                assert_eq!(
                    fee,
                    base + bytes * pv.fee_version.archive.transaction_credit_per_byte
                );
                assert!(quote >= base + fee);
                fee
            };
            assert!(price(full) > price(stored));
        }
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
mod identity_create_key_admission_tests;

#[cfg(test)]
mod record_activity_status_tests;

#[cfg(test)]
mod select_recorded_spends_tests;

#[cfg(test)]
mod spend_plan_tests;

#[cfg(test)]
mod token_shielded_transfer_tests;

#[cfg(test)]
mod token_purchase_from_pool_tests;
