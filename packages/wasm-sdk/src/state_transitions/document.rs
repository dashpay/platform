//! Document state transition implementations for the WASM SDK.
//!
//! This module provides WASM bindings for document operations like create, replace, delete, etc.

use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::settings::PutSettingsInput;
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::data_contract::document_type::DocumentType;
use dash_sdk::dpp::document::{Document, DocumentV0Getters, DocumentV0Setters, INITIAL_REVISION};
use dash_sdk::dpp::fee::Credits;
use dash_sdk::dpp::identity::IdentityPublicKey;
use dash_sdk::dpp::platform_value::Identifier;
use dash_sdk::dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dash_sdk::dpp::tokens::token_payment_info::TokenPaymentInfo;
use dash_sdk::platform::documents::transitions::{
    DocumentDeleteTransitionBuilder, DocumentEraseTransitionBuilder,
};
use dash_sdk::platform::transition::purchase_document::PurchaseDocument;
use dash_sdk::platform::transition::put_document::PutDocument;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer_document::TransferDocument;
use dash_sdk::platform::transition::update_price_of_document::UpdatePriceOfDocument;
use dash_sdk::platform::DataContract;
use js_sys::Reflect;
use std::sync::Arc;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_dpp2::data_contract::document::DocumentWasm;
use wasm_dpp2::identifier::IdentifierWasm;
use wasm_dpp2::identity::IdentityPublicKeyWasm;
use wasm_dpp2::state_transitions::batch::action_fee_agreement::DocumentActionFeeAgreementWasm;
use wasm_dpp2::state_transitions::batch::prefunded_voting_balance::PrefundedVotingBalanceWasm;
use wasm_dpp2::state_transitions::batch::token_payment_info::{
    TokenPaymentInfoOptionsJs, TokenPaymentInfoWasm,
};
use wasm_dpp2::utils::{
    get_class_type, try_from_options_mut, try_from_options_optional,
    try_from_options_optional_with, try_from_options_with, try_to_string, try_to_u64, IntoWasm,
};
use wasm_dpp2::IdentitySignerWasm;

#[wasm_bindgen(typescript_custom_section)]
const TOKEN_PAYMENT_INFO_TS: &str = r#"
/**
 * Token-based payment metadata for document actions that require token cost agreement.
 */
export interface DocumentTokenPaymentInfo {
  /**
   * Optional external token contract ID.
   * If omitted, the token is expected to come from the current document contract.
   */
  paymentTokenContractId?: IdentifierLike;

  /**
   * Token position within the token contract.
   */
  tokenContractPosition: number;

  /**
   * Optional minimum token amount the payer agrees to spend.
   */
  minimumTokenCost?: bigint;

  /**
   * Optional maximum token amount the payer agrees to spend.
   */
  maximumTokenCost?: bigint;

  /**
   * Which party covers gas fees for the document action.
   */
  gasFeesPaidBy?: GasFeesPaidByLike;
}
"#;

fn try_from_options_optional_token_payment_info(
    options: &JsValue,
) -> Result<Option<TokenPaymentInfo>, WasmSdkError> {
    let token_payment_info_value = Reflect::get(options, &JsValue::from_str("tokenPaymentInfo"))
        .map_err(|err| {
            WasmSdkError::invalid_argument(format!(
                "Failed to read tokenPaymentInfo option: {:?}",
                err
            ))
        })?;

    if token_payment_info_value.is_null() || token_payment_info_value.is_undefined() {
        return Ok(None);
    }

    let token_payment_info = TokenPaymentInfoWasm::constructor(
        token_payment_info_value.unchecked_into::<TokenPaymentInfoOptionsJs>(),
    )
    .map_err(|err| WasmSdkError::invalid_argument(err.to_string()))?;

    Ok(Some(token_payment_info.into()))
}

fn creation_options_of(settings: &mut Option<PutSettings>) -> &mut StateTransitionCreationOptions {
    settings
        .get_or_insert_with(Default::default)
        .state_transition_creation_options
        .get_or_insert_with(Default::default)
}

/// The `signerIdentityId` option: the identity that signs an action on a document it does not
/// own, one the document type's permissions grant it (protocol version 16). The transition is
/// signed with that identity's key and identity contract nonce, and the document keeps its
/// owner. Left out, the document's owner signs.
fn apply_signer_identity_option(
    options: &JsValue,
    settings: &mut Option<PutSettings>,
) -> Result<(), WasmSdkError> {
    let Some(signer_identity_id) =
        try_from_options_optional::<IdentifierWasm>(options, "signerIdentityId")?
    else {
        return Ok(());
    };
    creation_options_of(settings).signer_identity_id = Some(signer_identity_id.into());
    Ok(())
}

/// Refuses a replace that names a signer other than the document's owner while the document
/// carries no revision past the initial one: such a document is put as a create, which only its
/// owner signs, so the named signer would be dropped and the owner's nonce reserved for a create
/// signed with the signer's key.
fn refuse_replace_by_another_identity_at_initial_revision(
    document: &Document,
    settings: &Option<PutSettings>,
) -> Result<(), WasmSdkError> {
    let signer_identity_id = settings
        .as_ref()
        .and_then(|settings| settings.state_transition_creation_options.as_ref())
        .and_then(|creation_options| creation_options.signer_identity_id);
    let put_as_a_create = document
        .revision()
        .is_none_or(|revision| revision == INITIAL_REVISION);
    match signer_identity_id {
        Some(signer_identity_id)
            if signer_identity_id != document.owner_id() && put_as_a_create =>
        {
            Err(WasmSdkError::invalid_argument(format!(
                "a replace signed by {signer_identity_id}, which does not own the document, needs \
                 the stored revision + 1; the document carries revision {:?}, which is put as a \
                 create only its owner signs",
                document.revision()
            )))
        }
        _ => Ok(()),
    }
}

fn apply_action_fee_agreement_option(
    options: &JsValue,
    settings: &mut Option<PutSettings>,
) -> Result<(), WasmSdkError> {
    let Some(agreement) =
        try_from_options_optional::<DocumentActionFeeAgreementWasm>(options, "actionFeeAgreement")?
    else {
        return Ok(());
    };
    creation_options_of(settings).action_fee_agreement = Some(agreement.into());
    Ok(())
}

// ============================================================================
// Document Create
// ============================================================================

/// TypeScript interface for document create options
#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_CREATE_OPTIONS_TS: &'static str = r#"
/**
 * Options for creating a new document on Dash Platform.
 */
