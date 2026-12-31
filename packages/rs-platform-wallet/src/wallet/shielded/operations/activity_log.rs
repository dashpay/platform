use super::*;

/// Hand a changeset to the host's persister. False when the persister refused it.
pub(in crate::wallet::shielded) fn queue_shielded_changeset(
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    cs: ShieldedChangeSet,
) -> bool {
    if cs.is_empty() {
        return true;
    }
    let Some(persister) = persister else {
        return true;
    };
    let full = PlatformWalletChangeSet {
        shielded: Some(cs),
        ..Default::default()
    };
    if let Err(e) = persister.store_or_owe(full) {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            error = %e,
            "Failed to queue shielded changeset"
        );
        return false;
    }
    true
}

/// Hand a changed row to the host's persister. False when it refused it, also when it is stored
/// later ([`WalletPersister::store_or_owe`]).
pub(super) fn store_activity_row(
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: ShieldedActivityEntry,
) -> bool {
    let Some(persister) = persister else {
        return true;
    };
    let entry_id = entry.id;
    let full = PlatformWalletChangeSet {
        shielded: Some(changeset_for_entry(id, entry)),
        ..Default::default()
    };
    if let Err(e) = persister.store_or_owe(full) {
        warn!(
            wallet_id = %hex::encode(wallet_id),
            entry_id = %hex::encode(entry_id),
            error = %e,
            "the host does not hold a changed shielded activity row yet"
        );
        return false;
    }
    true
}

pub(in crate::wallet::shielded) async fn queue_shielded_activity<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: ShieldedActivityEntry,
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

pub(in crate::wallet::shielded) fn shielded_actions(
    st: &StateTransition,
) -> &[dpp::shielded::SerializedAction] {
    use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
    use dpp::state_transition::shield_transition::ShieldTransition;
    use dpp::state_transition::shielded_transfer_transition::accessors::ShieldedTransferTransitionAccessorsV0;
    use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
    use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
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

/// Build a spend's Pending row and save it in memory only, first, so the scan deriver already
/// sees its cmxs and never derives a second row for the same outputs. The host gets the row
/// from [`queue_pending_row`] only once the spend's record is durable: a note spend through
/// [`arm_spend_record`], a shield of public credits through its pending operation. A stop before
/// that leaves no Pending row on the host, and the in-memory one is failed by the sync pass when
/// nothing holds its notes.
pub(super) async fn stage_pending_activity<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    keys: &AccountViewingKeys,
    params: LiveEntryParams<'_>,
) -> WalletResult<Option<ShieldedActivityEntry>> {
    let kind = params.kind.clone();
    let Some(entry) = build_pending_entry(keys, params) else {
        warn!(
            ?kind,
            "live activity entry skipped: no wallet-visible output cmx recovered from the bundle"
        );
        return Ok(None);
    };
    info!(
        ?kind,
        entry_id = %hex::encode(entry.id),
        cmxs = entry.note_cmxs.len(),
        "live activity entry recorded (pending)"
    );
    // Without the row in memory the scan would derive a second row for the same outputs: the
    // spend is refused before anything is armed or sent, and every op reports it not sent.
    store
        .write()
        .await
        .save_activity(id, &entry)
        .map_err(|e| unsaved_pending_row(&e))?;
    Ok(Some(entry))
}

/// The refusal of a spend whose activity row was not saved: before dispatch, so not sent.
pub(super) fn unsaved_pending_row(error: &dyn std::fmt::Display) -> PlatformWalletError {
    PlatformWalletError::ShieldedStoreError(format!(
        "the spend's activity row could not be saved, so it is not broadcast: {error}"
    ))
    .before_dispatch()
}

/// Queue a row [`stage_pending_activity`] built to the host's persister.
pub(super) fn queue_pending_row(
    persister: Option<&WalletPersister>,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
) {
    let (Some(persister), Some(entry)) = (persister, pending_entry) else {
        return;
    };
    let full = PlatformWalletChangeSet {
        shielded: Some(changeset_for_entry(id, entry.clone())),
        ..Default::default()
    };
    if let Err(e) = persister.store_or_owe(full) {
        warn!(
            entry_id = %hex::encode(entry.id),
            error = %e,
            "the host refused a spend's pending row; its saved record still resolves the spend"
        );
    }
}

/// V0 binds the gross debit. Only a proved result identifies the fee
/// schedule to apply to the exact bytes that were sent.
#[derive(Clone, Copy)]
pub(in crate::wallet::shielded) struct ExecutionAmounts {
    amount: Credits,
    fee: Credits,
}

impl ExecutionAmounts {
    pub(super) fn from_result(
        st: &StateTransition,
        tx_len: usize,
        metadata: &ResponseMetadata,
    ) -> Option<Self> {
        let (kind, gross) = match st {
            StateTransition::IdentityTopUpFromShieldedPool(t) => {
                (ShieldedFeeKind::IdentityTopUp, t.top_up_amount())
            }
            StateTransition::Unshield(t) => (ShieldedFeeKind::Unshield, t.unshielding_amount()),
            StateTransition::ShieldedWithdrawal(t) => {
                (ShieldedFeeKind::Withdrawal, t.unshielding_amount())
            }
            _ => return None,
        };
        let pv = PlatformVersion::get(metadata.protocol_version).ok()?;
        let flat = kind.compute(shielded_actions(st).len(), pv).ok()?;
        let fee = with_archive(flat, tx_len, pv).ok()?;
        Some(Self {
            amount: gross.checked_sub(fee)?,
            fee,
        })
    }
}

