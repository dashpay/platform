use std::sync::Arc;

use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;

use super::private_contact_requests::{store_private_payment_marker, PaymentStarted};
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::core::CoreWallet;
#[cfg(feature = "shielded")]
use crate::wallet::identity::state::managed_identity::HeldPayment;
use crate::wallet::ledger::{WalletLedger, WalletWrite};
use crate::wallet::persister::WalletPersister;

/// A send's hold on its recipient. Dropped, it is released, unless its payment may have reached
/// the network.
pub(crate) struct ContactClaim {
    ledger: Arc<WalletLedger>,
    release: Option<Release>,
    keep_if_started: Option<PaymentStarted>,
}

struct Release {
    sender: Identifier,
    recipient: Identifier,
    attempt: u64,
    held_as: HeldAs,
}

/// Which hold on the recipient a claim releases.
enum HeldAs {
    /// A public request, and what it dispatched, which holds the recipient on.
    Public(Option<Box<DispatchedRequest>>),
    /// A private request, whose marker the persister keeps.
    Private(WalletPersister),
    /// A request through a key exchange, with what the hold knows of its payment.
    #[cfg(feature = "shielded")]
    KeyExchange(Arc<HeldPayment>),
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
        match self.held_as {
            HeldAs::Private(persister) => {
                if let Some(sender) = sender {
                    sender.release_private_reply(&self.recipient, self.attempt);
                }
                store_private_payment_marker(&persister, state, &self.sender);
            }
            HeldAs::Public(dispatched) => {
                let Some(sender) = sender else { return };
                if !sender.release_public_contact_request(&self.recipient, self.attempt) {
                    return;
                }
                if let Some(request) = dispatched {
                    sender.hold_unconfirmed_public_request(
                        self.recipient,
                        request.transition,
                        request.account_reference,
                        request.account_index,
                        request.contact_xpub,
                    );
                }
            }
            #[cfg(feature = "shielded")]
            HeldAs::KeyExchange(_) => {
                if let Some(sender) = sender {
                    sender.release_key_exchange_request(&self.recipient, self.attempt);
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
                held_as: match private {
                    Some((persister, _)) => HeldAs::Private(persister.clone()),
                    None => HeldAs::Public(None),
                },
            }),
            keep_if_started: private.map(|(_, started)| started.clone()),
        }
    }

    /// The claim of a request through a key exchange: dropped, it is released unless its payment
    /// may have reached the network, as `payment_started` tells.
    #[cfg(feature = "shielded")]
    pub(super) fn through_key_exchange<B: TransactionBroadcaster + ?Sized>(
        core: &CoreWallet<B>,
        sender: Identifier,
        recipient: Identifier,
        (attempt, payment): (u64, Arc<HeldPayment>),
        payment_started: &PaymentStarted,
    ) -> Self {
        Self {
            ledger: Arc::clone(core.ledger()),
            release: Some(Release {
                sender,
                recipient,
                attempt,
                held_as: HeldAs::KeyExchange(payment),
            }),
            keep_if_started: Some(payment_started.clone()),
        }
    }

    pub(super) fn dispatching(
        &mut self,
        transition: &StateTransition,
        account_reference: u32,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) {
        if let Some(HeldAs::Public(dispatched)) = self.held_as() {
            *dispatched = Some(Box::new(DispatchedRequest {
                transition: transition.clone(),
                account_reference,
                account_index,
                contact_xpub,
            }));
        }
    }

    pub(super) fn settled(&mut self) {
        if let Some(HeldAs::Public(dispatched)) = self.held_as() {
            *dispatched = None;
        }
    }

    fn held_as(&mut self) -> Option<&mut HeldAs> {
        self.release.as_mut().map(|release| &mut release.held_as)
    }

    pub(crate) fn keep(mut self) {
        self.end();
        self.release = None;
    }

    /// The call is over, whatever becomes of the hold. A payment that started has its spend saved.
    fn end(&mut self) {
        #[cfg(feature = "shielded")]
        if let Some(HeldAs::KeyExchange(payment)) = self.held_as() {
            payment.end();
        }
    }

    /// Notes that the payment was proved settled in the block `height`: until the requests are read to
    /// it, the hold stays.
    #[cfg(feature = "shielded")]
    pub(crate) fn settled_at(&mut self, height: u64) {
        if let Some(HeldAs::KeyExchange(payment)) = self.held_as() {
            payment.settle_at(height);
        }
    }

    pub(crate) async fn release(mut self) {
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
        self.end();
        if self
            .keep_if_started
            .as_ref()
            .is_some_and(PaymentStarted::is_marked)
        {
            return;
        }
        if let Some(release) = self.release.take() {
            let what = match release.held_as {
                HeldAs::Private(_) => "a cancelled private contact request's reservation",
                HeldAs::Public(_) => "a dropped public contact request's claim",
                #[cfg(feature = "shielded")]
                HeldAs::KeyExchange(_) => {
                    "a cancelled contact request's claim through a key exchange"
                }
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
