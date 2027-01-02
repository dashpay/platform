use super::signature::ContractBoundedKeyNonBatchErrorWasm;
use super::signature::ContractBoundedKeyOutOfBoundsErrorWasm;
use crate::errors::consensus::basic::identity::ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationErrorWasm;
use crate::errors::consensus::basic::{
    IncompatibleProtocolVersionErrorWasm, InvalidIdentifierErrorWasm,
    InvalidSignaturePublicKeyPurposeErrorWasm, JsonSchemaErrorWasm,
    UnsupportedProtocolVersionErrorWasm, UnsupportedVersionErrorWasm,
};
use dpp::consensus::ConsensusError as DPPConsensusError;

use crate::errors::consensus::basic::identity::{
    DuplicatedIdentityPublicKeyErrorWasm, DuplicatedIdentityPublicKeyIdErrorWasm,
    IdentityAssetLockProofLockedTransactionMismatchErrorWasm,
    IdentityAssetLockStateTransitionReplayErrorWasm,
    IdentityAssetLockTransactionIsNotFoundErrorWasm,
    IdentityAssetLockTransactionOutPointAlreadyExistsErrorWasm,
    IdentityAssetLockTransactionOutPointNotEnoughBalanceErrorWasm,
    IdentityAssetLockTransactionOutputNotFoundErrorWasm,
    IdentityAssetLockTransactionTooManyInputsErrorWasm, IdentityCreditTransferToSelfErrorWasm,
    IdentityInsufficientBalanceErrorWasm, InvalidAssetLockProofCoreChainHeightErrorWasm,
    InvalidAssetLockProofTransactionHeightErrorWasm,
    InvalidAssetLockTransactionOutputReturnSizeErrorWasm,
    InvalidCreditWithdrawalTransitionCoreFeeErrorWasm,
    InvalidCreditWithdrawalTransitionOutputScriptErrorWasm,
    InvalidIdentityAssetLockProofChainLockValidationErrorWasm,
    InvalidIdentityAssetLockTransactionErrorWasm,
    InvalidIdentityAssetLockTransactionOutputErrorWasm,
    InvalidIdentityCreditTransferAmountErrorWasm, InvalidIdentityKeySignatureErrorWasm,
    InvalidIdentityPublicKeyDataErrorWasm, InvalidIdentityPublicKeySecurityLevelErrorWasm,
    InvalidInstantAssetLockProofErrorWasm, InvalidInstantAssetLockProofSignatureErrorWasm,
    MissingMasterPublicKeyErrorWasm, NotImplementedCreditWithdrawalTransitionPoolingErrorWasm,
};

use crate::errors::consensus::state::identity::{
    DuplicatedIdentityPublicKeyIdStateErrorWasm, DuplicatedIdentityPublicKeyStateErrorWasm,
    InvalidIdentityNonceErrorWasm, MissingIdentityPublicKeyIdsErrorWasm,
};
use dpp::consensus::basic::decode::VersionError;
use dpp::consensus::basic::BasicError::{
    ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError,
    DuplicatedIdentityPublicKeyBasicError, DuplicatedIdentityPublicKeyIdBasicError,
    IdentityAssetLockProofLockedTransactionMismatchError,
    IdentityAssetLockStateTransitionReplayError, IdentityAssetLockTransactionIsNotFoundError,
    IdentityAssetLockTransactionOutPointAlreadyConsumedError,
    IdentityAssetLockTransactionOutPointNotEnoughBalanceError,
    IdentityAssetLockTransactionOutputNotFoundError,
    IdentityAssetLockTransactionTooManyInputsError, IncompatibleProtocolVersionError,
    IncompatibleRe2PatternError, InvalidAssetLockProofCoreChainHeightError,
    InvalidAssetLockProofTransactionHeightError, InvalidAssetLockTransactionOutputReturnSizeError,
    InvalidCreditWithdrawalTransitionCoreFeeError,
    InvalidCreditWithdrawalTransitionOutputScriptError,
    InvalidIdentityAssetLockProofChainLockValidationError,
    InvalidIdentityAssetLockTransactionError, InvalidIdentityAssetLockTransactionOutputError,
    InvalidIdentityCreditTransferAmountError, InvalidIdentityPublicKeyDataError,
    InvalidIdentityPublicKeySecurityLevelError, InvalidInstantAssetLockProofError,
    InvalidInstantAssetLockProofSignatureError, MissingMasterPublicKeyError,
    NotImplementedCreditWithdrawalTransitionPoolingError, ProtocolVersionParsingError,
    UnsupportedProtocolVersionError, UnsupportedVersionError,
};
use dpp::consensus::basic::{BasicError, UnsupportedFeatureError};
use dpp::consensus::fee::fee_error::FeeError;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;