export interface DocumentCreateOptions {
  /**
   * The document to create.
   * Use `new Document(...)` or `Document.fromJSON(...)` to construct it.
   * Must include dataContractId, documentTypeName, ownerId, and entropy.
   */
  document: Document;

  /**
   * The identity public key to use for signing the transition.
   * Get this from the owner identity's public keys.
   */
  identityKey: IdentityPublicKey;

  /**
   * Signer containing the private key that corresponds to the identity key.
   * Use IdentitySigner to add the private key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional token payment agreement for document types with tokenCost.create.
   */
  tokenPaymentInfo?: DocumentTokenPaymentInfo;

  /**
   * The most, in credits, the document pays into the contest it joins when its
   * document type has a contested index. From protocol version 14 it is charged
   * the fund to join the contest, which doubles once the contest holds 250
   * contenders and again for every 50 more, and is refused, paid, when that is
   * more than this. The identity must hold what it states. Leave it out to state
   * the fund to join read just before the document is submitted. A document that
   * joins no contest ignores it.
   */
  contestFund?: bigint;

  /**
   * The action fee the signer agrees to pay, as the contract shown to the user
   * declares it. Required when the document type's `actionFees` charge for this
   * action (protocol version 14+). `DocumentActionFeeAgreement.forDocumentTypeAction`
   * builds it from that contract.
   */
  actionFeeAgreement?: DocumentActionFeeAgreement;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentCreateOptions")]
    pub type DocumentCreateOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Create a new document on Dash Platform.
    ///
    /// This method handles the complete document creation flow:
    /// 1. Fetches the data contract from Platform
    /// 2. Validates the document data against the document type schema
    /// 3. Creates and signs the document create transition
    /// 4. Broadcasts and waits for confirmation
    ///
    /// @param options - Creation options including document, identity key, and signer
    /// The id of a new document commits to the identity contract nonce of its
    /// create transition (protocol version 14), so it only exists once the
    /// document is put: the `id` of the document passed in is a placeholder
    /// until then, and is updated to the final id when this resolves.
    ///
    /// @returns Promise resolving to the confirmed Document as Platform
    ///          committed it — its final `id` and the consensus-populated system fields
    ///          (`$createdAt` and friends) included. For an indexOnly document type
    ///          the proof shows the document's entry at the proof's block, not that
    ///          this create wrote it: no stronger proof exists for such a document.
    ///          Keep THIS instance
    ///          when you later intend to delete an indexOnly document
    ///          whose type requires `$createdAt`: the delete carries the
    ///          document's values, and the pre-broadcast wrapper never
    ///          learns the block timestamp Platform assigned.
    #[wasm_bindgen(js_name = "documentCreate")]
    pub async fn document_create(
        &self,
        options: DocumentCreateOptionsJs,
    ) -> Result<DocumentWasm, WasmSdkError> {
        // Extract document from options
        let document_wasm = DocumentWasm::try_from_options(&options, "document")?;
        let document: Document = document_wasm.clone().into();

        // Get metadata from document
        let contract_id: Identifier = document_wasm.data_contract_id().into();
        let document_type_name = document_wasm.document_type_name();

        // Get entropy from document
        let entropy = document_wasm.entropy().ok_or_else(|| {
            WasmSdkError::invalid_argument("Document must have entropy set for creation")
        })?;

        if entropy.len() != 32 {
            return Err(WasmSdkError::invalid_argument(
                "Document entropy must be exactly 32 bytes",
            ));
        }

        let mut entropy_array = [0u8; 32];
        entropy_array.copy_from_slice(&entropy);

        // Extract identity key from options
        let identity_key_wasm = IdentityPublicKeyWasm::try_from_options(&options, "identityKey")?;
        let identity_key: IdentityPublicKey = identity_key_wasm.into();

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract settings from options
        let mut settings: Option<PutSettings> =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);
        let token_payment_info = try_from_options_optional_token_payment_info(&options)?;

        // The most the document pays into the contest it joins
        if let Some(contest_fund) = try_from_options_optional_with(&options, "contestFund", |v| {
            try_to_u64(v, "contestFund")
        })? {
            creation_options_of(&mut settings).contest_fund = Some(contest_fund);
        }
        apply_action_fee_agreement_option(&options, &mut settings)?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        // Get document type (owned)
        let document_type = get_document_type(&data_contract, &document_type_name)?;

        // Use PutDocument trait for creation, keeping the confirmed
        // document Platform returns — it carries the consensus-assigned
        // system fields the caller's pre-broadcast wrapper lacks.
        let confirmed_document = document
            .put_to_platform_and_wait_for_response(
                self.inner_sdk(),
                document_type,
                Some(entropy_array),
                identity_key,
                token_payment_info,
                &signer,
                settings,
            )
            .await?;

        // From protocol version 14 the id of a new document commits to the
        // identity contract nonce of its create transition, which is only
        // assigned while the document is being put: the id the caller's
        // document was built with is a placeholder. Hand the final id back to
        // that document too, so code that keeps using it (to replace,
        // transfer or delete what it just created) addresses the document
        // Platform stored. Best effort: the returned document is the
        // authoritative one, and a caller that freed its document meanwhile
        // is skipped. (A document still borrowed elsewhere would throw here
        // rather than no-op; nothing re-enters wasm during the await.)
        if let Ok(mut caller_document) =
            try_from_options_mut::<DocumentWasm>(&options, "document", "Document")
        {
            caller_document.inner_mut().set_id(confirmed_document.id());
        }

        Ok(DocumentWasm::new(
            confirmed_document,
            contract_id,
            document_type_name,
            Some(entropy_array),
        ))
    }
}

