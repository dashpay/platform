//! Outgoing public contact request lifecycle: pair claiming, preparation,
//! gated signing, delivery tracking, and settlement of unconfirmed sends.

use std::sync::{Arc, Mutex, MutexGuard};

use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::dashpay::{recipient_key_purpose_is_valid, SignedContactRequest};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::outcome::{OutcomeEvidence, TransitionOutcome};
use dash_sdk::platform::transition::waitable::Waitable;
use dash_sdk::platform::{DocumentQuery, Fetch, FetchMany};
use dpp::address_funds::AddressWitness;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::Purpose;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType};
use dpp::platform_value::{BinaryData, Value};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;
use key_wallet::bip32::{DerivationPath, ExtendedPubKey, KeyDerivationType};
use key_wallet_manager::WalletManager;
use platform_encryption::CompactXpub;
use secp256k1::PublicKey;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

use super::ENCRYPTED_SHIELDED_ADDRESS;
use crate::broadcast_outcome::{
    broadcast_tracking_delivery, carries_consensus_rejection, BroadcastDelivery,
};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::crypto::auto_accept::{
    decode_auto_accept_key_blob, parse_dashpay_contact_uri, sign_auto_accept_proof,
};
use crate::wallet::identity::crypto::provider::ContactCryptoProvider;
use crate::wallet::identity::crypto::validation::validate_contact_request;
use crate::wallet::identity::network::dashpay_view::{apply_detached, generation_info_mut};
use crate::wallet::identity::network::document::document_signing_key;
use crate::wallet::identity::network::key_selection::{SigningScope, WALLET_SIGNING_KEY_TYPES};
use crate::wallet::identity::network::sdk_writer::SendContactRequestParams;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use crate::wallet::identity::network::{dashpay_contract, DashPayView, IdentityWallet};
use crate::wallet::identity::state::managed_identity::SentContactRequestOutcome;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// How the optional DIP-15 `autoAcceptProof` is supplied to a contact-request send.
pub enum AutoAcceptProofSource {
    /// No proof (normal manual flow).
    None,
    /// A pre-built proof blob.
    Provided(Vec<u8>),
    /// Sign the proof in-send with the auto-accept key decoded from a QR (`dapk`).
    SignWithKey {
        secret_key: EcdsaSecretKey,
        expiry: u32,
    },
}

impl AutoAcceptProofSource {
    /// Map a pre-built optional proof (the FFI / legacy shape) into a source.
    pub fn from_option(proof: Option<Vec<u8>>) -> Self {
        match proof {
            Some(p) => Self::Provided(p),
            None => Self::None,
        }
    }
}

/// What sending a reply to a contact request came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wallet::identity::network) enum ReplyOutcome {
    Sent,
    AlreadyReplied,
}

/// Proved query for the `contactRequest` from `sender` to `recipient` carrying
/// `account_reference` (equality on `ownerIdUserIdAndAccountRef` unique index).
pub(in crate::wallet::identity::network) fn sent_contact_request_query(
    sender: &Identifier,
    recipient: &Identifier,
    account_reference: u32,
) -> Result<DocumentQuery, PlatformWalletError> {
    let mut query = DocumentQuery::new(dashpay_contract()?, "contactRequest").map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to build the contact request query: {e}"
        ))
    })?;
    query.where_clauses = vec![
        WhereClause {
            field: "$ownerId".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(sender.to_buffer()),
        },
        WhereClause {
            field: "toUserId".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(recipient.to_buffer()),
        },
        WhereClause {
            field: "accountReference".to_string(),
            operator: WhereOperator::Equal,
            value: Value::U32(account_reference),
        },
    ];
    query.limit = 1;
    Ok(query)
}

fn unconfirmed(error: dash_sdk::Error) -> dash_sdk::Error {
    if error.is_state_transition_result_unconfirmed() {
        error
    } else {
        dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
    }
}

/// RAII claim a public contact request holds on `(sender, recipient)` until
/// submitted and recorded, blocking concurrent private or public sends.
pub(in crate::wallet::identity::network) struct PublicContactClaim {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    generation: Arc<WalletGeneration>,
    sender: Identifier,
    recipient: Identifier,
    attempt: u64,
    held: bool,
}

