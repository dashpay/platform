//! DashPay `contactInfo` document sync and publish (self-encrypted alias/note/hidden).

use std::collections::BTreeMap;

use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dash_sdk::drive::query::{OrderClause, SelectProjection, WhereClause, WhereOperator};
use dash_sdk::platform::{DocumentQuery, FetchMany};
use dpp::dashcore::key::rand::{rng, RngCore};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::{Document, DocumentV0, DocumentV0Getters, INITIAL_REVISION};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, SecurityLevel};
use dpp::platform_value::{platform_value, Value};
use dpp::prelude::Identifier;
use key_wallet::bip32::KeyDerivationType;
use platform_encryption::{decrypt_enc_to_user_id, decrypt_private_data};

use super::contact_requests::{select_own_encryption_key, ContactCryptoProvider};
use super::sdk_writer::PutDocumentParams;
use super::signing_key::SigningAttempts;
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
    PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::util::now_ms;
use crate::wallet::identity::crypto::contact_info::{
    decode_private_data, derive_contact_info_keys, encode_private_data_bounded,
    ContactInfoPrivateData,
};

const CONTACT_INFO_PAGE: u32 = 100;

/// Paginated `contactInfo` query bound to the `ownerIdAndUpdatedAt` index.
pub(super) fn contact_info_docs_query(
    identity_id: &Identifier,
    start: Option<Start>,
) -> Result<DocumentQuery, PlatformWalletError> {
    Ok(DocumentQuery {
        select: SelectProjection::documents(),
        data_contract: super::dashpay_contract()?,
        document_type_name: "contactInfo".to_string(),
        where_clauses: vec![WhereClause {
            field: "$ownerId".to_string(),
            operator: WhereOperator::Equal,
            value: platform_value!(identity_id),
        }],
        time_range_clauses: vec![],
        integer_range_clauses: vec![],
        sub_queries: vec![],
        group_by: vec![],
        having: vec![],
        order_by_clauses: vec![OrderClause {
            field: "$updatedAt".to_string(),
            ascending: true,
        }],
        limit: CONTACT_INFO_PAGE,
        offset: None,
        start,
    })
}

struct DecryptedContactInfo {
    contact_id: Identifier,
    data: ContactInfoPrivateData,
}

/// Public, key-free fields of a fetched `contactInfo` document.
pub(super) struct RawContactInfoDoc {
    doc_id: Identifier,
    revision: u64,
    root_index: u32,
    derivation_index: u32,
    enc_to_user_id: [u8; 32],
    private_data: Vec<u8>,
}

/// Outcome of [`DashPayView::set_contact_info_with_external_signer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactInfoPublishOutcome {
    /// Document created/updated on Platform.
    Published,
    /// Local state updated; publish deferred until ≥2 established contacts (DIP-15).
    DeferredUntilTwoContacts,
    /// Local state updated; publish skipped for watch-only/seedless identity without HD slot.
    SkippedWatchOnly,
}

