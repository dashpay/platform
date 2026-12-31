//! The contact code (the DIP-15 QR code) an identity shows, what a wallet that scans one sends, and
//! which pending requests came from a code.
//!
//! A code holds a key for one kind of contact request
//! ([`ContactCodeKind`](crate::ContactCodeKind)). The kind a scan sends is not the code's to say but
//! the route's ([`IdentityWallet::contact_request_route`]), and there is no other rule for it here.
//! Where the two agree, the request carries a proof made with the key. Where they do not, it is sent
//! without one:
//!
//! | The route | The code's key | The request |
//! | --- | --- | --- |
//! | an older type | for an older type | an older one, with a proof |
//! | an older type | for a key exchange | an older one, without |
//! | a key exchange | for an older type | through a key exchange, without |
//! | a key exchange | for a key exchange | through a key exchange, with a proof |
//!
//! [`ContactRequest::has_contact_code_proof`](crate::ContactRequest::has_contact_code_proof) tells the
//! two apart afterwards. A host asks the route first and then calls the send of that kind, so that its
//! user is told what is about to happen: one publishes who asks whom, and the other is paid for. Each
//! send asks the route again, and refuses a scan that has to go the other way.
//!
//! **Requests that came from a code.** A code for requests through a key exchange belongs to the
//! identity that showed it, and is recorded on the device when it is shown
//! (`shielded::shown_contact_codes`). A pending request through a key exchange came from a code where
//! its proof verifies for one recorded for the identity it is to, and it was sent before that code
//! expired, by the time of its block. That is judged again whenever it is asked
//! ([`DashPayView::requests_from_contact_code`]), from the request and the record alone. It is there to
//! be shown: such a request waits for the user like any other, and nothing is paid without a tap. One
//! whose proof does not verify, or whose code this device has no record of, is an ordinary pending
//! request, and is no error.
//!
//! A proof shows that whoever made it had the code. Who the sender is, the exchange shows: the wallet
//! takes a request as received only where it was written in the other party's direction, under an
//! exchange that party signed or that was encrypted to it (`key_exchange_contacts`).

use std::time::{Duration, Instant};

use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
#[cfg(feature = "shielded")]
use platform_encryption::{auto_accept_proof_expiry, AutoAcceptKey, AUTO_ACCEPT_LEN};

use super::contact_requests::bounded;
use super::{
    AutoAcceptProofSource, ContactCryptoProvider, ContactRequestIntent, ContactRequestOutcome,
    ContactRequestRoute, DashPayView, ShieldedAddressChoice,
};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::util::now_secs;
use crate::wallet::identity::crypto::auto_accept::{
    auto_accept_derivation_path, contact_code_key_derivation_path, encode_auto_accept_key_blob,
    encode_dashpay_contact_uri, read_contact_code, ContactCodeKey, ContactCodeKind,
    AUTO_ACCEPT_TTL_SECS,
};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::write_evidence::Written;
use crate::WalletResult;

/// The longest a code waits for the network to say which keys its identity holds. Then the wallet's
/// own copy of the identity decides, so a user without a connection still has a code to show.
const CODE_KEYS_LOOKUP: Duration = Duration::from_secs(5);

/// A contact code to show ([`DashPayView::show_contact_code`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownContactCode {
    /// What the QR code holds: `dash:?du=<username>&dapk=<key>`.
    pub code: String,
    /// The kind of request it holds a key for.
    pub kind: ContactCodeKind,
    /// When it expires, in Unix seconds.
    pub valid_until: u32,
    /// Whether this device has a record of the code, by which it tells the requests that came from it
    /// ([`DashPayView::requests_from_contact_code`]). `false` for a code of
    /// [`ContactCodeKind::OlderRequest`], which has none, and where the wallet is not bound to its
    /// shielded store or the store did not take the record. The code works all the same: requests from
    /// it are ordinary ones then.
    pub recorded: bool,
}

