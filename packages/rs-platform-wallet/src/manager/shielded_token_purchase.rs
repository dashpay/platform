//! Buying a token at its direct purchase price from a wallet's shielded notes
//! (`TokenPurchaseFromShieldedPool`, type 28), and the shielded sync that
//! looks for it, requested once it may have reached the network. The other
//! token pool operations of a wallet go through the same handle.

use std::sync::Arc;

use dpp::balances::credits::TokenAmount;
use dpp::data_contract::TokenContractPosition;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::shielded::builder::OrchardProver;
use dpp::tokens::calculate_token_id;
use tracing::debug;

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::ShieldedSyncManager;
use crate::manager::PlatformWalletManager;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
use crate::wallet::shielded::operations::token_pool_spend_preview_for;
use crate::wallet::shielded::{
    NetworkShieldedCoordinator, ShieldedTokenPoolWatch, ShieldedTokenPurchaseOutcome,
    ShieldedTokenSpendOutcome, ShieldedTokenSpendPreview, SubwalletId, TokenPoolSpendKind,
};
use dpp::address_funds::OrchardAddress;

/// What a shielded token purchase or token pool spend from one wallet needs
/// from the manager: the
/// wallet, the shielded coordinator whose store holds its notes, and the
/// shielded sync that looks for the purchase. Taken from the manager in one
/// call ([`PlatformWalletManager::shielded_token_purchaser`]) and owned, so a
/// host runs the purchase, which proves for up to a minute, without holding
/// the manager.
pub struct ShieldedTokenPurchaser {
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    sync: Arc<ShieldedSyncManager>,
}

impl ShieldedTokenPurchaser {
    /// Buy `token_count` tokens of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s shielded notes, paying
    /// `total_agreed_price` plus the pool-paid fee
    /// ([`PlatformWallet::shielded_token_purchase_from_pool`]), then request a
    /// shielded sync when the purchase may have reached the network without
    /// being confirmed: accepted ([`ShieldedTokenPurchaseOutcome::Submitted`])
    /// or unconfirmed ([`PlatformWalletError::ShieldedSpendUnconfirmed`],
    /// [`PlatformWalletError::ShieldedBroadcastUnconfirmed`]). Once the
    /// purchase lands, a sync confirms its activity row and marks its notes
    /// spent; a sync also runs the redrive of its saved record. It is
    /// requested, not awaited: a pass already in flight takes its place.
    ///
    /// The token's shielded pool is watched first
    /// ([`NetworkShieldedCoordinator::record_token_pool_watch`]), so the
    /// bought tokens are found by the same syncs; a watch that cannot be
    /// recorded refuses the purchase before anything is reserved or sent.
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
        // The bought tokens land in the token's pool: watch it first, so the
        // sync that looks for the purchase also finds them. A watch that
        // cannot be recorded refuses the purchase before anything is sent,
        // rather than leaving bought tokens no scan reads.
        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from(calculate_token_id(
                &data_contract_id.to_buffer(),
                token_contract_position,
            )),
            data_contract_id: *data_contract_id,
            token_contract_position,
        };
        self.coordinator
            .record_token_pool_watch(self.wallet.wallet_id(), watch)
            .await?;
        let result = self
            .wallet
            .shielded_token_purchase_from_pool(
                &self.coordinator,
                seed,
                account,
                data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                prover,
            )
            .await;
        if purchase_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }
}

impl ShieldedTokenPurchaser {
    /// Send `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// to `recipient` in that pool, paying the fee from the account's credit
    /// pool notes ([`PlatformWallet::shielded_token_transfer`]), then request a
    /// shielded sync when the transfer may be on the network, as
    /// [`Self::purchase`] does.
    #[allow(clippy::too_many_arguments)]
    pub async fn transfer<P: OrchardProver>(
        &self,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient: &OrchardAddress,
        amount: TokenAmount,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
        let result = self
            .wallet
            .shielded_token_transfer(
                &self.coordinator,
                seed,
                account,
                data_contract_id,
                token_contract_position,
                recipient,
                amount,
                prover,
            )
            .await;
        if spend_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }
}

impl ShieldedTokenPurchaser {
    /// Send `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// to `recipient` in that pool, with a batch `identity_id` signs and pays
    /// for in credits
    /// ([`PlatformWallet::shielded_token_transfer_from_identity`]), then
    /// request a shielded sync when the transfer may be on the network, as
    /// [`Self::transfer`] does: the sync is what sees the notes spent and
    /// gives the reservation up.
    #[allow(clippy::too_many_arguments)]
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
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let result = self
            .wallet
            .shielded_token_transfer_from_identity(
                &self.coordinator,
                seed,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                recipient,
                amount,
                signer,
                prover,
            )
            .await;
        if spend_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }
}

