//! Document create operations on `IdentityWallet`.
//!
//! Lives on `IdentityWallet` (rather than in `rs-sdk-ffi`) for the
//! same reason as `contract.rs`: creating + broadcasting a document is
//! a wallet-level operation. It spans an identity (the owner), needs
//! the wallet's external signer, and broadcasts a document state
//! transition whose signature key is selected from the in-memory
//! wallet manager. Per `swift-sdk/CLAUDE.md`, "anything that spans
//! identities / platform balances / ... belongs in the
//! `platform-wallet` crate"; the Swift side only renders the form,
//! marshals the values, and persists the confirmed document.
//!
//! Mirrors the identity-flow shape:
//!   - The library function takes a `Signer<IdentityPublicKey>`
//!     reference so the FFI's external `KeychainSigner` trampoline can
//!     route signing back to Swift / Keychain without crossing seed
//!     bytes.
//!   - The document content arrives as a properties JSON string and is
//!     turned into a platform `Value` map, then a revision-1 `Document`
//!     via `DocumentType::create_document_from_data` — the same path
//!     `rs-sdk-ffi/src/document/create.rs` uses.
//!   - Broadcast goes through
//!     `dash_sdk::platform::transition::put_document::PutDocument::put_to_platform_and_wait_for_response_with_owner_balance_and_metadata`
//!     on the platform-wallet runtime (8 MB worker stack) instead of
//!     the rs-sdk-ffi runtime (mobile-tuned default stack) — the same
//!     stack-overflow avoidance `contract.rs` documents for the
//!     post-broadcast GroveDB proof-verification recursion. The owner's
//!     balance the proof carries (from protocol version 14) is kept.

use super::key_selection::usable_authentication_key_preferring_types;
use super::signing_key::{require_available, SignerRef};
use std::collections::BTreeMap;
use std::sync::Arc;

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::{DocumentType, DocumentTypeRef};
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::property_names::CREATED_AT;
use dpp::document::Document;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;

use dash_sdk::platform::documents::transitions::{
    DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentEraseResult,
    DocumentEraseTransitionBuilder, DocumentPurchaseResult, DocumentPurchaseTransitionBuilder,
    DocumentReplaceResult, DocumentReplaceTransitionBuilder, DocumentSetPriceResult,
    DocumentSetPriceTransitionBuilder, DocumentTransferResult, DocumentTransferTransitionBuilder,
};
use dash_sdk::platform::transition::put_document::PutDocument;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::{ContextProvider, DocumentQuery, Fetch};

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};

use super::*;

/// Build the set of `SecurityLevel`s an AUTHENTICATION key may carry to
/// satisfy a document state-transition whose document type requires
/// `requirement`.
///
/// This reproduces the consensus rule the network enforces in
/// `BatchTransition::combined_security_level_requirement`
/// (`rs-dpp/.../batch_transition/methods/v0/mod.rs`): the signing key's
/// security level must be **stronger-or-equal** to the document type's
/// requirement, expressed as the inclusive range `CRITICAL..=requirement`
/// over the `MASTER(0) < CRITICAL(1) < HIGH(2) < MEDIUM(3)` ordering —
/// with `MASTER` handled as its own degenerate `[MASTER]` set. MASTER is
/// otherwise excluded: it is reserved for identity-self-modification and
/// the document-batch purpose requirement (`vec![AUTHENTICATION]`) never
/// admits it for an ordinary document create.
///
/// Picking the key against this exact set (rather than a hardcoded
/// CRITICAL, which the contract-create path uses) is what makes the
/// flow correct for *any* document type — e.g. DPNS `preorder` requires
/// `HIGH`, so both `CRITICAL` and `HIGH` keys qualify, but `MEDIUM` does
/// not.
pub(super) fn allowed_signing_security_levels(requirement: SecurityLevel) -> Vec<SecurityLevel> {
    if requirement == SecurityLevel::MASTER {
        return vec![SecurityLevel::MASTER];
    }
    // `CRITICAL as u8 == 1`; iterate down to (and including) the
    // requirement. `SecurityLevel::try_from` only fails for values
    // outside 0..=3, and every value in this range is valid by
    // construction.
    (SecurityLevel::CRITICAL as u8..=requirement as u8)
        .filter_map(|level| SecurityLevel::try_from(level).ok())
        .collect()
}

