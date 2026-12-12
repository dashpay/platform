//! Outgoing private contact requests and private/in-kind acceptance.

use std::future::Future;
use std::sync::{Arc, Mutex};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::{
    private_contact_request_signature, private_contact_request_signing_data,
    private_contact_request_signing_keys, PrivateContactRequest,
};
use dash_sdk::platform::private_document_scan::MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{RngCore, SeedableRng};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use key_wallet::bip32::DerivationPath;
use key_wallet_manager::WalletManager;
use platform_encryption::COMPACT_XPUB_LEN;
use tokio::sync::RwLock;
use zeroize::Zeroizing;

use super::{private_request_record, store_private_payment_marker, PaymentStarted};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ContactChangeSet, PrivateContactRequestsPosition};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::contact_requests::{
    AutoAcceptProofSource, ContactCryptoProvider, PreparedContactRequest, ReplyOutcome,
};
use crate::wallet::identity::network::dashpay_view::{
    apply_detached, generation_info_mut, removed_before_send,
};
use crate::wallet::identity::network::signing_key::{first_available, SigningAttempts};
use crate::wallet::identity::network::{dashpay_contract, DashPayView};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// Pages synced immediately after paying so a newly appended entry is read back.
const POST_SEND_SYNC_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// RAII reservation for one in-flight private contact request attempt.
struct PrivateReplyReservation {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: WalletPersister,
    wallet_id: WalletId,
    generation: Arc<WalletGeneration>,
    sender: Identifier,
    recipient: Identifier,
    attempt: u64,
    payment_started: PaymentStarted,
    payment_may_have_executed: bool,
    kept: bool,
}

impl PrivateReplyReservation {
    fn keep(&mut self) {
        self.kept = true;
    }

    async fn release(mut self) {
        self.kept = false;
        self.payment_started = PaymentStarted::default();
        let mut wm = self.wallet_manager.write().await;
        release_reservation(
            &mut wm,
            &self.wallet_id,
            &self.generation,
            &self.sender,
            &self.recipient,
            self.attempt,
        );
        store_private_payment_marker(
            &self.persister,
            &wm,
            &self.wallet_id,
            &self.generation,
            &self.sender,
        );
        self.kept = true;
    }
}

impl Drop for PrivateReplyReservation {
    fn drop(&mut self) {
        if self.kept || self.payment_started.is_marked() {
            return;
        }
        let (wallet_id, sender, recipient, attempt) =
            (self.wallet_id, self.sender, self.recipient, self.attempt);
        let persister = self.persister.clone();
        let generation = Arc::clone(&self.generation);
        apply_detached(
            &self.wallet_manager,
            "a cancelled private contact request's reservation",
            move |wm| {
                release_reservation(wm, &wallet_id, &generation, &sender, &recipient, attempt);
                store_private_payment_marker(&persister, wm, &wallet_id, &generation, &sender);
            },
        );
    }
}

