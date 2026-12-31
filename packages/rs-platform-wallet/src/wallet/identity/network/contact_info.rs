//! DashPay `contactInfo` document sync + publish.

use crate::WalletResult;
use dpp::document::{Document, DocumentV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use dpp::platform_value::Value;
use dpp::prelude::Identifier;

use super::contact_requests::select_contact_info_root_key;
use super::signing_key::SigningAttempts;
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::contact_info::{
    decode_private_data, decode_private_data_exact, derive_contact_info_keys,
    encode_private_data_bounded, ContactInfoPrivateData,
};
use crate::write_evidence::{WaitResult, WriteEvidence, WriteStep, Written};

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

fn contact_not_established(
    identity_id: &Identifier,
    contact_id: &Identifier,
) -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(format!(
        "Contact {contact_id} is not established for identity {identity_id}"
    ))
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
            let info = self.core.ledger().read().await?;
            let managed = info
                .identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let Some(identity_index) = managed.identity_index else {
                return Ok((Vec::new(), high_water));
            };
            (identity_index, info.wallet().clone())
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
            let Ok(info) = self.core.ledger().read().await else {
                return Ok(0);
            };
            let ids = info
                .identity_manager
                .wallet_identities
                .values()
                .flat_map(|inner| inner.values().map(|m| m.id()))
                .collect();
            let has_resident_keys = info.wallet().has_seed();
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
            let Ok(mut info) = self.core.ledger().write().await else {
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
        let Ok(mut info) = self.core.ledger().write().await else {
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
        if let Err(e) = self.persister.store_or_owe(changeset) {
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
            let state = self.core.ledger().read().await;
            state
                .as_deref()
                .ok()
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
        let mut state = self.core.ledger().write().await;
        if let Some(managed) = state
            .as_deref_mut()
            .ok()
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

    /// Store alias / note / hidden for the established contact `contact_id` in the wallet.
    async fn store_contact_metadata(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        metadata: &ContactInfoPrivateData,
    ) -> WalletResult<()> {
        let mut info = self.core.ledger().write().await?;
        let managed = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        if managed
            .set_contact_metadata(contact_id, metadata.clone(), &self.persister)
            .map_err(PlatformWalletError::persistence_failure(
                "contactInfo metadata not persisted",
            ))?
        {
            Ok(())
        } else {
            Err(contact_not_established(identity_id, contact_id))
        }
    }

    /// Set alias / note / hidden for an established contact, persist locally, and publish (create
    /// or update) the corresponding `contactInfo` document on Platform. An update keeps the
    /// `acceptedAccounts` the existing document lists; a new document lists none.
    ///
    /// Saves run one at a time per wallet. Of the contact's documents, the newest (the one sync
    /// shows) is the one replaced. A save that publishes stores the edit locally only once the
    /// document to write is known: one refused before that (the contact's newest document is in
    /// a form this wallet cannot read in full, the kept accounts take the payload past the
    /// contract's cap, no signing key, the existing documents cannot be read) changes nothing
    /// locally. A failure after it (sealing, signing, broadcast) keeps the local edit.
    ///
    /// Any failure before the host returned a signature reports that nothing was sent.
    ///
    /// DIP-15 privacy rule: with fewer than two established contacts the document write is skipped
    /// (a single contactInfo would be trivially linkable to the pair's contactRequest); the local
    /// state still updates and the next edit after the second contact is established publishes
    /// normally.
    ///
    /// # The evidence
    ///
    /// [`ContactInfoPublishOutcome::Published`] comes with what the wait for its one state
    /// transition established: [`WriteStep::DashPayContactInfoCreate`] where the contact had no
    /// document yet, [`WriteStep::DashPayContactInfoReplace`] where its newest one was
    /// rewritten. The two outcomes that store the edit and publish nothing
    /// ([`ContactInfoPublishOutcome::DeferredUntilTwoContacts`] and
    /// [`ContactInfoPublishOutcome::SkippedWatchOnly`]) have no step
    /// ([`WriteEvidence::none`]): nothing was sent.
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
    ) -> WalletResult<Written<ContactInfoPublishOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: super::ContactCryptoProvider + Sync,
    {
        let metadata = ContactInfoPrivateData {
            alias_name: alias,
            note,
            display_hidden,
            // Filled from the existing document, if any, before publishing.
            accepted_accounts: Vec::new(),
        };
        let attempts = SigningAttempts::new(signer);
        self.save_contact_info(identity_id, contact_id, metadata, &attempts, crypto)
            .await
            .map_err(|error| attempts.before_dispatch_unless_signed(error))
    }

    async fn save_contact_info<S, C>(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        metadata: ContactInfoPrivateData,
        attempts: &SigningAttempts<'_, S>,
        crypto: &C,
    ) -> WalletResult<Written<ContactInfoPublishOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: super::ContactCryptoProvider + Sync,
    {
        use dpp::dashcore::key::rand::{rng, RngCore};
        use dpp::data_contract::accessors::v0::DataContractV0Getters;

        let mut plaintext = encode_private_data_bounded(&metadata)?;

        let dashpay_contract = super::dashpay_contract()?;

        // Held to the end: an overlapping save would read the documents and the contact before
        // this one stores and publishes, then store or publish over it.
        let _turn = self.operations.contact_info_save_turn.lock().await;

        let (established_count, identity_index, root_key_id) = {
            let info = self.core.ledger().read().await?;
            let managed = info
                .identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let established = managed.dashpay().established_contacts();
            if !established.contains_key(contact_id) {
                return Err(contact_not_established(identity_id, contact_id));
            }
            let root_key_id = select_contact_info_root_key(&managed.identity).map(|key| key.id());
            (established.len(), managed.identity_index, root_key_id)
        };

        // DIP-15 privacy gate.
        if established_count < 2 {
            self.store_contact_metadata(identity_id, contact_id, &metadata)
                .await?;
            tracing::info!(
                identity = %identity_id,
                contact = %contact_id,
                established_count,
                "contactInfo publish deferred (DIP-15: needs ≥2 established contacts); local state updated"
            );
            return Ok(published_nothing(
                ContactInfoPublishOutcome::DeferredUntilTwoContacts,
            ));
        }

        let Some(identity_index) = identity_index else {
            self.store_contact_metadata(identity_id, contact_id, &metadata)
                .await?;
            tracing::info!(
                identity = %identity_id,
                "contactInfo publish skipped for watch-only/seedless identity (no host-side signing hook); local state updated"
            );
            return Ok(published_nothing(
                ContactInfoPublishOutcome::SkippedWatchOnly,
            ));
        };
        let select_signing_key = || async {
            // The identity as the wallet holds it when the key is chosen, read after the lock
            // above is released (signer callbacks must not hold it): a key disabled or added
            // while the host was signing is judged as it stands.
            let identity = self.sender_identity_now(identity_id).await?;
            super::usable_authentication_key(
                &identity,
                attempts,
                dashpay_contract.id(),
                "contactInfo",
                &[SecurityLevel::HIGH, SecurityLevel::CRITICAL],
                &WALLET_SIGNING_KEY_TYPES,
                &self.core.sdk.stopped_key_types(),
            )?
            .cloned()
            .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                identity_id: *identity_id,
                purposes: vec![Purpose::AUTHENTICATION],
                security_levels: vec![SecurityLevel::HIGH, SecurityLevel::CRITICAL],
                key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                transition: "a contactInfo document transition".to_string(),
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
        // The contact's newest document (the fetch is in ascending `$updatedAt` order, so it is
        // the first match from the end), the one sync shows: an older one for the same contact is
        // neither opened, rewritten nor read for its format.
        let mut newest: Option<(&RawContactInfoDoc, Vec<u8>)> = None;
        for raw in raw_docs.iter().rev() {
            // A document whose key path cannot be built cannot be opened, so it is no contact's
            // document this save could match: skip it rather than end the save (its slot still
            // counts in `high_water`).
            let raw_root_path = match super::identity_auth_derivation_path_for_type(
                self.core.sdk.network,
                key_wallet::bip32::KeyDerivationType::ECDSA,
                identity_index,
                raw.root_index,
            ) {
                Ok(path) => path,
                Err(error) => {
                    tracing::warn!(
                        identity = %identity_id,
                        doc = %raw.doc_id,
                        %error,
                        "contactInfo document with an unusable key index skipped"
                    );
                    continue;
                }
            };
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
                    newest = Some((raw, opened.private_data));
                    break;
                }
                _ => continue,
            }
        }
        let mut existing: Option<(Identifier, u64, u32, u32)> = None;
        if let Some((raw, private_data)) = newest {
            // Replace only a payload read in full: a rewrite would drop the rest. Refused here,
            // before anything is stored, the save changes nothing locally either.
            let stored = decode_private_data_exact(&private_data).map_err(|reason| {
                PlatformWalletError::ContactInfoNotFullyReadable {
                    contact_id: *contact_id,
                    reason,
                }
            })?;
            // Keep the accounts the stored document accepted: this writer edits only
            // alias / note / hidden. Over the cap, the save is refused before anything is
            // stored: this edit can never be published.
            if !stored.accepted_accounts.is_empty() {
                plaintext = encode_private_data_bounded(&ContactInfoPrivateData {
                    accepted_accounts: stored.accepted_accounts,
                    ..metadata.clone()
                })?;
            }
            existing = Some((
                raw.doc_id,
                raw.revision,
                raw.derivation_index,
                raw.root_index,
            ));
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
        // The document to write is known: from here a failure keeps the local edit.
        self.store_contact_metadata(identity_id, contact_id, &metadata)
            .await?;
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

        let document_type = dashpay_contract
            .document_type_for_name("contactInfo")
            .map_err(PlatformWalletError::identity_failure(
                "Failed to get contactInfo document type",
            ))?
            .to_owned_document_type();

        let (document, document_type) = (&document, &document_type);
        let published = attempts
            .sign_with_a_usable_key_after(signing_key, select_signing_key, |signing_public_key| {
                self.put_document(super::sdk_writer::PutDocumentParams {
                    document: document.clone(),
                    document_type: document_type.clone(),
                    signing_public_key,
                    signer: attempts as &(dyn Signer<IdentityPublicKey> + Send + Sync),
                })
            })
            .await?;

        tracing::info!(
            identity = %identity_id,
            contact = %contact_id,
            derivation_index,
            updated = doc_id.is_some(),
            "Published contactInfo document"
        );
        Ok(self
            .contact_info_published(identity_id, doc_id.is_some(), published.split().1)
            .await)
    }

    /// What a save comes to once the wait for its document returned `wait`: the owner's proved
    /// balance is kept, and the outcome is handed back with what the wait established, under the
    /// replace's step where the contact's document was rewritten (`replaced`) and the create's
    /// where it had none.
    pub(super) async fn contact_info_published(
        &self,
        identity_id: &Identifier,
        replaced: bool,
        wait: WaitResult,
    ) -> Written<ContactInfoPublishOutcome> {
        self.persist_proven_owner_balance(identity_id, wait.owner_balance, wait.metadata.clone())
            .await;
        let step = if replaced {
            WriteStep::DashPayContactInfoReplace
        } else {
            WriteStep::DashPayContactInfoCreate
        };
        Written {
            value: ContactInfoPublishOutcome::Published,
            evidence: WriteEvidence::waited(step, wait),
        }
    }
}

/// A save that stored the edit and published nothing, with `outcome` saying why. Its evidence has
/// no step: no state transition was sent, so there is no wait to tell of.
fn published_nothing(outcome: ContactInfoPublishOutcome) -> Written<ContactInfoPublishOutcome> {
    Written {
        value: outcome,
        evidence: WriteEvidence::none(),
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
