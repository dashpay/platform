//! Shielded transaction operations (shield-in, spend-out, redrive, reservation), multi-account.
//!
//! Spends never cross account boundaries — note selection reads only the given
//! account's unspent notes. Operations live as free functions taking explicit
//! `(sdk, store, persister, wallet_id, keys, account, …)` inputs and delegate
//! internally to [`reservation::SpendCtx`] and `spend_out::execute_note_spend`.

mod redrive;
mod reservation;
mod shield_in;
mod spend_out;

use std::sync::Arc;

use dpp::address_funds::OrchardAddress;
use dpp::consensus::ConsensusError;
use dpp::shielded::SerializedAction;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::accessors::IdentityTopUpFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::shielded_transfer_transition::accessors::ShieldedTransferTransitionAccessorsV0;
use dpp::state_transition::shielded_withdrawal_transition::accessors::ShieldedWithdrawalTransitionAccessorsV0;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::unshield_transition::accessors::UnshieldTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;
use grovedb_commitment_tree::{Note, NoteValue, PaymentAddress, RandomSeed, Rho};
use tokio::sync::RwLock;
use tracing::{info, warn};

use super::activity::{ShieldedActivityEntry, ShieldedActivityStatus};
use super::activity_recorder::{
    build_pending_entry, changeset_for_entry, with_status, LiveEntryParams,
};
use super::keys::AccountViewingKeys;
use super::store::{ShieldedStore, SubwalletId};
use crate::changeset::{PlatformWalletChangeSet, ShieldedChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

pub use reservation::plan_spend;
pub use shield_in::{shield, shield_fee_reserve_credits, shield_to};
pub use spend_out::{
    identity_create_from_shielded_pool, identity_top_up_from_pool,
    identity_top_up_from_pool_with_plan, token_pool_spend_preview, token_pool_spend_preview_for,
    token_purchase_from_pool, token_shielded_purchase_availability, token_shielded_transfer,
    token_unshield, transfer, transfer_with_plan, unshield, unshield_with_plan, withdraw,
    withdraw_with_plan, ShieldedTokenPurchaseAvailability, ShieldedTokenPurchaseOutcome,
    ShieldedTokenSpendOutcome, ShieldedTokenSpendPreview,
};

pub(in crate::wallet) use shield_in::shield_from_identity_to;
pub(in crate::wallet) use spend_out::{
    identity_top_up_from_pool_with_metadata, private_document_create_from_pool_with_metadata,
    PrivateDocumentPurpose,
};

#[cfg(test)]
pub(crate) use redrive::arm_redrive_before_broadcast;
pub(crate) use redrive::discharge_read_back_private_payments;
pub(crate) use shield_in::identity_nonce_proves_unused;
pub(crate) use spend_out::transfer_once_claimed;

pub(super) use redrive::{
    broadcast_shielded_spend_classified, redrive_pending_identity_shields, redrive_pending_spends,
    SpendResultWait,
};
#[cfg(test)]
pub(super) use reservation::{
    mark_notes_pending, mark_notes_spent, settle_affected_state_spend, NoteReservation,
};
pub(super) use shield_in::map_shield_from_identity_build_error;
pub(super) use spend_out::{
    ensure_token_has_shielded_pool, fetch_shielded_pool_token_contract,
    fetch_token_pool_anchor_set, fetch_token_pool_anchor_set_at,
};
#[cfg(test)]
pub(super) use spend_out::{record_pending_private_document_create, record_pending_token_purchase};

/// Borrowed `(store, persister, wallet_id, id)` target for activity & settlement writes.
struct ActivityRef<'a, S: ShieldedStore> {
    store: &'a Arc<RwLock<S>>,
    persister: Option<&'a WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
}

impl<S: ShieldedStore> Clone for ActivityRef<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S: ShieldedStore> Copy for ActivityRef<'_, S> {}

impl<'a, S: ShieldedStore> ActivityRef<'a, S> {
    fn new(
        store: &'a Arc<RwLock<S>>,
        persister: Option<&'a WalletPersister>,
        wallet_id: WalletId,
        id: SubwalletId,
    ) -> Self {
        Self {
            store,
            persister,
            wallet_id,
            id,
        }
    }
}

/// Queue a shielded changeset on the persister if attached and non-empty.
pub(super) fn queue_shielded_changeset(
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    cs: ShieldedChangeSet,
) {
    let (false, Some(p)) = (cs.is_empty(), persister) else {
        return;
    };
    if let Err(e) = p.store(PlatformWalletChangeSet {
        shielded: Some(cs),
        ..Default::default()
    }) {
        warn!(wallet_id = %hex::encode(wallet_id), error = %e, "Failed to queue shielded changeset");
    }
}