// ============================================================================
// Contest Fund To Join
// ============================================================================

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "Document")]
    pub type DocumentJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// The prefunded voting balance a create of `document` states to join the
    /// contest it enters: the contested index the document falls under and the
    /// fund to join that contest now, or `undefined` when the document joins no
    /// contest (its type has no contested index, or its values do not match one).
    ///
    /// `documentCreate` states this itself. A create transition built by hand
    /// passes it as `prefundedVotingBalance` to `new DocumentCreateTransition`:
    /// from protocol version 14 a contested create that states less than the
    /// fund to join is refused and still pays its fees. The fund doubles once the
    /// contest holds 250 contenders and again for every 50 more, so this reads
    /// the contenders with proved queries, one per 100 of them. From protocol
    /// version 14 a create may state more than this, as headroom against
    /// contenders joining before it lands: Platform charges it only the fund to
    /// join, but the identity must hold what it states. Before 14 it must state
    /// exactly this.
    ///
    /// @param document - The document to create; its contract is fetched (or
    ///                   read from the cache) to find the contested index
    /// @returns The index name and credits to state, or undefined
    #[wasm_bindgen(js_name = "getContestFundToJoin")]
    pub async fn get_contest_fund_to_join(
        &self,
        document: DocumentJs,
    ) -> Result<Option<PrefundedVotingBalanceWasm>, WasmSdkError> {
        // Cloned out of the caller's `Document` before the first await, so the
        // object is not borrowed while the contest is read
        let document = DocumentWasm::try_from(&JsValue::from(document))?;
        let contract_id: Identifier = document.data_contract_id().into();
        let data_contract = self.get_or_fetch_contract(contract_id).await?;
        let document_type_name = document.document_type_name();
        let document_type = data_contract
            .document_type_for_name(&document_type_name)
            .map_err(|e| {
                WasmSdkError::not_found(format!(
                    "Document type '{}' not found: {}",
                    document_type_name, e
                ))
            })?;
        let document: Document = document.into();

        let prefunded_voting_balance = self
            .inner_sdk()
            .prefunded_voting_balance_to_join(document_type, &document)
            .await?;
        Ok(prefunded_voting_balance.map(PrefundedVotingBalanceWasm::from))
    }
}

// ============================================================================
// Document Replace
// ============================================================================

/// TypeScript interface for document replace options
#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_REPLACE_OPTIONS_TS: &'static str = r#"
/**
 * Options for replacing an existing document on Dash Platform.
 */
export interface DocumentReplaceOptions {
  /**
   * The document with updated data.
   * Must have the same ID as the existing document.
   *
   * Its `revision` must be the revision this replace writes: the stored
   * revision + 1. The SDK sends the revision as given and does not increase
   * it, so increase it yourself: a document fetched from Platform carries the
   * stored revision. Passing the stored revision is refused with
   * "Document ... has invalid revision Some(n). The desired revision is n".
   * Signed by the document's owner, a document still at revision 1 is sent as
   * a create instead: the create derives a new document ID, so it can succeed
   * and leave the original unchanged. Signed by another identity
   * (`signerIdentityId`), it is refused instead.
   *
   * @example
   * const document = await sdk.getDocument(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * document.properties = { ...document.properties, name: 'New name' };
   * await sdk.documentReplace({ document, identityKey, signer });
   */
  document: Document;

  /**
   * The identity signing this action when it is not the document's owner: one
   * the document type's `permissions` grant the action (protocol version 16).
   * `identityKey` and `signer` are then that identity's, its identity contract
   * nonce is consumed, and the document keeps its owner. Defaults to the
   * document's owner. When it names an identity other than the document's
   * owner, the document must carry the stored revision + 1: one still at
   * revision 1, or without a revision, is refused with an `InvalidArgument`
   * error before anything is fetched or signed.
   */
  signerIdentityId?: IdentifierLike;

  /**
   * The identity public key to use for signing the transition.
   * Get this from the owner identity's public keys.
   */
  identityKey: IdentityPublicKey;

  /**
   * Signer containing the private key that corresponds to the identity key.
   * Use IdentitySigner to add the private key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional token payment agreement for document types with tokenCost.replace.
   */
  tokenPaymentInfo?: DocumentTokenPaymentInfo;

  /**
   * The action fee the signer agrees to pay, as the contract shown to the user
   * declares it. Required when the document type's `actionFees` charge for this
   * action (protocol version 14+). `DocumentActionFeeAgreement.forDocumentTypeAction`
   * builds it from that contract.
   */
  actionFeeAgreement?: DocumentActionFeeAgreement;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentReplaceOptions")]
    pub type DocumentReplaceOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Replace an existing document on Dash Platform.
    ///
    /// This method handles the complete document replacement flow:
    /// 1. Fetches the data contract from Platform
    /// 2. Validates the new document data against the document type schema
    /// 3. Creates and signs the document replace transition
    /// 4. Broadcasts and waits for confirmation
    ///
    /// The document's revision is sent as given: pass the stored revision + 1,
    /// the revision this replace writes. A fetched document carries the stored one.
    ///
    /// @param options - Replace options including document, identity key, and signer
    /// @returns Promise that resolves when the document is replaced
    #[wasm_bindgen(js_name = "documentReplace")]
    pub async fn document_replace(
        &self,
        options: DocumentReplaceOptionsJs,
    ) -> Result<(), WasmSdkError> {
        // Extract document from options
        let document_wasm = DocumentWasm::try_from_options(&options, "document")?;
        let document: Document = document_wasm.clone().into();

        // Get metadata from document
        let contract_id: Identifier = document_wasm.data_contract_id().into();
        let document_type_name = document_wasm.document_type_name();

        // Extract identity key from options
        let identity_key_wasm = IdentityPublicKeyWasm::try_from_options(&options, "identityKey")?;
        let identity_key: IdentityPublicKey = identity_key_wasm.into();

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract settings from options
        let mut settings: Option<PutSettings> =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);
        apply_action_fee_agreement_option(&options, &mut settings)?;
        apply_signer_identity_option(&options, &mut settings)?;
        refuse_replace_by_another_identity_at_initial_revision(&document, &settings)?;
        let token_payment_info = try_from_options_optional_token_payment_info(&options)?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        // Get document type (owned)
        let document_type = get_document_type(&data_contract, &document_type_name)?;

        // Use PutDocument trait for replacement (revision > INITIAL_REVISION triggers replace)
        document
            .put_to_platform_and_wait_for_response(
                self.inner_sdk(),
                document_type,
                None, // entropy not needed for replace
                identity_key,
                token_payment_info,
                &signer,
                settings,
            )
            .await?;

        Ok(())
    }
}

// ============================================================================
// Document Delete
// ============================================================================

/// TypeScript interface for document delete options
#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_DELETE_OPTIONS_TS: &'static str = r#"
/**
 * Options for deleting a document from Dash Platform.
 */
export interface DocumentDeleteOptions {
  /**
   * The document to delete - either a Document instance or an object with identifiers.
   *
   * @example
   * // Using a Document instance
   * { document: myDocument, ... }
   *
   * // Using individual fields
   * { document: { id: "...", ownerId: "...", dataContractId: "...", documentTypeName: "note" }, ... }
   *
   * Unlike replace, transfer, purchase and setPrice, a delete carries no
   * revision: pass the document as fetched, without increasing it.
   */
  document: Document | {
    id: IdentifierLike;
    ownerId: IdentifierLike;
    dataContractId: IdentifierLike;
    documentTypeName: string;
  };

