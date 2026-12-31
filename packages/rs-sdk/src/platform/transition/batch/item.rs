use super::BatchError;
use crate::Error;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::SecurityLevel;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, BatchedTransition,
    DocumentPurchaseTransition, DocumentTransferTransition, DocumentTransition,
    DocumentUpdatePriceTransition, ShareTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::{
    DocumentCreateTransition, DocumentDeleteTransition, DocumentEraseTransition,
    DocumentIndexOnlyDeleteTransition, DocumentReplaceTransition,
};
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

/// The document operations use the same DPP factories as single-document writes.
#[derive(Clone, Copy, Debug)]
pub enum DocumentAction {
    Create { entropy: [u8; 32] },
    Replace,
    Delete,
    Erase,
    Transfer { recipient: Identifier },
    UpdatePrice { price: Credits },
    Purchase { price: Credits },
}

/// One item in wire order. Token and fee share actions retain all their kind-specific fields.
/// The builder supplies the contract nonce. A nonzero nonce asserts the expected
/// reservation and is never silently replaced with another number.
#[derive(Debug)]
pub enum BatchItem<'a> {
    Document {
        action: DocumentAction,
        document: Box<Document>,
        document_type: DocumentTypeRef<'a>,
        payment: Option<TokenPaymentInfo>,
        options: StateTransitionCreationOptions,
    },
    Token(TokenTransition),
    /// A transfer of fee shares of a contract, the setting of a price or a purchase, as the
    /// builders of [`fee_shares`](crate::platform::transition::fee_shares) make it
    /// (`item(0)`). A batch carrying one takes a CRITICAL key, and its result is the final
    /// state of the keys every item names, not evidence that the item executed.
    Share(ShareTransition),
}

pub(super) type Requirements = BTreeMap<(Identifier, String), SecurityLevel>;

impl BatchItem<'_> {
    pub(super) fn prepare(
        self,
        owner: Identifier,
        requirements: &mut Requirements,
        platform_version: &PlatformVersion,
    ) -> Result<BatchedTransition, BatchError> {
        let (action, document, ty, payment, options) = match self {
            Self::Token(token) => return Ok(token.into()),
            Self::Share(share) => return Ok(BatchedTransition::Share(share)),
            Self::Document {
                action,
                document,
                document_type,
                payment,
                options,
            } => (action, *document, document_type, payment, options),
        };
        let signer = match action {
            DocumentAction::Create { .. } => options.create_batch_owner_id(document.owner_id())?,
            DocumentAction::Purchase { .. } => owner,
            DocumentAction::Delete => {
                options.delete_batch_owner_id(ty, document.owner_id(), platform_version)?
            }
            DocumentAction::Erase => {
                options.erase_batch_owner_id(document.owner_id(), platform_version)?
            }
            _ => options.batch_owner_id(ty, document.owner_id(), platform_version)?,
        };
        if signer != owner
            || options
                .batch_feature_version
                .is_some_and(|version| version != 1)
            || options.signing_options != Default::default()
        {
            return Err(Error::InvalidRequest(
                "all items must use the batch signer, V1 format and standard key checks".into(),
            )
            .into());
        }
        options.validate_base_carries_action_fee_agreement(platform_version)?;
        let method = options.method_feature_version;
        let base = options.base_feature_version;
        let doc: DocumentTransition = match action {
            DocumentAction::Create { entropy } => DocumentCreateTransition::from_document(
                document,
                ty,
                entropy,
                payment,
                0,
                platform_version,
                method,
                base,
            )?
            .into(),
            DocumentAction::Replace => DocumentReplaceTransition::from_document(
                document,
                ty,
                payment,
                0,
                platform_version,
                method,
                base,
            )?
            .into(),
            DocumentAction::Delete if ty.index_only() => {
                DocumentIndexOnlyDeleteTransition::from_document(
                    document,
                    ty,
                    payment,
                    0,
                    platform_version,
                    method,
                    base,
                )?
                .into()
            }
            DocumentAction::Delete => DocumentDeleteTransition::from_document(
                document,
                ty,
                payment,
                0,
                platform_version,
                method,
                base,
            )?
            .into(),
            DocumentAction::Erase => {
                if payment.is_some() {
                    return Err(
                        Error::InvalidRequest("erase cannot carry a token payment".into()).into(),
                    );
                }
                DocumentEraseTransition::from_document(
                    document,
                    ty,
                    None,
                    0,
                    method,
                    base,
                    platform_version,
                )?
                .into()
            }
            DocumentAction::Transfer { recipient } => DocumentTransferTransition::from_document(
                document,
                ty,
                payment,
                0,
                recipient,
                platform_version,
                method,
                base,
            )?
            .into(),
            DocumentAction::UpdatePrice { price } => DocumentUpdatePriceTransition::from_document(
                document,
                ty,
                price,
                payment,
                0,
                platform_version,
                method,
                base,
            )?
            .into(),
            DocumentAction::Purchase { price } => DocumentPurchaseTransition::from_document(
                document,
                ty,
                price,
                payment,
                0,
                platform_version,
                method,
                base,
            )?
            .into(),
        };
        let doc = options.apply_action_fee_agreement(doc)?;
        let doc = options.apply_contest_fund(doc);
        requirements.insert(
            (doc.data_contract_id(), doc.document_type_name().clone()),
            ty.security_level_requirement(),
        );
        Ok(doc.into())
    }
}

/// A create's provisional id can depend on the nonce used during preparation.
/// Replace it with the id consensus derives from the actual reservation.
pub(super) fn assign_nonce(
    item: &mut BatchedTransition,
    owner: Identifier,
    nonce: u64,
    platform_version: &PlatformVersion,
) -> Result<(), BatchError> {
    item.set_identity_contract_nonce(nonce);
    if let BatchedTransition::Document(doc) = item {
        if let Some(entropy) = doc.entropy() {
            if Document::document_id_depends_on_nonce(platform_version)? {
                let id = Document::generate_document_id(
                    &doc.data_contract_id(),
                    &owner,
                    doc.document_type_name(),
                    &entropy,
                    nonce,
                    platform_version,
                )?;
                doc.base_mut().set_id(id);
            }
        }
    }
    Ok(())
}