impl IdentityWallet {
    /// Register a freshly-fetched data contract into the SDK's shared
    /// context provider so the returned-proof verification after a document
    /// state-transition broadcast can resolve it. Without this, the mobile
    /// `TrustedHttpContextProvider` — which never fetches contracts itself —
    /// returns `None` for the contract and proof verification fails with
    /// "unknown contract ... in document verification", even though the
    /// write landed on-chain.
    pub(super) fn register_contract_for_proof_verification(&self, contract: &DataContract) {
        if let Some(provider) = self.core.sdk.context_provider() {
            provider.register_data_contract(Arc::new(contract.clone()));
        }
    }

    /// Create a new revision-1 document on `contract_id`'s
    /// `document_type_name` owned by `owner_identity_id`, and broadcast
    /// it to Platform.
    ///
    /// The function:
    ///   1. Fetches the on-chain `DataContract` for `contract_id` via
    ///      `self.core.sdk` and resolves the owned `DocumentType` for
    ///      `document_type_name`.
    ///   2. Parses `properties_json` into a platform `Value` map,
    ///      sanitizes it against the schema (hex/base64 byte arrays,
    ///      base58/hex identifiers — same as `rs-sdk-ffi`'s document
    ///      create), and builds a revision-1 `Document` via
    ///      `DocumentType::create_document_from_data`. Entropy is
    ///      generated by the SDK at broadcast time (we pass `None`), so
    ///      the canonical document id is derived from
    ///      `(contract, owner, type, entropy)` there — the placeholder
    ///      id this build step assigns is overwritten.
    ///   3. Selects the signing `IdentityPublicKey` with
    ///      [`Self::select_document_create_signing_key`]: the owner's
    ///      AUTHENTICATION key (ECDSA_SECP256K1, else ECDSA_HASH160) that
    ///      the document type's security level allows, whose contract
    ///      bounds cover the type and every type its create may consume,
    ///      and that `signer` can sign with. Returns a clear error
    ///      if the owner identity isn't loaded or carries no qualifying
    ///      key.
    ///   4. Broadcasts via
    ///      `Document::put_to_platform_and_wait_for_response_with_owner_balance_and_metadata`
    ///      on the platform-wallet 8 MB-stack worker, keeps the owner's
    ///      balance the proof carries (from protocol version 14) and
    ///      returns the confirmed `Document` from Platform.
    ///
    /// `properties_json` is a JSON object keyed by property name. Byte-
    /// array fields are supplied as hex (or base64) strings and
    /// identifier fields as base58 (or hex) strings; the schema-driven
    /// sanitize step converts them to the protocol's native `Bytes` /
    /// `Identifier` values. An empty object (`"{}"`) is valid for a
    /// document type with no required properties.
    ///
    /// `contest_fund` is the most a contested document pays into the
    /// contest it joins (the fund to join doubles once a contest holds 250
    /// contenders and again for every 50 more); `None` states the fund to
    /// join read just before the document is submitted. A document that
    /// joins no contest ignores it.
    pub async fn create_document_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        properties_json: &str,
        contest_fund: Option<Credits>,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let platform_version = self.core.sdk.version();