use dpp::consensus::state::data_trigger::DataTriggerError::{
  DataTriggerConditionError, DataTriggerExecutionError, DataTriggerInvalidResultError,
};
use wasm_bindgen::{JsError, JsValue};
use dpp::consensus::basic::data_contract::{ContestedUniqueIndexOnMutableDocumentTypeError, InvalidDocumentTypeDefinitionError, DataContractCompiledMaxSizeExceededError, DataContractExpandedDefinitionsSizeExceededError, DataContractMaxSerializedSizeExceededError, ContestedUniqueIndexWithUniqueIndexError, DataContractInvalidRequiredFieldsUpdateError, DataContractTokenConfigurationUpdateError, DecimalsOverLimitError, DuplicateKeywordsError, GroupExceedsMaxMembersError, GroupHasTooFewMembersError, GroupMemberHasPowerOfZeroError, GroupMemberHasPowerOverLimitError, GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError, GroupPositionDoesNotExistError, GroupRequiredPowerIsInvalidError, GroupTotalPowerLessThanRequiredError, InvalidDescriptionLengthError, InvalidDocumentTypeRequiredSecurityLevelError, InvalidKeywordCharacterError, InvalidKeywordLengthError, InvalidTokenBaseSupplyError, InvalidTokenDistributionFunctionDivideByZeroError, InvalidTokenDistributionFunctionIncoherenceError, InvalidTokenDistributionFunctionInvalidParameterError, InvalidTokenDistributionFunctionInvalidParameterTupleError, InvalidTokenLanguageCodeError, InvalidTokenNameCharacterError, InvalidTokenNameLengthError, MainGroupIsNotDefinedError, NewTokensDestinationIdentityOptionRequiredError, NonContiguousContractGroupPositionsError, NonContiguousContractTokenPositionsError, PreProgrammedDistributionAmountOverLimitError, NonTransferableTokenPaymentMustBurnError, NonTransferableTokenShieldedPoolError, NonTransferableTokenTradeableError, RedundantDocumentPaidForByTokenWithContractId, TokenPaymentByBurningOnlyAllowedOnInternalTokenError, TokenShieldedPoolIncompatibleRulesError, TooManyKeywordsError, UnknownDocumentActionTokenEffectError, UnknownDocumentCreationRestrictionModeError, UnknownGasFeesPaidByError, UnknownSecurityLevelError, UnknownStorageKeyRequirementsError, UnknownTradeModeError, UnknownTransferableTypeError};
use dpp::consensus::basic::document::{ContestedDocumentsTemporarilyNotAllowedError, DocumentCreationNotAllowedError, DocumentFieldMaxSizeExceededError, DocumentGeneratedPropertiesTooLargeError, DocumentPatternMatchFeeLimitExceededError, DocumentPropertyConstraintViolatedError, DocumentPropertyMaxBytesExceededError, DocumentPropertyNotDistinctError, DocumentPropertyNotGeneratedError, DocumentReferencePreimageInvalidError, DocumentTypePrivateError, InvalidEncryptedPropertyShapeError, MaxDocumentsTransitionsExceededError, MissingPositionsInDocumentTypePropertiesError};
use dpp::consensus::basic::group::GroupActionNotAllowedOnTransitionError;
use dpp::consensus::basic::identity::{DataContractBoundsNotPresentError, DisablingKeyIdAlsoBeingAddedInSameTransitionError, InvalidIdentityCreditWithdrawalTransitionAmountError, InvalidIdentityUpdateTransitionDisableKeysError, InvalidIdentityUpdateTransitionEmptyError, InvalidKeyPurposeForContractBoundsError, TooManyMasterPublicKeyError, WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError};
use dpp::consensus::basic::overflow_error::OverflowError;
use dpp::consensus::basic::token::{ChoosingTokenMintRecipientNotAllowedError, ContractHasNoTokensError, DestinationIdentityForTokenMintingNotSetError, InvalidActionIdError, InvalidTokenAmountError, InvalidTokenConfigUpdateNoChangeError, InvalidTokenIdError, InvalidTokenNoteTooBigError, InvalidTokenPositionError, MissingDefaultLocalizationError, TokenNoteOnlyAllowedWhenProposerError, TokenPricingScheduleEmptyError, TokenTransferToOurselfError, InvalidTokenDistributionTimeIntervalNotMinuteAlignedError, InvalidTokenDistributionTimeIntervalTooShortError, InvalidTokenDistributionBlockIntervalTooShortError, InvalidTokenDistributionEpochIntervalTooShortError, InvalidTokenOncePerIdentityDistributionAmountError};
use dpp::consensus::state::data_contract::data_contract_not_found_error::DataContractNotFoundError;
use dpp::consensus::state::data_contract::data_contract_update_action_not_allowed_error::DataContractUpdateActionNotAllowedError;
use dpp::consensus::state::data_contract::document_type_update_error::DocumentTypeUpdateError;
use dpp::consensus::state::document::document_contest_currently_locked_error::DocumentContestCurrentlyLockedError;
use dpp::consensus::state::document::document_contest_document_with_same_id_already_present_error::DocumentContestDocumentWithSameIdAlreadyPresentError;
use dpp::consensus::state::document::document_contest_identity_already_contestant::DocumentContestIdentityAlreadyContestantError;
use dpp::consensus::state::document::document_contest_maximum_contenders_reached_error::DocumentContestMaximumContendersReachedError;
use dpp::consensus::state::document::referenced_document_requirement_not_met_error::ReferencedDocumentRequirementNotMetError;
use dpp::consensus::state::document::referenced_document_removed_error::ReferencedDocumentRemovedError;
use dpp::consensus::state::document::referenced_document_type_moderated_error::ReferencedDocumentTypeModeratedError;
use dpp::consensus::state::document::referenced_document_type_index_only_error::ReferencedDocumentTypeIndexOnlyError;
use dpp::consensus::state::document::document_references_too_many_contracts_error::DocumentReferencesTooManyContractsError;
use dpp::consensus::state::document::referenced_document_type_private_error::ReferencedDocumentTypePrivateError;
use dpp::consensus::state::document::referenced_document_type_requirement_not_met_error::ReferencedDocumentTypeRequirementNotMetError;
use dpp::consensus::state::document::document_type_not_private_error::DocumentTypeNotPrivateError;
use dpp::consensus::state::document::document_sum_overflow_error::DocumentSumOverflowError;
use dpp::consensus::state::document::private_document_bucket_not_found_error::PrivateDocumentBucketNotFoundError;
use dpp::consensus::state::document::document_action_not_permitted_error::DocumentActionNotPermittedError;
use dpp::consensus::state::document::private_document_entry_size_mismatch_error::PrivateDocumentEntrySizeMismatchError;
use dpp::consensus::basic::document::{
    BatchDocumentEraseError, BatchMintMissingRecipientError, MultipleBatchShieldedBundlesError,
    NonIncreasingBatchNonceError,
    DuplicatePrivateDocumentEntryError, DuplicatePrivateDocumentTargetError,
    InvalidPrivateDocumentEntryCountError, InvalidPrivateDocumentTargetCountError,
    InvalidPrivateDocumentEntrySizeError,
};
use dpp::consensus::state::document::document_delete_constraint_violated_error::DocumentDeleteConstraintViolatedError;
use dpp::consensus::state::document::referenced_document_rule_read_invalid_error::ReferencedDocumentRuleReadInvalidError;
use dpp::consensus::state::document::referenced_document_preceded_error::ReferencedDocumentPrecededError;
use dpp::consensus::state::document::referenced_document_type_not_moderated_error::ReferencedDocumentTypeNotModeratedError;
use dpp::consensus::state::document::document_contest_index_mismatch_error::DocumentContestIndexMismatchError;
use dpp::consensus::state::document::document_contest_not_joinable_error::DocumentContestNotJoinableError;
use dpp::consensus::state::document::document_contest_not_paid_for_error::DocumentContestNotPaidForError;
use dpp::consensus::state::document::document_contest_not_required_error::DocumentContestNotRequiredError;
use dpp::consensus::state::document::document_incorrect_purchase_price_error::DocumentIncorrectPurchasePriceError;
use dpp::consensus::state::document::document_not_for_sale_error::DocumentNotForSaleError;
use dpp::consensus::basic::contract_group::{
    ContractGroupMemberNotInContractError, ContractGroupMembershipsOverLimitError,
    DuplicateContractGroupMembershipError,
    InvalidContractGroupDescriptionLengthError, InvalidContractGroupNameLengthError,
    InvalidContractGroupAdminsError, RedundantContractGroupMembershipError,
};
use dpp::consensus::basic::contract_moderation::{
    ContractModerationReasonTooLongError, InvalidContractModerationDocumentFieldsError,
    InvalidContractModerationReasonDocumentsError, ContractModerationSelfTargetError,
    DocumentActionFeesWithoutModerationError,
    FeeSharePurchaseFromOurselfError, FeeShareTransferToOurselfError,
    InvalidContractFeeSharesError, InvalidContractModerationConfigError,
    InvalidFeeShareAgreedPriceError, InvalidFeeShareAmountError, InvalidFeeSharePriceError,
};
use dpp::consensus::basic::moderation_charter::{
    ModerationCharterMalformedFieldError, ModerationCharterRewardSplitNotOneHundredError,
};
use dpp::consensus::state::contract_moderation::{
    ContractFeeClaimNotAllowedError, ContractFeesAlreadyClaimedThisEpochError,
    ContractFeesNothingToClaimError, ContractModeratedDocumentTypeNotYetUsableError,
    ContractModerationAbilityNotGrantedError, ContractModerationTeamNotSeatedError,
    DocumentNotSettledError, DocumentTypeNotDeletableOnceSettledError,
    ModerationCharterAddedModeratorLimitReachedError, ModerationReasonNotListedError,
    ContractTeamActionAlreadyCompletedError, ContractTeamActionAlreadySignedError,
    ContractTeamActionDocumentChangedError, ContractTeamActionDoesNotExistError,
    ContractTeamMemberAddedAfterDocumentError,
    SettledDeletionNotRestorableError,
    ContractModerationNotEnabledError, ContractModerationTargetNotAllowedError,
    ContractModerationCounterpartyBarredError, ContractModerationTargetNotFoundError,
    ContractModeratorIdentityNotFoundError, ContractFeeShareIdentityNotFoundError,
    ContractFeeSharesLockedError, ContractFeeSharesNotDeclaredError,
    FeeShareHoldingInsufficientError, FeeSharesNotReleasedError,
    FeeShareOfferInsufficientError, FeeShareOfferNotFoundError, FeeSharePurchasePriceTooLowError,
    ContractSuspensionNotInFutureError,
    ContractUserAlreadyBannedError, ContractUserBannedError, ContractUserNotBannedError,
    ContractUserNotSuspendedError, ContractUserNotWarnedError, ContractUserSuspendedError,
    ContractUserWarningLimitReachedError, ContractDocumentAlreadyRestoredError,
    ContractDocumentRemovalNotFoundError, DocumentFieldNotChangeableByModeratorsError,
    DocumentModerationWindowElapsedError, DocumentModeratorFieldNotWritableError,
    DocumentRestoreHashMismatchError, DocumentRestoreWindowElapsedError,
    DocumentTypeNotDeletableByModeratorsError, IdentityNotContractModeratorError,
};
use dpp::consensus::state::contract_group::{
    ContractGroupAdminNotFoundError, ContractGroupAlreadyExistsError, ContractGroupNotFoundError,
    IdentityNotContractGroupOwnerOrAdminError,
};
use dpp::consensus::state::group::{GroupActionAlreadyCompletedError, GroupActionAlreadySignedByIdentityError, GroupActionDoesNotExistError, IdentityMemberOfGroupNotFoundError, IdentityNotMemberOfGroupError, ModificationOfGroupActionMainParametersNotPermittedError};
use dpp::consensus::state::identity::identity_for_token_configuration_not_found_error::IdentityInTokenConfigurationNotFoundError;
use dpp::consensus::state::identity::identity_public_key_already_exists_for_unique_contract_bounds_error::IdentityPublicKeyAlreadyExistsForUniqueContractBoundsError;
use dpp::consensus::basic::identity::{
    ClassicalIdentityPublicKeyNotAllowedError, IdentityKeyLimitsUpdateEmptyError,
    IdentityPublicKeyLimitsNotAllowedError,
    IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError,
    IdentityPublicKeyTypeNotAllowedForMasterError, IdentityPublicKeyTypeNotAllowedForPurposeError,
    InvalidIdentityPublicKeyBudgetError,
    TemporaryIdentityPublicKeyBudgetError,
};
use dpp::consensus::signature::{
    BasicECDSAP384Error, BasicMLDSA44Error, BasicMLDSAECDSAP384Error, BasicMLDSAError,
    BasicSLHDSAError,
    PublicKeyBudgetExhaustedError,
    PublicKeyExpiredError,
    PublicKeyWithLimitsCannotSignDataContractTransitionError,
    PublicKeyWithLimitsCannotUpdateKeyLimitsError,
};
use dpp::consensus::state::identity::identity_public_key_already_expired_error::IdentityPublicKeyAlreadyExpiredError;
use dpp::consensus::state::identity::identity_public_key_limit_not_raised_error::IdentityPublicKeyLimitNotRaisedError;
use dpp::consensus::state::identity::identity_public_key_limit_not_set_error::IdentityPublicKeyLimitNotSetError;
use dpp::consensus::state::identity::identity_public_key_budget_exceeded_error::IdentityPublicKeyBudgetExceededError;
use dpp::consensus::state::identity::identity_to_freeze_does_not_exist_error::IdentityToFreezeDoesNotExistError;
use dpp::consensus::state::identity::master_public_key_update_error::MasterPublicKeyUpdateError;
use dpp::consensus::state::identity::missing_transfer_key_error::MissingTransferKeyError;
use dpp::consensus::state::identity::no_transfer_key_for_core_withdrawal_available_error::NoTransferKeyForCoreWithdrawalAvailableError;
use dpp::consensus::state::identity::RecipientIdentityDoesNotExistError;
use dpp::consensus::state::prefunded_specialized_balances::prefunded_specialized_balance_insufficient_error::PrefundedSpecializedBalanceInsufficientError;
use dpp::consensus::state::prefunded_specialized_balances::prefunded_specialized_balance_not_found_error::PrefundedSpecializedBalanceNotFoundError;
use dpp::consensus::state::token::{TokenClaimToPoolAmountMismatchError, IdentityDoesNotHaveEnoughTokenBalanceError, IdentityTokenAccountNotFrozenError, IdentityTokenAccountFrozenError, TokenIsPausedError, IdentityTokenAccountAlreadyFrozenError, UnauthorizedTokenActionError, TokenSettingMaxSupplyToLessThanCurrentSupplyError, TokenMintPastMaxSupplyError, NewTokensDestinationIdentityDoesNotExistError, NewAuthorizedActionTakerIdentityDoesNotExistError, NewAuthorizedActionTakerGroupDoesNotExistError, NewAuthorizedActionTakerMainGroupNotSetError, InvalidGroupPositionError, TokenAlreadyPausedError, TokenNotPausedError, InvalidTokenClaimPropertyMismatch, InvalidTokenClaimNoCurrentRewards, InvalidTokenClaimWrongClaimant, TokenTransferRecipientIdentityNotExistError, PreProgrammedDistributionTimestampInPastError, IdentityHasNotAgreedToPayRequiredTokenAmountError, RequiredTokenPaymentInfoNotSetError, IdentityTryingToPayWithWrongTokenError, TokenDirectPurchaseUserPriceTooLow, TokenAmountUnderMinimumSaleAmount, TokenNotForDirectSale, InvalidTokenPositionStateError, TokenOncePerIdentityDistributionAlreadyClaimedError, TokenShieldedPoolNotEnabledError, TokenShieldedPaymentAmountMismatchError, TokenShieldedPaymentNotRequiredError, TokenNotTransferableError, GasFeesPaidByNotAllowedError, InconsistentGasFeesPaidByInBatchError};
use dpp::consensus::state::address_funds::{AddressDoesNotExistError, AddressInvalidNonceError, AddressNotEnoughFundsError, AddressesNotEnoughFundsError};
use dpp::consensus::state::document::referenced_document_type_deletable_error::ReferencedDocumentTypeDeletableError;
use dpp::consensus::state::document::referenced_document_type_not_deletable_error::ReferencedDocumentTypeNotDeletableError;
use dpp::consensus::state::document::referenced_identity_key_disabled_error::ReferencedIdentityKeyDisabledError;
use dpp::consensus::state::document::referenced_identity_key_not_found_error::ReferencedIdentityKeyNotFoundError;
use dpp::consensus::state::document::referenced_document_property_agreement_invalid_error::ReferencedDocumentPropertyAgreementInvalidError;
use dpp::consensus::state::document::referenced_document_property_mismatch_error::ReferencedDocumentPropertyMismatchError;
use dpp::consensus::state::document::document_immutable_property_changed_error::DocumentImmutablePropertyChangedError;
use dpp::consensus::state::identity::gas_sponsor_insufficient_balance_error::GasSponsorInsufficientBalanceError;
use dpp::consensus::state::identity::temporary_identity_public_key_limit_exceeded_error::TemporaryIdentityPublicKeyLimitExceededError;
use dpp::consensus::state::document::document_action_fee_agreement_mismatch_error::DocumentActionFeeAgreementMismatchError;
use dpp::consensus::state::document::document_action_fee_moderators_share_mismatch_error::DocumentActionFeeModeratorsShareMismatchError;
use dpp::consensus::state::document::document_expired_error::DocumentExpiredError;
use dpp::consensus::state::document::document_action_fee_agreement_not_set_error::DocumentActionFeeAgreementNotSetError;
use dpp::consensus::state::document::document_action_fee_multiplier_not_tolerated_error::DocumentActionFeeMultiplierNotToleratedError;
use dpp::consensus::state::document::referenced_key_id_property_invalid_error::ReferencedKeyIdPropertyInvalidError;
use dpp::consensus::state::document::referenced_document_type_not_found_error::ReferencedDocumentTypeNotFoundError;
use dpp::consensus::state::shielded::insufficient_pool_notes_error::InsufficientPoolNotesError;
use dpp::consensus::state::shielded::insufficient_shielded_fee_error::InsufficientShieldedFeeError;
use dpp::consensus::state::shielded::invalid_anchor_error::InvalidAnchorError;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::shielded::nullifier_already_spent_error::NullifierAlreadySpentError;
use dpp::consensus::basic::state_transition::{DeprecatedPlatformAddressTypeError, StateTransitionNotActiveError, TransitionOverMaxInputsError, TransitionOverMaxOutputsError, InputWitnessCountMismatchError, TransitionNoInputsError, TransitionNoOutputsError, FeeStrategyEmptyError, FeeStrategyDuplicateError, FeeStrategyIndexOutOfBoundsError, FeeStrategyTooManyStepsError, InputBelowMinimumError, OutputBelowMinimumError, InputOutputBalanceMismatchError, OutputsNotGreaterThanInputsError, WithdrawalBalanceMismatchError, InsufficientFundingAmountError, InputsNotLessThanOutputsError, OutputAddressAlsoInputError, InvalidRemainderOutputCountError, WithdrawalBelowMinAmountError, ShieldedNoActionsError, ShieldedTooManyActionsError, ShieldedEmptyProofError, ShieldedZeroAnchorError, ShieldedInvalidValueBalanceError, ShieldedEncryptedNoteSizeMismatchError, ShieldedImplicitFeeCapExceededError, ShieldedInvalidDenominationError};
use dpp::consensus::state::document::referenced_contract_requirement_not_met_error::ReferencedContractRequirementNotMetError;
use dpp::consensus::state::document::referenced_identity_key_requirement_not_met_error::ReferencedIdentityKeyRequirementNotMetError;
use dpp::consensus::state::document::referenced_document_lookup_invalid_error::ReferencedDocumentLookupInvalidError;
use dpp::consensus::state::document::referenced_document_list_invalid_error::ReferencedDocumentListInvalidError;
use dpp::consensus::state::voting::masternode_incorrect_voter_identity_id_error::MasternodeIncorrectVoterIdentityIdError;
use dpp::consensus::state::voting::masternode_incorrect_voting_address_error::MasternodeIncorrectVotingAddressError;
use dpp::consensus::state::voting::masternode_not_found_error::MasternodeNotFoundError;
use dpp::consensus::state::voting::masternode_vote_already_present_error::MasternodeVoteAlreadyPresentError;
use dpp::consensus::state::voting::masternode_voted_too_many_times::MasternodeVotedTooManyTimesError;
use dpp::consensus::state::voting::vote_poll_not_available_for_voting_error::VotePollNotAvailableForVotingError;
use dpp::consensus::state::voting::vote_choice_not_allowed_for_vote_poll_error::VoteChoiceNotAllowedForVotePollError;
use dpp::consensus::state::voting::vote_poll_not_found_error::VotePollNotFoundError;
use dpp::consensus::state::voting::yes_no_vote_poll_not_available_for_voting_error::YesNoVotePollNotAvailableForVotingError;
use dpp::consensus::state::decision_proposal::DecisionProposalEndDateOutOfRangeError;
use dpp::consensus::state::emergency_switch::state_transition_refused_by_emergency_switch_error::StateTransitionRefusedByEmergencySwitchError;
use dpp::consensus::state::emergency_switch::emergency_switch_does_not_exist_error::EmergencySwitchDoesNotExistError;
use dpp::consensus::state::emergency_switch::emergency_switch_voter_not_evonode_error::EmergencySwitchVoterNotEvonodeError;
use dpp::consensus::state::emergency_switch::emergency_switch_flip_unchanged_error::EmergencySwitchFlipUnchangedError;
use dpp::consensus::state::emergency_switch::emergency_switch_flip_change_limit_reached_error::EmergencySwitchFlipChangeLimitReachedError;
use dpp::consensus::state::emergency_switch::emergency_switch_flip_withdrawal_while_paused_error::EmergencySwitchFlipWithdrawalWhilePausedError;
use dpp::consensus::state::emergency_switch::emergency_switch_already_off_error::EmergencySwitchAlreadyOffError;
use dpp::consensus::basic::smart_contract::{InvalidSmartContractManifestError, InvalidSmartContractModuleError, InvalidSmartContractTransitionError};
use dpp::consensus::state::smart_contract::{ContractBucketBalanceTooLowError, ContractCallFailedError, ContractDepositNotAcceptedError, ContractHasNoCodeError, ContractJobCancelNotAllowedError, ContractJobNotFoundError, ContractManagementNotAllowedError, ContractMethodNotCallableError, ContractModuleNotStoredError, ContractPendingVersionMismatchError, ContractPollNotFoundError, ContractPollVoterNotEvonodeError, ContractVersionNotCallableError, ContractVersionNotFoundError, ContractVersionStatusUnchangedError, ContractVoteChangeLimitReachedError, ContractVoteUnchangedError, DocumentRefusedByContractError, SmartContractStoppedError};
use dpp::consensus::state::withdrawal::large_withdrawal_total_credits_too_low_error::LargeWithdrawalTotalCreditsTooLowError;
use dpp::consensus::basic::decision_proposal::{
    DecisionProposalFundMismatchError, InvalidDecisionProposalRuleError,
};

