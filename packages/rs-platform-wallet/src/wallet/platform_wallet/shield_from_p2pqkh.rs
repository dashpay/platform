//! What a shield from the `P2pqkh` addresses of a Platform payment account as well as its `P2pkh`
//! ones can take.

use super::{PlatformWallet, ShieldInputKinds, ShieldedShieldPreflight};
use crate::error::PlatformWalletError;

impl PlatformWallet {
    /// [`Self::shielded_shield_preflight`] with the `P2pqkh` addresses the wallet holds in
    /// `payment_account` counted beside its `P2pkh` ones: the capacity of a shield sent with the
    /// wallet's seed ([`BegunAddressShield`](super::BegunAddressShield)). It needs no seed, since
    /// the wallet knows which `P2pqkh` addresses its seed signs for. Nothing is signed, proved or
    /// sent.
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
}

#[cfg(test)]
mod tests;
