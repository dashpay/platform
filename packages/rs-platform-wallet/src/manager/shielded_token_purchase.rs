//! Shielded token pool operations (purchase, transfer, unshield, shield,
//! purchase-to-pool, mint-to-pool, preview) and background shielded sync
//! trigger once an operation may have reached the network.

use dpp::address_funds::OrchardAddress;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::TokenContractPosition;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::shielded::builder::OrchardProver;
use dpp::tokens::calculate_token_id;

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::ShieldedOpContext;
use crate::manager::PlatformWalletManager;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::operations::token_pool_spend_preview_for;
use crate::wallet::shielded::{
    ShieldedTokenPoolWatch, ShieldedTokenPurchaseOutcome, ShieldedTokenSpendOutcome,
    ShieldedTokenSpendPreview, SubwalletId, TokenPoolSpendKind,
};

const LABEL: &str = "shielded token purchase";

/// Owned handle holding what shielded token pool operations need from the
/// manager so proving runs without holding the manager.
pub struct ShieldedTokenPurchaser {
    ctx: ShieldedOpContext,
}

macro_rules! delegate_token_op {
    (
        $wallet_method:ident, $pred:ident;
        $(#[$meta:meta])*
        pub async fn $name:ident < $($gen:ident $(: $bound:path)?),+ > (
            &self,
            $($arg:ident : $arg_ty:ty),* $(,)?
        ) -> Result<$ret:ty, PlatformWalletError>
        $(where $($where_clause:tt)*)?
    ) => {
        $(#[$meta])*
        #[allow(clippy::too_many_arguments)]
        pub async fn $name<$($gen $(: $bound)?),+>(
            &self,
            $($arg: $arg_ty),*
        ) -> Result<$ret, PlatformWalletError>
        $(where $($where_clause)*)?
        {
            self.ctx
                .run_and_sync_if(
                    LABEL,
                    self.ctx.wallet.$wallet_method(&self.ctx.coordinator, $($arg),*),
                    $pred,
                )
                .await
        }
    };
}

impl ShieldedTokenPurchaser {
    /// Buy `token_count` tokens from `account`'s shielded credit notes,
    /// recording the token's pool watch first and requesting a shielded sync
    /// if the purchase may be on the network.
    #[allow(clippy::too_many_arguments)]
    pub async fn purchase<P: OrchardProver>(
        &self,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        token_count: TokenAmount,
        total_agreed_price: Credits,
        prover: P,
    ) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from(calculate_token_id(
                &data_contract_id.to_buffer(),
                token_contract_position,
            )),
            data_contract_id: *data_contract_id,
            token_contract_position,
        };
        self.ctx
            .coordinator
            .record_token_pool_watch(self.ctx.wallet.wallet_id(), watch)
            .await?;
        self.ctx
            .run_and_sync_if(
                LABEL,
                self.ctx.wallet.shielded_token_purchase_from_pool(
                    &self.ctx.coordinator,
                    seed,
                    account,
                    data_contract_id,
                    token_contract_position,
                    token_count,
                    total_agreed_price,
                    prover,
                ),
                purchase_needs_shielded_sync,
            )
            .await
    }

    delegate_token_op!(
        shielded_token_transfer, spend_needs_shielded_sync;
        /// Transfer `amount` of a shielded pool token to `recipient`, paying the
        /// fee from `account`'s credit pool notes.
        pub async fn transfer<P: OrchardProver>(
            &self,
            seed: &[u8],
            account: u32,
            data_contract_id: &Identifier,
            token_contract_position: TokenContractPosition,
            recipient: &OrchardAddress,
            amount: TokenAmount,
            prover: P,
        ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    );

    delegate_token_op!(
        shielded_token_transfer_from_identity, spend_needs_shielded_sync;
        /// Transfer `amount` of a shielded pool token to `recipient` in a batch
        /// signed and paid for in credits by `identity_id`.
        pub async fn transfer_from_identity<S, P>(
            &self,
            seed: &[u8],
            account: u32,
            identity_id: &Identifier,
            data_contract_id: &Identifier,
            token_contract_position: TokenContractPosition,
            recipient: &OrchardAddress,
            amount: TokenAmount,
            signer: &S,
            prover: P,
        ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
        where S: Signer<IdentityPublicKey> + Send + Sync, P: OrchardProver
    );

    delegate_token_op!(
        shielded_token_unshield, spend_needs_shielded_sync;
        /// Unshield `amount` of a shielded pool token into `recipient_id`'s
        /// transparent token balance.
        pub async fn unshield<P: OrchardProver>(
            &self,
            seed: &[u8],
            account: u32,
            data_contract_id: &Identifier,
            token_contract_position: TokenContractPosition,
            recipient_id: &Identifier,
            amount: TokenAmount,
            prover: P,
        ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    );

    delegate_token_op!(
        shielded_token_shield_from_identity, deposit_needs_shielded_sync;
        /// Shield `amount` of `identity_id`'s token balance into the token's
        /// shielded pool for `account`.
        pub async fn shield_from_identity<S, P>(
            &self,
            account: u32,
            identity_id: &Identifier,
            data_contract_id: &Identifier,
            token_contract_position: TokenContractPosition,
            amount: TokenAmount,
            signer: &S,
            prover: P,
        ) -> Result<TokenAmount, PlatformWalletError>
        where S: Signer<IdentityPublicKey> + Send + Sync, P: OrchardProver
    );

    delegate_token_op!(
        shielded_token_purchase_to_pool_from_identity, deposit_needs_shielded_sync;
        /// Buy `token_count` tokens for `identity_id`'s credits directly into the
        /// token's shielded pool for `account`.
        pub async fn purchase_to_pool_from_identity<S, P>(
            &self,
            account: u32,
            identity_id: &Identifier,
            data_contract_id: &Identifier,
            token_contract_position: TokenContractPosition,
            token_count: TokenAmount,
            total_agreed_price: Credits,
            signer: &S,
            prover: P,
        ) -> Result<(), PlatformWalletError>
        where S: Signer<IdentityPublicKey> + Send + Sync, P: OrchardProver
    );

    delegate_token_op!(
        shielded_token_mint_to_pool_from_identity, deposit_needs_shielded_sync;
        /// Mint `amount` tokens signed by `identity_id` directly into the token's
        /// shielded pool for `account`.
        pub async fn mint_to_pool_from_identity<S, P>(
            &self,
            account: u32,
            identity_id: &Identifier,
            data_contract_id: &Identifier,
            token_contract_position: TokenContractPosition,
            amount: TokenAmount,
            public_note: Option<String>,
            signer: &S,
            prover: P,
        ) -> Result<(), PlatformWalletError>
        where S: Signer<IdentityPublicKey> + Send + Sync, P: OrchardProver
    );

    /// Preview a token pool spend from local state without reserving notes.
    pub async fn preview_spend(
        &self,
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        kind: TokenPoolSpendKind,
        amount: TokenAmount,
    ) -> Result<ShieldedTokenSpendPreview, PlatformWalletError> {
        token_pool_spend_preview_for(
            self.ctx.wallet.sdk(),
            self.ctx.coordinator.store(),
            SubwalletId::new(self.ctx.wallet.wallet_id(), account),
            Identifier::from(calculate_token_id(
                &data_contract_id.to_buffer(),
                token_contract_position,
            )),
            kind,
            amount,
        )
        .await
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Build a [`ShieldedTokenPurchaser`] for `wallet_id`.
    pub async fn shielded_token_purchaser(
        &self,
        wallet_id: &WalletId,
    ) -> Result<ShieldedTokenPurchaser, PlatformWalletError> {
        Ok(ShieldedTokenPurchaser {
            ctx: self.shielded_op_context(wallet_id).await?,
        })
    }

    /// [`Self::shielded_token_purchaser`] tagging any refusal as `NotSent`
    /// (`PlatformWalletError::before_dispatch`).
    pub async fn shielded_token_purchaser_before_dispatch(
        &self,
        wallet_id: &WalletId,
    ) -> Result<ShieldedTokenPurchaser, PlatformWalletError> {
        self.shielded_token_purchaser(wallet_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    /// Buy a token from `wallet_id`'s shielded notes and request a shielded sync.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_purchase_from_pool<Pr: OrchardProver>(
        &self,
        wallet_id: &WalletId,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        token_count: TokenAmount,
        total_agreed_price: Credits,
        prover: Pr,
    ) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
        self.shielded_token_purchaser(wallet_id)
            .await?
            .purchase(
                seed,
                account,
                data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                prover,
            )
            .await
    }
}

fn purchase_needs_shielded_sync(
    result: &Result<ShieldedTokenPurchaseOutcome, PlatformWalletError>,
) -> bool {
    matches!(
        result,
        Ok(ShieldedTokenPurchaseOutcome::Submitted)
            | Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            | Err(PlatformWalletError::ShieldedBroadcastUnconfirmed { .. })
    )
}

fn spend_needs_shielded_sync(
    result: &Result<ShieldedTokenSpendOutcome, PlatformWalletError>,
) -> bool {
    matches!(
        result,
        Ok(ShieldedTokenSpendOutcome::Submitted)
            | Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            | Err(PlatformWalletError::ShieldedBroadcastUnconfirmed { .. })
    )
}

fn deposit_needs_shielded_sync<T>(result: &Result<T, PlatformWalletError>) -> bool {
    matches!(
        result,
        Ok(_)
            | Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            | Err(PlatformWalletError::ShieldedIdentityDebitPending { .. })
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PaymentDelivery;

    #[test]
    fn should_request_a_sync_only_for_a_purchase_that_may_be_on_the_network() {
        assert!(purchase_needs_shielded_sync(&Ok(
            ShieldedTokenPurchaseOutcome::Submitted
        )));
        assert!(purchase_needs_shielded_sync(&Err(
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "token purchase from shielded pool",
                reason: "the result wait timed out".to_string(),
            }
        )));
        for refused in [
            PlatformWalletError::ShieldedInsufficientBalance {
                available: 1,
                required: 2,
            },
            PlatformWalletError::ShieldedBroadcastFailed("refused before delivery".to_string()),
            PlatformWalletError::TokenShieldedPoolDisabled {
                token_id: Identifier::from([1; 32]),
            },
            PlatformWalletError::WalletRemovedBeforeSend("00".to_string()),
        ] {
            assert!(!purchase_needs_shielded_sync(&Err(refused)));
        }
    }

    #[test]
    fn should_report_a_missing_wallet_as_not_sent_before_dispatch() {
        let bare = PlatformWalletError::WalletNotFound("ab12".to_string());
        assert_eq!(bare.payment_delivery(), PaymentDelivery::MaybeSent);
        let stamped = bare.before_dispatch();
        assert_eq!(stamped.payment_delivery(), PaymentDelivery::NotSent);
        assert!(stamped.to_string().contains("ab12"));
    }

    #[test]
    fn should_request_a_sync_for_a_shield_a_scan_can_settle() {
        assert!(deposit_needs_shielded_sync(&Ok(7)));
        assert!(deposit_needs_shielded_sync(&Ok(())));
        assert!(deposit_needs_shielded_sync::<()>(&Err(
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "token shield from identity",
                reason: "the result wait timed out".to_string(),
            }
        )));
        assert!(deposit_needs_shielded_sync::<()>(&Err(
            PlatformWalletError::ShieldedIdentityDebitPending {
                identity_id: [3; 32],
            }
        )));
        for refused in [
            PlatformWalletError::ShieldedBroadcastFailed("refused before delivery".to_string()),
            PlatformWalletError::TokenShieldedPoolDisabled {
                token_id: Identifier::from([1; 32]),
            },
            PlatformWalletError::IdentityNotFound(Identifier::from([2; 32])),
        ] {
            assert!(!deposit_needs_shielded_sync::<()>(&Err(refused)));
        }
    }
}