/// Refuses a scan whose request has to go another way than `asked_for`, the one the caller sends.
fn refuse_another_route(
    route: ContactRequestRoute,
    asked_for: ContactRequestRoute,
    sender: &Identifier,
    recipient: &Identifier,
) -> WalletResult<()> {
    if route == asked_for {
        return Ok(());
    }
    let way = match route {
        ContactRequestRoute::Classical => "is sent with one of DashPay's older types",
        ContactRequestRoute::KeyExchange => "goes through a key exchange, paid from shielded funds",
        ContactRequestRoute::KeyExchangeKeysMissing => {
            "goes through a key exchange, and the sender has to add its keys for those first"
        }
        ContactRequestRoute::ClassicalKeysMissing => {
            "is sent with one of DashPay's older types, and the sender has to add its keys for those \
             first"
        }
    };
    Err(PlatformWalletError::InvalidParameter(format!(
        "nothing was sent: a contact request from {sender} to {recipient} {way}"
    )))
}

impl DashPayView<'_> {
    /// The code `owner_identity_id` shows to be added as a contact
    /// (`dash:?du=<username>&dapk=<key>`), valid for [`AUTO_ACCEPT_TTL_SECS`]. An empty `username` is
    /// looked up.
    ///
    /// An identity that can use key exchanges, by the test of
    /// [`contact_request_route`](super::IdentityWallet::contact_request_route), shows a key for a
    /// request through one, and no private key leaves the wallet. That code belongs to this identity,
    /// and is recorded on this device before it is given. Any other identity shows DIP-15's private key.
    /// Wallets released before 5.2 refuse a code of the first kind.
    ///
    /// Where the network does not answer, the wallet's copy of the identity decides. One that lacks a
    /// key added since on another device then shows DIP-15's.
    ///
    /// # Errors
    /// [`PlatformWalletError::IdentityNotFound`] for an identity that is not one of this wallet's own,
    /// one it only observes among them: the key of a code is the wallet's.
    pub async fn show_contact_code<P: ContactCryptoProvider + Sync>(
        &self,
        owner_identity_id: &Identifier,
        username: &str,
        provider: &P,
    ) -> WalletResult<ShownContactCode> {
        self.core
            .ledger()
            .read()
            .await?
            .identity_manager
            .wallet_identity(&self.core.wallet_id, owner_identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*owner_identity_id))?;
        let resolved_name;
        let username = if username.is_empty() {
            let names = self
                .core
                .sdk
                .get_dpns_usernames_by_identity(*owner_identity_id, None)
                .await
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "auto-accept QR: failed to resolve a DPNS name on-chain for \
                         {owner_identity_id}: {e}"
                    ))
                })?;
            resolved_name = names.into_iter().map(|n| n.label).min().ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "auto-accept QR requires a DPNS username; none is registered for this identity"
                        .to_string(),
                )
            })?;
            resolved_name.as_str()
        } else {
            username
        };
        let for_key_exchanges = self.shows_a_key_exchange_code(owner_identity_id).await;
        let now = u32::try_from(now_secs()).unwrap_or(u32::MAX);
        let valid_until = now.saturating_add(AUTO_ACCEPT_TTL_SECS);
        let path = auto_accept_derivation_path(self.core.sdk.network, valid_until)?;
        if !for_key_exchanges {
            let secret_key = provider.export_auto_accept_private_key(&path).await?;
            let blob = encode_auto_accept_key_blob(&secret_key, valid_until);
            return Ok(ShownContactCode {
                code: encode_dashpay_contact_uri(username, &blob),
                kind: ContactCodeKind::OlderRequest,
                valid_until,
                recorded: false,
            });
        }
        let path = contact_code_key_derivation_path(self.core.sdk.network, valid_until)?;
        let key = provider.auto_accept_key(&path, owner_identity_id).await?;
        let blob = key.to_code(valid_until);
        #[cfg(feature = "shielded")]
        let recorded = self
            .record_shown_code(owner_identity_id, valid_until, &blob)
            .await;
        #[cfg(not(feature = "shielded"))]
        let recorded = false;
        Ok(ShownContactCode {
            code: encode_dashpay_contact_uri(username, &*blob),
            kind: ContactCodeKind::KeyExchangeRequest,
            valid_until,
            recorded,
        })
    }

    /// The text alone of the code [`Self::show_contact_code`] gives.
    #[deprecated(
        since = "5.2.0",
        note = "use `show_contact_code`, which also says which kind of request the code is for, \
                when it expires and whether it was recorded"
    )]
    pub async fn build_auto_accept_qr<P: ContactCryptoProvider + Sync>(
        &self,
        owner_identity_id: &Identifier,
        username: &str,
        provider: &P,
    ) -> WalletResult<String> {
        self.show_contact_code(owner_identity_id, username, provider)
            .await
            .map(|shown| shown.code)
    }

    async fn shows_a_key_exchange_code(&self, owner: &Identifier) -> bool {
        let deadline = Instant::now() + CODE_KEYS_LOOKUP;
        match bounded(Some(deadline), self.can_use_key_exchanges(owner)).await {
            Some(Ok(can)) => can,
            unanswered => {
                if let Some(Err(error)) = unanswered {
                    tracing::debug!(%owner, %error, "a contact code by the wallet's own copy");
                }
                self.could_use_key_exchanges_when_last_read(owner).await
            }
        }
    }

    /// The identity a scanned `code` names, and the key it holds, for a request `sender` sends the
    /// way of `asked_for`. Signs and sends nothing.
    ///
    /// `expected` is the identity the caller means the code to name.
    /// [`PlatformWalletError::ContactCodeRecipientMismatch`] where the code's username belongs to
    /// another one, before anything is asked about that one.
    pub(crate) async fn read_scanned_code(
        &self,
        sender: &Identifier,
        code: &str,
        asked_for: ContactRequestRoute,
        expected: Option<&Identifier>,
    ) -> WalletResult<(Identifier, ContactCodeKey)> {
        let (username, key) = read_contact_code(code)?;
        let recipient = self.resolve_name(&username).await?.ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "auto-accept QR username '{username}' did not resolve to an identity"
            ))
        })?;
        if let Some(&expected) = expected.filter(|&expected| *expected != recipient) {
            return Err(PlatformWalletError::ContactCodeRecipientMismatch {
                expected,
                resolved: recipient,
            });
        }
        let route = self.contact_request_route(sender, Some(&recipient)).await?;
        refuse_another_route(route, asked_for, sender, &recipient)?;
        Ok((recipient, key))
    }

    /// Send a public contact request from a scanned contact `code`
    /// (`dash:?du=<username>&dapk=<key>`), where
    /// [`contact_request_route`](super::IdentityWallet::contact_request_route) names DashPay's older
    /// types for it.
    ///
    /// The request carries a proof that it came from the code, where the code holds a key for the older
    /// types. From a code for requests through a key exchange it is sent without one. The request that
    /// is returned tells ([`ContactRequest::has_contact_code_proof`]). `intent` is as for
    /// [`Self::send_contact_request_with_external_signer`], and one already sent is returned as it was
    /// sent, with or without a proof.
    ///
    /// Refused before anything is signed (`NotSent`): a code that cannot be read, or whose username
    /// resolves to no identity, and a request that has to go through a key exchange, which
    /// [`PlatformWallet::send_private_contact_request_v2_from_code`](crate::PlatformWallet::send_private_contact_request_v2_from_code)
    /// sends and pays for.
    ///
    /// The evidence is [`Self::send_contact_request_with_external_signer`]'s.
    pub async fn send_contact_request_from_qr<S, C>(
        &self,
        sender_identity_id: &Identifier,
        code: &str,
        intent: ContactRequestIntent,
        shielded_address_choice: ShieldedAddressChoice,
        signer: &S,
        crypto: &C,
    ) -> WalletResult<Written<ContactRequestOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let before = self
            .older_requests_before(sender_identity_id, intent)
            .await?;
        let (recipient_id, key) = self
            .read_scanned_code(
                sender_identity_id,
                code,
                ContactRequestRoute::Classical,
                None,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        self.send_public_contact_request(
            sender_identity_id,
            &recipient_id,
            before.asked_for(&recipient_id),
            shielded_address_choice,
            None,
            older_proof(key),
            signer,
            crypto,
        )
        .await
    }
}