  /**
   * The identity signing this action when it is not the document's owner: one
   * the document type's `permissions` grant the action (protocol version 16).
   * `identityKey` and `signer` are then that identity's, its identity contract
   * nonce is consumed, and the document keeps its owner. Defaults to the
   * document's owner.
   */
  signerIdentityId?: IdentifierLike;

  /**
   * The identity public key to use for signing the transition.
   * Get this from the owner identity's public keys.
   */
  identityKey: IdentityPublicKey;

  /**
   * Signer containing the private key that corresponds to the identity key.
   * Use IdentitySigner to add the private key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional token payment agreement for document types with tokenCost.delete.
   */
  tokenPaymentInfo?: DocumentTokenPaymentInfo;

  /**
   * The action fee the signer agrees to pay, as the contract shown to the user
   * declares it. Required when the document type's `actionFees` charge for this
   * action (protocol version 14+). `DocumentActionFeeAgreement.forDocumentTypeAction`
   * builds it from that contract.
   */
  actionFeeAgreement?: DocumentActionFeeAgreement;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentDeleteOptions")]
    pub type DocumentDeleteOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Delete a document from Dash Platform.
    ///
    /// This method handles the complete document deletion flow:
    /// 1. Fetches the data contract from Platform
    /// 2. Creates and signs the document delete transition
    /// 3. Broadcasts and waits for confirmation
    ///
    /// @param options - Delete options including document (or document identifiers), identity key, and signer
    /// @returns Promise that resolves when the document is deleted. For an indexOnly
    ///          document type the proof shows the document's entry gone at the proof's
    ///          block, not that this delete removed it: no stronger proof exists for
    ///          such a document.
    #[wasm_bindgen(js_name = "documentDelete")]
    pub async fn document_delete(
        &self,
        options: DocumentDeleteOptionsJs,
    ) -> Result<(), WasmSdkError> {
        // Extract document field - can be either a Document instance or plain object
        let document_js = js_sys::Reflect::get(&options, &JsValue::from_str("document"))
            .map_err(|_| WasmSdkError::invalid_argument("document is required"))?;

        if document_js.is_undefined() || document_js.is_null() {
            return Err(WasmSdkError::invalid_argument("document is required"));
        }

        // Check if it's a Document instance or a plain object with fields.
        // The full document is kept when provided — indexOnly document
        // types can ONLY be deleted from their values, so the id-only
        // plain-object form does not work for them.
        let (document_id, owner_id, contract_id, document_type_name, full_document): (
            Identifier,
            Identifier,
            Identifier,
            String,
            Option<Document>,
        ) = if get_class_type(&document_js).ok().as_deref() == Some("Document") {
            // It's a Document instance - extract fields from it
            let doc: DocumentWasm = document_js
                .to_wasm::<DocumentWasm>("Document")
                .map(|boxed| (*boxed).clone())?;
            let doc_inner: Document = doc.clone().into();
            (
                doc.id().into(),
                doc_inner.owner_id(),
                doc.data_contract_id().into(),
                doc.document_type_name(),
                Some(doc_inner),
            )
        } else {
            // It's a plain object - extract individual fields
            (
                IdentifierWasm::try_from_options(&document_js, "id")?.into(),
                IdentifierWasm::try_from_options(&document_js, "ownerId")?.into(),
                IdentifierWasm::try_from_options(&document_js, "dataContractId")?.into(),
                try_from_options_with(&document_js, "documentTypeName", |v| {
                    try_to_string(v, "documentTypeName")
                })?,
                None,
            )
        };

        // Extract identity key from options
        let identity_key_wasm = IdentityPublicKeyWasm::try_from_options(&options, "identityKey")?;
        let identity_key: IdentityPublicKey = identity_key_wasm.into();

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract settings from options
        let mut settings: Option<PutSettings> =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);
        apply_action_fee_agreement_option(&options, &mut settings)?;
        apply_signer_identity_option(&options, &mut settings)?;
        let token_payment_info = try_from_options_optional_token_payment_info(&options)?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        let builder = delete_transition_builder(
            data_contract,
            document_type_name,
            DeleteTarget {
                document_id,
                owner_id,
                full_document,
            },
            token_payment_info,
            settings,
        );

        self.inner_sdk()
            .document_delete(builder, &identity_key, &signer)
            .await?;

        Ok(())
    }
}

struct DeleteTarget {
    document_id: Identifier,
    owner_id: Identifier,
    full_document: Option<Document>,
}

/// A provided document goes through `from_document` so its values ride along (required
/// for indexOnly document types).
fn delete_transition_builder(
    data_contract: DataContract,
    document_type_name: String,
    target: DeleteTarget,
    token_payment_info: Option<TokenPaymentInfo>,
    mut settings: Option<PutSettings>,
) -> DocumentDeleteTransitionBuilder {
    let builder = match &target.full_document {
        Some(full_document) => DocumentDeleteTransitionBuilder::from_document(
            Arc::new(data_contract),
            document_type_name,
            full_document,
        ),
        None => DocumentDeleteTransitionBuilder::new(
            Arc::new(data_contract),
            document_type_name,
            target.document_id,
            target.owner_id,
        ),
    };

    let builder = match token_payment_info {
        Some(token_payment_info) => builder.with_token_payment_info(token_payment_info),
        None => builder,
    };

    // The delete builder ignores these fields of its settings, so set them on it directly
    let builder = match settings
        .as_ref()
        .and_then(|settings| settings.user_fee_increase)
    {
        Some(user_fee_increase) => builder.with_user_fee_increase(user_fee_increase),
        None => builder,
    };
    let builder = match settings
        .as_mut()
        .and_then(|settings| settings.state_transition_creation_options.take())
    {
        Some(creation_options) => builder.with_state_transition_creation_options(creation_options),
        None => builder,
    };

    match settings {
        Some(settings) => builder.with_settings(settings),
        None => builder,
    }
}

// ============================================================================
// Document Erase
// ============================================================================

/// TypeScript interface for document erase options
#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_ERASE_OPTIONS_TS: &'static str = r#"
/**
 * Options for erasing the retained revisions of an already deleted document.
 */
export interface DocumentEraseOptions {
  /**
   * The document to erase, or the identifiers that name it. The document is
   * already invisible to ordinary reads, so its identifiers are all that is
   * needed.
   */
  document: Document | {
    id: IdentifierLike;
    ownerId: IdentifierLike;
    dataContractId: IdentifierLike;
    documentTypeName: string;
  };

