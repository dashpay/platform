//! Shield-in operations: transparent Platform addresses -> shielded pool (Type 15)
//! and Platform identity balance -> shielded pool (Type 21).

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::broadcast::{
    shield_from_identity_requirement, BroadcastStateTransition,
};
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{IdentityBalance, IdentityNonceFetcher};
use dash_sdk::Sdk;
use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, OrchardAddress, PlatformAddress,
};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::{
    IDENTITY_NONCE_VALUE_FILTER, IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES,
    MAX_MISSING_IDENTITY_REVISIONS, MISSING_IDENTITY_REVISIONS_FILTER,
};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{AddressNonce, Identifier, IdentityNonce};
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::shielded::builder::{
    build_shield_from_identity_transition, build_shield_transition, OrchardProver,
};
use dpp::shielded::{compute_minimum_shielded_fee, compute_shielded_identity_balance_write_fee};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb_commitment_tree::PaymentAddress;
use key_wallet::Network;
use tokio::sync::RwLock;
use tracing::{info, trace, warn};

use super::super::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
};
use super::super::activity_recorder::{non_zero_memo, LiveEntryParams};
use super::super::keys::AccountViewingKeys;
use super::super::store::{PendingRedrive, ShieldedStore, SubwalletId};
use super::redrive::definite_broadcast_failure;
use super::{
    default_orchard_address, extract_consensus_error, payment_address_to_orchard,
    record_activity_status, record_pending_activity, shielded_actions, ActivityRef,
};
use crate::broadcast_outcome::{
    broadcast_tracking_delivery, broadcast_was_refused, carries_consensus_rejection,
    BroadcastDelivery,
};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

const SHIELD_NUM_ACTIONS: usize = 2;
const SHIELD_FEE_RESERVE_MULTIPLIER: u64 = 2;

/// Versioned balance the shield planner keeps unclaimed on input 0 for metering headroom.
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

fn map_shield_input_fetch_error(e: &dash_sdk::Error) -> PlatformWalletError {
    match extract_consensus_error(e) {
        Some(ConsensusError::StateError(StateError::AddressNotEnoughFundsError(s))) => {
            PlatformWalletError::PlatformShieldCapacityExceeded {
                available: s.balance(),
                required: s.required_balance(),
            }
        }
        _ => PlatformWalletError::ShieldedBuildError(format!("fetch input nonces: {e}")),
    }
}

fn format_addresses_with_info(
    map: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    network: Network,
) -> String {
    map.iter()
        .map(|(a, (n, c))| format!("{}=(nonce {n}, {c} credits)", a.to_bech32m_string(network)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn reserve_shield_fee_on_input_0(
    mut inputs: BTreeMap<PlatformAddress, Credits>,
    fee: Credits,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let Some((_, claim)) = inputs.iter_mut().next() else {
        return Err(PlatformWalletError::ShieldedBuildError(
            "shield has no inputs to carry the shielded fee".to_string(),
        ));
    };
    *claim = claim.checked_add(fee).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(
            "input 0 claim + shielded fee overflows u64".to_string(),
        )
    })?;
    Ok(inputs)
}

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
        Some(addr) => {
            if keys.incoming_viewing_key.diversifier_index(addr).is_some() {
                return Err(PlatformWalletError::ShieldedBuildError(
                    "recipient belongs to this shielded account; use the self-shield \
                     entry point (no recipient) instead"
                        .to_string(),
                ));
            }
            Ok(ShieldRecipient {
                address: payment_address_to_orchard(addr)?,
                counterparty: Some(addr.to_raw_address_bytes().to_vec()),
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

#[allow(clippy::too_many_arguments)]
pub async fn shield<S: ShieldedStore, Sig: Signer<PlatformAddress>, P: OrchardProver>(
    sdk: &Arc<Sdk>,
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
        sdk, store, persister, wallet_id, keys, account, None, inputs, amount, [0u8; 36], signer,
        prover,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn shield_to<S: ShieldedStore, Sig: Signer<PlatformAddress>, P: OrchardProver>(
    sdk: &Arc<Sdk>,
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
        address: dest,
        counterparty,
        kind,
        direction,
    } = resolve_shield_recipient(keys, recipient)?;
    let target = ActivityRef::new(
        store,
        persister,
        wallet_id,
        SubwalletId::new(wallet_id, account),
    );
    let fee = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, sdk.version())
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    let fetched = fetch_inputs_with_nonce(sdk, &reserve_shield_fee_on_input_0(inputs, fee)?)
        .await
        .map_err(|e| map_shield_input_fetch_error(&e))?;

    let mut with_nonce = BTreeMap::new();
    for (addr, (nonce, credits)) in fetched {
        let next = nonce.checked_add(1).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!(
                "input address nonce exhausted on platform: {addr:?}"
            ))
        })?;
        with_nonce.insert(addr, (next, credits));
    }
    let strategy: AddressFundsFeeStrategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
    info!(
        account,
        credits = amount,
        external = counterparty.is_some(),
        "Shield: building proof"
    );

    let claimed = with_nonce.clone();
    let st = build_shield_transition(
        &dest,
        amount,
        with_nonce,
        strategy,
        signer,
        0,
        prover,
        memo,
        Some(keys.outgoing_viewing_key.clone()),
        sdk.version(),
    )
    .await
    .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    trace!("Shield credits: built, broadcasting...");

    let params = LiveEntryParams {
        kind,
        direction,
        amount,
        fee: Some(fee),
        counterparty,
        memo: non_zero_memo(&memo),
        actions: shielded_actions(&st),
        spent_notes: &[],
    };
    let entry = record_pending_activity(target, keys, params).await;
    let net = sdk.network;
    let describe = |e: &dash_sdk::Error| {
        match extract_consensus_error(e) {
        Some(ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(r))) => format!(
            "addresses not enough funds: required {} credits; claimed inputs [{}]; platform sees [{}]",
            r.required_balance(),
            format_addresses_with_info(&claimed, net),
            format_addresses_with_info(r.addresses_with_info(), net),
        ),
        _ => e.to_string(),
    }
    };
    broadcast_shield(sdk, target, &entry, &st, describe).await?;
    info!(account, credits = amount, "Shield admitted; awaiting scan");
    Ok(())
}

