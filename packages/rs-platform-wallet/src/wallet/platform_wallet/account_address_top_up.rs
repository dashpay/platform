//! The top-up of an identity from the platform addresses of an account, the wallet choosing the
//! inputs among its `P2pqkh` addresses as well as its `P2pkh` ones.

use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::prelude::Identifier;
use zeroize::Zeroizing;

use super::PlatformWallet;
use crate::outbox::admission::Arrival;
use crate::wallet::platform_addresses::WithP2pqkhSigner;
use crate::write_evidence::Written;
use crate::WalletResult;

#[cfg(test)]
mod tests;

/// A top-up of an identity from the addresses of an account that the wallet was asked for and has
/// not sent yet, from [`PlatformWallet::begin_top_up_from_account_addresses`], the only place that
/// makes one.
///
/// Every other top-up of the identity from addresses that is recorded from then on counts as an
/// earlier one, also when it has executed and is closed by the time this one is sent. This one is
/// then refused with
/// [`PlatformWalletError::EarlierOperationExecuted`](crate::PlatformWalletError::EarlierOperationExecuted).
///
/// It holds up no other call. Dropped, it has sent nothing and leaves nothing behind.
#[must_use = "a top-up that was begun is not sent yet"]
pub struct BegunAddressTopUp {
    wallet: PlatformWallet,
    arrival: Arrival,
    identity_id: Identifier,
    account_index: u32,
    amount: Credits,
    fee_reserve: Option<Credits>,
}

impl PlatformWallet {
    /// Begin the top-up [`Self::top_up_identity_from_account_addresses`] sends, without waiting for
    /// anything: the first step of a host that has to read the recovery phrase before it can send
    /// one ([`BegunAddressTopUp`]).
    ///
    /// # Errors
    /// [`PlatformWalletError::PendingOperationStore`](crate::PlatformWalletError::PendingOperationStore),
    /// as not sent, when the wallet's earlier operations could not be read.
    pub fn begin_top_up_from_account_addresses(
        &self,
        identity_id: &Identifier,
        account_index: u32,
        amount: Credits,
        fee_reserve: Option<Credits>,
    ) -> WalletResult<BegunAddressTopUp> {
        Ok(BegunAddressTopUp {
            wallet: self.clone(),
            arrival: self.begin_top_up(identity_id)?,
            identity_id: *identity_id,
            account_index,
            amount,
            fee_reserve,
        })
    }
}

impl BegunAddressTopUp {
    /// Whether the top-up needs the wallet's seed:
    /// [`identity_funding_needs_p2pqkh_seed`](crate::wallet::platform_addresses::PlatformAddressWallet::identity_funding_needs_p2pqkh_seed)
    /// of its account.
    ///
    /// # Errors
    /// Those named there, all of them refusals before anything was sent.
    pub async fn needs_p2pqkh_seed(&self) -> WalletResult<bool> {
        self.wallet
            .platform()
            .identity_funding_needs_p2pqkh_seed(self.account_index)
            .await
    }

    /// Send the top-up, signing for the wallet's `P2pqkh` addresses with keys derived from its
    /// BIP39 `seed` and for every other address with `other`. `seed` is `None` when
    /// [`Self::needs_p2pqkh_seed`] says the top-up needs none: `other` then signs alone, as in
    /// [`PlatformWallet::top_up_identity_from_account_addresses`].
    ///
    /// With a seed the candidates are the account's `P2pkh` addresses `other` signs for and
    /// the `P2pqkh` addresses the wallet holds. The first input in canonical address order, in
    /// which `P2pkh` addresses sort before `P2pqkh` ones, pays the fee and keeps the fee reserve.
    ///
    /// Returns the identity's new credit balance with what the wait for the top-up established
    /// ([`WriteStep::IdentityTopUpFromAddresses`](crate::WriteStep::IdentityTopUpFromAddresses)).
    /// The new balances of the `P2pqkh` addresses
    /// spent from are recorded by then
    /// ([`p2pqkh_addresses`](crate::wallet::platform_addresses::PlatformAddressWallet::p2pqkh_addresses)).
    ///
    /// # Errors
    /// Those of [`PlatformWallet::top_up_identity_from_account_addresses`] and, before anything is
    /// asked of the network or of `other`, those of
    /// [`p2pqkh_signer`](crate::wallet::platform_addresses::PlatformAddressWallet::p2pqkh_signer):
    /// a `seed` that is not this wallet's among them.
    pub async fn send_with_p2pqkh_seed<S>(
        self,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
    {
        let Some(seed) = seed else {
            return self.send(other, settings).await;
        };
        let p2pqkh = self.wallet.platform().p2pqkh_signer(&seed).await?;
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.send(&signer, settings).await
    }

    async fn send<S>(
        self,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
    {
        self.wallet
            .top_up_begun(
                self.arrival,
                &self.identity_id,
                self.account_index,
                self.amount,
                self.fee_reserve,
                address_signer,
                settings,
            )
            .await
    }

    /// Leave behind what this top-up does when it runs to its end: a record that executed and is
    /// closed. Nothing is signed or sent.
    #[cfg(any(test, feature = "test-utils"))]
    pub async fn execute_for_test(self) {
        self.wallet.execute_arrived_for_test(self.arrival).await;
    }
}