use crate::errors::consensus::basic::data_contract::{
    DataContractErrorWasm, DataContractHaveNewUniqueIndexErrorWasm,
    DataContractImmutablePropertiesUpdateErrorWasm,
    DataContractInvalidIndexDefinitionUpdateErrorWasm, DataContractUniqueIndicesChangedErrorWasm,
    IncompatibleDataContractSchemaErrorWasm, IncompatibleDocumentTypeSchemaErrorWasm,
    InvalidDataContractIdErrorWasm, InvalidDocumentTypeNameErrorWasm,
};
use crate::errors::consensus::basic::document::{
    DocumentTransitionsAreAbsentErrorWasm, DuplicateDocumentTransitionsWithIdsErrorWasm,
    DuplicateDocumentTransitionsWithIndicesErrorWasm, IdentityContractNonceOutOfBoundsErrorWasm,
    InvalidDocumentTransitionActionErrorWasm, InvalidDocumentTransitionIdErrorWasm,
    MissingDataContractIdErrorWasm, MissingDocumentTypeErrorWasm,
};
use crate::errors::consensus::basic::state_transition::{
    InvalidStateTransitionTypeErrorWasm, MissingStateTransitionTypeErrorWasm,
    StateTransitionMaxSizeExceededErrorWasm,
};
use crate::errors::consensus::signature::{
    BasicBLSErrorWasm, BasicECDSAErrorWasm, IdentityNotFoundErrorWasm,
    SignatureShouldNotBePresentErrorWasm, UncompressedPublicKeyNotAllowedErrorWasm,
};
use crate::errors::consensus::state::data_contract::data_trigger::{
    DataTriggerConditionErrorWasm, DataTriggerExecutionErrorWasm, DataTriggerInvalidResultErrorWasm,
};
use crate::errors::consensus::state::data_contract::{
    DataContractAlreadyPresentErrorWasm, DataContractConfigUpdateErrorWasm,
    DataContractIsReadonlyErrorWasm, DataContractUpdatePermissionErrorWasm,
};
use crate::errors::consensus::state::document::{
    DocumentAlreadyPresentErrorWasm, DocumentNotFoundErrorWasm, DocumentOwnerIdMismatchErrorWasm,
    DocumentTimestampWindowViolationErrorWasm, DocumentTimestampsMismatchErrorWasm,
    DuplicateUniqueIndexErrorWasm, InvalidDocumentRevisionErrorWasm,
    ReferencedEntityNotFoundErrorWasm,
};
use crate::errors::consensus::state::identity::{
    IdentityAlreadyExistsErrorWasm, IdentityPublicKeyIsDisabledErrorWasm,
    IdentityPublicKeyIsReadOnlyErrorWasm, InvalidIdentityPublicKeyIdErrorWasm,
    InvalidIdentityRevisionErrorWasm, MaxIdentityPublicKeyLimitReachedErrorWasm,
};

use crate::errors::consensus::basic::data_contract::{
    DataContractMaxDepthExceedErrorWasm, DuplicateIndexErrorWasm, DuplicateIndexNameErrorWasm,
    IncompatibleRe2PatternErrorWasm, InvalidCompoundIndexErrorWasm,
    InvalidDataContractVersionErrorWasm, InvalidIndexPropertyTypeErrorWasm,
    InvalidIndexedPropertyConstraintErrorWasm, InvalidJsonSchemaRefErrorWasm,
    SystemPropertyIndexAlreadyPresentErrorWasm, UndefinedIndexPropertyErrorWasm,
    UniqueIndicesLimitReachedErrorWasm,
};
use crate::errors::consensus::basic::decode::{
    ProtocolVersionParsingErrorWasm, SerializedObjectParsingErrorWasm,
};
use crate::errors::consensus::basic::document::{
    DataContractNotPresentErrorWasm, InconsistentCompoundIndexDataErrorWasm,
    InvalidDocumentTypeErrorWasm, MissingDocumentTransitionActionErrorWasm,
    MissingDocumentTransitionTypeErrorWasm,
};
use crate::errors::consensus::basic::identity::{
    InvalidIdentityPublicKeyTypeErrorWasm, MissingPublicKeyErrorWasm,
};
use crate::errors::consensus::basic::{
    InvalidSignaturePublicKeySecurityLevelErrorWasm, InvalidStateTransitionSignatureErrorWasm,
    JsonSchemaCompilationErrorWasm, PublicKeyIsDisabledErrorWasm,
    PublicKeySecurityLevelNotMetErrorWasm, WrongPublicKeyPurposeErrorWasm,
};
use crate::errors::consensus::fee::BalanceIsNotEnoughErrorWasm;

use crate::errors::consensus::value_error::ValueErrorWasm;
use crate::generic_consensus_error;

use super::state::document::DocumentTimestampsAreEqualErrorWasm;

pub fn from_consensus_error_ref(e: &DPPConsensusError) -> JsValue {
    match e {
        DPPConsensusError::FeeError(e) => match e {
            FeeError::BalanceIsNotEnoughError(e) => BalanceIsNotEnoughErrorWasm::from(e).into(),
        },
        DPPConsensusError::SignatureError(e) => from_signature_error(e),
        DPPConsensusError::StateError(state_error) => from_state_error(state_error),
        DPPConsensusError::BasicError(basic_error) => from_basic_error(basic_error),
        DPPConsensusError::DefaultError => JsError::new("DefaultError").into(),
        #[cfg(test)]
        #[allow(unreachable_patterns)]
        e => JsError::new(&format!("unsupported error: {:?}", e)).into(),
    }
}