/// The proof an older request to the identity of a scanned code carries.
fn older_proof(key: ContactCodeKey) -> AutoAcceptProofSource {
    match key {
        ContactCodeKey::Older { secret_key, expiry } => {
            AutoAcceptProofSource::SignWithKey { secret_key, expiry }
        }
        ContactCodeKey::KeyExchange(_) => AutoAcceptProofSource::None,
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// The senders of the pending requests to `identity_id` that came from a contact code it showed on
    /// this device (see the module's rules), in the order of their ids. For a host to show those first:
    /// each is accepted as any other request is, and which are here says nothing of the others.
    ///
    /// Asks neither the network nor the signer. It may wait for the shielded store, which a scan can
    /// hold for a while. Empty where the wallet is not bound to that store.
    ///
    /// # Errors
    /// [`PlatformWalletError::IdentityNotFound`] for an identity the wallet does not manage, and a
    /// store that cannot be read.
    pub async fn requests_from_contact_code(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Vec<Identifier>> {
        #[cfg_attr(not(feature = "shielded"), allow(unused_variables))]
        let pending: Vec<ContactRequest> = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
                .dashpay()
                .incoming_contact_requests()
                .values()
                .filter(|request| {
                    request.came_through_key_exchange() && request.has_contact_code_proof()
                })
                .cloned()
                .collect()
        };
        #[cfg(feature = "shielded")]
        if let Some(store) = self
            .persister
            .shielded_store()
            .filter(|_| !pending.is_empty())
        {
            // Without the ledger's lock: a scan may hold the store for a while
            let store = store.read().await;
            let mut senders = Vec::new();
            for request in pending {
                let proof = request.auto_accept_proof.as_deref().unwrap_or_default();
                let Some(expiry) = auto_accept_proof_expiry(proof) else {
                    continue;
                };
                let owner = identity_id.as_bytes();
                let shown = store.shown_contact_code(self.core.wallet_id, owner, expiry)?;
                let came_from_it = shown
                    .and_then(|code| AutoAcceptKey::from_code(&code))
                    .is_some_and(|(key, _)| {
                        key.verifies(
                            proof,
                            request.sender_id.as_bytes(),
                            owner,
                            request.account_reference,
                        )
                    });
                if came_from_it {
                    senders.push(request.sender_id);
                }
            }
            return Ok(senders);
        }
        Ok(Vec::new())
    }

    /// Records that `owner` shows `code`, and says whether that is kept.
    #[cfg(feature = "shielded")]
    async fn record_shown_code(
        &self,
        owner: &Identifier,
        valid_until: u32,
        code: &[u8; AUTO_ACCEPT_LEN],
    ) -> bool {
        // A removal waits for this, or is over: nothing is recorded for a wallet that is gone
        let _lifecycle = self.core.generation_payment_guard().await;
        if !self.core.is_current_generation().await {
            return false;
        }
        let Some(store) = self.persister.shielded_store() else {
            tracing::debug!(%owner, "a contact code shown before the wallet has its shielded store");
            return false;
        };
        let recorded = store.read().await.record_shown_contact_code(
            self.core.wallet_id,
            owner.as_bytes(),
            valid_until,
            code,
            now_secs(),
        );
        if let Err(error) = &recorded {
            tracing::warn!(%error, "a contact code is shown and was not recorded");
        }
        recorded.is_ok()
    }
}

#[cfg(test)]
mod scan_tests;