impl PublicContactClaim {
    pub(in crate::wallet::identity::network) async fn release(mut self) {
        let mut wm = self.wallet_manager.write().await;
        release_public_claim(
            &mut wm,
            &self.wallet_id,
            &self.generation,
            &self.sender,
            &self.recipient,
            self.attempt,
        );
        self.held = false;
    }
}

impl Drop for PublicContactClaim {
    fn drop(&mut self) {
        if !self.held {
            return;
        }
        let (wallet_id, sender, recipient, attempt) =
            (self.wallet_id, self.sender, self.recipient, self.attempt);
        let generation = Arc::clone(&self.generation);
        apply_detached(
            &self.wallet_manager,
            "a dropped public contact request's claim",
            move |wm| {
                release_public_claim(wm, &wallet_id, &generation, &sender, &recipient, attempt)
            },
        );
    }
}

fn release_public_claim(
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
        managed.release_public_contact_request(recipient, attempt);
    }
}

fn track_sent_contact_request(
    managed: &mut ManagedIdentity,
    request: &ContactRequest,
    persister: &WalletPersister,
) -> Result<SentContactRequestOutcome, PlatformWalletError> {
    managed
        .track_sent_contact_request(request.clone(), persister)
        .map_err(|e| {
            PlatformWalletError::Persistence(format!("sent contact request not persisted: {e}"))
        })
}

fn private_pair_refusal(
    managed: &ManagedIdentity,
    persister: &WalletPersister,
    sender: &Identifier,
    recipient: &Identifier,
) -> Result<(), PlatformWalletError> {
    if managed.dashpay().private_reply_pending(recipient)
        || persister.private_pair_journaled(sender, recipient)
    {
        return Err(PlatformWalletError::PrivateContactRequestPending(
            *recipient,
        ));
    }
    if managed.dashpay().private_contact(recipient).is_some() {
        return Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
            *recipient,
        ));
    }
    Ok(())
}

/// Shared inputs prepared for both public and private contact request sends.
pub(in crate::wallet::identity::network) struct PreparedContactRequest {
    pub(in crate::wallet::identity::network) sender_identity: Identity,
    pub(in crate::wallet::identity::network) sender_key_index: u32,
    pub(in crate::wallet::identity::network) sender_enc_path: DerivationPath,
    pub(in crate::wallet::identity::network) recipient_identity: Identity,
    pub(in crate::wallet::identity::network) recipient_key_index: u32,
    pub(in crate::wallet::identity::network) recipient_enc_pubkey: PublicKey,
    pub(in crate::wallet::identity::network) account_index: u32,
    pub(in crate::wallet::identity::network) contact_xpub_ext: ExtendedPubKey,
    pub(in crate::wallet::identity::network) xpub_bytes: Vec<u8>,
    pub(in crate::wallet::identity::network) account_reference: u32,
    pub(in crate::wallet::identity::network) auto_accept_proof: Option<Vec<u8>>,
}

/// Select the recipient identity's key id for `recipientKeyIndex`: prefer
/// enabled `ECDSA_SECP256K1` DECRYPTION, fall back to ENCRYPTION.
pub(super) fn select_recipient_key_index(
    recipient_identity: &Identity,
) -> Result<u32, PlatformWalletError> {
    let mut eligible: Vec<(&u32, &IdentityPublicKey)> = recipient_identity
        .public_keys()
        .iter()
        .filter(|(_, k)| {
            recipient_key_purpose_is_valid(k.purpose())
                && k.key_type() == KeyType::ECDSA_SECP256K1
                && k.disabled_at().is_none()
        })
        .collect();
    eligible.sort_by_key(|(_, k)| k.purpose() != Purpose::DECRYPTION);
    eligible.first().map(|(id, _)| **id).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(
            "Recipient identity has no enabled ECDSA_SECP256K1 DECRYPTION or ENCRYPTION key"
                .to_string(),
        )
    })
}

pub(super) fn contact_request_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contact_request: DocumentTypeRef<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    document_signing_key(
        identity,
        signer,
        contact_request.security_level_requirement(),
        SigningScope::DocumentCreate {
            document_type: contact_request,
        },
        stopped,
    )
}