pub fn from_state_error(state_error: &StateError) -> JsValue {
    match state_error {
        StateError::DuplicatedIdentityPublicKeyIdStateError(e) => {
            DuplicatedIdentityPublicKeyIdStateErrorWasm::from(e).into()
        }
        StateError::DuplicatedIdentityPublicKeyStateError(e) => {
            DuplicatedIdentityPublicKeyStateErrorWasm::from(e).into()
        }
        StateError::DocumentAlreadyPresentError(e) => {
            DocumentAlreadyPresentErrorWasm::from(e).into()
        }
        StateError::DataContractAlreadyPresentError(e) => {
            DataContractAlreadyPresentErrorWasm::from(e).into()
        }
        StateError::DocumentNotFoundError(e) => DocumentNotFoundErrorWasm::from(e).into(),
        StateError::DocumentOwnerIdMismatchError(e) => {
            DocumentOwnerIdMismatchErrorWasm::from(e).into()
        }
        StateError::DocumentTimestampsMismatchError(e) => {
            DocumentTimestampsMismatchErrorWasm::from(e).into()
        }
        StateError::DocumentTimestampWindowViolationError(e) => {
            DocumentTimestampWindowViolationErrorWasm::from(e).into()
        }
        StateError::DuplicateUniqueIndexError(e) => DuplicateUniqueIndexErrorWasm::from(e).into(),
        StateError::InvalidDocumentRevisionError(e) => {
            InvalidDocumentRevisionErrorWasm::from(e).into()
        }
        StateError::InvalidIdentityRevisionError(e) => {
            InvalidIdentityRevisionErrorWasm::from(e).into()
        }
        StateError::IdentityPublicKeyIsReadOnlyError(e) => {
            IdentityPublicKeyIsReadOnlyErrorWasm::from(e).into()
        }
        StateError::InvalidIdentityPublicKeyIdError(e) => {
            InvalidIdentityPublicKeyIdErrorWasm::from(e).into()
        }
        StateError::MaxIdentityPublicKeyLimitReachedError(e) => {
            MaxIdentityPublicKeyLimitReachedErrorWasm::from(e).into()
        }
        StateError::IdentityPublicKeyIsDisabledError(e) => {
            IdentityPublicKeyIsDisabledErrorWasm::from(e).into()
        }
        StateError::MissingIdentityPublicKeyIdsError(e) => {
            MissingIdentityPublicKeyIdsErrorWasm::from(e).into()
        }
        StateError::DataTriggerError(data_trigger_error) => match data_trigger_error {
            DataTriggerConditionError(e) => DataTriggerConditionErrorWasm::from(e).into(),
            DataTriggerExecutionError(e) => DataTriggerExecutionErrorWasm::from(e).into(),
            DataTriggerInvalidResultError(e) => DataTriggerInvalidResultErrorWasm::from(e).into(),
        },
        StateError::IdentityAlreadyExistsError(e) => {
            let wasm_error: IdentityAlreadyExistsErrorWasm = e.into();
            wasm_error.into()
        }
        StateError::IdentityInsufficientBalanceError(e) => {
            let wasm_error: IdentityInsufficientBalanceErrorWasm = e.into();
            wasm_error.into()
        }
        StateError::DocumentTimestampsAreEqualError(e) => {
            DocumentTimestampsAreEqualErrorWasm::from(e).into()
        }
        StateError::DataContractIsReadonlyError(e) => {
            DataContractIsReadonlyErrorWasm::from(e).into()
        }
        StateError::DataContractConfigUpdateError(e) => {
            DataContractConfigUpdateErrorWasm::from(e).into()
        }
        StateError::InvalidIdentityNonceError(e) => InvalidIdentityNonceErrorWasm::from(e).into(),
        StateError::IdentityPublicKeyAlreadyExistsForUniqueContractBoundsError(e) => {
            generic_consensus_error!(
                IdentityPublicKeyAlreadyExistsForUniqueContractBoundsError,
                e
            )
            .into()
        }
        StateError::DocumentTypeUpdateError(e) => {
            generic_consensus_error!(DocumentTypeUpdateError, e).into()
        }
        StateError::DocumentNotForSaleError(e) => {
            generic_consensus_error!(DocumentNotForSaleError, e).into()
        }
        StateError::DocumentIncorrectPurchasePriceError(e) => {
            generic_consensus_error!(DocumentIncorrectPurchasePriceError, e).into()
        }
        StateError::PrefundedSpecializedBalanceInsufficientError(e) => {
            generic_consensus_error!(PrefundedSpecializedBalanceInsufficientError, e).into()
        }
        StateError::PrefundedSpecializedBalanceNotFoundError(e) => {
            generic_consensus_error!(PrefundedSpecializedBalanceNotFoundError, e).into()
        }
        StateError::DataContractUpdatePermissionError(e) => {
            DataContractUpdatePermissionErrorWasm::from(e).into()
        }
        StateError::MasternodeNotFoundError(e) => {
            generic_consensus_error!(MasternodeNotFoundError, e).into()
        }
        StateError::DocumentContestCurrentlyLockedError(e) => {
            generic_consensus_error!(DocumentContestCurrentlyLockedError, e).into()
        }
        StateError::DocumentContestNotJoinableError(e) => {
            generic_consensus_error!(DocumentContestNotJoinableError, e).into()
        }
        StateError::DocumentContestIdentityAlreadyContestantError(e) => {
            generic_consensus_error!(DocumentContestIdentityAlreadyContestantError, e).into()
        }
        StateError::VotePollNotFoundError(e) => {
            generic_consensus_error!(VotePollNotFoundError, e).into()
        }
        StateError::VotePollNotAvailableForVotingError(e) => {
            generic_consensus_error!(VotePollNotAvailableForVotingError, e).into()
        }
        StateError::MasternodeVotedTooManyTimesError(e) => {
            generic_consensus_error!(MasternodeVotedTooManyTimesError, e).into()
        }
        StateError::MasternodeVoteAlreadyPresentError(e) => {
            generic_consensus_error!(MasternodeVoteAlreadyPresentError, e).into()
        }
        StateError::MasternodeIncorrectVotingAddressError(e) => {
            generic_consensus_error!(MasternodeIncorrectVotingAddressError, e).into()
        }
        StateError::MasternodeIncorrectVoterIdentityIdError(e) => {
            generic_consensus_error!(MasternodeIncorrectVoterIdentityIdError, e).into()
        }
        StateError::DocumentContestDocumentWithSameIdAlreadyPresentError(e) => {
            generic_consensus_error!(DocumentContestDocumentWithSameIdAlreadyPresentError, e).into()
        }
        StateError::MissingTransferKeyError(e) => {
            generic_consensus_error!(MissingTransferKeyError, e).into()
        }
        StateError::NoTransferKeyForCoreWithdrawalAvailableError(e) => {
            generic_consensus_error!(NoTransferKeyForCoreWithdrawalAvailableError, e).into()
        }
        StateError::DocumentContestNotPaidForError(e) => {
            generic_consensus_error!(DocumentContestNotPaidForError, e).into()
        }
        StateError::DocumentContestIndexMismatchError(e) => {
            generic_consensus_error!(DocumentContestIndexMismatchError, e).into()
        }
        StateError::DocumentContestNotRequiredError(e) => {
            generic_consensus_error!(DocumentContestNotRequiredError, e).into()
        }
        StateError::RecipientIdentityDoesNotExistError(e) => {
            generic_consensus_error!(RecipientIdentityDoesNotExistError, e).into()
        }
        StateError::IdentityDoesNotHaveEnoughTokenBalanceError(e) => {
            generic_consensus_error!(IdentityDoesNotHaveEnoughTokenBalanceError, e).into()
        }
        StateError::UnauthorizedTokenActionError(e) => {
            generic_consensus_error!(UnauthorizedTokenActionError, e).into()
        }
        StateError::IdentityTokenAccountFrozenError(e) => {
            generic_consensus_error!(IdentityTokenAccountFrozenError, e).into()
        }
        StateError::TokenIsPausedError(e) => generic_consensus_error!(TokenIsPausedError, e).into(),
        StateError::IdentityTokenAccountAlreadyFrozenError(e) => {
            generic_consensus_error!(IdentityTokenAccountAlreadyFrozenError, e).into()
        }
        StateError::TokenAlreadyPausedError(e) => {
            generic_consensus_error!(TokenAlreadyPausedError, e).into()
        }
        StateError::TokenNotPausedError(e) => {
            generic_consensus_error!(TokenNotPausedError, e).into()
        }
        StateError::IdentityNotMemberOfGroupError(e) => {
            generic_consensus_error!(IdentityNotMemberOfGroupError, e).into()
        }
        StateError::GroupActionDoesNotExistError(e) => {
            generic_consensus_error!(GroupActionDoesNotExistError, e).into()
        }
        StateError::GroupActionAlreadyCompletedError(e) => {
            generic_consensus_error!(GroupActionAlreadyCompletedError, e).into()
        }
        StateError::GroupActionAlreadySignedByIdentityError(e) => {
            generic_consensus_error!(GroupActionAlreadySignedByIdentityError, e).into()
        }
        StateError::IdentityTokenAccountNotFrozenError(e) => {
            generic_consensus_error!(IdentityTokenAccountNotFrozenError, e).into()
        }
        StateError::DataContractUpdateActionNotAllowedError(e) => {
            generic_consensus_error!(DataContractUpdateActionNotAllowedError, e).into()
        }
        StateError::TokenSettingMaxSupplyToLessThanCurrentSupplyError(e) => {
            generic_consensus_error!(TokenSettingMaxSupplyToLessThanCurrentSupplyError, e).into()
        }
        StateError::TokenMintPastMaxSupplyError(e) => {
            generic_consensus_error!(TokenMintPastMaxSupplyError, e).into()
        }
        StateError::NewTokensDestinationIdentityDoesNotExistError(e) => {
            generic_consensus_error!(NewTokensDestinationIdentityDoesNotExistError, e).into()
        }
        StateError::NewAuthorizedActionTakerIdentityDoesNotExistError(e) => {
            generic_consensus_error!(NewAuthorizedActionTakerIdentityDoesNotExistError, e).into()
        }
        StateError::NewAuthorizedActionTakerGroupDoesNotExistError(e) => {
            generic_consensus_error!(NewAuthorizedActionTakerGroupDoesNotExistError, e).into()
        }
        StateError::NewAuthorizedActionTakerMainGroupNotSetError(e) => {
            generic_consensus_error!(NewAuthorizedActionTakerMainGroupNotSetError, e).into()
        }
        StateError::InvalidGroupPositionError(e) => {
            generic_consensus_error!(InvalidGroupPositionError, e).into()
        }
        StateError::InvalidTokenClaimPropertyMismatch(e) => {
            generic_consensus_error!(InvalidTokenClaimPropertyMismatch, e).into()
        }
        StateError::InvalidTokenClaimNoCurrentRewards(e) => {
            generic_consensus_error!(InvalidTokenClaimNoCurrentRewards, e).into()
        }
        StateError::InvalidTokenClaimWrongClaimant(e) => {
            generic_consensus_error!(InvalidTokenClaimWrongClaimant, e).into()
        }
        StateError::TokenTransferRecipientIdentityNotExistError(e) => {
            generic_consensus_error!(TokenTransferRecipientIdentityNotExistError, e).into()
        }
        StateError::PreProgrammedDistributionTimestampInPastError(e) => {
            generic_consensus_error!(PreProgrammedDistributionTimestampInPastError, e).into()
        }
        StateError::IdentityHasNotAgreedToPayRequiredTokenAmountError(e) => {
            generic_consensus_error!(IdentityHasNotAgreedToPayRequiredTokenAmountError, e).into()
        }
        StateError::RequiredTokenPaymentInfoNotSetError(e) => {
            generic_consensus_error!(RequiredTokenPaymentInfoNotSetError, e).into()
        }
        StateError::IdentityTryingToPayWithWrongTokenError(e) => {
            generic_consensus_error!(IdentityTryingToPayWithWrongTokenError, e).into()
        }
        StateError::TokenDirectPurchaseUserPriceTooLow(e) => {
            generic_consensus_error!(TokenDirectPurchaseUserPriceTooLow, e).into()
        }
        StateError::TokenAmountUnderMinimumSaleAmount(e) => {
            generic_consensus_error!(TokenAmountUnderMinimumSaleAmount, e).into()
        }
        StateError::TokenNotForDirectSale(e) => {
            generic_consensus_error!(TokenNotForDirectSale, e).into()
        }
        StateError::TokenShieldedPoolNotEnabledError(e) => {
            generic_consensus_error!(TokenShieldedPoolNotEnabledError, e).into()
        }
        StateError::TokenShieldedPaymentAmountMismatchError(e) => {
            generic_consensus_error!(TokenShieldedPaymentAmountMismatchError, e).into()
        }
        StateError::TokenShieldedPaymentNotRequiredError(e) => {
            generic_consensus_error!(TokenShieldedPaymentNotRequiredError, e).into()
        }
        StateError::TokenClaimToPoolAmountMismatchError(e) => {
            generic_consensus_error!(TokenClaimToPoolAmountMismatchError, e).into()
        }
        StateError::TokenNotTransferableError(e) => {
            generic_consensus_error!(TokenNotTransferableError, e).into()
        }
        StateError::IdentityInTokenConfigurationNotFoundError(e) => {
            generic_consensus_error!(IdentityInTokenConfigurationNotFoundError, e).into()
        }
        StateError::IdentityMemberOfGroupNotFoundError(e) => {
            generic_consensus_error!(IdentityMemberOfGroupNotFoundError, e).into()
        }
        StateError::ModificationOfGroupActionMainParametersNotPermittedError(e) => {
            generic_consensus_error!(ModificationOfGroupActionMainParametersNotPermittedError, e)
                .into()
        }
        StateError::IdentityToFreezeDoesNotExistError(e) => {
            generic_consensus_error!(IdentityToFreezeDoesNotExistError, e).into()
        }
        StateError::DataContractNotFoundError(e) => {
            generic_consensus_error!(DataContractNotFoundError, e).into()
        }
        StateError::InvalidTokenPositionStateError(e) => {
            generic_consensus_error!(InvalidTokenPositionStateError, e).into()
        }
        StateError::AddressDoesNotExistError(e) => {
            generic_consensus_error!(AddressDoesNotExistError, e).into()
        }
        StateError::AddressNotEnoughFundsError(e) => {
            generic_consensus_error!(AddressNotEnoughFundsError, e).into()
        }
        StateError::AddressesNotEnoughFundsError(e) => {
            generic_consensus_error!(AddressesNotEnoughFundsError, e).into()
        }
        StateError::AddressInvalidNonceError(e) => {
            generic_consensus_error!(AddressInvalidNonceError, e).into()
        }
        StateError::InvalidAnchorError(e) => generic_consensus_error!(InvalidAnchorError, e).into(),
        StateError::NullifierAlreadySpentError(e) => {
            generic_consensus_error!(NullifierAlreadySpentError, e).into()
        }
        StateError::InvalidShieldedProofError(e) => {
            generic_consensus_error!(InvalidShieldedProofError, e).into()
        }
        StateError::InsufficientPoolNotesError(e) => {
            generic_consensus_error!(InsufficientPoolNotesError, e).into()
        }
        StateError::InsufficientShieldedFeeError(e) => {
            generic_consensus_error!(InsufficientShieldedFeeError, e).into()
        }
        StateError::ReferencedEntityNotFoundError(e) => {
            ReferencedEntityNotFoundErrorWasm::from(e).into()
        }
        StateError::ReferencedDocumentTypeNotFoundError(e) => {
            generic_consensus_error!(ReferencedDocumentTypeNotFoundError, e).into()
        }
        StateError::ReferencedDocumentTypeDeletableError(e) => {
            generic_consensus_error!(ReferencedDocumentTypeDeletableError, e).into()
        }
        StateError::ReferencedIdentityKeyNotFoundError(e) => {
            generic_consensus_error!(ReferencedIdentityKeyNotFoundError, e).into()
        }
        StateError::ReferencedIdentityKeyDisabledError(e) => {
            generic_consensus_error!(ReferencedIdentityKeyDisabledError, e).into()
        }
        StateError::ReferencedKeyIdPropertyInvalidError(e) => {
            generic_consensus_error!(ReferencedKeyIdPropertyInvalidError, e).into()
        }
        StateError::ReferencedDocumentPropertyAgreementInvalidError(e) => {
            generic_consensus_error!(ReferencedDocumentPropertyAgreementInvalidError, e).into()
        }
        StateError::ReferencedDocumentPropertyMismatchError(e) => {
            generic_consensus_error!(ReferencedDocumentPropertyMismatchError, e).into()
        }
        StateError::ContractGroupAlreadyExistsError(e) => {
            generic_consensus_error!(ContractGroupAlreadyExistsError, e).into()
        }
        StateError::ContractGroupNotFoundError(e) => {
            generic_consensus_error!(ContractGroupNotFoundError, e).into()
        }
        StateError::IdentityNotContractGroupOwnerOrAdminError(e) => {
            generic_consensus_error!(IdentityNotContractGroupOwnerOrAdminError, e).into()
        }
        StateError::ContractGroupAdminNotFoundError(e) => {
            generic_consensus_error!(ContractGroupAdminNotFoundError, e).into()
        }
        StateError::IdentityPublicKeyBudgetExceededError(e) => {
            generic_consensus_error!(IdentityPublicKeyBudgetExceededError, e).into()
        }
        StateError::IdentityPublicKeyAlreadyExpiredError(e) => {
            generic_consensus_error!(IdentityPublicKeyAlreadyExpiredError, e).into()
        }
        StateError::IdentityPublicKeyLimitNotSetError(e) => {
            generic_consensus_error!(IdentityPublicKeyLimitNotSetError, e).into()
        }
        StateError::IdentityPublicKeyLimitNotRaisedError(e) => {
            generic_consensus_error!(IdentityPublicKeyLimitNotRaisedError, e).into()
        }
        StateError::DocumentImmutablePropertyChangedError(e) => {
            generic_consensus_error!(DocumentImmutablePropertyChangedError, e).into()
        }
        StateError::TokenOncePerIdentityDistributionAlreadyClaimedError(e) => {
            generic_consensus_error!(TokenOncePerIdentityDistributionAlreadyClaimedError, e).into()
        }
        StateError::GasFeesPaidByNotAllowedError(e) => {
            generic_consensus_error!(GasFeesPaidByNotAllowedError, e).into()
        }
        StateError::InconsistentGasFeesPaidByInBatchError(e) => {
            generic_consensus_error!(InconsistentGasFeesPaidByInBatchError, e).into()
        }
        StateError::DocumentActionFeeAgreementNotSetError(e) => {
            generic_consensus_error!(DocumentActionFeeAgreementNotSetError, e).into()
        }
        StateError::DocumentActionFeeAgreementMismatchError(e) => {
            generic_consensus_error!(DocumentActionFeeAgreementMismatchError, e).into()
        }
        StateError::DocumentActionFeeMultiplierNotToleratedError(e) => {
            generic_consensus_error!(DocumentActionFeeMultiplierNotToleratedError, e).into()
        }
        StateError::GasSponsorInsufficientBalanceError(e) => {
            generic_consensus_error!(GasSponsorInsufficientBalanceError, e).into()
        }
        StateError::TemporaryIdentityPublicKeyLimitExceededError(e) => {
            generic_consensus_error!(TemporaryIdentityPublicKeyLimitExceededError, e).into()
        }
        StateError::ContractModerationNotEnabledError(e) => {
            generic_consensus_error!(ContractModerationNotEnabledError, e).into()
        }
        StateError::IdentityNotContractModeratorError(e) => {
            generic_consensus_error!(IdentityNotContractModeratorError, e).into()
        }
        StateError::ContractModerationTargetNotAllowedError(e) => {
            generic_consensus_error!(ContractModerationTargetNotAllowedError, e).into()
        }
        StateError::ContractUserAlreadyBannedError(e) => {
            generic_consensus_error!(ContractUserAlreadyBannedError, e).into()
        }
        StateError::ContractUserNotBannedError(e) => {
            generic_consensus_error!(ContractUserNotBannedError, e).into()
        }
        StateError::ContractUserNotSuspendedError(e) => {
            generic_consensus_error!(ContractUserNotSuspendedError, e).into()
        }
        StateError::ContractSuspensionNotInFutureError(e) => {
            generic_consensus_error!(ContractSuspensionNotInFutureError, e).into()
        }
        StateError::ContractUserBannedError(e) => {
            generic_consensus_error!(ContractUserBannedError, e).into()
        }
        StateError::ContractUserSuspendedError(e) => {
            generic_consensus_error!(ContractUserSuspendedError, e).into()
        }
        StateError::ContractModerationTargetNotFoundError(e) => {
            generic_consensus_error!(ContractModerationTargetNotFoundError, e).into()
        }
        StateError::ContractModeratorIdentityNotFoundError(e) => {
            generic_consensus_error!(ContractModeratorIdentityNotFoundError, e).into()
        }
        StateError::ContractFeeShareIdentityNotFoundError(e) => {
            generic_consensus_error!(ContractFeeShareIdentityNotFoundError, e).into()
        }
        StateError::ContractFeeSharesNotDeclaredError(e) => {
            generic_consensus_error!(ContractFeeSharesNotDeclaredError, e).into()
        }
        StateError::FeeShareHoldingInsufficientError(e) => {
            generic_consensus_error!(FeeShareHoldingInsufficientError, e).into()
        }
        StateError::ContractFeeSharesLockedError(e) => {
            generic_consensus_error!(ContractFeeSharesLockedError, e).into()
        }
        StateError::FeeSharesNotReleasedError(e) => {
            generic_consensus_error!(FeeSharesNotReleasedError, e).into()
        }
        StateError::FeeShareOfferNotFoundError(e) => {
            generic_consensus_error!(FeeShareOfferNotFoundError, e).into()
        }
        StateError::FeeShareOfferInsufficientError(e) => {
            generic_consensus_error!(FeeShareOfferInsufficientError, e).into()
        }
        StateError::FeeSharePurchasePriceTooLowError(e) => {
            generic_consensus_error!(FeeSharePurchasePriceTooLowError, e).into()
        }
        StateError::ContractModerationCounterpartyBarredError(e) => {
            generic_consensus_error!(ContractModerationCounterpartyBarredError, e).into()
        }
        StateError::ContractFeesAlreadyClaimedThisEpochError(e) => {
            generic_consensus_error!(ContractFeesAlreadyClaimedThisEpochError, e).into()
        }
        StateError::ContractFeesNothingToClaimError(e) => {
            generic_consensus_error!(ContractFeesNothingToClaimError, e).into()
        }
        StateError::ContractFeeClaimNotAllowedError(e) => {
            generic_consensus_error!(ContractFeeClaimNotAllowedError, e).into()
        }
        StateError::ReferencedDocumentTypeNotDeletableError(e) => {
            generic_consensus_error!(ReferencedDocumentTypeNotDeletableError, e).into()
        }
        StateError::DocumentTypeNotDeletableByModeratorsError(e) => {
            generic_consensus_error!(DocumentTypeNotDeletableByModeratorsError, e).into()
        }
        StateError::DocumentModerationWindowElapsedError(e) => {
            generic_consensus_error!(DocumentModerationWindowElapsedError, e).into()
        }
        StateError::ContractDocumentRemovalNotFoundError(e) => {
            generic_consensus_error!(ContractDocumentRemovalNotFoundError, e).into()
        }
        StateError::DocumentRestoreWindowElapsedError(e) => {
            generic_consensus_error!(DocumentRestoreWindowElapsedError, e).into()
        }
        StateError::DocumentRestoreHashMismatchError(e) => {
            generic_consensus_error!(DocumentRestoreHashMismatchError, e).into()
        }
        StateError::ContractDocumentAlreadyRestoredError(e) => {
            generic_consensus_error!(ContractDocumentAlreadyRestoredError, e).into()
        }
        StateError::ContractUserNotWarnedError(e) => {
            generic_consensus_error!(ContractUserNotWarnedError, e).into()
        }
        StateError::ContractUserWarningLimitReachedError(e) => {
            generic_consensus_error!(ContractUserWarningLimitReachedError, e).into()
        }
        StateError::ContractModeratedDocumentTypeNotYetUsableError(e) => {
            generic_consensus_error!(ContractModeratedDocumentTypeNotYetUsableError, e).into()
        }
        StateError::VoteChoiceNotAllowedForVotePollError(e) => {
            generic_consensus_error!(VoteChoiceNotAllowedForVotePollError, e).into()
        }
        StateError::ReferencedContractRequirementNotMetError(e) => {
            generic_consensus_error!(ReferencedContractRequirementNotMetError, e).into()
        }
        StateError::ReferencedIdentityKeyRequirementNotMetError(e) => {
            generic_consensus_error!(ReferencedIdentityKeyRequirementNotMetError, e).into()
        }
        StateError::ReferencedDocumentLookupInvalidError(e) => {
            generic_consensus_error!(ReferencedDocumentLookupInvalidError, e).into()
        }
        StateError::ReferencedDocumentListInvalidError(e) => {
            generic_consensus_error!(ReferencedDocumentListInvalidError, e).into()
        }
        StateError::ContractModerationAbilityNotGrantedError(e) => {
            generic_consensus_error!(ContractModerationAbilityNotGrantedError, e).into()
        }
        StateError::ModerationCharterAddedModeratorLimitReachedError(e) => {
            generic_consensus_error!(ModerationCharterAddedModeratorLimitReachedError, e).into()
        }
        StateError::ModerationReasonNotListedError(e) => {
            generic_consensus_error!(ModerationReasonNotListedError, e).into()
        }
        StateError::DocumentTypeNotDeletableOnceSettledError(e) => {
            generic_consensus_error!(DocumentTypeNotDeletableOnceSettledError, e).into()
        }
        StateError::ContractModerationTeamNotSeatedError(e) => {
            generic_consensus_error!(ContractModerationTeamNotSeatedError, e).into()
        }
        StateError::DocumentNotSettledError(e) => {
            generic_consensus_error!(DocumentNotSettledError, e).into()
        }
        StateError::ContractTeamActionDoesNotExistError(e) => {
            generic_consensus_error!(ContractTeamActionDoesNotExistError, e).into()
        }
        StateError::ContractTeamActionAlreadySignedError(e) => {
            generic_consensus_error!(ContractTeamActionAlreadySignedError, e).into()
        }
        StateError::SettledDeletionNotRestorableError(e) => {
            generic_consensus_error!(SettledDeletionNotRestorableError, e).into()
        }
        StateError::ContractTeamActionAlreadyCompletedError(e) => {
            generic_consensus_error!(ContractTeamActionAlreadyCompletedError, e).into()
        }
        StateError::ContractTeamActionDocumentChangedError(e) => {
            generic_consensus_error!(ContractTeamActionDocumentChangedError, e).into()
        }
        StateError::ContractTeamMemberAddedAfterDocumentError(e) => {
            generic_consensus_error!(ContractTeamMemberAddedAfterDocumentError, e).into()
        }
        StateError::DocumentActionFeeModeratorsShareMismatchError(e) => {
            generic_consensus_error!(DocumentActionFeeModeratorsShareMismatchError, e).into()
        }
        StateError::DocumentExpiredError(e) => {
            generic_consensus_error!(DocumentExpiredError, e).into()
        }
        StateError::DocumentContestMaximumContendersReachedError(e) => {
            generic_consensus_error!(DocumentContestMaximumContendersReachedError, e).into()
        }
        StateError::DocumentFieldNotChangeableByModeratorsError(e) => {
            generic_consensus_error!(DocumentFieldNotChangeableByModeratorsError, e).into()
        }
        StateError::DocumentModeratorFieldNotWritableError(e) => {
            generic_consensus_error!(DocumentModeratorFieldNotWritableError, e).into()
        }
        StateError::ReferencedDocumentRequirementNotMetError(e) => {
            generic_consensus_error!(ReferencedDocumentRequirementNotMetError, e).into()
        }
        StateError::ReferencedDocumentTypeNotModeratedError(e) => {
            generic_consensus_error!(ReferencedDocumentTypeNotModeratedError, e).into()
        }
        StateError::ReferencedDocumentTypeModeratedError(e) => {
            generic_consensus_error!(ReferencedDocumentTypeModeratedError, e).into()
        }
        StateError::ReferencedDocumentRemovedError(e) => {
            generic_consensus_error!(ReferencedDocumentRemovedError, e).into()
        }
        StateError::ReferencedDocumentTypeIndexOnlyError(e) => {
            generic_consensus_error!(ReferencedDocumentTypeIndexOnlyError, e).into()
        }
        StateError::DocumentDeleteConstraintViolatedError(e) => {
            generic_consensus_error!(DocumentDeleteConstraintViolatedError, e).into()
        }
        StateError::ReferencedDocumentRuleReadInvalidError(e) => {
            generic_consensus_error!(ReferencedDocumentRuleReadInvalidError, e).into()
        }
        StateError::ReferencedDocumentPrecededError(e) => {
            generic_consensus_error!(ReferencedDocumentPrecededError, e).into()
        }
        StateError::YesNoVotePollNotAvailableForVotingError(e) => {
            generic_consensus_error!(YesNoVotePollNotAvailableForVotingError, e).into()
        }
        StateError::DecisionProposalEndDateOutOfRangeError(e) => {
            generic_consensus_error!(DecisionProposalEndDateOutOfRangeError, e).into()
        }
        StateError::DocumentReferencesTooManyContractsError(e) => {
            generic_consensus_error!(DocumentReferencesTooManyContractsError, e).into()
        }
        StateError::ReferencedDocumentTypePrivateError(e) => {
            generic_consensus_error!(ReferencedDocumentTypePrivateError, e).into()
        }
        StateError::DocumentTypeNotPrivateError(e) => {
            generic_consensus_error!(DocumentTypeNotPrivateError, e).into()
        }
        StateError::PrivateDocumentEntrySizeMismatchError(e) => {
            generic_consensus_error!(PrivateDocumentEntrySizeMismatchError, e).into()
        }
        StateError::ReferencedDocumentTypeRequirementNotMetError(e) => {
            generic_consensus_error!(ReferencedDocumentTypeRequirementNotMetError, e).into()
        }
        StateError::DocumentSumOverflowError(e) => {
            generic_consensus_error!(DocumentSumOverflowError, e).into()
        }
        StateError::DocumentActionNotPermittedError(e) => {
            generic_consensus_error!(DocumentActionNotPermittedError, e).into()
        }
        StateError::StateTransitionRefusedByEmergencySwitchError(e) => {
            generic_consensus_error!(StateTransitionRefusedByEmergencySwitchError, e).into()
        }
        StateError::EmergencySwitchDoesNotExistError(e) => {
            generic_consensus_error!(EmergencySwitchDoesNotExistError, e).into()
        }
        StateError::EmergencySwitchVoterNotEvonodeError(e) => {
            generic_consensus_error!(EmergencySwitchVoterNotEvonodeError, e).into()
        }
        StateError::EmergencySwitchFlipUnchangedError(e) => {
            generic_consensus_error!(EmergencySwitchFlipUnchangedError, e).into()
        }
        StateError::EmergencySwitchFlipChangeLimitReachedError(e) => {
            generic_consensus_error!(EmergencySwitchFlipChangeLimitReachedError, e).into()
        }
        StateError::EmergencySwitchFlipWithdrawalWhilePausedError(e) => {
            generic_consensus_error!(EmergencySwitchFlipWithdrawalWhilePausedError, e).into()
        }
        StateError::EmergencySwitchAlreadyOffError(e) => {
            generic_consensus_error!(EmergencySwitchAlreadyOffError, e).into()
        }
        StateError::ContractHasNoCodeError(e) => {
            generic_consensus_error!(ContractHasNoCodeError, e).into()
        }
        StateError::SmartContractStoppedError(e) => {
            generic_consensus_error!(SmartContractStoppedError, e).into()
        }
        StateError::ContractVersionNotFoundError(e) => {
            generic_consensus_error!(ContractVersionNotFoundError, e).into()
        }
        StateError::ContractVersionNotCallableError(e) => {
            generic_consensus_error!(ContractVersionNotCallableError, e).into()
        }
        StateError::ContractMethodNotCallableError(e) => {
            generic_consensus_error!(ContractMethodNotCallableError, e).into()
        }
        StateError::ContractCallFailedError(e) => {
            generic_consensus_error!(ContractCallFailedError, e).into()
        }
        StateError::ContractManagementNotAllowedError(e) => {
            generic_consensus_error!(ContractManagementNotAllowedError, e).into()
        }
        StateError::ContractModuleNotStoredError(e) => {
            generic_consensus_error!(ContractModuleNotStoredError, e).into()
        }
        StateError::ContractPendingVersionMismatchError(e) => {
            generic_consensus_error!(ContractPendingVersionMismatchError, e).into()
        }
        StateError::ContractVersionStatusUnchangedError(e) => {
            generic_consensus_error!(ContractVersionStatusUnchangedError, e).into()
        }
        StateError::ContractJobNotFoundError(e) => {
            generic_consensus_error!(ContractJobNotFoundError, e).into()
        }
        StateError::ContractJobCancelNotAllowedError(e) => {
            generic_consensus_error!(ContractJobCancelNotAllowedError, e).into()
        }
        StateError::ContractDepositNotAcceptedError(e) => {
            generic_consensus_error!(ContractDepositNotAcceptedError, e).into()
        }
        StateError::ContractPollNotFoundError(e) => {
            generic_consensus_error!(ContractPollNotFoundError, e).into()
        }
        StateError::ContractPollVoterNotEvonodeError(e) => {
            generic_consensus_error!(ContractPollVoterNotEvonodeError, e).into()
        }
        StateError::ContractVoteUnchangedError(e) => {
            generic_consensus_error!(ContractVoteUnchangedError, e).into()
        }
        StateError::ContractVoteChangeLimitReachedError(e) => {
            generic_consensus_error!(ContractVoteChangeLimitReachedError, e).into()
        }
        StateError::DocumentRefusedByContractError(e) => {
            generic_consensus_error!(DocumentRefusedByContractError, e).into()
        }
        StateError::ContractBucketBalanceTooLowError(e) => {
            generic_consensus_error!(ContractBucketBalanceTooLowError, e).into()
        }
        StateError::LargeWithdrawalTotalCreditsTooLowError(e) => {
            generic_consensus_error!(LargeWithdrawalTotalCreditsTooLowError, e).into()
        }
        StateError::PrivateDocumentBucketNotFoundError(e) => {
            generic_consensus_error!(PrivateDocumentBucketNotFoundError, e).into()
        }
    }
}

