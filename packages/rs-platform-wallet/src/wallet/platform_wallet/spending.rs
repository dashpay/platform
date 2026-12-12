use super::*;

impl PlatformWallet {
    /// Send a private shielded → shielded transfer from `account`'s
    /// notes to `recipient_raw_43` (the recipient's Orchard payment
    /// address as the 43 raw bytes).
    ///
    /// `coordinator` supplies the shared, network-scoped
    /// commitment-tree store; `seed` supplies the spend authority —
    /// the full `OrchardKeySet` (with the `SpendAuthorizingKey`) is
    /// re-derived from it for this call only and dropped on return.
    /// Privilege separation: the ASK never crosses to the
    /// coordinator — the spend free function takes the keyset by
    /// reference at call time.
    ///
    /// The prover is consumed by value rather than borrowed
    /// because `OrchardProver` is impl'd on
    /// `&CachedOrchardProver` (the reference type), not on the
    /// bare struct. Callers pass `&CachedOrchardProver::new()`
    /// and we forward it down to the spend free function's
    /// `&P` parameter.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    ///
    /// A refusal of the recipient, the amount or the note reservation is
    /// `NotSent`. One whose variant is otherwise classed possibly sent (a zero
    /// amount, an invalid recipient) arrives wrapped in
    /// [`PlatformWalletError::RefusedBeforeDispatch`]: match the diagnostic
    /// on [`PlatformWalletError::dispatched_source`], and read delivery and
    /// retry from the outer error. A later failure keeps its own class, even
    /// one before the build: a failed recorded-anchor fetch is an SDK error,
    /// classed possibly sent.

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
    ) -> Result<(), PlatformWalletError> {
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
    }

    /// Plan a shielded spend of `kind` from `account`'s notes: the notes the
    /// spend would select now, their exact fee, the amount and what leaves the
    /// pool. Nothing is reserved. Pass the plan's
    /// [`digest`](super::super::shielded::note_selection::ShieldedSpendPlan::digest)
    /// to the spend's `_with_plan` variant (for example
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan))
    /// to run exactly that selection, or have it refused with
    /// [`PlatformWalletError::ShieldedPlanChanged`] when the notes moved.
    ///
    /// Planning only reads the notes: it reserves, signs and sends nothing, so
    /// every failure is `NotSent`. One whose variant is otherwise classed
    /// possibly sent (a zero amount, a spend kind not active at this protocol
    /// version) arrives wrapped in [`PlatformWalletError::RefusedBeforeDispatch`]:
    /// match the diagnostic on [`PlatformWalletError::dispatched_source`], and
    /// read delivery and retry from the outer error.

    pub async fn shielded_plan_spend(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account: u32,
        kind: super::super::shielded::note_selection::ShieldedSpendKind,
        amount: super::super::shielded::note_selection::ShieldedSpendAmount,
    ) -> Result<super::super::shielded::note_selection::ShieldedSpendPlan, PlatformWalletError>
    {
        self.shielded_plan_spend_inner(coordinator, account, kind, amount)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    async fn shielded_plan_spend_inner(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account: u32,
        kind: super::super::shielded::note_selection::ShieldedSpendKind,
        amount: super::super::shielded::note_selection::ShieldedSpendAmount,
    ) -> Result<super::super::shielded::note_selection::ShieldedSpendPlan, PlatformWalletError>
    {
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

    /// [`shielded_transfer_to`](Self::shielded_transfer_to) against a plan
    /// from [`shielded_plan_spend`](Self::shielded_plan_spend): with
    /// `expected_plan`, a selection that no longer matches it is refused with
    /// [`PlatformWalletError::ShieldedPlanChanged`] before anything is
    /// reserved or built.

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
    ) -> Result<(), PlatformWalletError> {
        // Held until the transfer has settled: a removal of the wallet waits
        // for it and a Clear does not purge the store under it.
        let _admission = self.admit_shielded_spend(coordinator).await?;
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
        )
        .await
    }

    /// The transfer behind [`Self::shielded_transfer_to`], for a caller that
    /// is admitted already (a tip holds the lifecycle gate, the
    /// coordinator's operation admission and the account-set lock through
    /// its spend, and none of them is reentrant). `keyset` is `account`'s,
    /// from [`Self::derive_spend_keyset`]: the caller derives it once, a tip
    /// before it records anything. `once_claimed` runs right after the
    /// transfer's notes are reserved and before anything is built or sent
    /// (`operations::transfer_once_claimed`): an `Err` from it releases the
    /// notes and is returned, with nothing sent.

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
    ) -> Result<(), PlatformWalletError>
    where
        P: OrchardProver,
        C: FnOnce() -> CFut,
        CFut: Future<Output = Result<(), PlatformWalletError>>,
    {
        let recipient = Option::<grovedb_commitment_tree::PaymentAddress>::from(
            grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(recipient_raw_43),
        )
        // Refused before anything is built or sent.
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
            &prover,
            expected_plan,
            once_claimed,
        )
        .await
    }

    /// Unshield from `account`'s notes to a transparent platform
    /// address (`"dash1…"` / `"tdash1…"`). Parsed via
    /// `PlatformAddress::from_bech32m_string`; the recipient's HRP is
    /// verified against the wallet's network HRP class here, since the
    /// network-agnostic decoder does not enforce it. `seed` supplies
    /// the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.

    pub async fn shielded_unshield_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
    ) -> Result<(), PlatformWalletError> {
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

    /// [`shielded_unshield_to`](Self::shielded_unshield_to) against a plan,
    /// refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)
    /// is when it moved.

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
    ) -> Result<(), PlatformWalletError> {
        // Held until the unshield has settled, as the transfer holds it.
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        // The decoder is network-agnostic, so guard the recipient's HRP class
        // against the wallet's network before decoding.
        check_recipient_hrp(to_platform_addr_bech32m, self.sdk().network)?;
        let to = dpp::address_funds::PlatformAddress::from_bech32m_string(to_platform_addr_bech32m)
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!("invalid platform address: {e}"))
            })?;
        super::super::shielded::operations::unshield_with_plan(
            &self.core().sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            &to,
            amount,
            &prover,
            expected_plan,
        )
        .await
    }

    /// Top up an existing Platform identity's balance from `account`'s
    /// shielded notes (`IdentityTopUpFromShieldedPool`, type 22). The identity
    /// need not belong to this wallet: it only has to exist on Platform. The
    /// identity receives `amount`; the flat pool-paid fee comes out of the
    /// spent notes on top. `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.

    pub async fn shielded_identity_top_up_from_pool<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
    ) -> Result<Option<Credits>, PlatformWalletError> {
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

    /// [`shielded_identity_top_up_from_pool`](Self::shielded_identity_top_up_from_pool)
    /// against a plan, refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)
    /// is when it moved.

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
    ) -> Result<Option<Credits>, PlatformWalletError> {
        // A zero amount must not queue behind a long-running shielded operation.
        ensure_positive_amount(amount)?;

        // The admission is held until the top-up has settled, the local
        // balance included, as the transfer holds it.
        //
        // Single-flight with the other shield-class operations. The proof
        // result carries the identity's absolute post-execution balance, so
        // two top-ups (or a top-up and a shield-from-identity debit) whose
        // waits completed out of execution order would let the older balance
        // overwrite the newer one. Held across build -> broadcast -> wait ->
        // reconcile.
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let keyset = self.derive_spend_keyset(seed, account).await?;
        let (mut proven_balance, metadata) =
            super::super::shielded::operations::identity_top_up_from_pool_with_metadata(
                &self.core().sdk,
                coordinator.store(),
                coordinator.anchor_cache(),
                Some(self.persister()),
                self.wallet_id(),
                &keyset,
                account,
                *identity_id,
                amount,
                &prover,
                expected_plan,
            )
            .await?;

        // The target may be one of this wallet's identities. Apply the proof-attested
        // balance rather than adding `amount` locally: the fee is carved from the
        // gross amount and a negative-credit identity absorbs part of a top-up, so
        // only the proven value is right. A foreign identity is simply not managed.
        if let Some(balance) = proven_balance {
            let mut wm = self.wallet_manager().write().await;
            let managed = wm
                .get_wallet_info_mut(&self.wallet_id())
                .and_then(|info| info.identity_manager.managed_identity_mut(identity_id));
            if let Some(managed) = managed {
                proven_balance = Some(managed.persist_confirmed_balance(
                    balance,
                    BlockTime::from(metadata),
                    self.persister(),
                ));
            }
        }

        Ok(proven_balance)
    }

    /// Buy `token_count` tokens of the token at `token_contract_position` of
    /// `data_contract_id` at its direct purchase price from `account`'s
    /// shielded notes (`TokenPurchaseFromShieldedPool`, type 28): the notes pay
    /// `total_agreed_price` plus the pool-paid fee, and the tokens are minted as
    /// a note to the account's own default address in the token's shielded
    /// pool. The manager's purchaser then watches that pool, so a shielded
    /// sync finds the note ([`super::super::shielded::token_pool`]). `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// An accepted purchase stays pending until a shielded sync confirms it
    /// ([`ShieldedTokenPurchaseOutcome::Submitted`]); the manager's
    /// [`shielded_token_purchase_from_pool`](crate::PlatformWalletManager::shielded_token_purchase_from_pool)
    /// requests that sync.
    ///
    /// Admitted for its whole run, through its settlement
    /// ([`Self::admit_shielded_payment`]): a removal of the wallet waits for a
    /// purchase in flight and a Clear is refused meanwhile. A handle to a
    /// wallet removed, or re-created under the same id, since it was taken is
    /// refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator`, or were bound before its
    /// last Clear, with [`PlatformWalletError::ShieldedNotBound`], with
    /// nothing reserved, recorded or sent. The call takes the wallet
    /// generation's lifecycle gate and `coordinator`'s operation admission
    /// itself and holds them until it returns, so a caller must hold
    /// neither.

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
    ) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
        // Held until the purchase is settled, as a credit pool transfer holds
        // it: a removal cannot complete in between, so a removed wallet's
        // purchase never reserves notes, records activity or reaches the
        // network, and a Clear does not purge the notes it reserved or the
        // transition it saved while it proves and broadcasts.
        let _admission = self.admit_shielded_payment(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_purchase_from_pool(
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
            &prover,
        )
        .await
    }

    /// Send `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// to `recipient`, an Orchard address in that pool
    /// (`TokenShieldedTransferWithShieldedFee`, type 26), paying the fee from
    /// the account's credit pool notes. `seed` supplies the transient spend
    /// authority (see [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// An accepted transfer stays pending until a shielded sync sees it
    /// ([`ShieldedTokenSpendOutcome::Submitted`]). The lifecycle gate is held
    /// as the purchase holds it, through settlement, and so is the
    /// coordinator's operation guard, so a Clear is refused until the
    /// transfer has returned.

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
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        // Held through settlement, so a Clear is refused meanwhile instead
        // of purging the store the transfer reserves in and settles against.
        let _operation = coordinator.operation_guard().await;
        // Bound on this coordinator, with no Clear since: the keys this
        // handle holds outlive a Clear, and a caller may pass another
        // coordinator. The config lock is held through settlement too: a bind
        // or an added account writes under it, and a bind that dropped this
        // account would purge the notes the transfer reserves and settles.
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_shielded_transfer(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            *data_contract_id,
            token_contract_position,
            recipient,
            amount,
            &prover,
        )
        .await
    }

    /// Send `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// to `recipient`, an Orchard address in that pool, with a batch
    /// `identity_id` signs and pays for in credits
    /// (`TokenTransition::ShieldedTransfer`). `seed` supplies the transient
    /// spend authority over the notes, as it does for
    /// [`Self::shielded_token_transfer`]; `identity_id` must be an identity
    /// this wallet manages, and `signer` signs with its AUTHENTICATION key at
    /// CRITICAL level, as its other token transitions do. No note of the
    /// credit pool is spent, and the identity's token balance does not
    /// change.
    ///
    /// Before any note is reserved it refuses a zero amount, a network that
    /// does not serve token pool batches (protocol version 14), a token
    /// without a shielded pool and an amount the account's free notes do not
    /// cover or cover only with more notes than one batch carries. Before
    /// anything is proved it refuses an identity that does not hold the
    /// credits Platform asks for, and notes whose root the pool does not
    /// record ([`PlatformWalletError::ShieldedNoRecordedAnchor`], which a
    /// shielded sync fixes). Every such refusal is reported as not sent and
    /// holds no note.
    ///
    /// An accepted transfer stays pending
    /// ([`ShieldedTokenSpendOutcome::Submitted`]) and one whose result could
    /// not be read is [`PlatformWalletError::ShieldedSpendUnconfirmed`]:
    /// either way its notes stay reserved until a shielded sync has seen
    /// them spent or has shown that the transfer can no longer execute. No
    /// shielded activity entry is written.
    ///
    /// The lifecycle gate, the coordinator's operation guard and the
    /// configuration lock are held as [`Self::shielded_token_transfer`]
    /// holds them, through the result.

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
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        // Held through the result, so a Clear is refused meanwhile instead of
        // purging the store the transfer reserves in and records itself in.
        let _operation = coordinator.operation_guard().await;
        // Bound on this coordinator, with no Clear since, and the config lock
        // held through the result, as the pool-paid transfer does.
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

    /// Move `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// into `recipient_id`'s token balance, with a batch `identity_id` signs
    /// and pays for in credits (`TokenTransition::Unshield`). `seed` supplies
    /// the transient spend authority over the notes, as it does for
    /// [`Self::shielded_token_unshield`]; `identity_id` must be an identity
    /// this wallet manages, and `signer` signs with its AUTHENTICATION key at
    /// CRITICAL level, as its other token transitions do. `recipient_id` is
    /// any identity, the paying one or another. No note of the credit pool is
    /// spent.
    ///
    /// The refusals before anything is reserved or proved are those of
    /// [`Self::shielded_token_transfer_from_identity`], and an amount above
    /// the most one transition moves out of a token pool. Every such refusal
    /// is reported as not sent and holds no note. Platform decides whether
    /// `recipient_id` exists: an unshield to one that does not is refused
    /// there after the paying identity was charged, and reads as
    /// [`PlatformWalletError::ShieldedSpendUnconfirmed`].
    ///
    /// An accepted unshield stays pending
    /// ([`ShieldedTokenSpendOutcome::Submitted`]): the proof it comes back
    /// with shows the recipient's token balance, which does not bind this
    /// unshield. Its notes stay reserved until a shielded sync has seen them
    /// spent or has shown that the unshield can no longer execute. No
    /// shielded activity entry is written.
    ///
    /// The lifecycle gate, the coordinator's operation guard and the
    /// configuration lock are held as
    /// [`Self::shielded_token_transfer_from_identity`] holds them.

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
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        // Held through the result, so a Clear is refused meanwhile instead of
        // purging the store the unshield reserves in and records itself in.
        let _operation = coordinator.operation_guard().await;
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

    /// Move `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// into `recipient_id`'s token balance (`TokenUnshieldWithShieldedFee`,
    /// type 27), paying the fee from the account's credit pool notes. `seed`
    /// supplies the transient spend authority, and the lifecycle gate is held
    /// as [`Self::shielded_token_transfer`] holds it.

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
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        // Held through settlement, so a Clear is refused meanwhile.
        let _operation = coordinator.operation_guard().await;
        // Bound on this coordinator, with no Clear since, and the config lock
        // held through settlement, as the transfer does.
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_unshield(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            *data_contract_id,
            token_contract_position,
            *recipient_id,
            amount,
            &prover,
        )
        .await
    }

    /// Move `amount` of `identity_id`'s balance of the token at
    /// `token_contract_position` of `data_contract_id` into the token's
    /// shielded pool (`TokenTransition::Shield`), as one note to
    /// `shielded_account`'s default Orchard address. `identity_id` must be an
    /// identity this wallet manages; `signer` signs with its AUTHENTICATION
    /// key at CRITICAL level, as its other token transitions do, and the
    /// identity pays the fee in credits. No seed is needed: the note is
    /// addressed with the account's viewing keys.
    ///
    /// Returns the identity's token balance the result proof shows. That
    /// proof does not show the shield executed, so the note appears once a
    /// shielded sync finds it; the manager's
    /// [`ShieldedTokenPurchaser::shield_from_identity`](crate::manager::shielded_token_purchase::ShieldedTokenPurchaser::shield_from_identity)
    /// requests that sync. A shield whose outcome is unknown
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]) is settled by the
    /// next shield of the same token from the same identity. While the
    /// outcome is still unknown, that one is built on the same nonce, so at
    /// most one of the two lands, or refused with
    /// [`PlatformWalletError::ShieldedIdentityDebitPending`] until a sync has
    /// looked for the first. Once a sync has found the first shield's note,
    /// the next call is a new shield that moves `amount` again: read the
    /// balances after the sync before offering it.
    ///
    /// Everything before the operation's own steps (admission, the account's
    /// keys, the signing key) is refused as not sent.
    ///
    /// Admitted for its whole run and one at a time on a wallet, as
    /// [`Self::shielded_shield_from_identity`] is: the identity contract
    /// nonce is read inside the operation, and two builds would race it. A
    /// caller must hold neither the wallet generation's lifecycle gate nor
    /// `coordinator`'s operation admission.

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
    ) -> Result<TokenAmount, PlatformWalletError>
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

    /// Buy `token_count` of the token at `token_contract_position` of
    /// `data_contract_id` at its direct purchase price, straight into the
    /// token's shielded pool (`TokenTransition::DirectPurchaseToPool`): one
    /// note to `shielded_account`'s default Orchard address. `identity_id`
    /// must be an identity this wallet manages; `signer` signs with its
    /// AUTHENTICATION key at CRITICAL level, as its other token transitions
    /// do, and the identity pays the price and the fee in credits. Its token
    /// balance does not change. No seed is needed: the note is addressed with
    /// the account's viewing keys.
    ///
    /// `total_agreed_price` is the most the buyer agrees to pay for the whole
    /// count, passed on as given: Platform resolves the price from the
    /// token's schedule, charges it when it is no more than the agreed one
    /// and refuses the purchase otherwise. The wallet only requires the
    /// identity to hold the agreed price and the fee floor before it proves.
    ///
    /// Returns once the result proof shows the token's pool. That proof does
    /// not show the purchase executed, so the note appears once a shielded
    /// sync finds it; the manager's
    /// [`ShieldedTokenPurchaser::purchase_to_pool_from_identity`](crate::manager::shielded_token_purchase::ShieldedTokenPurchaser::purchase_to_pool_from_identity)
    /// requests that sync. A purchase whose outcome is unknown
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]), a refusal by
    /// Platform after the broadcast included, is settled as a shield is
    /// ([`Self::shielded_token_shield_from_identity`]): by the next deposit
    /// of the same identity into the same pool, built on the same nonce or
    /// refused with [`PlatformWalletError::ShieldedIdentityDebitPending`]
    /// until a sync has looked for the first. Once a sync has found the
    /// note, the next call is a new purchase that pays again: read the price
    /// and the balances after the sync before offering it.
    ///
    /// Refused as not sent, admitted and single-flight as
    /// [`Self::shielded_token_shield_from_identity`] is.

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
    ) -> Result<(), PlatformWalletError>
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

    /// Mint `amount` of the token at `token_contract_position` of
    /// `data_contract_id` straight into the token's shielded pool
    /// (`TokenTransition::MintToPool`): one note to `shielded_account`'s
    /// default Orchard address. The tokens are new supply, so no balance of
    /// the identity changes. `identity_id` must be an identity this wallet
    /// manages; `signer` signs with its AUTHENTICATION key at CRITICAL level,
    /// as its other token transitions do, and the identity pays the fee in
    /// credits. No seed is needed: the note is addressed with the account's
    /// viewing keys.
    ///
    /// The identity mints by itself. A token whose verified configuration
    /// does not let it (a manual minting rule that names someone else or a
    /// group, a fixed mint destination) is refused before anything is proved
    /// with [`PlatformWalletError::TokenMintToPoolNotPermitted`]; no group
    /// mint into a pool is proposed or co-signed here. `public_note` is
    /// passed on as given. The token's maximum supply and a paused token are
    /// Platform's to refuse, after the broadcast.
    ///
    /// Returns once the result proof shows the token's pool. That proof does
    /// not show the mint executed, so the note appears once a shielded sync
    /// finds it; the manager's
    /// [`ShieldedTokenPurchaser::mint_to_pool_from_identity`](crate::manager::shielded_token_purchase::ShieldedTokenPurchaser::mint_to_pool_from_identity)
    /// requests that sync. A mint whose outcome is unknown
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]), a refusal by
    /// Platform after the broadcast included, is settled as a shield is
    /// ([`Self::shielded_token_shield_from_identity`]): by the next deposit
    /// of the same identity into the same pool, built on the same nonce or
    /// refused with [`PlatformWalletError::ShieldedIdentityDebitPending`]
    /// until a sync has looked for the first. Once a sync has found the
    /// note, the next call is a new mint of `amount`.
    ///
    /// Refused as not sent, admitted and single-flight as
    /// [`Self::shielded_token_shield_from_identity`] is.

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
    ) -> Result<(), PlatformWalletError>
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

    /// What a deposit `identity_id` signs into a token's shielded pool needs
    /// of this wallet: the viewing keys of `shielded_account`, which address
    /// the note, and the key the identity signs its token transitions with
    /// through `signer` for `action`.
    ///
    /// The key is chosen for the token being deposited, the one at
    /// `token_contract_position` of `data_contract_id`: which keys may sign
    /// depends on the token (a key bound to another contract may not).

    pub(crate) async fn token_pool_deposit_keys<S>(
        &self,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        action: TokenTransitionActionType,
        signer: &S,
    ) -> Result<(AccountViewingKeys, IdentityPublicKey), PlatformWalletError>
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
    /// (Base58Check string). `core_fee_per_byte` is the L1 fee
    /// rate (duffs/byte). `seed` supplies the transient spend
    /// authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.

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
    ) -> Result<(), PlatformWalletError> {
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

    /// [`shielded_withdraw_to`](Self::shielded_withdraw_to) against a plan,
    /// refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)
    /// is when it moved.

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
    ) -> Result<(), PlatformWalletError> {
        // Held until the withdrawal has settled, as the transfer holds it.
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        let network = self.sdk().network;
        let parsed = to_core_address
            .parse::<dashcore::Address<dashcore::address::NetworkUnchecked>>()
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!("invalid core address: {e}"))
            })?
            .require_network(network)
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "core address network mismatch: {e}"
                ))
            })?;
        super::super::shielded::operations::withdraw_with_plan(
            &self.core().sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            &parsed,
            amount,
            core_fee_per_byte,
            &prover,
            expected_plan,
        )
        .await
    }

    /// Create a brand-new Platform identity funded directly from `account`'s shielded notes.
    ///
    /// Spends notes covering a fixed `denomination` (a member of the versioned exit-denomination
    /// set); the whole denomination leaves the pool and the metered fee is taken from it, so the
    /// new identity is created holding `denomination - total_fee`. Any excess re-enters the pool as
    /// a change note to `account`'s default Orchard address.
    ///
    /// `public_keys` is the new identity's key set (each entry pairs the `IdentityPublicKey` with
    /// its `IdentityPublicKeyInCreation` form); `identity_signer` produces each key's
    /// proof-of-possession signature. The Orchard spend authority is re-derived from `seed` for
    /// this call only (the ASK never crosses to the coordinator and is not retained).
    ///
    /// `identity_index` is the DIP-9 identity-registration slot the new identity occupies in the
    /// local `IdentityManager`; on a successful broadcast the proof-verified identity is registered
    /// there (mirroring `register_from_addresses`) so the host persister emits the
    /// `IdentityChangeSet` / `IdentityKeysChangeSet` that creates the app's identity row. A failed
    /// registration after a successful broadcast is logged and swallowed — the identity already
    /// exists on chain, and an identity discovery scan finds it again (a routine sync does not;
    /// see `IdentityManager::record_new_identity`). Returns the new identity's id.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.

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
    ) -> Result<dpp::prelude::Identifier, PlatformWalletError>
    where
        P: dpp::shielded::builder::OrchardProver,
        IS: dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey> + Send + Sync,
    {
        // Held until the identity is registered locally, as the transfer
        // holds it: a removed wallet creates no identity, and the
        // registration below writes to the wallet the spend was checked on.
        // It must stay out here, not inside the block that scopes the keyset:
        // no unit test reaches the registration, which needs a spend the
        // network accepted.
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let (identity_id, identity) = {
            // Scope the transient keyset so its spend authority is dropped before we take the
            // wallet-manager write lock below — it's only needed for the spend, not for the
            // registration step.
            let keyset = self.derive_spend_keyset(seed, account).await?;
            super::super::shielded::operations::identity_create_from_shielded_pool(
                &self.core().sdk,
                coordinator.store(),
                coordinator.anchor_cache(),
                Some(self.persister()),
                self.wallet_id(),
                &keyset,
                account,
                public_keys,
                denomination,
                send_to_address_on_creation_failure,
                identity_signer,
                &prover,
            )
            .await?
        };

        // Register the proof-verified identity in the local manager at its HD slot, exactly like
        // `register_from_addresses`' Step 3 — this drives the host persister's
        // `IdentityChangeSet` / `IdentityKeysChangeSet` emit so the app's identity row is created.
        // The broadcast already succeeded; a registration failure here (the id is already held
        // locally, or the store fails; an occupied slot is not detected) is logged and swallowed
        // rather than surfaced as an error, since the identity exists on chain. A routine sync
        // does not restore a missed one; see `IdentityManager::record_new_identity`.
        //
        // The flow records no origin for the keys, so none takes a breadcrumb by its type. A key
        // of a type the wallet derives but does not stamp by type (`ML_DSA_65` among them) takes
        // its slot's breadcrumb when the wallet derives it from `seed` at
        // `(identity_index, key_id)`: the spend above checked that `seed` derives the wallet's
        // bound viewing key. The check runs before the wallet manager is locked.
        let seed_verified = match <&[u8; 64]>::try_from(seed) {
            Ok(seed) => seed_verified_key_ids(
                seed,
                self.sdk().network,
                identity_index,
                identity.public_keys().values(),
                "shielded_identity_create_from_pool",
            ),
            Err(_) => BTreeSet::new(),
        };
        {
            let mut wm = self.wallet_manager().write().await;
            match wm.get_wallet_info_mut(&self.wallet_id()) {
                Some(info) => info.identity_manager.record_new_identity(
                    identity,
                    identity_index,
                    self.wallet_id(),
                    NewIdentityKeyOrigin::Unrecorded { seed_verified },
                    "shielded_identity_create_from_pool",
                    self.persister(),
                ),
                None => {
                    tracing::warn!(
                        identity_index,
                        "IdentityCreateFromShieldedPool broadcast succeeded but the wallet info was \
                         not found in the manager; skipping local registration (an identity \
                         discovery scan adds it)"
                    );
                }
            }
        }

        Ok(identity_id)
    }
}
