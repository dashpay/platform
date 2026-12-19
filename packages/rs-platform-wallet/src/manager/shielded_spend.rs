use super::PlatformWalletManager;
use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::note_selection::{ShieldedSpendAmount, ShieldedSpendPlan};
use crate::WalletResult;

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Plan a withdrawal using the destination Core script and this wallet's bound notes.
    pub async fn shielded_plan_withdrawal(
        &self,
        wallet_id: &WalletId,
        account: u32,
        to_core_address: &str,
        amount: ShieldedSpendAmount,
        core_fee_per_byte: u32,
    ) -> WalletResult<ShieldedSpendPlan> {
        let wallet = self.get_wallet(wallet_id).await.ok_or_else(|| {
            PlatformWalletError::WalletNotFound(hex::encode(wallet_id)).before_dispatch()
        })?;
        let coordinator = self
            .shielded_coordinator()
            .await
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        wallet
            .shielded_plan_withdrawal(
                &coordinator,
                account,
                to_core_address,
                amount,
                core_fee_per_byte,
            )
            .await
    }
}