impl ShieldedTokenPurchaser {
    /// Move `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// into `recipient_id`'s token balance, paying the fee from the account's
    /// credit pool notes ([`PlatformWallet::shielded_token_unshield`]), then
    /// request a shielded sync when the unshield may be on the network, as
    /// [`Self::purchase`] does.
    #[allow(clippy::too_many_arguments)]
    pub async fn unshield<P: OrchardProver>(
        &self,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient_id: &Identifier,
        amount: TokenAmount,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
        let result = self
            .wallet
            .shielded_token_unshield(
                &self.coordinator,
                seed,
                account,
                data_contract_id,
                token_contract_position,
                recipient_id,
                amount,
                prover,
            )
            .await;
        if spend_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }
}

impl ShieldedTokenPurchaser {
    /// Move `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// into `recipient_id`'s token balance, with a batch `identity_id` signs
    /// and pays for in credits
    /// ([`PlatformWallet::shielded_token_unshield_from_identity`]), then
    /// request a shielded sync when the unshield may be on the network, as
    /// [`Self::transfer_from_identity`] does.
    #[allow(clippy::too_many_arguments)]
    pub async fn unshield_from_identity<S, P>(
        &self,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient_id: &Identifier,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let result = self
            .wallet
            .shielded_token_unshield_from_identity(
                &self.coordinator,
                seed,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                recipient_id,
                amount,
                signer,
                prover,
            )
            .await;
        if spend_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }
}

impl ShieldedTokenPurchaser {
    /// Destroy `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded
    /// pool, with a batch `identity_id` signs and pays for in credits
    /// ([`PlatformWallet::shielded_token_burn_from_pool_from_identity`]),
    /// then request a shielded sync when the burn may be on the network, as
    /// [`Self::transfer_from_identity`] does.
    #[allow(clippy::too_many_arguments)]
    pub async fn burn_from_pool_from_identity<S, P>(
        &self,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let result = self
            .wallet
            .shielded_token_burn_from_pool_from_identity(
                &self.coordinator,
                seed,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                signer,
                prover,
            )
            .await;
        if spend_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }
}

impl ShieldedTokenPurchaser {
    /// Move `amount` of `identity_id`'s balance of the token at
    /// `token_contract_position` of `data_contract_id` into the token's
    /// shielded pool, as a note to `account`'s default address
    /// ([`PlatformWallet::shielded_token_shield_from_identity`]), then request
    /// a shielded sync when one has something to find
    /// ([`deposit_needs_shielded_sync`]). Returns the identity's token balance
    /// the result proof shows.
    ///
    /// The operation watches the token's pool itself, once it has verified
    /// the token has one, so the sync finds the note.
    #[allow(clippy::too_many_arguments)]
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
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let result = self
            .wallet
            .shielded_token_shield_from_identity(
                &self.coordinator,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                signer,
                prover,
            )
            .await;
        if deposit_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }

    /// Buy `token_count` of the token at `token_contract_position` of
    /// `data_contract_id` for `identity_id`'s credits, straight into the
    /// token's shielded pool as a note to `account`'s default address
    /// ([`PlatformWallet::shielded_token_purchase_to_pool_from_identity`]),
    /// then request a shielded sync when one has something to find
    /// ([`deposit_needs_shielded_sync`]). `total_agreed_price` is the most
    /// the buyer agrees to pay, passed on as given.
    ///
    /// The operation watches the token's pool itself, once it has verified
    /// the token has one, so the sync finds the note.
    #[allow(clippy::too_many_arguments)]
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
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let result = self
            .wallet
            .shielded_token_purchase_to_pool_from_identity(
                &self.coordinator,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                signer,
                prover,
            )
            .await;
        if deposit_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }

    /// Mint `amount` of the token at `token_contract_position` of
    /// `data_contract_id`, signed and paid for by `identity_id`, straight
    /// into the token's shielded pool as a note to `account`'s default
    /// address
    /// ([`PlatformWallet::shielded_token_mint_to_pool_from_identity`]), then
    /// request a shielded sync when one has something to find
    /// ([`deposit_needs_shielded_sync`]). `public_note` is passed on as
    /// given.
    ///
    /// The operation watches the token's pool itself, once it has verified
    /// the token has one and that the identity may mint into it, so the sync
    /// finds the note.
    #[allow(clippy::too_many_arguments)]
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
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let result = self
            .wallet
            .shielded_token_mint_to_pool_from_identity(
                &self.coordinator,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                public_note,
                signer,
                prover,
            )
            .await;
        if deposit_needs_shielded_sync(&result) {
            request_shielded_sync(&self.sync);
        }
        result
    }
}

