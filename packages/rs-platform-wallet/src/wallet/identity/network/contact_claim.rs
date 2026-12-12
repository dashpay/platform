use std::sync::Arc;

use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use super::private_contact_requests::{store_private_payment_marker, PaymentStarted};
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::core::{CoreWallet, WalletGeneration};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

pub(super) struct ContactClaim {
    manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    release: Option<Release>,
    keep_if_started: Option<PaymentStarted>,
}

struct Release {
    wallet_id: WalletId,
    generation: Arc<WalletGeneration>,
    sender: Identifier,
    recipient: Identifier,
    attempt: u64,
    private: Option<WalletPersister>,
    dispatched: Option<Box<DispatchedRequest>>,
}

struct DispatchedRequest {
    transition: StateTransition,
    account_reference: u32,
    account_index: u32,
    contact_xpub: ExtendedPubKey,
}

impl Release {
    fn apply(self, manager: &mut WalletManager<PlatformWalletInfo>) {
        let sender = generation_info_mut(manager, &self.wallet_id, &self.generation)
            .and_then(|info| info.identity_manager.managed_identity_mut(&self.sender));
        if let Some(persister) = self.private {
            if let Some(sender) = sender {
                sender.release_private_reply(&self.recipient, self.attempt);
            }
            store_private_payment_marker(
                &persister,
                manager,
                &self.wallet_id,
                &self.generation,
                &self.sender,
            );
        } else if let Some(sender) = sender {
            if sender.release_public_contact_request(&self.recipient, self.attempt) {
                if let Some(request) = self.dispatched {
                    sender.hold_unconfirmed_public_request(
                        self.recipient,
                        request.transition,
                        request.account_reference,
                        request.account_index,
                        request.contact_xpub,
                    );
                }
            }
        }
    }
}

impl ContactClaim {
    pub(super) fn new<B: TransactionBroadcaster + ?Sized>(
        core: &CoreWallet<B>,
        sender: Identifier,
        recipient: Identifier,
        attempt: u64,
        private: Option<(&WalletPersister, &PaymentStarted)>,
    ) -> Self {
        Self {
            manager: Arc::clone(&core.wallet_manager),
            release: Some(Release {
                wallet_id: core.wallet_id(),
                generation: Arc::clone(core.generation()),
                sender,
                recipient,
                attempt,
                private: private.map(|(persister, _)| persister.clone()),
                dispatched: None,
            }),
            keep_if_started: private.map(|(_, started)| started.clone()),
        }
    }

    pub(super) fn dispatching(
        &mut self,
        transition: &StateTransition,
        account_reference: u32,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) {
        if let Some(release) = &mut self.release {
            release.dispatched = Some(Box::new(DispatchedRequest {
                transition: transition.clone(),
                account_reference,
                account_index,
                contact_xpub,
            }));
        }
    }

    pub(super) fn settled(&mut self) {
        if let Some(release) = &mut self.release {
            release.dispatched = None;
        }
    }

    pub(super) fn keep(mut self) {
        self.release = None;
    }

    pub(super) async fn release(mut self) {
        self.keep_if_started = None;
        let mut manager = self.manager.write().await;
        if let Some(release) = self.release.take() {
            release.apply(&mut manager);
        }
    }
}

impl Drop for ContactClaim {
    fn drop(&mut self) {
        if self
            .keep_if_started
            .as_ref()
            .is_some_and(PaymentStarted::is_marked)
        {
            return;
        }
        if let Some(release) = self.release.take() {
            let what = if release.private.is_some() {
                "a cancelled private contact request's reservation"
            } else {
                "a dropped public contact request's claim"
            };
            apply_detached(&self.manager, what, move |manager| release.apply(manager));
        }
    }
}

fn apply_detached(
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

/// `wallet_id`'s wallet in `wm` while it is still `generation`: `None` once the wallet was removed,
/// or re-created under its id, since. A guard that releases what one generation took acts only
/// through this, so it never touches a replacement's state.
pub(super) fn generation_info_mut<'w>(
    wm: &'w mut WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
) -> Option<&'w mut PlatformWalletInfo> {
    wm.get_wallet_info_mut(wallet_id)
        .filter(|info| Arc::ptr_eq(&info.generation, generation))
}