/// Persist an activity entry to the in-memory store before queueing it to the host persister.
pub(super) async fn queue_shielded_activity<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: ShieldedActivityEntry,
) {
    if let Err(e) = store.write().await.save_activity(id, &entry) {
        warn!(entry_id = %hex::encode(entry.id), error = %e, "live activity: in-memory save failed");
    }
    queue_shielded_changeset(persister, wallet_id, changeset_for_entry(id, entry));
}

/// Extract the credit-pool serialized Orchard actions carried by a shielded `StateTransition`.
///
/// For dual-bundle token transitions (types 26, 27, 28) this returns only `fee_actions()`.
pub(super) fn shielded_actions(st: &StateTransition) -> &[SerializedAction] {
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

async fn record_pending_activity<S: ShieldedStore>(
    t: ActivityRef<'_, S>,
    keys: &AccountViewingKeys,
    params: LiveEntryParams<'_>,
) -> Option<ShieldedActivityEntry> {
    let kind = params.kind.clone();
    let Some(entry) = build_pending_entry(keys, params) else {
        warn!(?kind, "live activity skipped: no wallet-visible output cmx");
        return None;
    };
    info!(?kind, entry_id = %hex::encode(entry.id), cmxs = entry.note_cmxs.len(), "live activity recorded (pending)");
    queue_shielded_activity(t.store, t.persister, t.wallet_id, t.id, entry.clone()).await;
    Some(entry)
}

async fn record_activity_status<S: ShieldedStore>(
    t: ActivityRef<'_, S>,
    entry: &Option<ShieldedActivityEntry>,
    status: ShieldedActivityStatus,
    block_height: Option<u64>,
) {
    write_activity_status(t, entry, status, block_height, false).await;
}

async fn confirm_unless_proved_failed<S: ShieldedStore>(
    t: ActivityRef<'_, S>,
    entry: &Option<ShieldedActivityEntry>,
) -> bool {
    write_activity_status(t, entry, ShieldedActivityStatus::Confirmed, None, true).await
}

async fn write_activity_status<S: ShieldedStore>(
    t: ActivityRef<'_, S>,
    entry: &Option<ShieldedActivityEntry>,
    status: ShieldedActivityStatus,
    block_height: Option<u64>,
    keep_failed: bool,
) -> bool {
    let Some(entry) = entry else { return false };
    let next = {
        let mut store = t.store.write().await;
        let stored = match store.get_activity_by_entry_id(t.id, &entry.id) {
            Ok(s) => s,
            Err(e) => {
                warn!(entry_id = %hex::encode(entry.id), error = %e, "activity status lookup failed");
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
        if let Err(e) = store.save_activity(t.id, &next) {
            warn!(entry_id = %hex::encode(next.id), error = %e, "activity status save failed");
        }
        next
    };
    queue_shielded_changeset(t.persister, t.wallet_id, changeset_for_entry(t.id, next));
    false
}

/// Flip the activity row identified by `entry_id`, preserving scan-confirmed rows with a height.
pub(super) async fn record_activity_status_by_id<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry_id: &[u8; 32],
    status: ShieldedActivityStatus,
) {
    let Ok(entry) = store.read().await.get_activity_by_entry_id(id, entry_id) else {
        warn!(entry_id = %hex::encode(entry_id), "activity status lookup failed");
        return;
    };
    let t = ActivityRef::new(store, persister, wallet_id, id);
    record_activity_status(t, &entry, status, None).await;
}

pub(super) fn default_orchard_address(
    keys: &AccountViewingKeys,
) -> Result<OrchardAddress, PlatformWalletError> {
    payment_address_to_orchard(&keys.default_address)
}

fn payment_address_to_orchard(
    addr: &PaymentAddress,
) -> Result<OrchardAddress, PlatformWalletError> {
    OrchardAddress::from_raw_bytes(&addr.to_raw_address_bytes()).map_err(|_| {
        PlatformWalletError::ShieldedBuildError(
            "Failed to convert PaymentAddress to OrchardAddress".to_string(),
        )
    })
}

fn extract_consensus_error(e: &dash_sdk::Error) -> Option<&ConsensusError> {
    match e {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(c)) => Some(c.as_ref()),
        dash_sdk::Error::StateTransitionBroadcastError(s) => s.cause.as_ref(),
        _ => None,
    }
}

/// Deserialize an Orchard `Note` from 115 bytes (`recipient(43) || value(8 LE) || rho(32) || rseed(32)`).
pub(super) fn deserialize_note(data: &[u8]) -> Option<Note> {
    if data.len() != 115 {
        return None;
    }
    let rec =
        PaymentAddress::from_raw_address_bytes(&data[0..43].try_into().ok()?).into_option()?;
    let val = NoteValue::from_raw(u64::from_le_bytes(data[43..51].try_into().ok()?));
    let rho = Rho::from_bytes(&data[51..83].try_into().ok()?).into_option()?;
    let rseed = RandomSeed::from_bytes(data[83..115].try_into().ok()?, &rho).into_option()?;
    Note::from_parts(rec, val, rho, rseed).into_option()
}

#[cfg(test)]
mod test_helpers {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::{Code, Status};
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::platform::types::epoch::EpochQuery;
    use dash_sdk::platform::LimitQuery;
    use dash_sdk::query_types::ExtendedEpochInfos;
    use dash_sdk::{Sdk, SdkBuilder};
    use dashcore::Network;
    use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
    use dpp::block::extended_epoch_info::ExtendedEpochInfo;
    use dpp::consensus::ConsensusError;
    use dpp::platform_value::BinaryData;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
    use dpp::state_transition::StateTransition;
    use dpp::version::{PlatformVersion, LATEST_VERSION};
    use tempfile::TempDir;
    use tokio::sync::RwLock;

    use super::redrive::SpendFailure;
    use super::reservation::{reserve_notes_covering_at_most, NoteReservation};
    use crate::error::PlatformWalletError;
    use crate::wallet::shielded::activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    };
    use crate::wallet::shielded::note_selection::ShieldedFeeKind;
    use crate::wallet::shielded::store::{
        InMemoryShieldedStore, PendingRedrive, ShieldedNote, ShieldedStore, SubwalletId,
    };
    use crate::wallet::shielded::test_kit::{activity, note, open_file_store};

    pub(super) fn td() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    pub(super) fn unc(operation: &'static str) -> SpendFailure {
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation,
            reason: "t".to_string(),
        }
        .into()
    }

    pub(super) fn nd_fail() -> SpendFailure {
        SpendFailure {
            error: PlatformWalletError::ShieldedBroadcastFailed("refused".to_string()),
            never_delivered: true,
        }
    }

    pub(super) fn dummy_action(nullifier: [u8; 32]) -> SerializedAction {
        SerializedAction {
            nullifier,
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        }
    }

    pub(super) fn identity_shield_transition(id: [u8; 32], nonce: u64) -> StateTransition {
        ShieldFromIdentityTransitionV0 {
            identity_id: id.into(),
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

    pub(super) fn pending_spend_entry(id: [u8; 32]) -> ShieldedActivityEntry {
        let mut e = activity(
            id,
            ShieldedDirection::Out,
            ShieldedActivityKind::ShieldedSpend,
            0,
            ShieldedActivityStatus::Pending,
        );
        (e.fee, e.created_at_ms) = (Some(0), 1);
        e
    }

    pub(super) fn refuse_record_saves(dir: &Path) {
        let sql = "CREATE TRIGGER reject_redrive_insert BEFORE INSERT ON \
                   shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected'); END;";
        rusqlite::Connection::open(dir.join("tree.sqlite"))
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }

    pub(super) fn sdk_at(pv: &'static PlatformVersion) -> Sdk {
        SdkBuilder::new_mock().with_version(pv).build().unwrap()
    }

    pub(super) fn testnet_sdk(pv: &'static PlatformVersion) -> Sdk {
        SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(pv)
            .build()
            .unwrap()
    }

    pub(super) async fn mock_epoch_latest(sdk: &mut Sdk) {
        let ep = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
            index: 0,
            first_block_time: 0,
            first_block_height: 0,
            first_core_block_height: 0,
            fee_multiplier_permille: 0,
            protocol_version: LATEST_VERSION,
        });
        let q1 = LimitQuery {
            query: EpochQuery::genesis(),
            limit: Some(1),
            start_info: None,
        };
        let q2 = LimitQuery {
            query: EpochQuery::ascending_from(0),
            limit: Some(2),
            start_info: None,
        };
        sdk.mock()
            .expect_fetch::<ExtendedEpochInfo, _>(q1, Some(ep.clone()))
            .await
            .unwrap();
        let many = ExtendedEpochInfos::from_iter([(0, Some(ep))]);
        sdk.mock()
            .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(q2, Some(many))
            .await
            .unwrap();
    }

    pub(super) fn grpc_err(code: Code) -> dash_sdk::Error {
        let t = TransportError::Grpc(Status::new(code, "boom"));
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(t))
    }

    pub(super) fn bcast_err(cause: Option<ConsensusError>) -> dash_sdk::Error {
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: 13,
            message: "deadline".to_string(),
            cause,
        })
    }

    pub(super) fn credit_note(pos: u8, value: u64, nf_byte: u8) -> ShieldedNote {
        let mut n = note(u64::from(pos), value, pos);
        (n.cmx, n.nullifier, n.block_height) = ([pos; 32], [nf_byte; 32], 1);
        n
    }

    pub(super) async fn mem_store_with(
        id: SubwalletId,
        notes: &[ShieldedNote],
    ) -> Arc<RwLock<InMemoryShieldedStore>> {
        let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        for n in notes {
            store.write().await.save_note(id, n).unwrap();
        }
        store
    }

    pub(super) async fn reserve_base<S: ShieldedStore>(
        store: &Arc<RwLock<S>>,
        id: SubwalletId,
    ) -> (Vec<ShieldedNote>, NoteReservation<S>) {
        let pv = PlatformVersion::latest();
        let (ns, _, _, r) =
            reserve_notes_covering_at_most(store, id, 1, 2, ShieldedFeeKind::Base, usize::MAX, pv)
                .await
                .unwrap();
        (ns, r)
    }

    pub(super) async fn wait_unspent<S: ShieldedStore>(
        store: &Arc<RwLock<S>>,
        id: SubwalletId,
        want: usize,
    ) {
        for _ in 0..100 {
            if unspent_len(store, id).await == want {
                break;
            }
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(unspent_len(store, id).await, want);
    }

    pub(super) async fn unspent_len<S: ShieldedStore>(
        store: &Arc<RwLock<S>>,
        id: SubwalletId,
    ) -> usize {
        store.read().await.get_unspent_notes(id).unwrap().len()
    }

    pub(super) async fn redrives<S: ShieldedStore>(
        store: &Arc<RwLock<S>>,
        id: SubwalletId,
    ) -> Vec<PendingRedrive> {
        store.read().await.pending_redrives(id).unwrap()
    }

    pub(super) fn disk_redrives(dir: &Path, id: SubwalletId) -> Vec<PendingRedrive> {
        open_file_store(dir).pending_redrives(id).unwrap()
    }

    pub(super) async fn row_status<S: ShieldedStore>(
        store: &Arc<RwLock<S>>,
        id: SubwalletId,
        eid: &[u8; 32],
    ) -> ShieldedActivityStatus {
        store
            .read()
            .await
            .get_activity_by_entry_id(id, eid)
            .unwrap()
            .expect("row")
            .status
    }

    pub(super) async fn req_count(sdk: &mut Sdk, st: &StateTransition) -> usize {
        let req = st.broadcast_request_for_state_transition().unwrap();
        sdk.mock().request_count(&req).await
    }
}

