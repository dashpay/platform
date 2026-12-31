//! The registration of an identity funded from the platform addresses of an account, the
//! wallet choosing the inputs among its `P2pqkh` addresses as well as its `P2pkh` ones.

use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use zeroize::Zeroizing;

use super::PlatformWallet;
use crate::wallet::identity::network::IdentityFundingInputs;
use crate::wallet::platform_addresses::WithP2pqkhSigner;
use crate::write_evidence::Written;
use crate::WalletResult;

#[cfg(test)]
mod tests;

impl PlatformWallet {
    /// [`Self::register_from_addresses`] with [`IdentityFundingInputs::Auto`] and no change
    /// output, signing for the wallet's `P2pqkh` addresses with keys derived from its BIP39
    /// `seed` and for every other address with `other`. `seed` is `None` when
    /// [`identity_funding_needs_p2pqkh_seed`](crate::wallet::platform_addresses::PlatformAddressWallet::identity_funding_needs_p2pqkh_seed)
    /// says the registration needs none: `other` then signs alone, as there.
    ///
    /// With a seed the candidates are the account's `P2pkh` addresses `other` signs for and
    /// the `P2pqkh` addresses the wallet holds. The inputs give the new identity `amount`
    /// credits, and the first of them in canonical address order, in which `P2pkh` addresses
    /// sort before `P2pqkh` ones, pays the fee from what it keeps on top.
    ///
    /// Returns the registered identity with what the wait for the identity create established
    /// ([`WriteStep::IdentityCreateFromAddresses`](crate::WriteStep::IdentityCreateFromAddresses)).
    /// The new balances of the `P2pqkh` addresses spent from
    /// are recorded by then
    /// ([`p2pqkh_addresses`](crate::wallet::platform_addresses::PlatformAddressWallet::p2pqkh_addresses)).
    ///
    /// # Errors
    /// Those of [`Self::register_from_addresses`] and, before anything is asked of the network
    /// or of either signer, those of
    /// [`p2pqkh_signer`](crate::wallet::platform_addresses::PlatformAddressWallet::p2pqkh_signer):
    /// a `seed` that is not this wallet's among them.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_from_account_addresses_with_p2pqkh_seed<IS, AS>(
        &self,
        identity: &Identity,
        account_index: u32,
        amount: Credits,
        identity_index: u32,
        seed: Option<Zeroizing<[u8; 64]>>,
        identity_signer: &IS,
        other: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Identity>>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        let inputs = IdentityFundingInputs::Auto {
            account_index,
            amount,
        };
        let Some(seed) = seed else {
            return self
                .register_from_addresses(
                    identity,
                    inputs,
                    None,
                    identity_index,
                    identity_signer,
                    other,
                    settings,
                )
                .await;
        };
        let p2pqkh = match self.platform().p2pqkh_signer(&seed).await {
            Ok(p2pqkh) => p2pqkh,
            Err(error) => {
                let refused = Err(error);
                // Nothing was sent: the slot a provisioning holds is given back.
                self.identity()
                    .settle_identity_slot(identity_index, &refused);
                return refused;
            }
        };
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.register_from_addresses(
            identity,
            inputs,
            None,
            identity_index,
            identity_signer,
            &signer,
            settings,
        )
        .await
    }
}
