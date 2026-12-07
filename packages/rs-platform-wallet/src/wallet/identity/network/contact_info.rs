//! DashPay `contactInfo` document sync + publish.

use crate::WalletResult;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::{Document, DocumentV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::Value;
use dpp::prelude::Identifier;

use super::signing_key::SigningAttempts;
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::contact_info::{
    decode_private_data, derive_contact_info_keys, encode_private_data_bounded,
    ContactInfoPrivateData,
};

const CONTACT_INFO_PAGE: u32 = 100;

pub(super) fn contact_info_docs_query(
    identity_id: &Identifier,
    start: Option<
        dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start,
    >,
) -> WalletResult<dash_sdk::platform::DocumentQuery> {
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dpp::platform_value::platform_value;

    Ok(dash_sdk::platform::DocumentQuery {
        select: dash_sdk::drive::query::SelectProjection::documents(),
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

/// What the key that signs a `contactInfo` create or replace must be: an AUTHENTICATION key
/// of one of [`WALLET_SIGNING_KEY_TYPES`] at a level the DashPay `contact_info` type requires,
/// whose bounds cover `contactInfo` documents ([`SigningRequirement::document`]).
fn contact_info_signing_requirement(
    contact_info: DocumentTypeRef<'_>,
) -> SigningRequirement<'static> {
    SigningRequirement::document(
        contact_info.security_level_requirement(),
        DocumentSigningScope::Type {
            contract_id: contact_info.data_contract_id(),
            document_type_name: "contactInfo",
        },
    )
}

/// The key of `identity` that signs a `contactInfo` write by
/// [`contact_info_signing_requirement`], or the refusal of the write, before anything is built,
/// when the identity has no eligible key at all.
fn required_contact_info_signing_key(
    identity: &Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contact_info: DocumentTypeRef<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<IdentityPublicKey, PlatformWalletError> {
    contact_info_signing_requirement(contact_info)
        .select_or_refuse(
            identity,
            signer,
            "a contactInfo document transition",
            stopped,
        )
        .cloned()
}

/// One decrypted `contactInfo` document — the fields the sweep applies. (The
/// publish path's update-vs-create needs `doc_id`/`revision`/`derivation_index`
/// too; it reads those from [`RawContactInfoDoc`] before decrypting.)
struct DecryptedContactInfo {
    contact_id: Identifier,
    data: ContactInfoPrivateData,
}

/// A `contactInfo` document's public, key-free fields — the result of the paginated owner-scoped
/// scan. Shared by the resident sweep decrypt and the seedless publish/drain (which decrypt via the
/// signer), so the document fetch is single-sourced and no key material is needed to produce it.
pub(super) struct RawContactInfoDoc {
    doc_id: Identifier,
    revision: u64,
    root_index: u32,
    derivation_index: u32,
    enc_to_user_id: [u8; 32],
    private_data: Vec<u8>,
}

/// Outcome of [`IdentityWallet::set_contact_info_with_external_signer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactInfoPublishOutcome {
    /// The document was created/updated on Platform — synced cross-device.
    Published,
    /// Local state updated, but the document publish was DEFERRED by the DIP-15 privacy rule (the
    /// identity has fewer than two established contacts). A later edit, once a second contact is
    /// established, publishes everything.
    DeferredUntilTwoContacts,
    /// Local state updated, but publish is not possible for a watch-only / seedless identity (no HD
    /// slot to derive the self-encryption keys; the host-side signing hook lands this later).
    SkippedWatchOnly,
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    pub(super) async fn fetch_contact_info_docs(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<(Vec<RawContactInfoDoc>, std::collections::BTreeMap<u32, u32>)> {
        use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
        use dash_sdk::platform::FetchMany;
        use dpp::document::DocumentV0Getters;

        let mut docs: Vec<(Identifier, Option<Document>)> = Vec::new();
        let mut start: Option<Start> = None;
        loop {
            let query = contact_info_docs_query(identity_id, start.clone())?;

            let page = Document::fetch_many(&self.core.sdk, query)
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
        let mut high_water: std::collections::BTreeMap<u32, u32> =
            std::collections::BTreeMap::new();
        for (doc_id, maybe_doc) in docs.iter() {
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
                revision: doc.revision().unwrap_or(dpp::document::INITIAL_REVISION),
                root_index,
                derivation_index,
                enc_to_user_id,
                private_data,
            });
        }
        Ok((out, high_water))
    }

    /// Fetch + decrypt every `contactInfo` document owned by `identity_id` using the RESIDENT
    /// wallet — the signerless sweep's path. Built on the single-sourced
    /// [`Self::fetch_contact_info_docs`]; docs whose keys we can't derive or whose payload doesn't
    /// decrypt are skipped with a warning (a malformed doc must not abort the sync). Returns the
    /// decrypted docs + the same high-water map.
    async fn fetch_decrypted_contact_infos(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<(
        Vec<DecryptedContactInfo>,
        std::collections::BTreeMap<u32, u32>,
    )> {
        let (raw_docs, high_water) = self.fetch_contact_info_docs(identity_id).await?;

        let (identity_index, wallet_snapshot) = {
            let wm = self.core.wallet_manager.read().await;
            let info = self.core.registered_info(&wm).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id))
            })?;
            let managed = info
                .identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let Some(identity_index) = managed.identity_index else {
                return Ok((Vec::new(), high_water));
            };
            let wallet = wm.get_wallet(&self.core.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id))
            })?;
            (identity_index, wallet.clone())
        };

        let mut out = Vec::new();
        for raw in &raw_docs {
            let keys = match derive_contact_info_keys(
                &wallet_snapshot,
                self.core.sdk.network,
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

            let contact_id = Identifier::from(platform_encryption::decrypt_enc_to_user_id(
                &keys.enc_to_user_id_key,
                &raw.enc_to_user_id,
            ));
            let data = match platform_encryption::decrypt_private_data(
                &keys.private_data_key,
                &raw.private_data,
            )
            .map_err(PlatformWalletError::identity_failure("privateData decrypt"))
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

    /// Sync `contactInfo` documents for every wallet-owned identity: fetch, decrypt, and apply
    /// alias/note/hidden onto the matching established contacts.
    pub async fn sync_contact_infos(&self) -> WalletResult<u32> {
        let (identity_ids, has_resident_keys): (Vec<Identifier>, bool) = {
            let wm = self.core.wallet_manager.read().await;
            let Some(info) = self.core.registered_info(&wm) else {
                return Ok(0);
            };
            let ids = info
                .identity_manager
                .wallet_identities
                .values()
                .flat_map(|inner| inner.values().map(|m| m.id()))
                .collect();
            let has_resident_keys = wm
                .get_wallet(&self.core.wallet_id)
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
                Ok((v, _high_water)) => v,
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
            let mut wm = self.core.wallet_manager.write().await;
            let Some(info) = self.core.registered_info_mut(&mut wm) else {
                continue;
            };
            let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
                continue;
            };
            for decrypted in infos {
                if managed
                    .set_contact_metadata(&decrypted.contact_id, decrypted.data, &self.persister)
                    .map_err(PlatformWalletError::persistence_failure(
                        "contactInfo metadata not persisted",
                    ))?
                {
                    applied += 1;
                }
            }
        }
        Ok(applied)
    }

    /// Enqueue a per-owner `ContactInfoDecrypt` op for the signerless sweep to defer to the drain.
    /// Idempotent per owner — the dedup key uses `(owner, owner, ContactInfoDecrypt)` (contactInfo
    /// is owner-scoped, so the `contact_id` slot carries the owner as a sentinel; the op itself
    /// carries no payload — the drain re-fetches the latest published docs). Stores only the queue
    /// delta (no secret).
    async fn enqueue_contact_info_decrypt(&self, owner_id: &Identifier) {
        use crate::changeset::{
            upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
            PlatformWalletChangeSet,
        };
        let enqueued_at_ms = crate::util::now_ms();
        let entry = PendingContactCrypto {
            owner_identity_id: *owner_id,
            contact_id: *owner_id,
            op: PendingContactCryptoOp::ContactInfoDecrypt,
            enqueued_at_ms,
        };
        let mut wm = self.core.wallet_manager.write().await;
        let Some(info) = self.core.registered_info_mut(&mut wm) else {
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
                owner = %owner_id, error = %e,
                "failed to persist contactInfo-decrypt enqueue; will re-enqueue next sweep"
            );
        }
    }

    pub(super) async fn drain_contact_info_decrypt<C: super::ContactCryptoProvider + Sync>(
        &self,
        owner_id: &Identifier,
        crypto: &C,
    ) -> WalletResult<usize> {
        let identity_index = {
            let wm = self.core.wallet_manager.read().await;
            self.core.registered_info(&wm)
                .and_then(|info| info.identity_manager.managed_identity(owner_id))
                .and_then(|m| m.identity_index)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "ContactInfoDecrypt: {owner_id} is not a wallet-owned identity with an HD index"
                    ))
                })?
        };

        let (raw_docs, _high_water) = self.fetch_contact_info_docs(owner_id).await?;

        let mut decoded: Vec<(Identifier, ContactInfoPrivateData)> = Vec::new();
        for raw in &raw_docs {
            let root_path = super::identity_auth_derivation_path_for_type(
                self.core.sdk.network,
                key_wallet::bip32::KeyDerivationType::ECDSA,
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
                    tracing::warn!(owner = %owner_id, error = %e, "drain: contactInfo privateData decode failed; skipping doc");
                }
            }
        }

        let mut applied = 0usize;
        let mut wm = self.core.wallet_manager.write().await;
        if let Some(managed) = self
            .core
            .registered_info_mut(&mut wm)
            .and_then(|info| info.identity_manager.managed_identity_mut(owner_id))
        {
            for (contact_id, data) in decoded {
                if managed
                    .set_contact_metadata(&contact_id, data, &self.persister)
                    .map_err(PlatformWalletError::persistence_failure(
                        "contactInfo metadata not persisted",
                    ))?
                {
                    applied += 1;
                }
            }
        }
        Ok(applied)
    }

    /// Set alias / note / hidden for an established contact, persist locally, and publish (create
    /// or update) the corresponding `contactInfo` document on Platform.
    ///
    /// DIP-15 privacy rule: with fewer than two established contacts the document write is skipped
    /// (a single contactInfo would be trivially linkable to the pair's contactRequest); the local
    /// state still updates and the next edit after the second contact is established publishes
    /// normally.
    // External-signer entry point: the contact key, the three metadata fields
    // (alias / note / hidden), and the two signer/crypto handles are all
    // distinct caller inputs the FFI passes through verbatim — bundling them
    // would only move the argument list behind a single-use struct.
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
    ) -> WalletResult<ContactInfoPublishOutcome>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: super::ContactCryptoProvider + Sync,
    {
        use dpp::dashcore::key::rand::{rng, RngCore};
        use dpp::data_contract::accessors::v0::DataContractV0Getters;

        let metadata = ContactInfoPrivateData {
            alias_name: alias,
            note,
            display_hidden,
            accepted_accounts: Vec::new(),
        };

        let plaintext = encode_private_data_bounded(&metadata)?;

        let dashpay_contract = super::dashpay_contract()?;

        let (established_count, identity_index, root_key_id) = {
            let mut wm = self.core.wallet_manager.write().await;
            let info = self.core.registered_info_mut(&mut wm).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id))
            })?;
            let managed = info
                .identity_manager
                .managed_identity_mut(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            if !managed
                .set_contact_metadata(contact_id, metadata.clone(), &self.persister)
                .map_err(PlatformWalletError::persistence_failure(
                    "contactInfo metadata not persisted",
                ))?
            {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "Contact {contact_id} is not established for identity {identity_id}"
                )));
            }
            let established_count = managed.dashpay().established_contacts().len();
            let identity_index = managed.identity_index;
            let root_key_id =
                crate::wallet::identity::network::contact_requests::select_own_encryption_key(
                    &managed.identity,
                )
                .ok()
                .map(|k| k.id());
            (established_count, identity_index, root_key_id)
        };

        // 2. DIP-15 privacy gate.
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
        let contact_info_type = dashpay_contract
            .document_type_for_name("contactInfo")
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to get contactInfo document type: {e}"
                ))
            })?;
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            // The identity as the wallet holds it when the key is chosen, read after the lock
            // above is released (signer callbacks must not hold it): a key disabled or added
            // while the host was signing is judged as it stands.
            let identity = self.sender_identity_now(identity_id).await?;
            required_contact_info_signing_key(
                &identity,
                &attempts,
                contact_info_type,
                &self.core.sdk.stopped_key_types(),
            )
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
                self.core.sdk.network,
                key_wallet::bip32::KeyDerivationType::ECDSA,
                identity_index,
                raw.root_index,
            )?;
            match crypto
                .contact_info_open(
                    &raw_root_path,
                    raw.derivation_index,
                    &raw.enc_to_user_id,
                    &raw.private_data,
                )
                .await
            {
                Ok(opened) if opened.contact_id == contact_id.to_buffer() => {
                    existing = Some((
                        raw.doc_id,
                        raw.revision,
                        raw.derivation_index,
                        raw.root_index,
                    ));
                    break;
                }
                _ => continue,
            }
        }
        let (doc_id, revision, derivation_index, write_root_id) = match existing {
            Some((id, rev, idx, root_idx)) => (Some(id), rev + 1, idx, root_idx),
            None => {
                // Allocate the next index from the high-water mark over ALL owned
                // docs at THIS root (including skipped/undecryptable ones), not
                // just the decryptable subset — otherwise a skipped doc's slot
                // would collide on the unique index.
                let next_index = high_water.get(&root_key_id).map(|m| m + 1).unwrap_or(0);
                (
                    None,
                    dpp::document::INITIAL_REVISION,
                    next_index,
                    root_key_id,
                )
            }
        };

        let root_path = super::identity_auth_derivation_path_for_type(
            self.core.sdk.network,
            key_wallet::bip32::KeyDerivationType::ECDSA,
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
        let enc_to_user_id = sealed.enc_to_user_id;
        let private_data = sealed.private_data;

        let mut properties = std::collections::BTreeMap::new();
        properties.insert("encToUserId".to_string(), Value::Bytes32(enc_to_user_id));
        properties.insert(
            "rootEncryptionKeyIndex".to_string(),
            Value::U32(write_root_id),
        );
        properties.insert(
            "derivationEncryptionKeyIndex".to_string(),
            Value::U32(derivation_index),
        );
        properties.insert("privateData".to_string(), Value::Bytes(private_data));

        let document = Document::V0(DocumentV0 {
            contract_version: None,
            id: doc_id.unwrap_or_else(|| Identifier::from([0u8; 32])),
            owner_id: *identity_id,
            properties,
            revision: if doc_id.is_some() {
                Some(revision)
            } else {
                None
            },
            created_at: None,
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: None,
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
            editor_id: None,
        });

        let document_type = contact_info_type.to_owned_document_type();

        let (document, document_type) = (&document, &document_type);
        let (_document, owner_balance, metadata) = attempts
            .sign_with_a_usable_key_after(signing_key, select_signing_key, |signing_public_key| {
                self.put_document(super::sdk_writer::PutDocumentParams {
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
    #[tokio::test]
    async fn should_serialize_contact_info_enqueue_with_identity_removal() {
        let (iw, owner, backend) = super::super::pending_crypto_tests::fixture().await;
        iw.dashpay().enqueue_contact_info_decrypt(&owner).await;
        assert_eq!(backend.writes.load(std::sync::atomic::Ordering::SeqCst), 1);
        super::super::pending_crypto_tests::remove_owner(&iw, &owner).await;
        iw.dashpay().enqueue_contact_info_decrypt(&owner).await;
        assert_eq!(backend.writes.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod signing_key_tests {
    use super::super::key_selection::tests::{identity, typed_key};
    use super::super::signing_key::tests::{available, KeyFilter};
    use super::*;
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::{KeyID, KeyType, Purpose, SecurityLevel};
    use dpp::prelude::DataContract;

    fn auth_key(id: KeyID, key_type: KeyType, security_level: SecurityLevel) -> IdentityPublicKey {
        typed_key(id, Purpose::AUTHENTICATION, key_type, security_level)
    }

    /// The DashPay contract the wallet writes `contactInfo` documents of.
    fn dashpay() -> std::sync::Arc<DataContract> {
        super::super::dashpay_contract().expect("bundled DashPay contract")
    }

    fn contact_info(dashpay: &DataContract) -> DocumentTypeRef<'_> {
        dashpay
            .document_type_for_name("contactInfo")
            .expect("the contactInfo type")
    }

    fn pick(identity: &Identity) -> Option<KeyID> {
        let dashpay = dashpay();
        contact_info_signing_requirement(contact_info(&dashpay))
            .select(identity, &KeyFilter(|_| true), &StoppedKeyTypes::none())
            .unwrap()
            .map(|key| key.id())
    }

    #[test]
    fn should_select_high_and_critical_contact_info_keys_of_either_ecdsa_type() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
            for level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
                let subject = identity(vec![auth_key(1, key_type, level)]);
                assert_eq!(pick(&subject), Some(1), "{key_type:?}/{level:?}");
            }
        }
    }

    /// A key bound to the DashPay contract or to its `contactInfo` type signs a `contactInfo`
    /// write; a key bound to another contract, or to another DashPay type, does not.
    #[test]
    fn should_select_a_bound_key_only_when_its_bounds_cover_dashpay_contact_info() {
        use super::super::key_selection::tests::bound_key;
        use dpp::identity::identity_public_key::contract_bounds::ContractBounds;

        let dashpay_id = dashpay().id();
        let other_contract = Identifier::from([0x0E; 32]);
        let bound_to = |bounds: ContractBounds| {
            identity(vec![bound_key(1, SecurityLevel::HIGH, Some(bounds))])
        };
        for covering in [
            ContractBounds::SingleContract { id: dashpay_id },
            ContractBounds::SingleContractDocumentType {
                id: dashpay_id,
                document_type_name: "contactInfo".to_string(),
            },
        ] {
            assert_eq!(pick(&bound_to(covering.clone())), Some(1), "{covering:?}");
        }
        for elsewhere in [
            ContractBounds::SingleContract { id: other_contract },
            ContractBounds::SingleContractDocumentType {
                id: other_contract,
                document_type_name: "contactInfo".to_string(),
            },
            ContractBounds::SingleContractDocumentType {
                id: dashpay_id,
                document_type_name: "profile".to_string(),
            },
        ] {
            assert_eq!(pick(&bound_to(elsewhere.clone())), None, "{elsewhere:?}");
        }
    }

    #[test]
    fn should_select_the_high_hash160_key_of_an_all_hash160_authentication_layout() {
        let subject = identity(vec![
            auth_key(0, KeyType::ECDSA_HASH160, SecurityLevel::MASTER),
            auth_key(1, KeyType::ECDSA_HASH160, SecurityLevel::HIGH),
            auth_key(2, KeyType::ECDSA_HASH160, SecurityLevel::CRITICAL),
        ]);
        assert_eq!(pick(&subject), Some(1));
    }

    #[test]
    fn should_not_select_a_master_medium_or_non_authentication_key() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
            for level in [SecurityLevel::MASTER, SecurityLevel::MEDIUM] {
                let subject = identity(vec![auth_key(1, key_type, level)]);
                assert_eq!(pick(&subject), None, "{key_type:?}/{level:?}");
            }
            for purpose in [Purpose::TRANSFER, Purpose::ENCRYPTION] {
                let subject = identity(vec![typed_key(
                    1,
                    purpose,
                    key_type,
                    SecurityLevel::CRITICAL,
                )]);
                assert_eq!(pick(&subject), None, "{key_type:?}/{purpose:?}");
            }
        }
    }

    #[test]
    fn should_not_select_a_bls_script_hash_or_eddsa_key_even_when_the_signer_holds_it() {
        for key_type in [
            KeyType::BLS12_381,
            KeyType::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160,
        ] {
            let subject = identity(vec![auth_key(1, key_type, SecurityLevel::HIGH)]);
            assert_eq!(pick(&subject), None, "{key_type:?}");
        }
    }

    #[test]
    fn should_err_only_when_an_eligible_key_is_unavailable_to_the_signer() {
        let dashpay = dashpay();
        let pick_unavailable = |subject: &Identity| {
            contact_info_signing_requirement(contact_info(&dashpay))
                .select(subject, &available(&[]), &StoppedKeyTypes::none())
                .map(|key| key.map(|key| key.id()))
        };
        let hash160 = identity(vec![auth_key(
            1,
            KeyType::ECDSA_HASH160,
            SecurityLevel::HIGH,
        )]);
        let err = pick_unavailable(&hash160).unwrap_err().to_string();
        assert!(
            err.contains(SIGNER_KEY_UNAVAILABLE_PREFIX),
            "an eligible HASH160 key the signer cannot reach is a signer error: {err}"
        );
        let bls = identity(vec![auth_key(1, KeyType::BLS12_381, SecurityLevel::HIGH)]);
        assert_eq!(
            pick_unavailable(&bls).unwrap(),
            None,
            "an ineligible key the signer cannot reach is no eligible key, not a signer error"
        );
    }

    /// An identity with no eligible key refuses a `contactInfo` write before anything is
    /// built, as the typed no-usable-key error, so the host knows nothing was sent.
    #[test]
    fn should_refuse_a_contact_info_write_with_no_usable_key_as_not_sent() {
        use crate::PaymentDelivery;

        let subject = identity(vec![auth_key(
            1,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MEDIUM,
        )]);
        let dashpay = dashpay();
        let error = required_contact_info_signing_key(
            &subject,
            &KeyFilter(|_| true),
            contact_info(&dashpay),
            &StoppedKeyTypes::none(),
        )
        .unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error}"
        );
        assert!(
            matches!(
                &error,
                PlatformWalletError::NoUsableSigningKey {
                    identity_id,
                    purposes,
                    security_levels,
                    key_types,
                    transition,
                } if *identity_id == subject.id()
                    && purposes == &[Purpose::AUTHENTICATION]
                    && security_levels == &[SecurityLevel::CRITICAL, SecurityLevel::HIGH]
                    && key_types == &WALLET_SIGNING_KEY_TYPES
                    && transition == "a contactInfo document transition"
            ),
            "{error:?}"
        );
    }
}
