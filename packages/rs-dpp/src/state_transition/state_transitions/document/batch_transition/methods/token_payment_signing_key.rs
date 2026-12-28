use crate::data_contract::document_type::accessors::DocumentTypeV1Getters;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::identity::IdentityPublicKey;
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::state_transition::batch_transition::BatchTransition;
use crate::state_transition::StateTransitionSigningOptions;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

impl BatchTransition {
    /// Checks that `identity_public_key` may sign the token payments of the batch's document
    /// transitions (`TokenPaymentInfo::verify_signing_key`).
    ///
    /// The constructors make this check themselves. Whoever picks a key for a batch that is
    /// already built asks here first: `StateTransition::sign_external` is given no protocol
    /// version, so it leaves this rule to its caller.
    ///
    /// `document_type` gives the type of a contract by its name. A payment info on an action
    /// its type charges nothing for moves no token, so it asks nothing of the key. Where the
    /// type is not known, `None`, the payment is taken as due.
    pub fn verify_token_payment_signing_key<'a>(
        &self,
        identity_public_key: &IdentityPublicKey,
        document_type: impl Fn(Identifier, &str) -> Option<DocumentTypeRef<'a>>,
        options: StateTransitionSigningOptions,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        for transition in self.transitions_iter() {
            let BatchedTransitionRef::Document(document) = transition else {
                continue;
            };
            let Some(payment) = document.base().token_payment_info_ref() else {
                continue;
            };
            let contract_id = document.data_contract_id();
            if document_type(contract_id, document.document_type_name())
                .is_some_and(|document_type| !charges_tokens(document_type, document))
            {
                continue;
            }
            payment.verify_signing_key(
                contract_id,
                identity_public_key,
                options,
                platform_version,
            )?;
        }
        Ok(())
    }
}

/// Whether `document_type` declares a token cost for the action `transition` takes: the one
/// Drive charges when it transforms the action.
fn charges_tokens(document_type: DocumentTypeRef<'_>, transition: &DocumentTransition) -> bool {
    match transition {
        DocumentTransition::Create(_) => document_type.document_creation_token_cost(),
        DocumentTransition::Replace(_) => document_type.document_replacement_token_cost(),
        DocumentTransition::Delete(_) | DocumentTransition::IndexOnlyDelete(_) => {
            document_type.document_deletion_token_cost()
        }
        DocumentTransition::Transfer(_) => document_type.document_transfer_token_cost(),
        DocumentTransition::UpdatePrice(_) => document_type.document_update_price_token_cost(),
        DocumentTransition::Purchase(_) => document_type.document_purchase_token_cost(),
        // The deletion an erase follows was charged when the document was deleted
        DocumentTransition::Erase(_) => None,
    }
    .is_some()
}
