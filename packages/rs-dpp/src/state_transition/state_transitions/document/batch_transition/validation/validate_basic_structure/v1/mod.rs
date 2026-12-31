//! The same wire rules apply to witnessed batches and content with group digests.

use crate::consensus::basic::document::{
    BatchDocumentEraseError, BatchMintMissingRecipientError, DocumentTransitionsAreAbsentError,
    DuplicateDocumentTransitionsWithIdsError, MaxDocumentsTransitionsExceededError,
    MultipleBatchShieldedBundlesError, NonIncreasingBatchNonceError, NonceOutOfBoundsError,
};
use crate::consensus::basic::unsupported_version_error::UnsupportedVersionError;
use crate::consensus::basic::BasicError;
use crate::state_transition::batch_transition::batched_transition::{
    DocumentEraseTransition, DocumentIndexOnlyDeleteTransition,
};
use crate::state_transition::batch_transition::token_burn_from_pool_transition::TokenBurnFromPoolTransition;
use crate::state_transition::batch_transition::token_mint_to_pool_transition::TokenMintToPoolTransition;
use crate::state_transition::batch_transition::token_mint_transition::v0::v0_methods::TokenMintTransitionV0Methods;

use crate::identity::identity_nonce::MISSING_IDENTITY_REVISIONS_FILTER;
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::consensus::basic::token::InvalidTokenAmountError;
use crate::consensus::ConsensusError;
use crate::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;
use crate::state_transition::state_transitions::shielded::common_validation::{
    validate_actions_count, validate_anchor_not_zero, validate_encrypted_note_sizes,
    validate_proof_not_empty,
};
use crate::tokens::token_payment_info::v1::TokenShieldedPayment;
use crate::tokens::token_payment_info::TokenPaymentInfo;
use crate::state_transition::batch_transition::validation::find_duplicates_by_id::find_duplicates_by_id;
use crate::state_transition::batch_transition::BatchTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use crate::consensus::basic::group::GroupActionNotAllowedOnTransitionError;
use crate::consensus::basic::token::{InvalidActionIdError, InvalidTokenIdError};
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use crate::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use crate::state_transition::batch_transition::batched_transition::token_transition::{TokenTransition, TokenTransitionV0Methods};
use crate::state_transition::batch_transition::validation::validate_basic_structure::share_transitions::validate_share_transitions_structure;
use crate::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionTypeGetter;
use crate::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use crate::state_transition::batch_transition::token_config_update_transition::validate_structure::TokenConfigUpdateTransitionStructureValidation;
use crate::state_transition::batch_transition::token_destroy_frozen_funds_transition::validate_structure::TokenDestroyFrozenFundsTransitionStructureValidation;
use crate::state_transition::batch_transition::token_emergency_action_transition::validate_structure::TokenEmergencyActionTransitionStructureValidation;
use crate::state_transition::batch_transition::token_freeze_transition::validate_structure::TokenFreezeTransitionStructureValidation;
use crate::state_transition::batch_transition::token_mint_transition::validate_structure::TokenMintTransitionStructureValidation;
use crate::state_transition::batch_transition::token_claim_transition::validate_structure::TokenClaimTransitionStructureValidation;
use crate::state_transition::batch_transition::token_direct_purchase_transition::validate_structure::TokenDirectPurchaseTransitionStructureValidation;
use crate::state_transition::batch_transition::token_set_price_for_direct_purchase_transition::validate_structure::TokenSetPriceForDirectPurchaseTransitionStructureValidation;
use crate::state_transition::batch_transition::token_shield_transition::validate_structure::TokenShieldTransitionStructureValidation;
use crate::state_transition::batch_transition::token_mint_to_pool_transition::validate_structure::TokenMintToPoolTransitionStructureValidation;
use crate::state_transition::batch_transition::token_burn_from_pool_transition::validate_structure::TokenBurnFromPoolTransitionStructureValidation;
use crate::state_transition::batch_transition::token_claim_to_pool_transition::validate_structure::TokenClaimToPoolTransitionStructureValidation;
use crate::state_transition::batch_transition::token_direct_purchase_to_pool_transition::validate_structure::TokenDirectPurchaseToPoolTransitionStructureValidation;
use crate::state_transition::batch_transition::token_shielded_transfer_transition::validate_structure::TokenShieldedTransferTransitionStructureValidation;
use crate::state_transition::batch_transition::token_unshield_transition::validate_structure::TokenUnshieldTransitionStructureValidation;
use crate::state_transition::batch_transition::token_transfer_transition::validate_structure::TokenTransferTransitionStructureValidation;
use crate::state_transition::batch_transition::token_unfreeze_transition::validate_structure::TokenUnfreezeTransitionStructureValidation;
use crate::state_transition::state_transitions::document::batch_transition::batched_transition::document_transition::{DocumentTransition, DocumentTransitionV0Methods};
use crate::state_transition::state_transitions::document::batch_transition::batched_transition::token_burn_transition::validate_structure::TokenBurnTransitionStructureValidation;
use crate::state_transition::StateTransitionOwned;

