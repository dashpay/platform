//! Incoming contact-request acceptance and post-registration contact metadata
//! updates (broken-channel flag, rotation marker, account label, shielded address).

use std::future::Future;

use dash_sdk::platform::Fetch;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey, KeyDerivationType};

use super::send::{AutoAcceptProofSource, ReplyOutcome};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ContactChangeSet, SentContactRequestKey};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::provider::ContactCryptoProvider;
use crate::wallet::identity::crypto::validation::validate_contact_request;
use crate::wallet::identity::network::contacts::{
    ExternalAccountRegistration, RegisterExternalError,
};
use crate::wallet::identity::network::{DashPayView, IdentityWallet};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;

/// What [`DashPayView::read_contact_shielded_address`] read from a contact's
/// live incoming request.
pub(crate) struct ContactShieldedAddressRead {
    /// The request's `encryptedShieldedAddress` when it was read.
    pub(crate) field: Option<Vec<u8>>,
    /// The address the wallet takes from it, `None` when it takes none.
    pub(crate) address: Option<[u8; 43]>,
}

/// Open `encryptedShieldedAddress` with `shared_key`, refusing unknown formats,
/// invalid Orchard addresses, or the sender's public profile address.
pub(super) fn contact_request_shielded_address(
    shared_key: &[u8; 32],
    field: &[u8],
    sender_profile_address: Option<&[u8]>,
) -> Option<[u8; 43]> {
    let decrypted = match platform_encryption::decrypt_shielded_address(shared_key, field) {
        Ok(decrypted) => decrypted,
        Err(e) => {
            tracing::debug!(error = %e, "Could not read a contact request's shielded address");
            return None;
        }
    };
    let address = validated_shielded_address(&decrypted)?;
    if sender_profile_address == Some(address.as_slice()) {
        tracing::debug!("A contact request carries its sender's profile shielded address");
        return None;
    }
    Some(address)
}