async fn broadcast_shield<S: ShieldedStore, D: Fn(&dash_sdk::Error) -> String>(
    sdk: &Arc<Sdk>,
    target: ActivityRef<'_, S>,
    entry: &Option<ShieldedActivityEntry>,
    st: &StateTransition,
    describe: D,
) -> Result<(), PlatformWalletError> {
    let delivery = broadcast_tracking_delivery(sdk, st, None).await;
    let empty = BTreeMap::new();
    settle_shield(
        target,
        entry,
        st.inputs().unwrap_or(&empty),
        delivery,
        describe,
        || st.wait_for_affected_state::<StateTransitionProofResult>(sdk, None),
    )
    .await
}

async fn settle_shield<S: ShieldedStore, D, W, Fut>(
    target: ActivityRef<'_, S>,
    entry: &Option<ShieldedActivityEntry>,
    signed_inputs: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    delivery: BroadcastDelivery,
    describe: D,
    wait: W,
) -> Result<(), PlatformWalletError>
where
    D: Fn(&dash_sdk::Error) -> String,
    W: FnOnce() -> Fut,
    Fut: Future<Output = Result<StateTransitionProofResult, dash_sdk::Error>>,
{
    let answer = match delivery {
        BroadcastDelivery::Admitted => None,
        BroadcastDelivery::NeverDelivered(e) => {
            record_activity_status(target, entry, ShieldedActivityStatus::Failed, None).await;
            return Err(definite_broadcast_failure(&e));
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            warn!(account = target.id.account_index, error = %e, "Shield may have been delivered; waiting");
            Some(describe(&e))
        }
    };
    let unproved = match wait().await {
        Ok(snap) => match shield_inputs_read_spent(signed_inputs, &snap) {
            Ok(()) => return Ok(()),
            Err(r) => {
                warn!(account = target.id.account_index, reason = %r, "Shield result does not read inputs spent");
                r
            }
        },
        Err(e) => {
            warn!(account = target.id.account_index, error = %e, rejected = carries_consensus_rejection(&e), "Shield unconfirmed");
            describe(&e)
        }
    };
    let reason = match answer {
        Some(a) => format!("{unproved}; its broadcast answered: {a}"),
        None => unproved,
    };
    Err(PlatformWalletError::ShieldedSpendUnconfirmed {
        operation: "shield",
        reason,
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
    for (addr, (signed, _)) in signed_inputs {
        match proved.get(addr) {
            Some(Some((p, _))) if p >= signed => {}
            Some(Some((p, _))) => return Err(format!("its result proves an input address at nonce {p}, below the nonce {signed} it signed")),
            Some(None) | None => return Err("its result proves no state for an input address".to_string()),
        }
    }
    Ok(())
}

// -------------------------------------------------------------------------
// ShieldFromIdentity (Type 21)
// -------------------------------------------------------------------------

fn has_unresolved_identity_shield<S: ShieldedStore>(
    store: &S,
    wallet_id: WalletId,
    identity_id: [u8; 32],
) -> Result<bool, S::Error> {
    for (_, r) in store.pending_redrives_for_wallet(wallet_id)? {
        if r.identity_user_abandoned && r.nullifiers.is_empty() {
            continue;
        }
        match StateTransition::deserialize_from_bytes_trusted(&r.st_bytes) {
            Ok(StateTransition::ShieldFromIdentity(t))
                if t.identity_id().to_buffer() == identity_id =>
            {
                return Ok(true)
            }
            Ok(StateTransition::ShieldFromIdentity(_)) => {}
            Ok(_) | Err(_) if r.nullifiers.is_empty() => return Ok(true),
            _ => {}
        }
    }
    Ok(false)
}

async fn arm_identity_shield_redrive<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    entry: &Option<ShieldedActivityEntry>,
    st: &StateTransition,
) -> Result<[u8; 32], PlatformWalletError> {
    let entry = entry.as_ref().ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(
            "ShieldFromIdentity produced no wallet-visible activity entry".to_string(),
        )
    })?;
    let StateTransition::ShieldFromIdentity(t) = st else {
        return Err(PlatformWalletError::ShieldedBuildError(
            "expected a ShieldFromIdentity transition".to_string(),
        ));
    };
    let st_bytes = st.serialize_to_bytes().map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!(
            "serialize ShieldFromIdentity retry guard: {e}"
        ))
    })?;
    let rec = PendingRedrive {
        activity_id: entry.id,
        anchor: t.anchor(),
        nullifiers: vec![],
        st_bytes,
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    store
        .write()
        .await
        .arm_redrive(id, rec)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    Ok(entry.id)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn shield_from_identity_to<
    S: ShieldedStore,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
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
        address: dest,
        counterparty,
        kind,
        direction,
    } = resolve_shield_recipient(keys, recipient)?;
    let (id, iid) = (SubwalletId::new(wallet_id, account), identity.id());
    let target = ActivityRef::new(store, persister, wallet_id, id);

    if has_unresolved_identity_shield(&*store.read().await, wallet_id, iid.to_buffer()).map_err(
        |e| {
            PlatformWalletError::ShieldedStoreError(format!(
                "could not inspect unresolved identity debits: {e}"
            ))
        },
    )? {
        return Err(PlatformWalletError::ShieldedIdentityDebitPending {
            identity_id: iid.to_buffer(),
        });
    }
    sdk.ensure_protocol_requirement(shield_from_identity_requirement())
        .await?;

    let kind = match kind {
        ShieldedActivityKind::Shield => ShieldedActivityKind::ShieldFromIdentity {
            identity_id: iid.to_buffer(),
        },
        other => other,
    };
    let fee = compute_shielded_identity_balance_write_fee(2, sdk.version()).map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("compute identity shield fee: {e}"))
    })?;
    let required = amount.saturating_add(fee);
    let available = IdentityBalance::fetch(sdk, iid)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(iid))?;
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id: iid,
            required,
            available,
        }
        .before_dispatch());
    }
    let nonce = sdk.get_identity_nonce(iid, true, None).await.map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("fetch identity nonce: {e}"))
    })?;

    info!(account, credits = amount, identity = %iid, external = counterparty.is_some(), "ShieldFromIdentity: building");
    let st = build_shield_from_identity_transition(
        identity,
        &dest,
        amount,
        nonce,
        signer,
        None,
        0,
        prover,
        memo,
        Some(keys.outgoing_viewing_key.clone()),
        sdk.version(),
    )
    .await
    .map_err(map_shield_from_identity_build_error)?;

    let params = LiveEntryParams {
        kind,
        direction,
        amount,
        fee: None,
        counterparty,
        memo: non_zero_memo(&memo),
        actions: shielded_actions(&st),
        spent_notes: &[],
    };
    let entry = record_pending_activity(target, keys, params).await;
    let aid = arm_identity_shield_redrive(store, id, &entry, &st).await?;

    match st.broadcast(sdk, None).await {
        Ok(()) => {}
        Err(e) if broadcast_was_refused(&e) => {
            return Err(settle_identity_shield_failure(sdk, store, id, aid, iid, nonce, e).await)
        }
        Err(e) => {
            warn!(account, error = %e, "ShieldFromIdentity broadcast returned no verdict; waiting")
        }
    }

    let waited = st
        .wait_for_affected_state_with_metadata::<StateTransitionProofResult>(sdk, None)
        .await;
    let outcome: Result<(Credits, ResponseMetadata), String> = match waited {
        Ok((StateTransitionProofResult::VerifiedPartialIdentity(p), meta)) if p.id == iid => p
            .balance
            .ok_or_else(|| "the identity proof did not include the updated balance".to_string())
            .map(|b| (b, meta)),
        Ok((StateTransitionProofResult::VerifiedPartialIdentity(p), _)) => Err(format!(
            "the proof returned identity {} but {} initiated the shield",
            p.id, iid
        )),
        Ok(other) => Err(format!(
            "an identity balance proof was expected, received {other:?}"
        )),
        Err(e) if carries_consensus_rejection(&e) => {
            return Err(settle_identity_shield_failure(sdk, store, id, aid, iid, nonce, e).await)
        }
        Err(e) => Err(e.to_string()),
    };
    let bal = outcome.map_err(|reason| {
        warn!(account, %reason, "ShieldFromIdentity confirmation failed; row stays pending");
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "shield from identity",
            reason,
        }
    })?;
    info!(account, credits = amount, identity = %iid, "ShieldFromIdentity admitted; awaiting scan");
    Ok(bal)
}

