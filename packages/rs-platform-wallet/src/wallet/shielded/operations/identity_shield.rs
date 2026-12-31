//! The shielded side of a shield from an identity
//! ([`crate::PlatformWallet::shielded_shield_from_identity`]): what is checked before it is
//! signed, its bundle, and its activity row. Sending it and settling its outcome belong to the
//! wallet's pending operations.

use dpp::shielded::SerializedAction;

use super::*;
use crate::wallet::shielded::activity_recorder::visible_output_cmxs;
use crate::wallet::shielded::{compute_activity_id, NetworkShieldedCoordinator};

/// Refuse a shield from `identity_id` while a retry guard an older build saved for one is not
/// settled. This build saves no such guard: its shields are pending operations of the wallet.
pub(in crate::wallet) async fn refuse_over_an_older_builds_identity_shield<S: ShieldedStore>(
    store: &RwLock<S>,
    wallet_id: WalletId,
    identity_id: &Identifier,
) -> WalletResult<()> {
    let identity_id = identity_id.to_buffer();
    let unresolved = has_unresolved_identity_shield(&*store.read().await, wallet_id, identity_id)
        .map_err(|e| {
        PlatformWalletError::ShieldedStoreError(format!(
            "could not inspect unresolved identity debits: {e}"
        ))
        .before_dispatch()
    })?;
    if unresolved {
        return Err(PlatformWalletError::ShieldedIdentityDebitPending { identity_id });
    }
    Ok(())
}

/// Platform's proved balance of `identity_id`, refused when it does not cover `amount` and the
/// least fee a shield from an identity is charged, or when the network takes no such shield yet.
pub(in crate::wallet) async fn identity_credits_covering_shield(
    sdk: &dash_sdk::Sdk,
    identity_id: Identifier,
    amount: Credits,
) -> WalletResult<Credits> {
    sdk.ensure_protocol_requirement(shield_from_identity_requirement())
        .await?;
    let fee = compute_shielded_identity_balance_write_fee(SPEND_MIN_ACTIONS, sdk.version())
        .map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!("compute identity shield fee: {e}"))
        })?;
    let available = IdentityBalance::fetch(sdk, identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(identity_id))?;
    ensure_identity_credits(identity_id, amount.saturating_add(fee), available)?;
    Ok(available)
}

/// Refuse a signed shield of `amount` whose fee `available` does not cover. Only the signed
/// transition fixes the lengths of its key, nonce and proof, and with them the archive fee.
pub(in crate::wallet) fn ensure_credits_cover_signed_shield(
    identity_id: Identifier,
    amount: Credits,
    available: Credits,
    signed_len: usize,
    version: &PlatformVersion,
) -> WalletResult<()> {
    let fee = compute_shielded_identity_balance_write_fee(SPEND_MIN_ACTIONS, version)
        .and_then(|flat| with_archive(flat, signed_len, version))
        .map_err(map_shield_from_identity_build_error)?;
    ensure_identity_credits(identity_id, amount.saturating_add(fee), available)
}

fn ensure_identity_credits(
    identity_id: Identifier,
    required: Credits,
    available: Credits,
) -> WalletResult<()> {
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required,
            available,
        }
        .before_dispatch());
    }
    Ok(())
}

/// What a shield from an identity pays into the pool, and for which of the wallet's accounts.
#[derive(Clone)]
pub(in crate::wallet) struct IdentityShieldOutput {
    id: SubwalletId,
    keys: AccountViewingKeys,
    recipient: ShieldRecipient,
    amount: Credits,
    memo: [u8; 36],
}

impl IdentityShieldOutput {
    /// `amount` of the identity `identity_id`, paid to `recipient`, or to the default address of
    /// the account `id` with none. `keys` are that account's.
    pub(in crate::wallet) fn new(
        id: SubwalletId,
        keys: AccountViewingKeys,
        recipient: Option<&PaymentAddress>,
        identity_id: Identifier,
        amount: Credits,
        memo: [u8; 36],
    ) -> WalletResult<Self> {
        let mut recipient = resolve_shield_recipient(&keys, recipient)
            .map_err(PlatformWalletError::before_dispatch)?;
        if recipient.kind == ShieldedActivityKind::Shield {
            recipient.kind = ShieldedActivityKind::ShieldFromIdentity {
                identity_id: identity_id.to_buffer(),
            };
        }
        Ok(Self {
            id,
            keys,
            recipient,
            amount,
            memo,
        })
    }