/// Select our own first enabled `ECDSA_SECP256K1` ENCRYPTION key (shared by
/// contact-request send and `contactInfo` publish).
pub(crate) fn select_own_encryption_key(
    identity: &Identity,
) -> Result<&IdentityPublicKey, PlatformWalletError> {
    identity
        .public_keys()
        .iter()
        .find(|(_, k)| {
            k.purpose() == Purpose::ENCRYPTION
                && k.key_type() == KeyType::ECDSA_SECP256K1
                && k.disabled_at().is_none()
        })
        .map(|(_, k)| k)
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "Identity has no enabled ECDSA_SECP256K1 encryption key".to_string(),
            )
        })
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Send a public contact request using an external signer and crypto provider.
    #[allow(clippy::type_complexity)]
    pub async fn send_contact_request_with_external_signer<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        self.send_public_contact_request(
            sender_identity_id,
            recipient_identity_id,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
            false,
        )
        .await?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "no contact request was sent: only a reply adopts one already sent".to_string(),
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::wallet::identity::network) async fn send_public_contact_request<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        adopt_reply: bool,
    ) -> Result<Option<ContactRequest>, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let read =
            Box::pin(self.read_private_store_before_deciding(sender_identity_id, crypto)).await;
        let settled = Box::pin(self.settle_unconfirmed_public_request_logged(
            sender_identity_id,
            recipient_identity_id,
            read.is_ok(),
        ))
        .await;
        if let Some(request) = settled {
            return Ok((!adopt_reply).then_some(request));
        }
        let claim = {
            let _lifecycle = self.generation.payment_guard().await;
            if !self.is_current_generation().await {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.wallet_id,
                )));
            }
            let store_read = read?;
            self.release_discharged_private_requests().await?;
            match self
                .claim_public_pair(
                    sender_identity_id,
                    recipient_identity_id,
                    adopt_reply,
                    store_read,
                )
                .await?
            {
                Some(claim) => claim,
                None => return Ok(None),
            }
        };
        let sent = Box::pin(self.send_claimed_contact_request(
            sender_identity_id,
            recipient_identity_id,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
        ))
        .await;
        claim.release().await;
        sent.map(Some)
    }

    pub(in crate::wallet::identity::network) async fn claim_public_pair(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        adopt_reply: bool,
        store_read: bool,
    ) -> Result<Option<PublicContactClaim>, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let managed = generation_info_mut(&mut wm, &self.wallet_id, &self.generation)
            .ok_or_else(|| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
            })?
            .identity_manager
            .managed_identity_mut(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
        if adopt_reply && managed.dashpay().outgoing_request(recipient).is_some() {
            return Ok(None);
        }
        if store_read && !managed.dashpay().private_contact_requests_read() {
            return Err(PlatformWalletError::PrivateContactStoreNotRead(*sender));
        }
        if managed
            .dashpay()
            .public_contact_request_unconfirmed(recipient)
        {
            return Err(
                PlatformWalletError::PublicContactRequestUnconfirmed(*recipient).before_dispatch(),
            );
        }
        private_pair_refusal(managed, &self.persister, sender, recipient)?;
        let attempt = managed
            .claim_public_contact_request(*recipient)
            .ok_or_else(|| {
                PlatformWalletError::PublicContactRequestUnconfirmed(*recipient).before_dispatch()
            })?;
        Ok(Some(PublicContactClaim {
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallet_id: self.wallet_id,
            generation: Arc::clone(&self.generation),
            sender: *sender,
            recipient: *recipient,
            attempt,
            held: true,
        }))
    }

    pub(in crate::wallet::identity::network) async fn sender_identity_now(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_info(&wm)
            .map_err(|_| PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    async fn send_claimed_contact_request<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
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

        match self
            .find_sent_contact_request(sender_identity_id, recipient_identity_id, account_reference)
            .await
        {
            Ok((Some(request), _)) => {
                let _lifecycle = self.generation.payment_guard().await;
                if !self.is_current_generation().await {
                    return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                        self.wallet_id,
                    )));
                }
                tracing::info!(
                    sender = %sender_identity_id,
                    recipient = %recipient_identity_id,
                    account_reference,
                    "contact request already on Platform; adopting it instead of sending another"
                );
                return self
                    .record_sent_contact_request(
                        sender_identity_id,
                        recipient_identity_id,
                        request,
                        account_index,
                        contact_xpub_ext,
                    )
                    .await;
            }
            Ok((None, _)) => {}
            Err(error) => tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                %error,
                "could not read whether the contact request is on Platform already; sending it"
            ),
        }

        let shielded_address = self
            .contact_shielded_address(
                sender_identity_id,
                recipient_identity_id,
                account_reference,
                crypto,
            )
            .await?;

        let prepared = self
            .sdk
            .prepare_contact_request(shielded_address.as_ref().map(|derived| derived.address))
            .await
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            let identity = self.sender_identity_now(sender_identity_id).await?;
            contact_request_signing_key(
                &identity,
                &attempts,
                prepared.contact_request_document_type(),
                &self.sdk.stopped_key_types(),
            )?
            .cloned()
            .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                identity_id: *sender_identity_id,
                purposes: vec![Purpose::AUTHENTICATION],
                security_levels: prepared
                    .signing_security_level_requirement()
                    .document_signing_levels(),
                key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                transition: "a contactRequest document transition".to_string(),
            })
        };
        let first_signing_key = select_signing_key().await?;

        let shared_secret = crypto
            .ecdh_shared_secret(&sender_enc_path, &recipient_enc_pubkey)
            .await?;

        let gated = GatedSigner::new(&attempts, self);
        let signed = attempts
            .sign_with_a_usable_key_after(
                first_signing_key,
                select_signing_key,
                |signing_public_key| {
                    let params = SendContactRequestParams {
                        prepared: prepared.clone(),
                        sender_identity: sender_identity.clone(),
                        recipient_identity: recipient_identity.clone(),
                        sender_key_index,
                        recipient_key_index,
                        account_reference,
                        account_label: account_label.clone(),
                        auto_accept_proof: auto_accept_proof.clone(),
                        shared_secret: shared_secret.clone(),
                        expected_recipient_pubkey: recipient_enc_pubkey,
                        xpub_bytes: xpub_bytes.clone(),
                        signing_public_key,
                        signer: &gated as &(dyn Signer<IdentityPublicKey> + Send + Sync),
                    };
                    let gated = &gated;
                    async move {
                        self.sdk_writer
                            .sign_contact_request(params)
                            .await
                            .map_err(|error| {
                                if gated.removed() {
                                    PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                                        self.wallet_id,
                                    ))
                                } else {
                                    error
                                }
                            })
                    }
                },
            )
            .await?;

        let SignedContactRequest {
            state_transition, ..
        } = signed;
        if let Some(shielded_address) = &shielded_address {
            self.check_contact_shielded_address(shielded_address)
                .await?;
        }
        let delivery = Box::pin(broadcast_tracking_delivery(
            &self.sdk,
            &state_transition,
            None,
        ))
        .await;
        let confirmed = match delivery {
            BroadcastDelivery::NeverDelivered(error) => {
                return Err(PlatformWalletError::Sdk(error).before_dispatch());
            }
            BroadcastDelivery::MaybeDelivered(error) if carries_consensus_rejection(&error) => {
                Err(error)
            }
            BroadcastDelivery::Admitted | BroadcastDelivery::MaybeDelivered(_) => {
                Box::pin(<Document as Waitable>::wait_for_response(
                    &self.sdk,
                    state_transition.clone(),
                    None,
                ))
                .await
            }
        };
        let document = match confirmed {
            Ok(document) => document,
            Err(error) => {
                self.hold_unconfirmed_public_request(
                    sender_identity_id,
                    recipient_identity_id,
                    state_transition,
                    account_reference,
                    account_index,
                    contact_xpub_ext,
                )
                .await;
                return Err(PlatformWalletError::Sdk(unconfirmed(error)));
            }
        };

        let encrypted_public_key = document
            .properties()
            .get("encryptedPublicKey")
            .and_then(|v: &Value| v.to_binary_bytes().ok())
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "broadcast contactRequest lacks a readable encryptedPublicKey; \
                     the on-chain doc will reconcile on the next sync"
                        .to_string(),
                )
            })?;
        let mut contact_request = ContactRequest::new(
            *sender_identity_id,
            *recipient_identity_id,
            sender_key_index,
            recipient_key_index,
            account_reference,
            encrypted_public_key,
            document.created_at_core_block_height().unwrap_or(0),
            document.created_at().unwrap_or(0),
        );
        contact_request.encrypted_account_label = document
            .properties()
            .get("encryptedAccountLabel")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        contact_request.encrypted_shielded_address = document
            .properties()
            .get(ENCRYPTED_SHIELDED_ADDRESS)
            .and_then(|v: &Value| v.to_binary_bytes().ok());

        self.record_sent_contact_request(
            sender_identity_id,
            recipient_identity_id,
            contact_request,
            account_index,
            contact_xpub_ext,
        )
        .await
    }

    pub(in crate::wallet::identity::network) async fn record_sent_contact_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        request: ContactRequest,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) -> Result<ContactRequest, PlatformWalletError> {
        {
            let mut wm = self.wallet_manager.write().await;
            let managed = self
                .current_wallet_info_mut(&mut wm)?
                .identity_manager
                .managed_identity_mut(sender)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
            let outcome = track_sent_contact_request(managed, &request, &self.persister)?;
            let newer = (outcome == SentContactRequestOutcome::Superseded)
                .then(|| managed.dashpay().outgoing_request(recipient).cloned())
                .flatten();
            if let Some(newer) = newer {
                tracing::info!(
                    sender = %sender,
                    recipient = %recipient,
                    account_reference = request.account_reference,
                    tracked_reference = newer.account_reference,
                    "a newer contact request is tracked for the pair; the older one is not \
                     recorded over it"
                );
                return Ok(newer);
            }
        }
        self.register_sent_request_account(sender, recipient, account_index, contact_xpub)
            .await;
        Ok(request)
    }

    pub(in crate::wallet::identity::network) async fn record_settled_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        request: ContactRequest,
        attempt: u64,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) -> Result<Option<ContactRequest>, PlatformWalletError> {
        {
            let mut wm = self.wallet_manager.write().await;
            let managed = self
                .current_wallet_info_mut(&mut wm)?
                .identity_manager
                .managed_identity_mut(sender)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
            let dashpay = managed.dashpay();
            if !dashpay
                .unconfirmed_public_request(recipient)
                .is_some_and(|held| held.attempt == attempt)
            {
                let tracked = dashpay
                    .outgoing_request(recipient)
                    .is_some_and(|tracked| tracked.account_reference == request.account_reference);
                return Ok(tracked.then_some(request));
            }
            let outcome = track_sent_contact_request(managed, &request, &self.persister)?;
            managed.settle_unconfirmed_public_request(recipient, attempt);
            if outcome == SentContactRequestOutcome::Superseded {
                return Ok(None);
            }
        }
        self.register_sent_request_account(sender, recipient, account_index, contact_xpub)
            .await;
        Ok(Some(request))
    }

    async fn register_sent_request_account(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) {
        if let Err(error) = self
            .register_contact_account(sender, recipient, account_index, contact_xpub)
            .await
        {
            tracing::warn!(
                sender = %sender,
                recipient = %recipient,
                %error,
                "contact request recorded as sent; its receiving account is not registered yet, \
                 the next sync registers it"
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn hold_unconfirmed_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        transition: StateTransition,
        account_reference: u32,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) {
        let mut wm = self.wallet_manager.write().await;
        if let Some(managed) = generation_info_mut(&mut wm, &self.wallet_id, &self.generation)
            .and_then(|info| info.identity_manager.managed_identity_mut(sender))
        {
            managed.hold_unconfirmed_public_request(
                *recipient,
                transition,
                account_reference,
                account_index,
                contact_xpub,
            );
        }
    }

    pub(in crate::wallet::identity::network) async fn find_sent_contact_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        account_reference: u32,
    ) -> Result<(Option<ContactRequest>, u64), PlatformWalletError> {
        let query = sent_contact_request_query(sender, recipient, account_reference)?;
        let (documents, metadata) = Document::fetch_many_with_metadata(&self.sdk, query, None)
            .await
            .map_err(PlatformWalletError::Sdk)?;
        let request = documents
            .values()
            .flatten()
            .filter(|document| {
                document.owner_id() == *sender
                    && document
                        .properties()
                        .get("toUserId")
                        .and_then(|value: &Value| value.to_identifier().ok())
                        == Some(*recipient)
            })
            .find_map(|document| {
                Self::parse_sent_contact_request_doc(document, *sender, *recipient)
            })
            .filter(|request| request.account_reference == account_reference);
        Ok((request, metadata.height))
    }

    /// Whether a public contact request from `sender` to `recipient` is awaiting
    /// proved confirmation.
    pub async fn public_contact_request_unconfirmed(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        Ok(wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?
            .dashpay()
            .public_contact_request_unconfirmed(recipient))
    }

    pub(in crate::wallet::identity::network) async fn settle_unconfirmed_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        broadcast_again: bool,
    ) -> Result<Option<ContactRequest>, PlatformWalletError> {
        let held = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
                .and_then(|info| info.identity_manager.managed_identity(sender))
                .and_then(|managed| {
                    managed
                        .dashpay()
                        .unconfirmed_public_request(recipient)
                        .cloned()
                })
        };
        let Some(held) = held else {
            return Ok(None);
        };
        let outcome = self
            .sdk
            .state_transition_outcome(&held.transition, OutcomeEvidence::default())
            .await
            .map_err(PlatformWalletError::Sdk)?;
        let (found, read_at) = self
            .find_sent_contact_request(sender, recipient, held.account_reference)
            .await?;
        let settled = match outcome {
            TransitionOutcome::CannotExecute(_) => true,
            TransitionOutcome::ExecutedOrSuperseded { consumed_by_height } => {
                read_at >= consumed_by_height
            }
            TransitionOutcome::StillPossible { .. } => false,
        };
        if found.is_none() && !settled {
            if broadcast_again && matches!(outcome, TransitionOutcome::StillPossible { .. }) {
                let _lifecycle = self.generation.payment_guard().await;
                let _dispatching = self.persister.held_request_dispatch().await;
                if self
                    .may_broadcast_held_public_request(sender, recipient, held.attempt)
                    .await
                {
                    let delivery =
                        broadcast_tracking_delivery(&self.sdk, &held.transition, None).await;
                    tracing::debug!(
                        sender = %sender,
                        recipient = %recipient,
                        ?delivery,
                        "unconfirmed public contact request broadcast again"
                    );
                }
            }
            return Ok(None);
        }
        let _lifecycle = self.generation.payment_guard().await;
        if !self.is_current_generation().await {
            return Ok(None);
        }
        match found {
            Some(request) => {
                self.record_settled_public_request(
                    sender,
                    recipient,
                    request,
                    held.attempt,
                    held.account_index,
                    held.contact_xpub,
                )
                .await
            }
            None => {
                let mut wm = self.wallet_manager.write().await;
                if let Some(managed) =
                    generation_info_mut(&mut wm, &self.wallet_id, &self.generation)
                        .and_then(|info| info.identity_manager.managed_identity_mut(sender))
                {
                    managed.settle_unconfirmed_public_request(recipient, held.attempt);
                }
                Ok(None)
            }
        }
    }

    async fn may_broadcast_held_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        attempt: u64,
    ) -> bool {
        let wm = self.wallet_manager.read().await;
        if self.persister.private_payments_unrestored() {
            return false;
        }
        wm.get_wallet_info(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .and_then(|info| info.identity_manager.managed_identity(sender))
            .is_some_and(|managed| {
                let dashpay = managed.dashpay();
                dashpay
                    .unconfirmed_public_request(recipient)
                    .is_some_and(|held| held.attempt == attempt)
                    && !dashpay.private_payments_unrestored()
                    && !dashpay.private_store_read_rewound()
                    && private_pair_refusal(managed, &self.persister, sender, recipient).is_ok()
            })
    }

    pub(in crate::wallet::identity::network) async fn settle_unconfirmed_public_request_logged(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        broadcast_again: bool,
    ) -> Option<ContactRequest> {
        match Box::pin(self.settle_unconfirmed_public_request(sender, recipient, broadcast_again))
            .await
        {
            Ok(recorded) => recorded,
            Err(error) => {
                tracing::warn!(
                    sender = %sender,
                    recipient = %recipient,
                    %error,
                    "an unconfirmed public contact request could not be settled; it stays held"
                );
                None
            }
        }
    }

    pub(super) async fn settle_unconfirmed_public_requests(&self) {
        let pairs: Vec<(Identifier, Identifier)> = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
                .map(|info| {
                    info.identity_manager
                        .all_identities()
                        .iter()
                        .filter_map(|identity| {
                            info.identity_manager.managed_identity(&identity.id())
                        })
                        .flat_map(|managed| {
                            let sender = managed.identity.id();
                            managed
                                .dashpay()
                                .unconfirmed_public_request_recipients()
                                .into_iter()
                                .map(move |recipient| (sender, recipient))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        for (sender, recipient) in pairs {
            self.settle_unconfirmed_public_request_logged(&sender, &recipient, true)
                .await;
        }
    }

    pub(in crate::wallet::identity::network) async fn prepare_contact_request<C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        auto_accept_proof: AutoAcceptProofSource,
        crypto: &C,
    ) -> Result<PreparedContactRequest, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let (sender_identity, identity_index) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let managed = info
                .identity_manager
                .managed_identity(sender_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender_identity_id))?;
            let index = managed
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(
                    *sender_identity_id,
                ))?;
            (managed.identity.clone(), index)
        };

        let recipient_identity = Identity::fetch(&self.sdk, *recipient_identity_id)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch recipient identity: {e}"
                ))
            })?
            .ok_or_else(|| PlatformWalletError::IdentityNotFound(*recipient_identity_id))?;

        let sender_encryption_key = select_own_encryption_key(&sender_identity)?.clone();
        let sender_key_index = sender_encryption_key.id();
        let recipient_key_index = select_recipient_key_index(&recipient_identity)?;

        let validation = validate_contact_request(
            &sender_identity,
            sender_key_index,
            &recipient_identity,
            recipient_key_index,
        );
        if !validation.is_valid {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Contact request failed pre-send validation: {}",
                validation.errors.join("; ")
            )));
        }
        for warning in &validation.warnings {
            tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                warning,
                "Contact request pre-send validation warning"
            );
        }

        let account_index: u32 = 0;
        let contact_xpub_ext = self
            .receiving_xpub_for(
                sender_identity_id,
                recipient_identity_id,
                account_index,
                crypto,
            )
            .await?;
        let xpub_bytes = CompactXpub {
            parent_fingerprint: contact_xpub_ext.parent_fingerprint.to_bytes(),
            chain_code: contact_xpub_ext.chain_code.to_bytes(),
            public_key: contact_xpub_ext.public_key.to_compressed(),
        }
        .to_bytes()
        .to_vec();

        let sender_enc_path = IdentityWallet::<B>::identity_auth_derivation_path(
            self.sdk.network,
            KeyDerivationType::ECDSA,
            identity_index,
            sender_encryption_key.id(),
        )?;

        let prior_reference = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(sender_identity_id))
                .and_then(|managed| managed.prior_sent_account_reference(recipient_identity_id))
        };
        let account_reference = {
            let previous_version = match prior_reference {
                Some(prior) => Some(
                    crypto
                        .unmask_account_reference(&sender_enc_path, &xpub_bytes, prior)
                        .await?
                        .0,
                ),
                None => None,
            };
            let version = match previous_version {
                Some(v) if v >= 15 => {
                    tracing::warn!(
                        recipient = %recipient_identity_id,
                        "accountReference rotation version saturated at 15"
                    );
                    15
                }
                Some(v) => v + 1,
                None => 0,
            };
            crypto
                .account_reference(&sender_enc_path, &xpub_bytes, account_index, version)
                .await?
        };
        if prior_reference == Some(account_reference) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "no account reference version is left for another contact request to \
                 {recipient_identity_id}: version 15 is used, and this request would repeat the \
                 one already sent"
            )));
        }

        let auto_accept_proof = match auto_accept_proof {
            AutoAcceptProofSource::None => None,
            AutoAcceptProofSource::Provided(p) => Some(p),
            AutoAcceptProofSource::SignWithKey { secret_key, expiry } => {
                Some(sign_auto_accept_proof(
                    &secret_key,
                    sender_identity_id,
                    recipient_identity_id,
                    account_reference,
                    expiry,
                ))
            }
        };

        let recipient_enc_pubkey = {
            let key = recipient_identity
                .public_keys()
                .get(&recipient_key_index)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Recipient identity has no key at index {recipient_key_index}"
                    ))
                })?;
            PublicKey::from_slice(key.data().as_slice()).map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Recipient encryption public key is invalid: {e}"
                ))
            })?
        };

        Ok(PreparedContactRequest {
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
        })
    }
}