impl BatchTransition {
    /// Check the wire count before any contract nonce reads. V0 can only carry one item.
    pub fn validate_batch_count_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), MaxDocumentsTransitionsExceededError> {
        let max = match self {
            Self::V0(_) => 1,
            Self::V1(_) => {
                platform_version
                    .system_limits
                    .max_transitions_in_documents_batch
            }
        };
        if self.transitions_len() > usize::from(max) {
            return Err(MaxDocumentsTransitionsExceededError::new(max));
        }
        Ok(())
    }

    /// Documents and tokens share a nonce sequence within each contract.
    /// Both callers have bounded the count to a u16 before checking the order.
    pub fn validate_batch_nonce_order_v1(&self) -> Result<(), NonIncreasingBatchNonceError> {
        if self.transitions_len() > 1 {
            let mut last = BTreeMap::new();
            for (index, item) in self.transitions_iter().enumerate() {
                let nonce = item.identity_contract_nonce();
                if last
                    .insert(item.data_contract_id(), nonce)
                    .is_some_and(|previous| nonce <= previous)
                {
                    return Err(NonIncreasingBatchNonceError::new(index as u16));
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_base_structure_v1(
        &self,
        group_actions_digests: Option<&BTreeMap<usize, [u8; 32]>>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        if let Err(error) = self.validate_batch_count_v1(platform_version) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                error.into(),
            ));
        }
        let result = match group_actions_digests {
            Some(digests) => self.validate_content_with_group_digests(digests, platform_version),
            None => self.validate_base_structure_v0(platform_version),
        }?;
        if !result.is_valid() || self.transitions_len() <= 1 {
            return Ok(result);
        }
        if let Err(error) = self.validate_batch_nonce_order_v1() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                error.into(),
            ));
        }
        let mut has_bundle = false;
        for (index, item) in self.transitions_iter().enumerate() {
            let index = index as u16;
            if item.shielded_actions().is_some() {
                if has_bundle {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        MultipleBatchShieldedBundlesError::new(index).into(),
                    ));
                }
                has_bundle = true;
            }
            match item {
                BatchedTransitionRef::Document(DocumentTransition::Erase(_)) => {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        BatchDocumentEraseError::new(index).into(),
                    ));
                }
                BatchedTransitionRef::Token(TokenTransition::Mint(mint))
                    if mint.issued_to_identity_id().is_none() =>
                {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        BatchMintMissingRecipientError::new(index).into(),
                    ));
                }
                _ => {}
            }
        }
        Ok(result)
    }

    /// A group proposal binds the original actions digest, including spend signatures.
    #[inline(always)]
    fn validate_content_with_group_digests(
        &self,
        group_actions_digests: &BTreeMap<usize, [u8; 32]>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        if self.transitions_are_empty() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DocumentTransitionsAreAbsentError::new().into(),
            ));
        }

        let transitions_len = self.transitions_len();

        if transitions_len > u16::MAX as usize
            || transitions_len as u16
                > platform_version
                    .system_limits
                    .max_transitions_in_documents_batch
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                MaxDocumentsTransitionsExceededError::new(
                    platform_version
                        .system_limits
                        .max_transitions_in_documents_batch,
                )
                .into(),
            ));
        }

        // Group transitions by contract ID
        let mut document_transitions_by_contracts: BTreeMap<Identifier, Vec<&DocumentTransition>> =
            BTreeMap::new();

        // Group transitions by contract ID
        let mut token_transitions: Vec<(usize, &TokenTransition)> = vec![];

        // The fee share items
        let mut share_transitions: Vec<&ShareTransition> = vec![];

        self.transitions_iter()
            .enumerate()
            .for_each(|(index, batch_transition)| match batch_transition {
                BatchedTransitionRef::Document(document_transition) => {
                    let contract_identifier = document_transition.data_contract_id();

                    match document_transitions_by_contracts.entry(contract_identifier) {
                        Entry::Vacant(vacant) => {
                            vacant.insert(vec![document_transition]);
                        }
                        Entry::Occupied(mut identifiers) => {
                            identifiers.get_mut().push(document_transition);
                        }
                    };
                }
                BatchedTransitionRef::Token(token_transition) => {
                    token_transitions.push((index, token_transition))
                }
                BatchedTransitionRef::Share(share_transition) => {
                    share_transitions.push(share_transition)
                }
            });

        let mut result = SimpleConsensusValidationResult::default();

        for transitions in document_transitions_by_contracts.values() {
            for transition in transitions {
                // We need to make sure that the identity contract nonce is within the allowed bounds
                // This means that it is stored on 40 bits
                if transition.identity_contract_nonce() & MISSING_IDENTITY_REVISIONS_FILTER > 0 {
                    result.add_error(BasicError::NonceOutOfBoundsError(
                        NonceOutOfBoundsError::new(transition.identity_contract_nonce()),
                    ));
                }

                // A shielded token payment (`TokenPaymentInfo::V1`) carries an Orchard spend
                // bundle: the same stateless checks the token pool transitions run. The amount
                // it pays is matched against the document type's token cost in the transformer.
                if let Some(TokenPaymentInfo::V1(payment_info)) =
                    transition.base().token_payment_info_ref()
                {
                    let payment_result = validate_shielded_token_payment_structure(
                        payment_info.shielded_payment(),
                        platform_version,
                    );
                    if !payment_result.is_valid() {
                        result.merge(payment_result);
                    }
                }

                // The indexOnlyDelete kind joined the wire at PV14. Old
                // software cannot decode it at all, so no historical block
                // can contain one — this check exists so that NEW software
                // agrees with old software while a pre-PV14 protocol
                // version is still active: without it, an indexOnly delete
                // submitted at PV13 would decode fine here while being
                // undecodable on 4.1 nodes.
                if let DocumentTransition::IndexOnlyDelete(index_only_delete) = transition {
                    let feature_version = match index_only_delete {
                        DocumentIndexOnlyDeleteTransition::V0(_) => 0,
                    };
                    match &platform_version
                        .dpp
                        .state_transition_serialization_versions
                        .document_index_only_delete_state_transition
                    {
                        None => {
                            // The kind does not exist at this protocol
                            // version; the empty supported range (min 1,
                            // max 0) states exactly that.
                            result.add_error(BasicError::UnsupportedVersionError(
                                UnsupportedVersionError::new(feature_version, 1, 0),
                            ));
                        }
                        Some(bounds) if !bounds.bounds.check_version(feature_version) => {
                            result.add_error(BasicError::UnsupportedVersionError(
                                UnsupportedVersionError::new(
                                    feature_version,
                                    bounds.bounds.min_version,
                                    bounds.bounds.max_version,
                                ),
                            ));
                        }
                        Some(_) => {}
                    }
                }

                // The erase kind joined the wire at protocol version 15. Old
                // software cannot decode it at all, so no historical block can
                // contain one; this check exists so that new software agrees
                // with old software while an earlier protocol version is still
                // active: without it, an erase submitted at protocol version 14
                // would decode fine here while being undecodable on nodes that
                // predate the kind.
                if let DocumentTransition::Erase(erase) = transition {
                    let feature_version = match erase {
                        DocumentEraseTransition::V0(_) => 0,
                    };
                    match &platform_version
                        .dpp
                        .state_transition_serialization_versions
                        .document_erase_state_transition
                    {
                        None => {
                            // The kind does not exist at this protocol
                            // version; the empty supported range (min 1,
                            // max 0) states exactly that.
                            result.add_error(BasicError::UnsupportedVersionError(
                                UnsupportedVersionError::new(feature_version, 1, 0),
                            ));
                        }
                        Some(bounds) if !bounds.bounds.check_version(feature_version) => {
                            result.add_error(BasicError::UnsupportedVersionError(
                                UnsupportedVersionError::new(
                                    feature_version,
                                    bounds.bounds.min_version,
                                    bounds.bounds.max_version,
                                ),
                            ));
                        }
                        Some(_) => {}
                    }
                }
            }

            // Make sure we don't have duplicate transitions
            let duplicate_transitions = find_duplicates_by_id(transitions, platform_version)?;

            if !duplicate_transitions.is_empty() {
                let references: Vec<(String, [u8; 32])> = duplicate_transitions
                    .into_iter()
                    .map(|transition| {
                        Ok((
                            transition.base().document_type_name().clone(),
                            transition.base().id().to_buffer(),
                        ))
                    })
                    .collect::<Result<Vec<(String, [u8; 32])>, anyhow::Error>>()?;

                result.add_error(BasicError::DuplicateDocumentTransitionsWithIdsError(
                    DuplicateDocumentTransitionsWithIdsError::new(references),
                ));
            }
        }

        for (index, transition) in token_transitions {
            // We need to make sure that the identity contract nonce is within the allowed bounds
            // This means that it is stored on 40 bits
            if transition.identity_contract_nonce() & MISSING_IDENTITY_REVISIONS_FILTER > 0 {
                result.add_error(BasicError::NonceOutOfBoundsError(
                    NonceOutOfBoundsError::new(transition.identity_contract_nonce()),
                ));
            }

            let transition_token_id = transition.base().token_id();
            let calculated_token_id = transition.base().calculate_token_id();

            // We need to verify that the token id is correct
            if transition_token_id != calculated_token_id {
                result.add_error(BasicError::InvalidTokenIdError(InvalidTokenIdError::new(
                    calculated_token_id,
                    transition_token_id,
                )));
            }

            let consensus_result = match transition {
                TokenTransition::Burn(burn_transition) => {
                    burn_transition.validate_structure(platform_version)?
                }
                TokenTransition::Mint(mint_transition) => {
                    mint_transition.validate_structure(platform_version)?
                }
                TokenTransition::Transfer(transfer_transition) => {
                    transfer_transition.validate_structure(self.owner_id(), platform_version)?
                }
                TokenTransition::Freeze(freeze_transition) => {
                    freeze_transition.validate_structure(platform_version)?
                }
                TokenTransition::Unfreeze(unfreeze_transition) => {
                    unfreeze_transition.validate_structure(platform_version)?
                }
                TokenTransition::DestroyFrozenFunds(destroy_frozen_funds_transition) => {
                    destroy_frozen_funds_transition.validate_structure(platform_version)?
                }
                TokenTransition::EmergencyAction(emergency_action_transition) => {
                    emergency_action_transition.validate_structure(platform_version)?
                }
                TokenTransition::ConfigUpdate(config_update_transition) => {
                    config_update_transition.validate_structure(platform_version)?
                }
                TokenTransition::Claim(release_transition) => {
                    release_transition.validate_structure(platform_version)?
                }
                TokenTransition::DirectPurchase(direct_purchase_transition) => {
                    direct_purchase_transition.validate_structure(platform_version)?
                }
                TokenTransition::SetPriceForDirectPurchase(
                    set_price_for_direct_purchase_transition,
                ) => {
                    set_price_for_direct_purchase_transition.validate_structure(platform_version)?
                }
                TokenTransition::Shield(shield_transition) => {
                    shield_transition.validate_structure(platform_version)?
                }
                TokenTransition::Unshield(unshield_transition) => {
                    unshield_transition.validate_structure(platform_version)?
                }
                TokenTransition::ShieldedTransfer(shielded_transfer_transition) => {
                    shielded_transfer_transition.validate_structure(platform_version)?
                }
                TokenTransition::MintToPool(mint_to_pool_transition) => {
                    mint_to_pool_transition.validate_structure(platform_version)?
                }
                TokenTransition::BurnFromPool(burn_from_pool_transition) => {
                    burn_from_pool_transition.validate_structure(platform_version)?
                }
                TokenTransition::ClaimToPool(claim_to_pool_transition) => {
                    claim_to_pool_transition.validate_structure(platform_version)?
                }
                TokenTransition::DirectPurchaseToPool(direct_purchase_to_pool_transition) => {
                    direct_purchase_to_pool_transition.validate_structure(platform_version)?
                }
            };

            if !consensus_result.is_valid() {
                return Ok(consensus_result);
            }

            // We need to verify that the action id given matches the expected action id
            // But only if we are the proposer
            if let Some(group_state_transition_info) = transition.base().using_group_info() {
                if group_state_transition_info.action_is_proposer {
                    let digest = || {
                        group_actions_digests.get(&index).ok_or_else(|| {
                            ProtocolError::CorruptedCodeExecution(
                                "missing actions digest for a group pool proposal".to_owned(),
                            )
                        })
                    };
                    let calculated_action_id = match transition {
                        TokenTransition::MintToPool(TokenMintToPoolTransition::V0(mint)) => {
                            Some(TokenMintToPoolTransition::calculate_action_id_with_fields(
                                transition_token_id.as_bytes(),
                                self.owner_id().as_bytes(),
                                transition.identity_contract_nonce(),
                                mint.amount,
                                digest()?,
                            ))
                        }
                        TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(burn)) => {
                            Some(
                                TokenBurnFromPoolTransition::calculate_action_id_with_fields(
                                    transition_token_id.as_bytes(),
                                    self.owner_id().as_bytes(),
                                    transition.identity_contract_nonce(),
                                    burn.amount,
                                    digest()?,
                                ),
                            )
                        }
                        _ => transition
                            .calculate_action_id(self.owner_id(), platform_version)
                            .transpose()?,
                    };
                    if let Some(calculated_action_id) = calculated_action_id {
                        if group_state_transition_info.action_id != calculated_action_id {
                            result.add_error(BasicError::InvalidActionIdError(
                                InvalidActionIdError::new(
                                    calculated_action_id,
                                    group_state_transition_info.action_id,
                                ),
                            ));
                        }
                    } else {
                        result.add_error(BasicError::GroupActionNotAllowedOnTransitionError(
                            GroupActionNotAllowedOnTransitionError::new(
                                transition.action_type().to_string(),
                            ),
                        ));
                    }
                } else if !transition.can_calculate_action_id() {
                    result.add_error(BasicError::GroupActionNotAllowedOnTransitionError(
                        GroupActionNotAllowedOnTransitionError::new(
                            transition.action_type().to_string(),
                        ),
                    ));
                }
            }
        }

        if result.is_valid() && !share_transitions.is_empty() {
            return validate_share_transitions_structure(
                &share_transitions,
                self.owner_id(),
                platform_version,
            );
        }

        Ok(result)
    }
}

/// The stateless checks of a document's shielded token payment bundle: a non-zero amount within
/// the token amount bound, a bounded action count, note sizes, a non-empty proof and a non-zero
/// anchor. The proof itself is verified against state, where its cost can be charged.
fn validate_shielded_token_payment_structure(
    payment: &TokenShieldedPayment,
    platform_version: &PlatformVersion,
) -> SimpleConsensusValidationResult {
    if payment.amount > MAX_DISTRIBUTION_PARAM || payment.amount == 0 {
        return SimpleConsensusValidationResult::new_with_error(ConsensusError::BasicError(
            BasicError::InvalidTokenAmountError(InvalidTokenAmountError::new(
                MAX_DISTRIBUTION_PARAM,
                payment.amount,
            )),
        ));
    }

    let result = validate_actions_count(
        &payment.actions,
        platform_version
            .system_limits
            .max_shielded_transition_actions,
    );
    if !result.is_valid() {
        return result;
    }

    let result = validate_encrypted_note_sizes(&payment.actions);
    if !result.is_valid() {
        return result;
    }

    let result = validate_proof_not_empty(&payment.proof);
    if !result.is_valid() {
        return result;
    }

    validate_anchor_not_zero(&payment.anchor)
}