        // 1. Fetch the on-chain contract + resolve the document type.
        let data_contract = DataContract::fetch(&self.core.sdk, *contract_id)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contract {contract_id} for document create: {e}"
                ))
            })?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Data contract {contract_id} not found on Platform; cannot create document"
                ))
            })?;

        // Make the contract resolvable for the post-broadcast proof check.
        self.register_contract_for_proof_verification(&data_contract);

        // Owned `DocumentType` — `put_to_platform_and_wait_for_response`
        // takes the document type by value.
        let document_type = data_contract
            .document_type_cloned_for_name(document_type_name)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Document type {document_type_name:?} not found on contract {contract_id}: {e}"
                ))
            })?;

        // 2. Parse properties JSON -> platform Value map, sanitize
        //    against the schema, and build a revision-1 document.
        let properties = document_properties_from_json(document_type.as_ref(), properties_json)?;

        // Entropy is generated by the SDK at broadcast time (we pass
        // `None` to `put_to_platform_and_wait_for_response`), which
        // overwrites the document id with the canonical
        // `(contract, owner, type, entropy)` derivation. The entropy
        // supplied here only feeds the placeholder id, so a fixed zero
        // value is fine — it is never broadcast.
        let document = document_type
            .as_ref()
            .create_document_from_data(
                properties.into(),
                *owner_identity_id,
                0, // block_height — set by Platform
                0, // core_block_height — set by Platform
                [0u8; 32],
                platform_version,
            )
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("Failed to build document: {e}"))
            })?;

        // 3. Owner identity + signing key from the wallet manager. The
        //    document state transition must be signed by an
        //    AUTHENTICATION + ECDSA key whose security level satisfies
        //    the document type's requirement (NOT a fixed CRITICAL like
        //    the contract-create path).
        let signing_key = self
            .select_document_create_signing_key(owner_identity_id, &document_type, signer)
            .await?;

        // 4. Broadcast via `PutDocument` on the platform-wallet 8 MB
        //    worker stack. `None` entropy -> the SDK generates entropy
        //    and the canonical document id for this revision-1 create;
        //    `None` token-payment-info -> no token gating.
        let settings = contest_fund.map(|contest_fund| PutSettings {
            state_transition_creation_options: Some(StateTransitionCreationOptions {
                contest_fund: Some(contest_fund),
                ..Default::default()
            }),
            ..Default::default()
        });
        self.put_document_keeping_owner_balance(
            &document,
            document_type,
            None,
            signing_key,
            signer,
            settings,
        )
        .await
        .map_err(|e| {
            // Preserve a structured key-unavailable signer failure so the
            // FFI boundary can still restore code 31; only genuine
            // operation failures get stringified into `InvalidIdentityData`.
            preserve_signer_key_unavailable_or(e, |e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to put document to platform: {e}"
                ))
            })
        })
    }

    /// The key a replace, delete, transfer, set-price or purchase of a
    /// `document_type` document by `signing_identity_id` is signed with,
    /// and a decision or multiple-choice proposal edit: see
    /// [`Self::select_document_key_covering`], over `document_type` alone.
    pub(super) async fn select_document_signing_key<S>(
        &self,
        signing_identity_id: &Identifier,
        document_type: &DocumentType,
        signer: &S,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey>,
    {
        self.select_document_key_covering(
            signing_identity_id,
            document_type.data_contract_id(),
            &[document_type.name()],
            document_type.security_level_requirement(),
            signer,
        )
        .await
    }

    /// The key a create of a `document_type` document by
    /// `signing_identity_id` is signed with (a generic document, a decision
    /// or multiple-choice proposal, a choice): see
    /// [`Self::select_document_key_covering`], over `document_type` and every
    /// type a create of it may consume. Platform checks the signing key's
    /// contract bounds against each of those types, since a create deletes
    /// the document it consumes along with its own write.
    pub(super) async fn select_document_create_signing_key<S>(
        &self,
        signing_identity_id: &Identifier,
        document_type: &DocumentType,
        signer: &S,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey>,
    {
        let document_type_names: Vec<&str> = std::iter::once(document_type.name().as_str())
            .chain(document_type.as_ref().consumable_document_type_names())
            .collect();
        self.select_document_key_covering(
            signing_identity_id,
            document_type.data_contract_id(),
            &document_type_names,
            document_type.security_level_requirement(),
            signer,
        )
        .await
    }

    /// The one automatic document key policy of this wallet, behind
    /// [`Self::select_document_signing_key`] and
    /// [`Self::select_document_create_signing_key`].
    ///
    /// `signing_identity_id` must be an identity this wallet holds and can
    /// sign for. The key is its first AUTHENTICATION key at a security
    /// level `required_level` admits (`SecurityLevel::document_signing_levels`),
    /// whose contract bounds cover every one of `document_type_names` of
    /// `contract_id`, and that `signer` can sign with. See
    /// [`usable_authentication_key_preferring_types`]: a key bound to another
    /// contract or document type, a group-bound key (group membership is not
    /// wallet state), a disabled key and an expired key are skipped, and a
    /// key without limits is preferred, so an ineligible key with a lower id
    /// never shadows a usable later one.
    ///
    /// Order: keys without limits first, then limited ones (whose budget may
    /// be spent, which the wallet cannot see offline); within each tier
    /// ECDSA_SECP256K1 keys before ECDSA_HASH160 keys, each in key-id order.
    /// So an unlimited HASH160 key is taken before a limited SECP256K1 one,
    /// and a HASH160 key never shadows a SECP256K1 key of the same tier.
    /// The wallet manager lock is released before `signer` is asked. An
    /// eligible key the signer cannot use keeps the structured
    /// key-unavailable failure; no eligible key at all is refused as
    /// `InvalidIdentityData`.
    async fn select_document_key_covering<S>(
        &self,
        signing_identity_id: &Identifier,
        contract_id: Identifier,
        document_type_names: &[&str],
        required_level: SecurityLevel,
        signer: &S,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey>,
    {
        let identity = {
            let wm = self.core.wallet_manager.read().await;
            self.current_wallet_info(&wm)?
                .identity_manager
                .wallet_identity(&self.core.wallet_id, signing_identity_id)
                .map(|managed| managed.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*signing_identity_id))?
        };
        let levels = required_level.document_signing_levels();
        usable_authentication_key_preferring_types(
            &identity,
            signer,
            contract_id,
            document_type_names,
            &levels,
            &[KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160],
        )?
        .cloned()
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "No ECDSA (or ECDSA_HASH160) authentication key at a security level satisfying \
                 {required_level}, with contract bounds allowing the {} type of contract \
                 {contract_id}, found on identity {signing_identity_id}",
                document_type_names.join(" + ")
            ))
        })
    }

    /// Put `document` (a create at revision 1, a replace above it),
    /// signed with `signing_key`, wait for the proof that it executed,
    /// keep the owner's balance the proof carries (from protocol version
    /// 14) and return the confirmed `Document`.
    ///
    /// The document goes out exactly as given: a replace carries its own
    /// revision, which Platform takes only as the stored revision plus
    /// one, so nothing here reads the document again or moves its
    /// revision. `entropy` is read for a create only; `None` lets the SDK
    /// generate it. Runs on the caller's runtime; the FFI drives it on the
    /// platform-wallet 8 MB worker stack for the post-broadcast GroveDB
    /// proof-verification recursion.
    pub(super) async fn put_document_keeping_owner_balance<S>(
        &self,
        document: &Document,
        document_type: DocumentType,
        entropy: Option<[u8; 32]>,
        signing_key: IdentityPublicKey,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, dash_sdk::Error>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let (confirmed, owner_balance, metadata) = document
            .put_to_platform_and_wait_for_response_with_owner_balance_and_metadata(
                &self.core.sdk,
                document_type,
                entropy,
                signing_key,
                None,
                &SignerRef(signer),
                settings,
            )
            .await?;
        self.persist_proven_owner_balance(&document.owner_id(), owner_balance, metadata)
            .await;
        Ok(confirmed)
    }

    /// Fetch the on-chain `DataContract` for `contract_id` (wrapped in
    /// an `Arc`, the shape the document-transition builders take) and
    /// resolve+verify that `document_type_name` exists on it.
    ///
    /// Shared by the mutate-existing-document flows (replace / delete /
    /// transfer / set-price / purchase) — each needs the contract as an
    /// `Arc<DataContract>` for both the single-document fetch query and
    /// the transition builder.
    pub(super) async fn fetch_contract_arc_for_document_op(
        &self,
        contract_id: &Identifier,
        document_type_name: &str,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        let data_contract = DataContract::fetch(&self.core.sdk, *contract_id)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contract {contract_id} for document operation: {e}"
                ))
            })?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Data contract {contract_id} not found on Platform; cannot operate on document"
                ))
            })?;
        // Validate the document type exists up front so the caller gets
        // a clear error before a fetch/broadcast round-trip.
        data_contract
            .document_type_for_name(document_type_name)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Document type {document_type_name:?} not found on contract {contract_id}: {e}"
                ))
            })?;
        // Make the contract resolvable for the post-broadcast proof check
        // (covers replace/delete/transfer/set-price/purchase).
        self.register_contract_for_proof_verification(&data_contract);
        Ok(Arc::new(data_contract))
    }

    /// Fetch the single current on-chain `Document` for
    /// `(contract, document_type_name, document_id)`.
    ///
    /// The mutate flows that carry the full document into their
    /// transition builder (replace / transfer / set-price / purchase)
    /// need the *current* revision + base data — they clone it, bump the
    /// revision, and (for replace) overwrite properties. Fetching here
    /// (rather than trusting a Swift-supplied document) keeps the
    /// revision authoritative and matches `rs-sdk-ffi`'s builder path,
    /// which also operates on a fetched/known document.
    async fn fetch_current_document(
        &self,
        data_contract: &Arc<DataContract>,
        document_type_name: &str,
        document_id: &Identifier,
    ) -> Result<Document, PlatformWalletError> {
        let query = DocumentQuery::new(Arc::clone(data_contract), document_type_name)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to build document query: {e}"
                ))
            })?
            .with_document_id(document_id);
        Document::fetch(&self.core.sdk, query)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch document {document_id}: {e}"
                ))
            })?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Document {document_id} not found on Platform; cannot operate on it"
                ))
            })
    }

    /// Resolve the AUTHENTICATION signing key `signing_key_id` on
    /// `owner_identity_id` from the in-process wallet manager, for
    /// [`Self::erase_document_with_signer`], which takes an explicit key.
    ///
    /// The key must exist, be AUTHENTICATION-purpose and be
    /// ECDSA_SECP256K1, the purpose `create` uses: signing with a
    /// non-AUTHENTICATION key, e.g. a TRANSFER/CRITICAL key, is rejected
    /// by consensus with "requires AUTHENTICATION". `signer` must be able
    /// to sign with it.
    async fn resolve_authentication_signing_key(
        &self,
        owner_identity_id: &Identifier,
        signing_key_id: u32,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let identity = self.identity_snapshot(owner_identity_id).await?;
        let key = identity
            .get_public_key_by_id(signing_key_id)
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Signing key {signing_key_id} not found on identity {owner_identity_id}"
                ))
            })?
            .clone();
        if key.purpose() != Purpose::AUTHENTICATION {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Signing key {signing_key_id} on identity {owner_identity_id} has purpose {:?}, \
                 but a document state transition must be signed with an AUTHENTICATION key",
                key.purpose()
            )));
        }
        if key.key_type() != KeyType::ECDSA_SECP256K1 {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Signing key {signing_key_id} on identity {owner_identity_id} has key type {:?}, \
                 but a document state transition must be signed with an ECDSA_SECP256K1 key",
                key.key_type()
            )));
        }
        require_available(&key, signer)?;
        Ok(key)
    }

    /// Refuse, before anything is signed, a document that `owner_identity_id`
    /// does not own: Platform would refuse the transition.
    fn require_document_owner(
        document: &Document,
        owner_identity_id: &Identifier,
    ) -> Result<(), PlatformWalletError> {
        if document.owner_id() == *owner_identity_id {
            Ok(())
        } else {
            Err(PlatformWalletError::InvalidParameter(format!(
                "Document {} is owned by {}, not by {owner_identity_id}",
                document.id(),
                document.owner_id()
            )))
        }
    }

    /// Replace an existing document's properties on
    /// `contract_id`'s `document_type_name` and broadcast.
    ///
    /// Fetches the current document, applies `properties_json` (parsed
    /// + schema-sanitized exactly like the create path), bumps the
    /// revision, signs with the owner's AUTHENTICATION key that the
    /// document type's security level allows, the key's contract bounds
    /// admit and `signer` can sign with (see
    /// [`Self::select_document_signing_key`]), broadcasts via
    /// `Sdk::document_replace` on the platform-wallet 8 MB worker stack,
    /// and returns the confirmed `Document`. A document the owner does not
    /// hold is refused before anything is signed.
    pub async fn replace_document_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        properties_json: &str,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let data_contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;

        // Owned `DocumentType` to sanitize the supplied properties
        // against the schema — same conversion the create path runs.
        let document_type = data_contract
            .document_type_cloned_for_name(document_type_name)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Document type {document_type_name:?} not found on contract {contract_id}: {e}"
                ))
            })?;

        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        Self::require_document_owner(&document, owner_identity_id)?;

        // Parse + sanitize the new properties, then overwrite the
        // fetched document's property map. The system fields (id, owner,
        // timestamps, revision) are preserved from the fetched document.
        let properties = document_properties_from_json(document_type.as_ref(), properties_json)?;
        document.set_properties(properties);

        // Bump the revision for the replacement (mirrors the rs-sdk-ffi
        // replace builder, which increments before building).
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        let signing_key = self
            .select_document_signing_key(owner_identity_id, &document_type, signer)
            .await?;

        let builder = DocumentReplaceTransitionBuilder::new(
            data_contract,
            document_type_name.to_string(),
            document,
        );
        let DocumentReplaceResult::Document(confirmed) = self
            .core
            .sdk
            .document_replace(builder, &signing_key, &SignerRef(signer))
            .await
            .map_err(|e| {
                // Preserve a structured key-unavailable signer failure so the
                // FFI boundary can still restore code 31; only genuine
                // operation failures get stringified into `InvalidIdentityData`.
                crate::error::preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to replace document: {e}"
                    ))
                })
            })?;
        Ok(confirmed)
    }

    /// Delete an existing document on `contract_id`'s
    /// `document_type_name` and broadcast.
    ///
    /// Signs with the owner's AUTHENTICATION key that the document
    /// type's security level allows, the key's contract bounds admit and
    /// `signer` can sign with (see [`Self::select_document_signing_key`])
    /// and broadcasts via
    /// `Sdk::document_delete` on the platform-wallet 8 MB worker stack.
    /// Returns the deleted document's `Identifier` on confirmation.
    pub async fn delete_document_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        signer: &S,
    ) -> Result<Identifier, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let data_contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;

        let signing_key = self
            .select_document_signing_key(
                owner_identity_id,
                document_type_of(&data_contract, document_type_name)?,
                signer,
            )
            .await?;

        // Delete is keyed by (document_id, owner_id); no current-document
        // fetch is required.
        let builder = DocumentDeleteTransitionBuilder::new(
            data_contract,
            document_type_name.to_string(),
            *document_id,
            *owner_identity_id,
        );
        let DocumentDeleteResult::Deleted(deleted_id) = self
            .core
            .sdk
            .document_delete(builder, &signing_key, &SignerRef(signer))
            .await
            .map_err(|e| {
                // Preserve a structured key-unavailable signer failure so the
                // FFI boundary can still restore code 31; only genuine
                // operation failures get stringified into `InvalidIdentityData`.
                crate::error::preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to delete document: {e}"
                    ))
                })
            })?;
        Ok(deleted_id)
    }

    /// Delete a document by its values and broadcast.
    ///
    /// The delete an `indexOnly` document type needs: such a type keeps no
    /// document row, so its delete transition carries the values that
    /// identify the entries, and [`Self::delete_document_with_signer`]
    /// (ids only) is refused for it. Any other document type is refused
    /// here before anything is signed: its delete goes by id and would not
    /// look at the values. So is a type whose documents can not be deleted.
    ///
    /// `properties_json` is the document's own properties as they were
    /// created, in the format [`Self::create_document_with_signer`] takes;
    /// `document_id` is the id that create returned. A type whose entries
    /// commit to `$createdAt` also needs that timestamp, as a
    /// `"$createdAt"` number of milliseconds in the same object; no other
    /// `$` field and no property the type does not declare is accepted, and
    /// every required property has to be there. A changed value does not
    /// match the stored entry and Platform rejects the delete.
    ///
    /// Signs with the owner's AUTHENTICATION key that the document
    /// type's security level allows, the key's contract bounds admit and
    /// `signer` can sign with (see [`Self::select_document_signing_key`])
    /// and broadcasts via
    /// `Sdk::document_delete` on the platform-wallet 8 MB worker stack.
    /// Returns the deleted document's `Identifier` on confirmation.
    pub async fn delete_document_by_values_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        properties_json: &str,
        signer: &S,
    ) -> Result<Identifier, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let data_contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;

        let (values, created_at) = values_from_json(properties_json)?;
        let builder = DocumentDeleteTransitionBuilder::from_values(
            Arc::clone(&data_contract),
            document_type_name.to_string(),
            *document_id,
            *owner_identity_id,
            values,
            created_at,
            self.core.sdk.version(),
        )
        .map_err(delete_preparation_error)?;

        let signing_key = self
            .select_document_signing_key(
                owner_identity_id,
                document_type_of(&data_contract, document_type_name)?,
                signer,
            )
            .await?;

        let DocumentDeleteResult::Deleted(deleted_id) = self
            .core
            .sdk
            .document_delete(builder, &signing_key, &SignerRef(signer))
            .await
            .map_err(|e| {
                preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to delete document: {e}"
                    ))
                })
            })?;
        Ok(deleted_id)
    }

    /// Erase a chunk of the retained revisions of an already deleted
    /// document on `contract_id`'s `document_type_name` and broadcast.
    ///
    /// Sibling of `delete_document_with_signer`. The document type must
    /// keep history and allow erasure, and the document must already be
    /// deleted. The first erase must be signed by the document's owner
    /// and commits the document to erasure; every erase after that may be
    /// signed by any identity, so `owner_identity_id` is the identity
    /// signing and paying for this chunk rather than necessarily the
    /// document's owner. One transition removes a bounded chunk of
    /// revisions; read the document's history to see how many remain and
    /// submit another erase while there are any.
    ///
    /// Signs with the explicit `signing_key_id` (AUTHENTICATION +
    /// ECDSA) and broadcasts via `Sdk::document_erase` on the
    /// platform-wallet 8 MB worker stack. Returns the document's
    /// `Identifier` once Platform has proved it absent from ordinary
    /// reads. That absence predates the erase, so the return is an
    /// observation of the affected state, not evidence that this erase
    /// removed any revision; progress is read from the document's
    /// history, whose lifecycle block carries the state and the exact
    /// number of revisions still retained.
    pub async fn erase_document_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        signing_key_id: u32,
        signer: &S,
    ) -> Result<Identifier, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let data_contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;

        let signing_key = self
            .resolve_authentication_signing_key(owner_identity_id, signing_key_id, signer)
            .await?;

        // Erase is keyed by (document_id, owner_id) like delete; the
        // document is no longer visible to ordinary reads, so there is
        // nothing to fetch first.
        let builder = DocumentEraseTransitionBuilder::new(
            data_contract,
            document_type_name.to_string(),
            *document_id,
            *owner_identity_id,
        );
        let DocumentEraseResult::AbsentAsOfProof(absent_id) = self
            .core
            .sdk
            .document_erase(builder, &signing_key, &SignerRef(signer))
            .await
            .map_err(|e| {
                // Preserve a structured key-unavailable signer failure so the
                // FFI boundary can still restore code 31; only genuine
                // operation failures get stringified into `InvalidIdentityData`.
                preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to erase document: {e}"
                    ))
                })
            })?;
        Ok(absent_id)
    }

    /// Transfer an existing document on `contract_id`'s
    /// `document_type_name` to `recipient_id` and broadcast.
    ///
    /// Fetches the current document, bumps the revision, signs,
    /// broadcasts via `Sdk::document_transfer` on the platform-wallet
    /// 8 MB worker stack, and returns the confirmed `Document` (now owned
    /// by `recipient_id`).
    ///
    /// Signed with the owner's AUTHENTICATION key that the document type's
    /// security level allows, the key's contract bounds admit and `signer`
    /// can sign with (see [`Self::select_document_signing_key`]). A
    /// document the owner does not hold is refused before anything is
    /// signed.
    pub async fn transfer_document_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        recipient_id: &Identifier,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let data_contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;

        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        Self::require_document_owner(&document, owner_identity_id)?;
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        let signing_key = self
            .select_document_signing_key(
                owner_identity_id,
                document_type_of(&data_contract, document_type_name)?,
                signer,
            )
            .await?;

        let builder = DocumentTransferTransitionBuilder::new(
            data_contract,
            document_type_name.to_string(),
            document,
            *recipient_id,
        );
        let DocumentTransferResult::Document(confirmed) = self
            .core
            .sdk
            .document_transfer(builder, &signing_key, &SignerRef(signer))
            .await
            .map_err(|e| {
                // Typed trade rejections (not-for-sale / price-changed /
                // insufficient credits) and the structured key-unavailable
                // signer failure survive; only genuine operation failures
                // get stringified into `InvalidIdentityData`.
                crate::error::promote_document_trade_error_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to transfer document: {e}"
                    ))
                })
            })?;
        Ok(confirmed)
    }

    /// Set (update) the trade price of an existing document on
    /// `contract_id`'s `document_type_name` and broadcast.
    ///
    /// Fetches the current document, bumps the revision, signs,
    /// broadcasts via `Sdk::document_set_price` on the platform-wallet
    /// 8 MB worker stack, and returns the confirmed `Document` (now
    /// carrying `$price`).
    ///
    /// Signed with the owner's key, chosen as in
    /// [`Self::transfer_document_with_signer`]. A document the owner does
    /// not hold is refused before anything is signed.
    pub async fn set_document_price_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        price: u64,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let data_contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;

        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        Self::require_document_owner(&document, owner_identity_id)?;
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        let signing_key = self
            .select_document_signing_key(
                owner_identity_id,
                document_type_of(&data_contract, document_type_name)?,
                signer,
            )
            .await?;

        let builder = DocumentSetPriceTransitionBuilder::new(
            data_contract,
            document_type_name.to_string(),
            document,
            price as Credits,
        );
        let DocumentSetPriceResult::Document(confirmed) = self
            .core
            .sdk
            .document_set_price(builder, &signing_key, &SignerRef(signer))
            .await
            .map_err(|e| {
                // Typed trade rejections and the structured key-unavailable
                // signer failure survive; only genuine operation failures
                // get stringified into `InvalidIdentityData`.
                crate::error::promote_document_trade_error_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to set document price: {e}"
                    ))
                })
            })?;
        Ok(confirmed)
    }

    /// Purchase an existing for-sale document on `contract_id`'s
    /// `document_type_name` and broadcast.
    ///
    /// `purchaser_identity_id` is the buyer (which becomes the new
    /// owner) and signs the transition, so the signing key belongs to
    /// the purchaser, not the current owner: the purchaser's
    /// AUTHENTICATION key that the document type's security level allows,
    /// the key's contract bounds admit and `signer` can sign with (see
    /// [`Self::select_document_signing_key`]).
    /// Fetches the current document, bumps the revision, broadcasts via
    /// `Sdk::document_purchase` on the platform-wallet 8 MB worker stack,
    /// and returns the confirmed `Document` (now owned by the purchaser).
    /// Consensus rejects a purchase where the buyer is the current owner
    /// — the caller's UI gates against that.
    pub async fn purchase_document_with_signer<S>(
        &self,
        purchaser_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        price: u64,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let data_contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;

        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        let signing_key = self
            .select_document_signing_key(
                purchaser_identity_id,
                document_type_of(&data_contract, document_type_name)?,
                signer,
            )
            .await?;

        let builder = DocumentPurchaseTransitionBuilder::new(
            data_contract,
            document_type_name.to_string(),
            document,
            *purchaser_identity_id,
            price as Credits,
        );
        let DocumentPurchaseResult::Document(confirmed) = self
            .core
            .sdk
            .document_purchase(builder, &signing_key, &SignerRef(signer))
            .await
            .map_err(|e| {
                // Typed trade rejections — crucially the price-changed race
                // (40109), where the consensus equality check is the backstop
                // behind the wallet's pre-flight — and the structured
                // key-unavailable signer failure survive; only genuine
                // operation failures get stringified into
                // `InvalidIdentityData`.
                crate::error::promote_document_trade_error_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to purchase document: {e}"
                    ))
                })
            })?;
        Ok(confirmed)
    }
}

