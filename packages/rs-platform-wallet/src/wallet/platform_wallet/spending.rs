use super::{check_recipient_hrp, PlatformWallet, ShieldedSpendAdmission};
use crate::error::PlatformWalletError;
use crate::wallet::shielded::note_selection::ensure_positive_amount;
use crate::wallet::shielded::operations::{
    token_purchase_from_pool, token_shielded_transfer, token_unshield,
    ShieldedTokenPurchaseOutcome, ShieldedTokenSpendOutcome,
};
use crate::wallet::shielded::{operations, NetworkShieldedCoordinator, OrchardKeySet};
use crate::BlockTime;
use dpp::address_funds::OrchardAddress;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::TokenContractPosition;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::shielded::builder::OrchardProver;
use std::future::Future;
use std::sync::Arc;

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
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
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
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
        })?;
        operations::transfer_once_claimed(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            keyset,
            account,
            &recipient,
            amount,
            memo,
            &prover,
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
    pub async fn shielded_unshield_to<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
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
        operations::unshield(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            &to,
            amount,
            &prover,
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
    pub async fn shielded_identity_top_up_from_pool<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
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
        let (mut proven_balance, metadata) = operations::identity_top_up_from_pool_with_metadata(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            *identity_id,
            amount,
            &prover,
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
    /// sync finds the note ([`crate::wallet::shielded::token_pool`]). `seed` supplies the transient spend authority (see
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
        let ShieldedSpendAdmission {
            _lifecycle,
            _operation,
        } = self.admit_current_generation(coordinator).await?;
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
        let ShieldedSpendAdmission {
            _lifecycle,
            _operation,
        } = self.admit_current_generation(coordinator).await?;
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
    pub async fn shielded_withdraw_to<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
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
        operations::withdraw(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            &parsed,
            amount,
            core_fee_per_byte,
            &prover,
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
    /// exists on chain, so the next sync heals the local row. Returns the new identity's id.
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
        coordinator: &Arc<NetworkShieldedCoordinator>,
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
        P: OrchardProver,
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
            operations::identity_create_from_shielded_pool(
                &self.core().sdk,
                coordinator.store(),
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
        // The broadcast already succeeded; a registration failure here (e.g. the slot is already
        // occupied locally) is logged and swallowed rather than surfaced as an error, since the
        // identity exists on chain and the next sync heals the local view.
        {
            let mut wm = self.wallet_manager().write().await;
            match wm.get_wallet_info_mut(&self.wallet_id()) {
                Some(info) => {
                    if let Err(e) = info.identity_manager.add_identity(
                        identity,
                        identity_index,
                        self.wallet_id(),
                        self.persister(),
                    ) {
                        tracing::warn!(
                            identity_index,
                            error = %e,
                            "IdentityCreateFromShieldedPool broadcast succeeded but registering the \
                             identity in the local manager failed; the on-chain identity exists and \
                             the next sync will heal the local row"
                        );
                    }
                }
                None => {
                    tracing::warn!(
                        identity_index,
                        "IdentityCreateFromShieldedPool broadcast succeeded but the wallet info was \
                         not found in the manager; skipping local registration (heals on next sync)"
                    );
                }
            }
        }

        Ok(identity_id)
    }
}