  /**
   * The identity submitting and paying for this erase. It is the identity the
   * key and signer below belong to, and its contract nonce is consumed.
   * Defaults to the document's owner. The first erase must come from the
   * owner on a type without `permissions`, and on a type with them (protocol
   * version 16) from an identity a rule grants `erase`, the owner included,
   * which names itself here; the erases after it may come from any identity,
   * which names itself here too.
   */
  identityId?: IdentifierLike;

  /**
   * The identity public key to use for signing the transition: a key of
   * `identityId`, the document's owner by default.
   */
  identityKey: IdentityPublicKey;

  /**
   * Signer containing the private key that corresponds to the identity key.
   * Use IdentitySigner to add the private key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentEraseOptions")]
    pub type DocumentEraseOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Erase a chunk of the retained revisions of an already deleted document.
    ///
    /// A document with more retained revisions than one transition may remove
    /// needs several calls. The first commits the document to erasure: on a
    /// type without `permissions` it must come from the document's owner, and on
    /// a type with them (protocol version 16) from an identity a rule grants
    /// `erase`, the owner included. Any identity may make the ones after it
    /// without a grant, unless contract moderation bars it. Read the document's
    /// history to see how much is left.
    ///
    /// @param options - Erase options including the document identifiers, identity key, and signer
    /// @returns Promise that resolves after an affected-state proof authenticates
    /// that the document is absent by id. This does not prove that this erase
    /// executed or was accepted; query document history to observe the lifecycle
    /// and remaining revisions.
    #[wasm_bindgen(js_name = "documentErase")]
    pub async fn document_erase(
        &self,
        options: DocumentEraseOptionsJs,
    ) -> Result<(), WasmSdkError> {
        let document_js = js_sys::Reflect::get(&options, &JsValue::from_str("document"))
            .map_err(|_| WasmSdkError::invalid_argument("document is required"))?;

        if document_js.is_undefined() || document_js.is_null() {
            return Err(WasmSdkError::invalid_argument("document is required"));
        }

        // The transition carries only the base, so the values of a Document
        // instance are not needed and a plain object of identifiers works for
        // every document type.
        let (document_id, owner_id, contract_id, document_type_name): (
            Identifier,
            Identifier,
            Identifier,
            String,
        ) = if get_class_type(&document_js).ok().as_deref() == Some("Document") {
            let doc: DocumentWasm = document_js
                .to_wasm::<DocumentWasm>("Document")
                .map(|boxed| (*boxed).clone())?;
            let doc_inner: Document = doc.clone().into();
            (
                doc.id().into(),
                doc_inner.owner_id(),
                doc.data_contract_id().into(),
                doc.document_type_name(),
            )
        } else {
            (
                IdentifierWasm::try_from_options(&document_js, "id")?.into(),
                IdentifierWasm::try_from_options(&document_js, "ownerId")?.into(),
                IdentifierWasm::try_from_options(&document_js, "dataContractId")?.into(),
                try_from_options_with(&document_js, "documentTypeName", |v| {
                    try_to_string(v, "documentTypeName")
                })?,
            )
        };

        // The builder's owner is the identity that submits and pays. Only the
        // first erase needs authority: the document's owner on a type without
        // permissions, an identity a rule grants `erase` (the owner included) on
        // one with them. A continuation may come from any identity a ban does not
        // bar. Whoever submits names its own identity here, and the document owner
        // stays as metadata.
        let submitter_id: Identifier =
            match try_from_options_optional::<IdentifierWasm>(&options, "identityId")? {
                Some(identity_id) => identity_id.into(),
                None => owner_id,
            };

        let identity_key_wasm = IdentityPublicKeyWasm::try_from_options(&options, "identityKey")?;
        let identity_key: IdentityPublicKey = identity_key_wasm.into();
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;
        let data_contract = self.get_or_fetch_contract(contract_id).await?;
        let settings =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);

        let builder = DocumentEraseTransitionBuilder::new(
            Arc::new(data_contract),
            document_type_name,
            document_id,
            submitter_id,
        );
        let builder = if let Some(s) = settings {
            builder.with_settings(s)
        } else {
            builder
        };

        self.inner_sdk()
            .document_erase(builder, &identity_key, &signer)
            .await?;

        Ok(())
    }
}

// ============================================================================
// Document Transfer
// ============================================================================

/// TypeScript interface for document transfer options
#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_TRANSFER_OPTIONS_TS: &'static str = r#"
/**
 * Options for transferring a document to another identity.
 */
export interface DocumentTransferOptions {
  /**
   * The document to transfer.
   * Must include id, ownerId, dataContractId, documentTypeName, and revision.
   *
   * Its `revision` must be the revision this transfer writes: the stored
   * revision + 1. The SDK sends the revision as given and does not increase
   * it, so increase it yourself: a document fetched from Platform carries the
   * stored revision. Passing the stored revision is refused with
   * "Document ... has invalid revision Some(n). The desired revision is n".
   *
   * @example
   * const document = await sdk.getDocument(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * await sdk.documentTransfer({ document, recipientId, identityKey, signer });
   */
  document: Document;

  /**
   * The new owner's identity ID.
   */
  recipientId: Identifier;

  /**
   * The identity signing this action when it is not the document's owner: one
   * the document type's `permissions` grant the action (protocol version 16).
   * `identityKey` and `signer` are then that identity's and its identity
   * contract nonce is consumed. The recipient becomes the owner, whoever
   * signs. Defaults to the document's owner.
   */
  signerIdentityId?: IdentifierLike;

  /**
   * The identity public key to use for signing the transition.
   * Get this from the owner identity's public keys.
   */
  identityKey: IdentityPublicKey;

  /**
   * Signer containing the private key that corresponds to the identity key.
   * Use IdentitySigner to add the private key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional token payment agreement for document types with tokenCost.transfer.
   */
  tokenPaymentInfo?: DocumentTokenPaymentInfo;

