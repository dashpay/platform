use super::*;
use crate::wallet::shielded::operations::learn_network_version;
use crate::write_evidence::Written;
use crate::WalletResult;

impl PlatformWallet {
    /// The shield plan of `payment_account` from the balances the wallet holds.
    ///
    /// `kinds` says whether the `P2pqkh` addresses the wallet holds in the account, with the
    /// credits the last proof for each showed, are candidates beside the `P2pkh` ones. They
    /// are only where the network and this SDK have the address type.
    ///
    /// `signs_for`, when given, leaves out a `P2pqkh` address it answers `false` for: the
    /// shield passes its signer, which was made from the addresses the wallet held before the
    /// shield waited for its turn, so an address derived and funded meanwhile is not chosen
    /// and then left unsigned after the proof.
    ///
    /// # Errors
    /// A failure to learn the network's version is a refusal before dispatch: nothing has
    /// been fetched, proved or sent by then.
    pub(super) async fn shielded_shield_plan_for_account(
        &self,
        payment_account: u32,
        kinds: ShieldInputKinds,
        signs_for: Option<&(dyn Fn(&PlatformAddress) -> bool + Sync)>,
    ) -> WalletResult<ShieldedShieldInputPlan> {
        learn_network_version(self.sdk()).await;
        // Both kinds of balance are read under one hold of the wallet's ledger, which
        // a transition's reconciliation writes both under: a transfer between the wallet's
        // own addresses of the two kinds is counted on one side only. Whether the network
        // has the `P2pqkh` type may have to be asked of it, which is not done under the
        // lock: when the account turns out to hold a funded `P2pqkh` address, the lock is
        // given up, the question is asked once, and both kinds are read again.
        let mut p2pqkh_active = match kinds {
            ShieldInputKinds::P2pkhOnly => Some(false),
            ShieldInputKinds::WithHeldP2pqkh => None,
        };
        let (wallet_info, p2pqkh_candidates) = loop {
            let wallet_info = self.ledger().read().await?;
            let funded = match p2pqkh_active {
                Some(false) => Vec::new(),
                _ => self.platform().funded_p2pqkh_addresses(payment_account),
            };
            if funded.is_empty() || p2pqkh_active.is_some() {
                let held: Vec<_> = funded
                    .into_iter()
                    .filter(|(address, _, _)| signs_for.is_none_or(|signs_for| signs_for(address)))
                    .collect();
                break (wallet_info, held);
            }
            drop(wallet_info);
            p2pqkh_active = Some(
                self.platform()
                    .p2pqkh_addresses_active()
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?,
            );
        };
        let account = ChildIndex::new(payment_account)
            .ok()
            .and_then(|index| {
                wallet_info
                    .core_wallet
                    .platform_payment_managed_account_at_index(index)
            })
            .ok_or_else(|| {
                PlatformWalletError::AddressOperation(format!(
                    "no platform payment account at index {payment_account}"
                ))
            })?;

        let candidate_addresses = merge_platform_payment_candidate_addresses(
            account
                .addresses
                .addresses()
                .values()
                .filter_map(|address_info| {
                    PlatformP2PKHAddress::from_address(&address_info.address).ok()
                }),
            account.address_balances.keys().copied(),
        );
        let candidates = candidate_addresses
            .into_iter()
            .filter_map(|p2pkh| {
                let balance = account.address_credit_balance(&p2pkh);
                (balance > 0).then_some((PlatformAddress::P2pkh(p2pkh.to_bytes()), balance))
            })
            .chain(
                p2pqkh_candidates
                    .iter()
                    .map(|(address, balance, _)| (*address, *balance)),
            )
            .collect();
        let p2pqkh_key_types = p2pqkh_candidates
            .into_iter()
            .map(|(address, _, key_type)| (address, key_type))
            .collect();

        plan_shield_inputs_of_key_types(candidates, &p2pqkh_key_types, self.sdk().version())
    }

    /// Return a cached capacity snapshot for shielding from one Platform
    /// Payment account.
    pub async fn shielded_shield_preflight(
        &self,
        payment_account: u32,
    ) -> WalletResult<ShieldedShieldPreflight> {
        Ok(self
            .shielded_shield_plan_for_account(payment_account, ShieldInputKinds::P2pkhOnly, None)
            .await?
            .preflight)
    }

