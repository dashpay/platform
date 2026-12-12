use super::{plan_shield_inputs, PlatformWallet, ShieldedShieldInputPlan, ShieldedShieldPreflight};
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::merge_platform_payment_candidate_addresses;
use crate::wallet::shielded::operations::shield_fee_reserve_credits;
use crate::wallet::shielded::{operations, NetworkShieldedCoordinator};
use crate::BlockTime;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::shielded::builder::OrchardProver;
use key_wallet::PlatformP2PKHAddress;
use std::sync::Arc;

impl PlatformWallet {
    async fn shielded_shield_plan_for_account(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
        let wallet_info = self.core().read_info_by_id().await?;
        let account = wallet_info
            .core_wallet
            .platform_payment_managed_account_at_index(payment_account)
            .ok_or_else(|| {
                PlatformWalletError::AddressOperation(format!(
                    "no platform payment account at index {payment_account}"
                ))
            })?;

        let candidate_addresses = merge_platform_payment_candidate_addresses(
            account
                .addresses
                .addresses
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
            .collect();

        let platform_version = self.sdk().version();
        let state_transition_version = &platform_version.dpp.state_transitions;
        plan_shield_inputs(
            candidates,
            shield_fee_reserve_credits(platform_version)?,
            state_transition_version.address_funds.min_input_amount,
            usize::from(state_transition_version.max_address_inputs),
        )
    }

    /// Return a cached capacity snapshot for shielding from one Platform
    /// Payment account.
    pub async fn shielded_shield_preflight(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldPreflight, PlatformWalletError> {
        Ok(self
            .shielded_shield_plan_for_account(payment_account)
            .await?
            .preflight)
    }

    /// Shield credits from a Platform Payment account into the
    /// wallet's shielded pool, with the resulting note assigned
    /// to `shielded_account`'s default Orchard address.
    ///
    /// Returns `ShieldedNotBound` if no shielded sub-wallet is
    /// bound, `AddressOperation` if the platform-payment account
    /// at `payment_account` doesn't exist, or
    /// `PlatformShieldCapacityExceeded` if the selected Platform-address set
    /// can't cover `amount` plus the fee reserve.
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
    pub async fn shielded_shield_from_account<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            None,
            amount,
            [0u8; 36], // empty memo
            signer,
            prover,
        )
        .await
    }

    /// Shield credits from a Platform Payment account into a THIRD-PARTY
    /// shielded pool: the resulting note is assigned to
    /// `recipient_raw_43` (a raw 43-byte Orchard payment address — the
    /// same shape [`shielded_transfer_to`](Self::shielded_transfer_to)
    /// takes) instead of the wallet's own default address. Input
    /// selection, fees, and error shapes are identical to
    /// [`shielded_shield_from_account`](Self::shielded_shield_from_account);
    /// the wallet still needs a bound shielded sub-wallet at
    /// `shielded_account` because the send is OVK-encrypted to (and its
    /// activity recorded under) that account — which is how the scan
    /// later recovers it as outgoing history.
    ///
    /// The recipient must actually be a third party: an address this
    /// account's own IVK recognizes (default or any diversified index)
    /// is rejected, because its note would be spendable here and the
    /// live `Sent`/`Out` row would diverge from the self-pay row a
    /// restore's scan derives. Self-shields go through
    /// [`shielded_shield_from_account`](Self::shielded_shield_from_account).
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
    pub async fn shielded_shield_from_account_to_recipient<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let recipient = Option::<grovedb_commitment_tree::PaymentAddress>::from(
            grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(recipient_raw_43),
        )
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
        })?;
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            Some(recipient),
            amount,
            memo,
            signer,
            prover,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn shielded_shield_from_account_impl<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient: Option<grovedb_commitment_tree::PaymentAddress>,
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }

        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let inputs = self
            .shielded_shield_plan_for_account(payment_account)
            .await?
            .select_inputs(amount)?;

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
        operations::shield_to(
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
        )
        .await
    }

    /// Stop retrying one selected identity debit while retaining its unknown
    /// outcome. Requires explicit acknowledgement that it may already have
    /// executed or may execute later; this does not cancel the signed payment.
    pub async fn abandon_shielded_identity_debit(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> Result<(), PlatformWalletError> {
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
    /// The identity is debited `amount` plus the metered fee plus the shielded
    /// compute fee. Returns the proven post-debit balance, which is also applied
    /// to the managed identity. Persistence of this local balance cache is
    /// best-effort after broadcast: a storage failure is logged and does not
    /// turn the payment into a retryable failure. Reloading after such a failure
    /// can show the prior cached balance until it is refreshed from Platform.
    /// A result proof that is not this identity's balance proof reports the
    /// spend as unconfirmed
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]), as does any failure
    /// verdict the proven identity nonce cannot rule out (do not rebuild on it).
    /// The activity row stays pending until the shielded scan observes the note
    /// on-chain; the balance proof alone does not confirm it.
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
    pub async fn shielded_shield_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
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
    /// An address this account's own IVK recognizes is rejected; self-shields use the
    /// entry point without a recipient.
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
    pub async fn shielded_shield_from_identity_to_recipient<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let recipient = Option::<grovedb_commitment_tree::PaymentAddress>::from(
            grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(recipient_raw_43),
        )
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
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
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        recipient: Option<grovedb_commitment_tree::PaymentAddress>,
        identity_id: &Identifier,
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }

        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let identity = {
            let wm = self.wallet_manager().read().await;
            let info = wm.get_wallet_info(&self.wallet_id()).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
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
        let (mut new_balance, metadata) = operations::shield_from_identity_to(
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

        {
            let mut wm = self.wallet_manager().write().await;
            let managed = wm
                .get_wallet_info_mut(&self.wallet_id())
                .and_then(|info| info.identity_manager.managed_identity_mut(identity_id));
            if let Some(managed) = managed {
                new_balance = managed.persist_confirmed_balance(
                    new_balance,
                    BlockTime::from(metadata),
                    self.persister(),
                );
            }
        }

        Ok(new_balance)
    }
}
