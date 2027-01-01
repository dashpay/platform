#[cfg(feature = "state-transition-signing")]
use crate::balances::credits::TokenAmount;
#[cfg(feature = "state-transition-signing")]
use crate::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
#[cfg(feature = "state-transition-signing")]
use crate::data_contract::associated_token::token_distribution_key::TokenDistributionType;
#[cfg(feature = "state-transition-signing")]
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
#[cfg(feature = "state-transition-signing")]
use crate::data_contract::document_type::accessors::DocumentTypeV1Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use crate::data_contract::document_type::DocumentTypeRef;
#[cfg(feature = "state-transition-signing")]
use crate::data_contract::TokenContractPosition;
use crate::decision_proposal::is_decision_proposal;
#[cfg(feature = "state-transition-signing")]
use crate::document::Document;
use crate::fee::Credits;
#[cfg(feature = "state-transition-signing")]
use crate::group::GroupStateTransitionInfoStatus;
#[cfg(feature = "state-transition-signing")]
use crate::identity::signer::Signer;
#[cfg(feature = "state-transition-signing")]
use crate::identity::IdentityPublicKey;
#[cfg(feature = "state-transition-signing")]
use crate::prelude::IdentityNonce;
#[cfg(feature = "state-transition-signing")]
use crate::prelude::UserFeeIncrease;
#[cfg(feature = "state-transition-signing")]
use crate::shielded::{OrchardBundleParams, TokenClaimToPoolBundle};
use crate::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::batch_transition::batched_transition::ShareTransition;
use crate::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use crate::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use crate::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use crate::state_transition::batch_transition::BatchTransition;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::batch_transition::{BatchTransitionV0, BatchTransitionV1};
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::StateTransition;
use crate::state_transition::StateTransitionSigningOptions;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::emergency_action::TokenEmergencyAction;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::token_payment_info::TokenPaymentInfo;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::token_pricing_schedule::TokenPricingSchedule;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::{PrivateEncryptedNote, SharedEncryptedNote};
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::FeatureVersion;
use platform_version::version::PlatformVersion;

#[cfg(feature = "state-transition-signing")]
mod from_transitions;
#[cfg(feature = "state-transition-signing")]
mod token_payment_signing_key;
pub mod v0;
pub mod v1;

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct StateTransitionCreationOptions {
    /// The signing options
    pub signing_options: StateTransitionSigningOptions,
    pub batch_feature_version: Option<FeatureVersion>,
    pub method_feature_version: Option<FeatureVersion>,
    pub base_feature_version: Option<FeatureVersion>,
    /// The action fees the document transition agrees to pay. Required when the document type
    /// charges a fee for the action (protocol version 14).
    pub action_fee_agreement: Option<DocumentActionFeeAgreement>,
    /// The most a contested document create is willing to pay into the contest it joins. From
    /// protocol version 14 it pays the fund to join, which doubles as the contest grows past
    /// 250 contenders, and is refused when that is more than this: it pays the transition's
    /// fees, but nothing into the contest. The identity must hold what it states, because the
    /// balance check made before the contest is counted is against it. `None` keeps the fund
    /// the create is built with, the contest's fund, what joining a contest holding fewer than
    /// 250 contenders costs. A create that joins no contest ignores it, a decision proposal's
    /// included: its fund is fixed.
    pub contest_fund: Option<Credits>,
    /// The identity that signs a replace, delete, erase, transfer or price update of a document
    /// it does not own, as one the document type's permissions grant the action from protocol
    /// version 16. The batch names it as its owner and the identity contract nonce and key are
    /// its own; the document keeps its owner. `None` signs as the document's owner. A create
    /// is signed by the document's owner, so its builders refuse one naming another identity
    /// ([`Self::create_batch_owner_id`]). A purchase is signed by the buyer, and its builders
    /// ignore this.
    pub signer_identity_id: Option<Identifier>,
}

/// Which kind of document write a signer is resolved for
/// ([`StateTransitionCreationOptions::write_signer_id`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentWriteKind {
    /// A create, signed by the document's new owner.
    Create,
    /// A write of a stored document: a replace, delete, transfer or price update.
    StoredDocument,
    /// An erase, whose continuation any identity may send on any document type
    /// ([`StateTransitionCreationOptions::erase_batch_owner_id`]).
    Erase,
}

impl StateTransitionCreationOptions {
    /// The options of a document write whose signer agrees to `action_fee_agreement`, every other
    /// one its default.
    pub fn agreeing_to_action_fee(
        action_fee_agreement: Option<DocumentActionFeeAgreement>,
    ) -> Self {
        Self {
            action_fee_agreement,
            ..Default::default()
        }
    }

