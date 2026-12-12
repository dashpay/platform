//! Document create, replace, delete, erase, transfer, set-price, and purchase
//! operations on [`IdentityWallet`].

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dash_sdk::platform::documents::transitions::{
    DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentEraseResult,
    DocumentEraseTransitionBuilder, DocumentPurchaseResult, DocumentPurchaseTransitionBuilder,
    DocumentReplaceResult, DocumentReplaceTransitionBuilder, DocumentSetPriceResult,
    DocumentSetPriceTransitionBuilder, DocumentTransferResult, DocumentTransferTransitionBuilder,
};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::put_document::PutDocument;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::{DocumentQuery, Fetch};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::{DocumentType, DocumentTypeRef};
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::property_names::CREATED_AT;
use dpp::document::{Document, DocumentV0Getters, DocumentV0Setters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;

use crate::error::{
    preserve_signer_key_unavailable_or, promote_document_trade_error_or, PlatformWalletError,
};
use crate::util::lock_unpoisoned;

use super::key_selection::{
    check_signing_key, usable_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
    WALLET_SIGNING_KEY_TYPES,
};
use super::signing_key::SigningAttempts;
use super::tx_pipeline::SignerRef;
use super::*;

/// Whether a put creates a document or replaces an existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocumentPut {
    /// Create: key contract bounds must cover every type the create consumes.
    Create,
    /// Replace of a stored document.
    Change,
}

/// Select the AUTHENTICATION signing key for a document batch in `scope`
/// satisfying `requirement`, preferring non-stopped key types.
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

/// Validate an explicit caller-selected key for a document batch in `scope`.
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

/// Execute a document mutation through [`SigningAttempts`] +
/// [`IdentityWallet::select_document_signing_key`] + [`SignerRef`].
macro_rules! execute_document_mutation {
    (
        $self:expr,
        actor: $actor:expr,
        contract: $contract:expr,
        doc_type: $doc_type:expr,
        signer: $signer:expr,
        refs: ($($r:ident),* $(,)?),
        submit: |$dc:ident, $signing_key:ident, $signer_ref:ident| $submit:expr
    ) => {{
        let attempts = &SigningAttempts::new($signer);
        let contract_ref = &$contract;
        $(let $r = &$r;)*
        attempts
            .sign_with_a_usable_key(
                || async move {
                    $self
                        .select_document_signing_key(
                            $actor,
                            document_type_of(contract_ref, $doc_type)?,
                            SigningScope::DocumentType {
                                contract_id: contract_ref.id(),
                                document_type_name: $doc_type,
                            },
                            attempts,
                        )
                        .await
                },
                |$signing_key| async move {
                    let $dc = Arc::clone(contract_ref);
                    let $signer_ref = SignerRef(attempts);
                    $submit.await
                },
            )
            .await
    }};
}

impl IdentityWallet {
    /// Register a fetched contract in the SDK's context provider so post-broadcast
    /// proof verification can resolve it without an extra network fetch.
    pub(super) fn register_contract_for_proof_verification(&self, contract: &DataContract) {
        self.register_contract_arc(Arc::new(contract.clone()));
    }

