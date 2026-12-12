//! Sending a shielded tip from one of the manager's wallets, and requesting
//! a shielded sync once the tip may have reached the network.

use dpp::prelude::Identifier;
use dpp::shielded::builder::OrchardProver;

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::ShieldedOpContext;
use crate::manager::PlatformWalletManager;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::{ShieldedTipAdmission, ShieldedTipRecipient, ShieldedTipSource};

const LABEL: &str = "shielded tip";

/// Owned handle holding what a shielded tip needs from the manager so proving
/// runs without holding the manager.
pub struct ShieldedTipSender {
    ctx: ShieldedOpContext,
}

impl ShieldedTipSender {
    /// Admit one tip from the wallet before resolving the seed.
    pub fn admit(&self) -> Result<ShieldedTipAdmission, PlatformWalletError> {
        self.ctx.wallet.admit_shielded_tip()
    }

    /// Send the tip and request a background shielded sync if the send may have
    /// reached the network unconfirmed.
    #[allow(clippy::too_many_arguments)]
    pub async fn send<P: OrchardProver>(
        &self,
        admission: ShieldedTipAdmission,
        seed: &[u8],
        source: ShieldedTipSource,
        username: &str,
        expected_recipient: &ShieldedTipRecipient,
        expected_identity: Option<&Identifier>,
        amount: u64,
        memo: [u8; 36],
        prover: P,
    ) -> Result<(), PlatformWalletError> {
        self.ctx
            .run_and_sync_if(
                LABEL,
                self.ctx.wallet.send_shielded_tip(
                    admission,
                    &self.ctx.coordinator,
                    seed,
                    source,
                    username,
                    expected_recipient,
                    expected_identity,
                    amount,
                    memo,
                    prover,
                ),
                tip_needs_shielded_sync,
            )
            .await
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Build a [`ShieldedTipSender`] for `wallet_id`.
    pub async fn shielded_tip_sender(
        &self,
        wallet_id: &WalletId,
    ) -> Result<ShieldedTipSender, PlatformWalletError> {
        Ok(ShieldedTipSender {
            ctx: self.shielded_op_context(wallet_id).await?,
        })
    }
}

fn tip_needs_shielded_sync(result: &Result<(), PlatformWalletError>) -> bool {
    matches!(
        result,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_request_a_sync_only_for_a_tip_that_may_have_left_the_wallet() {
        assert!(tip_needs_shielded_sync(&Err(
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "transfer",
                reason: "result wait timed out".to_string(),
            }
        )));
        for settled in [
            Ok(()),
            Err(PlatformWalletError::ShieldedTipPending),
            Err(PlatformWalletError::ShieldedBroadcastFailed(
                "no address".to_string(),
            )),
        ] {
            assert!(!tip_needs_shielded_sync(&settled), "{settled:?}");
        }
    }
}