  /**
   * The action fee the signer agrees to pay, as the contract shown to the user
   * declares it. Required when the document type's `actionFees` charge for this
   * action (protocol version 14+). `DocumentActionFeeAgreement.forDocumentTypeAction`
   * builds it from that contract.
   */
  actionFeeAgreement?: DocumentActionFeeAgreement;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentTransferOptions")]
    pub type DocumentTransferOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Transfer a document to another identity.
    ///
    /// This method handles the complete document transfer flow:
    /// 1. Fetches the data contract from Platform
    /// 2. Creates and signs the document transfer transition
    /// 3. Broadcasts and waits for confirmation
    ///
    /// The document's revision is sent as given: pass the stored revision + 1,
    /// the revision this transfer writes. A fetched document carries the stored one.
    ///
    /// @param options - Transfer options including document, recipient, and signer
    /// @returns Promise that resolves when the document is transferred
    #[wasm_bindgen(js_name = "documentTransfer")]
    pub async fn document_transfer(
        &self,
        options: DocumentTransferOptionsJs,
    ) -> Result<(), WasmSdkError> {
        // Extract document from options
        let document_wasm = DocumentWasm::try_from_options(&options, "document")?;
        let document: Document = document_wasm.clone().into();

        // Get metadata from document
        let contract_id: Identifier = document_wasm.data_contract_id().into();
        let owner_id: Identifier = document.owner_id();
        let document_type_name = document_wasm.document_type_name();

        // Extract recipient ID from options
        let recipient_id: Identifier =
            IdentifierWasm::try_from_options(&options, "recipientId")?.into();

        // Validate not transferring to self
        if owner_id == recipient_id {
            return Err(WasmSdkError::invalid_argument(
                "Cannot transfer document to yourself",
            ));
        }

        // Extract identity key from options
        let identity_key_wasm = IdentityPublicKeyWasm::try_from_options(&options, "identityKey")?;
        let identity_key: IdentityPublicKey = identity_key_wasm.into();

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract settings from options
        let mut settings: Option<PutSettings> =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);
        apply_action_fee_agreement_option(&options, &mut settings)?;
        apply_signer_identity_option(&options, &mut settings)?;
        let token_payment_info = try_from_options_optional_token_payment_info(&options)?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        // Get document type (owned)
        let document_type = get_document_type(&data_contract, &document_type_name)?;

        // Use TransferDocument trait
        document
            .transfer_document_to_identity_and_wait_for_response(
                recipient_id,
                self.inner_sdk(),
                document_type,
                identity_key,
                token_payment_info,
                &signer,
                settings,
            )
            .await?;

        Ok(())
    }
}

// ============================================================================
// Document Purchase
// ============================================================================

/// TypeScript interface for document purchase options
#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_PURCHASE_OPTIONS_TS: &'static str = r#"
/**
 * Options for purchasing a document that has a price set.
 */
export interface DocumentPurchaseOptions {
  /**
   * The document to purchase.
   * Must include id, ownerId, dataContractId, documentTypeName, and revision.
   *
   * Its `revision` must be the revision this purchase writes: the stored
   * revision + 1. The SDK sends the revision as given and does not increase
   * it, so increase it yourself: a document fetched from Platform carries the
   * stored revision. Passing the stored revision is refused with
   * "Document ... has invalid revision Some(n). The desired revision is n".
   *
   * @example
   * const document = await sdk.getDocument(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * await sdk.documentPurchase({ document, buyerId, price, identityKey, signer });
   */
  document: Document;

  /**
   * The buyer's identity ID.
   */
  buyerId: Identifier;

  /**
   * The purchase price in credits.
   * Must match the document's listed price.
   */
  price: bigint;

  /**
   * The public key to use for signing the transition.
   * Get this from the buyer identity's public keys.
   */
  identityKey: IdentityPublicKey;

  /**
   * Signer containing the private key that corresponds to the identity key.
   * Use IdentitySigner to add the private key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional token payment agreement for document types with tokenCost.purchase.
   */
  tokenPaymentInfo?: DocumentTokenPaymentInfo;

  /**
   * The action fee the signer agrees to pay, as the contract shown to the user
   * declares it. Required when the document type's `actionFees` charge for this
   * action (protocol version 14+). `DocumentActionFeeAgreement.forDocumentTypeAction`
   * builds it from that contract.
   */
  actionFeeAgreement?: DocumentActionFeeAgreement;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentPurchaseOptions")]
    pub type DocumentPurchaseOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Purchase a document that has a price set.
    ///
    /// This method handles the complete document purchase flow:
    /// 1. Fetches the data contract from Platform
    /// 2. Creates and signs the document purchase transition
    /// 3. Broadcasts and waits for confirmation
    ///
    /// The document's revision is sent as given: pass the stored revision + 1,
    /// the revision this purchase writes. A fetched document carries the stored one.
    ///
    /// On a document type with `permissions` the wait checks a verified document state: the
    /// buyer owns the document at or after the purchase's revision. At that revision it is
    /// unlisted; a later revision may be listed again. The owner's transfer to the buyer leaves
    /// the same state, so resolving there is not a receipt that this purchase executed or paid
    /// the price. On any other type it proves the buyer owns the document, which a transfer
    /// to the buyer leaves too.
    ///
    /// @param options - Purchase options including document, buyer ID, price, and signer
    /// @returns Promise that resolves once Platform proves a state the purchase can leave
    #[wasm_bindgen(js_name = "documentPurchase")]
    pub async fn document_purchase(
        &self,
        options: DocumentPurchaseOptionsJs,
    ) -> Result<(), WasmSdkError> {
        // Extract document from options
        let document_wasm = DocumentWasm::try_from_options(&options, "document")?;
        let document: Document = document_wasm.clone().into();

        // Get metadata from document
        let contract_id: Identifier = document_wasm.data_contract_id().into();
        let document_type_name = document_wasm.document_type_name();

        // Extract buyer ID from options
        let buyer_id: Identifier = IdentifierWasm::try_from_options(&options, "buyerId")?.into();

        // Extract price from options
        let price: Credits = try_from_options_with(&options, "price", |v| try_to_u64(v, "price"))?;

        // Extract identity key from options
        let identity_key_wasm = IdentityPublicKeyWasm::try_from_options(&options, "identityKey")?;
        let identity_key: IdentityPublicKey = identity_key_wasm.into();

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract settings from options
        let mut settings: Option<PutSettings> =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);
        apply_action_fee_agreement_option(&options, &mut settings)?;
        let token_payment_info = try_from_options_optional_token_payment_info(&options)?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        // Get document type (owned)
        let document_type = get_document_type(&data_contract, &document_type_name)?;

        // Use PurchaseDocument trait
        document
            .purchase_document_and_wait_for_response(
                price,
                self.inner_sdk(),
                document_type,
                buyer_id,
                identity_key,
                token_payment_info,
                &signer,
                settings,
            )
            .await?;

        Ok(())
    }
}

// ============================================================================
// Document Set Price
// ============================================================================

/// TypeScript interface for document set price options
#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_SET_PRICE_OPTIONS_TS: &'static str = r#"
/**
 * Options for setting a price on a document to enable purchases.
 */