    /// Create a new revision-1 document on `contract_id`'s `document_type_name`
    /// owned by `owner_identity_id`, and broadcast it to Platform.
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
        let data_contract = self
            .fetch_and_register_contract_with(
                *contract_id,
                |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to fetch contract {contract_id} for document create: {e}"
                    ))
                },
                || {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Data contract {contract_id} not found on Platform; cannot create document"
                    ))
                },
            )
            .await?;

        let document_type = data_contract
            .document_type_cloned_for_name(document_type_name)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Document type {document_type_name:?} not found on contract {contract_id}: {e}"
                ))
            })?;

        let properties = document_properties_from_json(document_type.as_ref(), properties_json)?;
        // SDK generates canonical entropy at broadcast when passed `None`.
        let document = document_type
            .as_ref()
            .create_document_from_data(
                properties.into(),
                *owner_identity_id,
                0,
                0,
                [0u8; 32],
                platform_version,
            )
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("Failed to build document: {e}"))
            })?;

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
                preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to put document to platform: {e}"
                    ))
                })
            },
        )
        .await
    }

    /// Select the AUTHENTICATION signing key for `signing_identity_id` in `scope`.
    /// Releases the wallet manager lock before consulting `signer`.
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

    /// Put `document` using a wallet-selected key with [`SigningAttempts`] fallback,
    /// persisting any proven post-write owner balance.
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

    /// Broadcast `document` with `signing_key`, persist any proven owner balance,
    /// and return the confirmed `Document`.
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

    /// Fetch `contract_id`, verify `document_type_name` exists on it, and register
    /// it for post-broadcast proof verification.
    pub(super) async fn fetch_contract_arc_for_document_op(
        &self,
        contract_id: &Identifier,
        document_type_name: &str,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        let data_contract = self
            .fetch_and_register_contract_with(
                *contract_id,
                |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to fetch contract {contract_id} for document operation: {e}"
                    ))
                },
                || {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Data contract {contract_id} not found on Platform; cannot operate on document"
                    ))
                },
            )
            .await?;
        document_type_of(&data_contract, document_type_name)?;
        Ok(data_contract)
    }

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

    /// Fetch `document_id`, verify ownership when `required_owner` is `Some`,
    /// and increment its revision for the next mutation.
    async fn fetch_and_bump_document(
        &self,
        data_contract: &Arc<DataContract>,
        document_type_name: &str,
        document_id: &Identifier,
        required_owner: Option<&Identifier>,
    ) -> Result<Document, PlatformWalletError> {
        let mut document = self
            .fetch_current_document(data_contract, document_type_name, document_id)
            .await?;
        if let Some(owner_id) = required_owner {
            Self::require_document_owner(&document, owner_id)?;
        }
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;
        Ok(document)
    }

    /// Resolve and validate an explicit `signing_key_id` for document erase.
    async fn resolve_authentication_signing_key(
        &self,
        owner_identity_id: &Identifier,
        signing_key_id: u32,
        data_contract: &DataContract,
        document_type_name: &str,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let requirement = document_type_of(data_contract, document_type_name)
            .map_err(PlatformWalletError::before_dispatch)?
            .security_level_requirement();
        let identity = self
            .clone_identity(owner_identity_id)
            .await
            .map_err(|e| match e {
                PlatformWalletError::WalletNotFound(_) => e.before_dispatch(),
                other => other,
            })?;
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

    /// Replace an existing document's properties and broadcast.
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
        let mut document = self
            .fetch_current_document(&data_contract, document_type_name, document_id)
            .await?;
        Self::require_document_owner(&document, owner_identity_id)?;

        let doc_type = document_type_of(&data_contract, document_type_name)?;
        document.set_properties(document_properties_from_json(
            doc_type.as_ref(),
            properties_json,
        )?);
        document.increment_revision().map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to increment document revision: {e}"
            ))
        })?;

        let DocumentReplaceResult::Document(confirmed) = execute_document_mutation!(
            self,
            actor: owner_identity_id,
            contract: data_contract,
            doc_type: document_type_name,
            signer: signer,
            refs: (document),
            submit: |dc, signing_key, signer_ref| async move {
                let builder = DocumentReplaceTransitionBuilder::new(
                    dc,
                    document_type_name.to_string(),
                    document.clone(),
                );
                self.sdk
                    .document_replace(builder, &signing_key, &signer_ref)
                    .await
                    .map_err(|e| {
                        preserve_signer_key_unavailable_or(e, |e| {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to replace document: {e}"
                            ))
                        })
                    })
            }
        )?;
        Ok(confirmed)
    }

    /// Delete an existing document by id and broadcast.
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
        let DocumentDeleteResult::Deleted(deleted_id) = execute_document_mutation!(
            self,
            actor: owner_identity_id,
            contract: data_contract,
            doc_type: document_type_name,
            signer: signer,
            refs: (),
            submit: |dc, signing_key, signer_ref| async move {
                let builder = DocumentDeleteTransitionBuilder::new(
                    dc,
                    document_type_name.to_string(),
                    *document_id,
                    *owner_identity_id,
                );
                self.sdk
                    .document_delete(builder, &signing_key, &signer_ref)
                    .await
                    .map_err(|e| {
                        preserve_signer_key_unavailable_or(e, |e| {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to delete document: {e}"
                            ))
                        })
                    })
            }
        )?;
        Ok(deleted_id)
    }

    /// Delete an `indexOnly` document by its property values and broadcast.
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
        // Validate values up front before key selection; reuse for the first attempt.
        let checked = Mutex::new(Some(delete_by_values()?));

        let DocumentDeleteResult::Deleted(deleted_id) = execute_document_mutation!(
            self,
            actor: owner_identity_id,
            contract: data_contract,
            doc_type: document_type_name,
            signer: signer,
            refs: (delete_by_values, checked),
            submit: |_dc, signing_key, signer_ref| async move {
                let builder = match lock_unpoisoned(checked).take() {
                    Some(builder) => builder,
                    None => delete_by_values()?,
                };
                self.sdk
                    .document_delete(builder, &signing_key, &signer_ref)
                    .await
                    .map_err(|e| {
                        preserve_signer_key_unavailable_or(e, |e| {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to delete document: {e}"
                            ))
                        })
                    })
            }
        )?;
        Ok(deleted_id)
    }

    /// Erase a chunk of retained revisions of a deleted document using an explicit key.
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
                preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to erase document: {e}"
                    ))
                })
            })?;
        Ok(absent_id)
    }

    /// Transfer an existing document to `recipient_id` and broadcast.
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

    /// Transfer using an already-resolved `data_contract` snapshot.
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
        let document = self
            .fetch_and_bump_document(
                &data_contract,
                document_type_name,
                document_id,
                Some(owner_identity_id),
            )
            .await?;
        let DocumentTransferResult::Document(confirmed) = execute_document_mutation!(
            self,
            actor: owner_identity_id,
            contract: data_contract,
            doc_type: document_type_name,
            signer: signer,
            refs: (document),
            submit: |dc, signing_key, signer_ref| async move {
                let builder = DocumentTransferTransitionBuilder::new(
                    dc,
                    document_type_name.to_string(),
                    document.clone(),
                    *recipient_id,
                );
                self.sdk
                    .document_transfer(builder, &signing_key, &signer_ref)
                    .await
                    .map_err(|e| {
                        promote_document_trade_error_or(e, |e| {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to transfer document: {e}"
                            ))
                        })
                    })
            }
        )?;
        Ok(confirmed)
    }

    /// Set the trade price of an existing document and broadcast.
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

    /// Set price using an already-resolved `data_contract` snapshot.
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
        let document = self
            .fetch_and_bump_document(
                &data_contract,
                document_type_name,
                document_id,
                Some(owner_identity_id),
            )
            .await?;
        let DocumentSetPriceResult::Document(confirmed) = execute_document_mutation!(
            self,
            actor: owner_identity_id,
            contract: data_contract,
            doc_type: document_type_name,
            signer: signer,
            refs: (document),
            submit: |dc, signing_key, signer_ref| async move {
                let builder = DocumentSetPriceTransitionBuilder::new(
                    dc,
                    document_type_name.to_string(),
                    document.clone(),
                    price as Credits,
                );
                self.sdk
                    .document_set_price(builder, &signing_key, &signer_ref)
                    .await
                    .map_err(|e| {
                        promote_document_trade_error_or(e, |e| {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to set document price: {e}"
                            ))
                        })
                    })
            }
        )?;
        Ok(confirmed)
    }

    /// Purchase an existing for-sale document and broadcast.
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

    /// Purchase using an already-resolved `data_contract` snapshot.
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
        let document = self
            .fetch_and_bump_document(&data_contract, document_type_name, document_id, None)
            .await?;
        let DocumentPurchaseResult::Document(confirmed) = execute_document_mutation!(
            self,
            actor: purchaser_identity_id,
            contract: data_contract,
            doc_type: document_type_name,
            signer: signer,
            refs: (document),
            submit: |dc, signing_key, signer_ref| async move {
                let builder = DocumentPurchaseTransitionBuilder::new(
                    dc,
                    document_type_name.to_string(),
                    document.clone(),
                    *purchaser_identity_id,
                    price as Credits,
                );
                self.sdk
                    .document_purchase(builder, &signing_key, &signer_ref)
                    .await
                    .map_err(|e| {
                        promote_document_trade_error_or(e, |e| {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to purchase document: {e}"
                            ))
                        })
                    })
            }
        )?;
        Ok(confirmed)
    }
}