/// Where a status write left a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivityWrite {
    /// The store and the host hold it, or there was nothing to write.
    Recorded,
    /// The row was already proved failed, and was left so.
    ProvedFailed,
    /// The store's row was not read, or the host refused it: after a restart the host can hand the
    /// row back with the status it had before.
    NotRecorded,
}

pub(super) async fn record_activity_status<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: &Option<ShieldedActivityEntry>,
    status: ShieldedActivityStatus,
    block_height: Option<u64>,
) -> ActivityWrite {
    write_activity_status(
        store,
        persister,
        wallet_id,
        id,
        entry,
        status,
        block_height,
        false,
        None,
    )
    .await
}

/// Give the row `entry_id` the `fee` its transition is proved to have paid, and leave its status as
/// it is: the scan confirms a shield's row, and may have done so already. The host is asked to have
/// it on disk, as only the receipt tells the fee and no scan finds it. A row that has that fee
/// already is left alone.
pub(in crate::wallet) async fn record_charged_fee<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    id: SubwalletId,
    entry_id: &[u8; 32],
    fee: Credits,
) {
    let mut saved = store.write().await;
    let mut next = match saved.get_activity_by_entry_id(id, entry_id) {
        Ok(Some(stored)) => stored,
        // The account's rows were cleared meanwhile: they must not come back.
        Ok(None) => return,
        Err(e) => {
            warn!(
                entry_id = %hex::encode(entry_id),
                error = %e,
                "a proved fee was not recorded: its activity row could not be read"
            );
            return;
        }
    };
    if next.fee == Some(fee) {
        return;
    }
    next.fee = Some(fee);
    if let Err(e) = saved.save_activity(id, &next) {
        warn!(
            entry_id = %hex::encode(next.id),
            error = %e,
            "a proved fee was not saved in memory; the host still gets it"
        );
    }
    // No writer gets in before the host has the row, so a scan that confirms it next hands the
    // host its Confirmed row after this one. A pass that copied the row earlier and delivers the
    // copy later corrects it from the store (`queue_pass_changeset`).
    let _saved = saved.downgrade();
    store_activity_row(persister, id.wallet_id, id, next);
}

pub(super) async fn confirm_unless_proved_failed<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: &Option<ShieldedActivityEntry>,
    execution: Option<ExecutionAmounts>,
) -> ActivityWrite {
    write_activity_status(
        store,
        persister,
        wallet_id,
        id,
        entry,
        ShieldedActivityStatus::Confirmed,
        None,
        true,
        execution,
    )
    .await
}

/// Give a saved row what its operation came to, as the operation itself, the close of its record or
/// a give-up tells it; a scan saves what it sees itself. The row only moves forward
/// ([`ShieldedActivityStatus::may_become`]): a status it is already past leaves it as it is, which
/// counts as recorded.
#[allow(clippy::too_many_arguments)]
pub(super) async fn write_activity_status<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry: &Option<ShieldedActivityEntry>,
    status: ShieldedActivityStatus,
    block_height: Option<u64>,
    keep_failed: bool,
    execution: Option<ExecutionAmounts>,
) -> ActivityWrite {
    let Some(entry) = entry else {
        return ActivityWrite::Recorded;
    };
    let (next, _saved) = {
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
                return ActivityWrite::NotRecorded;
            }
        };
        let base = stored.as_ref().unwrap_or(entry);
        // A scan knows the inclusion height but can carry the quoted fee.
        // Merge a proved correction into that row without losing scan data.
        let correction = execution.filter(|actual| base.fee != Some(actual.fee));
        let seen_on_chain =
            base.status == ShieldedActivityStatus::Confirmed && base.block_height.is_some();
        if !base.status.may_become(status) || (seen_on_chain && correction.is_none()) {
            return ActivityWrite::Recorded;
        }
        if keep_failed && base.status == ShieldedActivityStatus::Failed {
            return ActivityWrite::ProvedFailed;
        }
        let mut next = with_status(base, status, block_height);
        if let Some(actual) = correction {
            next.amount = actual.amount;
            next.fee = Some(actual.fee);
        }
        if let Err(e) = store.save_activity(id, &next) {
            warn!(
                entry_id = %hex::encode(next.id),
                error = %e,
                "live activity status flip: in-memory save_activity failed; persister still queued"
            );
        }
        // Held until the host has the row, as in `record_charged_fee`: a scan that confirms the
        // row next hands its own to the host after this one.
        (next, store.downgrade())
    };
    // A Confirmed row lets its caller drop the spend's saved record, so a refused one must not
    // count: a stop would leave the host with a Pending row nothing else can resolve.
    if store_activity_row(persister, wallet_id, id, next) {
        ActivityWrite::Recorded
    } else {
        ActivityWrite::NotRecorded
    }
}

/// [`record_activity_status`] of the row `entry_id`, which there is nothing to write for when the
/// account has no such row.
pub(in crate::wallet::shielded) async fn record_activity_status_by_id<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    entry_id: &[u8; 32],
    status: ShieldedActivityStatus,
) -> ActivityWrite {
    let entry = match store.read().await.get_activity_by_entry_id(id, entry_id) {
        Ok(entry) => entry,
        Err(e) => {
            warn!(
                entry_id = %hex::encode(entry_id),
                error = %e,
                "activity status flip by id: lookup failed; skipping"
            );
            return ActivityWrite::NotRecorded;
        }
    };
    record_activity_status(store, persister, wallet_id, id, &entry, status, None).await
}
