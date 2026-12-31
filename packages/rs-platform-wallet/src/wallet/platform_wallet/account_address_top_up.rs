//! The top-up of an identity from the platform addresses of an account, the wallet choosing the
//! inputs among its `P2pqkh` addresses as well as its `P2pkh` ones.

use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::prelude::Identifier;
use zeroize::Zeroizing;

use super::PlatformWallet;
use crate::wallet::platform_addresses::WithP2pqkhSigner;
use crate::write_evidence::Written;
use crate::WalletResult;

#[cfg(test)]
mod tests;

impl PlatformWallet {
    /// [`Self::top_up_identity_from_account_addresses`], signing for the wallet's `P2pqkh`
    /// addresses with keys derived from its BIP39 `seed` and for every other address with
    /// `other`. `seed` is `None` when
    /// [`identity_funding_needs_p2pqkh_seed`](crate::wallet::platform_addresses::PlatformAddressWallet::identity_funding_needs_p2pqkh_seed)
    /// says the top-up needs none: `other` then signs alone, as there.
    ///
    /// With a seed the candidates are the account's `P2pkh` addresses `other` signs for and
    /// the `P2pqkh` addresses the wallet holds. The first input in canonical address order, in
    /// which `P2pkh` addresses sort before `P2pqkh` ones, pays the fee and keeps `fee_reserve`.
    ///
    /// Returns the identity's new credit balance with what the wait for the top-up established
    /// ([`WriteStep::IdentityTopUpFromAddresses`](crate::WriteStep::IdentityTopUpFromAddresses)).
    /// The new balances of the `P2pqkh` addresses
    /// spent from are recorded by then
    /// ([`p2pqkh_addresses`](crate::wallet::platform_addresses::PlatformAddressWallet::p2pqkh_addresses)).
    ///
    /// # Errors
    /// Those of [`Self::top_up_identity_from_account_addresses`] and, before anything is asked
    /// of the network or of `other`, those of
    /// [`p2pqkh_signer`](crate::wallet::platform_addresses::PlatformAddressWallet::p2pqkh_signer):
    /// a `seed` that is not this wallet's among them.
    #[allow(clippy::too_many_arguments)]
    pub async fn top_up_identity_from_account_addresses_with_p2pqkh_seed<S>(
        &self,
        identity_id: &Identifier,
        account_index: u32,
        amount: Credits,
        fee_reserve: Option<Credits>,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
    {
        let Some(seed) = seed else {
            return self
                .top_up_identity_from_account_addresses(
                    identity_id,
                    account_index,
                    amount,
                    fee_reserve,
                    other,
                    settings,
                )
                .await;
        };
        let arrival = self.begin_top_up(identity_id)?;
        let p2pqkh = self.platform().p2pqkh_signer(&seed).await?;
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.top_up_begun(
            arrival,
            identity_id,
            account_index,
            amount,
            fee_reserve,
            &signer,
            settings,
        )
        .await
    }
}