#[cfg(test)]
mod affected_state_result_tests;

#[cfg(test)]
mod identity_create_key_admission_tests;

#[cfg(test)]
mod record_activity_status_tests {
    use super::*;
    use crate::wallet::shielded::activity::{
        ShieldedActivityKind, ShieldedActivityStatus as St, ShieldedDirection,
    };
    use crate::wallet::shielded::store::InMemoryShieldedStore;
    use crate::wallet::shielded::test_kit::activity;

    #[tokio::test]
    async fn activity_status_flips_respect_scan_confirmed_rows_and_handle_by_id() {
        let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        let id = SubwalletId::new([0xCC; 32], 0);
        let t = ActivityRef::new(&store, None, id.wallet_id, id);
        let mut row = activity(
            [0xAA; 32],
            ShieldedDirection::In,
            ShieldedActivityKind::Shield,
            1_000,
            St::Pending,
        );
        (row.fee, row.note_cmxs) = (Some(10), vec![[0x01; 32]]);
        let read = |eid: [u8; 32]| {
            let s = Arc::clone(&store);
            async move {
                let r = s.read().await.get_activity_by_entry_id(id, &eid).unwrap();
                r.map(|r| (r.status, r.block_height))
            }
        };

        let ok = with_status(&row, St::Confirmed, Some(777));
        store.write().await.save_activity(id, &ok).unwrap();
        record_activity_status(t, &Some(row.clone()), St::Failed, None).await;
        assert_eq!(read(row.id).await, Some((St::Confirmed, Some(777))));

        store.write().await.save_activity(id, &row).unwrap();
        record_activity_status(t, &Some(row.clone()), St::Confirmed, Some(900)).await;
        assert_eq!(read(row.id).await, Some((St::Confirmed, Some(900))));

        store.write().await.save_activity(id, &row).unwrap();
        record_activity_status_by_id(&store, None, id.wallet_id, id, &row.id, St::Failed).await;
        assert_eq!(read(row.id).await.map(|(s, _)| s), Some(St::Failed));

        record_activity_status_by_id(&store, None, id.wallet_id, id, &[0xDE; 32], St::Failed).await;
        assert!(read([0xDE; 32]).await.is_none());
    }
}