export interface DocumentSetPriceOptions {
  /**
   * The document to set a price on.
   * Must include id, ownerId, dataContractId, documentTypeName, and revision.
   *
   * Its `revision` must be the revision this price update writes: the stored
   * revision + 1. The SDK sends the revision as given and does not increase
   * it, so increase it yourself: a document fetched from Platform carries the
   * stored revision. Passing the stored revision is refused with
   * "Document ... has invalid revision Some(n). The desired revision is n".
   *
   * @example
   * const document = await sdk.getDocument(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * await sdk.documentSetPrice({ document, price: 5000000n, identityKey, signer });
   */
  document: Document;

  /**
   * The price in credits.
   * A price of 0 does not take the document off sale: it stays listed, and
   * anyone may buy it for 0 credits.
   */
  price: bigint;

  /**
   * The identity signing this action when it is not the document's owner: one
   * the document type's `permissions` grant the action (protocol version 16).
   * `identityKey` and `signer` are then that identity's, its identity contract
   * nonce is consumed, and the document keeps its owner. Defaults to the
   * document's owner.
   */
  signerIdentityId?: IdentifierLike;

  /**
   * The identity public key to use for signing the transition.
   * Get this from the owner identity's public keys.
   */
  identityKey: IdentityPublicKey;

  /**
   * Signer containing the private key that corresponds to the identity key.
   * Use IdentitySigner to add the private key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional token payment agreement for document types with tokenCost.update_price.
   */
  tokenPaymentInfo?: DocumentTokenPaymentInfo;

  /**
   * The action fee the signer agrees to pay, as the contract shown to the user
   * declares it. Required when the document type's `actionFees` charge for this
   * action (protocol version 14+). `DocumentActionFeeAgreement.forDocumentTypeAction`
   * builds it from that contract.
   */
  actionFeeAgreement?: DocumentActionFeeAgreement;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentSetPriceOptions")]
    pub type DocumentSetPriceOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Set a price on a document to enable purchases.
    ///
    /// This method handles the complete price setting flow:
    /// 1. Fetches the data contract from Platform
    /// 2. Creates and signs the price update transition
    /// 3. Broadcasts and waits for confirmation
    ///
    /// The document's revision is sent as given: pass the stored revision + 1,
    /// the revision this price update writes. A fetched document carries the stored one.
    ///
    /// @param options - Set price options including document, price, and signer
    /// @returns Promise that resolves when the price is set
    #[wasm_bindgen(js_name = "documentSetPrice")]
    pub async fn document_set_price(
        &self,
        options: DocumentSetPriceOptionsJs,
    ) -> Result<(), WasmSdkError> {
        // Extract document from options
        let document_wasm = DocumentWasm::try_from_options(&options, "document")?;
        let document: Document = document_wasm.clone().into();

        // Get metadata from document
        let contract_id: Identifier = document_wasm.data_contract_id().into();
        let document_type_name = document_wasm.document_type_name();

        // Extract price from options
        let price: Credits = try_from_options_with(&options, "price", |v| try_to_u64(v, "price"))?;

        // Extract identity key from options
        let identity_key_wasm = IdentityPublicKeyWasm::try_from_options(&options, "identityKey")?;
        let identity_key: IdentityPublicKey = identity_key_wasm.into();

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract settings from options
        let mut settings: Option<PutSettings> =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);
        apply_action_fee_agreement_option(&options, &mut settings)?;
        apply_signer_identity_option(&options, &mut settings)?;
        let token_payment_info = try_from_options_optional_token_payment_info(&options)?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        // Get document type (owned)
        let document_type = get_document_type(&data_contract, &document_type_name)?;

        // Use UpdatePriceOfDocument trait
        document
            .update_price_of_document_and_wait_for_response(
                price,
                self.inner_sdk(),
                document_type,
                identity_key,
                token_payment_info,
                &signer,
                settings,
            )
            .await?;

