use super::*;
use crate::wallet::shielded::{
    note_selection::{ShieldedSpendAmount, ShieldedSpendKind, ShieldedSpendPlan},
    operations,
    proposals::{
        ProposedTransfer, SentShieldedTransfer, ShieldedProposalRefusal, ShieldedTransferProposal,
    },
    store::TipStage,
    SubwalletId,
};
use crate::write_evidence::Written;
use crate::WalletResult;
use dashcore::address::NetworkUnchecked;

/// What a shielded spend is authorized with: the wallet seed, from which the wallet derives the
/// account's keyset for the call, or that keyset, held by the caller.
#[derive(Clone, Copy)]
enum SpendAuthority<'a> {
    Seed(&'a [u8]),
    Keyset(&'a OrchardKeySet),
}

impl PlatformWallet {
    /// Send a private shielded → shielded transfer from `account`'s notes to `recipient_raw_43`
    /// (the recipient's Orchard payment address as the 43 raw bytes).
    ///
    /// `coordinator` supplies the shared, network-scoped commitment-tree store; `seed` supplies the
    /// spend authority — the full `OrchardKeySet` (with the `SpendAuthorizingKey`) is re-derived
    /// from it for this call only and dropped on return. Privilege separation: the ASK never
    /// crosses to the coordinator — the spend free function takes the keyset by reference at call
    /// time.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    ///
    /// Refused with [`PlatformWalletError::ShieldedTransferUnresolved`], before the seed is used
    /// or anything is selected, built or sent, while an earlier shielded transfer from this wallet
    /// has no known outcome or another one is being sent
    /// ([`shielded_transfer_hold`](Self::shielded_transfer_hold)).
    ///
    /// [`PlatformWalletError::RefusedBeforeDispatch`]: match the diagnostic
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
    ) -> WalletResult<Written<()>> {
        self.shielded_transfer_to_with_plan(
            coordinator,
            seed,
            account,
            recipient_raw_43,
            amount,
            memo,
            prover,
            None,
        )
        .await
        .map(|sent| sent.map(drop))
    }

    /// Quote a transfer for the user to confirm, and keep it for
    /// [`send_proposed_shielded_transfer`](Self::send_proposed_shielded_transfer). Nothing is
    /// reserved. A proposal lives as long as this wallet stays loaded.
    pub async fn propose_shielded_transfer(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
    ) -> WalletResult<ShieldedTransferProposal> {
        let plan = self
            .shielded_plan_spend(
                coordinator,
                account,
                ShieldedSpendKind::Transfer,
                ShieldedSpendAmount::Exact(amount),
            )
            .await?;
        self.shielded().proposals.add(ProposedTransfer {
            account,
            recipient: *recipient_raw_43,
            amount,
            memo,
            fee: plan.fee,
            plan_digest: plan.digest,
        })
    }

    /// Send the proposal `id`, with the notes and the fee it quoted or not at all. `seed` gives the
    /// wallet's seed and is asked only for a proposal that can be sent.
    ///
    /// The refusal says what a host may conclude: whether the transfer may have been sent, by this
    /// call or an earlier one of the same id, and whether the same id can still be sent.
    pub async fn send_proposed_shielded_transfer<P, K, E>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        id: &str,
        seed: impl FnOnce() -> Result<K, E>,
        prover: P,
    ) -> Result<Written<SentShieldedTransfer>, ShieldedProposalRefusal>
    where
        P: dpp::shielded::builder::OrchardProver,
        K: AsRef<[u8]>,
        E: ToString,
    {
        let proposals = &self.shielded().proposals;
        let (transfer, seed) = proposals.take(id, seed)?;
        let sent = self
            .shielded_transfer_to_with_plan(
                coordinator,
                seed.as_ref(),
                transfer.account,
                &transfer.recipient,
                transfer.amount,
                transfer.memo,
                prover,
                Some(&transfer.plan_digest),
            )
            .await;
        match sent {
            Ok(sent) => Ok(sent.map(|activity_id| SentShieldedTransfer {
                activity_id,
                recipient: transfer.recipient,
                amount: transfer.amount,
                fee: transfer.fee,
            })),
            Err(error) => Err(proposals.failed(id, transfer, &error)),
        }
    }

    /// Plan a shielded spend of `kind` from `account`'s notes: the notes the spend would select
    /// now, their exact fee, the amount and what leaves the pool. Nothing is reserved. Pass the
    /// plan's [`digest`](super::super::shielded::note_selection::ShieldedSpendPlan::digest) to the
    /// spend's `_with_plan` variant (for example
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)) to run exactly
    /// that selection, or have it refused with [`PlatformWalletError::ShieldedPlanChanged`] when
    /// the notes moved.
    ///
    /// A withdrawal estimate assumes P2PKH. Use [`Self::shielded_plan_withdrawal`]
    /// for a confirmed plan to a P2SH destination.
    pub async fn shielded_plan_spend(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account: u32,
        kind: super::super::shielded::note_selection::ShieldedSpendKind,
        amount: super::super::shielded::note_selection::ShieldedSpendAmount,
    ) -> WalletResult<super::super::shielded::note_selection::ShieldedSpendPlan> {
        self.shielded_plan_spend_inner(coordinator, account, kind, amount)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    /// Plan a withdrawal to the specified Core address, including its exact
    /// script length in the fee and sweep amount. No notes are reserved.
    pub async fn shielded_plan_withdrawal(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        to_core_address: &str,
        amount: ShieldedSpendAmount,
        core_fee_per_byte: u32,
    ) -> WalletResult<ShieldedSpendPlan> {
        async {
            self.ensure_planning_account(account).await?;
            let address = self.withdrawal_address(to_core_address)?;
            operations::plan_withdrawal(
                &self.core().sdk,
                coordinator.store(),
                SubwalletId::new(self.wallet_id(), account),
                &address,
                amount,
                core_fee_per_byte,
            )
            .await
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)
    }

    async fn shielded_plan_spend_inner(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account: u32,
        kind: super::super::shielded::note_selection::ShieldedSpendKind,
        amount: super::super::shielded::note_selection::ShieldedSpendAmount,
    ) -> WalletResult<super::super::shielded::note_selection::ShieldedSpendPlan> {
        self.ensure_planning_account(account).await?;
        super::super::shielded::operations::plan_spend(
            &self.core().sdk,
            coordinator.store(),
            self.wallet_id(),
            account,
            kind,
            amount,
        )
        .await
    }

    async fn ensure_planning_account(&self, account: u32) -> WalletResult<()> {
        let bound = self
            .shielded()
            .keys
            .read()
            .await
            .as_ref()
            .ok_or(PlatformWalletError::ShieldedNotBound)?
            .contains_key(&account);
        if !bound {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "shielded account {account} not bound"
            )));
        }
        Ok(())
    }

    fn withdrawal_address(&self, to_core_address: &str) -> WalletResult<dashcore::Address> {
        let network = self.sdk().network;
        to_core_address
            .parse::<dashcore::Address<NetworkUnchecked>>()
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!("invalid core address: {e}"))
            })?
            .require_network(network)
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "core address network mismatch: {e}"
                ))
            })
    }

    /// [`shielded_transfer_to`](Self::shielded_transfer_to) against a plan from
    /// [`shielded_plan_spend`](Self::shielded_plan_spend): with `expected_plan`, a selection that
    /// no longer matches it is refused with [`PlatformWalletError::ShieldedPlanChanged`] before
    /// anything is reserved or built.
    ///
    /// Returns the id of the transfer's history entry
    /// ([`ShieldedActivityEntry::id`](super::super::shielded::ShieldedActivityEntry::id)).
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to_with_plan<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<Written<[u8; 32]>> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        // The amount is looked at first: a zero transfer does not wait for the store, and is
        // not told that another transfer holds the wallet.
        ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
        let _in_flight = self
            .admit_shielded_transfer(coordinator, recipient_raw_43)
            .await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.shielded_transfer_once_claimed(
            coordinator,
            &keyset,
            account,
            recipient_raw_43,
            amount,
            memo,
            prover,
            expected_plan,
            || async { Ok(()) },
            None,
        )
        .await
    }

    /// [`shielded_transfer_to`](Self::shielded_transfer_to) with the spend
    /// authority supplied as `account`'s full `OrchardKeySet` instead of the wallet seed, for a
    /// caller that holds the keyset but not the seed (a keyset is made with
    /// [`OrchardKeySet::from_seed`]).
    ///
    /// The wallet borrows the keyset for this call and keeps no copy, and the spend authorizing key
    /// never crosses to the coordinator. The call is admitted as the seed's is, and then, before
    /// anything is parsed, built, proven or stored, `account` must be bound
    /// ([`PlatformWalletError::ShieldedNotBound`], or "account not bound", otherwise), the keyset's
    /// full viewing key must equal the bound one, and its spend authorizing key, incoming and
    /// outgoing viewing keys and default (change) address must be the ones that key determines. Any
    /// other keyset is refused with [`PlatformWalletError::ShieldedKeysetMismatch`]. The spend then
    /// runs exactly as the seed path's does, through the coordinator's dispatch hook when one is set.
    ///
    /// Returns the id of the transfer's history entry, as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan) does.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to_with_keyset<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
    ) -> WalletResult<Written<[u8; 32]>> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        // The amount is looked at first: a zero transfer does not wait for the store, and is
        // not told that another transfer holds the wallet.
        ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
        let _in_flight = self
            .admit_shielded_transfer(coordinator, recipient_raw_43)
            .await?;
        self.check_spend_keyset(keyset, account).await?;
        self.shielded_transfer_once_claimed(
            coordinator,
            keyset,
            account,
            recipient_raw_43,
            amount,
            memo,
            prover,
            None,
            || async { Ok(()) },
            None,
        )
        .await
    }

    /// The transfer behind [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)
    /// and a tip. `once_claimed` runs right after the transfer's notes are reserved and before
    /// anything is built or sent (`operations::transfer_once_claimed`): an `Err` from it releases
    /// the notes and is returned, with nothing sent. `tip`, for a tip, is staged with the
    /// transfer's saved record.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn shielded_transfer_once_claimed<P, C, CFut>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
        expected_plan: Option<&[u8; 32]>,
        once_claimed: C,
        tip: Option<&TipStage>,
    ) -> WalletResult<Written<[u8; 32]>>
    where
        P: OrchardProver,
        C: FnOnce() -> CFut,
        CFut: Future<Output = WalletResult<()>>,
    {
        let recipient = Option::<grovedb_commitment_tree::PaymentAddress>::from(
            grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(recipient_raw_43),
        )
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
            .before_dispatch()
        })?;
        super::super::shielded::operations::transfer_once_claimed(
            &self.core().sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(self.persister()),
            self.wallet_id(),
            keyset,
            account,
            &recipient,
            amount,
            memo,
            coordinator.shielded_dispatch(),
            &prover,
            expected_plan,
            once_claimed,
            tip,
        )
        .await
    }

    /// Unshield from `account`'s notes to a transparent platform
    /// address (`"dash1…"` / `"tdash1…"`). V0 signs `amount` plus the quoted
    /// fee. The address receives that total less the execution block's fee,
    /// which can change while queued.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    pub async fn shielded_unshield_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
    ) -> WalletResult<Written<()>> {
        self.shielded_unshield_to_with_plan(
            coordinator,
            seed,
            account,
            to_platform_addr_bech32m,
            amount,
            prover,
            None,
        )
        .await
    }

    /// [`shielded_unshield_to`](Self::shielded_unshield_to) against a plan, refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan) is when it moved.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_unshield_to_with_plan<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<Written<()>> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.unshield_admitted(
            coordinator,
            &keyset,
            account,
            to_platform_addr_bech32m,
            amount,
            prover,
            expected_plan,
        )
        .await
    }

    /// [`shielded_unshield_to`](Self::shielded_unshield_to) with the spend
    /// authority supplied as `account`'s full `OrchardKeySet` instead of the wallet seed, checked
    /// before anything else as in
    /// [`shielded_transfer_to_with_keyset`](Self::shielded_transfer_to_with_keyset).
    pub async fn shielded_unshield_to_with_keyset<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
    ) -> WalletResult<Written<()>> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        self.check_spend_keyset(keyset, account).await?;
        self.unshield_admitted(
            coordinator,
            keyset,
            account,
            to_platform_addr_bech32m,
            amount,
            prover,
            None,
        )
        .await
    }

    /// The unshield of `account`'s notes with `keyset`, already checked, while the caller holds the
    /// spend's admission.
    #[allow(clippy::too_many_arguments)]
    async fn unshield_admitted<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<Written<()>> {
        check_recipient_hrp(to_platform_addr_bech32m, self.sdk().network)
            .map_err(PlatformWalletError::before_dispatch)?;
        let to = dpp::address_funds::PlatformAddress::from_bech32m_string(to_platform_addr_bech32m)
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!("invalid platform address: {e}"))
                    .before_dispatch()
            })?;
        super::super::shielded::operations::unshield_dispatched(
            &self.core().sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(self.persister()),
            self.wallet_id(),
            keyset,
            account,
            &to,
            amount,
            coordinator.shielded_dispatch(),
            &prover,
            expected_plan,
        )
        .await
    }

    /// Top up an existing Platform identity's balance from `account`'s
    /// shielded notes (`IdentityTopUpFromShieldedPool`, type 22). The
    /// signed V0 debit includes `amount` plus the quoted fee. The identity
    /// receives that total less the execution block's fee, which can change
    /// while queued.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    pub async fn shielded_identity_top_up_from_pool<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
    ) -> WalletResult<Written<Option<Credits>>> {
        self.shielded_identity_top_up_from_pool_with_plan(
            coordinator,
            seed,
            account,
            identity_id,
            amount,
            prover,
            None,
        )
        .await
    }

    /// [`shielded_identity_top_up_from_pool`](Self::shielded_identity_top_up_from_pool) against a
    /// plan, refused as [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan) is
    /// when it moved.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_identity_top_up_from_pool_with_plan<
        P: dpp::shielded::builder::OrchardProver,
    >(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<Written<Option<Credits>>> {
        // A zero amount must not queue behind a long-running shielded operation.
        ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;

        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.identity_top_up_admitted(
            coordinator,
            &keyset,
            account,
            identity_id,
            amount,
            prover,
            expected_plan,
        )
        .await
    }

    /// [`shielded_identity_top_up_from_pool`](Self::shielded_identity_top_up_from_pool)
    /// with the spend authority supplied as `account`'s full `OrchardKeySet` instead of the wallet
    /// seed. The keyset is checked as in
    /// [`shielded_transfer_to_with_keyset`](Self::shielded_transfer_to_with_keyset), before the
    /// funding lock is taken and again once it is held: a bind takes that lock too, and may re-bind
    /// the account while this call waits.
    pub async fn shielded_identity_top_up_from_pool_with_keyset<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
    ) -> WalletResult<Written<Option<Credits>>> {
        // A zero amount must not queue behind a long-running shielded operation.
        ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
        {
            let _admission = self.admit_shielded_spend(coordinator).await?;
            self.check_spend_keyset(keyset, account).await?;
        }

        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        self.check_spend_keyset(keyset, account).await?;

        self.identity_top_up_admitted(
            coordinator,
            keyset,
            account,
            identity_id,
            amount,
            prover,
            None,
        )
        .await
    }

    /// The top-up from `account`'s notes with `keyset`, already checked, while the caller holds the
    /// spend's admission and the funding lock: the spend, then the proven balance applied to the
    /// identity if this wallet manages it.
    #[allow(clippy::too_many_arguments)]
    async fn identity_top_up_admitted<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<Written<Option<Credits>>> {
        let (topped_up, metadata) =
            super::super::shielded::operations::identity_top_up_from_pool_with_metadata(
                &self.core().sdk,
                coordinator.store(),
                coordinator.anchor_cache(),
                Some(self.persister()),
                self.wallet_id(),
                keyset,
                account,
                *identity_id,
                amount,
                coordinator.shielded_dispatch(),
                &prover,
                expected_plan,
            )
            .await?;
        let Written {
            value: mut proven_balance,
            evidence,
        } = topped_up;

        if let Some(balance) = proven_balance {
            let mut state = self.ledger().write().await;
            let managed = state
                .as_mut()
                .ok()
                .and_then(|info| info.identity_manager.managed_identity_mut(identity_id));
            if let Some(managed) = managed {
                proven_balance = Some(managed.persist_confirmed_balance(
                    balance,
                    BlockTime::from(metadata),
                    self.persister(),
                ));
            }
        }

        Ok(Written {
            value: proven_balance,
            evidence,
        })
    }

    /// Buy `token_count` tokens of the token at `token_contract_position` of `data_contract_id` at
    /// its direct purchase price from `account`'s shielded notes (`TokenPurchaseFromShieldedPool`,
    /// type 28): the notes pay `total_agreed_price` plus the pool-paid fee, and the tokens are
    /// minted as a note to the account's own default address in the token's shielded pool.
    ///
    /// Admitted for its whole run, through its settlement ([`Self::admit_shielded_payment`]): a
    /// removal of the wallet waits for a purchase in flight. A handle to a wallet removed, or re-created under the same id, since it was taken is refused
    /// with [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys are not bound on
    /// `coordinator` with [`PlatformWalletError::ShieldedNotBound`], with nothing reserved,
    /// recorded or sent. The call takes the wallet generation's lifecycle gate itself and holds it
    /// until it returns, so a caller must not hold it.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_purchase_from_pool<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        token_count: TokenAmount,
        total_agreed_price: Credits,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenPurchaseOutcome>> {
        let _admission = self.admit_shielded_payment(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_purchase_from_pool_dispatched(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            *data_contract_id,
            token_contract_position,
            token_count,
            total_agreed_price,
            coordinator.shielded_dispatch(),
            &prover,
        )
        .await
    }

    /// Send `amount` of the token at `token_contract_position` of `data_contract_id` from
    /// `account`'s notes in the token's shielded pool to `recipient`, an Orchard address in that
    /// pool (`TokenShieldedTransferWithShieldedFee`, type 26), paying the fee from the account's
    /// credit pool notes.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_transfer<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient: &OrchardAddress,
        amount: TokenAmount,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
        let _lifecycle = self.admit_current_generation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.token_transfer_admitted(
            coordinator,
            &keyset,
            account,
            data_contract_id,
            token_contract_position,
            recipient,
            amount,
            prover,
        )
        .await
    }

    /// [`shielded_token_transfer`](Self::shielded_token_transfer) with the spend authority
    /// supplied as `account`'s full `OrchardKeySet` instead of the wallet seed, checked before
    /// anything is parsed, built, reserved or sent, as in
    /// [`shielded_transfer_to_with_keyset`](Self::shielded_transfer_to_with_keyset).
    ///
    /// The call takes the wallet generation's lifecycle gate and the shielded configuration lock
    /// itself and holds both until it returns, so a caller must hold neither.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_transfer_with_keyset<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient: &OrchardAddress,
        amount: TokenAmount,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
        let _lifecycle = self.admit_current_generation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        self.check_spend_keyset(keyset, account).await?;
        self.token_transfer_admitted(
            coordinator,
            keyset,
            account,
            data_contract_id,
            token_contract_position,
            recipient,
            amount,
            prover,
        )
        .await
    }

    /// The token transfer of `account`'s notes with `keyset`, already checked, while the caller
    /// holds the spend's admission and the shielded configuration lock.
    #[allow(clippy::too_many_arguments)]
    async fn token_transfer_admitted<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient: &OrchardAddress,
        amount: TokenAmount,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
        token_pool_spend(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            keyset,
            account,
            *data_contract_id,
            token_contract_position,
            TokenPoolSpendTarget::ShieldedTransfer { recipient },
            amount,
            coordinator.shielded_dispatch(),
            &prover,
        )
        .await
    }

    /// Send `amount` of the token at `token_contract_position` of `data_contract_id` from
    /// `account`'s notes in the token's shielded pool to `recipient`, an Orchard address in that
    /// pool, with a batch `identity_id` signs and pays for in credits
    /// (`TokenTransition::ShieldedTransfer`). `seed` supplies the transient spend authority over
    /// the notes, as it does for [`Self::shielded_token_transfer`]; `identity_id` must be an
    /// identity this wallet manages, and `signer` signs with its AUTHENTICATION key at CRITICAL
    /// level, as its other token transitions do. No note of the credit pool is spent, and the
    /// identity's token balance does not change.
    ///
    /// Before any note is reserved it refuses a zero amount, a network that does not serve token
    /// pool batches (protocol version 14), a token without a shielded pool and an amount the
    /// account's free notes do not cover or cover only with more notes than one batch carries.
    /// Before anything is proved it refuses an identity that does not hold the credits Platform
    /// asks for, and notes whose root the pool does not record
    /// ([`PlatformWalletError::ShieldedNoRecordedAnchor`], which a shielded sync fixes). Every such
    /// refusal is reported as not sent and holds no note.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_transfer_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient: &OrchardAddress,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenSpendOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.admit_current_generation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)
            .map_err(PlatformWalletError::before_dispatch)?;
        let keyset = self
            .derive_spend_keyset(seed, account)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_views, signing_key) = self
            .token_pool_deposit_keys(
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::ShieldedTransfer,
                signer,
            )
            .await?;
        token_shielded_transfer_from_identity(
            &self.core().sdk,
            coordinator.store(),
            coordinator.shielded_dispatch(),
            &TokenPoolIdentitySpender {
                wallet_id: self.wallet_id(),
                account,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keyset,
            &signing_key,
            recipient,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Move `amount` of the token at `token_contract_position` of `data_contract_id` from
    /// `account`'s notes in the token's shielded pool into `recipient_id`'s token balance, with a
    /// batch `identity_id` signs and pays for in credits (`TokenTransition::Unshield`). `seed`
    /// supplies the transient spend authority over the notes, as it does for
    /// [`Self::shielded_token_unshield`]; `identity_id` must be an identity this wallet manages,
    /// and `signer` signs with its AUTHENTICATION key at CRITICAL level, as its other token
    /// transitions do. `recipient_id` is any identity, the paying one or another. No note of the
    /// credit pool is spent.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_unshield_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient_id: &Identifier,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenSpendOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.admit_current_generation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)
            .map_err(PlatformWalletError::before_dispatch)?;
        let keyset = self
            .derive_spend_keyset(seed, account)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_views, signing_key) = self
            .token_pool_deposit_keys(
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::Unshield,
                signer,
            )
            .await?;
        token_unshield_from_identity(
            &self.core().sdk,
            coordinator.store(),
            coordinator.shielded_dispatch(),
            &TokenPoolIdentitySpender {
                wallet_id: self.wallet_id(),
                account,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keyset,
            &signing_key,
            *recipient_id,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Destroy `amount` of the token at `token_contract_position` of `data_contract_id` from
    /// `account`'s notes in the token's shielded pool, with a batch `identity_id` signs and pays
    /// for in credits (`TokenTransition::BurnFromPool`). The pool and the token's total supply
    /// both fall by `amount`; no balance of any identity changes, and a burn cannot be undone.
    /// `seed` supplies the transient spend authority over the notes; `identity_id` must be an
    /// identity this wallet manages, and `signer` signs with its AUTHENTICATION key at CRITICAL
    /// level, as its other token transitions do. No note of the credit pool is spent, and no
    /// group takes part: a burn the token's rule gives to a group is refused.
    ///
    /// The refusals before anything is reserved or proved are those of
    /// [`Self::shielded_token_transfer_from_identity`], an amount above the most one transition
    /// takes out of a token pool, and an identity the token's manual burning rule does not let
    /// burn by itself ([`PlatformWalletError::TokenBurnFromPoolNotPermitted`]). Every such
    /// refusal is reported as not sent and holds no note. Platform decides what the token's
    /// configuration does not hold (a paused token, the fewest notes its pool must keep): a burn
    /// it refuses there, after the identity was charged, reads as
    /// [`PlatformWalletError::ShieldedSpendUnconfirmed`].
    ///
    /// An accepted burn stays pending ([`ShieldedTokenSpendOutcome::Submitted`]): the proof it
    /// comes back with shows the notes' nullifiers spent, which does not bind this burn. Its
    /// notes stay reserved until a shielded sync has seen them spent or has shown that the burn
    /// can no longer execute. No shielded activity entry is written.
    ///
    /// The lifecycle gate and the configuration lock are held
    /// as [`Self::shielded_token_transfer_from_identity`] holds them.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_burn_from_pool_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenSpendOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.admit_current_generation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)
            .map_err(PlatformWalletError::before_dispatch)?;
        let keyset = self
            .derive_spend_keyset(seed, account)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_views, signing_key) = self
            .token_pool_deposit_keys(
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::BurnFromPool,
                signer,
            )
            .await?;
        token_burn_from_pool_from_identity(
            &self.core().sdk,
            coordinator.store(),
            coordinator.shielded_dispatch(),
            &TokenPoolIdentitySpender {
                wallet_id: self.wallet_id(),
                account,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keyset,
            &signing_key,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Move `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// into `recipient_id`'s token balance (`TokenUnshieldWithShieldedFee`,
    /// type 27), paying the fee from the account's credit pool notes.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_unshield<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient_id: &Identifier,
        amount: TokenAmount,
        prover: P,
    ) -> WalletResult<Written<ShieldedTokenSpendOutcome>> {
        let _lifecycle = self.admit_current_generation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_pool_spend(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            *data_contract_id,
            token_contract_position,
            TokenPoolSpendTarget::Unshield {
                recipient_id: *recipient_id,
            },
            amount,
            coordinator.shielded_dispatch(),
            &prover,
        )
        .await
    }

    /// Move `amount` of `identity_id`'s balance of the token at `token_contract_position` of
    /// `data_contract_id` into the token's shielded pool (`TokenTransition::Shield`), as one note
    /// to `shielded_account`'s default Orchard address. `identity_id` must be an identity this
    /// wallet manages; `signer` signs with its AUTHENTICATION key at CRITICAL level, as its other
    /// token transitions do, and the identity pays the fee in credits. No seed is needed: the note
    /// is addressed with the account's viewing keys.
    ///
    /// Admitted for its whole run and one at a time on a wallet, as
    /// [`Self::shielded_shield_from_identity`] is: the identity contract nonce is read inside the
    /// operation, and two builds would race it. A caller must not hold the wallet
    /// generation's lifecycle gate.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_shield_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<TokenAmount>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let (keys, signing_key) = self
            .token_pool_deposit_keys(
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::Shield,
                signer,
            )
            .await?;
        token_shield_from_identity(
            &self.core().sdk,
            coordinator.store(),
            &TokenPoolDepositor {
                wallet_id: self.wallet_id(),
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keys,
            &signing_key,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Buy `token_count` of the token at `token_contract_position` of `data_contract_id` at its
    /// direct purchase price, straight into the token's shielded pool
    /// (`TokenTransition::DirectPurchaseToPool`): one note to `shielded_account`'s default Orchard
    /// address. `identity_id` must be an identity this wallet manages; `signer` signs with its
    /// AUTHENTICATION key at CRITICAL level, as its other token transitions do, and the identity
    /// pays the price and the fee in credits. Its token balance does not change. No seed is needed:
    /// the note is addressed with the account's viewing keys.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_purchase_to_pool_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        token_count: TokenAmount,
        total_agreed_price: Credits,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let (keys, signing_key) = self
            .token_pool_deposit_keys(
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::DirectPurchaseToPool,
                signer,
            )
            .await?;
        token_direct_purchase_to_pool_from_identity(
            &self.core().sdk,
            coordinator.store(),
            &TokenPoolDepositor {
                wallet_id: self.wallet_id(),
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keys,
            &signing_key,
            token_count,
            total_agreed_price,
            signer,
            &prover,
        )
        .await
    }

    /// Mint `amount` of the token at `token_contract_position` of `data_contract_id` straight into
    /// the token's shielded pool (`TokenTransition::MintToPool`): one note to `shielded_account`'s
    /// default Orchard address. The tokens are new supply, so no balance of the identity changes.
    /// `identity_id` must be an identity this wallet manages; `signer` signs with its
    /// AUTHENTICATION key at CRITICAL level, as its other token transitions do, and the identity
    /// pays the fee in credits. No seed is needed: the note is addressed with the account's viewing
    /// keys.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_mint_to_pool_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        public_note: Option<String>,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let (keys, signing_key) = self
            .token_pool_deposit_keys(
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::MintToPool,
                signer,
            )
            .await?;
        token_mint_to_pool_from_identity(
            &self.core().sdk,
            coordinator.store(),
            &TokenPoolDepositor {
                wallet_id: self.wallet_id(),
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keys,
            &signing_key,
            amount,
            public_note,
            signer,
            &prover,
        )
        .await
    }

    pub(crate) async fn token_pool_deposit_keys<S>(
        &self,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        action: TokenTransitionActionType,
        signer: &S,
    ) -> WalletResult<(AccountViewingKeys, IdentityPublicKey)>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let keys = {
            let guard = self.shielded().keys.read().await;
            guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?
                .get(&shielded_account)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedKeyDerivation(format!(
                        "shielded account {shielded_account} not bound"
                    ))
                })?
                .clone()
        };
        // A wallet or key that is missing is found before anything is built:
        // those variants alone do not say so.
        let signing_key = self
            .identity()
            .token_resolve_signing_key(
                identity_id,
                *data_contract_id,
                token_contract_position,
                signer,
                action,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok((keys, signing_key))
    }

    /// Withdraw from `account`'s notes to a Core L1 address
    /// (Base58Check string).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_withdraw_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
    ) -> WalletResult<Written<()>> {
        self.shielded_withdraw_to_with_plan(
            coordinator,
            seed,
            account,
            to_core_address,
            amount,
            core_fee_per_byte,
            prover,
            None,
        )
        .await
    }

    /// [`shielded_withdraw_to`](Self::shielded_withdraw_to) against a plan, refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan) is when it moved.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_withdraw_to_with_plan<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<Written<()>> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.withdraw_admitted(
            coordinator,
            &keyset,
            account,
            to_core_address,
            amount,
            core_fee_per_byte,
            prover,
            expected_plan,
        )
        .await
    }

    /// [`shielded_withdraw_to`](Self::shielded_withdraw_to) with the spend
    /// authority supplied as `account`'s full `OrchardKeySet` instead of the wallet seed, checked
    /// before anything else as in
    /// [`shielded_transfer_to_with_keyset`](Self::shielded_transfer_to_with_keyset).
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_withdraw_to_with_keyset<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
    ) -> WalletResult<Written<()>> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        self.check_spend_keyset(keyset, account).await?;
        self.withdraw_admitted(
            coordinator,
            keyset,
            account,
            to_core_address,
            amount,
            core_fee_per_byte,
            prover,
            None,
        )
        .await
    }

    /// The withdrawal of `account`'s notes with `keyset`, already checked, while the caller holds
    /// the spend's admission.
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_admitted<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<Written<()>> {
        let parsed = self
            .withdrawal_address(to_core_address)
            .map_err(PlatformWalletError::before_dispatch)?;
        super::super::shielded::operations::withdraw_dispatched(
            &self.core().sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(self.persister()),
            self.wallet_id(),
            keyset,
            account,
            &parsed,
            amount,
            core_fee_per_byte,
            coordinator.shielded_dispatch(),
            &prover,
            expected_plan,
        )
        .await
    }

    /// Create a brand-new Platform identity funded directly from `account`'s shielded notes.
    ///
    /// `public_keys` is the new identity's key set (each entry pairs the `IdentityPublicKey` with
    /// its `IdentityPublicKeyInCreation` form); `identity_signer` produces each key's
    /// proof-of-possession signature. The Orchard spend authority is re-derived from `seed` for
    /// this call only (the ASK never crosses to the coordinator and is not retained).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    ///
    /// A failure with nothing sent ends the hold a provisioning keeps on `identity_index`
    /// ([`IdentityWallet::provision_new_identity_keys`]), so the slot can be provisioned again.
    ///
    /// # The evidence
    ///
    /// The id comes with what the create's wait established
    /// ([`WriteStep::IdentityCreateFromShieldedPool`](crate::WriteStep::IdentityCreateFromShieldedPool)).
    /// When that wait returned no result and proved reads then found an identity at the id the
    /// create derives holding every submitted key, the step carries
    /// [`AbsentWait::EffectProvedByLaterRead`](crate::AbsentWait::EffectProvedByLaterRead) and no wait.
    /// Those reads show that such an identity exists, not which transition created it.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_identity_create_from_pool<P, IS>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_index: u32,
        public_keys: Vec<(
            dpp::identity::IdentityPublicKey,
            dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation,
        )>,
        denomination: u64,
        send_to_address_on_creation_failure: dpp::address_funds::PlatformAddress,
        identity_signer: &IS,
        prover: P,
    ) -> WalletResult<Written<dpp::prelude::Identifier>>
    where
        P: dpp::shielded::builder::OrchardProver,
        IS: dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey> + Send + Sync,
    {
        let created = self
            .identity_create_from_pool_at_slot(
                coordinator,
                SpendAuthority::Seed(seed),
                account,
                identity_index,
                public_keys,
                denomination,
                send_to_address_on_creation_failure,
                identity_signer,
                prover,
            )
            .await;
        self.identity()
            .settle_identity_slot(identity_index, &created);
        created
    }

    /// [`shielded_identity_create_from_pool`](Self::shielded_identity_create_from_pool) with the
    /// spend authority supplied as `account`'s full `OrchardKeySet` instead of the wallet seed,
    /// checked before anything else as in
    /// [`shielded_transfer_to_with_keyset`](Self::shielded_transfer_to_with_keyset).
    ///
    /// Without the seed the wallet cannot tell which of `public_keys` it derives, so it stores them
    /// with no derivation index, as it does for any key it was not shown the origin of.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_identity_create_from_pool_with_keyset<P, IS>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        identity_index: u32,
        public_keys: Vec<(
            dpp::identity::IdentityPublicKey,
            dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation,
        )>,
        denomination: u64,
        send_to_address_on_creation_failure: dpp::address_funds::PlatformAddress,
        identity_signer: &IS,
        prover: P,
    ) -> WalletResult<Written<Identifier>>
    where
        P: OrchardProver,
        IS: Signer<IdentityPublicKey> + Send + Sync,
    {
        let created = self
            .identity_create_from_pool_at_slot(
                coordinator,
                SpendAuthority::Keyset(keyset),
                account,
                identity_index,
                public_keys,
                denomination,
                send_to_address_on_creation_failure,
                identity_signer,
                prover,
            )
            .await;
        self.identity()
            .settle_identity_slot(identity_index, &created);
        created
    }

    /// The identity create behind both entry points: the spend with `authority`, then the local
    /// registration at `identity_index`. A keyset derived from the seed is dropped before the
    /// wallet state is locked for the registration.
    #[allow(clippy::too_many_arguments)]
    async fn identity_create_from_pool_at_slot<P, IS>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        authority: SpendAuthority<'_>,
        account: u32,
        identity_index: u32,
        public_keys: Vec<(
            dpp::identity::IdentityPublicKey,
            dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation,
        )>,
        denomination: u64,
        send_to_address_on_creation_failure: dpp::address_funds::PlatformAddress,
        identity_signer: &IS,
        prover: P,
    ) -> WalletResult<Written<dpp::prelude::Identifier>>
    where
        P: dpp::shielded::builder::OrchardProver,
        IS: dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey> + Send + Sync,
    {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let Written {
            value: (identity_id, identity),
            evidence,
        } = {
            let derived;
            let keyset = match authority {
                SpendAuthority::Seed(seed) => {
                    derived = self.derive_spend_keyset(seed, account).await?;
                    &derived
                }
                SpendAuthority::Keyset(keyset) => {
                    self.check_spend_keyset(keyset, account).await?;
                    keyset
                }
            };
            super::super::shielded::operations::identity_create_from_shielded_pool_dispatched(
                &self.core().sdk,
                coordinator.store(),
                coordinator.anchor_cache(),
                Some(self.persister()),
                self.wallet_id(),
                keyset,
                account,
                public_keys,
                denomination,
                send_to_address_on_creation_failure,
                identity_signer,
                coordinator.shielded_dispatch(),
                &prover,
            )
            .await?
        };

        let seed: Option<&[u8; 64]> = match authority {
            SpendAuthority::Seed(seed) => seed.try_into().ok(),
            SpendAuthority::Keyset(_) => None,
        };
        let seed_verified = seed.map_or_else(BTreeSet::new, |seed| {
            seed_verified_key_ids(
                seed,
                self.sdk().network,
                identity_index,
                identity.public_keys().values(),
                "shielded_identity_create_from_pool",
            )
        });
        {
            match self.ledger().write().await {
                Ok(mut info) => info.identity_manager.record_new_identity(
                    identity,
                    identity_index,
                    self.wallet_id(),
                    NewIdentityKeyOrigin::Unrecorded { seed_verified },
                    "shielded_identity_create_from_pool",
                    self.persister(),
                ),
                Err(_) => {
                    tracing::warn!(
                        identity_index,
                        "IdentityCreateFromShieldedPool broadcast succeeded but the wallet info was \
                         not found in the manager; skipping local registration (an identity \
                         discovery scan adds it)"
                    );
                }
            }
        }

        Ok(Written {
            value: identity_id,
            evidence,
        })
    }
}