    /// Shield credits from a Platform Payment account into the wallet's shielded pool, with the
    /// resulting note assigned to `shielded_account`'s default Orchard address.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    pub async fn shielded_shield_from_account<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        self.shielded_shield_from_account_within_fee_limit(
            coordinator,
            shielded_account,
            payment_account,
            amount,
            None,
            signer,
            prover,
        )
        .await
    }

    /// [`Self::shielded_shield_from_account`], refused where it would keep more for its fee
    /// than the caller agreed to: `max_fee_credits` is the highest
    /// [`ShieldedShieldPreflight::fee_reserve_credits`] the shield may have, the figure
    /// [`Self::shielded_shield_preflight`] showed. `None` sets no limit.
    ///
    /// The inputs are planned again from the balances the wallet holds when the shield runs. A
    /// plan that changed since the fee was shown (credits arrived on another address, the
    /// network began charging the archive fee) and keeps more than the limit is refused with
    /// [`PlatformWalletError::AddressFeeAboveLimit`] before anything is fetched, signed, proved
    /// or sent.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_within_fee_limit<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        max_fee_credits: Option<Credits>,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            ShieldInputKinds::P2pkhOnly,
            None,
            amount,
            [0u8; 36], // empty memo
            max_fee_credits,
            signer,
            prover,
        )
        .await
    }

    /// Shield credits from a Platform Payment account into a THIRD-PARTY shielded pool: the
    /// resulting note is assigned to `recipient_raw_43` (a raw 43-byte Orchard payment address —
    /// the same shape [`shielded_transfer_to`](Self::shielded_transfer_to) takes) instead of the
    /// wallet's own default address.
    ///
    /// The recipient must actually be a third party: an address this account's own IVK recognizes
    /// (default or any diversified index) is rejected, because its note would be spendable here and
    /// the live `Sent`/`Out` row would diverge from the self-pay row a restore's scan derives.
    /// Self-shields go through
    /// [`shielded_shield_from_account`](Self::shielded_shield_from_account).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_to_recipient<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        self.shielded_shield_from_account_to_recipient_within_fee_limit(
            coordinator,
            shielded_account,
            payment_account,
            recipient_raw_43,
            amount,
            memo,
            None,
            signer,
            prover,
        )
        .await
    }

    /// [`Self::shielded_shield_from_account_to_recipient`], held to `max_fee_credits` as
    /// [`Self::shielded_shield_from_account_within_fee_limit`] holds a shield to it.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_to_recipient_within_fee_limit<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        max_fee_credits: Option<Credits>,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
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
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            ShieldInputKinds::P2pkhOnly,
            Some(recipient),
            amount,
            memo,
            max_fee_credits,
            signer,
            prover,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn shielded_shield_from_account_impl<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        kinds: ShieldInputKinds,
        recipient: Option<grovedb_commitment_tree::PaymentAddress>,
        amount: u64,
        memo: [u8; 36],
        max_fee_credits: Option<Credits>,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        if amount == 0 {
            return Err(
                PlatformWalletError::ShieldedBuildError("amount must be > 0".to_string())
                    .before_dispatch(),
            );
        }

        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let plan = self
            .shielded_shield_plan_for_account(
                payment_account,
                kinds,
                Some(&|address| signer.can_sign_with(address)),
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let inputs = plan.select_inputs(amount)?;
        // Input 0 keeps the plan's whole reserve whichever inputs the amount takes, so that
        // is the most the shield can be charged, and the figure the preflight showed.
        refuse_fee_above_limit(plan.preflight.fee_reserve_credits, max_fee_credits)?;
        // Before the proof is paid for: an operation sent with an unknown outcome may still spend
        // from these addresses, with the nonce the shield would sign.
        self.platform().ensure_no_pending_spend(inputs.keys())?;

        let keyset = {
            let guard = self.shielded().keys.read().await;
            let keys = guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?;
            keys.get(&shielded_account)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedKeyDerivation(format!(
                        "shielded account {shielded_account} not bound"
                    ))
                })?
                .clone()
        };
        // Built at the version the reserve was worked out at, and refused if the network has
        // moved from it: a shield is not priced by a schedule its limit was not held to.
        super::super::shielded::operations::shield_to_at_version(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            shielded_account,
            recipient.as_ref(),
            inputs,
            amount,
            memo,
            signer,
            &prover,
            plan.platform_version,
        )
        .await
    }

    /// Stop retrying one selected identity debit while retaining its unknown
    /// outcome.
    pub async fn abandon_shielded_identity_debit(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> WalletResult<()> {
        let _shield_guard = self.shielded().funding.lock().await;
        coordinator
            .abandon_identity_debit(
                self.wallet_id(),
                account_index,
                activity_id,
                acknowledge_possible_execution,
            )
            .await
    }

    /// Shield credits from one of this wallet's Platform identities straight into
    /// the wallet's shielded pool (`ShieldFromIdentity`, type 21). The note is
    /// assigned to `shielded_account`'s default Orchard address; `identity_id` must
    /// be an identity this wallet manages, and `signer` must hold its TRANSFER key
    /// (typically the same `Signer<IdentityPublicKey>` used for credit transfers).
    ///
    /// The identity is debited `amount` plus the metered fee plus the shielded compute fee. Returns
    /// the proven post-debit balance, which is also applied to the managed identity. Persistence of
    /// this local balance cache is best-effort after broadcast: a storage failure is logged and
    /// does not turn the payment into a retryable failure. Reloading after such a failure can show
    /// the prior cached balance until it is refreshed from Platform. A result proof that is not
    /// this identity's balance proof reports the spend as unconfirmed
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]), as does any failure verdict the proven
    /// identity nonce cannot rule out (do not rebuild on it). The activity row stays pending until
    /// the shielded scan observes the note on-chain; the balance proof alone does not confirm it.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    pub async fn shielded_shield_from_identity<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<Credits>>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        self.shielded_shield_from_identity_impl(
            coordinator,
            shielded_account,
            None,
            identity_id,
            amount,
            [0u8; 36],
            signer,
            prover,
        )
        .await
    }

    /// [`shielded_shield_from_identity`](Self::shielded_shield_from_identity) with
    /// the note paid to a THIRD-PARTY Orchard address (`recipient_raw_43`, same shape
    /// as [`shielded_transfer_to`](Self::shielded_transfer_to)) and an optional memo.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or re-created under the same id,
    /// since it was taken is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator` with [`PlatformWalletError::ShieldedNotBound`],
    /// before anything is read, signed or sent. The call takes the wallet generation's lifecycle
    /// gate itself and holds it until it returns, and takes the wallet's shielded configuration
    /// lock for its binding check, so a caller must hold neither: a removal queued in between would
    /// deadlock it.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_identity_to_recipient<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<Credits>>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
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
        self.shielded_shield_from_identity_impl(
            coordinator,
            shielded_account,
            Some(recipient),
            identity_id,
            amount,
            memo,
            signer,
            prover,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn shielded_shield_from_identity_impl<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        recipient: Option<grovedb_commitment_tree::PaymentAddress>,
        identity_id: &Identifier,
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<Credits>>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        if amount == 0 {
            return Err(
                PlatformWalletError::ShieldedBuildError("amount must be > 0".to_string())
                    .before_dispatch(),
            );
        }

        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let identity = {
            let info = self.ledger().read().await.map_err(|_| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
                .before_dispatch()
            })?;
            info.identity_manager
                .identity(identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };

        let keyset = {
            let guard = self.shielded().keys.read().await;
            let keys = guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?;
            keys.get(&shielded_account)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedKeyDerivation(format!(
                        "shielded account {shielded_account} not bound"
                    ))
                })?
                .clone()
        };
        let (shielded, metadata) = super::super::shielded::operations::shield_from_identity_to(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            shielded_account,
            recipient.as_ref(),
            &identity,
            amount,
            memo,
            signer,
            &prover,
        )
        .await?;
        let Written {
            value: mut new_balance,
            evidence,
        } = shielded;

        {
            let mut state = self.ledger().write().await;
            let managed = state
                .as_mut()
                .ok()
                .and_then(|info| info.identity_manager.managed_identity_mut(identity_id));
            if let Some(managed) = managed {
                new_balance = managed.persist_confirmed_balance(
                    new_balance,
                    BlockTime::from(metadata),
                    self.persister(),
                );
            }
        }

        Ok(Written {
            value: new_balance,
            evidence,
        })
    }
}