impl DashPayView<'_> {
    /// Send a contact request from a scanned DIP-15 auto-accept QR URI.
    pub async fn send_contact_request_from_qr<S, C>(
        &self,
        sender_identity_id: &Identifier,
        uri: &str,
        signer: &S,
        crypto: &C,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let (username, key_blob) = parse_dashpay_contact_uri(uri)?;
        let recipient_id = self.resolve_name(&username).await?.ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "auto-accept QR username '{username}' did not resolve to an identity"
            ))
        })?;
        let (secret_key, expiry) = decode_auto_accept_key_blob(&key_blob)?;
        self.send_contact_request_with_external_signer(
            sender_identity_id,
            &recipient_id,
            None,
            AutoAcceptProofSource::SignWithKey { secret_key, expiry },
            signer,
            crypto,
        )
        .await
    }
}

/// Lifecycle gate state for [`GatedSigner`].
pub(in crate::wallet::identity::network) enum SigningGate {
    Unsigned,
    Gated { _gate: OwnedRwLockReadGuard<()> },
    Removed,
}

/// Signer wrapper that acquires the wallet generation's lifecycle gate once a
/// signature returns and refuses if the wallet was removed/replaced while
/// signing. Shared with `key_limits` and `dpns_marketplace`.
pub(in crate::wallet::identity::network) struct GatedSigner<
    'a,
    S: ?Sized,
    B: TransactionBroadcaster + ?Sized,
