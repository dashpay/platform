use super::*;
use crate::WalletResult;

pub(super) enum Payout<'a> {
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
    pub(super) fn terms(&self) -> (&'static str, ShieldedFeeKind, ShieldedActivityKind) {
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

    pub(super) fn counterparty(&self) -> Vec<u8> {
        match self {
            Self::IdentityTopUp(identity) => identity.to_vec(),
            Self::Transfer { recipient, .. } => recipient.to_raw_bytes().to_vec(),
            Self::Unshield(address) => address.to_bytes(),
            Self::Withdrawal { address, .. } => address.script_pubkey().to_bytes(),
        }
    }

    pub(super) fn memo(&self) -> [u8; 36] {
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
    ) -> WalletResult<(StateTransition, u64)> {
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
        .map_err(PlatformWalletError::shielded_build)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_payout<S: ShieldedStore, P: OrchardProver, Fut>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    id: SubwalletId,
    keys: &OrchardKeySet,
    amount: u64,
    payout: Payout<'_>,
    prover: &P,
    once_claimed: impl FnOnce() -> Fut,
) -> WalletResult<(StateTransitionProofResult, ResponseMetadata)>
where
    Fut: Future<Output = WalletResult<()>>,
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