/// The properties `properties_json`, a JSON object keyed by property name,
/// holds for a document of `document_type`, sanitized against its schema:
/// byte arrays given as hex (or base64) strings and identifiers given as
/// base58 (or hex) strings become the protocol's native `Bytes` and
/// `Identifier` values, as `rs-sdk-ffi`'s document create converts them.
pub(super) fn document_properties_from_json(
    document_type: DocumentTypeRef<'_>,
    properties_json: &str,
) -> Result<BTreeMap<String, Value>, PlatformWalletError> {
    let properties_value: serde_json::Value =
        serde_json::from_str(properties_json).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Invalid document properties JSON: {e}"
            ))
        })?;
    let mut properties: BTreeMap<String, Value> = serde_json::from_value(properties_value)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Document properties must be a JSON object keyed by property name: {e}"
            ))
        })?;
    document_type.sanitize_document_properties(&mut properties);
    Ok(properties)
}

/// The values a delete-by-values names, parsed from `properties_json`, and
/// its `$createdAt`, taken out of them.
fn values_from_json(
    properties_json: &str,
) -> Result<(BTreeMap<String, Value>, Option<u64>), PlatformWalletError> {
    let properties_value: serde_json::Value =
        serde_json::from_str(properties_json).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Invalid document properties JSON: {e}"
            ))
        })?;
    let mut properties: BTreeMap<String, Value> = serde_json::from_value(properties_value)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Document properties must be a JSON object keyed by property name: {e}"
            ))
        })?;
    let created_at = match properties.remove(CREATED_AT) {
        None => None,
        Some(value) => Some(value.to_integer::<u64>().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "{CREATED_AT} must be a number of milliseconds: {e}"
            ))
        })?),
    };
    Ok((properties, created_at))
}

/// The `document_type_name` type of `data_contract`, which
/// [`IdentityWallet::select_document_signing_key`] reads the signing rules
/// from.
fn document_type_of<'a>(
    data_contract: &'a DataContract,
    document_type_name: &str,
) -> Result<&'a DocumentType, PlatformWalletError> {
    data_contract
        .document_type_borrowed_for_name(document_type_name)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Document type {document_type_name:?} not found on contract {}: {e}",
                data_contract.id()
            ))
        })
}

/// A refusal of
/// [`index_only_delete_document`](dash_sdk::platform::documents::transitions::index_only_delete_document)
/// carries its own text; any other SDK error keeps its rendering.
fn delete_preparation_error(error: dash_sdk::Error) -> PlatformWalletError {
    match error {
        dash_sdk::Error::Generic(message) => PlatformWalletError::InvalidIdentityData(message),
        other => PlatformWalletError::InvalidIdentityData(other.to_string()),
    }
}

#[cfg(test)]
mod tests;
