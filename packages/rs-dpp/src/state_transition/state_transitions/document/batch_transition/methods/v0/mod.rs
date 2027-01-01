#[cfg(feature = "state-transition-signing")]
use crate::data_contract::document_type::DocumentTypeRef;
#[cfg(feature = "state-transition-signing")]
use crate::document::Document;
use crate::fee::Credits;
#[cfg(feature = "state-transition-signing")]
use crate::identity::signer::Signer;
#[cfg(feature = "state-transition-signing")]
use crate::identity::IdentityPublicKey;
use crate::identity::SecurityLevel;
use crate::prelude::IdentityNonce;
#[cfg(feature = "state-transition-signing")]
use crate::prelude::UserFeeIncrease;
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::StateTransition;
use crate::{NonConsensusError, ProtocolError};
use platform_value::Identifier;
#[cfg(feature = "state-transition-signing")]
use platform_version::version::PlatformVersion;
use crate::state_transition::batch_transition::batched_transition::{
    BatchedTransition, BatchedTransitionMutRef, BatchedTransitionRef,
};
use crate::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use crate::state_transition::state_transitions::document::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::token_payment_info::TokenPaymentInfo;

pub trait DocumentsBatchTransitionMethodsV0: DocumentsBatchTransitionAccessorsV0 {
    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_document_creation_transition_from_document<S: Signer<IdentityPublicKey>>(
        document: Document,
        document_type: DocumentTypeRef<'_>,
        entropy: [u8; 32],
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError>;

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_document_replacement_transition_from_document<S: Signer<IdentityPublicKey>>(
        document: Document,
        document_type: DocumentTypeRef<'_>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError>;

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_document_deletion_transition_from_document<S: Signer<IdentityPublicKey>>(
        document: Document,
        document_type: DocumentTypeRef<'_>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError>;

    /// Builds a signed erase of one already deleted keep-history document.
    ///
    /// The transition carries no token payment: the deletion cost was charged
    /// when the document was deleted. Whether this erase starts or continues an
    /// erasure, and how many revisions it removes, are read from committed
    /// state rather than signed here.
    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_document_erase_transition_from_document<S: Signer<IdentityPublicKey>>(
        document: Document,
        document_type: DocumentTypeRef<'_>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError>;

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_document_transfer_transition_from_document<S: Signer<IdentityPublicKey>>(
        document: Document,
        document_type: DocumentTypeRef<'_>,
        recipient_owner_id: Identifier,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError>;

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_document_update_price_transition_from_document<S: Signer<IdentityPublicKey>>(
        document: Document,
        document_type: DocumentTypeRef<'_>,
        price: Credits,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError>;

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_document_purchase_transition_from_document<S: Signer<IdentityPublicKey>>(
        document: Document,
        document_type: DocumentTypeRef<'_>,
        new_owner_id: Identifier,
        price: Credits,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError>;

    fn combined_security_level_requirement(
        &self,
        get_data_contract_security_level_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
    ) -> Result<Vec<SecurityLevel>, ProtocolError> {
        // Step 1: Get all document types for the ST
        // Step 2: Get document schema for every type
        // If schema has security level, use that, if not, use the default security level
        // Find the highest level (lowest int value) of all documents - the ST's signature
        // requirement is the highest level across all documents affected by the ST./
        let mut highest_security_level = SecurityLevel::lowest_level();

        if self.transitions_iter().any(|transition| {
            matches!(
                transition,
                BatchedTransitionRef::Token(_) | BatchedTransitionRef::Share(_)
            )
        }) {
            // If we ever have a token or a fee share transition it will be security level
            // critical and so will the whole state transition
            highest_security_level = SecurityLevel::CRITICAL;
        } else if self
            .transitions_iter()
            .any(|transition| matches!(transition, BatchedTransitionRef::Document(_)))
        {
            // We know we don't have token or fee share transitions at this point
            let get_data_contract_security_level_requirement =
                get_data_contract_security_level_requirement.ok_or(
                    ProtocolError::CorruptedCodeExecution(
                        "must supply get_data_contract when signing a documents batch transition"
                            .to_string(),
                    ),
                )?;
            for transition in self.transitions_iter() {
                if let BatchedTransitionRef::Document(document_transition) = transition {
                    let document_type_name = document_transition.base().document_type_name();
                    let data_contract_id = document_transition.base().data_contract_id();
                    let document_security_level = get_data_contract_security_level_requirement(
                        data_contract_id,
                        document_type_name.to_owned(),
                    )?;

                    // In place: `strongest` is the minimum under the derived order, the `<`
                    // this compared by, so the level is unchanged.
                    highest_security_level =
                        SecurityLevel::strongest([highest_security_level, document_security_level]);
                }
            }
        };

        // Edited in place in a shipped generation: `document_signing_levels` returns what the
        // code it replaced did for every requirement (MASTER alone for MASTER, otherwise
        // CRITICAL through the requirement, strongest first), without its `unwrap`. Its tests
        // and the batch tests pin each output, so no protocol version that signs or checks a
        // batch through this method can see another result.
        Ok(highest_security_level.document_signing_levels())
    }

    /// Replaces the batch's transitions. Refused, with the batch left as it is, when its
    /// version cannot hold one of them: version 0 holds documents only.
    fn set_transitions(&mut self, transitions: Vec<BatchedTransition>)
        -> Result<(), ProtocolError>;

    // Client editing only. Validation and execution read the nonce of each item directly.
    /// Only a singleton batch has a scalar contract nonce.
    fn identity_contract_nonce(&self) -> Option<IdentityNonce> {
        if self.transitions_len() != 1 {
            return None;
        }
        Some(self.first_transition()?.identity_contract_nonce())
    }

    /// Set the nonce of a singleton without overwriting independent item nonces.
    /// Rebuild document creates whose IDs depend on the nonce. This setter
    /// changes only the nonce field and cannot recompute the ID.
    fn try_set_identity_contract_nonce(
        &mut self,
        nonce: IdentityNonce,
    ) -> Result<(), ProtocolError> {
        if self.transitions_len() > 1 {
            return Err(NonConsensusError::StateTransitionCreationError(
                "Cannot set a scalar nonce on a multi-item batch. Use per-item nonce setters, \
                 but rebuild document creates with their final nonce when the ID depends on it."
                    .into(),
            )
            .into());
        }
        match self.first_transition_mut() {
            Some(BatchedTransitionMutRef::Document(doc)) => doc.set_identity_contract_nonce(nonce),
            Some(BatchedTransitionMutRef::Token(token)) => token.set_identity_contract_nonce(nonce),
            Some(BatchedTransitionMutRef::Share(share)) => share.set_identity_contract_nonce(nonce),
            None => {}
        }
        Ok(())
    }

    /// Legacy infallible setter. Leaves empty and multi-item batches unchanged.
    #[deprecated(note = "use try_set_identity_contract_nonce or set each item's nonce separately")]
    fn set_identity_contract_nonce(&mut self, identity_contract_nonce: IdentityNonce) {
        let _ = self.try_set_identity_contract_nonce(identity_contract_nonce);
    }

    fn all_conflicting_index_collateral_voting_funds(
        &self,
    ) -> Result<Option<Credits>, ProtocolError>;

    fn all_document_purchases_amount(&self) -> Result<Option<Credits>, ProtocolError>;
}
