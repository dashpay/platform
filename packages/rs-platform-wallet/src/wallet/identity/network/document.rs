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

use super::key_selection::{
    check_signing_key, usable_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
    WALLET_SIGNING_KEY_TYPES,
};
use super::signing_key::SigningAttempts;
use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;

use dpp::address_funds::AddressWitness;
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
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Value};
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::batch_transition::methods::{
    DocumentWriteKind, StateTransitionCreationOptions,
};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use dash_sdk::platform::documents::transitions::{
    DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentEraseResult,
    DocumentEraseTransitionBuilder, DocumentPurchaseResult, DocumentPurchaseTransitionBuilder,
    DocumentReplaceResult, DocumentReplaceTransitionBuilder, DocumentSetPriceResult,
    DocumentSetPriceTransitionBuilder, DocumentTransferResult, DocumentTransferTransitionBuilder,
};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::put_document::PutDocument;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::{ContextProvider, DocumentQuery, Fetch};

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};

use super::*;

/// Whether a put creates its document or changes one Platform already stores,
/// which decides the key the wallet chooses for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocumentPut {
    /// A create: the key's contract bounds must cover every type it consumes.
    Create,
    /// A replace of a stored document.
    Change,
}

/// Borrowed-signer adapter — same shape as the local `SignerRef` in
/// `contract.rs` / `dpns.rs` / `transfer.rs`. Lets the
/// `Signer<IdentityPublicKey>` trait bound on the SDK's `PutDocument`
/// extension be satisfied with a `&S` instead of forcing the caller to
/// hand over ownership / wrap in an `Arc` per call.
pub(super) struct SignerRef<'a, S: ?Sized>(pub(super) &'a S);

impl<'a, S: ?Sized> std::fmt::Debug for SignerRef<'a, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignerRef")
    }
}

#[async_trait]
impl<'a, K, S> Signer<K> for SignerRef<'a, S>
where
    K: Send + Sync,
    S: Signer<K> + ?Sized + Send + Sync,
{
    async fn sign(&self, key: &K, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &K,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.0.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &K) -> bool {
        self.0.can_sign_with(key)
    }
}

/// The key that signs a document batch in `scope` whose document type requires
/// `requirement`: an AUTHENTICATION key of one of [`WALLET_SIGNING_KEY_TYPES`] at a level
/// consensus accepts, in [`usable_signing_key`]'s order of preference, where a key of a type
/// in `stopped` comes last.
pub(super) fn document_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    requirement: SecurityLevel,
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    usable_signing_key(
        identity,
        signer,
        Purpose::AUTHENTICATION,
        &requirement.document_signing_levels(),
        &WALLET_SIGNING_KEY_TYPES,
        scope,
        stopped,
    )
}