pub(crate) fn identity_nonce_proves_unused(stored: IdentityNonce, used: IdentityNonce) -> bool {
    let tip = stored & IDENTITY_NONCE_VALUE_FILTER;
    if used > tip {
        return true;
    }
    if used == tip || tip - used > MAX_MISSING_IDENTITY_REVISIONS {
        return false;
    }
    let pos = tip - used;
    (stored & MISSING_IDENTITY_REVISIONS_FILTER)
        & (1u64 << (pos - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES))
        != 0
}

pub(super) fn reconcile_identity_shield_nonce<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    activity_id: [u8; 32],
    stored_nonce: Option<IdentityNonce>,
    nonce: IdentityNonce,
) -> Result<bool, S::Error> {
    if stored_nonce
        .map(|s| identity_nonce_proves_unused(s, nonce))
        .unwrap_or(true)
    {
        return Ok(false);
    }
    if let Some(mut r) = store
        .pending_redrives(id)?
        .into_iter()
        .find(|r| r.activity_id == activity_id)
    {
        if !r.identity_nonce_finalized && !r.identity_user_abandoned {
            r.identity_nonce_finalized = true;
            store.arm_redrive(id, r)?;
        }
    }
    Ok(true)
}

async fn settle_identity_shield_failure<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: [u8; 32],
    identity_id: Identifier,
    nonce: IdentityNonce,
    verdict: dash_sdk::Error,
) -> PlatformWalletError {
    let reason = match IdentityNonceFetcher::fetch(sdk, identity_id).await {
        Ok(fetched) => match reconcile_identity_shield_nonce(
            &mut *store.write().await,
            id,
            activity_id,
            fetched.map(|f| f.0),
            nonce,
        ) {
            Ok(true) => "the nonce can no longer execute; awaiting output confirmation".to_string(),
            Ok(false) => {
                "the nonce is unused now, but the signed debit may still execute later".to_string()
            }
            Err(e) => format!("could not persist nonce reconciliation: {e}"),
        },
        Err(e) => format!("the identity nonce could not be verified: {e}"),
    };
    PlatformWalletError::ShieldedSpendUnconfirmed {
        operation: "shield from identity",
        reason: format!("{verdict}; {reason}; the original payment remains pending"),
    }
}

