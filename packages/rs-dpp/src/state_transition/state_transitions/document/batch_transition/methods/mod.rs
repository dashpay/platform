#[cfg(feature = "state-transition-signing")]
use crate::balances::credits::TokenAmount;
#[cfg(feature = "state-transition-signing")]
use crate::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
#[cfg(feature = "state-transition-signing")]
use crate::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use crate::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
#[cfg(feature = "state-transition-signing")]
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
use crate::prelude::IdentityNonce;
#[cfg(feature = "state-transition-signing")]
#[cfg(feature = "state-transition-signing")]
use crate::prelude::UserFeeIncrease;
#[cfg(feature = "state-transition-signing")]
use crate::shielded::OrchardBundleParams;
use crate::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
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
use crate::tokens::token_order_side::TokenOrderSide;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::token_payment_info::TokenPaymentInfo;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::token_pricing_schedule::TokenPricingSchedule;
#[cfg(feature = "state-transition-signing")]
use crate::tokens::{PrivateEncryptedNote, SharedEncryptedNote};
use crate::ProtocolError;
#[cfg(feature = "state-transition-signing")]
use platform_value::Identifier;
use platform_version::version::FeatureVersion;
use platform_version::version::PlatformVersion;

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
}

impl StateTransitionCreationOptions {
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

    fn set_transitions(&mut self, transitions: Vec<BatchedTransition>) {
        match self {
            BatchTransition::V0(v0) => v0.set_transitions(transitions),
            BatchTransition::V1(v1) => v1.set_transitions(transitions),
        }
    }

    fn set_identity_contract_nonce(&mut self, identity_contract_nonce: IdentityNonce) {
        match self {
            BatchTransition::V0(v0) => v0.set_identity_contract_nonce(identity_contract_nonce),
            BatchTransition::V1(v1) => v1.set_identity_contract_nonce(identity_contract_nonce),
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
        bundle: OrchardBundleParams,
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
    #[allow(clippy::too_many_arguments)]
    async fn new_token_place_ask_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        price: Credits,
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
                BatchTransitionV1::new_token_place_ask_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    price,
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
                method: "DocumentsBatchTransition::new_token_place_ask_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_token_fill_ask_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        order_id: Identifier,
        min_amount: TokenAmount,
        max_amount: TokenAmount,
        max_total_price: Credits,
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
                BatchTransitionV1::new_token_fill_ask_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    order_id,
                    min_amount,
                    max_amount,
                    max_total_price,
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
                method: "DocumentsBatchTransition::new_token_fill_ask_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_token_place_bid_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        amount: TokenAmount,
        price: Credits,
        max_total_price: Credits,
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
                BatchTransitionV1::new_token_place_bid_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    amount,
                    price,
                    max_total_price,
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
                method: "DocumentsBatchTransition::new_token_place_bid_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_token_fill_bid_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        order_id: Identifier,
        min_amount: TokenAmount,
        max_amount: TokenAmount,
        min_total_received: Credits,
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
                BatchTransitionV1::new_token_fill_bid_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    order_id,
                    min_amount,
                    max_amount,
                    min_total_received,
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
                method: "DocumentsBatchTransition::new_token_fill_bid_transition".to_string(),
                known_versions: vec![1],
                received: version,
            }),
        }
    }

    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    async fn new_token_cancel_order_transition<S: Signer<IdentityPublicKey>>(
        token_id: Identifier,
        owner_id: Identifier,
        data_contract_id: Identifier,
        token_contract_position: u16,
        order_id: Identifier,
        side: TokenOrderSide,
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
                BatchTransitionV1::new_token_cancel_order_transition(
                    token_id,
                    owner_id,
                    data_contract_id,
                    token_contract_position,
                    order_id,
                    side,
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
                method: "DocumentsBatchTransition::new_token_cancel_order_transition".to_string(),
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