        Ok(())
    }
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Get an owned DocumentType from a DataContract
fn get_document_type(
    data_contract: &DataContract,
    document_type_name: &str,
) -> Result<DocumentType, WasmSdkError> {
    data_contract
        .document_type_cloned_for_name(document_type_name)
        .map_err(|e| {
            WasmSdkError::not_found(format!(
                "Document type '{}' not found: {}",
                document_type_name, e
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
    use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
    use dash_sdk::dpp::document::DocumentV0;
    use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dash_sdk::dpp::version::PlatformVersion;

    fn agreement() -> DocumentActionFeeAgreement {
        DocumentActionFeeAgreementV0 {
            owner: 80_000_000,
            moderators: 16_000_000,
            fee_multiplier: None,
        }
        .into()
    }

    fn builder_for(settings: Option<PutSettings>) -> DocumentDeleteTransitionBuilder {
        let contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("load the DPNS contract");
        delete_transition_builder(
            contract,
            "domain".to_string(),
            DeleteTarget {
                document_id: Identifier::new([1; 32]),
                owner_id: Identifier::new([2; 32]),
                full_document: None,
            },
            None,
            settings,
        )
    }

    #[test]
    fn should_hand_the_delete_builder_the_action_fee_agreement_it_signs_with() {
        let mut settings = None;
        creation_options_of(&mut settings).action_fee_agreement = Some(agreement());
        creation_options_of(&mut settings)
            .signing_options
            .allow_signing_with_any_purpose = true;

        let builder = builder_for(settings);

        let creation_options = builder
            .state_transition_creation_options
            .expect("the builder carries the creation options");
        assert_eq!(creation_options.action_fee_agreement, Some(agreement()));
        assert!(
            creation_options
                .signing_options
                .allow_signing_with_any_purpose
        );
        let settings = builder.settings.expect("the other settings are kept");
        assert!(settings.state_transition_creation_options.is_none());
    }

    /// A replace by an identity other than the owner must carry the stored revision + 1: at the
    /// initial revision, or none, the document would be put as a create signed as its owner.
    #[test]
    fn should_refuse_a_replace_by_another_identity_at_the_initial_revision() {
        let owner = Identifier::new([2; 32]);
        let grantee = Identifier::new([9; 32]);
        let document_at = |revision: Option<u64>| -> Document {
            let mut document: Document = DocumentV0::default().into();
            document.set_owner_id(owner);
            document.set_revision(revision);
            document
        };
        let signed_by = |signer: Option<Identifier>| {
            let mut settings = None;
            if let Some(signer) = signer {
                creation_options_of(&mut settings).signer_identity_id = Some(signer);
            }
            settings
        };

        for revision in [None, Some(1)] {
            let error = refuse_replace_by_another_identity_at_initial_revision(
                &document_at(revision),
                &signed_by(Some(grantee)),
            )
            .expect_err("a grantee's replace at the initial revision is refused");
            assert!(
                error.to_string().contains("revision"),
                "the error names the revision: {error}"
            );
            for signer in [None, Some(owner)] {
                refuse_replace_by_another_identity_at_initial_revision(
                    &document_at(revision),
                    &signed_by(signer),
                )
                .expect("the owner may still put the document as a create");
            }
        }
        refuse_replace_by_another_identity_at_initial_revision(
            &document_at(Some(2)),
            &signed_by(Some(grantee)),
        )
        .expect("a grantee replaces at the stored revision + 1");
    }

    #[test]
    fn should_hand_the_delete_builder_the_identity_it_signs_as() {
        let signer_identity_id = Identifier::new([9; 32]);
        let mut settings = None;
        creation_options_of(&mut settings).signer_identity_id = Some(signer_identity_id);

        let builder = builder_for(settings);

        assert_eq!(
            builder
                .state_transition_creation_options
                .and_then(|creation_options| creation_options.signer_identity_id),
            Some(signer_identity_id)
        );
    }

    #[test]
    fn should_hand_the_delete_builder_the_user_fee_increase_it_signs_with() {
        let builder = builder_for(Some(PutSettings {
            user_fee_increase: Some(3),
            ..Default::default()
        }));

        assert_eq!(builder.user_fee_increase, Some(3));
    }
}

/// The `actionFeeAgreement` option as JavaScript passes it, which a host test cannot build.
/// Run with:
///   CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
///     cargo test -p wasm-sdk --target wasm32-unknown-unknown --lib state_transitions::document
#[cfg(all(test, target_arch = "wasm32"))]
mod wasm_tests {
    use super::*;
    use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
    use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
    use wasm_bindgen_test::wasm_bindgen_test;

    fn object(entries: &[(&str, JsValue)]) -> JsValue {
        let object = js_sys::Object::new();
        for (key, value) in entries {
            Reflect::set(&object, &JsValue::from_str(key), value).expect("set a property");
        }
        object.into()
    }

    /// Settings already carrying what other options set, which the agreement must not replace
    fn settings_with_other_options() -> Option<PutSettings> {
        let mut settings = Some(PutSettings {
            user_fee_increase: Some(3),
            ..Default::default()
        });
        let creation_options = creation_options_of(&mut settings);
        creation_options.contest_fund = Some(5);
        creation_options
            .signing_options
            .allow_signing_with_any_purpose = true;
        settings
    }

    fn stored_agreement(options: &JsValue) -> (PutSettings, StateTransitionCreationOptions) {
        let mut settings = settings_with_other_options();
        apply_action_fee_agreement_option(options, &mut settings).expect("a valid agreement");

        let settings = settings.expect("settings are kept");
        assert_eq!(settings.user_fee_increase, Some(3));
        let creation_options = settings
            .state_transition_creation_options
            .expect("creation options are kept");
        assert_eq!(creation_options.contest_fund, Some(5));
        assert!(
            creation_options
                .signing_options
                .allow_signing_with_any_purpose
        );
        (settings, creation_options)
    }

    #[wasm_bindgen_test]
    fn an_agreement_instance_is_stored_beside_the_other_creation_options() {
        let agreement = DocumentActionFeeAgreementWasm::constructor(
            object(&[
                ("owner", JsValue::from(80_000_000u64)),
                ("moderators", JsValue::from(16_000_000u64)),
            ])
            .unchecked_into(),
        )
        .expect("an agreement");
        let options = object(&[("actionFeeAgreement", JsValue::from(agreement))]);

        let (_, creation_options) = stored_agreement(&options);

        assert_eq!(
            creation_options.action_fee_agreement,
            Some(DocumentActionFeeAgreement::from(
                DocumentActionFeeAgreementV0 {
                    owner: 80_000_000,
                    moderators: 16_000_000,
                    fee_multiplier: None,
                }
            ))
        );
    }

    #[wasm_bindgen_test]
    fn agreement_options_instead_of_an_instance_are_refused() {
        let options = object(&[(
            "actionFeeAgreement",
            object(&[("owner", JsValue::from(1_000u64))]),
        )]);
        let mut settings = settings_with_other_options();

        let error = apply_action_fee_agreement_option(&options, &mut settings)
            .expect_err("options are not an agreement");
        assert!(
            error
                .to_string()
                .contains("Expected DocumentActionFeeAgreement"),
            "unexpected error: {error}"
        );

        assert_eq!(
            settings
                .and_then(|settings| settings.state_transition_creation_options)
                .and_then(|creation_options| creation_options.action_fee_agreement),
            None
        );
    }

    /// A grantee's action is signed as the grantee, whose nonce Platform checks: the option
    /// must reach the builders beside what the other options set.
    #[wasm_bindgen_test]
    fn a_signer_identity_is_stored_beside_the_other_creation_options() {
        let signer_identity_id = Identifier::new([9; 32]);
        let options = object(&[(
            "signerIdentityId",
            JsValue::from(IdentifierWasm::from(signer_identity_id)),
        )]);
        let mut settings = settings_with_other_options();

        apply_signer_identity_option(&options, &mut settings).expect("a valid identifier");

        let settings = settings.expect("settings are kept");
        assert_eq!(settings.user_fee_increase, Some(3));
        let creation_options = settings
            .state_transition_creation_options
            .expect("creation options are kept");
        assert_eq!(
            creation_options.signer_identity_id,
            Some(signer_identity_id)
        );
        assert_eq!(creation_options.contest_fund, Some(5));
    }

    #[wasm_bindgen_test]
    fn no_signer_identity_leaves_the_owner_signing() {
        let mut settings = None;
        apply_signer_identity_option(&object(&[]), &mut settings).expect("no signer");
        assert!(
            settings.is_none(),
            "no settings are created for an absent signer"
        );
    }

    #[wasm_bindgen_test]
    fn no_agreement_leaves_the_settings_as_they_were() {
        let mut settings = None;
        apply_action_fee_agreement_option(&object(&[]), &mut settings).expect("no agreement");
        assert!(
            settings.is_none(),
            "no settings are created for an absent agreement"
        );

        let mut settings = settings_with_other_options();
        apply_action_fee_agreement_option(
            &object(&[("actionFeeAgreement", JsValue::UNDEFINED)]),
            &mut settings,
        )
        .expect("no agreement");
        let creation_options = settings
            .and_then(|settings| settings.state_transition_creation_options)
            .expect("creation options are kept");
        assert_eq!(
            creation_options,
            settings_with_other_options()
                .and_then(|settings| settings.state_transition_creation_options)
                .expect("creation options")
        );
    }
}