// TODO: Move as From/TryInto trait implementation to wasm error modules
fn from_basic_error(basic_error: &BasicError) -> JsValue {
    match basic_error {
        BasicError::ValueError(value_error) => ValueErrorWasm::from(value_error).into(),
        BasicError::DataContractNotPresentError(err) => {
            DataContractNotPresentErrorWasm::from(err).into()
        }
        BasicError::InvalidDataContractVersionError(err) => {
            InvalidDataContractVersionErrorWasm::from(err).into()
        }
        BasicError::DataContractMaxDepthExceedError(err) => {
            DataContractMaxDepthExceedErrorWasm::from(err).into()
        }
        BasicError::InvalidDocumentTypeError(err) => InvalidDocumentTypeErrorWasm::from(err).into(),
        BasicError::DuplicateIndexNameError(err) => DuplicateIndexNameErrorWasm::from(err).into(),
        BasicError::InvalidJsonSchemaRefError(err) => {
            InvalidJsonSchemaRefErrorWasm::from(err).into()
        }
        BasicError::UniqueIndicesLimitReachedError(err) => {
            UniqueIndicesLimitReachedErrorWasm::from(err).into()
        }
        BasicError::SystemPropertyIndexAlreadyPresentError(err) => {
            SystemPropertyIndexAlreadyPresentErrorWasm::from(err).into()
        }
        BasicError::UndefinedIndexPropertyError(err) => {
            UndefinedIndexPropertyErrorWasm::from(err).into()
        }
        BasicError::InvalidIndexPropertyTypeError(err) => {
            InvalidIndexPropertyTypeErrorWasm::from(err).into()
        }
        BasicError::InvalidIndexedPropertyConstraintError(err) => {
            InvalidIndexedPropertyConstraintErrorWasm::from(err).into()
        }
        BasicError::InvalidCompoundIndexError(err) => {
            InvalidCompoundIndexErrorWasm::from(err).into()
        }
        BasicError::DuplicateIndexError(err) => DuplicateIndexErrorWasm::from(err).into(),
        BasicError::JsonSchemaCompilationError(error) => {
            JsonSchemaCompilationErrorWasm::from(error).into()
        }
        BasicError::InconsistentCompoundIndexDataError(err) => {
            InconsistentCompoundIndexDataErrorWasm::from(err).into()
        }
        BasicError::MissingDocumentTransitionTypeError(err) => {
            MissingDocumentTransitionTypeErrorWasm::from(err).into()
        }
        BasicError::MissingDocumentTypeError(err) => MissingDocumentTypeErrorWasm::from(err).into(),
        BasicError::MissingDocumentTransitionActionError(err) => {
            MissingDocumentTransitionActionErrorWasm::from(err).into()
        }
        BasicError::InvalidDocumentTransitionActionError(err) => {
            InvalidDocumentTransitionActionErrorWasm::from(err).into()
        }
        BasicError::InvalidDocumentTransitionIdError(err) => {
            InvalidDocumentTransitionIdErrorWasm::from(err).into()
        }
        BasicError::DuplicateDocumentTransitionsWithIndicesError(err) => {
            DuplicateDocumentTransitionsWithIndicesErrorWasm::from(err).into()
        }
        BasicError::DuplicateDocumentTransitionsWithIdsError(err) => {
            DuplicateDocumentTransitionsWithIdsErrorWasm::from(err).into()
        }
        BasicError::MissingDataContractIdBasicError(err) => {
            MissingDataContractIdErrorWasm::from(err).into()
        }
        BasicError::InvalidIdentifierError(err) => InvalidIdentifierErrorWasm::from(err).into(),
        BasicError::DataContractUniqueIndicesChangedError(err) => {
            DataContractUniqueIndicesChangedErrorWasm::from(err).into()
        }
        BasicError::DataContractInvalidIndexDefinitionUpdateError(err) => {
            DataContractInvalidIndexDefinitionUpdateErrorWasm::from(err).into()
        }
        BasicError::DataContractHaveNewUniqueIndexError(err) => {
            DataContractHaveNewUniqueIndexErrorWasm::from(err).into()
        }
        BasicError::MissingStateTransitionTypeError(err) => {
            MissingStateTransitionTypeErrorWasm::from(err).into()
        }
        BasicError::InvalidStateTransitionTypeError(err) => {
            InvalidStateTransitionTypeErrorWasm::from(err).into()
        }
        BasicError::StateTransitionMaxSizeExceededError(err) => {
            StateTransitionMaxSizeExceededErrorWasm::from(err).into()
        }
        BasicError::DataContractImmutablePropertiesUpdateError(err) => {
            DataContractImmutablePropertiesUpdateErrorWasm::from(err).into()
        }
        BasicError::IncompatibleDataContractSchemaError(err) => {
            IncompatibleDataContractSchemaErrorWasm::from(err).into()
        }
        BasicError::IncompatibleDocumentTypeSchemaError(err) => {
            IncompatibleDocumentTypeSchemaErrorWasm::from(err).into()
        }
        BasicError::InvalidIdentityKeySignatureError(err) => {
            InvalidIdentityKeySignatureErrorWasm::from(err).into()
        }
        BasicError::InvalidDataContractIdError(err) => {
            InvalidDataContractIdErrorWasm::from(err).into()
        }
        BasicError::IdentityCreditTransferToSelfError(err) => {
            IdentityCreditTransferToSelfErrorWasm::from(err).into()
        }
        BasicError::NonceOutOfBoundsError(err) => {
            IdentityContractNonceOutOfBoundsErrorWasm::from(err).into()
        }
        BasicError::InvalidDocumentTypeNameError(err) => {
            InvalidDocumentTypeNameErrorWasm::from(err).into()
        }
        ProtocolVersionParsingError(e) => ProtocolVersionParsingErrorWasm::from(e).into(),
        BasicError::SerializedObjectParsingError(e) => {
            SerializedObjectParsingErrorWasm::from(e).into()
        }
        BasicError::JsonSchemaError(e) => JsonSchemaErrorWasm::from(e).into(),
        UnsupportedProtocolVersionError(e) => UnsupportedProtocolVersionErrorWasm::from(e).into(),
        UnsupportedVersionError(e) => UnsupportedVersionErrorWasm::from(e).into(),
        IncompatibleProtocolVersionError(e) => IncompatibleProtocolVersionErrorWasm::from(e).into(),
        DuplicatedIdentityPublicKeyIdBasicError(e) => {
            DuplicatedIdentityPublicKeyIdErrorWasm::from(e).into()
        }
        InvalidIdentityPublicKeyDataError(e) => {
            InvalidIdentityPublicKeyDataErrorWasm::from(e).into()
        }
        InvalidIdentityPublicKeySecurityLevelError(e) => {
            InvalidIdentityPublicKeySecurityLevelErrorWasm::from(e).into()
        }
        DuplicatedIdentityPublicKeyBasicError(e) => {
            DuplicatedIdentityPublicKeyErrorWasm::from(e).into()
        }
        MissingMasterPublicKeyError(e) => MissingMasterPublicKeyErrorWasm::from(e).into(),
        IdentityAssetLockTransactionOutPointAlreadyConsumedError(e) => {
            IdentityAssetLockTransactionOutPointAlreadyExistsErrorWasm::from(e).into()
        }
        IdentityAssetLockTransactionOutPointNotEnoughBalanceError(e) => {
            IdentityAssetLockTransactionOutPointNotEnoughBalanceErrorWasm::from(e).into()
        }
        InvalidIdentityAssetLockTransactionOutputError(e) => {
            InvalidIdentityAssetLockTransactionOutputErrorWasm::from(e).into()
        }
        IdentityAssetLockStateTransitionReplayError(e) => {
            IdentityAssetLockStateTransitionReplayErrorWasm::from(e).into()
        }
        InvalidAssetLockTransactionOutputReturnSizeError(e) => {
            InvalidAssetLockTransactionOutputReturnSizeErrorWasm::from(e).into()
        }
        IdentityAssetLockTransactionOutputNotFoundError(e) => {
            IdentityAssetLockTransactionOutputNotFoundErrorWasm::from(e).into()
        }
        InvalidIdentityAssetLockTransactionError(e) => {
            InvalidIdentityAssetLockTransactionErrorWasm::from(e).into()
        }
        IdentityAssetLockTransactionTooManyInputsError(e) => {
            IdentityAssetLockTransactionTooManyInputsErrorWasm::from(e).into()
        }
        ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError(e) => {
            ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationErrorWasm::from(e).into()
        }
        InvalidInstantAssetLockProofError(e) => {
            InvalidInstantAssetLockProofErrorWasm::from(e).into()
        }
        InvalidInstantAssetLockProofSignatureError(e) => {
            InvalidInstantAssetLockProofSignatureErrorWasm::from(e).into()
        }
        InvalidIdentityAssetLockProofChainLockValidationError(e) => {
            InvalidIdentityAssetLockProofChainLockValidationErrorWasm::from(e).into()
        }
        IdentityAssetLockProofLockedTransactionMismatchError(e) => {
            IdentityAssetLockProofLockedTransactionMismatchErrorWasm::from(e).into()
        }
        IdentityAssetLockTransactionIsNotFoundError(e) => {
            IdentityAssetLockTransactionIsNotFoundErrorWasm::from(e).into()
        }
        InvalidAssetLockProofCoreChainHeightError(e) => {
            InvalidAssetLockProofCoreChainHeightErrorWasm::from(e).into()
        }
        InvalidAssetLockProofTransactionHeightError(e) => {
            InvalidAssetLockProofTransactionHeightErrorWasm::from(e).into()
        }
        InvalidIdentityCreditTransferAmountError(e) => {
            InvalidIdentityCreditTransferAmountErrorWasm::from(e).into()
        }
        InvalidCreditWithdrawalTransitionCoreFeeError(e) => {
            InvalidCreditWithdrawalTransitionCoreFeeErrorWasm::from(e).into()
        }
        InvalidCreditWithdrawalTransitionOutputScriptError(e) => {
            InvalidCreditWithdrawalTransitionOutputScriptErrorWasm::from(e).into()
        }
        NotImplementedCreditWithdrawalTransitionPoolingError(e) => {
            NotImplementedCreditWithdrawalTransitionPoolingErrorWasm::from(e).into()
        }
        IncompatibleRe2PatternError(err) => IncompatibleRe2PatternErrorWasm::from(err).into(),
        BasicError::VersionError(err) => generic_consensus_error!(VersionError, err).into(),
        BasicError::ContractError(e) => DataContractErrorWasm::from(e).into(),
        BasicError::UnknownSecurityLevelError(e) => {
            generic_consensus_error!(UnknownSecurityLevelError, e).into()
        }
        BasicError::UnknownStorageKeyRequirementsError(e) => {
            generic_consensus_error!(UnknownStorageKeyRequirementsError, e).into()
        }
        BasicError::DataContractBoundsNotPresentError(e) => {
            generic_consensus_error!(DataContractBoundsNotPresentError, e).into()
        }
        BasicError::MissingPositionsInDocumentTypePropertiesError(e) => {
            generic_consensus_error!(MissingPositionsInDocumentTypePropertiesError, e).into()
        }
        BasicError::MaxDocumentsTransitionsExceededError(e) => {
            generic_consensus_error!(MaxDocumentsTransitionsExceededError, e).into()
        }
        BasicError::DisablingKeyIdAlsoBeingAddedInSameTransitionError(e) => {
            generic_consensus_error!(DisablingKeyIdAlsoBeingAddedInSameTransitionError, e).into()
        }
        BasicError::TooManyMasterPublicKeyError(e) => {
            generic_consensus_error!(TooManyMasterPublicKeyError, e).into()
        }
        BasicError::MasterPublicKeyUpdateError(e) => {
            generic_consensus_error!(MasterPublicKeyUpdateError, e).into()
        }
        BasicError::InvalidDocumentTypeRequiredSecurityLevelError(e) => {
            generic_consensus_error!(InvalidDocumentTypeRequiredSecurityLevelError, e).into()
        }
        BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(e) => {
            generic_consensus_error!(InvalidIdentityCreditWithdrawalTransitionAmountError, e).into()
        }
        BasicError::InvalidIdentityUpdateTransitionEmptyError(e) => {
            generic_consensus_error!(InvalidIdentityUpdateTransitionEmptyError, e).into()
        }
        BasicError::InvalidIdentityUpdateTransitionDisableKeysError(e) => {
            generic_consensus_error!(InvalidIdentityUpdateTransitionDisableKeysError, e).into()
        }
        BasicError::DocumentTransitionsAreAbsentError(e) => {
            DocumentTransitionsAreAbsentErrorWasm::from(e).into()
        }
        BasicError::UnknownTransferableTypeError(e) => {
            generic_consensus_error!(UnknownTransferableTypeError, e).into()
        }
        BasicError::UnknownTradeModeError(e) => {
            generic_consensus_error!(UnknownTradeModeError, e).into()
        }
        BasicError::UnknownDocumentCreationRestrictionModeError(e) => {
            generic_consensus_error!(UnknownDocumentCreationRestrictionModeError, e).into()
        }
        BasicError::DocumentCreationNotAllowedError(e) => {
            generic_consensus_error!(DocumentCreationNotAllowedError, e).into()
        }
        BasicError::OverflowError(e) => generic_consensus_error!(OverflowError, e).into(),
        BasicError::ContestedUniqueIndexOnMutableDocumentTypeError(e) => {
            generic_consensus_error!(ContestedUniqueIndexOnMutableDocumentTypeError, e).into()
        }
        BasicError::UnsupportedFeatureError(e) => {
            generic_consensus_error!(UnsupportedFeatureError, e).into()
        }
        BasicError::DocumentFieldMaxSizeExceededError(e) => {
            generic_consensus_error!(DocumentFieldMaxSizeExceededError, e).into()
        }
        BasicError::DocumentPropertyNotDistinctError(e) => {
            generic_consensus_error!(DocumentPropertyNotDistinctError, e).into()
        }
        BasicError::ContestedUniqueIndexWithUniqueIndexError(e) => {
            generic_consensus_error!(ContestedUniqueIndexWithUniqueIndexError, e).into()
        }
        BasicError::ContestedDocumentsTemporarilyNotAllowedError(e) => {
            generic_consensus_error!(ContestedDocumentsTemporarilyNotAllowedError, e).into()
        }
        BasicError::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError(e) => {
            generic_consensus_error!(
                WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError,
                e
            )
            .into()
        }
        BasicError::DataContractTokenConfigurationUpdateError(e) => {
            generic_consensus_error!(DataContractTokenConfigurationUpdateError, e).into()
        }
        BasicError::InvalidTokenIdError(e) => {
            generic_consensus_error!(InvalidTokenIdError, e).into()
        }

        BasicError::InvalidTokenPositionError(e) => {
            generic_consensus_error!(InvalidTokenPositionError, e).into()
        }

        BasicError::ContractHasNoTokensError(e) => {
            generic_consensus_error!(ContractHasNoTokensError, e).into()
        }

        BasicError::InvalidActionIdError(e) => {
            generic_consensus_error!(InvalidActionIdError, e).into()
        }
        BasicError::NonContiguousContractTokenPositionsError(e) => {
            generic_consensus_error!(NonContiguousContractTokenPositionsError, e).into()
        }
        BasicError::NonContiguousContractGroupPositionsError(e) => {
            generic_consensus_error!(NonContiguousContractGroupPositionsError, e).into()
        }
        BasicError::InvalidTokenBaseSupplyError(e) => {
            generic_consensus_error!(InvalidTokenBaseSupplyError, e).into()
        }
        BasicError::TokenTransferToOurselfError(e) => {
            generic_consensus_error!(TokenTransferToOurselfError, e).into()
        }
        BasicError::DestinationIdentityForTokenMintingNotSetError(e) => {
            generic_consensus_error!(DestinationIdentityForTokenMintingNotSetError, e).into()
        }
        BasicError::ChoosingTokenMintRecipientNotAllowedError(e) => {
            generic_consensus_error!(ChoosingTokenMintRecipientNotAllowedError, e).into()
        }
        BasicError::GroupActionNotAllowedOnTransitionError(e) => {
            generic_consensus_error!(GroupActionNotAllowedOnTransitionError, e).into()
        }
        BasicError::GroupPositionDoesNotExistError(e) => {
            generic_consensus_error!(GroupPositionDoesNotExistError, e).into()
        }
        BasicError::GroupExceedsMaxMembersError(e) => {
            generic_consensus_error!(GroupExceedsMaxMembersError, e).into()
        }
        BasicError::GroupMemberHasPowerOfZeroError(e) => {
            generic_consensus_error!(GroupMemberHasPowerOfZeroError, e).into()
        }
        BasicError::GroupMemberHasPowerOverLimitError(e) => {
            generic_consensus_error!(GroupMemberHasPowerOverLimitError, e).into()
        }
        BasicError::GroupTotalPowerLessThanRequiredError(e) => {
            generic_consensus_error!(GroupTotalPowerLessThanRequiredError, e).into()
        }
        BasicError::GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError(e) => {
            generic_consensus_error!(
                GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError,
                e
            )
            .into()
        }
        BasicError::InvalidTokenAmountError(e) => {
            generic_consensus_error!(InvalidTokenAmountError, e).into()
        }
        BasicError::InvalidTokenConfigUpdateNoChangeError(e) => {
            generic_consensus_error!(InvalidTokenConfigUpdateNoChangeError, e).into()
        }
        BasicError::InvalidTokenDistributionFunctionDivideByZeroError(e) => {
            generic_consensus_error!(InvalidTokenDistributionFunctionDivideByZeroError, e).into()
        }
        BasicError::InvalidTokenDistributionFunctionInvalidParameterError(e) => {
            generic_consensus_error!(InvalidTokenDistributionFunctionInvalidParameterError, e)
                .into()
        }
        BasicError::InvalidTokenDistributionFunctionInvalidParameterTupleError(e) => {
            generic_consensus_error!(
                InvalidTokenDistributionFunctionInvalidParameterTupleError,
                e
            )
            .into()
        }
        BasicError::InvalidTokenDistributionFunctionIncoherenceError(e) => {
            generic_consensus_error!(InvalidTokenDistributionFunctionIncoherenceError, e).into()
        }
        BasicError::InvalidTokenNoteTooBigError(e) => {
            generic_consensus_error!(InvalidTokenNoteTooBigError, e).into()
        }
        BasicError::MissingDefaultLocalizationError(e) => {
            generic_consensus_error!(MissingDefaultLocalizationError, e).into()
        }
        BasicError::UnknownGasFeesPaidByError(e) => {
            generic_consensus_error!(UnknownGasFeesPaidByError, e).into()
        }
        BasicError::UnknownDocumentActionTokenEffectError(e) => {
            generic_consensus_error!(UnknownDocumentActionTokenEffectError, e).into()
        }
        BasicError::TokenPaymentByBurningOnlyAllowedOnInternalTokenError(e) => {
            generic_consensus_error!(TokenPaymentByBurningOnlyAllowedOnInternalTokenError, e).into()
        }
        BasicError::TooManyKeywordsError(e) => {
            generic_consensus_error!(TooManyKeywordsError, e).into()
        }
        BasicError::DuplicateKeywordsError(e) => {
            generic_consensus_error!(DuplicateKeywordsError, e).into()
        }
        BasicError::InvalidKeywordLengthError(e) => {
            generic_consensus_error!(InvalidKeywordLengthError, e).into()
        }
        BasicError::InvalidDescriptionLengthError(e) => {
            generic_consensus_error!(InvalidDescriptionLengthError, e).into()
        }
        BasicError::NewTokensDestinationIdentityOptionRequiredError(e) => {
            generic_consensus_error!(NewTokensDestinationIdentityOptionRequiredError, e).into()
        }
        BasicError::InvalidKeywordCharacterError(e) => {
            generic_consensus_error!(InvalidKeywordCharacterError, e).into()
        }
        BasicError::InvalidTokenNameCharacterError(e) => {
            generic_consensus_error!(InvalidTokenNameCharacterError, e).into()
        }
        BasicError::DecimalsOverLimitError(e) => {
            generic_consensus_error!(DecimalsOverLimitError, e).into()
        }
        BasicError::InvalidTokenNameLengthError(e) => {
            generic_consensus_error!(InvalidTokenNameLengthError, e).into()
        }
        BasicError::InvalidTokenLanguageCodeError(e) => {
            generic_consensus_error!(InvalidTokenLanguageCodeError, e).into()
        }
        BasicError::MainGroupIsNotDefinedError(e) => {
            generic_consensus_error!(MainGroupIsNotDefinedError, e).into()
        }
        BasicError::GroupRequiredPowerIsInvalidError(e) => {
            generic_consensus_error!(GroupRequiredPowerIsInvalidError, e).into()
        }
        BasicError::TokenNoteOnlyAllowedWhenProposerError(e) => {
            generic_consensus_error!(TokenNoteOnlyAllowedWhenProposerError, e).into()
        }
        BasicError::InvalidTokenDistributionBlockIntervalTooShortError(e) => {
            generic_consensus_error!(InvalidTokenDistributionBlockIntervalTooShortError, e).into()
        }
        BasicError::InvalidTokenDistributionTimeIntervalTooShortError(e) => {
            generic_consensus_error!(InvalidTokenDistributionTimeIntervalTooShortError, e).into()
        }
        BasicError::InvalidTokenDistributionTimeIntervalNotMinuteAlignedError(e) => {
            generic_consensus_error!(InvalidTokenDistributionTimeIntervalNotMinuteAlignedError, e)
                .into()
        }
        BasicError::InvalidTokenDistributionEpochIntervalTooShortError(e) => {
            generic_consensus_error!(InvalidTokenDistributionEpochIntervalTooShortError, e).into()
        }
        BasicError::InvalidTokenOncePerIdentityDistributionAmountError(e) => {
            generic_consensus_error!(InvalidTokenOncePerIdentityDistributionAmountError, e).into()
        }
        BasicError::RedundantDocumentPaidForByTokenWithContractId(e) => {
            generic_consensus_error!(RedundantDocumentPaidForByTokenWithContractId, e).into()
        }
        BasicError::GroupHasTooFewMembersError(e) => {
            generic_consensus_error!(GroupHasTooFewMembersError, e).into()
        }
        BasicError::InvalidKeyPurposeForContractBoundsError(e) => {
            generic_consensus_error!(InvalidKeyPurposeForContractBoundsError, e).into()
        }
        BasicError::StateTransitionNotActiveError(e) => {
            generic_consensus_error!(StateTransitionNotActiveError, e).into()
        }
        BasicError::TransitionOverMaxInputsError(e) => {
            generic_consensus_error!(TransitionOverMaxInputsError, e).into()
        }
        BasicError::TransitionOverMaxOutputsError(e) => {
            generic_consensus_error!(TransitionOverMaxOutputsError, e).into()
        }
        BasicError::InputWitnessCountMismatchError(e) => {
            generic_consensus_error!(InputWitnessCountMismatchError, e).into()
        }
        BasicError::TransitionNoInputsError(e) => {
            generic_consensus_error!(TransitionNoInputsError, e).into()
        }
        BasicError::TransitionNoOutputsError(e) => {
            generic_consensus_error!(TransitionNoOutputsError, e).into()
        }
        BasicError::FeeStrategyEmptyError(e) => {
            generic_consensus_error!(FeeStrategyEmptyError, e).into()
        }
        BasicError::FeeStrategyDuplicateError(e) => {
            generic_consensus_error!(FeeStrategyDuplicateError, e).into()
        }
        BasicError::FeeStrategyIndexOutOfBoundsError(e) => {
            generic_consensus_error!(FeeStrategyIndexOutOfBoundsError, e).into()
        }
        BasicError::FeeStrategyTooManyStepsError(e) => {
            generic_consensus_error!(FeeStrategyTooManyStepsError, e).into()
        }
        BasicError::InputBelowMinimumError(e) => {
            generic_consensus_error!(InputBelowMinimumError, e).into()
        }
        BasicError::OutputBelowMinimumError(e) => {
            generic_consensus_error!(OutputBelowMinimumError, e).into()
        }
        BasicError::InputOutputBalanceMismatchError(e) => {
            generic_consensus_error!(InputOutputBalanceMismatchError, e).into()
        }
        BasicError::OutputsNotGreaterThanInputsError(e) => {
            generic_consensus_error!(OutputsNotGreaterThanInputsError, e).into()
        }
        BasicError::WithdrawalBalanceMismatchError(e) => {
            generic_consensus_error!(WithdrawalBalanceMismatchError, e).into()
        }
        BasicError::InsufficientFundingAmountError(e) => {
            generic_consensus_error!(InsufficientFundingAmountError, e).into()
        }
        BasicError::InputsNotLessThanOutputsError(e) => {
            generic_consensus_error!(InputsNotLessThanOutputsError, e).into()
        }
        BasicError::OutputAddressAlsoInputError(e) => {
            generic_consensus_error!(OutputAddressAlsoInputError, e).into()
        }
        BasicError::InvalidRemainderOutputCountError(e) => {
            generic_consensus_error!(InvalidRemainderOutputCountError, e).into()
        }
        BasicError::WithdrawalBelowMinAmountError(e) => {
            generic_consensus_error!(WithdrawalBelowMinAmountError, e).into()
        }
        BasicError::ShieldedNoActionsError(e) => {
            generic_consensus_error!(ShieldedNoActionsError, e).into()
        }
        BasicError::ShieldedTooManyActionsError(e) => {
            generic_consensus_error!(ShieldedTooManyActionsError, e).into()
        }
        BasicError::ShieldedEmptyProofError(e) => {
            generic_consensus_error!(ShieldedEmptyProofError, e).into()
        }
        BasicError::ShieldedZeroAnchorError(e) => {
            generic_consensus_error!(ShieldedZeroAnchorError, e).into()
        }
        BasicError::ShieldedInvalidValueBalanceError(e) => {
            generic_consensus_error!(ShieldedInvalidValueBalanceError, e).into()
        }
        BasicError::ShieldedEncryptedNoteSizeMismatchError(e) => {
            generic_consensus_error!(ShieldedEncryptedNoteSizeMismatchError, e).into()
        }
        BasicError::ShieldedImplicitFeeCapExceededError(e) => {
            generic_consensus_error!(ShieldedImplicitFeeCapExceededError, e).into()
        }
        BasicError::ShieldedInvalidDenominationError(e) => {
            generic_consensus_error!(ShieldedInvalidDenominationError, e).into()
        }
        BasicError::TokenPricingScheduleEmptyError(e) => {
            generic_consensus_error!(TokenPricingScheduleEmptyError, e).into()
        }
        BasicError::DataContractInvalidRequiredFieldsUpdateError(e) => {
            generic_consensus_error!(DataContractInvalidRequiredFieldsUpdateError, e).into()
        }
        BasicError::ContractGroupMembershipsOverLimitError(e) => {
            generic_consensus_error!(ContractGroupMembershipsOverLimitError, e).into()
        }
        BasicError::DuplicateContractGroupMembershipError(e) => {
            generic_consensus_error!(DuplicateContractGroupMembershipError, e).into()
        }
        BasicError::RedundantContractGroupMembershipError(e) => {
            generic_consensus_error!(RedundantContractGroupMembershipError, e).into()
        }
        BasicError::ContractGroupMemberNotInContractError(e) => {
            generic_consensus_error!(ContractGroupMemberNotInContractError, e).into()
        }
        BasicError::InvalidContractGroupAdminsError(e) => {
            generic_consensus_error!(InvalidContractGroupAdminsError, e).into()
        }
        BasicError::InvalidContractGroupNameLengthError(e) => {
            generic_consensus_error!(InvalidContractGroupNameLengthError, e).into()
        }
        BasicError::InvalidContractGroupDescriptionLengthError(e) => {
            generic_consensus_error!(InvalidContractGroupDescriptionLengthError, e).into()
        }
        BasicError::IdentityPublicKeyLimitsNotAllowedError(e) => {
            generic_consensus_error!(IdentityPublicKeyLimitsNotAllowedError, e).into()
        }
        BasicError::InvalidIdentityPublicKeyBudgetError(e) => {
            generic_consensus_error!(InvalidIdentityPublicKeyBudgetError, e).into()
        }
        BasicError::IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError(e) => {
            generic_consensus_error!(
                IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError,
                e
            )
            .into()
        }
        BasicError::IdentityKeyLimitsUpdateEmptyError(e) => {
            generic_consensus_error!(IdentityKeyLimitsUpdateEmptyError, e).into()
        }
        BasicError::PreProgrammedDistributionAmountOverLimitError(e) => {
            generic_consensus_error!(PreProgrammedDistributionAmountOverLimitError, e).into()
        }
        BasicError::InvalidContractModerationConfigError(e) => {
            generic_consensus_error!(InvalidContractModerationConfigError, e).into()
        }
        BasicError::ContractModerationSelfTargetError(e) => {
            generic_consensus_error!(ContractModerationSelfTargetError, e).into()
        }
        BasicError::DocumentActionFeesWithoutModerationError(e) => {
            generic_consensus_error!(DocumentActionFeesWithoutModerationError, e).into()
        }
        BasicError::ContractModerationReasonTooLongError(e) => {
            generic_consensus_error!(ContractModerationReasonTooLongError, e).into()
        }
        BasicError::ModerationCharterMalformedFieldError(e) => {
            generic_consensus_error!(ModerationCharterMalformedFieldError, e).into()
        }
        BasicError::ModerationCharterRewardSplitNotOneHundredError(e) => {
            generic_consensus_error!(ModerationCharterRewardSplitNotOneHundredError, e).into()
        }
        BasicError::InvalidContractModerationReasonDocumentsError(e) => {
            generic_consensus_error!(InvalidContractModerationReasonDocumentsError, e).into()
        }
        BasicError::InvalidEncryptedPropertyShapeError(e) => {
            generic_consensus_error!(InvalidEncryptedPropertyShapeError, e).into()
        }
        BasicError::DocumentPropertyMaxBytesExceededError(e) => {
            generic_consensus_error!(DocumentPropertyMaxBytesExceededError, e).into()
        }
        BasicError::DocumentPropertyConstraintViolatedError(e) => {
            generic_consensus_error!(DocumentPropertyConstraintViolatedError, e).into()
        }
        BasicError::DocumentPropertyNotGeneratedError(e) => {
            generic_consensus_error!(DocumentPropertyNotGeneratedError, e).into()
        }
        BasicError::InvalidContractModerationDocumentFieldsError(e) => {
            generic_consensus_error!(InvalidContractModerationDocumentFieldsError, e).into()
        }
        BasicError::InvalidContractFeeSharesError(e) => {
            generic_consensus_error!(InvalidContractFeeSharesError, e).into()
        }
        BasicError::InvalidFeeShareAmountError(e) => {
            generic_consensus_error!(InvalidFeeShareAmountError, e).into()
        }
        BasicError::FeeShareTransferToOurselfError(e) => {
            generic_consensus_error!(FeeShareTransferToOurselfError, e).into()
        }
        BasicError::InvalidFeeSharePriceError(e) => {
            generic_consensus_error!(InvalidFeeSharePriceError, e).into()
        }
        BasicError::InvalidFeeShareAgreedPriceError(e) => {
            generic_consensus_error!(InvalidFeeShareAgreedPriceError, e).into()
        }
        BasicError::FeeSharePurchaseFromOurselfError(e) => {
            generic_consensus_error!(FeeSharePurchaseFromOurselfError, e).into()
        }
        BasicError::DocumentReferencePreimageInvalidError(e) => {
            generic_consensus_error!(DocumentReferencePreimageInvalidError, e).into()
        }
        BasicError::TokenShieldedPoolIncompatibleRulesError(e) => {
            generic_consensus_error!(TokenShieldedPoolIncompatibleRulesError, e).into()
        }
        BasicError::NonTransferableTokenShieldedPoolError(e) => {
            generic_consensus_error!(NonTransferableTokenShieldedPoolError, e).into()
        }
        BasicError::NonTransferableTokenPaymentMustBurnError(e) => {
            generic_consensus_error!(NonTransferableTokenPaymentMustBurnError, e).into()
        }
        BasicError::NonTransferableTokenTradeableError(e) => {
            generic_consensus_error!(NonTransferableTokenTradeableError, e).into()
        }
        BasicError::DataContractCompiledMaxSizeExceededError(e) => {
            generic_consensus_error!(DataContractCompiledMaxSizeExceededError, e).into()
        }
        BasicError::DecisionProposalFundMismatchError(e) => {
            generic_consensus_error!(DecisionProposalFundMismatchError, e).into()
        }
        BasicError::InvalidDecisionProposalRuleError(e) => {
            generic_consensus_error!(InvalidDecisionProposalRuleError, e).into()
        }
        BasicError::DocumentTypePrivateError(e) => {
            generic_consensus_error!(DocumentTypePrivateError, e).into()
        }
        BasicError::InvalidPrivateDocumentEntryCountError(e) => {
            generic_consensus_error!(InvalidPrivateDocumentEntryCountError, e).into()
        }
        BasicError::InvalidPrivateDocumentEntrySizeError(e) => {
            generic_consensus_error!(InvalidPrivateDocumentEntrySizeError, e).into()
        }
        BasicError::DuplicatePrivateDocumentEntryError(e) => {
            generic_consensus_error!(DuplicatePrivateDocumentEntryError, e).into()
        }
        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e) => {
            generic_consensus_error!(IdentityPublicKeyTypeNotAllowedForPurposeError, e).into()
        }
        BasicError::InvalidDocumentTypeDefinitionError(e) => {
            generic_consensus_error!(InvalidDocumentTypeDefinitionError, e).into()
        }
        BasicError::InvalidSmartContractTransitionError(e) => {
            generic_consensus_error!(InvalidSmartContractTransitionError, e).into()
        }
        BasicError::InvalidSmartContractManifestError(e) => {
            generic_consensus_error!(InvalidSmartContractManifestError, e).into()
        }
        BasicError::InvalidSmartContractModuleError(e) => {
            generic_consensus_error!(InvalidSmartContractModuleError, e).into()
        }
        BasicError::DataContractMaxSerializedSizeExceededError(e) => {
            generic_consensus_error!(DataContractMaxSerializedSizeExceededError, e).into()
        }
        BasicError::DataContractExpandedDefinitionsSizeExceededError(e) => {
            generic_consensus_error!(DataContractExpandedDefinitionsSizeExceededError, e).into()
        }
        BasicError::DeprecatedPlatformAddressTypeError(e) => {
            generic_consensus_error!(DeprecatedPlatformAddressTypeError, e).into()
        }
        BasicError::ClassicalIdentityPublicKeyNotAllowedError(e) => {
            generic_consensus_error!(ClassicalIdentityPublicKeyNotAllowedError, e).into()
        }
        BasicError::TemporaryIdentityPublicKeyBudgetError(e) => {
            generic_consensus_error!(TemporaryIdentityPublicKeyBudgetError, e).into()
        }
        BasicError::InvalidPrivateDocumentTargetCountError(e) => {
            generic_consensus_error!(InvalidPrivateDocumentTargetCountError, e).into()
        }
        BasicError::DuplicatePrivateDocumentTargetError(e) => {
            generic_consensus_error!(DuplicatePrivateDocumentTargetError, e).into()
        }
        BasicError::DocumentGeneratedPropertiesTooLargeError(e) => {
            generic_consensus_error!(DocumentGeneratedPropertiesTooLargeError, e).into()
        }
        BasicError::DocumentPatternMatchFeeLimitExceededError(e) => {
            generic_consensus_error!(DocumentPatternMatchFeeLimitExceededError, e).into()
        }
        BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(e) => generic_consensus_error!(
            IdentityPublicKeyTypeNotAllowedForMasterError,
            e,
            public_key_id -> u32
        )
        .into(),
        BasicError::NonIncreasingBatchNonceError(e) => {
            generic_consensus_error!(NonIncreasingBatchNonceError, e, item_index -> u16).into()
        }
        BasicError::MultipleBatchShieldedBundlesError(e) => {
            generic_consensus_error!(MultipleBatchShieldedBundlesError, e, item_index -> u16).into()
        }
        BasicError::BatchDocumentEraseError(e) => {
            generic_consensus_error!(BatchDocumentEraseError, e, item_index -> u16).into()
        }
        BasicError::BatchMintMissingRecipientError(e) => {
            generic_consensus_error!(BatchMintMissingRecipientError, e, item_index -> u16).into()
        }
    }
}

