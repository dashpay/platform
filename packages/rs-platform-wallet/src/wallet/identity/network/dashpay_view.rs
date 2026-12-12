//! Zero-cost DashPay namespace over [`IdentityWallet`] and shared DashPay
//! generation-checked lock, persistence, and detached-cleanup helpers.

use std::ops::Deref;
use std::sync::Arc;

use dashcore::Txid;
use dpp::prelude::Identifier;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};
use crate::changeset::PlatformWalletChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::types::dashpay::payment::PaymentEntry;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

use super::identity_handle::IdentityWallet;

/// Borrowing namespace for the DashPay-contract operations of an
/// [`IdentityWallet`]. Obtain via [`IdentityWallet::dashpay`].
pub struct DashPayView<'a, B: TransactionBroadcaster + ?Sized = SpvBroadcaster>(
    &'a IdentityWallet<B>,
);

impl<B: TransactionBroadcaster + ?Sized> Clone for DashPayView<'_, B> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<B: TransactionBroadcaster + ?Sized> Copy for DashPayView<'_, B> {}

impl<B: TransactionBroadcaster + ?Sized> Deref for DashPayView<'_, B> {
    type Target = IdentityWallet<B>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// The DashPay-contract operations of this wallet handle: contact
    /// requests, contacts, contactInfo, payments, and profiles.
    pub fn dashpay(&self) -> DashPayView<'_, B> {
        DashPayView(self)
    }
}

/// `wallet_id`'s wallet in `wm` while it is still `generation`: `None` once
/// removed or re-created under the same id.
pub(super) fn generation_info_mut<'w>(
    wm: &'w mut WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
) -> Option<&'w mut PlatformWalletInfo> {
    wm.get_wallet_info_mut(wallet_id)
        .filter(|info| Arc::ptr_eq(&info.generation, generation))
}

/// Run `apply` on `wallet_manager` from a `Drop` impl (which cannot await):
/// immediately if `try_write` succeeds, else on a spawned runtime task.
pub(super) fn apply_detached(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    what: &'static str,
    apply: impl FnOnce(&mut WalletManager<PlatformWalletInfo>) + Send + 'static,
) {
    if let Ok(mut wm) = wallet_manager.try_write() {
        apply(&mut wm);
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        tracing::warn!(
            what,
            "released on drop outside a runtime; it stays until restart"
        );
        return;
    };
    let wallet_manager = Arc::clone(wallet_manager);
    runtime.spawn(async move {
        let mut wm = wallet_manager.write().await;
        apply(&mut wm);
    });
}

/// Map a stale-generation `WalletNotFound` to `WalletRemovedBeforeSend`.
pub(super) fn removed_before_send(error: PlatformWalletError) -> PlatformWalletError {
    match error {
        PlatformWalletError::WalletNotFound(wallet_id) => {
            PlatformWalletError::WalletRemovedBeforeSend(wallet_id)
        }
        other => other,
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Whether this handle's wallet generation is still the live one in `wallet_manager`.
    pub(super) async fn is_current_generation(&self) -> bool {
        self.wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.generation))
    }

    /// Mutable access to `generation`'s wallet info, or `WalletNotFound`.
    pub(super) fn generation_info_mut_or_err<'w>(
        &self,
        wm: &'w mut WalletManager<PlatformWalletInfo>,
        generation: &Arc<WalletGeneration>,
    ) -> Result<&'w mut PlatformWalletInfo, PlatformWalletError> {
        generation_info_mut(wm, &self.wallet_id, generation)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    /// Run `f` on `identity_id`'s `ManagedIdentity` under the write lock,
    /// fenced to this handle's wallet generation.
    pub(super) async fn with_managed<R>(
        &self,
        identity_id: &Identifier,
        f: impl FnOnce(&mut ManagedIdentity) -> R,
    ) -> Result<R, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let managed = self
            .current_wallet_info_mut(&mut wm)?
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        Ok(f(managed))
    }

    /// Store `changeset` durably, mapping `NotDurable` via the persister's classifier.
    pub(super) fn store_durably(
        &self,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PlatformWalletError> {
        self.persister
            .store_durably(changeset)
            .map_err(|not_durable| self.persister.classify_not_durable(not_durable))
    }

    /// Record a broadcast outgoing DashPay payment on `from_identity_id`, bound
    /// to `generation`. Post-broadcast failures are logged rather than returned
    /// (the payment is already on the wire and reconciles from tx history).
    pub(super) async fn record_sent_dashpay_payment(
        &self,
        generation: &Arc<WalletGeneration>,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        amount_duffs: u64,
        memo: Option<String>,
        txid: Txid,
    ) -> PaymentEntry {
        let entry = PaymentEntry::new_sent(*to_contact_id, amount_duffs, memo);
        let mut wm = self.wallet_manager.write().await;
        let recorded = match self
            .generation_info_mut_or_err(&mut wm, generation)
            .ok()
            .and_then(|info| info.identity_manager.managed_identity_mut(from_identity_id))
        {
            Some(managed) => managed
                .record_dashpay_payment(txid.to_string(), entry.clone(), &self.persister)
                .map_err(|e| e.to_string()),
            None => Err(
                "sender identity not found, or the wallet was removed or re-created".to_string(),
            ),
        };
        if let Err(e) = recorded {
            tracing::error!(
                %txid,
                error = %e,
                "DashPay payment broadcast but not recorded locally"
            );
        }
        entry
    }
}