fn parse_properties_object(
    properties_json: &str,
) -> Result<BTreeMap<String, Value>, PlatformWalletError> {
    let properties_value: serde_json::Value =
        serde_json::from_str(properties_json).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Invalid document properties JSON: {e}"
            ))
        })?;
    serde_json::from_value(properties_value).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Document properties must be a JSON object keyed by property name: {e}"
        ))
    })
}

/// Parse `properties_json` into a schema-sanitized Platform property map.
pub(super) fn document_properties_from_json(
    document_type: DocumentTypeRef<'_>,
    properties_json: &str,
) -> Result<BTreeMap<String, Value>, PlatformWalletError> {
    let mut properties = parse_properties_object(properties_json)?;
    document_type.sanitize_document_properties(&mut properties);
    Ok(properties)
}

fn values_from_json(
    properties_json: &str,
) -> Result<(BTreeMap<String, Value>, Option<u64>), PlatformWalletError> {
    let mut properties = parse_properties_object(properties_json)?;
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

fn delete_preparation_error(error: dash_sdk::Error) -> PlatformWalletError {
    match error {
        dash_sdk::Error::Generic(message) => PlatformWalletError::InvalidIdentityData(message),
        other => PlatformWalletError::InvalidIdentityData(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    use dpp::bls::native_bls::NativeBlsModule;
    use dpp::consensus::signature::{PublicKeyIsDisabledError, SignatureError};
    use dpp::consensus::ConsensusError;
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
    use dpp::data_contract::factory::DataContractFactory;
    use dpp::data_contracts::SystemDataContract;
    use dpp::document::DocumentV0;
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::KeyType;
    use dpp::platform_value::{platform_value, BinaryData};
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::util::hash::ripemd160_sha256;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use simple_signer::signer::SimpleSigner;

    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::{PaymentDelivery, PlatformWallet};

    use super::super::decision_proposal::tests::proposals_sdk;
    use super::super::key_selection::tests::{bound_key, identity, key};
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, available, identity as identity_of,
        lock_checking_signer, wallet_with_identity, wallet_with_signing_keys,
        wallet_with_signing_keys_on, KeyFilter, MismatchedStoredKeys,
    };
    use super::super::tx_pipeline::test_helpers::{identity_with_keys, make_key};
    use super::*;

    const SELLER: [u8; 32] = [0x52; 32];
    const NOTE_ID: [u8; 32] = [0x4E; 32];
    const CONTRACT: [u8; 32] = [0xDA; 32];

    fn owner() -> Identifier {
        Identifier::default()
    }

    fn contract_requiring(requirement: SecurityLevel) -> DataContract {
        DataContractFactory::new(PlatformVersion::latest().protocol_version)
            .unwrap()
            .create_with_value_config(
                Identifier::from([1; 32]),
                1,
                platform_value!({
                    "note": {
                        "type": "object",
                        "documentsMutable": true,
                        "canBeDeleted": true,
                        "transferable": 1,
                        "tradeMode": 1,
                        "signatureSecurityLevelRequirement": requirement as u8,
                        "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                        "additionalProperties": false
                    }
                }),
                None,
                None,
            )
            .unwrap()
            .data_contract_owned()
    }

    fn type_scope(document_type: &DocumentType) -> SigningScope<'_> {
        SigningScope::DocumentType {
            contract_id: document_type.data_contract_id(),
            document_type_name: document_type.name(),
        }
    }

    fn create_scope(document_type: &DocumentType) -> SigningScope<'_> {
        SigningScope::DocumentCreate {
            document_type: document_type.as_ref(),
        }
    }

    fn note_type(requirement: SecurityLevel) -> DocumentType {
        contract_requiring(requirement)
            .document_type_cloned_for_name("note")
            .unwrap()
    }

    fn auth_key(id: u32, level: SecurityLevel, key_type: KeyType) -> IdentityPublicKey {
        make_key(id, Purpose::AUTHENTICATION, level, key_type)
    }

    fn bound_elsewhere(id: u32, level: SecurityLevel) -> IdentityPublicKey {
        bound_key(
            id,
            level,
            Some(ContractBounds::SingleContract {
                id: Identifier::from([0x0E; 32]),
            }),
        )
    }

    fn assert_signer_key_unavailable(error: PlatformWalletError) {
        assert!(
            matches!(
                error,
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref msg)))
                    if msg.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
            ),
            "{error:?}"
        );
    }

    async fn hold_identity(
        wallet: &PlatformWallet,
        identity_id: Identifier,
        index: u32,
        keys: Vec<IdentityPublicKey>,
    ) {
        let id = identity_with_keys(identity_id, keys);
        let mut wm = wallet.identity().wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity(id, index, wallet.wallet_id(), &wallet.identity().persister)
            .unwrap();
    }

    async fn automatic_key(wallet: &PlatformWallet, identity_id: Identifier) -> u32 {
        let note = note_type(SecurityLevel::HIGH);
        wallet
            .identity()
            .select_document_signing_key(
                &identity_id,
                &note,
                type_scope(&note),
                &KeyFilter(|_| true),
            )
            .await
            .unwrap()
            .id()
    }

    fn listed_note() -> Document {
        DocumentV0 {
            id: Identifier::from(NOTE_ID),
            owner_id: Identifier::from(SELLER),
            properties: BTreeMap::from([("message".to_string(), Value::Text("hi".to_string()))]),
            revision: Some(1),
            ..Default::default()
        }
        .into()
    }

    fn own_note() -> Document {
        let mut note = listed_note();
        note.set_owner_id(owner());
        note
    }

    async fn wallet_reading(
        contract: &DataContract,
        document_type_name: &str,
        stored: Option<Document>,
        nonce_reader: Option<Identifier>,
    ) -> Arc<PlatformWallet> {
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        if let Some(stored) = stored {
            let query = DocumentQuery::new(Arc::new(contract.clone()), document_type_name)
                .unwrap()
                .with_document_id(&Identifier::from(NOTE_ID));
            sdk.mock().expect_fetch(query, Some(stored)).await.unwrap();
        }
        if let Some(reader) = nonce_reader {
            sdk.mock()
                .expect_fetch(
                    (reader, contract.id()),
                    Some(IdentityContractNonceFetcher(3)),
                )
                .await
                .unwrap();
        }
        wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
    }

    #[tokio::test]
    async fn should_select_rank_and_validate_document_signing_keys() {
        let wallet = wallet_with_signing_keys().await;
        let iw = wallet.identity();
        let any = KeyFilter(|_| true);

        // Skip bound-elsewhere and expired keys
        let id0 = Identifier::from([0x31; 32]);
        hold_identity(
            &wallet,
            id0,
            1,
            vec![
                bound_elsewhere(1, SecurityLevel::CRITICAL),
                auth_key(2, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1)
                    .with_limits(None, Some(1)),
                auth_key(3, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1)
                    .with_limits(None, Some(u64::MAX)),
            ],
        )
        .await;
        assert_eq!(automatic_key(&wallet, id0).await, 3);

        // Rank ECDSA_HASH160 vs ECDSA_SECP256K1 across limits & availability
        let cases: &[(u8, u32, Vec<IdentityPublicKey>, u32)] = &[
            (
                0x32,
                2,
                vec![
                    auth_key(0, SecurityLevel::MASTER, KeyType::ECDSA_SECP256K1),
                    auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
                ],
                1,
            ),
            (
                0x33,
                3,
                vec![
                    auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_HASH160)
                        .with_limits(Some(1_000), None),
                    auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1)
                        .with_limits(Some(1_000), None),
                ],
                2,
            ),
            (
                0x35,
                4,
                vec![
                    auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1)
                        .with_limits(Some(1_000), None),
                    auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
                ],
                2,
            ),
        ];
        for (b, idx, keys, expected) in cases {
            let iid = Identifier::from([*b; 32]);
            hold_identity(&wallet, iid, *idx, keys.clone()).await;
            assert_eq!(automatic_key(&wallet, iid).await, *expected);
        }
        let id4 = Identifier::from([0x34; 32]);
        hold_identity(
            &wallet,
            id4,
            5,
            vec![
                auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1),
                auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
            ],
        )
        .await;
        let note = note_type(SecurityLevel::HIGH);
        assert_eq!(
            iw.select_document_signing_key(&id4, &note, type_scope(&note), &available(&[2]))
                .await
                .unwrap()
                .id(),
            2
        );

        // Create scope covers consumed types (DPNS tombstone)
        let dpns =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap();
        let tombstone = dpns.document_type_borrowed_for_name("tombstone").unwrap();
        assert!(!tombstone
            .as_ref()
            .consumable_document_type_names()
            .is_empty());
        let tombstone_only = || {
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContractDocumentType {
                    id: dpns.id(),
                    document_type_name: "tombstone".into(),
                }),
            )
        };
        let creator = Identifier::from([0x36; 32]);
        hold_identity(
            &wallet,
            creator,
            6,
            vec![
                tombstone_only(),
                bound_key(
                    2,
                    SecurityLevel::CRITICAL,
                    Some(ContractBounds::SingleContract { id: dpns.id() }),
                ),
            ],
        )
        .await;
        assert_eq!(
            iw.select_document_signing_key(&creator, tombstone, create_scope(tombstone), &any)
                .await
                .unwrap()
                .id(),
            2
        );
        assert_eq!(
            iw.select_document_signing_key(&creator, tombstone, type_scope(tombstone), &any)
                .await
                .unwrap()
                .id(),
            1
        );
        let narrow = Identifier::from([0x37; 32]);
        hold_identity(&wallet, narrow, 7, vec![tombstone_only()]).await;
        assert!(matches!(
            iw.select_document_signing_key(&narrow, tombstone, create_scope(tombstone), &any)
                .await,
            Err(PlatformWalletError::NoUsableSigningKey { .. })
        ));

        // Availability, lock release, unknown identity, and security-level selection
        assert_eq!(
            iw.select_document_signing_key(&owner(), &note, type_scope(&note), &available(&[2]))
                .await
                .unwrap()
                .id(),
            2
        );
        assert_eq!(
            iw.select_document_signing_key(&owner(), &note, type_scope(&note), &available(&[1, 2]))
                .await
                .unwrap()
                .id(),
            1
        );
        assert_signer_key_unavailable(
            iw.select_document_signing_key(
                &owner(),
                &note,
                type_scope(&note),
                &lock_checking_signer(iw),
            )
            .await
            .unwrap_err(),
        );
        let stranger = Identifier::from([5; 32]);
        assert!(
            matches!(iw.select_document_signing_key(&stranger, &note, type_scope(&note), &available(&[1])).await, Err(PlatformWalletError::IdentityNotFound(id)) if id == stranger)
        );

        {
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .unwrap()
                .identity_manager
                .identity_mut(&owner())
                .unwrap()
                .identity
                .add_public_key(auth_key(0, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1));
        }
        let crit = note_type(SecurityLevel::CRITICAL);
        assert_eq!(
            iw.select_document_signing_key(&owner(), &note, type_scope(&note), &available(&[0, 2]))
                .await
                .unwrap()
                .id(),
            0
        );
        assert_eq!(
            iw.select_document_signing_key(&owner(), &crit, type_scope(&crit), &available(&[0, 2]))
                .await
                .unwrap()
                .id(),
            2
        );
        assert_signer_key_unavailable(
            iw.select_document_signing_key(&owner(), &crit, type_scope(&crit), &available(&[0]))
                .await
                .unwrap_err(),
        );
    }

    macro_rules! assert_next_key_signs {
        ($name:literal, $c:expr, $dt:literal, $stored:expr, |$w:ident, $s:ident| $op:expr) => {{
            let wallet = wallet_reading($c, $dt, $stored, Some(owner())).await;
            let $w = wallet.identity();
            let signer = MismatchedStoredKeys::new(&[1]);
            let $s = &signer;
            let err = Box::pin($op)
                .await
                .map(drop)
                .expect_err(concat!($name, ": mock answers no broadcast"));
            assert_sent_once_with_the_next_key(&signer, &[1], 2, &($name, err));
        }};
    }

    #[tokio::test]
    async fn should_sign_document_purchase_with_buyer_key_and_refuse_wrong_owner_transfer() {
        let contract = contract_requiring(SecurityLevel::HIGH);
        let (cid, nid, other) = (
            contract.id(),
            Identifier::from(NOTE_ID),
            Identifier::from([0x77; 32]),
        );

        // Purchase signs with buyer key
        let wallet = wallet_reading(&contract, "note", Some(listed_note()), Some(owner())).await;
        let fixed = ScriptedIdentitySigner::fixed();
        let err = wallet
            .identity()
            .purchase_document_with_signer(&owner(), &cid, "note", &nid, 1_000, &fixed)
            .await
            .unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::InvalidIdentityData(ref m) if m.starts_with("Failed to purchase document") && m.contains("BroadcastStateTransitionRequest"))
        );
        assert_eq!(fixed.signed_key_ids(), vec![1]);

        // Transfer refuses non-owner before signing
        let wallet = wallet_reading(&contract, "note", Some(listed_note()), None).await;
        let fixed = ScriptedIdentitySigner::fixed();
        let err = wallet
            .identity()
            .transfer_document_with_signer(&owner(), &cid, "note", &nid, &other, &fixed)
            .await
            .unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::InvalidParameter(ref m) if m.contains("is owned by"))
        );
        assert!(fixed.signed_key_ids().is_empty());
    }

    #[tokio::test]
    async fn should_fallback_to_next_key_on_create_replace_and_delete_document() {
        let contract = contract_requiring(SecurityLevel::HIGH);
        let (cid, nid) = (contract.id(), Identifier::from(NOTE_ID));

        assert_next_key_signs!("create", &contract, "note", None, |w, s| w
            .create_document_with_signer(
                &owner(),
                &cid,
                "note",
                r#"{"message":"hi"}"#,
                None,
                s
            ));
        assert_next_key_signs!("replace", &contract, "note", Some(own_note()), |w, s| w
            .replace_document_with_signer(
                &owner(),
                &cid,
                "note",
                &nid,
                r#"{"message":"hello"}"#,
                s
            ));
        assert_next_key_signs!("delete", &contract, "note", None, |w, s| w
            .delete_document_with_signer(&owner(), &cid, "note", &nid, s));

        let yappr = dpp::tests::json_document::json_document_to_contract(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../rs-drive/tests/supporting_files/contract/yappr-likes/yappr-likes-contract.json"
            ),
            true,
            PlatformVersion::latest(),
        )
        .unwrap();
        let post = bs58::encode([0xe3; 32]).into_string();
        assert_next_key_signs!("delete by values", &yappr, "like", None, |w, s| w
            .delete_document_by_values_with_signer(
                &owner(),
                &yappr.id(),
                "like",
                &nid,
                &format!(r#"{{"hashtag":"dash","postId":"{post}"}}"#),
                s
            ));
    }

    #[tokio::test]
    async fn should_fallback_to_next_key_on_transfer_set_price_and_purchase_document() {
        let contract = contract_requiring(SecurityLevel::HIGH);
        let (cid, nid, other) = (
            contract.id(),
            Identifier::from(NOTE_ID),
            Identifier::from([0x77; 32]),
        );

        assert_next_key_signs!("transfer", &contract, "note", Some(own_note()), |w, s| w
            .transfer_document_with_signer(&owner(), &cid, "note", &nid, &other, s));
        assert_next_key_signs!("set price", &contract, "note", Some(own_note()), |w, s| w
            .set_document_price_with_signer(&owner(), &cid, "note", &nid, 1_000, s));
        assert_next_key_signs!(
            "purchase",
            &contract,
            "note",
            Some(listed_note()),
            |w, s| w.purchase_document_with_signer(&owner(), &cid, "note", &nid, 1_000, s)
        );
    }

    #[tokio::test]
    async fn should_refuse_invalid_explicit_keys_and_missing_erase_doc_type_as_not_sent() {
        let mut holder = identity_of(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        holder
            .public_keys_mut()
            .get_mut(&1)
            .unwrap()
            .set_disabled_at(1);
        let wallet = wallet_with_identity(holder).await;
        let dashpay = super::super::dashpay_contract().unwrap();
        let never = KeyFilter(|_| panic!("must not query signer"));

        let err = wallet
            .identity()
            .resolve_authentication_signing_key(&owner(), 1, &dashpay, "contactRequest", &never)
            .await
            .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        let expected = ConsensusError::from(SignatureError::PublicKeyIsDisabledError(
            PublicKeyIsDisabledError::new(1),
        ));
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::Sdk(s) if s.consensus_error() == Some(&expected))
        );

        let err = wallet
            .identity()
            .resolve_authentication_signing_key(&owner(), 99, &dashpay, "contactRequest", &never)
            .await
            .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::InvalidIdentityData(m) if m.contains("Signing key 99 not found"))
        );

        let wallet = wallet_with_signing_keys().await;
        assert_signer_key_unavailable(
            wallet
                .identity()
                .resolve_authentication_signing_key(
                    &owner(),
                    1,
                    &dashpay,
                    "contactRequest",
                    &lock_checking_signer(wallet.identity()),
                )
                .await
                .unwrap_err(),
        );

        let contract = contract_requiring(SecurityLevel::HIGH);
        let wallet = wallet_reading(&contract, "note", None, None).await;
        let signer = ScriptedIdentitySigner::fixed();
        let err = wallet
            .identity()
            .erase_document_with_signer(
                &owner(),
                &contract.id(),
                "missing",
                &Identifier::from(NOTE_ID),
                1,
                &signer,
            )
            .await
            .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::InvalidIdentityData(m) if m.contains("Document type \"missing\" not found"))
        );
        assert!(signer.signed_key_ids().is_empty());
    }

    #[test]
    fn should_parse_values_and_extract_created_at() {
        assert!(matches!(
            values_from_json("[1, 2]").unwrap_err(),
            PlatformWalletError::InvalidIdentityData(ref m) if m.contains("JSON object")
        ));

        let mut props = serde_json::json!({ "encryptedPayload": "33" });
        let (values, created_at) = values_from_json(&props.to_string()).unwrap();
        assert_eq!(created_at, None);
        assert_eq!(
            values.get("encryptedPayload"),
            Some(&Value::Text("33".to_string()))
        );

        props["$createdAt"] = serde_json::json!(1_700_000_000_000u64);
        let (values, created_at) = values_from_json(&props.to_string()).unwrap();
        assert_eq!(created_at, Some(1_700_000_000_000));
        assert!(!values.contains_key("$createdAt"));

        props["$createdAt"] = serde_json::json!("yesterday");
        assert!(matches!(
            values_from_json(&props.to_string()).unwrap_err(),
            PlatformWalletError::InvalidIdentityData(ref m)
                if m.contains("must be a number of milliseconds")
        ));
    }

    #[tokio::test]
    async fn should_sign_a_document_write_for_an_identity_holding_only_hash160_keys() {
        let pv = PlatformVersion::latest();
        let mut signer = SimpleSigner::default();
        let keys: Vec<IdentityPublicKey> = [
            (0, SecurityLevel::MASTER),
            (1, SecurityLevel::CRITICAL),
            (2, SecurityLevel::HIGH),
        ]
        .into_iter()
        .map(|(id, security_level)| {
            let pk = [id as u8 + 1; 32];
            let pub_bytes = EcdsaSecretKey::from_bytes(&pk)
                .unwrap()
                .public_key()
                .to_compressed();
            let k = IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ECDSA_HASH160,
                read_only: false,
                data: BinaryData::new(ripemd160_sha256(&pub_bytes).to_vec()),
                disabled_at: None,
            });
            signer.add_identity_public_key(k.clone(), pk);
            k
        })
        .collect();
        let id = identity(keys);
        let dashpay = load_system_data_contract(SystemDataContract::Dashpay, pv).unwrap();
        let profile = dashpay.document_type_for_name("profile").unwrap();
        let chosen = document_signing_key(
            &id,
            &signer,
            profile.security_level_requirement(),
            SigningScope::DocumentCreate {
                document_type: profile,
            },
            &StoppedKeyTypes::none(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(chosen.id(), 2);

        let document = Document::V0(DocumentV0 {
            id: Identifier::from([7; 32]),
            owner_id: id.id(),
            properties: BTreeMap::from([(
                "displayName".to_string(),
                Value::Text("Alice".to_string()),
            )]),
            ..Default::default()
        });
        let transition = BatchTransition::new_document_creation_transition_from_document(
            document, profile, [9; 32], chosen, 1, 0, None, &signer, pv, None,
        )
        .await
        .unwrap();
        transition
            .verify_identity_signed_signature(chosen, &NativeBlsModule, pv)
            .unwrap();
    }

    #[test]
    fn should_enforce_document_signing_bounds_limits_levels_and_key_types() {
        let scope = SigningScope::DocumentType {
            contract_id: Identifier::from(CONTRACT),
            document_type_name: "note",
        };
        let pick = |id: &Identity, req| {
            document_signing_key(
                id,
                &KeyFilter(|_| true),
                req,
                scope,
                &StoppedKeyTypes::none(),
            )
            .unwrap()
            .map(|k| k.id())
        };

        assert_eq!(
            pick(
                &identity(vec![
                    bound_elsewhere(1, SecurityLevel::CRITICAL),
                    key(2, SecurityLevel::HIGH)
                ]),
                SecurityLevel::HIGH
            ),
            Some(2)
        );
        assert_eq!(
            pick(
                &identity(vec![
                    key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
                    key(2, SecurityLevel::HIGH)
                ]),
                SecurityLevel::HIGH
            ),
            Some(2)
        );
        let levels = identity(vec![
            key(0, SecurityLevel::MASTER),
            key(1, SecurityLevel::MEDIUM),
            key(2, SecurityLevel::HIGH),
        ]);
        assert_eq!(pick(&levels, SecurityLevel::HIGH), Some(2));
        assert_eq!(pick(&levels, SecurityLevel::CRITICAL), None);
        assert_eq!(pick(&levels, SecurityLevel::MEDIUM), Some(1));

        let check = |k: &IdentityPublicKey| {
            check_document_signing_key(k, &KeyFilter(|_| true), SecurityLevel::HIGH, scope)
        };
        assert!(check(&key(1, SecurityLevel::HIGH)).is_ok());
        assert!(check(&key(1, SecurityLevel::MEDIUM)).is_err());
        assert!(check(&bound_elsewhere(1, SecurityLevel::HIGH)).is_err());
        assert!(check(&key(1, SecurityLevel::HIGH).with_limits(None, Some(1))).is_err());
        for kt in [
            KeyType::ECDSA_HASH160,
            KeyType::BLS12_381,
            KeyType::ML_DSA_65,
        ] {
            let mut explicit = key(1, SecurityLevel::HIGH);
            explicit.set_key_type(kt);
            assert!(check(&explicit).is_ok());
        }
        let mut eddsa = key(1, SecurityLevel::HIGH);
        eddsa.set_key_type(KeyType::EDDSA_25519_HASH160);
        assert!(check(&eddsa).is_err());
    }
}