fn map_persist_err(e: impl std::fmt::Display) -> PlatformWalletError {
    PlatformWalletError::Persistence(format!("contactInfo metadata not persisted: {e}"))
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Paginated owner-scoped scan of `contactInfo` documents plus the
    /// `rootEncryptionKeyIndex -> max(derivationEncryptionKeyIndex)` high-water map.
    pub(super) async fn fetch_contact_info_docs(
        &self,
        identity_id: &Identifier,
    ) -> Result<(Vec<RawContactInfoDoc>, BTreeMap<u32, u32>), PlatformWalletError> {
        let mut docs: Vec<(Identifier, Option<Document>)> = Vec::new();
        let mut start: Option<Start> = None;
        loop {
            let query = contact_info_docs_query(identity_id, start.clone())?;
            let page = Document::fetch_many(&self.sdk, query)
                .await
                .map_err(PlatformWalletError::Sdk)?;
            let page_len = page.len();
            let last_id = page.keys().last().copied();
            docs.extend(page);

            if page_len < CONTACT_INFO_PAGE as usize {
                break;
            }
            match last_id {
                Some(id) => start = Some(Start::StartAfter(id.to_buffer().to_vec())),
                None => break,
            }
        }

        let mut out = Vec::new();
        let mut high_water: BTreeMap<u32, u32> = BTreeMap::new();
        for (doc_id, maybe_doc) in &docs {
            let Some(doc) = maybe_doc else { continue };
            let props = doc.properties();
            let (Some(root_index), Some(derivation_index)) = (
                props
                    .get("rootEncryptionKeyIndex")
                    .and_then(|v: &Value| v.to_integer::<u32>().ok()),
                props
                    .get("derivationEncryptionKeyIndex")
                    .and_then(|v: &Value| v.to_integer::<u32>().ok()),
            ) else {
                tracing::warn!(owner = %identity_id, doc = %doc_id, "contactInfo missing key indices");
                continue;
            };
            high_water
                .entry(root_index)
                .and_modify(|m| *m = (*m).max(derivation_index))
                .or_insert(derivation_index);
            let (Some(enc_to_user_id), Some(private_data)) = (
                props
                    .get("encToUserId")
                    .and_then(|v: &Value| v.to_binary_bytes().ok()),
                props
                    .get("privateData")
                    .and_then(|v: &Value| v.to_binary_bytes().ok()),
            ) else {
                tracing::warn!(owner = %identity_id, doc = %doc_id, "contactInfo missing payload fields");
                continue;
            };
            let Ok(enc_to_user_id): Result<[u8; 32], _> = enc_to_user_id.as_slice().try_into()
            else {
                tracing::warn!(owner = %identity_id, doc = %doc_id, "contactInfo encToUserId is not 32 bytes");
                continue;
            };
            out.push(RawContactInfoDoc {
                doc_id: *doc_id,
                revision: doc.revision().unwrap_or(INITIAL_REVISION),
                root_index,
                derivation_index,
                enc_to_user_id,
                private_data,
            });
        }
        Ok((out, high_water))
    }

    async fn fetch_decrypted_contact_infos(
        &self,
        identity_id: &Identifier,
    ) -> Result<(Vec<DecryptedContactInfo>, BTreeMap<u32, u32>), PlatformWalletError> {
        let (raw_docs, high_water) = self.fetch_contact_info_docs(identity_id).await?;
        let (identity_index, wallet_snapshot) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let managed = info
                .identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let Some(identity_index) = managed.identity_index else {
                return Ok((Vec::new(), high_water));
            };
            let wallet = wm
                .get_wallet(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            (identity_index, wallet.clone())
        };

        let mut out = Vec::new();
        for raw in &raw_docs {
            let keys = match derive_contact_info_keys(
                &wallet_snapshot,
                self.sdk.network,
                identity_index,
                raw.root_index,
                raw.derivation_index,
            ) {
                Ok(k) => k,
                Err(e) => {
                    tracing::warn!(owner = %identity_id, doc = %raw.doc_id, error = %e, "contactInfo key derivation failed");
                    continue;
                }
            };
            let contact_id = Identifier::from(decrypt_enc_to_user_id(
                &keys.enc_to_user_id_key,
                &raw.enc_to_user_id,
            ));
            let data = match decrypt_private_data(&keys.private_data_key, &raw.private_data)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!("privateData decrypt: {e}"))
                })
                .and_then(|plain| decode_private_data(&plain))
            {
                Ok(d) => d,
                Err(e) => {
                    tracing::warn!(owner = %identity_id, doc = %raw.doc_id, error = %e, "contactInfo privateData decode failed");
                    continue;
                }
            };
            out.push(DecryptedContactInfo { contact_id, data });
        }
        Ok((out, high_water))
    }

    /// Sync `contactInfo` documents for all wallet-owned identities (decrypting
    /// inline for resident-seed wallets, or deferring to the pending crypto queue
    /// for seedless wallets).
    pub async fn sync_contact_infos(&self) -> Result<u32, PlatformWalletError> {
        let (identity_ids, has_resident_keys): (Vec<Identifier>, bool) = {
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
                return Ok(0);
            };
            let ids = info
                .identity_manager
                .wallet_identities
                .values()
                .flat_map(|inner| inner.values().map(|m| m.id()))
                .collect();
            let has_resident_keys = wm
                .get_wallet(&self.wallet_id)
                .map(|w| w.has_seed())
                .unwrap_or(false);
            (ids, has_resident_keys)
        };

        let mut applied = 0u32;
        for identity_id in identity_ids {
            if !has_resident_keys {
                self.enqueue_contact_info_decrypt(&identity_id).await;
                continue;
            }
            let infos = match self.fetch_decrypted_contact_infos(&identity_id).await {
                Ok((v, _)) => v,
                Err(e) => {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %e,
                        "contactInfo sync failed for identity; continuing"
                    );
                    continue;
                }
            };
            if infos.is_empty() {
                continue;
            }
            let mut wm = self.wallet_manager.write().await;
            let Some(managed) = wm
                .get_wallet_info_mut(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity_mut(&identity_id))
            else {
                continue;
            };
            for decrypted in infos {
                if managed
                    .set_contact_metadata(&decrypted.contact_id, decrypted.data, &self.persister)
                    .map_err(map_persist_err)?
                {
                    applied += 1;
                }
            }
        }
        Ok(applied)
    }

    async fn enqueue_contact_info_decrypt(&self, owner_id: &Identifier) {
        let entry = PendingContactCrypto {
            owner_identity_id: *owner_id,
            contact_id: *owner_id,
            op: PendingContactCryptoOp::ContactInfoDecrypt,
            enqueued_at_ms: now_ms(),
        };
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(owner_id) else {
            tracing::warn!(
                owner = %owner_id,
                "contactInfo-decrypt enqueue for a non-resident identity; dropping"
            );
            return;
        };
        upsert_pending_contact_crypto(managed.dashpay_pending_contact_crypto_mut(), entry.clone());
        let changeset = PlatformWalletChangeSet {
            pending_contact_crypto_added: vec![entry],
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                owner = %owner_id,
                error = %e,
                "failed to persist contactInfo-decrypt enqueue; will re-enqueue next sweep"
            );
        }
    }

    /// Drain a deferred `ContactInfoDecrypt` entry via the signer-backed `crypto`.
    pub(super) async fn drain_contact_info_decrypt<C: ContactCryptoProvider + Sync>(
        &self,
        owner_id: &Identifier,
        crypto: &C,
    ) -> Result<usize, PlatformWalletError> {
        let identity_index = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(owner_id))
                .and_then(|m| m.identity_index)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "ContactInfoDecrypt: {owner_id} is not a wallet-owned identity with an HD index"
                    ))
                })?
        };

        let (raw_docs, _) = self.fetch_contact_info_docs(owner_id).await?;
        let mut decoded: Vec<(Identifier, ContactInfoPrivateData)> = Vec::new();
        for raw in &raw_docs {
            let root_path = super::identity_auth_derivation_path_for_type(
                self.sdk.network,
                KeyDerivationType::ECDSA,
                identity_index,
                raw.root_index,
            )?;
            let opened = crypto
                .contact_info_open(
                    &root_path,
                    raw.derivation_index,
                    &raw.enc_to_user_id,
                    &raw.private_data,
                )
                .await?;
            match decode_private_data(&opened.private_data) {
                Ok(data) => decoded.push((Identifier::from(opened.contact_id), data)),
                Err(e) => {
                    tracing::warn!(
                        owner = %owner_id,
                        error = %e,
                        "drain: contactInfo privateData decode failed; skipping doc"
                    );
                }
            }
        }

        let mut applied = 0usize;
        let mut wm = self.wallet_manager.write().await;
        if let Some(managed) = wm
            .get_wallet_info_mut(&self.wallet_id)
            .and_then(|info| info.identity_manager.managed_identity_mut(owner_id))
        {
            for (contact_id, data) in decoded {
                if managed
                    .set_contact_metadata(&contact_id, data, &self.persister)
                    .map_err(map_persist_err)?
                {
                    applied += 1;
                }
            }
        }
        Ok(applied)
    }

    /// Set alias/note/hidden for an established contact, persist locally, and
    /// publish (create or update) the `contactInfo` document on Platform.
    #[allow(clippy::too_many_arguments)]
    pub async fn set_contact_info_with_external_signer<S, C>(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        alias: Option<String>,
        note: Option<String>,
        display_hidden: bool,
        signer: &S,
        crypto: &C,
    ) -> Result<ContactInfoPublishOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let metadata = ContactInfoPrivateData {
            alias_name: alias,
            note,
            display_hidden,
            accepted_accounts: Vec::new(),
        };
        let plaintext = encode_private_data_bounded(&metadata)?;
        let dashpay_contract = super::dashpay_contract()?;

        let (established_count, identity_index, root_key_id) = {
            let mut wm = self.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let managed = info
                .identity_manager
                .managed_identity_mut(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            if !managed
                .set_contact_metadata(contact_id, metadata.clone(), &self.persister)
                .map_err(map_persist_err)?
            {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "Contact {contact_id} is not established for identity {identity_id}"
                )));
            }
            let established_count = managed.dashpay().established_contacts().len();
            let identity_index = managed.identity_index;
            let root_key_id = select_own_encryption_key(&managed.identity)
                .ok()
                .map(|k| k.id());
            (established_count, identity_index, root_key_id)
        };

        if established_count < 2 {
            tracing::info!(
                identity = %identity_id,
                contact = %contact_id,
                established_count,
                "contactInfo publish deferred (DIP-15: needs ≥2 established contacts); local state updated"
            );
            return Ok(ContactInfoPublishOutcome::DeferredUntilTwoContacts);
        }

        let Some(identity_index) = identity_index else {
            tracing::info!(
                identity = %identity_id,
                "contactInfo publish skipped for watch-only/seedless identity (no host-side signing hook); local state updated"
            );
            return Ok(ContactInfoPublishOutcome::SkippedWatchOnly);
        };

        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            let identity = self.sender_identity_now(identity_id).await?;
            super::usable_authentication_key(
                &identity,
                &attempts,
                dashpay_contract.id(),
                "contactInfo",
                &[SecurityLevel::HIGH, SecurityLevel::CRITICAL],
                &WALLET_SIGNING_KEY_TYPES,
                &self.sdk.stopped_key_types(),
            )?
            .cloned()
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "No HIGH or CRITICAL authentication key found on identity \
                     (required for document state transitions)"
                        .to_string(),
                )
            })
        };
        let signing_key = select_signing_key().await?;
        let root_key_id = root_key_id.ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "Identity has no ECDSA_SECP256K1 encryption key (required for contactInfo)"
                    .to_string(),
            )
        })?;

        let (raw_docs, high_water) = self.fetch_contact_info_docs(identity_id).await?;
        let mut existing: Option<(Identifier, u64, u32, u32)> = None;
        for raw in &raw_docs {
            let raw_root_path = super::identity_auth_derivation_path_for_type(
                self.sdk.network,
                KeyDerivationType::ECDSA,
                identity_index,
                raw.root_index,
            )?;
            if let Ok(opened) = crypto
                .contact_info_open(
                    &raw_root_path,
                    raw.derivation_index,
                    &raw.enc_to_user_id,
                    &raw.private_data,
                )
                .await
            {
                if opened.contact_id == contact_id.to_buffer() {
                    existing = Some((
                        raw.doc_id,
                        raw.revision,
                        raw.derivation_index,
                        raw.root_index,
                    ));
                    break;
                }
            }
        }

        let (doc_id, revision, derivation_index, write_root_id) = match existing {
            Some((id, rev, idx, root_idx)) => (Some(id), rev + 1, idx, root_idx),
            None => (
                None,
                INITIAL_REVISION,
                high_water.get(&root_key_id).map(|m| m + 1).unwrap_or(0),
                root_key_id,
            ),
        };

        let root_path = super::identity_auth_derivation_path_for_type(
            self.sdk.network,
            KeyDerivationType::ECDSA,
            identity_index,
            write_root_id,
        )?;
        let mut iv = [0u8; 16];
        rng().fill_bytes(&mut iv);
        let sealed = crypto
            .contact_info_seal(
                &root_path,
                derivation_index,
                &contact_id.to_buffer(),
                &plaintext,
                &iv,
            )
            .await?;

        let properties = BTreeMap::from([
            (
                "encToUserId".to_string(),
                Value::Bytes32(sealed.enc_to_user_id),
            ),
            (
                "rootEncryptionKeyIndex".to_string(),
                Value::U32(write_root_id),
            ),
            (
                "derivationEncryptionKeyIndex".to_string(),
                Value::U32(derivation_index),
            ),
            ("privateData".to_string(), Value::Bytes(sealed.private_data)),
        ]);
        let document = Document::V0(DocumentV0 {
            id: doc_id.unwrap_or_else(|| Identifier::from([0u8; 32])),
            owner_id: *identity_id,
            properties,
            revision: doc_id.map(|_| revision),
            ..Default::default()
        });
        let document_type = dashpay_contract
            .document_type_for_name("contactInfo")
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to get contactInfo document type: {e}"
                ))
            })?
            .to_owned_document_type();

        let (document, document_type) = (&document, &document_type);
        let (_document, owner_balance, metadata) = attempts
            .sign_with_a_usable_key_after(signing_key, select_signing_key, |signing_public_key| {
                self.sdk_writer.put_document(PutDocumentParams {
                    document: document.clone(),
                    document_type: document_type.clone(),
                    signing_public_key,
                    signer: &attempts as &(dyn Signer<IdentityPublicKey> + Send + Sync),
                })
            })
            .await?;
        self.persist_proven_owner_balance(identity_id, owner_balance, metadata)
            .await;

        tracing::info!(
            identity = %identity_id,
            contact = %contact_id,
            derivation_index,
            updated = doc_id.is_some(),
            "Published contactInfo document"
        );
        Ok(ContactInfoPublishOutcome::Published)
    }
}

#[cfg(test)]
mod pending_enqueue_tests {
    use std::sync::atomic::Ordering;

    use super::super::pending_crypto_tests::{fixture, remove_owner};

    #[tokio::test]
    async fn should_serialize_contact_info_enqueue_with_identity_removal() {
        let (iw, owner, backend) = fixture().await;
        iw.dashpay().enqueue_contact_info_decrypt(&owner).await;
        assert_eq!(backend.writes.load(Ordering::SeqCst), 1);
        remove_owner(&iw, &owner).await;
        iw.dashpay().enqueue_contact_info_decrypt(&owner).await;
        assert_eq!(backend.writes.load(Ordering::SeqCst), 1);
    }
}