fn release_reservation(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
    sender: &Identifier,
    recipient: &Identifier,
    attempt: u64,
) {
    if let Some(managed) = generation_info_mut(wm, wallet_id, generation)
        .and_then(|info| info.identity_manager.managed_identity_mut(sender))
    {
        managed.release_private_reply(recipient, attempt);
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Send a private contact request paid via `pay` from the shielded pool.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        self.send_private_request(
            sender_identity_id,
            recipient_identity_id,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
            false,
            pay,
        )
        .await?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "no private contact request was sent: only a reply adopts one already sent"
                    .to_string(),
            )
        })
    }

    /// Reply privately to `request`, adopting any reply already tracked by claim time.
    pub(in crate::wallet::identity::network) async fn send_private_reply<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<ReplyOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        Ok(
            match self
                .send_private_request(
                    &request.recipient_id,
                    &request.sender_id,
                    None,
                    AutoAcceptProofSource::None,
                    signer,
                    crypto,
                    true,
                    pay,
                )
                .await?
            {
                Some(_) => ReplyOutcome::Sent,
                None => ReplyOutcome::AlreadyReplied,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_private_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        adopt_reply: bool,
        pay: F,
    ) -> Result<Option<ContactRequest>, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        if self
            .private_payments_still_unrestored(sender_identity_id)
            .await?
        {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        Box::pin(self.read_private_store_and_keys(sender_identity_id, crypto)).await?;
        self.release_discharged_private_requests().await?;
        Box::pin(self.settle_unconfirmed_public_request_logged(
            sender_identity_id,
            recipient_identity_id,
            false,
        ))
        .await;

        let held_by_wallet = self
            .persister
            .private_pair_journaled(sender_identity_id, recipient_identity_id);
        let reserved = self
            .with_managed(sender_identity_id, |managed| {
                if adopt_reply
                    && managed
                        .dashpay()
                        .outgoing_request(recipient_identity_id)
                        .is_some()
                {
                    return None;
                }
                if managed
                    .dashpay()
                    .public_contact_request_unconfirmed(recipient_identity_id)
                {
                    return Some(Err(PlatformWalletError::PublicContactRequestUnconfirmed(
                        *recipient_identity_id,
                    )
                    .before_dispatch()));
                }
                if held_by_wallet {
                    return Some(Ok(None));
                }
                Some(Ok(managed.reserve_private_reply(*recipient_identity_id)))
            })
            .await
            .map_err(removed_before_send)?;
        let Some(reserved) = reserved else {
            return Ok(None);
        };
        let attempt = reserved?.ok_or(PlatformWalletError::PrivateContactRequestPending(
            *recipient_identity_id,
        ))?;
        let mut reservation = PrivateReplyReservation {
            wallet_manager: Arc::clone(&self.wallet_manager),
            persister: self.persister.clone(),
            wallet_id: self.wallet_id,
            generation: Arc::clone(&self.generation),
            sender: *sender_identity_id,
            recipient: *recipient_identity_id,
            attempt,
            payment_started: PaymentStarted::default(),
            payment_may_have_executed: false,
            kept: false,
        };
        let sent = self
            .send_reserved_private_contact_request(
                sender_identity_id,
                recipient_identity_id,
                account_label,
                auto_accept_proof,
                signer,
                crypto,
                &mut reservation,
                pay,
            )
            .await;
        let keep_pending = reservation.payment_may_have_executed
            || matches!(
                sent.as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::PrivateContactRequestPending(_)
                    | PlatformWalletError::ShieldedSpendUnconfirmed { .. }
                    | PlatformWalletError::ShieldedBroadcastMaybeDelivered(_))
            );
        if keep_pending {
            reservation.keep();
        } else {
            reservation.release().await;
        }
        sent.map(Some)
    }

    /// Durably persist `owner`'s unresolved payment marker before paying,
    /// fenced to this handle's generation.
    async fn store_private_payment_marker_before_paying(
        &self,
        owner: &Identifier,
        marker: PrivateContactRequestsPosition,
    ) -> Result<(), PlatformWalletError> {
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        let wm = self.wallet_manager.read().await;
        if !wm
            .get_wallet_info(&self.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.generation))
        {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        let mut changeset = ContactChangeSet::default();
        changeset
            .private_contact_requests_positions
            .insert(*owner, marker);
        self.persister.note_private_marker_stored(*owner, None);
        self.persister
            .store_durably(changeset.into())
            .map_err(|error| {
                PlatformWalletError::Persistence(format!(
                    "the private contact request's unresolved payment was not stored durably, so \
                     it is not paid for: {error}"
                ))
            })?;
        self.persister
            .note_private_marker_stored(*owner, Some(marker.private_payments_unresolved));
        drop(wm);
        Ok(())
    }

    /// Sign `request` with the first usable authentication key and seal it via `crypto`.
    #[allow(clippy::too_many_arguments)]
    async fn sign_and_seal_private_request<S, C>(
        &self,
        sender_identity_id: &Identifier,
        sender_identity: &Identity,
        sender_key_index: KeyID,
        sender_enc_path: &DerivationPath,
        recipient_identity: &Identity,
        recipient_key_index: KeyID,
        request: &PrivateContactRequest,
        signer: &S,
        crypto: &C,
    ) -> Result<(BinaryData, [u8; 32]), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let contract = dashpay_contract()?;
        let attempts = SigningAttempts::new(signer);
        let signing_identity = Mutex::new(sender_identity.clone());
        let select_signing_key = || async {
            let identity = self.sender_identity_now(sender_identity_id).await?;
            let key = first_available(
                private_contact_request_signing_keys(&contract, &identity)?.into_iter(),
                &attempts,
            )?
            .cloned()
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "the sender identity has no enabled AUTHENTICATION key at HIGH or CRITICAL, \
                     bound to no other contract, to sign a private contact request with"
                        .to_string(),
                )
            })?;
            *lock_unpoisoned(&signing_identity) = identity;
            Ok::<_, PlatformWalletError>(key)
        };
        let first_signing_key = select_signing_key().await?;
        let signing_data = private_contact_request_signing_data(
            &contract,
            sender_identity,
            sender_key_index,
            recipient_identity,
            recipient_key_index,
            request,
            self.sdk.version(),
        )?;
        let (signing_key, signature) = attempts
            .sign_with_a_usable_key_after(first_signing_key, select_signing_key, |signing_key| {
                let (attempts, signing_data) = (&attempts, &signing_data);
                async move {
                    let signature =
                        private_contact_request_signature(attempts, &signing_key, signing_data)
                            .await?;
                    Ok((signing_key, signature))
                }
            })
            .await?;
        let signing_identity = signing_identity
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut esk_seed = Zeroizing::new([0u8; 32]);
        StdRng::try_from_os_rng()
            .map_err(|error| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the OS RNG failed while sealing a private contact request: {error}"
                ))
            })?
            .fill_bytes(&mut *esk_seed);
        let sealed = crypto
            .seal_private_contact_request(
                sender_enc_path,
                &contract,
                &signing_identity,
                sender_key_index,
                signing_key.id(),
                &signature,
                recipient_identity,
                recipient_key_index,
                request,
                &esk_seed,
                self.sdk.version(),
            )
            .await;
        drop(esk_seed);
        let entry = sealed?;
        let commitment: [u8; 32] = entry
            .as_slice()
            .get(..32)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "the provider sealed an entry shorter than its commitment".to_string(),
                )
            })?;
        Ok((entry, commitment))
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_reserved_private_contact_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        reservation: &mut PrivateReplyReservation,
        pay: F,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        let PreparedContactRequest {
            sender_identity,
            sender_key_index,
            sender_enc_path,
            recipient_identity,
            recipient_key_index,
            recipient_enc_pubkey,
            account_index,
            contact_xpub_ext,
            xpub_bytes,
            account_reference,
            auto_accept_proof,
        } = self
            .prepare_contact_request(
                sender_identity_id,
                recipient_identity_id,
                auto_accept_proof,
                crypto,
            )
            .await?;

        let shielded_address = self
            .contact_shielded_address(
                sender_identity_id,
                recipient_identity_id,
                account_reference,
                crypto,
            )
            .await?;
        let extended_public_key: [u8; COMPACT_XPUB_LEN] =
            xpub_bytes.as_slice().try_into().map_err(|_| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the receiving xpub is {} bytes, not the {COMPACT_XPUB_LEN}-byte compact form",
                    xpub_bytes.len()
                ))
            })?;
        let request = PrivateContactRequest {
            account_reference,
            extended_public_key,
            account_label,
            auto_accept_proof,
            shielded_address: shielded_address.as_ref().map(|derived| derived.address),
        };

        let (entry, commitment) = self
            .sign_and_seal_private_request(
                sender_identity_id,
                &sender_identity,
                sender_key_index,
                &sender_enc_path,
                &recipient_identity,
                recipient_key_index,
                &request,
                signer,
                crypto,
            )
            .await?;

        let marker = self
            .with_managed(sender_identity_id, |managed| {
                managed.note_private_reply_commitment(
                    *recipient_identity_id,
                    reservation.attempt,
                    commitment,
                );
                managed.private_contact_requests_position_record()
            })
            .await
            .map_err(removed_before_send)?;
        self.store_private_payment_marker_before_paying(sender_identity_id, marker)
            .await?;

        let shared_secret = crypto
            .ecdh_shared_secret(&sender_enc_path, &recipient_enc_pubkey)
            .await?;
        let expected = private_request_record(
            *sender_identity_id,
            *recipient_identity_id,
            sender_key_index,
            recipient_key_index,
            &request,
            &commitment,
            &shared_secret,
            0,
        );

        if let Some(shielded_address) = &shielded_address {
            self.check_contact_shielded_address(shielded_address)
                .await?;
        }

        let paid = pay(
            entry,
            reservation
                .payment_started
                .for_request(account_reference, marker.position),
        )
        .await;
        reservation.payment_may_have_executed =
            reservation.payment_started.may_have_reached_network();
        reservation.payment_started.mark();
        paid?;

        if let Err(error) = self
            .sync_private_contact_requests(crypto, POST_SEND_SYNC_PAGES)
            .await
        {
            tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                %error,
                "private contact request paid for; reading it back failed, a later sync reads it"
            );
        }
        let recorded = self
            .with_managed(sender_identity_id, |managed| {
                managed
                    .dashpay()
                    .outgoing_request(recipient_identity_id)
                    .filter(|tracked| {
                        tracked.account_reference == expected.account_reference
                            && tracked.encrypted_public_key == expected.encrypted_public_key
                    })
                    .cloned()
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(
                    sender = %sender_identity_id,
                    recipient = %recipient_identity_id,
                    %error,
                    "private contact request paid for; it cannot be read back on this handle, \
                     so it is reported pending"
                );
                None
            });
        let Some(contact_request) = recorded else {
            return Err(
                PlatformWalletError::PrivateContactRequestPending(*recipient_identity_id)
                    .after_dispatch(),
            );
        };
        if let Err(e) = self
            .register_contact_account(
                sender_identity_id,
                recipient_identity_id,
                account_index,
                contact_xpub_ext,
            )
            .await
        {
            tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                error = %e,
                "private contact request sent; its receiving account is not registered yet, the \
                 next sync registers it"
            );
        }
        Ok(contact_request)
    }

    /// Accept a contact request that arrived privately by replying privately.
    pub async fn accept_private_contact_request<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        if self
            .private_payments_still_unrestored(&request.recipient_id)
            .await?
        {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        Box::pin(self.read_private_store_and_keys(&request.recipient_id, crypto)).await?;
        Box::pin(
            self.accept_contact_request_replying_with(request, crypto, || {
                self.send_private_reply(request, signer, crypto, pay)
            }),
        )
        .await
    }

    /// Accept `request`, replying privately when it arrived privately and no
    /// outgoing request exists yet, or publicly / adopting otherwise.
    pub async fn accept_contact_request_replying_in_kind<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        Box::pin(self.read_private_store_before_deciding(&request.recipient_id, crypto)).await?;
        if self.needs_private_reply(request).await {
            Box::pin(self.accept_private_contact_request(request, signer, crypto, pay)).await
        } else {
            Box::pin(self.accept_contact_request_with_external_signer(request, signer, crypto))
                .await
        }
    }
}