    /// Prove the bundle and have `signer` sign its transition over `nonce`.
    pub(in crate::wallet) async fn build<Sig: Signer<IdentityPublicKey>, P: OrchardProver>(
        &self,
        identity: &Identity,
        nonce: IdentityNonce,
        signer: &Sig,
        prover: &P,
        version: &PlatformVersion,
    ) -> WalletResult<StateTransition> {
        info!(
            account = self.id.account_index,
            credits = self.amount,
            identity = %identity.id(),
            external = self.recipient.counterparty.is_some(),
            "ShieldFromIdentity: building proof"
        );
        build_shield_from_identity_transition(
            identity,
            &self.recipient.address,
            self.amount,
            nonce,
            signer,
            None,
            0, // user_fee_increase
            prover,
            self.memo,
            Some(self.keys.outgoing_viewing_key.clone()),
            version,
        )
        .await
        .map_err(map_shield_from_identity_build_error)
    }

    /// Save the Pending activity row of `signed` in memory ([`stage_pending_activity`]).
    pub(in crate::wallet) async fn stage_row<S: ShieldedStore>(
        &self,
        store: &Arc<RwLock<S>>,
        signed: &StateTransition,
    ) -> WalletResult<StagedShieldRow> {
        let entry = stage_pending_activity(
            store,
            self.id,
            &self.keys,
            LiveEntryParams {
                kind: self.recipient.kind.clone(),
                direction: self.recipient.direction,
                amount: self.amount,
                fee: None,
                counterparty: self.recipient.counterparty.clone(),
                memo: non_zero_memo(&self.memo),
                actions: shielded_actions(signed),
                spent_notes: &[],
            },
        )
        .await?;
        if entry.is_none() {
            return Err(PlatformWalletError::ShieldedBuildError(
                "ShieldFromIdentity produced no wallet-visible activity entry".to_string(),
            ));
        }
        Ok(StagedShieldRow { id: self.id, entry })
    }
}

/// The Pending activity row of a shield from an identity that is not sent yet, in memory only.
#[derive(Clone)]
pub(in crate::wallet) struct StagedShieldRow {
    id: SubwalletId,
    entry: Option<ShieldedActivityEntry>,
}

impl StagedShieldRow {
    /// Hand the Pending row to the host. Called once the shield's record outlives a stop, so the
    /// host never holds the row of a shield nothing settles.
    pub(in crate::wallet) fn hand_to_host(&self, persister: &WalletPersister) {
        queue_pending_row(Some(persister), self.id, &self.entry);
    }

    /// The shield was never sent, and its record is withdrawn: the row reads failed.
    pub(in crate::wallet) async fn fail<S: ShieldedStore>(
        &self,
        store: &Arc<RwLock<S>>,
        persister: &WalletPersister,
    ) {
        record_activity_status(
            store,
            Some(persister),
            self.id.wallet_id,
            self.id,
            &self.entry,
            ShieldedActivityStatus::Failed,
            None,
        )
        .await;
    }
}

/// Give the activity row of the recorded shield that carries `actions` the status `status`, in
/// each of `accounts` that holds it. The accounts are the wallet's bound ones: the record names
/// neither the account nor the row, and the row's id is that of the outputs the account sees.
///
/// False when a row could not be settled now: its account's rows are not restored yet, so a
/// missing one tells nothing, or the host did not take the change. A row an account no longer has
/// once its rows are restored was cleared, and does not come back.
pub(in crate::wallet) async fn settle_identity_shield_row(
    coordinator: &NetworkShieldedCoordinator,
    persister: &WalletPersister,
    wallet_id: WalletId,
    accounts: &BTreeMap<u32, AccountViewingKeys>,
    actions: &[SerializedAction],
    status: ShieldedActivityStatus,
) -> bool {
    let mut settled = true;
    for (account, keys) in accounts {
        let visible = visible_output_cmxs(actions, keys);
        if visible.is_empty() {
            continue;
        }
        let id = SubwalletId::new(wallet_id, *account);
        settled &= coordinator.watches(id).await
            && record_activity_status_by_id(
                coordinator.store(),
                Some(persister),
                wallet_id,
                id,
                &compute_activity_id(&visible),
                status,
            )
            .await
                != ActivityWrite::NotRecorded;
    }
    settled
}

#[cfg(test)]
mod tests;