> {
    pub(in crate::wallet::identity::network) signer: &'a S,
    pub(in crate::wallet::identity::network) wallet: &'a IdentityWallet<B>,
    pub(in crate::wallet::identity::network) gate: Mutex<SigningGate>,
}

impl<'a, S: ?Sized, B: TransactionBroadcaster + ?Sized> GatedSigner<'a, S, B> {
    pub(in crate::wallet::identity::network) fn new(
        signer: &'a S,
        wallet: &'a IdentityWallet<B>,
    ) -> Self {
        Self {
            signer,
            wallet,
            gate: Mutex::new(SigningGate::Unsigned),
        }
    }

    fn gate(&self) -> MutexGuard<'_, SigningGate> {
        lock_unpoisoned(&self.gate)
    }

    pub(in crate::wallet::identity::network) fn removed(&self) -> bool {
        matches!(*self.gate(), SigningGate::Removed)
    }

    async fn hold_gate_after_signing(&self) -> Result<(), ProtocolError> {
        if matches!(*self.gate(), SigningGate::Gated { .. }) {
            return Ok(());
        }
        let guard = self.wallet.generation.payment_guard_owned().await;
        let current = self
            .wallet
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.wallet.generation));
        if current {
            *self.gate() = SigningGate::Gated { _gate: guard };
            Ok(())
        } else {
            *self.gate() = SigningGate::Removed;
            Err(ProtocolError::Generic(
                "the wallet was removed while the host signed: nothing is sent".to_string(),
            ))
        }
    }
}

impl<S: ?Sized, B: TransactionBroadcaster + ?Sized> std::fmt::Debug for GatedSigner<'_, S, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GatedSigner")
    }
}

#[async_trait::async_trait]
impl<S, B> Signer<IdentityPublicKey> for GatedSigner<'_, S, B>
where
    S: Signer<IdentityPublicKey> + ?Sized + Send + Sync,
    B: TransactionBroadcaster + ?Sized + Send + Sync,
{
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let signature = self.signer.sign(key, data).await?;
        self.hold_gate_after_signing().await?;
        Ok(signature)
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let witness = self.signer.sign_create_witness(key, data).await?;
        self.hold_gate_after_signing().await?;
        Ok(witness)
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.signer.can_sign_with(key)
    }
}