    /// Fails when the options name an action fee agreement and the document base they select
    /// under `platform_version` is too old to carry it, which the builders would only find out
    /// after their caller has spent an identity contract nonce on the transition. A caller that
    /// reserves the nonce first asks this before it does.
    pub fn validate_base_carries_action_fee_agreement(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        if self.action_fee_agreement.is_none() {
            return Ok(());
        }
        let base_version = self.base_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .document_base_state_transition
                .default_current_version,
        );
        if base_version < 2 {
            return Err(ProtocolError::UnknownVersionMismatch {
                method:
                    "StateTransitionCreationOptions::validate_base_carries_action_fee_agreement"
                        .to_string(),
                known_versions: vec![2],
                received: base_version,
            });
        }
        Ok(())
    }

    /// `transition` carrying the options' action fee agreement, if they name one. A base too
    /// old to carry it is an error: the transition must not go out without what its signer
    /// agreed to.
    pub fn apply_action_fee_agreement(
        &self,
        transition: impl Into<DocumentTransition>,
    ) -> Result<DocumentTransition, ProtocolError> {
        let mut transition = transition.into();
        if let Some(action_fee_agreement) = self.action_fee_agreement {
            transition
                .base_mut()
                .try_set_action_fee_agreement(action_fee_agreement)?;
        }
        Ok(transition)
    }

    /// The identity a batch replacing, transferring or repricing a document of `document_type`
    /// owned by `document_owner_id` is signed as: the options' signer, or the document's owner.
    /// Only a document type with permissions, at a protocol version that has them
    /// (`authorize_document_action`), lets an identity other than the owner sign such an action;
    /// anywhere else that signer is refused here, before a caller reserves its nonce for a
    /// transition the network refuses. An erase is signed as [`Self::erase_batch_owner_id`] says.
    pub fn batch_owner_id(
        &self,
        document_type: DocumentTypeRef,
        document_owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Identifier, ProtocolError> {
        let owner_id = self.erase_batch_owner_id(document_owner_id, platform_version)?;
        if owner_id != document_owner_id && document_type.permissions().is_none() {
            return Err(ProtocolError::NotSupported(
                "a document type without permissions lets only a document's owner sign an \
                 action on it"
                    .to_string(),
            ));
        }
        Ok(owner_id)
    }

    /// The identity a create of a document owned by `document_owner_id` is signed as: that
    /// owner, whom the create makes its owner. Options naming another signer are refused here,
    /// before a caller reserves a nonce: no protocol version lets an identity create a document
    /// in another's name, and dropping the signer would send a create its caller did not ask
    /// for, such as a replace put at the document's first revision.
    pub fn create_batch_owner_id(
        &self,
        document_owner_id: Identifier,
    ) -> Result<Identifier, ProtocolError> {
        match self.signer_identity_id {
            Some(signer_id) if signer_id != document_owner_id => {
                Err(ProtocolError::NotSupported(format!(
                    "a create is signed by the document's owner {document_owner_id}, not by \
                     {signer_id}"
                )))
            }
            _ => Ok(document_owner_id),
        }
    }

    /// The identity an erase of a document owned by `document_owner_id` is signed as: the
    /// options' signer, or the document's owner. Any identity may continue an erasure already
    /// committed, on any document type, so only the protocol version is checked: one without
    /// document permissions (`authorize_document_action`) refuses a signer other than the
    /// owner here, before a caller reserves its nonce.
    ///
    /// Protocol version 15 has erasures and no document permissions, and there too any identity
    /// may continue one. To sign a continuation there, name the submitter as the document's
    /// owner instead of as the options' signer (`DocumentEraseTransitionBuilder::new` in the
    /// SDK takes the submitter as its `owner_id`). An erase carries the document's id and not
    /// its owner, so naming the submitter either way builds the same transition.
    pub fn erase_batch_owner_id(
        &self,
        document_owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Identifier, ProtocolError> {
        match self.signer_identity_id {
            Some(signer_id) if signer_id != document_owner_id => {
                if platform_version
                    .dpp
                    .contract_versions
                    .document_type_versions
                    .methods
                    .authorize_document_action
                    .is_none()
                {
                    return Err(ProtocolError::NotSupported(format!(
                        "protocol version {} has no document permissions, so only a document's \
                         owner signs an action on it",
                        platform_version.protocol_version
                    )));
                }
                Ok(signer_id)
            }
            _ => Ok(document_owner_id),
        }
    }

    /// The identity a `write` of a document of `document_type` owned by `document_owner_id` is
    /// signed as, which a rule reads as `$actorId`: on a create
    /// [`Self::create_batch_owner_id`], on another write of a stored document
    /// [`Self::batch_owner_id`] and on an erase [`Self::erase_batch_owner_id`], each refused as
    /// that one refuses. The builders sign with it and the client pre-checks judge with it, so
    /// the two cannot disagree on who acts.
    pub fn write_signer_id(
        &self,
        write: DocumentWriteKind,
        document_type: DocumentTypeRef,
        document_owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Identifier, ProtocolError> {
        match write {
            DocumentWriteKind::Create => self.create_batch_owner_id(document_owner_id),
            DocumentWriteKind::StoredDocument => {
                self.batch_owner_id(document_type, document_owner_id, platform_version)
            }
            DocumentWriteKind::Erase => {
                self.erase_batch_owner_id(document_owner_id, platform_version)
            }
        }
    }

    /// The identity a delete of a document of `document_type` owned by `document_owner_id` is
    /// signed as ([`Self::batch_owner_id`]). A delete of an indexOnly document finds the entry by
    /// its values under the batch's owner, so only the document's owner signs one.
    pub fn delete_batch_owner_id(
        &self,
        document_type: DocumentTypeRef,
        document_owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Identifier, ProtocolError> {
        let owner_id = self.batch_owner_id(document_type, document_owner_id, platform_version)?;
        if document_type.index_only() && owner_id != document_owner_id {
            return Err(ProtocolError::NotSupported(
                "a delete of an indexOnly document is signed by its owner, under whom its entry \
                 is found"
                    .to_string(),
            ));
        }
        Ok(owner_id)
    }

    /// `transition` stating the options' contest fund as the most it pays into its contest, if
    /// they name one and it is a contested create. A decision proposal's create also states a
    /// fund, the decision proposal fund, which consensus requires exactly: it keeps it.
    pub fn apply_contest_fund(&self, mut transition: DocumentTransition) -> DocumentTransition {
        let Some(contest_fund) = self.contest_fund else {
            return transition;
        };
        if is_decision_proposal(
            &transition.data_contract_id(),
            transition.document_type_name(),
        ) {
            return transition;
        }
        if let DocumentTransition::Create(create) = &mut transition {
            if let Some((_, stated)) = create.prefunded_voting_balances_mut() {
                *stated = contest_fund;
            }
        }
        transition
    }
}

impl DocumentsBatchTransitionMethodsV0 for BatchTransition {
    fn all_document_purchases_amount(&self) -> Result<Option<Credits>, ProtocolError> {
        match self {
            BatchTransition::V0(v0) => v0.all_document_purchases_amount(),
            BatchTransition::V1(v1) => v1.all_document_purchases_amount(),
        }
    }

    fn all_conflicting_index_collateral_voting_funds(
        &self,
    ) -> Result<Option<Credits>, ProtocolError> {
        match self {
            BatchTransition::V0(v0) => v0.all_conflicting_index_collateral_voting_funds(),
            BatchTransition::V1(v1) => v1.all_conflicting_index_collateral_voting_funds(),
        }
    }

    fn set_transitions(
        &mut self,
        transitions: Vec<BatchedTransition>,
    ) -> Result<(), ProtocolError> {
        match self {
            BatchTransition::V0(v0) => v0.set_transitions(transitions),
            BatchTransition::V1(v1) => v1.set_transitions(transitions),
        }
    }

    #[cfg(feature = "state-transition-signing")]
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
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        // Platform charges no token for an action its type declares no cost for
        if let Some(payment) = token_payment_info
            .as_ref()
            .filter(|_| document_type.document_creation_token_cost().is_some())
        {
            payment.verify_signing_key(
                document_type.data_contract_id(),
                identity_public_key,
                resolved_options.signing_options,
                platform_version,
            )?;
        }
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            0 => Ok(
                BatchTransitionV0::new_document_creation_transition_from_document(
                    document,
                    document_type,
                    entropy,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            1 => Ok(
                BatchTransitionV1::new_document_creation_transition_from_document(
                    document,
                    document_type,
                    entropy,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_created_from_document".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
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
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        // Platform charges no token for an action its type declares no cost for
        if let Some(payment) = token_payment_info
            .as_ref()
            .filter(|_| document_type.document_replacement_token_cost().is_some())
        {
            payment.verify_signing_key(
                document_type.data_contract_id(),
                identity_public_key,
                resolved_options.signing_options,
                platform_version,
            )?;
        }
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            0 => Ok(
                BatchTransitionV0::new_document_replacement_transition_from_document(
                    document,
                    document_type,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            1 => Ok(
                BatchTransitionV1::new_document_replacement_transition_from_document(
                    document,
                    document_type,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method:
                    "DocumentsBatchTransition::new_document_replacement_transition_from_document"
                        .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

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
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            0 => Ok(
                BatchTransitionV0::new_document_erase_transition_from_document(
                    document,
                    document_type,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            1 => Ok(
                BatchTransitionV1::new_document_erase_transition_from_document(
                    document,
                    document_type,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_document_erase_transition_from_document"
                    .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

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
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        // Platform charges no token for an action its type declares no cost for
        if let Some(payment) = token_payment_info
            .as_ref()
            .filter(|_| document_type.document_transfer_token_cost().is_some())
        {
            payment.verify_signing_key(
                document_type.data_contract_id(),
                identity_public_key,
                resolved_options.signing_options,
                platform_version,
            )?;
        }
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            0 => Ok(
                BatchTransitionV0::new_document_transfer_transition_from_document(
                    document,
                    document_type,
                    recipient_owner_id,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            1 => Ok(
                BatchTransitionV1::new_document_transfer_transition_from_document(
                    document,
                    document_type,
                    recipient_owner_id,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method:
                    "DocumentsBatchTransition::new_document_replacement_transition_from_document"
                        .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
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
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        // Platform charges no token for an action its type declares no cost for
        if let Some(payment) = token_payment_info
            .as_ref()
            .filter(|_| document_type.document_deletion_token_cost().is_some())
        {
            payment.verify_signing_key(
                document_type.data_contract_id(),
                identity_public_key,
                resolved_options.signing_options,
                platform_version,
            )?;
        }
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            0 => Ok(
                BatchTransitionV0::new_document_deletion_transition_from_document(
                    document,
                    document_type,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            1 => Ok(
                BatchTransitionV1::new_document_deletion_transition_from_document(
                    document,
                    document_type,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_document_deletion_transition_from_document"
                    .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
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
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        // Platform charges no token for an action its type declares no cost for
        if let Some(payment) = token_payment_info
            .as_ref()
            .filter(|_| document_type.document_update_price_token_cost().is_some())
        {
            payment.verify_signing_key(
                document_type.data_contract_id(),
                identity_public_key,
                resolved_options.signing_options,
                platform_version,
            )?;
        }
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            0 => Ok(
                BatchTransitionV0::new_document_update_price_transition_from_document(
                    document,
                    document_type,
                    price,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            1 => Ok(
                BatchTransitionV1::new_document_update_price_transition_from_document(
                    document,
                    document_type,
                    price,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method:
                    "DocumentsBatchTransition::new_document_update_price_transition_from_document"
                        .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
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
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        // Platform charges no token for an action its type declares no cost for
        if let Some(payment) = token_payment_info
            .as_ref()
            .filter(|_| document_type.document_purchase_token_cost().is_some())
        {
            payment.verify_signing_key(
                document_type.data_contract_id(),
                identity_public_key,
                resolved_options.signing_options,
                platform_version,
            )?;
        }
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            0 => Ok(
                BatchTransitionV0::new_document_purchase_transition_from_document(
                    document,
                    document_type,
                    new_owner_id,
                    price,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            1 => Ok(
                BatchTransitionV1::new_document_purchase_transition_from_document(
                    document,
                    document_type,
                    new_owner_id,
                    price,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    token_payment_info,
                    signer,
                    platform_version,
                    options,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_document_purchase_transition_from_document"
                    .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

impl DocumentsBatchTransitionMethodsV1 for BatchTransition {
    #[cfg(feature = "state-transition-signing")]
    async fn new_token_mint_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        issued_to_identity_id: Option<Identifier>,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_mint_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    issued_to_identity_id,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_mint_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_burn_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_burn_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_burn_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_transfer_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        recipient_id: Identifier,
        public_note: Option<String>,
        shared_encrypted_note: Option<SharedEncryptedNote>,
        private_encrypted_note: Option<PrivateEncryptedNote>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the transfer transition for batch version 1
                BatchTransitionV1::new_token_transfer_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    recipient_id,
                    public_note,
                    shared_encrypted_note,
                    private_encrypted_note,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_transfer_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_shield_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        bundle: OrchardBundleParams,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_shield_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    bundle,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_shield_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_mint_to_pool_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        bundle: OrchardBundleParams,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_mint_to_pool_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    bundle,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_mint_to_pool_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_burn_from_pool_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        bundle: OrchardBundleParams,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_burn_from_pool_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    bundle,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_burn_from_pool_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_claim_to_pool_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        distribution_type: TokenDistributionType,
        claim_up_to: Option<u64>,
        bundle: impl Into<TokenClaimToPoolBundle>,
        public_note: Option<String>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_claim_to_pool_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    distribution_type,
                    claim_up_to,
                    bundle,
                    public_note,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_claim_to_pool_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_direct_purchase_to_pool_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        token_count: TokenAmount,
        total_agreed_price: Credits,
        bundle: OrchardBundleParams,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_direct_purchase_to_pool_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    token_count,
                    total_agreed_price,
                    bundle,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_direct_purchase_to_pool_transition"
                    .to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_unshield_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        recipient_id: Identifier,
        bundle: OrchardBundleParams,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_unshield_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    recipient_id,
                    bundle,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_unshield_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_shielded_transfer_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        bundle: OrchardBundleParams,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_token_shielded_transfer_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    bundle,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_shielded_transfer_transition"
                    .to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_freeze_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        freeze_identity_id: Identifier,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the freeze transition for batch version 1
                BatchTransitionV1::new_token_freeze_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    freeze_identity_id,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_freeze_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_unfreeze_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        unfreeze_identity_id: Identifier,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the freeze transition for batch version 1
                BatchTransitionV1::new_token_unfreeze_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    unfreeze_identity_id,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_unfreeze_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_destroy_frozen_funds_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        frozen_identity_id: Identifier,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the destroy frozen funds transition for batch version 1
                BatchTransitionV1::new_token_destroy_frozen_funds_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    frozen_identity_id,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_destroy_frozen_funds_transition"
                    .to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_emergency_action_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        emergency_action: TokenEmergencyAction,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the emergency action transition for batch version 1
                BatchTransitionV1::new_token_emergency_action_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    emergency_action,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_emergency_action_transition"
                    .to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_config_update_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        update_token_configuration_item: TokenConfigurationChangeItem,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the emergency action transition for batch version 1
                BatchTransitionV1::new_token_config_update_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    update_token_configuration_item,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_config_update_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_claim_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        distribution_type: TokenDistributionType,
        public_note: Option<String>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the emergency action transition for batch version 1
                BatchTransitionV1::new_token_claim_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    distribution_type,
                    public_note,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_claim_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_token_change_direct_purchase_price_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        token_pricing_schedule: Option<TokenPricingSchedule>,
        public_note: Option<String>,
        using_group_info: Option<GroupStateTransitionInfoStatus>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the emergency action transition for batch version 1
                BatchTransitionV1::new_token_change_direct_purchase_price_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    token_pricing_schedule,
                    public_note,
                    using_group_info,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method:
                    "DocumentsBatchTransition::new_token_change_direct_purchase_price_transition"
                        .to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_token_direct_purchase_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        total_agreed_price: Credits,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                // Create the emergency action transition for batch version 1
                BatchTransitionV1::new_token_direct_purchase_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    total_agreed_price,
                    identity_public_key,
                    identity_contract_nonce,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_token_direct_purchase_transition"
                    .to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    async fn new_share_transition<S: Signer<IdentityPublicKey>>(
        share: ShareTransition,
        owner_id: Identifier,
        identity_public_key: &IdentityPublicKey,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        platform_version: &PlatformVersion,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<StateTransition, ProtocolError> {
        let resolved_options = options.unwrap_or_default();
        match resolved_options.batch_feature_version.unwrap_or(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .batch_state_transition
                .default_current_version,
        ) {
            // Only a version 1 batch holds a fee share item
            1 | 0
                if platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .batch_state_transition
                    .max_version
                    >= 1 =>
            {
                BatchTransitionV1::new_share_transition(
                    share,
                    owner_id,
                    identity_public_key,
                    user_fee_increase,
                    signer,
                    platform_version,
                    options,
                )
                .await
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::new_share_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }
}

#[cfg(test)]
mod action_fee_agreement_option_tests {
    use super::*;
    use crate::data_contract::document_type::action_fees::agreement::AgreedFeeMultiplier;
    use crate::data_contract::document_type::action_fees::{ActionFeePricing, DocumentActionFee};

    fn agreeing() -> StateTransitionCreationOptions {
        StateTransitionCreationOptions {
            action_fee_agreement: Some(DocumentActionFeeAgreement::for_declared_fee(
                ActionFeePricing::Fixed,
                DocumentActionFee {
                    owner: 1,
                    moderators: 2,
                },
                AgreedFeeMultiplier {
                    known_permille: 1000,
                    increase_tolerance_percent: 0,
                },
            )),
            ..Default::default()
        }
    }

    // What a caller asks before it reserves an identity contract nonce: protocol version 13
    // builds a version 1 base, which cannot carry an agreement.
    #[test]
    fn should_refuse_an_agreement_the_selected_base_cannot_carry() {
        let version_13 = PlatformVersion::get(13).expect("expected protocol version 13");
        assert!(matches!(
            agreeing().validate_base_carries_action_fee_agreement(version_13),
            Err(ProtocolError::UnknownVersionMismatch { received: 1, .. })
        ));
        let forced_old_base = StateTransitionCreationOptions {
            base_feature_version: Some(1),
            ..agreeing()
        };
        assert!(forced_old_base
            .validate_base_carries_action_fee_agreement(PlatformVersion::latest())
            .is_err());
    }

    #[test]
    fn should_accept_an_agreement_on_a_base_that_carries_it_and_options_without_one() {
        let version_13 = PlatformVersion::get(13).expect("expected protocol version 13");
        assert!(agreeing()
            .validate_base_carries_action_fee_agreement(PlatformVersion::latest())
            .is_ok());
        assert!(StateTransitionCreationOptions::default()
            .validate_base_carries_action_fee_agreement(version_13)
            .is_ok());
    }
}

#[cfg(test)]
mod signer_option_tests {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::DataContract;

    const OWNER: Identifier = Identifier::new([1; 32]);
    const EDITOR: Identifier = Identifier::new([2; 32]);

    fn signed_by(signer: Option<Identifier>) -> StateTransitionCreationOptions {
        StateTransitionCreationOptions {
            signer_identity_id: signer,
            ..Default::default()
        }
    }

    /// Only a protocol version with document permissions, on a document type that declares
    /// them, authorizes an action an identity other than the document's owner signs, so anything
    /// else refuses to build it before a nonce is reserved, while the owner, named or not, signs
    /// at every version and on every type. An erase, which any identity may continue, is held
    /// to the version alone.
    #[test]
    fn should_sign_as_another_identity_only_on_a_type_with_document_permissions() {
        let latest = PlatformVersion::latest();
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let permissioned = DataContract::from_value(
            platform_value::to_value(crate::tests::fixtures::document_permissions::dpns_like())
                .expect("the contract converts"),
            true,
            latest,
        )
        .expect("the DPNS-like contract registers");
        let with_permissions = permissioned
            .document_type_for_name("domain")
            .expect("the domain type");
        let owner_only = crate::system_data_contracts::load_system_data_contract(
            crate::system_data_contracts::SystemDataContract::DPNS,
            latest,
        )
        .expect("the DPNS contract");
        let owner_only = owner_only
            .document_type_for_name("domain")
            .expect("the domain type");
        for options in [signed_by(None), signed_by(Some(OWNER))] {
            for version in [version_15, latest] {
                for document_type in [owner_only, with_permissions] {
                    assert_eq!(
                        options.batch_owner_id(document_type, OWNER, version).ok(),
                        Some(OWNER)
                    );
                    assert_eq!(
                        options
                            .delete_batch_owner_id(document_type, OWNER, version)
                            .ok(),
                        Some(OWNER)
                    );
                }
                assert_eq!(
                    options.erase_batch_owner_id(OWNER, version).ok(),
                    Some(OWNER)
                );
            }
        }
        let editor = signed_by(Some(EDITOR));
        assert_eq!(
            editor.batch_owner_id(with_permissions, OWNER, latest).ok(),
            Some(EDITOR)
        );
        assert_eq!(
            editor
                .delete_batch_owner_id(with_permissions, OWNER, latest)
                .ok(),
            Some(EDITOR)
        );
        assert_eq!(
            editor.erase_batch_owner_id(OWNER, latest).ok(),
            Some(EDITOR)
        );
        for refused in [
            editor.batch_owner_id(owner_only, OWNER, latest),
            editor.delete_batch_owner_id(owner_only, OWNER, latest),
            editor.erase_batch_owner_id(OWNER, version_15),
        ] {
            assert!(
                matches!(refused, Err(ProtocolError::NotSupported(_))),
                "expected the refusal, got {refused:?}"
            );
        }
    }

    /// A create makes its signer the document's owner, so one naming another signer is refused
    /// on every type and at every version, while every other write is signed as named on a type
    /// with permissions and refused on one without, as the builders refuse it, but an erase,
    /// whose continuation any identity may send.
    #[test]
    fn should_sign_a_create_as_its_owner_alone_and_any_other_write_as_named() {
        let version = PlatformVersion::latest();
        let (create, stored) = (DocumentWriteKind::Create, DocumentWriteKind::StoredDocument);
        let permissioned = DataContract::from_value(
            platform_value::to_value(crate::tests::fixtures::document_permissions::dpns_like())
                .expect("the contract converts"),
            true,
            version,
        )
        .expect("the DPNS-like contract registers");
        let document_type = permissioned
            .document_type_for_name("domain")
            .expect("the domain type");
        let named = signed_by(Some(EDITOR));
        assert_eq!(
            named
                .write_signer_id(stored, document_type, OWNER, version)
                .ok(),
            Some(EDITOR)
        );

        let unnamed = signed_by(None);
        assert_eq!(
            unnamed
                .write_signer_id(stored, document_type, OWNER, version)
                .ok(),
            Some(OWNER)
        );

        let dpns = crate::system_data_contracts::load_system_data_contract(
            crate::system_data_contracts::SystemDataContract::DPNS,
            version,
        )
        .expect("the DPNS contract");
        let owner_only = dpns
            .document_type_for_name("domain")
            .expect("the domain type");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        for (created_type, at) in [
            (document_type, version),
            (owner_only, version),
            (owner_only, version_15),
        ] {
            for options in [unnamed, signed_by(Some(OWNER))] {
                assert_eq!(
                    options
                        .write_signer_id(create, created_type, OWNER, at)
                        .ok(),
                    Some(OWNER)
                );
            }
            let refused = named.write_signer_id(create, created_type, OWNER, at);
            assert!(
                matches!(&refused, Err(ProtocolError::NotSupported(reason))
                    if reason.contains(&format!("{OWNER}")) && reason.contains(&format!("{EDITOR}"))),
                "expected a refusal naming the owner and the signer, got {refused:?}"
            );
        }
        assert!(matches!(
            named.write_signer_id(stored, owner_only, OWNER, version),
            Err(ProtocolError::NotSupported(_))
        ));
        // Any identity may continue a committed erasure, on a type without permissions too, as
        // the erase builder signs it
        assert_eq!(
            named
                .write_signer_id(DocumentWriteKind::Erase, owner_only, OWNER, version)
                .ok(),
            Some(EDITOR)
        );
    }
}

#[cfg(test)]
mod contest_fund_option_tests {
    use super::*;
    use crate::decision_proposal::{
        DECISION_PROPOSALS_CONTRACT_ID, DECISION_PROPOSAL_FUND_NAME, PROPOSAL_DOCUMENT_TYPE_NAME,
    };
    use crate::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
    use crate::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
    use crate::state_transition::batch_transition::document_create_transition::DocumentCreateTransition;

    fn create(prefunded_voting_balance: Option<(String, Credits)>) -> DocumentTransition {
        let mut create = DocumentCreateTransition::default();
        *create.prefunded_voting_balances_mut() = prefunded_voting_balance;
        DocumentTransition::Create(create)
    }

    fn stated(transition: &DocumentTransition) -> Option<Credits> {
        let DocumentTransition::Create(create) = transition else {
            panic!("expected a document create");
        };
        create
            .prefunded_voting_balance()
            .as_ref()
            .map(|(_, credits)| *credits)
    }

    /// A contested create states the options' contest fund as the most it pays, in place of
    /// the contest's fund it was built with
    #[test]
    fn should_state_the_contest_fund_of_the_options_on_a_contested_create() {
        let options = StateTransitionCreationOptions {
            contest_fund: Some(7),
            ..Default::default()
        };
        let contested = create(Some(("parentNameAndLabel".to_string(), 1)));

        assert_eq!(
            stated(&options.apply_contest_fund(contested.clone())),
            Some(7)
        );
        assert_eq!(
            stated(&StateTransitionCreationOptions::default().apply_contest_fund(contested)),
            Some(1),
            "options without a contest fund keep the one the create was built with"
        );
        assert_eq!(
            stated(&options.apply_contest_fund(create(None))),
            None,
            "a create that joins no contest ignores it"
        );
    }

    /// A decision proposal's create states the decision proposal fund, which consensus
    /// requires exactly: a contest fund in the options leaves it as it is.
    #[test]
    fn should_keep_the_fund_of_a_decision_proposal_create() {
        let options = StateTransitionCreationOptions {
            contest_fund: Some(7),
            ..Default::default()
        };
        let mut proposal = create(Some((DECISION_PROPOSAL_FUND_NAME.to_string(), 50)));
        let DocumentTransition::Create(create_transition) = &mut proposal else {
            unreachable!("built as a create");
        };
        create_transition
            .base_mut()
            .set_data_contract_id(DECISION_PROPOSALS_CONTRACT_ID);
        create_transition
            .base_mut()
            .set_document_type_name(PROPOSAL_DOCUMENT_TYPE_NAME.to_string());

        assert_eq!(stated(&options.apply_contest_fund(proposal)), Some(50));
    }
}

#[cfg(all(test, feature = "state-transition-signing"))]
mod signer_identity_option_tests {
    use super::*;
    use crate::address_funds::AddressWitness;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::DataContract;
    use crate::document::DocumentV0;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::{KeyID, KeyType, Purpose, SecurityLevel};
    use crate::state_transition::StateTransitionOwned;
    use crate::tests::fixtures::document_permissions::contract_json;
    use platform_value::BinaryData;
    use serde_json::json;
    use std::collections::BTreeMap;

    const OWNER: Identifier = Identifier::new([1; 32]);
    const EDITOR: Identifier = Identifier::new([2; 32]);
    const RECIPIENT: Identifier = Identifier::new([3; 32]);
    const SIGNERS_KEY_ID: KeyID = 3;

    /// Signs anything with a fixed signature: these builders are checked for whom the batch
    /// names, not for the signature's validity.
    #[derive(Debug)]
    struct FixedSignatureSigner;

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for FixedSignatureSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Ok(BinaryData::new(vec![7; 65]))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::CorruptedCodeExecution(
                "a document batch has no address witness".to_string(),
            ))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    fn signers_key() -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: SIGNERS_KEY_ID,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![2; 33]),
            disabled_at: None,
        }
        .into()
    }

    fn owners_document() -> Document {
        DocumentV0 {
            id: Identifier::new([4; 32]),
            owner_id: OWNER,
            revision: Some(2),
            ..Default::default()
        }
        .into()
    }

    /// Who the batch names as its owner, the identity its signature is checked against, and
    /// the key it was signed with.
    fn signed_as(state_transition: &StateTransition) -> (Identifier, Option<KeyID>) {
        let StateTransition::Batch(batch) = state_transition else {
            panic!("expected a document batch");
        };
        assert!(
            state_transition
                .signature()
                .is_some_and(|signature| !signature.is_empty()),
            "the batch is signed"
        );
        (batch.owner_id(), state_transition.signature_public_key_id())
    }

    /// A replace, delete, erase, transfer and price update of the owner's document, each built
    /// through both batch versions with `options`, and whom each batch is signed as.
    async fn signed_with(
        options: StateTransitionCreationOptions,
    ) -> Vec<(String, (Identifier, Option<KeyID>))> {
        let platform_version = PlatformVersion::latest();
        let contract = notes();
        let document_type = contract
            .document_type_for_name("note")
            .expect("the contract declares note");
        let key = signers_key();
        let mut signed = Vec::new();
        for batch_feature_version in [0, 1] {
            let options = Some(StateTransitionCreationOptions {
                batch_feature_version: Some(batch_feature_version),
                ..options
            });
            let built = [
                (
                    "replace",
                    BatchTransition::new_document_replacement_transition_from_document(
                        owners_document(),
                        document_type,
                        &key,
                        5,
                        0,
                        None,
                        &FixedSignatureSigner,
                        platform_version,
                        options,
                    )
                    .await,
                ),
                (
                    "delete",
                    BatchTransition::new_document_deletion_transition_from_document(
                        owners_document(),
                        document_type,
                        &key,
                        5,
                        0,
                        None,
                        &FixedSignatureSigner,
                        platform_version,
                        options,
                    )
                    .await,
                ),
                (
                    "erase",
                    BatchTransition::new_document_erase_transition_from_document(
                        owners_document(),
                        document_type,
                        &key,
                        5,
                        0,
                        &FixedSignatureSigner,
                        platform_version,
                        options,
                    )
                    .await,
                ),
                (
                    "transfer",
                    BatchTransition::new_document_transfer_transition_from_document(
                        owners_document(),
                        document_type,
                        RECIPIENT,
                        &key,
                        5,
                        0,
                        None,
                        &FixedSignatureSigner,
                        platform_version,
                        options,
                    )
                    .await,
                ),
                (
                    "update price",
                    BatchTransition::new_document_update_price_transition_from_document(
                        owners_document(),
                        document_type,
                        100,
                        &key,
                        5,
                        0,
                        None,
                        &FixedSignatureSigner,
                        platform_version,
                        options,
                    )
                    .await,
                ),
            ];
            for (action, state_transition) in built {
                let state_transition = state_transition.unwrap_or_else(|error| {
                    panic!("{action} at batch version {batch_feature_version}: {error}")
                });
                signed.push((
                    format!("{action} at batch version {batch_feature_version}"),
                    signed_as(&state_transition),
                ));
            }
        }
        signed
    }

    /// An identity the document type's permissions grant an action on someone else's document
    /// signs it with its own key: the batch must name it, not the document's owner, or the
    /// signature is checked against the wrong identity.
    #[tokio::test]
    async fn should_name_a_non_owner_signer_on_each_action_on_a_document() {
        let signed = signed_with(StateTransitionCreationOptions {
            signer_identity_id: Some(EDITOR),
            ..Default::default()
        })
        .await;

        for (built, signed_as) in signed {
            assert_eq!(signed_as, (EDITOR, Some(SIGNERS_KEY_ID)), "{built}");
        }
    }

    /// Options without a signer sign as the document's owner, as every caller did before
    /// another identity could be granted an action.
    #[tokio::test]
    async fn should_sign_as_the_documents_owner_without_a_signer() {
        for (built, signed_as) in signed_with(StateTransitionCreationOptions::default()).await {
            assert_eq!(signed_as, (OWNER, Some(SIGNERS_KEY_ID)), "{built}");
        }
    }

    /// A contract of one type, `note`, whose permissions let its owner replace, delete,
    /// transfer and reprice a note: another identity's action on one is an action only such a
    /// type may grant.
    fn notes() -> DataContract {
        let contract = contract_json(
            json!({}),
            serde_json::Value::Null,
            json!({
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "transferable": 1,
                    "tradeMode": 1,
                    "properties": {
                        "text": { "type": "string", "maxLength": 63, "position": 0 }
                    },
                    "additionalProperties": false,
                    "permissions": {
                        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                        "ownerManages": {
                            "roles": "$owner",
                            "actions": ["delete", "transfer", "update_price"]
                        }
                    }
                }
            }),
        );
        let value = platform_value::to_value(contract).expect("the contract converts");
        DataContract::from_value(value, true, PlatformVersion::latest())
            .unwrap_or_else(|error| panic!("expected the contract to register: {error}"))
    }

    /// A contract of one indexOnly type, `like`, whose entries are found by their values.
    fn likes() -> DataContract {
        let contract = contract_json(
            json!({}),
            serde_json::Value::Null,
            json!({
                "like": {
                    "type": "object",
                    "indexOnly": true,
                    "documentsMutable": false,
                    "properties": {
                        "hashtag": { "type": "string", "maxLength": 63, "position": 0 }
                    },
                    "required": ["hashtag"],
                    "indices": [
                        {
                            "name": "byHashtag",
                            "properties": [{ "hashtag": "asc" }],
                            "terminal": "$ownerId"
                        }
                    ],
                    "additionalProperties": false
                }
            }),
        );
        let value = platform_value::to_value(contract).expect("the contract converts");
        DataContract::from_value(value, true, PlatformVersion::latest())
            .unwrap_or_else(|error| panic!("expected the contract to register: {error}"))
    }

    /// An indexOnly delete finds the entry by its values under the batch's owner: signed by
    /// another identity it would look for that identity's entry, so the builder refuses it.
    #[tokio::test]
    async fn should_refuse_an_index_only_delete_signed_by_another_identity() {
        let contract = likes();
        let like_type = contract
            .document_type_for_name("like")
            .expect("the like type");
        let like: Document = DocumentV0 {
            id: Identifier::new([5; 32]),
            owner_id: OWNER,
            properties: BTreeMap::from([("hashtag".to_string(), "dash".into())]),
            ..Default::default()
        }
        .into();
        let key = signers_key();
        for batch_feature_version in [0, 1] {
            let delete_signed_by = |signer_identity_id| {
                BatchTransition::new_document_deletion_transition_from_document(
                    like.clone(),
                    like_type,
                    &key,
                    5,
                    0,
                    None,
                    &FixedSignatureSigner,
                    PlatformVersion::latest(),
                    Some(StateTransitionCreationOptions {
                        batch_feature_version: Some(batch_feature_version),
                        signer_identity_id,
                        ..Default::default()
                    }),
                )
            };
            assert!(
                matches!(
                    delete_signed_by(Some(EDITOR)).await,
                    Err(ProtocolError::NotSupported(_))
                ),
                "batch version {batch_feature_version}"
            );
            for signer_identity_id in [None, Some(OWNER)] {
                let signed = delete_signed_by(signer_identity_id).await;
                assert_eq!(
                    signed_as(&signed.unwrap_or_else(|error| panic!(
                        "batch version {batch_feature_version}: {error}"
                    ))),
                    (OWNER, Some(SIGNERS_KEY_ID))
                );
            }
        }
    }
}