impl ShieldedTokenPurchaser {
    /// What a token pool spend of `kind` moving `amount` of the token at
    /// `token_contract_position` of `data_contract_id` would take from
    /// `account`'s notes, from local state alone and reserving nothing
    /// ([`token_pool_spend_preview_for`]): the fee a form shows before
    /// sending, or the refusal the spend would meet on these notes. It prices
    /// at the version the spend would sign at, and refuses an SDK whose
    /// version is not the network's as the spend does
    /// ([`PlatformWalletError::ShieldedProtocolVersionMismatch`]). Every
    /// refusal is `NotSent`; one whose variant is otherwise classed possibly
    /// sent arrives wrapped in [`PlatformWalletError::RefusedBeforeDispatch`].
    pub async fn preview_spend(
        &self,
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        kind: TokenPoolSpendKind,
        amount: TokenAmount,
    ) -> Result<ShieldedTokenSpendPreview, PlatformWalletError> {
        token_pool_spend_preview_for(
            self.wallet.sdk(),
            self.coordinator.store(),
            SubwalletId::new(self.wallet.wallet_id(), account),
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
    /// What a shielded token purchase from `wallet_id` needs
    /// ([`ShieldedTokenPurchaser`]). Refuses a wallet the manager does not
    /// hold ([`PlatformWalletError::WalletNotFound`]) and a manager whose
    /// shielded support is not configured
    /// ([`PlatformWalletError::ShieldedNotBound`]).
    pub async fn shielded_token_purchaser(
        &self,
        wallet_id: &WalletId,
    ) -> Result<ShieldedTokenPurchaser, PlatformWalletError> {
        let wallet = self
            .get_wallet(wallet_id)
            .await
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;
        let coordinator = self
            .shielded_coordinator()
            .await
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        Ok(ShieldedTokenPurchaser {
            wallet,
            coordinator,
            sync: self.shielded_sync_arc(),
        })
    }

    /// [`Self::shielded_token_purchaser`] for an operation that has built and
    /// sent nothing when it asks: a wallet the manager does not hold is
    /// refused as not sent ([`PlatformWalletError::RefusedBeforeDispatch`]),
    /// with the same message and FFI code, instead of as possibly sent.
    pub async fn shielded_token_purchaser_before_dispatch(
        &self,
        wallet_id: &WalletId,
    ) -> Result<ShieldedTokenPurchaser, PlatformWalletError> {
        self.shielded_token_purchaser(wallet_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    /// Buy a token from `wallet_id`'s shielded notes and request a shielded
    /// sync to look for it ([`ShieldedTokenPurchaser::purchase`]).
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

/// Whether a token purchase that ended as `result` may be on the network
/// without being confirmed, so a shielded sync should look for it: accepted
/// (its proof does not show it executed) or unconfirmed. A refusal before
/// anything was sent needs none.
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

/// Whether a token pool spend that ended as `result` may be on the network
/// without being confirmed, as [`purchase_needs_shielded_sync`] tells for a
/// purchase.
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

/// Whether a deposit an identity signed into a token's pool (a shield, a
/// purchase into the pool) that ended as `result` leaves a shielded sync
/// something to do: it was accepted or is unconfirmed, so its note may be in
/// the pool, or it was refused because an earlier deposit is unsettled
/// ([`PlatformWalletError::ShieldedIdentityDebitPending`]), which only a scan
/// of the pool settles. Any other refusal needs none.
fn deposit_needs_shielded_sync<T>(result: &Result<T, PlatformWalletError>) -> bool {
    matches!(
        result,
        Ok(_)
            | Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            | Err(PlatformWalletError::ShieldedIdentityDebitPending { .. })
    )
}

/// Start one shielded sync pass on `sync` without waiting for it. A pass
/// already in flight takes its place, and outside a runtime nothing starts:
/// a later scheduled pass looks for the purchase.
fn request_shielded_sync(sync: &Arc<ShieldedSyncManager>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        debug!("shielded token purchase: no runtime to start a sync on; a later pass looks for it");
        return;
    };
    let sync = Arc::clone(sync);
    runtime.spawn(async move {
        let summary = sync.sync_now(true).await;
        if summary.sync_unix_seconds == 0 {
            debug!(
                "shielded token purchase: sync skipped (a pass was in flight or shielded is \
                 unconfigured); a later pass looks for it"
            );
        } else {
            debug!(
                wallets = summary.wallet_results.len(),
                "shielded token purchase: sync pass completed"
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PaymentDelivery;

    /// An accepted purchase and an unconfirmed one may be on the network, so
    /// each requests a sync; a refusal before anything was sent requests none.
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
            assert!(
                !purchase_needs_shielded_sync(&Err(refused)),
                "a refusal before sending needs no sync"
            );
        }
    }

    /// A wallet the manager does not hold is the answer before anything was
    /// built, so the entry a shield takes reports it as not sent and keeps
    /// what it said.
    #[test]
    fn should_report_a_missing_wallet_as_not_sent_before_dispatch() {
        let bare = PlatformWalletError::WalletNotFound("ab12".to_string());
        assert_eq!(bare.payment_delivery(), PaymentDelivery::MaybeSent);
        let stamped = bare.before_dispatch();
        assert_eq!(stamped.payment_delivery(), PaymentDelivery::NotSent);
        assert!(stamped.to_string().contains("ab12"));
    }

    /// A shield that may be in the pool, and one refused for an earlier
    /// shield only a scan settles, each request a sync; a refusal before
    /// anything was sent requests none.
    #[test]
    fn should_request_a_sync_for_a_shield_a_scan_can_settle() {
        assert!(deposit_needs_shielded_sync(&Ok(7)));
        // A purchase into the pool returns nothing and is judged the same.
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
            assert!(
                !deposit_needs_shielded_sync::<()>(&Err(refused)),
                "a refusal before sending needs no sync"
            );
        }
    }
}