pub(in crate::wallet::shielded) fn map_shield_from_identity_build_error(
    error: ProtocolError,
) -> PlatformWalletError {
    preserve_signer_key_unavailable_or(dash_sdk::Error::Protocol(error), |e| match e {
        dash_sdk::Error::Protocol(p) => PlatformWalletError::ShieldedBuildError(p.to_string()),
        other => PlatformWalletError::ShieldedBuildError(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::Code;
    use dash_sdk::SdkBuilder;
    use dpp::address_funds::AddressWitness;
    use dpp::consensus::state::address_funds::{
        AddressInvalidNonceError, AddressNotEnoughFundsError,
    };
    use dpp::identity::identity_nonce::validate_identity_nonce_update;
    use dpp::identity::v0::IdentityV0;
    use dpp::platform_value::BinaryData;
    use dpp::state_transition::proof_result::StateTransitionProofResult as Proof;
    use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
    use dpp::version::feature_initial_protocol_versions::SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION;
    use dpp::version::{PlatformVersion as Pv, LATEST_PLATFORM_VERSION};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
    use crate::broadcast_outcome::BroadcastDelivery as Del;
    use crate::error::{PaymentDelivery, PlatformWalletError as E, SIGNER_KEY_UNAVAILABLE_PREFIX};
    use crate::wallet::shielded::activity::{
        ShieldedActivityKind as ActKind, ShieldedActivityStatus as St, ShieldedDirection as Dir,
    };
    use crate::wallet::shielded::operations::redrive::redrive_pending_identity_shields;
    use crate::wallet::shielded::operations::test_helpers::{
        bcast_err, dummy_action, grpc_err, identity_shield_transition, mock_epoch_latest,
        pending_spend_entry, redrives, row_status, sdk_at,
    };
    use crate::wallet::shielded::store::InMemoryShieldedStore;
    use crate::wallet::shielded::test_kit::{redrive, test_keys, UnreachableProver};

    const IN_ADDR: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
    const IN_NONCE: AddressNonce = 1;

    #[derive(Debug)]
    struct UnreachableIdSigner;

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for UnreachableIdSigner {
        async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            unreachable!("not signed")
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            unreachable!("not signed")
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            false
        }
    }

    fn shield_st() -> StateTransition {
        let a = dummy_action([1; 32]);
        ShieldTransitionV0 {
            inputs: BTreeMap::from([(IN_ADDR, (IN_NONCE, 2_000_000))]),
            actions: vec![a.clone(), a],
            amount: 1_000_000,
            anchor: [0x6E; 32],
            proof: vec![8; 64],
            binding_signature: [9; 64],
            fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            user_fee_increase: 0,
            input_witnesses: vec![],
        }
        .into()
    }
    fn shield_inputs() -> BTreeMap<PlatformAddress, (AddressNonce, Credits)> {
        shield_st().inputs().unwrap().clone()
    }
    fn snap(nonce: Option<AddressNonce>) -> Proof {
        Proof::VerifiedAddressInfos(BTreeMap::from([(IN_ADDR, nonce.map(|n| (n, 1_000_000)))]))
    }
    fn unavail() -> dash_sdk::Error {
        grpc_err(Code::Unavailable)
    }
    fn timeout() -> dash_sdk::Error {
        dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(80), "waiting".to_string())
    }
    fn nonce_err(on_wait: bool) -> dash_sdk::Error {
        let v = ConsensusError::StateError(StateError::AddressInvalidNonceError(
            AddressInvalidNonceError::new(IN_ADDR, 1, 2),
        ));
        if on_wait {
            bcast_err(Some(v))
        } else {
            dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(v)))
        }
    }
    async fn rec_shield(
        id: SubwalletId,
        aid: [u8; 32],
    ) -> (
        Arc<RwLock<InMemoryShieldedStore>>,
        Option<ShieldedActivityEntry>,
    ) {
        let (s, e) = (
            Arc::new(RwLock::new(InMemoryShieldedStore::new())),
            pending_spend_entry(aid),
        );
        s.write().await.save_activity(id, &e).unwrap();
        (s, Some(e))
    }
    async fn run_id_shield(
        mut sdk: Sdk,
        bal: Option<u64>,
        amt: u64,
    ) -> Result<(Credits, ResponseMetadata), E> {
        let iid = Identifier::from([0x71; 32]);
        if let Some(b) = bal {
            sdk.mock()
                .expect_fetch::<IdentityBalance, Identifier>(iid, Some(b))
                .await
                .unwrap();
        }
        let (wid, keys, store) = (
            [0x72; 32],
            test_keys(0x42, 0).viewing_keys(),
            Arc::new(RwLock::new(InMemoryShieldedStore::new())),
        );
        let id = SubwalletId::new(wid, 0);
        let ident = Identity::V0(IdentityV0 {
            id: iid,
            public_keys: Default::default(),
            balance: u64::MAX / 2,
            revision: 0,
        });
        let r = shield_from_identity_to(
            &Arc::new(sdk),
            &store,
            None,
            wid,
            &keys,
            0,
            None,
            &ident,
            amt,
            [0u8; 36],
            &UnreachableIdSigner,
            &UnreachableProver,
        )
        .await;
        assert!(
            redrives(&store, id).await.is_empty()
                && store.read().await.get_activity_ids(id).unwrap().is_empty()
        );
        r
    }

    #[test]
    fn identity_nonce_error_mapping_recipient_and_fee_rules() {
        let bit = |p: u64| 1u64 << (p - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES);
        for (stored, used, exp) in [
            (0, 1, true),
            (5, 6, true),
            (5, 5, false),
            (10, 8, false),
            (10 | bit(2), 8, true),
            (10 | bit(3), 8, false),
            (100, 100 - MAX_MISSING_IDENTITY_REVISIONS - 1, false),
            (
                100 | bit(MAX_MISSING_IDENTITY_REVISIONS),
                100 - MAX_MISSING_IDENTITY_REVISIONS,
                true,
            ),
        ] {
            assert_eq!(identity_nonce_proves_unused(stored, used), exp);
        }

        let p = map_shield_from_identity_build_error(ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}missing"
        )));
        assert!(
            matches!(&p, E::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(s))) if s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX))
        );
        let plain = map_shield_from_identity_build_error(ProtocolError::Generic(
            "amount must be > 0".to_string(),
        ));
        assert!(
            matches!(&plain, E::ShieldedBuildError(s) if s == "Generic Error: amount must be > 0")
        );
        assert!(matches!(
            map_shield_from_identity_build_error(ProtocolError::Generic(format!(
                "x: {SIGNER_KEY_UNAVAILABLE_PREFIX}mid"
            ))),
            E::ShieldedBuildError(_)
        ));

        let ks = test_keys(0x42, 0);
        let keys = ks.viewing_keys();
        let (sr, d_raw) = (
            resolve_shield_recipient(&keys, None).unwrap(),
            keys.default_address.to_raw_address_bytes(),
        );
        assert_eq!(
            (
                sr.address.to_raw_bytes(),
                sr.counterparty,
                sr.kind,
                sr.direction
            ),
            (d_raw, None, ActKind::Shield, Dir::In)
        );
        let ext = test_keys(0x24, 0).viewing_keys().default_address;
        let (er, e_raw) = (
            resolve_shield_recipient(&keys, Some(&ext)).unwrap(),
            ext.to_raw_address_bytes(),
        );
        assert_eq!(
            (
                er.address.to_raw_bytes(),
                er.counterparty,
                er.kind,
                er.direction
            ),
            (e_raw, Some(e_raw.to_vec()), ActKind::Sent, Dir::Out)
        );
        assert!(resolve_shield_recipient(&keys, Some(&keys.default_address))
            .unwrap_err()
            .to_string()
            .contains("belongs to this shielded account"));
        let div = ks.address_at(7);
        assert!(
            div.to_raw_address_bytes() != d_raw
                && resolve_shield_recipient(&keys, Some(&div)).is_err()
        );

        let mapped = map_shield_input_fetch_error(&dash_sdk::Error::from(
            AddressNotEnoughFundsError::new(IN_ADDR, 3_623_849_220, 3_623_849_221),
        ));
        assert!(matches!(
            &mapped,
            E::PlatformShieldCapacityExceeded {
                available: 3_623_849_220,
                required: 3_623_849_221
            }
        ));
        assert_eq!(
            mapped.to_string(),
            "Platform shield capacity exceeded: available 3623849220, required 3623849221"
        );

        let (addr, fee) = (|b: u8| PlatformAddress::P2pkh([b; 20]), 123_097_600u64);
        let out = reserve_shield_fee_on_input_0(
            BTreeMap::from([(addr(2), 5_000_000), (addr(1), 1_000_000)]),
            fee,
        )
        .unwrap();
        assert_eq!(
            (
                out.get(&addr(1)),
                out.get(&addr(2)),
                out.values().sum::<u64>()
            ),
            (Some(&(1_000_000 + fee)), Some(&5_000_000), 6_000_000 + fee)
        );
        let (sf, rsv) = (
            compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, LATEST_PLATFORM_VERSION).unwrap(),
            shield_fee_reserve_credits(LATEST_PLATFORM_VERSION).unwrap(),
        );
        assert!(
            sf + 1
                >= LATEST_PLATFORM_VERSION
                    .dpp
                    .state_transitions
                    .address_funds
                    .min_input_amount
                && rsv >= sf
                && rsv <= sf.saturating_mul(4)
        );
        assert!(matches!(
            reserve_shield_fee_on_input_0(BTreeMap::new(), 1),
            Err(E::ShieldedBuildError(_))
        ));
        assert!(matches!(
            reserve_shield_fee_on_input_0(BTreeMap::from([(addr(1), u64::MAX)]), 1),
            Err(E::ShieldedBuildError(_))
        ));
    }

    #[tokio::test]
    async fn identity_shield_preflight_guards_and_settlement_matrix() {
        let (fee, amt, iid) = (
            compute_shielded_identity_balance_write_fee(2, Pv::latest()).unwrap(),
            1_000_000,
            Identifier::from([0x71; 32]),
        );
        let err = run_id_shield(sdk_at(Pv::latest()), Some(amt + fee - 1), amt)
            .await
            .unwrap_err();
        assert!(
            err.payment_delivery() == PaymentDelivery::NotSent
                && matches!(err.dispatched_source(), E::InsufficientIdentityCredits { required, available, .. } if *required == amt + fee && *available == amt + fee - 1)
        );
        assert!(
            matches!(run_id_shield(sdk_at(Pv::latest()), Some(amt + fee), amt).await, Err(E::ShieldedBuildError(ref m)) if m.contains("fetch identity nonce"))
        );

        let mut s_none = sdk_at(Pv::latest());
        s_none
            .mock()
            .expect_fetch::<IdentityBalance, Identifier>(iid, None)
            .await
            .unwrap();
        assert!(
            matches!(run_id_shield(s_none, None, amt).await, Err(E::IdentityBalanceUnavailable(f)) if f == iid)
        );
        assert!(
            matches!(run_id_shield(sdk_at(Pv::latest()), None, amt).await, Err(E::Sdk(ref e)) if e.to_string().contains("mock expectation not found"))
        );

        let below = Pv::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1).unwrap();
        assert!(
            matches!(run_id_shield(sdk_at(below), None, amt).await, Err(E::Sdk(dash_sdk::Error::ProtocolVersionNotActive { required, pinned: true, .. })) if required == SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION)
        );

        let mut unpin = SdkBuilder::new_mock()
            .with_initial_version(below)
            .build()
            .unwrap();
        mock_epoch_latest(&mut unpin).await;
        assert!(
            matches!(run_id_shield(unpin, Some(amt + fee), amt).await, Err(E::ShieldedBuildError(ref m)) if m.contains("fetch identity nonce"))
        );

        let (id_b, wid) = ([0x75; 32], [0x76; 32]);
        let mut mem = InMemoryShieldedStore::new();
        mem.arm_redrive(
            SubwalletId::new(wid, 0),
            redrive(
                [0x77; 32],
                [1; 32],
                vec![],
                identity_shield_transition(id_b, 3)
                    .serialize_to_bytes()
                    .unwrap(),
            ),
        )
        .unwrap();
        let ident = Identity::V0(IdentityV0 {
            id: Identifier::from(id_b),
            public_keys: Default::default(),
            balance: u64::MAX / 2,
            revision: 0,
        });
        let r = shield_from_identity_to(
            &Arc::new(sdk_at(below)),
            &Arc::new(RwLock::new(mem)),
            None,
            wid,
            &test_keys(0x44, 0).viewing_keys(),
            0,
            None,
            &ident,
            amt,
            [0u8; 36],
            &UnreachableIdSigner,
            &UnreachableProver,
        )
        .await;
        assert!(matches!(r, Err(E::ShieldedIdentityDebitPending { identity_id: f }) if f == id_b));

        // Guard lifecycle & fail-closed checks.
        let (w, iid_b, aid) = ([4; 32], [5; 32], [6; 32]);
        let (id, signed) = (
            SubwalletId::new(w, 3),
            identity_shield_transition(iid_b, 7)
                .serialize_to_bytes()
                .unwrap(),
        );
        let empty = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        assert!(
            matches!(
                arm_identity_shield_redrive(
                    &empty,
                    id,
                    &None,
                    &identity_shield_transition(iid_b, 1)
                )
                .await,
                Err(E::ShieldedBuildError(_))
            ) && redrives(&empty, id).await.is_empty()
        );

        let mut st = InMemoryShieldedStore::new();
        st.arm_redrive(id, redrive(aid, [1; 32], vec![], signed.clone()))
            .unwrap();
        assert!(
            has_unresolved_identity_shield(&st, w, iid_b).unwrap()
                && !has_unresolved_identity_shield(&st, w, [9; 32]).unwrap()
        );
        let mut corrupt = InMemoryShieldedStore::new();
        corrupt
            .arm_redrive(
                SubwalletId::new([7; 32], 0),
                redrive([8; 32], [1; 32], vec![], vec![0xDE, 0xAD]),
            )
            .unwrap();
        assert!(has_unresolved_identity_shield(&corrupt, [7; 32], [9; 32]).unwrap());

        assert!(
            !reconcile_identity_shield_nonce(&mut st, id, aid, Some(6), 7).unwrap()
                && validate_identity_nonce_update(6, 7, iid_b.into()).is_valid()
        );
        assert!(
            has_unresolved_identity_shield(&st, w, iid_b).unwrap()
                && !st.pending_redrives(id).unwrap()[0].identity_nonce_finalized
        );
        assert!(
            validate_identity_nonce_update(7, 8, iid_b.into()).is_valid()
                && reconcile_identity_shield_nonce(&mut st, id, aid, Some(7), 7).unwrap()
        );
        assert!(
            has_unresolved_identity_shield(&st, w, iid_b).unwrap()
                && st.pending_redrives(id).unwrap()[0].identity_nonce_finalized
        );

        let (st, mock) = (Arc::new(RwLock::new(st)), Arc::new(Sdk::new_mock()));
        redrive_pending_identity_shields(&mock, &st, w, &CancellationToken::new()).await;
        assert_eq!(redrives(&st, id).await[0].attempts, 0);
        st.write().await.clear_redrive(id, &aid).unwrap();
        reconcile_identity_shield_nonce(&mut *st.write().await, id, aid, Some(7), 7).unwrap();
        assert!(!has_unresolved_identity_shield(&*st.read().await, w, iid_b).unwrap());

        let arch = PendingRedrive {
            identity_user_abandoned: true,
            ..redrive(aid, [1; 32], vec![], signed)
        };
        st.write().await.arm_redrive(id, arch.clone()).unwrap();
        assert!(!has_unresolved_identity_shield(&*st.read().await, w, iid_b).unwrap());
        redrive_pending_identity_shields(&mock, &st, w, &CancellationToken::new()).await;
        assert_eq!(redrives(&st, id).await, vec![arch.clone()]);
        let mut active = arch;
        (active.activity_id, active.identity_user_abandoned) = ([7; 32], false);
        st.write()
            .await
            .arm_redrive(SubwalletId::new(w, 4), active)
            .unwrap();
        assert!(has_unresolved_identity_shield(&*st.read().await, w, iid_b).unwrap());
    }

    #[tokio::test]
    async fn shield_settlement_outcomes_matrix() {
        let (wid, aid) = ([0x76; 32], [0x7F; 32]);
        let id = SubwalletId::new(wid, 0);
        let run = |ins: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
                   del: Del,
                   out: Result<Proof, dash_sdk::Error>| async move {
            let (s, e) = rec_shield(id, aid).await;
            let r = settle_shield(
                ActivityRef::new(&s, None, wid, id),
                &e,
                &ins,
                del,
                |e: &dash_sdk::Error| e.to_string(),
                || std::future::ready(out),
            )
            .await;
            (r, row_status(&s, id, &aid).await)
        };

        for (del, err) in [
            (Del::MaybeDelivered(unavail()), timeout()),
            (Del::MaybeDelivered(nonce_err(false)), timeout()),
            (Del::Admitted, nonce_err(true)),
            (Del::Admitted, timeout()),
        ] {
            let ans = match &del {
                Del::MaybeDelivered(e) => Some(e.to_string()),
                _ => None,
            };
            let (r, st) = run(shield_inputs(), del, Err(err)).await;
            let Err(E::ShieldedSpendUnconfirmed {
                operation: "shield",
                reason,
            }) = r
            else {
                panic!("{r:?}")
            };
            assert!(ans.as_ref().is_none_or(|a| reason.contains(a)) && st == St::Pending);
        }

        let ((s, e), waited) = (rec_shield(id, aid).await, Cell::new(false));
        let no_a = dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses);
        let r = settle_shield(
            ActivityRef::new(&s, None, wid, id),
            &e,
            &shield_inputs(),
            Del::NeverDelivered(no_a),
            |e: &dash_sdk::Error| e.to_string(),
            || {
                waited.set(true);
                std::future::ready(Err(timeout()))
            },
        )
        .await;
        assert!(
            matches!(r, Err(E::ShieldedBroadcastFailed(_)))
                && !waited.get()
                && row_status(&s, id, &aid).await == St::Failed
        );

        for (del, n) in [
            (Del::Admitted, IN_NONCE),
            (Del::Admitted, IN_NONCE + 1),
            (Del::MaybeDelivered(unavail()), IN_NONCE),
            (Del::MaybeDelivered(nonce_err(false)), IN_NONCE),
        ] {
            let (r, st) = run(shield_inputs(), del, Ok(snap(Some(n)))).await;
            assert!(r.is_ok() && st == St::Pending);
        }

        let other = Proof::VerifiedAddressInfos(BTreeMap::from([(
            PlatformAddress::P2pkh([8; 20]),
            Some((IN_NONCE, 1_000_000)),
        )]));
        for (ins, sn) in [
            (
                shield_inputs(),
                Proof::VerifiedTokenBalanceAbsence(Identifier::from([1; 32])),
            ),
            (shield_inputs(), other),
            (shield_inputs(), snap(None)),
            (shield_inputs(), snap(Some(IN_NONCE - 1))),
            (BTreeMap::new(), snap(Some(IN_NONCE))),
        ] {
            let (r, st) = run(ins, Del::Admitted, Ok(sn)).await;
            assert!(
                matches!(
                    r,
                    Err(E::ShieldedSpendUnconfirmed {
                        operation: "shield",
                        ..
                    })
                ) && st == St::Pending
            );
        }

        let (tr, (refusing, _port)) = (shield_st(), sdk_refusing_connections());
        for (sdk, want_unc) in [(refusing, true), (sdk_without_addresses(), false)] {
            let (s, e) = rec_shield(id, aid).await;
            let r = broadcast_shield(
                &Arc::new(sdk),
                ActivityRef::new(&s, None, wid, id),
                &e,
                &tr,
                |e: &dash_sdk::Error| e.to_string(),
            )
            .await;
            if want_unc {
                assert!(
                    matches!(
                        r,
                        Err(E::ShieldedSpendUnconfirmed {
                            operation: "shield",
                            ..
                        })
                    ) && row_status(&s, id, &aid).await == St::Pending
                );
            } else {
                assert!(
                    matches!(r, Err(E::ShieldedBroadcastFailed(_)))
                        && row_status(&s, id, &aid).await == St::Failed
                );
            }
        }
    }
}
