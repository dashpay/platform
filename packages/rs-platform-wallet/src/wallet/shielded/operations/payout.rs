use super::*;
use crate::wallet::asset_lock::orchestration::{
    refuse_deprecated_addresses, verified_network_version,
};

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
    /// The step the payout's transition is in the evidence of its write.
    pub(super) fn step(&self) -> WriteStep {
        match self {
            Self::IdentityTopUp(_) => WriteStep::IdentityTopUpFromShieldedPool,
            Self::Transfer { .. } => WriteStep::ShieldedTransfer,
            Self::Unshield(_) => WriteStep::Unshield,
            Self::Withdrawal { .. } => WriteStep::ShieldedWithdrawal,
        }
    }

    pub(super) fn terms(&self) -> (&'static str, ShieldedSpendKind, ShieldedActivityKind) {
        match self {
            Self::IdentityTopUp(identity) => (
                "identity top up from shielded pool",
                ShieldedSpendKind::IdentityTopUp,
                ShieldedActivityKind::IdentityTopUp {
                    identity_id: identity.to_buffer(),
                },
            ),
            Self::Transfer { .. } => (
                "transfer",
                ShieldedSpendKind::Transfer,
                ShieldedActivityKind::Sent,
            ),
            Self::Unshield(_) => (
                "unshield",
                ShieldedSpendKind::Unshield,
                ShieldedActivityKind::Unshield,
            ),
            Self::Withdrawal {
                core_fee_per_byte, ..
            } => (
                "withdraw",
                ShieldedSpendKind::Withdrawal {
                    core_fee_per_byte: *core_fee_per_byte,
                },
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

    fn script(&self) -> Option<CoreScript> {
        match self {
            Self::Withdrawal { address, .. } => {
                Some(CoreScript::from_bytes(address.script_pubkey().to_bytes()))
            }
            _ => None,
        }
    }

    fn shape<'s>(&self, script: Option<&'s CoreScript>) -> Option<PoolSpend<'s>> {
        match (self, script) {
            (Self::IdentityTopUp(_), _) => Some(PoolSpend::TopUp),
            (Self::Transfer { .. }, _) => Some(PoolSpend::Transfer),
            (Self::Unshield(address), _) => Some(PoolSpend::Unshield(*address)),
            (
                Self::Withdrawal {
                    core_fee_per_byte, ..
                },
                Some(script),
            ) => Some(note_selection::withdrawal_shape(script, *core_fee_per_byte)),
            (Self::Withdrawal { .. }, None) => None,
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
        gross: SpendAmount,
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
                gross,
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
                gross,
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
                gross,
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

fn check_unshield_destination(
    address: &PlatformAddress,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    // Unshield can be active even when the recipient's address type is not.
    check_unshield_output_address(address, platform_version)
        .map_err(PlatformWalletError::shielded_build)?;
    refuse_deprecated_addresses(&[address], platform_version)
}

/// A proof may raise an unpinned SDK's version. Capture the version used for
/// selection, fees and proving only after checking the destination. A saved
/// plan keeps its original version checks at reservation and anchor retrieval.
pub(super) async fn unshield_version<Fut>(
    sdk: &dash_sdk::Sdk,
    address: &PlatformAddress,
    expected_plan: Option<&[u8; 32]>,
    network_version_now: impl FnOnce() -> Fut,
) -> WalletResult<&'static PlatformVersion>
where
    Fut: Future<Output = Result<u32, dash_sdk::Error>>,
{
    let checked_network = if expected_plan.is_none() {
        // A deprecated output already fails locally. For every other output
        // get a fresh proof, even when an anchor can be reused.
        refuse_deprecated_addresses(&[address], sdk.version())
            .map_err(PlatformWalletError::before_dispatch)?;
        let network = verified_network_version(network_version_now)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        check_unshield_destination(address, network)
            .map_err(PlatformWalletError::before_dispatch)?;
        Some(network.protocol_version)
    } else {
        None
    };
    let version = sdk.version();
    if checked_network != Some(version.protocol_version) {
        check_unshield_destination(address, version)
            .map_err(PlatformWalletError::before_dispatch)?;
    }
    Ok(version)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_payout<S: ShieldedStore, P: OrchardProver, Fut>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    persister: Option<&WalletPersister>,
    id: SubwalletId,
    keys: &OrchardKeySet,
    amount: u64,
    payout: Payout<'_>,
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
    expected_plan: Option<&[u8; 32]>,
    once_claimed: impl FnOnce() -> Fut,
    tip: Option<&TipStage>,
) -> WalletResult<ProvedSpend>
where
    Fut: Future<Output = WalletResult<()>>,
{
    let wallet_id = id.wallet_id;
    let account = id.account_index;
    let views = keys.viewing_keys();
    let (operation, spend_kind, kind) = payout.terms();
    let platform_version = match &payout {
        Payout::Unshield(address) => {
            // Reject an empty payment before asking the network about its destination.
            ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
            unshield_version(sdk, address, expected_plan, || {
                sdk.network_protocol_version_now()
            })
            .await?
        }
        _ => sdk.version(),
    };
    let script = payout.script();
    let (change, notes, total_input, exact_fee, mut reservation) = async {
        let change = default_orchard_address(&views)?;
        let reserved = reserve_priced_spend(
            sdk,
            store,
            id,
            amount,
            spend_kind,
            payout.shape(script.as_ref()),
            expected_plan,
            platform_version,
        )
        .await;
        let (notes, total_input, exact_fee, reservation) = match reserved {
            Ok(reserved) => reserved,
            // The plan is checked last: a spend that would be refused without
            // one is refused for that, as it would be with the notes claimed.
            Err(refusal @ PlatformWalletError::ShieldedPlanChanged { .. }) => {
                once_claimed().await?;
                return Err(refusal);
            }
            Err(refusal) => return Err(refusal),
        };
        if let Err(refusal) = once_claimed().await {
            reservation.cancel().await;
            return Err(refusal);
        }
        Ok((change, notes, total_input, exact_fee, reservation))
    }
    .await
    // Nothing is proved, signed or saved before this point, whatever the payout.
    .map_err(PlatformWalletError::before_dispatch)?;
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
            extract_spends_and_cached_anchor(sdk, store, anchor_cache, &notes, expected_plan)
                .await?;
        ensure_version_unchanged(sdk, platform_version, expected_plan)
            .map_err(PlatformWalletError::before_dispatch)?;
        let root = anchor.to_bytes();
        let (transition, fee) = payout.build(
            spends,
            amount,
            spend_amount(amount, total_input, exact_fee, platform_version),
            &change,
            keys,
            anchor,
            prover,
            platform_version,
        )?;
        let dispatch_check = DispatchCheck {
            tx_len: transition
                .serialize_to_bytes()
                .map_err(PlatformWalletError::shielded_build)?
                .len(),
            sdk,
            platform_version,
            fee_kind: spend_kind.fee_kind(),
            note_count: notes.len(),
            selected_fee: exact_fee,
            built_fee: fee,
            expected_plan,
        };
        dispatch_check.ensure_holds()?;
        pending = stage_pending_activity(
            store,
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
        .await?;
        broadcast_shielded_spend_with_redrive(
            sdk,
            &dispatch_check,
            store,
            persister,
            dispatch,
            id,
            &pending,
            root,
            height,
            &notes,
            &mut reservation,
            &transition,
            operation,
            payout.step(),
            match payout {
                Payout::IdentityTopUp(_) => SpendResultWait::AffectedState,
                _ => SpendResultWait::ExecutionProved,
            },
            tip,
        )
        .await
    }
    .await;
    let receipt = match result {
        Ok(receipt) => receipt,
        Err(failure) => {
            if let Some(cache) = anchor_cache.for_sdk(sdk) {
                cache.invalidate();
            }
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
            .await);
        }
    };
    reservation.hand_over();
    if matches!(payout, Payout::IdentityTopUp(_)) {
        settle_affected_state_spend(
            store,
            persister,
            wallet_id,
            id,
            &pending,
            &notes,
            receipt.execution,
            operation,
        )
        .await?;
        return Ok(receipt);
    }
    let confirmed = write_activity_status(
        store,
        persister,
        wallet_id,
        id,
        &pending,
        ShieldedActivityStatus::Confirmed,
        None,
        false,
        receipt.execution,
    )
    .await;
    if tip.is_some() {
        // A tip's recipient is confirmed with its record before the notes are marked spent.
        mark_transfer_executed(
            store, persister, wallet_id, id, &pending, &notes, confirmed, tip,
        )
        .await;
    } else if let Err(error) =
        finalize_pending(store, persister, wallet_id, id, &notes, confirmed).await
    {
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