fn established_contact_changeset(
    identity_id: Identifier,
    contact_id: Identifier,
    snapshot: EstablishedContact,
) -> ContactChangeSet {
    let mut cs = ContactChangeSet::default();
    cs.established.insert(
        SentContactRequestKey {
            owner_id: identity_id,
            recipient_id: contact_id,
        },
        snapshot,
    );
    cs
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Accept an incoming contact request using an externally-supplied signer.
    /// Refuses requests that arrived privately (call `accept_private_contact_request`).
    pub async fn accept_contact_request_with_external_signer<S, C>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        Box::pin(self.read_private_store_before_deciding(&request.recipient_id, crypto)).await?;
        if self.needs_private_reply(request).await {
            return Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
                request.sender_id,
            ));
        }
        self.accept_contact_request_replying_with(request, crypto, || async {
            Ok(
                match self
                    .send_public_contact_request(
                        &request.recipient_id,
                        &request.sender_id,
                        None,
                        AutoAcceptProofSource::None,
                        signer,
                        crypto,
                        true,
                    )
                    .await?
                {
                    Some(_) => ReplyOutcome::Sent,
                    None => ReplyOutcome::AlreadyReplied,
                },
            )
        })
        .await
    }

    /// Whether accepting `request` requires a private reply.
    pub(in crate::wallet::identity::network) async fn needs_private_reply(
        &self,
        request: &ContactRequest,
    ) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| {
                info.identity_manager
                    .managed_identity(&request.recipient_id)
            })
            .is_some_and(|managed| {
                let dashpay = managed.dashpay();
                (request.came_privately()
                    || dashpay
                        .incoming_request(&request.sender_id)
                        .is_some_and(ContactRequest::came_privately))
                    && dashpay.outgoing_request(&request.sender_id).is_none()
            })
    }

    /// Shared accept core for public and private replies: checks request presence,
    /// sends or adopts the reciprocal, registers accounts, and returns the contact.
    pub(in crate::wallet::identity::network) async fn accept_contact_request_replying_with<
        C,
        R,
        Fut,
    >(
        &self,
        request: &ContactRequest,
        crypto: &C,
        send_reply: R,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
        R: FnOnce() -> Fut,
        Fut: Future<Output = Result<ReplyOutcome, PlatformWalletError>>,
    {
        let our_identity_id = request.recipient_id;
        let sender_id = request.sender_id;

        let already_reciprocated = {
            let wm = self.wallet_manager.read().await;
            let managed = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
                .identity_manager
                .managed_identity(&our_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?;
            let dashpay = managed.dashpay();
            let established = dashpay.established_contacts().contains_key(&sender_id);
            let sent_exists = dashpay.sent_contact_requests().contains_key(&sender_id);
            if !established
                && !sent_exists
                && !dashpay.incoming_contact_requests().contains_key(&sender_id)
            {
                return Err(PlatformWalletError::ContactRequestNotFound(sender_id));
            }
            established || sent_exists
        };

        let contact_encrypted_xpub = request.encrypted_public_key.clone();
        let our_decryption_key_index = request.recipient_key_index;
        let contact_encryption_key_index = request.sender_key_index;

        let adopt =
            already_reciprocated || matches!(send_reply().await?, ReplyOutcome::AlreadyReplied);
        if adopt {
            tracing::info!(
                our_identity = %our_identity_id,
                contact = %sender_id,
                "Accept: reciprocal already on Platform — adopting instead of re-broadcasting"
            );
            {
                let mut wm = self.wallet_manager.write().await;
                let managed = self
                    .current_wallet_info_mut(&mut wm)?
                    .identity_manager
                    .managed_identity_mut(&our_identity_id)
                    .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?;
                if !managed
                    .dashpay()
                    .established_contacts()
                    .contains_key(&sender_id)
                {
                    managed
                        .add_incoming_contact_request(request.clone(), &self.persister)
                        .map_err(|e| {
                            PlatformWalletError::Persistence(format!(
                                "accept-adopt: incoming request not persisted: {e}"
                            ))
                        })?;
                }
            }
            match self
                .receiving_xpub_for(&our_identity_id, &sender_id, 0, crypto)
                .await
            {
                Ok(xpub) => {
                    if let Err(e) = self
                        .register_contact_account(&our_identity_id, &sender_id, 0, xpub)
                        .await
                    {
                        tracing::warn!(
                            our_identity = %our_identity_id,
                            contact = %sender_id,
                            error = %e,
                            "Accept-adopt: failed to register receiving account; will retry on next sweep"
                        );
                    }
                }
                Err(e) => tracing::warn!(
                    our_identity = %our_identity_id,
                    contact = %sender_id,
                    error = %e,
                    "Accept-adopt: failed to derive receiving xpub via signer; will retry on next sweep"
                ),
            }
        }

        if let Err(e) = self
            .accept_register_external_validated(
                &our_identity_id,
                &sender_id,
                &contact_encrypted_xpub,
                our_decryption_key_index,
                contact_encryption_key_index,
                crypto,
            )
            .await
        {
            tracing::warn!(
                our_identity = %our_identity_id,
                contact = %sender_id,
                error = %e,
                "Failed to register external contact account after accept — re-run sync to retry"
            );
        }

        let wm = self.wallet_manager.read().await;
        self.current_wallet_info(&wm)?
            .identity_manager
            .managed_identity(&our_identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?
            .dashpay()
            .established_contacts()
            .get(&sender_id)
            .cloned()
            .ok_or(PlatformWalletError::ContactRequestNotFound(sender_id))
    }

    async fn accept_register_external_validated<C: ContactCryptoProvider + Sync>(
        &self,
        our_identity_id: &Identifier,
        contact_id: &Identifier,
        contact_encrypted_xpub: &[u8],
        our_decryption_key_index: u32,
        contact_encryption_key_index: u32,
        crypto: &C,
    ) -> Result<(), PlatformWalletError> {
        let contact_identity = Identity::fetch(&self.sdk, *contact_id)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contact identity {contact_id} for validation: {e}"
                ))
            })?
            .ok_or(PlatformWalletError::IdentityNotFound(*contact_id))?;

        let (our_identity, identity_index) = {
            let wm = self.wallet_manager.read().await;
            let managed = wm
                .get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(our_identity_id))
                .ok_or(PlatformWalletError::IdentityNotFound(*our_identity_id))?;
            let index = managed
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(*our_identity_id))?;
            (managed.identity.clone(), index)
        };

        let validation = validate_contact_request(
            &contact_identity,
            contact_encryption_key_index,
            &our_identity,
            our_decryption_key_index,
        );
        if !validation.is_valid {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Contact request failed key-index validation: {:?}",
                validation.errors
            )));
        }

        let our_dec_path = IdentityWallet::<B>::identity_auth_derivation_path(
            self.sdk.network,
            KeyDerivationType::ECDSA,
            identity_index,
            our_decryption_key_index,
        )?;
        let key = contact_identity
            .public_keys()
            .get(&contact_encryption_key_index)
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Contact identity has no key at index {contact_encryption_key_index}"
                ))
            })?;
        let contact_pubkey =
            secp256k1::PublicKey::from_slice(key.data().as_slice()).map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Contact encryption public key is invalid: {e}"
                ))
            })?;
        let shared = crypto
            .ecdh_shared_secret(&our_dec_path, &contact_pubkey)
            .await?;

        let registration = self
            .register_external_contact_account(
                our_identity_id,
                &contact_identity,
                contact_encrypted_xpub,
                shared.clone(),
            )
            .await
            .map_err(RegisterExternalError::into_inner)?;

        if registration == ExternalAccountRegistration::Built {
            self.note_external_account_registered(
                our_identity_id,
                contact_id,
                contact_encrypted_xpub,
            )
            .await;
            self.store_contact_shielded_address(
                our_identity_id,
                contact_id,
                contact_encrypted_xpub,
                &shared,
            )
            .await;
        }
        self.store_contact_account_label(our_identity_id, contact_id, &shared)
            .await;
        Ok(())
    }

    /// Derive our DashPay receiving xpub for `(our_identity, contact)` via `crypto`.
    pub(super) async fn receiving_xpub_for<C: ContactCryptoProvider + Sync>(
        &self,
        our_identity_id: &Identifier,
        contact_id: &Identifier,
        account_index: u32,
        crypto: &C,
    ) -> Result<ExtendedPubKey, PlatformWalletError> {
        let account_index = ChildIndex::new(account_index).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to build DashPay derivation path: {e}"
            ))
        })?;
        let account_type = AccountType::DashpayReceivingFunds {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
        let path = account_type.derivation_path(self.sdk.network);
        crypto.receiving_xpub(&path).await
    }

    /// Mark an established contact's payment channel as permanently broken and persist.
    pub(in crate::wallet::identity::network) async fn mark_contact_channel_broken(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
    ) {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(contact) = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .and_then(|m| m.established_contact_mut(contact_id))
        else {
            return;
        };
        if contact.payment_channel_broken {
            return;
        }
        contact.payment_channel_broken = true;
        let cs = established_contact_changeset(*identity_id, *contact_id, contact.clone());
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!("Failed to persist broken-channel changeset: {}", e);
        }
    }

    /// Stamp `external_account_reference` and clear `payment_channel_broken` after
    /// registering an external contact account from `built_from_ciphertext`.
    pub(crate) async fn note_external_account_registered(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
    ) {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(contact) = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .and_then(|m| m.established_contact_mut(contact_id))
        else {
            return;
        };
        if contact.incoming_request.encrypted_public_key != built_from_ciphertext {
            tracing::warn!(
                owner = %identity_id, contact = %contact_id,
                "external account registered from a superseded payload; leaving self-heal marker stale"
            );
            return;
        }
        let current_reference = contact.incoming_request.account_reference;
        let already_current = contact.external_account_reference == Some(current_reference);
        if self.persister.persists_outbound_account_markers() && !already_current {
            return;
        }
        if already_current && !contact.payment_channel_broken {
            return;
        }
        let mut updated = contact.clone();
        updated.external_account_reference = Some(current_reference);
        updated.payment_channel_broken = false;

        let cs = established_contact_changeset(*identity_id, *contact_id, updated.clone());
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!(
                "Failed to persist external-account-registered changeset: {}",
                e
            );
            return;
        }
        *contact = updated;
    }

    /// Decrypt and store the contact's incoming `encryptedAccountLabel` (best-effort).
    pub(crate) async fn store_contact_account_label(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        shared_key: &[u8; 32],
    ) {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(contact) = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .and_then(|m| m.established_contact_mut(contact_id))
        else {
            return;
        };
        let Some(ciphertext) = contact.incoming_request.encrypted_account_label.clone() else {
            return;
        };
        let decrypted = match platform_encryption::decrypt_account_label(shared_key, &ciphertext) {
            Ok(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            Err(e) => {
                tracing::debug!(
                    owner = %identity_id, contact = %contact_id, error = %e,
                    "Could not decrypt the contact's account label; leaving it unset"
                );
                return;
            }
        };
        if contact.contact_account_label == decrypted {
            return;
        }
        contact.contact_account_label = decrypted;
        let cs = established_contact_changeset(*identity_id, *contact_id, contact.clone());
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!("Failed to persist account-label changeset: {}", e);
        }
    }

    /// Open and store `encryptedShieldedAddress` from the contact's incoming request.
    pub(crate) async fn store_contact_shielded_address(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
        shared_key: &[u8; 32],
    ) {
        let Some(ContactShieldedAddressRead {
            field: ciphertext,
            address,
        }) = self
            .read_contact_shielded_address(
                identity_id,
                contact_id,
                built_from_ciphertext,
                shared_key,
            )
            .await
        else {
            return;
        };

        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(contact) = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .and_then(|m| m.established_contact_mut(contact_id))
        else {
            return;
        };
        if contact.incoming_request.encrypted_public_key != built_from_ciphertext
            || contact.incoming_request.encrypted_shielded_address != ciphertext
        {
            return;
        }
        if contact.contact_shielded_address == address {
            return;
        }
        let mut updated = contact.clone();
        updated.contact_shielded_address = address;

        let cs = established_contact_changeset(*identity_id, *contact_id, updated.clone());
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!(
                "Failed to persist contact shielded-address changeset: {}",
                e
            );
            return;
        }
        *contact = updated;
    }

    /// Read `encryptedShieldedAddress` from the contact's live incoming request.
    pub(crate) async fn read_contact_shielded_address(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
        shared_key: &[u8; 32],
    ) -> Option<ContactShieldedAddressRead> {
        let (ciphertext, profile_address) = {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm).ok()?;
            let managed = info.identity_manager.managed_identity(identity_id)?;
            let contact = managed.dashpay().established_contacts().get(contact_id)?;
            if contact.incoming_request.encrypted_public_key != built_from_ciphertext {
                return None;
            }
            let profile_address = info
                .identity_manager
                .managed_identity(contact_id)
                .and_then(|sender| sender.dashpay().profile.as_ref())
                .or_else(|| {
                    managed
                        .dashpay()
                        .contact_profiles
                        .get(contact_id)
                        .and_then(|entry| entry.profile.as_ref())
                })
                .and_then(|profile| profile.shielded_address.clone());
            (
                contact.incoming_request.encrypted_shielded_address.clone(),
                profile_address,
            )
        };

        let mut address = ciphertext.as_deref().and_then(|field| {
            contact_request_shielded_address(shared_key, field, profile_address.as_deref())
        });
        if let Some(candidate) = address {
            if self.is_own_shielded_address(&candidate).await {
                tracing::debug!(
                    owner = %identity_id, contact = %contact_id,
                    "The contact request's shielded address is this wallet's own; leaving it unset"
                );
                address = None;
            }
        }

        Some(ContactShieldedAddressRead {
            field: ciphertext,
            address,
        })
    }

    async fn is_own_shielded_address(&self, address: &[u8; 43]) -> bool {
        #[cfg(feature = "shielded")]
        {
            self.contact_shielded_addresses
                .is_own_address(address)
                .await
        }
        #[cfg(not(feature = "shielded"))]
        {
            let _ = address;
            false
        }
    }
}
