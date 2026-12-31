//! Shielding from the `P2pqkh` addresses of a Platform payment account as well as its `P2pkh`
//! ones, signed with keys derived from the wallet's seed.

use std::sync::Arc;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::shielded::builder::OrchardProver;
use grovedb_commitment_tree::PaymentAddress;
use zeroize::Zeroizing;

use super::{PlatformWallet, ShieldInputKinds, ShieldedShieldPreflight};
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::WithP2pqkhSigner;
use crate::wallet::shielded::NetworkShieldedCoordinator;
use crate::write_evidence::Written;

impl PlatformWallet {
    /// [`Self::shielded_shield_preflight`] with the `P2pqkh` addresses the wallet holds in
    /// `payment_account` counted beside its `P2pkh` ones: the capacity of
    /// [`Self::shielded_shield_from_account_with_p2pqkh_seed`] and
    /// [`Self::shielded_shield_from_account_to_recipient_with_p2pqkh_seed`]. It needs no seed,
    /// since the wallet knows which `P2pqkh` addresses its seed signs for. Nothing is signed,
    /// proved or sent.
    ///
    /// A `P2pqkh` address counts with the credits the last proof for it showed; one no proof
    /// has spoken for yet counts for nothing, so sync the balances first. While the network
    /// does not have the address type, or this SDK is pinned below it, none counts and the
    /// answer is that of [`Self::shielded_shield_preflight`].
    ///
    /// The plan is the one [`Self::shielded_shield_preflight`] makes, over both kinds of
    /// address: they are taken in address order, in which `P2pkh` addresses come first, each
    /// while it pays for its own bytes, the fee payer keeps the reserve, and the shield stays
    /// within the inputs and the bytes one transition takes. `fee_reserve_credits` includes
    /// the archive fee of the shield from all its inputs, budgeted with the largest
    /// post-quantum witness.
    ///
    /// # Errors
    /// Those of [`Self::shielded_shield_preflight`], and the SDK's error when the account
    /// holds a funded `P2pqkh` address, nothing shows the network's protocol version yet and
    /// asking it failed.
    pub async fn shielded_shield_preflight_with_held_p2pqkh(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldPreflight, PlatformWalletError> {
        Ok(self
            .shielded_shield_plan_for_account(
                payment_account,
                ShieldInputKinds::WithHeldP2pqkh,
                None,
            )
            .await?
            .preflight)
    }

    /// [`Self::shielded_shield_from_account`], spending from the `P2pqkh` addresses the wallet
    /// holds in `payment_account` as well as its `P2pkh` ones. The `P2pqkh` inputs are signed
    /// with keys derived from the wallet's BIP39 `seed`, every other input by `other`.
    ///
    /// `seed` is `None` when
    /// [`shield_needs_p2pqkh_seed`](crate::wallet::platform_addresses::PlatformAddressWallet::shield_needs_p2pqkh_seed)
    /// says the shield needs none; the shield then chooses among the `P2pkh` addresses alone,
    /// as [`Self::shielded_shield_from_account`] does.
    /// [`Self::shielded_shield_preflight_with_held_p2pqkh`] gives the most it shields.
    ///
    /// The inputs are chosen from the balances the wallet holds, and the wallet does not
    /// record what a shield leaves on them: sync the balances after it.
    ///
    /// # Errors
    /// Those of [`Self::shielded_shield_from_account`], and before anything is read, proved
    /// or sent ([`PlatformWalletError::RefusedBeforeDispatch`] or a `NotSent` error):
    /// [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet, and
    /// [`PlatformWalletError::WalletRemovedBeforeSend`] when the wallet is no longer the one
    /// registered under its id.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_with_p2pqkh_seed<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<Written<()>, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        self.shielded_shield_from_account_with_p2pqkh_seed_within_fee_limit(
            coordinator,
            shielded_account,
            payment_account,
            amount,
            None,
            seed,
            other,
            prover,
        )
        .await
    }

    /// [`Self::shielded_shield_from_account_with_p2pqkh_seed`], held to `max_fee_credits` as
    /// [`Self::shielded_shield_from_account_within_fee_limit`] holds a shield to it: the
    /// highest [`ShieldedShieldPreflight::fee_reserve_credits`] the shield may have, the
    /// figure [`Self::shielded_shield_preflight_with_held_p2pqkh`] showed.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_with_p2pqkh_seed_within_fee_limit<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        max_fee_credits: Option<Credits>,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<Written<()>, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        self.shield_from_account_with_p2pqkh_seed(
            coordinator,
            shielded_account,
            payment_account,
            None,
            amount,
            [0u8; 36], // empty memo
            max_fee_credits,
            seed,
            other,
            prover,
        )
        .await
    }

    /// [`Self::shielded_shield_from_account_to_recipient`], spending from the `P2pqkh`
    /// addresses the wallet holds in `payment_account` as well as its `P2pkh` ones, as
    /// [`Self::shielded_shield_from_account_with_p2pqkh_seed`] does.
    ///
    /// # Errors
    /// Those of [`Self::shielded_shield_from_account_to_recipient`] and of
    /// [`Self::shielded_shield_from_account_with_p2pqkh_seed`].
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_to_recipient_with_p2pqkh_seed<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<Written<()>, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        self.shielded_shield_from_account_to_recipient_with_p2pqkh_seed_within_fee_limit(
            coordinator,
            shielded_account,
            payment_account,
            recipient_raw_43,
            amount,
            memo,
            None,
            seed,
            other,
            prover,
        )
        .await
    }

    /// [`Self::shielded_shield_from_account_to_recipient_with_p2pqkh_seed`], held to
    /// `max_fee_credits` as [`Self::shielded_shield_from_account_with_p2pqkh_seed_within_fee_limit`]
    /// holds a shield to it.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_to_recipient_with_p2pqkh_seed_within_fee_limit<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        max_fee_credits: Option<Credits>,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<Written<()>, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let recipient = Option::<PaymentAddress>::from(PaymentAddress::from_raw_address_bytes(
            recipient_raw_43,
        ))
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
            .before_dispatch()
        })?;
        self.shield_from_account_with_p2pqkh_seed(
            coordinator,
            shielded_account,
            payment_account,
            Some(recipient),
            amount,
            memo,
            max_fee_credits,
            seed,
            other,
            prover,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn shield_from_account_with_p2pqkh_seed<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient: Option<PaymentAddress>,
        amount: u64,
        memo: [u8; 36],
        max_fee_credits: Option<Credits>,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<Written<()>, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let Some(seed) = seed else {
            return self
                .shielded_shield_from_account_impl(
                    coordinator,
                    shielded_account,
                    payment_account,
                    ShieldInputKinds::P2pkhOnly,
                    recipient,
                    amount,
                    memo,
                    max_fee_credits,
                    other,
                    prover,
                )
                .await;
        };
        let p2pqkh = self.platform().p2pqkh_signer(&seed).await?;
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            ShieldInputKinds::WithHeldP2pqkh,
            recipient,
            amount,
            memo,
            max_fee_credits,
            &signer,
            prover,
        )
        .await
    }
}

#[cfg(test)]
mod tests;
