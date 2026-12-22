use std::sync::Arc;

use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;

use super::private_contact_requests::{store_private_payment_marker, PaymentStarted};
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::core::CoreWallet;
use crate::wallet::ledger::{WalletLedger, WalletWrite};
use crate::wallet::persister::WalletPersister;

pub(super) struct ContactClaim {
    ledger: Arc<WalletLedger>,
    release: Option<Release>,
    keep_if_started: Option<PaymentStarted>,
}

struct Release {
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
    fn apply(self, state: &mut WalletWrite<'_>) {
        let sender = state.identity_manager.managed_identity_mut(&self.sender);
        if let Some(persister) = self.private {
            if let Some(sender) = sender {
                sender.release_private_reply(&self.recipient, self.attempt);
            }
            store_private_payment_marker(&persister, state, &self.sender);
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
            ledger: Arc::clone(core.ledger()),
            release: Some(Release {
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
        let state = self.ledger.write().await;
        if let Some(release) = self.release.take() {
            if let Ok(mut state) = state {
                release.apply(&mut state);
            }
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
            apply_detached(&self.ledger, what, move |state| release.apply(state));
        }
    }
}

fn apply_detached(
    ledger: &Arc<WalletLedger>,
    what: &'static str,
    apply: impl FnOnce(&mut WalletWrite<'_>) + Send + 'static,
) {
    if let Some(state) = ledger.try_write() {
        if let Ok(mut state) = state {
            apply(&mut state);
        }
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        tracing::warn!(
            what,
            "released on drop outside a runtime; it stays until restart"
        );
        return;
    };
    let ledger = Arc::clone(ledger);
    runtime.spawn(async move {
        if let Ok(mut state) = ledger.write().await {
            apply(&mut state);
        }
    });
}