fn from_signature_error(signature_error: &SignatureError) -> JsValue {
    match signature_error {
        SignatureError::MissingPublicKeyError(err) => MissingPublicKeyErrorWasm::from(err).into(),
        SignatureError::InvalidIdentityPublicKeyTypeError(err) => {
            InvalidIdentityPublicKeyTypeErrorWasm::from(err).into()
        }
        SignatureError::InvalidStateTransitionSignatureError(err) => {
            InvalidStateTransitionSignatureErrorWasm::from(err).into()
        }
        SignatureError::IdentityNotFoundError(err) => IdentityNotFoundErrorWasm::from(err).into(),
        SignatureError::InvalidSignaturePublicKeySecurityLevelError(err) => {
            InvalidSignaturePublicKeySecurityLevelErrorWasm::from(err).into()
        }
        SignatureError::PublicKeyIsDisabledError(err) => {
            PublicKeyIsDisabledErrorWasm::from(err).into()
        }
        SignatureError::PublicKeySecurityLevelNotMetError(err) => {
            PublicKeySecurityLevelNotMetErrorWasm::from(err).into()
        }
        SignatureError::WrongPublicKeyPurposeError(err) => {
            WrongPublicKeyPurposeErrorWasm::from(err).into()
        }
        SignatureError::SignatureShouldNotBePresentError(err) => {
            SignatureShouldNotBePresentErrorWasm::from(err).into()
        }
        SignatureError::BasicECDSAError(err) => BasicECDSAErrorWasm::from(err).into(),
        SignatureError::BasicBLSError(err) => BasicBLSErrorWasm::from(err).into(),
        SignatureError::InvalidSignaturePublicKeyPurposeError(err) => {
            InvalidSignaturePublicKeyPurposeErrorWasm::from(err).into()
        }
        SignatureError::ContractBoundedKeyNonBatchError(err) => {
            ContractBoundedKeyNonBatchErrorWasm::from(err).into()
        }
        SignatureError::ContractBoundedKeyOutOfBoundsError(err) => {
            ContractBoundedKeyOutOfBoundsErrorWasm::from(err).into()
        }
        SignatureError::UncompressedPublicKeyNotAllowedError(err) => {
            UncompressedPublicKeyNotAllowedErrorWasm::from(err).into()
        }
        SignatureError::PublicKeyBudgetExhaustedError(e) => {
            generic_consensus_error!(PublicKeyBudgetExhaustedError, e).into()
        }
        SignatureError::PublicKeyExpiredError(e) => {
            generic_consensus_error!(PublicKeyExpiredError, e).into()
        }
        SignatureError::PublicKeyWithLimitsCannotUpdateKeyLimitsError(e) => {
            generic_consensus_error!(PublicKeyWithLimitsCannotUpdateKeyLimitsError, e).into()
        }
        SignatureError::PublicKeyWithLimitsCannotSignDataContractTransitionError(e) => {
            generic_consensus_error!(PublicKeyWithLimitsCannotSignDataContractTransitionError, e)
                .into()
        }
        SignatureError::BasicMLDSAError(e) => generic_consensus_error!(BasicMLDSAError, e).into(),
        SignatureError::BasicSLHDSAError(e) => generic_consensus_error!(BasicSLHDSAError, e).into(),
        SignatureError::BasicECDSAP384Error(e) => {
            generic_consensus_error!(BasicECDSAP384Error, e).into()
        }
        SignatureError::BasicMLDSA44Error(e) => {
            generic_consensus_error!(BasicMLDSA44Error, e).into()
        }
        SignatureError::BasicMLDSAECDSAP384Error(e) => {
            generic_consensus_error!(BasicMLDSAECDSAP384Error, e).into()
        }
    }
}

pub fn from_consensus_error(consensus_error: DPPConsensusError) -> JsValue {
    from_consensus_error_ref(&consensus_error)
}