/// Check a key the caller chose to sign a document batch in `scope` whose document type
/// requires `requirement`, by the rules [`document_signing_key`] applies, except that any key
/// type Platform verifies is accepted.
pub(super) fn check_document_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    requirement: SecurityLevel,
    scope: SigningScope<'_>,
) -> Result<(), dash_sdk::Error> {
    check_signing_key(
        key,
        signer,
        &[Purpose::AUTHENTICATION],
        &requirement.document_signing_levels(),
        &PLATFORM_SIGNING_KEY_TYPES,
        scope,
    )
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
        if let Some(provider) = self.sdk.context_provider() {
            provider.register_data_contract(Arc::new(contract.clone()));
        }
    }

    /// Create a new revision-1 document on `contract_id`'s
    /// `document_type_name` owned by `owner_identity_id`, and broadcast
    /// it to Platform.
    ///
    /// The function:
    ///   1. Fetches the on-chain `DataContract` for `contract_id` via
    ///      `self.sdk` and resolves the owned `DocumentType` for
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
    ///   3. Selects the signing `IdentityPublicKey` from the in-memory
    ///      wallet manager: an AUTHENTICATION-purpose key of a type in
    ///      `WALLET_SIGNING_KEY_TYPES` (ECDSA first, `ECDSA_SECP256K1`
    ///      preferred, then the post-quantum types) whose security level
    ///      satisfies the document type's `security_level_requirement()`
    ///      and whose bounds cover the
    ///      document type and every type its create may consume (see
    ///      [`document_signing_key`]). Returns a clear error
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
        let platform_version = self.sdk.version();

        // 1. Fetch the on-chain contract + resolve the document type.
        let data_contract = DataContract::fetch(&self.sdk, *contract_id)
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
        //    AUTHENTICATION key of one of `WALLET_SIGNING_KEY_TYPES` whose
        //    security level satisfies
        //    the document type's requirement (NOT a fixed CRITICAL like
        //    the contract-create path).
        //    A key the signer reports unavailable when asked to sign is
        //    passed over and the next eligible key signs.
        //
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
        self.put_document_with_chosen_key(
            &document,
            &document_type,
            None,
            DocumentPut::Create,
            signer,
            settings,
            |e| {
                // Preserve a structured key-unavailable signer failure so the
                // FFI boundary can still restore code 31; only genuine
                // operation failures get stringified into `InvalidIdentityData`.
                preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to put document to platform: {e}"
                    ))
                })
            },
        )
        .await
    }

    /// The key a `document_type` state transition of `signing_identity_id`
    /// in `scope` is signed with when the caller names none:
    /// [`document_signing_key`]'s choice among the owner identity's keys in
    /// the wallet manager. The wallet manager lock is released before
    /// `signer` is asked.
    pub(super) async fn select_document_signing_key<S>(
        &self,
        signing_identity_id: &Identifier,
        document_type: &DocumentType,
        scope: SigningScope<'_>,
        signer: &S,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey>,
    {
        let required_level = document_type.security_level_requirement();
        let identity = {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm)?
                .identity_manager
                .wallet_identity(&self.wallet_id, signing_identity_id)
                .map(|managed| managed.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*signing_identity_id))?
        };
        let stopped = self.sdk.stopped_key_types();
        let signing_key = document_signing_key(&identity, signer, required_level, scope, &stopped)?
            .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                identity_id: *signing_identity_id,
                purposes: vec![Purpose::AUTHENTICATION],
                security_levels: required_level.document_signing_levels(),
                key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                transition: format!("a {} document transition", document_type.name()),
            })?;
        Ok(signing_key.clone())
    }

    /// [`Self::put_document_keeping_owner_balance`] of a document of
    /// `document_type`, signed with the key the wallet chooses for the
    /// document's owner with [`Self::select_document_signing_key`]: in a
    /// [`SigningScope::DocumentCreate`] scope for a create, in the document
    /// type's scope for a change.
    ///
    /// A key the signer reports unavailable when asked to sign is passed
    /// over and the next eligible key signs: nothing was sent with the
    /// first (see [`SigningAttempts`]). `put_error` gives the put's failure
    /// the caller's form.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn put_document_with_chosen_key<S>(
        &self,
        document: &Document,
        document_type: &DocumentType,
        entropy: Option<[u8; 32]>,
        put: DocumentPut,
        signer: &S,
        settings: Option<PutSettings>,
        put_error: impl Fn(dash_sdk::Error) -> PlatformWalletError,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let owner_identity_id = &document.owner_id();
        let signer = &SigningAttempts::new(signer);
        let put_error = &put_error;
        signer
            .sign_with_a_usable_key(
                || async move {
                    let scope = match put {
                        DocumentPut::Create => SigningScope::DocumentCreate {
                            document_type: document_type.as_ref(),
                        },
                        DocumentPut::Change => SigningScope::DocumentType {
                            contract_id: document_type.data_contract_id(),
                            document_type_name: document_type.name(),
                        },
                    };
                    self.select_document_signing_key(
                        owner_identity_id,
                        document_type,
                        scope,
                        signer,
                    )
                    .await
                },
                |signing_key| async move {
                    self.put_document_keeping_owner_balance(
                        document,
                        document_type.clone(),
                        entropy,
                        signing_key,
                        signer,
                        settings,
                    )
                    .await
                    .map_err(put_error)
                },
            )
            .await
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
                &self.sdk,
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
        let data_contract = DataContract::fetch(&self.sdk, *contract_id)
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
        Document::fetch(&self.sdk, query)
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
    /// The key must exist and pass [`check_document_signing_key`]:
    /// AUTHENTICATION-purpose, a key type Platform verifies, at an accepted
    /// level, enabled, unexpired and inside its contract bounds. Signing with a
    /// non-AUTHENTICATION key, e.g. a TRANSFER/CRITICAL key, is rejected
    /// by consensus with "requires AUTHENTICATION". `signer` must be able
    /// to sign with it. Every refusal precedes the build, so it is `NotSent`.
    async fn resolve_authentication_signing_key(
        &self,
        owner_identity_id: &Identifier,
        signing_key_id: u32,
        data_contract: &DataContract,
        document_type_name: &str,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let requirement = data_contract
            .document_type_for_name(document_type_name)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Document type {document_type_name:?} not found on contract {}: {e}",
                    data_contract.id()
                ))
                .before_dispatch()
            })?
            .security_level_requirement();
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
            .before_dispatch()
        })?;
        let manager = &info.identity_manager;
        let identity = manager
            .identity(owner_identity_id)
            .map(|m| m.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*owner_identity_id))?;
        drop(wm);
        let key = identity
            .get_public_key_by_id(signing_key_id)
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Signing key {signing_key_id} not found on identity {owner_identity_id}"
                ))
                .before_dispatch()
            })?
            .clone();
        check_document_signing_key(
            &key,
            signer,
            requirement,
            SigningScope::DocumentType {
                contract_id: data_contract.id(),
                document_type_name,
            },
        )
        .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        Ok(key)
    }

    /// The creation options a replace, transfer or price update of `document` by
    /// `identity_id` is signed with: ones naming `identity_id` as the signer, which signs as
    /// the document's owner when it owns it. Whether another identity may sign is the SDK's
    /// shared signer resolution to say
    /// ([`StateTransitionCreationOptions::write_signer_id`]): on a document type without
    /// permissions, or at a protocol version without them, it refuses here, before anything
    /// is signed, since sent the write would only be a paid refusal. On a type with
    /// permissions Platform judges the rules.
    fn document_write_options(
        document: &Document,
        document_type: DocumentTypeRef<'_>,
        identity_id: &Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionCreationOptions, PlatformWalletError> {
        let options = StateTransitionCreationOptions {
            signer_identity_id: Some(*identity_id),
            ..Default::default()
        };
        options
            .write_signer_id(
                DocumentWriteKind::StoredDocument,
                document_type,
                document.owner_id(),
                platform_version,
            )
            .map_err(|e| {
                PlatformWalletError::InvalidParameter(format!(
                    "Document {} is owned by {}, not by {identity_id}: {e}",
                    document.id(),
                    document.owner_id()
                ))
            })?;
        Ok(options)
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
    /// hold is refused before anything is signed. On a document type with permissions (protocol version 16)
    /// `owner_identity_id` may be another identity of the wallet the type's rules may grant
    /// the action: the write is signed as it, with its own key and contract nonce, and
    /// Platform judges the rules. On such a type the returned document is the state the
    /// write was proved to leave, not proof that this submission executed: another
    /// identity's write may leave the same document.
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
        let write_options = Self::document_write_options(
            &document,
            document_type.as_ref(),
            owner_identity_id,
            self.sdk.version(),
        )?;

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

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (data_contract, document_type, document) = (&data_contract, &document_type, &document);
        let DocumentReplaceResult::Document(confirmed) = signer
            .sign_with_a_usable_key(
                || {
                    self.select_document_signing_key(
                        owner_identity_id,
                        document_type,
                        SigningScope::DocumentType {
                            contract_id: data_contract.id(),
                            document_type_name,
                        },
                        signer,
                    )
                },
                |signing_key| async move {
                    let builder = DocumentReplaceTransitionBuilder::new(
                        Arc::clone(data_contract),
                        document_type_name.to_string(),
                        document.clone(),
                    )
                    .with_state_transition_creation_options(write_options);
                    self.sdk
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
                        })
                },
            )
            .await?;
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

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let data_contract = &data_contract;
        let DocumentDeleteResult::Deleted(deleted_id) = signer
            .sign_with_a_usable_key(
                || async move {
                    self.select_document_signing_key(
                        owner_identity_id,
                        document_type_of(data_contract, document_type_name)?,
                        SigningScope::DocumentType {
                            contract_id: data_contract.id(),
                            document_type_name,
                        },
                        signer,
                    )
                    .await
                },
                |signing_key| async move {
                    // Delete is keyed by (document_id, owner_id); no
                    // current-document fetch is required.
                    let builder = DocumentDeleteTransitionBuilder::new(
                        Arc::clone(data_contract),
                        document_type_name.to_string(),
                        *document_id,
                        *owner_identity_id,
                    );
                    self.sdk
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
                        })
                },
            )
            .await?;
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
        // The values are checked before a key is chosen. The first attempt
        // sends the transition built for that check; a later one builds its
        // own from the same values.
        let delete_by_values = || {
            DocumentDeleteTransitionBuilder::from_values(
                Arc::clone(&data_contract),
                document_type_name.to_string(),
                *document_id,
                *owner_identity_id,
                values.clone(),
                created_at,
                self.sdk.version(),
            )
            .map_err(delete_preparation_error)
        };
        let checked = std::sync::Mutex::new(Some(delete_by_values()?));

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (data_contract, delete_by_values, checked) =
            (&data_contract, &delete_by_values, &checked);
        let DocumentDeleteResult::Deleted(deleted_id) = signer
            .sign_with_a_usable_key(
                || async move {
                    self.select_document_signing_key(
                        owner_identity_id,
                        document_type_of(data_contract, document_type_name)?,
                        SigningScope::DocumentType {
                            contract_id: data_contract.id(),
                            document_type_name,
                        },
                        signer,
                    )
                    .await
                },
                |signing_key| async move {
                    let checked = checked.lock().unwrap_or_else(|e| e.into_inner()).take();
                    let builder = match checked {
                        Some(builder) => builder,
                        None => delete_by_values()?,
                    };
                    self.sdk
                        .document_delete(builder, &signing_key, &SignerRef(signer))
                        .await
                        .map_err(|e| {
                            preserve_signer_key_unavailable_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to delete document: {e}"
                                ))
                            })
                        })
                },
            )
            .await?;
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
    /// Signs with the explicit `signing_key_id`, an AUTHENTICATION key of a
    /// type Platform verifies that meets the document type's security level
    /// and contract bounds, and broadcasts via `Sdk::document_erase` on the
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
            .await
            .map_err(PlatformWalletError::before_dispatch)?;

        let signing_key = self
            .resolve_authentication_signing_key(
                owner_identity_id,
                signing_key_id,
                &data_contract,
                document_type_name,
                signer,
            )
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
    /// signed. On a document type with permissions (protocol version 16)
    /// `owner_identity_id` may be another identity of the wallet the type's rules may grant
    /// the action: the write is signed as it, with its own key and contract nonce, and
    /// Platform judges the rules. On such a type the returned document is the state the
    /// write was proved to leave, not proof that this submission executed: another
    /// identity's write may leave the same document.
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

        self.transfer_document_in_contract(
            owner_identity_id,
            data_contract,
            document_type_name,
            document_id,
            recipient_id,
            signer,
        )
        .await
    }

    /// Transfer like [`Self::transfer_document_with_signer`], on `data_contract` as the
    /// caller resolved it: the signing key is selected against that same contract, so the
    /// key and the transition it signs are judged by one contract snapshot.
    pub(super) async fn transfer_document_in_contract<S>(
        &self,
        owner_identity_id: &Identifier,
        data_contract: Arc<DataContract>,
        document_type_name: &str,
        document_id: &Identifier,
        recipient_id: &Identifier,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        let write_options = Self::document_write_options(
            &document,
            document_type_of(&data_contract, document_type_name)?.as_ref(),
            owner_identity_id,
            self.sdk.version(),
        )?;
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (data_contract, document) = (&data_contract, &document);
        let DocumentTransferResult::Document(confirmed) = signer
            .sign_with_a_usable_key(
                || async move {
                    self.select_document_signing_key(
                        owner_identity_id,
                        document_type_of(data_contract, document_type_name)?,
                        SigningScope::DocumentType {
                            contract_id: data_contract.id(),
                            document_type_name,
                        },
                        signer,
                    )
                    .await
                },
                |signing_key| async move {
                    let builder = DocumentTransferTransitionBuilder::new(
                        Arc::clone(data_contract),
                        document_type_name.to_string(),
                        document.clone(),
                        *recipient_id,
                    )
                    .with_state_transition_creation_options(write_options);
                    self.sdk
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
                        })
                },
            )
            .await?;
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
    /// not hold is refused before anything is signed. On a document type with permissions (protocol version 16)
    /// `owner_identity_id` may be another identity of the wallet the type's rules may grant
    /// the action: the write is signed as it, with its own key and contract nonce, and
    /// Platform judges the rules. On such a type the returned document is the state the
    /// write was proved to leave, not proof that this submission executed: another
    /// identity's write may leave the same document.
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

        self.set_document_price_in_contract(
            owner_identity_id,
            data_contract,
            document_type_name,
            document_id,
            price,
            signer,
        )
        .await
    }

    /// Set a price like [`Self::set_document_price_with_signer`], on `data_contract` as the
    /// caller resolved it: the signing key is selected against that same contract, so the
    /// key and the transition it signs are judged by one contract snapshot.
    pub(super) async fn set_document_price_in_contract<S>(
        &self,
        owner_identity_id: &Identifier,
        data_contract: Arc<DataContract>,
        document_type_name: &str,
        document_id: &Identifier,
        price: u64,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        let write_options = Self::document_write_options(
            &document,
            document_type_of(&data_contract, document_type_name)?.as_ref(),
            owner_identity_id,
            self.sdk.version(),
        )?;
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (data_contract, document) = (&data_contract, &document);
        let DocumentSetPriceResult::Document(confirmed) = signer
            .sign_with_a_usable_key(
                || async move {
                    self.select_document_signing_key(
                        owner_identity_id,
                        document_type_of(data_contract, document_type_name)?,
                        SigningScope::DocumentType {
                            contract_id: data_contract.id(),
                            document_type_name,
                        },
                        signer,
                    )
                    .await
                },
                |signing_key| async move {
                    let builder = DocumentSetPriceTransitionBuilder::new(
                        Arc::clone(data_contract),
                        document_type_name.to_string(),
                        document.clone(),
                        price as Credits,
                    )
                    .with_state_transition_creation_options(write_options);
                    self.sdk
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
                        })
                },
            )
            .await?;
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

        self.purchase_document_in_contract(
            data_contract,
            document_type_name,
            document_id,
            purchaser_identity_id,
            price,
            signer,
        )
        .await
    }

    /// Purchase like [`Self::purchase_document_with_signer`], on `data_contract` as the
    /// caller resolved it: the signing key is selected against that same contract, so the
    /// key and the transition it signs are judged by one contract snapshot.
    pub(super) async fn purchase_document_in_contract<S>(
        &self,
        data_contract: Arc<DataContract>,
        document_type_name: &str,
        document_id: &Identifier,
        purchaser_identity_id: &Identifier,
        price: u64,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (data_contract, document) = (&data_contract, &document);
        let DocumentPurchaseResult::Document(confirmed) = signer
            .sign_with_a_usable_key(
                || async move {
                    self.select_document_signing_key(
                        purchaser_identity_id,
                        document_type_of(data_contract, document_type_name)?,
                        SigningScope::DocumentType {
                            contract_id: data_contract.id(),
                            document_type_name,
                        },
                        signer,
                    )
                    .await
                },
                |signing_key| async move {
                    let builder = DocumentPurchaseTransitionBuilder::new(
                        Arc::clone(data_contract),
                        document_type_name.to_string(),
                        document.clone(),
                        *purchaser_identity_id,
                        price as Credits,
                    );
                    self.sdk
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
                        })
                },
            )
            .await?;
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
