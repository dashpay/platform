use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

use crate::consensus::basic::contract_group::{
    ContractGroupMemberNotInContractError, ContractGroupMembershipsOverLimitError,
    DuplicateContractGroupMembershipError, InvalidContractGroupAdminsError,
    InvalidContractGroupDescriptionLengthError, InvalidContractGroupNameLengthError,
    RedundantContractGroupMembershipError,
};
use crate::consensus::basic::contract_moderation::{
    ContractModerationReasonTooLongError, ContractModerationSelfTargetError,
    DocumentActionFeesWithoutModerationError, FeeSharePurchaseFromOurselfError,
    FeeShareTransferToOurselfError, InvalidContractFeeSharesError,
    InvalidContractModerationConfigError, InvalidContractModerationDocumentFieldsError,
    InvalidContractModerationReasonDocumentsError, InvalidFeeShareAgreedPriceError,
    InvalidFeeShareAmountError, InvalidFeeSharePriceError,
};
use crate::consensus::basic::data_contract::data_contract_max_depth_exceed_error::DataContractMaxDepthExceedError;
use crate::consensus::basic::data_contract::{
    ContestedUniqueIndexOnMutableDocumentTypeError, ContestedUniqueIndexWithUniqueIndexError,
    DataContractCompiledMaxSizeExceededError, DataContractExpandedDefinitionsSizeExceededError,
    DataContractHaveNewUniqueIndexError, DataContractImmutablePropertiesUpdateError,
    DataContractInvalidIndexDefinitionUpdateError, DataContractInvalidRequiredFieldsUpdateError,
    DataContractMaxSerializedSizeExceededError, DataContractTokenConfigurationUpdateError,
    DataContractUniqueIndicesChangedError, DecimalsOverLimitError, DuplicateIndexError,
    DuplicateIndexNameError, GroupExceedsMaxMembersError, GroupHasTooFewMembersError,
    GroupMemberHasPowerOfZeroError, GroupMemberHasPowerOverLimitError,
    GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError, GroupPositionDoesNotExistError,
    GroupRequiredPowerIsInvalidError, GroupTotalPowerLessThanRequiredError,
    IncompatibleDataContractSchemaError, IncompatibleDocumentTypeSchemaError,
    IncompatibleRe2PatternError, InvalidCompoundIndexError, InvalidDataContractIdError,
    InvalidDataContractVersionError, InvalidDocumentTypeDefinitionError,
    InvalidDocumentTypeNameError, InvalidDocumentTypeRequiredSecurityLevelError,
    InvalidIndexPropertyTypeError, InvalidIndexedPropertyConstraintError,
    InvalidKeywordCharacterError, InvalidTokenBaseSupplyError,
    InvalidTokenDistributionFunctionDivideByZeroError,
    InvalidTokenDistributionFunctionIncoherenceError,
    InvalidTokenDistributionFunctionInvalidParameterError,
    InvalidTokenDistributionFunctionInvalidParameterTupleError, InvalidTokenLanguageCodeError,
    InvalidTokenNameCharacterError, InvalidTokenNameLengthError, MainGroupIsNotDefinedError,
    NewTokensDestinationIdentityOptionRequiredError, NonContiguousContractGroupPositionsError,
    NonContiguousContractTokenPositionsError, NonTransferableTokenPaymentMustBurnError,
    NonTransferableTokenShieldedPoolError, NonTransferableTokenTradeableError,
    PreProgrammedDistributionAmountOverLimitError, RedundantDocumentPaidForByTokenWithContractId,
    SystemPropertyIndexAlreadyPresentError, TokenShieldedPoolIncompatibleRulesError,
    UndefinedIndexPropertyError, UniqueIndicesLimitReachedError,
    UnknownDocumentCreationRestrictionModeError, UnknownGasFeesPaidByError,
    UnknownSecurityLevelError, UnknownStorageKeyRequirementsError, UnknownTradeModeError,
    UnknownTransferableTypeError,
};
use crate::consensus::basic::data_contract::{
    InvalidJsonSchemaRefError, TokenPaymentByBurningOnlyAllowedOnInternalTokenError,
    UnknownDocumentActionTokenEffectError,
};
use crate::consensus::basic::decision_proposal::{
    DecisionProposalFundMismatchError, InvalidDecisionProposalRuleError,
};
use crate::consensus::basic::decode::{
    ProtocolVersionParsingError, SerializedObjectParsingError, VersionError,
};
use crate::consensus::basic::document::{
    BatchDocumentEraseError, BatchMintMissingRecipientError,
    ContestedDocumentsTemporarilyNotAllowedError, DataContractNotPresentError,
    DocumentCreationNotAllowedError, DocumentFieldMaxSizeExceededError,
    DocumentGeneratedPropertiesTooLargeError, DocumentPropertyConstraintViolatedError,
    DocumentPropertyMaxBytesExceededError, DocumentPropertyNotDistinctError,
    DocumentPropertyNotGeneratedError, DocumentReferencePreimageInvalidError,
    DocumentTransitionsAreAbsentError, DocumentTypePrivateError,
    DuplicateDocumentTransitionsWithIdsError, DuplicateDocumentTransitionsWithIndicesError,
    DuplicatePrivateDocumentEntryError, DuplicatePrivateDocumentTargetError,
    InconsistentCompoundIndexDataError, InvalidDocumentTransitionActionError,
    InvalidDocumentTransitionIdError, InvalidDocumentTypeError, InvalidEncryptedPropertyShapeError,
    InvalidPrivateDocumentEntryCountError, InvalidPrivateDocumentEntrySizeError,
    InvalidPrivateDocumentTargetCountError, MaxDocumentsTransitionsExceededError,
    MissingDataContractIdBasicError, MissingDocumentTransitionActionError,
    MissingDocumentTransitionTypeError, MissingDocumentTypeError,
    MissingPositionsInDocumentTypePropertiesError, MultipleBatchShieldedBundlesError,
    NonIncreasingBatchNonceError, NonceOutOfBoundsError, RandomDrawWorkExceededError,
};
use crate::consensus::basic::identity::ClassicalIdentityPublicKeyNotAllowedError;
use crate::consensus::basic::identity::ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError;
use crate::consensus::basic::identity::IdentityKeyLimitsUpdateEmptyError;
use crate::consensus::basic::identity::IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError;
use crate::consensus::basic::identity::IdentityPublicKeyTypeNotAllowedForMasterError;
use crate::consensus::basic::identity::IdentityPublicKeyTypeNotAllowedForPurposeError;
use crate::consensus::basic::identity::TemporaryIdentityPublicKeyBudgetError;
use crate::consensus::basic::identity::{
    DataContractBoundsNotPresentError, DisablingKeyIdAlsoBeingAddedInSameTransitionError,
    DuplicatedIdentityPublicKeyBasicError, DuplicatedIdentityPublicKeyIdBasicError,
    IdentityAssetLockProofLockedTransactionMismatchError,
    IdentityAssetLockStateTransitionReplayError, IdentityAssetLockTransactionIsNotFoundError,
    IdentityAssetLockTransactionOutPointAlreadyConsumedError,
    IdentityAssetLockTransactionOutPointNotEnoughBalanceError,
    IdentityAssetLockTransactionOutputNotFoundError,
    IdentityAssetLockTransactionTooManyInputsError, IdentityCreditTransferToSelfError,
    IdentityPublicKeyLimitsNotAllowedError, InvalidAssetLockProofCoreChainHeightError,
    InvalidAssetLockProofTransactionHeightError, InvalidAssetLockTransactionOutputReturnSizeError,
    InvalidCreditWithdrawalTransitionCoreFeeError,
    InvalidCreditWithdrawalTransitionOutputScriptError,
    InvalidIdentityAssetLockProofChainLockValidationError,
    InvalidIdentityAssetLockTransactionError, InvalidIdentityAssetLockTransactionOutputError,
    InvalidIdentityCreditTransferAmountError, InvalidIdentityCreditWithdrawalTransitionAmountError,
    InvalidIdentityKeySignatureError, InvalidIdentityPublicKeyBudgetError,
    InvalidIdentityPublicKeyDataError, InvalidIdentityPublicKeySecurityLevelError,
    InvalidIdentityUpdateTransitionDisableKeysError, InvalidIdentityUpdateTransitionEmptyError,
    InvalidInstantAssetLockProofError, InvalidInstantAssetLockProofSignatureError,
    InvalidKeyPurposeForContractBoundsError, MissingMasterPublicKeyError,
    NotImplementedCreditWithdrawalTransitionPoolingError, TooManyMasterPublicKeyError,
    WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError,
};
use crate::consensus::basic::invalid_identifier_error::InvalidIdentifierError;
use crate::consensus::basic::moderation_charter::{
    ModerationCharterMalformedFieldError, ModerationCharterRewardSplitNotOneHundredError,
};
use crate::consensus::basic::state_transition::{
    DeprecatedPlatformAddressTypeError, FeeStrategyDuplicateError, FeeStrategyEmptyError,
    FeeStrategyIndexOutOfBoundsError, FeeStrategyTooManyStepsError, InputBelowMinimumError,
    InputOutputBalanceMismatchError, InputWitnessCountMismatchError, InputsNotLessThanOutputsError,
    InsufficientFundingAmountError, InvalidRemainderOutputCountError,
    InvalidStateTransitionTypeError, MissingStateTransitionTypeError, OutputAddressAlsoInputError,
    OutputBelowMinimumError, OutputsNotGreaterThanInputsError, ShieldedEmptyProofError,
    ShieldedEncryptedNoteSizeMismatchError, ShieldedImplicitFeeCapExceededError,
    ShieldedInvalidDenominationError, ShieldedInvalidValueBalanceError, ShieldedNoActionsError,
    ShieldedTooManyActionsError, ShieldedZeroAnchorError,
    StateTransitionMaxExpiringTreesExceededError, StateTransitionMaxExpiringWeightExceededError,
    StateTransitionMaxSizeExceededError, StateTransitionNotActiveError,
    StateTransitionTakesTooLongError, TransitionNoInputsError, TransitionNoOutputsError,
    TransitionOverMaxInputsError, TransitionOverMaxOutputsError, WithdrawalBalanceMismatchError,
    WithdrawalBelowMinAmountError,
};
use crate::consensus::basic::{
    IncompatibleProtocolVersionError, UnsupportedFeatureError, UnsupportedProtocolVersionError,
};
use crate::consensus::ConsensusError;

use super::data_contract::{
    DuplicateKeywordsError, InvalidDescriptionLengthError, InvalidKeywordLengthError,
    TooManyKeywordsError,
};
use crate::consensus::basic::group::GroupActionNotAllowedOnTransitionError;
use crate::consensus::basic::overflow_error::OverflowError;
use crate::consensus::basic::token::{
    ChoosingTokenMintRecipientNotAllowedError, ContractHasNoTokensError,
    DestinationIdentityForTokenMintingNotSetError, InvalidActionIdError, InvalidTokenAmountError,
    InvalidTokenConfigUpdateNoChangeError, InvalidTokenDistributionBlockIntervalTooShortError,
    InvalidTokenDistributionEpochIntervalTooShortError,
    InvalidTokenDistributionTimeIntervalNotMinuteAlignedError,
    InvalidTokenDistributionTimeIntervalTooShortError, InvalidTokenIdError,
    InvalidTokenNoteTooBigError, InvalidTokenOncePerIdentityDistributionAmountError,
    InvalidTokenPositionError, MissingDefaultLocalizationError,
    TokenNoteOnlyAllowedWhenProposerError, TokenPricingScheduleEmptyError,
    TokenTransferToOurselfError,
};
use crate::consensus::basic::unsupported_version_error::UnsupportedVersionError;
use crate::consensus::basic::value_error::ValueError;
use crate::consensus::basic::{
    json_schema_compilation_error::JsonSchemaCompilationError, json_schema_error::JsonSchemaError,
};
use crate::consensus::state::identity::master_public_key_update_error::MasterPublicKeyUpdateError;
use crate::data_contract::errors::DataContractError;

#[allow(clippy::large_enum_variant)]
#[derive(
    Error,
    Debug,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    Encode,
    Decode,
    PartialEq,
    Clone,
    DecodeUntrusted,
)]
pub enum BasicError {
    /*

    DO NOT CHANGE ORDER OF VARIANTS WITHOUT INTRODUCING OF NEW VERSION

    */
    // Decoding
    #[error(transparent)]
    ProtocolVersionParsingError(ProtocolVersionParsingError),

    #[error(transparent)]
    VersionError(VersionError),

    #[error(transparent)]
    ContractError(DataContractError),

    #[error(transparent)]
    UnknownSecurityLevelError(UnknownSecurityLevelError),

    #[error(transparent)]
    UnknownStorageKeyRequirementsError(UnknownStorageKeyRequirementsError),

    #[error(transparent)]
    UnknownTransferableTypeError(UnknownTransferableTypeError),

    #[error(transparent)]
    UnknownTradeModeError(UnknownTradeModeError),

    #[error(transparent)]
    UnknownDocumentCreationRestrictionModeError(UnknownDocumentCreationRestrictionModeError),

    #[error(transparent)]
    SerializedObjectParsingError(SerializedObjectParsingError),

    #[error(transparent)]
    UnsupportedProtocolVersionError(UnsupportedProtocolVersionError),

    #[error(transparent)]
    UnsupportedVersionError(UnsupportedVersionError),

    #[error(transparent)]
    IncompatibleProtocolVersionError(IncompatibleProtocolVersionError),

    // Structure error
    #[error(transparent)]
    JsonSchemaCompilationError(JsonSchemaCompilationError),

    #[error(transparent)]
    JsonSchemaError(JsonSchemaError),

    #[error(transparent)]
    InvalidIdentifierError(InvalidIdentifierError),

    #[error(transparent)]
    ValueError(ValueError),

    // DataContract
    #[error(transparent)]
    DataContractMaxDepthExceedError(DataContractMaxDepthExceedError),

    #[error(transparent)]
    DuplicateIndexError(DuplicateIndexError),

    #[error(transparent)]
    IncompatibleRe2PatternError(IncompatibleRe2PatternError),

    #[error(transparent)]
    InvalidCompoundIndexError(InvalidCompoundIndexError),

    #[error(transparent)]
    InvalidDataContractIdError(InvalidDataContractIdError),

    #[error(transparent)]
    InvalidIndexedPropertyConstraintError(InvalidIndexedPropertyConstraintError),

    #[error(transparent)]
    InvalidIndexPropertyTypeError(InvalidIndexPropertyTypeError),

    #[error(transparent)]
    InvalidJsonSchemaRefError(InvalidJsonSchemaRefError),

    #[error(transparent)]
    SystemPropertyIndexAlreadyPresentError(SystemPropertyIndexAlreadyPresentError),

    #[error(transparent)]
    UndefinedIndexPropertyError(UndefinedIndexPropertyError),

    #[error(transparent)]
    UniqueIndicesLimitReachedError(UniqueIndicesLimitReachedError),

    #[error(transparent)]
    DuplicateIndexNameError(DuplicateIndexNameError),

    #[error(transparent)]
    InvalidDataContractVersionError(InvalidDataContractVersionError),

    #[error(transparent)]
    IncompatibleDataContractSchemaError(IncompatibleDataContractSchemaError),

    #[error(transparent)]
    DataContractImmutablePropertiesUpdateError(DataContractImmutablePropertiesUpdateError),

    #[error(transparent)]
    DataContractUniqueIndicesChangedError(DataContractUniqueIndicesChangedError),

    #[error(transparent)]
    DataContractInvalidIndexDefinitionUpdateError(DataContractInvalidIndexDefinitionUpdateError),

    #[error(transparent)]
    DataContractHaveNewUniqueIndexError(DataContractHaveNewUniqueIndexError),

    // Document
    #[error(transparent)]
    DataContractNotPresentError(DataContractNotPresentError),

    #[error(transparent)]
    DocumentCreationNotAllowedError(DocumentCreationNotAllowedError),

    #[error(transparent)]
    DataContractBoundsNotPresentError(DataContractBoundsNotPresentError),

    #[error(transparent)]
    DuplicateDocumentTransitionsWithIdsError(DuplicateDocumentTransitionsWithIdsError),

    #[error(transparent)]
    DuplicateDocumentTransitionsWithIndicesError(DuplicateDocumentTransitionsWithIndicesError),

    #[error(transparent)]
    NonceOutOfBoundsError(NonceOutOfBoundsError),

    #[error(transparent)]
    InconsistentCompoundIndexDataError(InconsistentCompoundIndexDataError),

    #[error(transparent)]
    InvalidDocumentTransitionActionError(InvalidDocumentTransitionActionError),

    #[error(transparent)]
    InvalidDocumentTransitionIdError(InvalidDocumentTransitionIdError),

    #[error(transparent)]
    InvalidDocumentTypeError(InvalidDocumentTypeError),

    #[error(transparent)]
    MissingPositionsInDocumentTypePropertiesError(MissingPositionsInDocumentTypePropertiesError),

    #[error(transparent)]
    MissingDataContractIdBasicError(MissingDataContractIdBasicError),

    #[error(transparent)]
    MissingDocumentTransitionActionError(MissingDocumentTransitionActionError),

    #[error(transparent)]
    MissingDocumentTransitionTypeError(MissingDocumentTransitionTypeError),

    #[error(transparent)]
    MissingDocumentTypeError(MissingDocumentTypeError),

    #[error(transparent)]
    MaxDocumentsTransitionsExceededError(MaxDocumentsTransitionsExceededError),

    // Identity
    #[error(transparent)]
    DuplicatedIdentityPublicKeyBasicError(DuplicatedIdentityPublicKeyBasicError),

    #[error(transparent)]
    DuplicatedIdentityPublicKeyIdBasicError(DuplicatedIdentityPublicKeyIdBasicError),

    #[error(transparent)]
    DisablingKeyIdAlsoBeingAddedInSameTransitionError(
        DisablingKeyIdAlsoBeingAddedInSameTransitionError,
    ),

    #[error(transparent)]
    IdentityAssetLockProofLockedTransactionMismatchError(
        IdentityAssetLockProofLockedTransactionMismatchError,
    ),

    #[error(transparent)]
    IdentityAssetLockTransactionIsNotFoundError(IdentityAssetLockTransactionIsNotFoundError),

    #[error(transparent)]
    IdentityAssetLockTransactionOutPointAlreadyConsumedError(
        IdentityAssetLockTransactionOutPointAlreadyConsumedError,
    ),

    #[error(transparent)]
    IdentityAssetLockTransactionOutPointNotEnoughBalanceError(
        IdentityAssetLockTransactionOutPointNotEnoughBalanceError,
    ),

    #[error(transparent)]
    IdentityAssetLockStateTransitionReplayError(IdentityAssetLockStateTransitionReplayError),

    #[error(transparent)]
    IdentityAssetLockTransactionOutputNotFoundError(
        IdentityAssetLockTransactionOutputNotFoundError,
    ),

    #[error(transparent)]
    InvalidAssetLockProofCoreChainHeightError(InvalidAssetLockProofCoreChainHeightError),

    #[error(transparent)]
    InvalidIdentityAssetLockProofChainLockValidationError(
        InvalidIdentityAssetLockProofChainLockValidationError,
    ),

    #[error(transparent)]
    InvalidAssetLockProofTransactionHeightError(InvalidAssetLockProofTransactionHeightError),

    #[error(transparent)]
    InvalidAssetLockTransactionOutputReturnSizeError(
        InvalidAssetLockTransactionOutputReturnSizeError,
    ),

    #[error(transparent)]
    InvalidIdentityAssetLockTransactionError(InvalidIdentityAssetLockTransactionError),

    #[error(transparent)]
    InvalidIdentityAssetLockTransactionOutputError(InvalidIdentityAssetLockTransactionOutputError),

    #[error(transparent)]
    InvalidIdentityPublicKeyDataError(InvalidIdentityPublicKeyDataError),

    #[error(transparent)]
    InvalidInstantAssetLockProofError(InvalidInstantAssetLockProofError),

    #[error(transparent)]
    InvalidInstantAssetLockProofSignatureError(InvalidInstantAssetLockProofSignatureError),

    #[error(transparent)]
    MissingMasterPublicKeyError(MissingMasterPublicKeyError),

    #[error(transparent)]
    TooManyMasterPublicKeyError(TooManyMasterPublicKeyError),

    #[error(transparent)]
    MasterPublicKeyUpdateError(MasterPublicKeyUpdateError),

    #[error(transparent)]
    InvalidDocumentTypeRequiredSecurityLevelError(InvalidDocumentTypeRequiredSecurityLevelError),

    #[error(transparent)]
    InvalidIdentityPublicKeySecurityLevelError(InvalidIdentityPublicKeySecurityLevelError),

    #[error(transparent)]
    InvalidIdentityKeySignatureError(InvalidIdentityKeySignatureError),

    #[error(transparent)]
    InvalidIdentityCreditTransferAmountError(InvalidIdentityCreditTransferAmountError),

    #[error(transparent)]
    InvalidCreditWithdrawalTransitionOutputScriptError(
        InvalidCreditWithdrawalTransitionOutputScriptError,
    ),

    #[error(transparent)]
    WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError(
        WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError,
    ),

    #[error(transparent)]
    InvalidCreditWithdrawalTransitionCoreFeeError(InvalidCreditWithdrawalTransitionCoreFeeError),

    #[error(transparent)]
    InvalidIdentityCreditWithdrawalTransitionAmountError(
        InvalidIdentityCreditWithdrawalTransitionAmountError,
    ),

    #[error(transparent)]
    InvalidIdentityUpdateTransitionEmptyError(InvalidIdentityUpdateTransitionEmptyError),

    #[error(transparent)]
    InvalidIdentityUpdateTransitionDisableKeysError(
        InvalidIdentityUpdateTransitionDisableKeysError,
    ),

    #[error(transparent)]
    NotImplementedCreditWithdrawalTransitionPoolingError(
        NotImplementedCreditWithdrawalTransitionPoolingError,
    ),

    // State Transition
    #[error(transparent)]
    InvalidStateTransitionTypeError(InvalidStateTransitionTypeError),

    #[error(transparent)]
    MissingStateTransitionTypeError(MissingStateTransitionTypeError),

    #[error(transparent)]
    DocumentFieldMaxSizeExceededError(DocumentFieldMaxSizeExceededError),

    #[error(transparent)]
    StateTransitionMaxSizeExceededError(StateTransitionMaxSizeExceededError),

    #[error(transparent)]
    DocumentTransitionsAreAbsentError(DocumentTransitionsAreAbsentError),

    #[error(transparent)]
    IdentityCreditTransferToSelfError(IdentityCreditTransferToSelfError),

    #[error(transparent)]
    InvalidDocumentTypeNameError(InvalidDocumentTypeNameError),

    #[error(transparent)]
    IncompatibleDocumentTypeSchemaError(IncompatibleDocumentTypeSchemaError),

    #[error(transparent)]
    ContestedUniqueIndexOnMutableDocumentTypeError(ContestedUniqueIndexOnMutableDocumentTypeError),

    #[error(transparent)]
    ContestedUniqueIndexWithUniqueIndexError(ContestedUniqueIndexWithUniqueIndexError),

    #[error(transparent)]
    OverflowError(OverflowError),

    #[error(transparent)]
    UnsupportedFeatureError(UnsupportedFeatureError),

    #[error(transparent)]
    ContestedDocumentsTemporarilyNotAllowedError(ContestedDocumentsTemporarilyNotAllowedError),

    #[error(transparent)]
    DataContractTokenConfigurationUpdateError(DataContractTokenConfigurationUpdateError),

    #[error(transparent)]
    NonContiguousContractTokenPositionsError(NonContiguousContractTokenPositionsError),

    #[error(transparent)]
    NonContiguousContractGroupPositionsError(NonContiguousContractGroupPositionsError),

    #[error(transparent)]
    InvalidTokenBaseSupplyError(InvalidTokenBaseSupplyError),

    #[error(transparent)]
    InvalidTokenIdError(InvalidTokenIdError),

    #[error(transparent)]
    InvalidTokenAmountError(InvalidTokenAmountError),

    #[error(transparent)]
    InvalidTokenPositionError(InvalidTokenPositionError),

    #[error(transparent)]
    InvalidTokenConfigUpdateNoChangeError(InvalidTokenConfigUpdateNoChangeError),

    #[error(transparent)]
    InvalidTokenDistributionFunctionDivideByZeroError(
        InvalidTokenDistributionFunctionDivideByZeroError,
    ),

    #[error(transparent)]
    InvalidTokenDistributionFunctionInvalidParameterError(
        InvalidTokenDistributionFunctionInvalidParameterError,
    ),

    #[error(transparent)]
    InvalidTokenDistributionFunctionInvalidParameterTupleError(
        InvalidTokenDistributionFunctionInvalidParameterTupleError,
    ),

    #[error(transparent)]
    InvalidTokenDistributionFunctionIncoherenceError(
        InvalidTokenDistributionFunctionIncoherenceError,
    ),

    #[error(transparent)]
    TokenTransferToOurselfError(TokenTransferToOurselfError),

    #[error(transparent)]
    InvalidTokenNoteTooBigError(InvalidTokenNoteTooBigError),

    #[error(transparent)]
    ContractHasNoTokensError(ContractHasNoTokensError),

    #[error(transparent)]
    GroupPositionDoesNotExistError(GroupPositionDoesNotExistError),

    #[error(transparent)]
    InvalidActionIdError(InvalidActionIdError),

    #[error(transparent)]
    DestinationIdentityForTokenMintingNotSetError(DestinationIdentityForTokenMintingNotSetError),

    #[error(transparent)]
    ChoosingTokenMintRecipientNotAllowedError(ChoosingTokenMintRecipientNotAllowedError),

    #[error(transparent)]
    GroupActionNotAllowedOnTransitionError(GroupActionNotAllowedOnTransitionError),

    #[error(transparent)]
    GroupExceedsMaxMembersError(GroupExceedsMaxMembersError),

    #[error(transparent)]
    GroupMemberHasPowerOfZeroError(GroupMemberHasPowerOfZeroError),

    #[error(transparent)]
    GroupMemberHasPowerOverLimitError(GroupMemberHasPowerOverLimitError),

    #[error(transparent)]
    GroupTotalPowerLessThanRequiredError(GroupTotalPowerLessThanRequiredError),

    #[error(transparent)]
    GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError(
        GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError,
    ),

    #[error(transparent)]
    MissingDefaultLocalizationError(MissingDefaultLocalizationError),

    #[error(transparent)]
    UnknownGasFeesPaidByError(UnknownGasFeesPaidByError),

    #[error(transparent)]
    UnknownDocumentActionTokenEffectError(UnknownDocumentActionTokenEffectError),

    #[error(transparent)]
    TokenPaymentByBurningOnlyAllowedOnInternalTokenError(
        TokenPaymentByBurningOnlyAllowedOnInternalTokenError,
    ),

    #[error(transparent)]
    TooManyKeywordsError(TooManyKeywordsError),

    #[error(transparent)]
    DuplicateKeywordsError(DuplicateKeywordsError),

    #[error(transparent)]
    InvalidKeywordLengthError(InvalidKeywordLengthError),

    #[error(transparent)]
    InvalidDescriptionLengthError(InvalidDescriptionLengthError),

    #[error(transparent)]
    NewTokensDestinationIdentityOptionRequiredError(
        NewTokensDestinationIdentityOptionRequiredError,
    ),

    #[error(transparent)]
    InvalidKeywordCharacterError(InvalidKeywordCharacterError),

    #[error(transparent)]
    InvalidTokenNameCharacterError(InvalidTokenNameCharacterError),

    #[error(transparent)]
    DecimalsOverLimitError(DecimalsOverLimitError),

    #[error(transparent)]
    InvalidTokenNameLengthError(InvalidTokenNameLengthError),

    #[error(transparent)]
    InvalidTokenLanguageCodeError(InvalidTokenLanguageCodeError),

    #[error(transparent)]
    MainGroupIsNotDefinedError(MainGroupIsNotDefinedError),

    #[error(transparent)]
    GroupRequiredPowerIsInvalidError(GroupRequiredPowerIsInvalidError),

    #[error(transparent)]
    TokenNoteOnlyAllowedWhenProposerError(TokenNoteOnlyAllowedWhenProposerError),

    #[error(transparent)]
    InvalidTokenDistributionBlockIntervalTooShortError(
        InvalidTokenDistributionBlockIntervalTooShortError,
    ),

    #[error(transparent)]
    InvalidTokenDistributionTimeIntervalTooShortError(
        InvalidTokenDistributionTimeIntervalTooShortError,
    ),

    #[error(transparent)]
    InvalidTokenDistributionTimeIntervalNotMinuteAlignedError(
        InvalidTokenDistributionTimeIntervalNotMinuteAlignedError,
    ),

    #[error(transparent)]
    RedundantDocumentPaidForByTokenWithContractId(RedundantDocumentPaidForByTokenWithContractId),

    #[error(transparent)]
    GroupHasTooFewMembersError(GroupHasTooFewMembersError),

    #[error(transparent)]
    InvalidKeyPurposeForContractBoundsError(InvalidKeyPurposeForContractBoundsError),

    #[error(transparent)]
    StateTransitionNotActiveError(StateTransitionNotActiveError),

    #[error(transparent)]
    TransitionOverMaxInputsError(TransitionOverMaxInputsError),

    #[error(transparent)]
    TransitionOverMaxOutputsError(TransitionOverMaxOutputsError),

    #[error(transparent)]
    InputWitnessCountMismatchError(InputWitnessCountMismatchError),

    #[error(transparent)]
    TransitionNoInputsError(TransitionNoInputsError),

    #[error(transparent)]
    TransitionNoOutputsError(TransitionNoOutputsError),

    #[error(transparent)]
    InvalidRemainderOutputCountError(InvalidRemainderOutputCountError),

    #[error(transparent)]
    FeeStrategyEmptyError(FeeStrategyEmptyError),

    #[error(transparent)]
    FeeStrategyDuplicateError(FeeStrategyDuplicateError),

    #[error(transparent)]
    FeeStrategyIndexOutOfBoundsError(FeeStrategyIndexOutOfBoundsError),

    #[error(transparent)]
    FeeStrategyTooManyStepsError(FeeStrategyTooManyStepsError),

    #[error(transparent)]
    InputBelowMinimumError(InputBelowMinimumError),

    #[error(transparent)]
    OutputBelowMinimumError(OutputBelowMinimumError),

    #[error(transparent)]
    InputOutputBalanceMismatchError(InputOutputBalanceMismatchError),

    #[error(transparent)]
    OutputsNotGreaterThanInputsError(OutputsNotGreaterThanInputsError),

    #[error(transparent)]
    WithdrawalBalanceMismatchError(WithdrawalBalanceMismatchError),

    #[error(transparent)]
    WithdrawalBelowMinAmountError(WithdrawalBelowMinAmountError),

    #[error(transparent)]
    InsufficientFundingAmountError(InsufficientFundingAmountError),

    #[error(transparent)]
    InputsNotLessThanOutputsError(InputsNotLessThanOutputsError),

    #[error(transparent)]
    OutputAddressAlsoInputError(OutputAddressAlsoInputError),

    #[error(transparent)]
    ShieldedNoActionsError(ShieldedNoActionsError),

    #[error(transparent)]
    ShieldedTooManyActionsError(ShieldedTooManyActionsError),

    #[error(transparent)]
    ShieldedEmptyProofError(ShieldedEmptyProofError),

    #[error(transparent)]
    ShieldedZeroAnchorError(ShieldedZeroAnchorError),

    #[error(transparent)]
    ShieldedInvalidValueBalanceError(ShieldedInvalidValueBalanceError),

    #[error(transparent)]
    ShieldedEncryptedNoteSizeMismatchError(ShieldedEncryptedNoteSizeMismatchError),

    #[error(transparent)]
    IdentityAssetLockTransactionTooManyInputsError(IdentityAssetLockTransactionTooManyInputsError),

    // NOTE: `BasicError` is bincode-encoded positionally (no explicit discriminants), so new
    // variants MUST be appended at the tail — inserting mid-enum would shift the wire discriminants
    // of every following variant and mis-decode previously-encoded errors. The error-code integer
    // (codes.rs) is independent of variant order.
    #[error(transparent)]
    ShieldedImplicitFeeCapExceededError(ShieldedImplicitFeeCapExceededError),

    #[error(transparent)]
    ShieldedInvalidDenominationError(ShieldedInvalidDenominationError),

    #[error(transparent)]
    TokenPricingScheduleEmptyError(TokenPricingScheduleEmptyError),

    #[error(transparent)]
    DataContractInvalidRequiredFieldsUpdateError(DataContractInvalidRequiredFieldsUpdateError),

    // Contract groups (protocol version 14).
    #[error(transparent)]
    ContractGroupMembershipsOverLimitError(ContractGroupMembershipsOverLimitError),

    #[error(transparent)]
    DuplicateContractGroupMembershipError(DuplicateContractGroupMembershipError),

    #[error(transparent)]
    RedundantContractGroupMembershipError(RedundantContractGroupMembershipError),

    #[error(transparent)]
    ContractGroupMemberNotInContractError(ContractGroupMemberNotInContractError),

    #[error(transparent)]
    InvalidContractGroupAdminsError(InvalidContractGroupAdminsError),

    #[error(transparent)]
    InvalidContractGroupNameLengthError(InvalidContractGroupNameLengthError),

    #[error(transparent)]
    InvalidContractGroupDescriptionLengthError(InvalidContractGroupDescriptionLengthError),

    // Contract group bounds on identity keys (protocol version 14).
    #[error(transparent)]
    ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError(
        ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError,
    ),

    // Authentication key limits (protocol version 14).
    #[error(transparent)]
    IdentityPublicKeyLimitsNotAllowedError(IdentityPublicKeyLimitsNotAllowedError),

    #[error(transparent)]
    InvalidIdentityPublicKeyBudgetError(InvalidIdentityPublicKeyBudgetError),

    #[error(transparent)]
    IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError(
        IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError,
    ),

    // Identity key limits update (protocol version 14).
    #[error(transparent)]
    IdentityKeyLimitsUpdateEmptyError(IdentityKeyLimitsUpdateEmptyError),

    // Once-per-identity token distribution (protocol version 14).
    #[error(transparent)]
    InvalidTokenOncePerIdentityDistributionAmountError(
        InvalidTokenOncePerIdentityDistributionAmountError,
    ),

    // Pre-programmed distribution amounts (protocol version 14).
    #[error(transparent)]
    PreProgrammedDistributionAmountOverLimitError(PreProgrammedDistributionAmountOverLimitError),

    // Contract moderation (protocol version 14).
    #[error(transparent)]
    InvalidContractModerationConfigError(InvalidContractModerationConfigError),

    #[error(transparent)]
    ContractModerationSelfTargetError(ContractModerationSelfTargetError),

    #[error(transparent)]
    ContractModerationReasonTooLongError(ContractModerationReasonTooLongError),

    // Document action fees (protocol version 14).
    #[error(transparent)]
    DocumentActionFeesWithoutModerationError(DocumentActionFeesWithoutModerationError),

    // Documents cited by a contract moderation reason (protocol version 14).
    #[error(transparent)]
    InvalidContractModerationReasonDocumentsError(InvalidContractModerationReasonDocumentsError),

    #[error(transparent)]
    DocumentPropertyNotDistinctError(DocumentPropertyNotDistinctError),

    // The shape of an `encryptedFor` property's ciphertext (protocol version 14).
    #[error(transparent)]
    InvalidEncryptedPropertyShapeError(InvalidEncryptedPropertyShapeError),

    // Moderation charters (protocol version 14).
    #[error(transparent)]
    ModerationCharterMalformedFieldError(ModerationCharterMalformedFieldError),

    #[error(transparent)]
    ModerationCharterRewardSplitNotOneHundredError(ModerationCharterRewardSplitNotOneHundredError),

    // A string over the `maxBytes` its property declares (protocol version 14).
    #[error(transparent)]
    DocumentPropertyMaxBytesExceededError(DocumentPropertyMaxBytesExceededError),

    // A document breaking a rule of its type's `propertyConstraints` (protocol version 14).
    #[error(transparent)]
    DocumentPropertyConstraintViolatedError(DocumentPropertyConstraintViolatedError),

    // A perpetual distribution with a zero epoch interval (protocol version 14). Appended here:
    // it was first inserted mid-enum, which shifted the discriminant of every variant shipped
    // after it in 4.1.
    #[error(transparent)]
    InvalidTokenDistributionEpochIntervalTooShortError(
        InvalidTokenDistributionEpochIntervalTooShortError,
    ),

    // A `generatedFrom` string property that is not what its function generates from its params
    // (protocol version 14).
    #[error(transparent)]
    DocumentPropertyNotGeneratedError(DocumentPropertyNotGeneratedError),

    // The fields a moderator's document change sets (protocol version 14).
    #[error(transparent)]
    InvalidContractModerationDocumentFieldsError(InvalidContractModerationDocumentFieldsError),

    // A create that cannot assemble the preimage of a `refersTo` lookup key it reveals
    // (protocol version 14).
    #[error(transparent)]
    DocumentReferencePreimageInvalidError(DocumentReferencePreimageInvalidError),

    // A token opting into a shielded pool keeps no freeze rules (protocol version 14).
    #[error(transparent)]
    TokenShieldedPoolIncompatibleRulesError(TokenShieldedPoolIncompatibleRulesError),

    // A non-transferable token cannot have a shielded pool (protocol version 14).
    #[error(transparent)]
    NonTransferableTokenShieldedPoolError(NonTransferableTokenShieldedPoolError),

    // A document type pays its contract's own non-transferable token to the contract owner
    // instead of burning it (protocol version 14).
    #[error(transparent)]
    NonTransferableTokenPaymentMustBurnError(NonTransferableTokenPaymentMustBurnError),

    // A non-transferable token cannot be tradeable (protocol version 15).
    #[error(transparent)]
    NonTransferableTokenTradeableError(NonTransferableTokenTradeableError),

    // A contract whose compiled form would be over `max_compiled_contract_size`
    // (protocol version 15).
    #[error(transparent)]
    DataContractCompiledMaxSizeExceededError(DataContractCompiledMaxSizeExceededError),

    // Decision proposals (protocol version 15): a create stating the wrong fund, and one whose
    // rule makes no poll the system limits allow.
    #[error(transparent)]
    DecisionProposalFundMismatchError(DecisionProposalFundMismatchError),

    #[error(transparent)]
    InvalidDecisionProposalRuleError(InvalidDecisionProposalRuleError),

    // A Batch document transition on a private document type (protocol version 15).
    #[error(transparent)]
    DocumentTypePrivateError(DocumentTypePrivateError),

    // A `PrivateDocumentCreateFromShieldedPool` (protocol version 15) with no entry or too
    // many, or an entry that is empty, over the cap or not the size of the first.
    #[error(transparent)]
    InvalidPrivateDocumentEntryCountError(InvalidPrivateDocumentEntryCountError),

    #[error(transparent)]
    InvalidPrivateDocumentEntrySizeError(InvalidPrivateDocumentEntrySizeError),

    #[error(transparent)]
    DuplicatePrivateDocumentEntryError(DuplicatePrivateDocumentEntryError),

    // A key registered for a purpose its key type cannot serve (protocol version 16).
    #[error(transparent)]
    IdentityPublicKeyTypeNotAllowedForPurposeError(IdentityPublicKeyTypeNotAllowedForPurposeError),

    // A document type's typed definition that breaks a rule of registration (protocol
    // version 16).
    #[error(transparent)]
    InvalidDocumentTypeDefinitionError(InvalidDocumentTypeDefinitionError),

    // A contract over the size Drive stores a contract at, measured in schema form, which a
    // transition carrying typed definitions can reach (protocol version 16).
    #[error(transparent)]
    DataContractMaxSerializedSizeExceededError(DataContractMaxSerializedSizeExceededError),

    // A contract whose document types expand past the most a contract's may, every reference
    // to one of its definitions written out (protocol version 16).
    #[error(transparent)]
    DataContractExpandedDefinitionsSizeExceededError(
        DataContractExpandedDefinitionsSizeExceededError,
    ),

    // A transition crediting a platform address of a type that may no longer receive credits,
    // P2PKH or P2SH (protocol version 16).
    #[error(transparent)]
    DeprecatedPlatformAddressTypeError(DeprecatedPlatformAddressTypeError),

    // A key of a classical key type registered where its type is not allowed (protocol
    // version 16).
    #[error(transparent)]
    ClassicalIdentityPublicKeyNotAllowedError(ClassicalIdentityPublicKeyNotAllowedError),

    #[error(transparent)]
    NonIncreasingBatchNonceError(NonIncreasingBatchNonceError),

    #[error(transparent)]
    MultipleBatchShieldedBundlesError(MultipleBatchShieldedBundlesError),

    #[error(transparent)]
    BatchDocumentEraseError(BatchDocumentEraseError),

    #[error(transparent)]
    BatchMintMissingRecipientError(BatchMintMissingRecipientError),

    // A temporary classical key added without a total budget, or with one above the most such
    // a key may carry (protocol version 16).
    #[error(transparent)]
    TemporaryIdentityPublicKeyBudgetError(TemporaryIdentityPublicKeyBudgetError),

    // A private document create of version 1 naming no target or too many, and one naming a
    // store twice (protocol version 16).
    #[error(transparent)]
    InvalidPrivateDocumentTargetCountError(InvalidPrivateDocumentTargetCountError),

    #[error(transparent)]
    DuplicatePrivateDocumentTargetError(DuplicatePrivateDocumentTargetError),

    // The `generatedFrom` properties a document leaves out take more text than the platform
    // writes into one document (protocol version 16).
    #[error(transparent)]
    DocumentGeneratedPropertiesTooLargeError(DocumentGeneratedPropertiesTooLargeError),

    // A key of a post-quantum key type added at MASTER, whose type may not be a master key
    // (protocol version 16).
    #[error(transparent)]
    IdentityPublicKeyTypeNotAllowedForMasterError(IdentityPublicKeyTypeNotAllowedForMasterError),

    // A contract's fee shares declaration (`config.feeShares`) breaking one of its pure-data
    // rules. From protocol version 16.
    #[error(transparent)]
    InvalidContractFeeSharesError(InvalidContractFeeSharesError),

    // A fee share transition (the `share` kind of a batch) naming no shares or more than a
    // contract can have. From protocol version 16.
    #[error(transparent)]
    InvalidFeeShareAmountError(InvalidFeeShareAmountError),

    // A transfer of fee shares to the identity that signs it. From protocol version 16.
    #[error(transparent)]
    FeeShareTransferToOurselfError(FeeShareTransferToOurselfError),

    // An offer of fee shares for sale at no credits a share, or costing as a whole more
    // credits than there are. From protocol version 16.
    #[error(transparent)]
    InvalidFeeSharePriceError(InvalidFeeSharePriceError),

    // A purchase of fee shares agreeing to a price no offer could ask for. From protocol version 16.
    #[error(transparent)]
    InvalidFeeShareAgreedPriceError(InvalidFeeShareAgreedPriceError),

    // A purchase of fee shares from the identity that signs it. From protocol version 16.
    #[error(transparent)]
    FeeSharePurchaseFromOurselfError(FeeSharePurchaseFromOurselfError),

    // The documents of one state transition ask for more draw work than a block may (protocol
    // version 17).
    #[error(transparent)]
    RandomDrawWorkExceededError(RandomDrawWorkExceededError),

    #[error(transparent)]
    StateTransitionTakesTooLongError(StateTransitionTakesTooLongError),

    #[error(transparent)]
    StateTransitionMaxExpiringTreesExceededError(StateTransitionMaxExpiringTreesExceededError),

    #[error(transparent)]
    StateTransitionMaxExpiringWeightExceededError(StateTransitionMaxExpiringWeightExceededError),
}

impl From<BasicError> for ConsensusError {
    fn from(error: BasicError) -> Self {
        Self::BasicError(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::PlatformAddress;
    use crate::consensus::basic::document::PropertyConstraintViolation;
    use crate::identity::{KeyType, Purpose, SecurityLevel};
    use platform_value::Identifier;

    /// `BasicError` is bincode-encoded positionally, so a variant inserted anywhere but the tail
    /// shifts the wire discriminant of every variant after it. These are the frozen
    /// discriminants of the last variants: a new variant goes after them, and gets its own
    /// line here.
    fn discriminant_of(error: BasicError) -> u32 {
        let bytes = bincode::encode_to_vec(error, bincode::config::standard())
            .expect("expected to encode the basic error");
        let (discriminant, _): (u32, usize) =
            bincode::decode_from_slice(&bytes, bincode::config::standard())
                .expect("expected to decode the discriminant");
        discriminant
    }

    #[test]
    fn basic_error_tail_discriminants_are_frozen() {
        // Identity key limits update (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::IdentityKeyLimitsUpdateEmptyError(
                IdentityKeyLimitsUpdateEmptyError::new(1)
            )),
            185
        );
        // Once-per-identity token distribution (protocol version 14).
        assert_eq!(
            discriminant_of(
                BasicError::InvalidTokenOncePerIdentityDistributionAmountError(
                    InvalidTokenOncePerIdentityDistributionAmountError::new(0, 1)
                )
            ),
            186
        );
        // Pre-programmed distribution amounts (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::PreProgrammedDistributionAmountOverLimitError(
                PreProgrammedDistributionAmountOverLimitError::new(0, 100)
            )),
            187
        );
        // Contract moderation (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::InvalidContractModerationConfigError(
                InvalidContractModerationConfigError::new("reason".to_string())
            )),
            188
        );
        assert_eq!(
            discriminant_of(BasicError::ContractModerationSelfTargetError(
                ContractModerationSelfTargetError::new(Identifier::from([1; 32]))
            )),
            189
        );
        assert_eq!(
            discriminant_of(BasicError::ContractModerationReasonTooLongError(
                ContractModerationReasonTooLongError::new(1025, 1024)
            )),
            190
        );
        // Document action fees (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::DocumentActionFeesWithoutModerationError(
                DocumentActionFeesWithoutModerationError::new("post".to_string())
            )),
            191
        );
        // Documents cited by a contract moderation reason (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::InvalidContractModerationReasonDocumentsError(
                InvalidContractModerationReasonDocumentsError::new("x".to_string())
            )),
            192
        );
        // A `distinctFrom` identifier property equal to what it must differ from (protocol
        // version 14).
        assert_eq!(
            discriminant_of(BasicError::DocumentPropertyNotDistinctError(
                DocumentPropertyNotDistinctError::new(
                    "post".to_string(),
                    "delegateId".to_string(),
                    "$ownerId".to_string(),
                )
            )),
            193
        );
        // The shape of an `encryptedFor` property's ciphertext (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::InvalidEncryptedPropertyShapeError(
                InvalidEncryptedPropertyShapeError::new(
                    "encryptedMessage".to_string(),
                    "ecdh-secp256k1-aes256-cbc".to_string(),
                    47,
                    32,
                    16
                )
            )),
            194
        );
        // Moderation charters (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::ModerationCharterMalformedFieldError(
                ModerationCharterMalformedFieldError::new(
                    "rewardSplit".to_string(),
                    "reason".to_string()
                )
            )),
            195
        );
        assert_eq!(
            discriminant_of(BasicError::ModerationCharterRewardSplitNotOneHundredError(
                ModerationCharterRewardSplitNotOneHundredError::new(10, 40, 40)
            )),
            196
        );
        // A string over its property's `maxBytes` (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::DocumentPropertyMaxBytesExceededError(
                DocumentPropertyMaxBytesExceededError::new("description".to_string(), 4097, 4096)
            )),
            197
        );
        // A document breaking a rule of its type's `propertyConstraints` (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::DocumentPropertyConstraintViolatedError(
                DocumentPropertyConstraintViolatedError::new(
                    "order".to_string(),
                    "depositCoversOrder".to_string(),
                    PropertyConstraintViolation::NotMet,
                )
            )),
            198
        );
        // A perpetual distribution with a zero epoch interval (protocol version 14).
        assert_eq!(
            discriminant_of(
                BasicError::InvalidTokenDistributionEpochIntervalTooShortError(
                    InvalidTokenDistributionEpochIntervalTooShortError::new(0)
                )
            ),
            199
        );
        // A `generatedFrom` property that is not what its function generates (protocol
        // version 14).
        assert_eq!(
            discriminant_of(BasicError::DocumentPropertyNotGeneratedError(
                DocumentPropertyNotGeneratedError::new(
                    "domain".to_string(),
                    "normalizedLabel".to_string(),
                    "sys.stringTransformations.homographSafeASCII".to_string(),
                    vec!["label".to_string()],
                )
            )),
            200
        );
        // The fields a moderator's document change sets (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::InvalidContractModerationDocumentFieldsError(
                InvalidContractModerationDocumentFieldsError::new("no field".to_string())
            )),
            201
        );
        // A create that cannot assemble the preimage of a `refersTo` lookup key it reveals
        // (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::DocumentReferencePreimageInvalidError(
                DocumentReferencePreimageInvalidError::new(
                    "domain".to_string(),
                    "$creatorId".to_string(),
                    "normalizedLabel".to_string(),
                    "reason".to_string(),
                )
            )),
            202
        );
        // A token opting into a shielded pool keeps no freeze rules (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::TokenShieldedPoolIncompatibleRulesError(
                TokenShieldedPoolIncompatibleRulesError::new(0, "freezeRules".to_string())
            )),
            203
        );
        // A non-transferable token with a shielded pool (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::NonTransferableTokenShieldedPoolError(
                NonTransferableTokenShieldedPoolError::new(0)
            )),
            204
        );
        // A document type paying its own non-transferable token to the contract owner
        // (protocol version 14).
        assert_eq!(
            discriminant_of(BasicError::NonTransferableTokenPaymentMustBurnError(
                NonTransferableTokenPaymentMustBurnError::new(0, "create".to_string())
            )),
            205
        );
        // A non-transferable token that is tradeable (protocol version 15).
        assert_eq!(
            discriminant_of(BasicError::NonTransferableTokenTradeableError(
                NonTransferableTokenTradeableError::new(0)
            )),
            206
        );
        // A contract compiled over its cap (protocol version 15).
        assert_eq!(
            discriminant_of(BasicError::DataContractCompiledMaxSizeExceededError(
                DataContractCompiledMaxSizeExceededError::new(0, 0)
            )),
            207
        );
        // Decision proposals (protocol version 15).
        assert_eq!(
            discriminant_of(BasicError::DecisionProposalFundMismatchError(
                DecisionProposalFundMismatchError::new(Identifier::from([1; 32]), 1, None)
            )),
            208
        );
        assert_eq!(
            discriminant_of(BasicError::InvalidDecisionProposalRuleError(
                InvalidDecisionProposalRuleError::new(
                    Identifier::from([1; 32]),
                    "reason".to_string()
                )
            )),
            209
        );
        // A Batch document transition on a private document type (protocol version 15): the
        // tail of the enum.
        assert_eq!(
            discriminant_of(BasicError::DocumentTypePrivateError(
                DocumentTypePrivateError::new(Identifier::from([1; 32]), "entry".to_string())
            )),
            210
        );
        // A `PrivateDocumentCreateFromShieldedPool`'s entries (protocol version 15): the tail
        // of the enum.
        assert_eq!(
            discriminant_of(BasicError::InvalidPrivateDocumentEntryCountError(
                InvalidPrivateDocumentEntryCountError::new(17, 16)
            )),
            211
        );
        assert_eq!(
            discriminant_of(BasicError::InvalidPrivateDocumentEntrySizeError(
                InvalidPrivateDocumentEntrySizeError::new(1, 584, 585, 4096)
            )),
            212
        );
        assert_eq!(
            discriminant_of(BasicError::DuplicatePrivateDocumentEntryError(
                DuplicatePrivateDocumentEntryError::new(0, 3)
            )),
            213
        );
        // A key registered for a purpose its key type cannot serve (protocol version 16).
        assert_eq!(
            discriminant_of(BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(
                IdentityPublicKeyTypeNotAllowedForPurposeError::new(
                    1,
                    KeyType::ML_DSA_65,
                    Purpose::ENCRYPTION
                )
            )),
            214
        );
        // A document type's typed definition that breaks a rule of registration (protocol
        // version 16).
        assert_eq!(
            discriminant_of(BasicError::InvalidDocumentTypeDefinitionError(
                InvalidDocumentTypeDefinitionError::new(
                    "note".to_string(),
                    "indices".to_string(),
                    "reason".to_string()
                )
            )),
            215
        );
        // A contract over the size Drive stores a contract at, in schema form (protocol
        // version 16).
        assert_eq!(
            discriminant_of(BasicError::DataContractMaxSerializedSizeExceededError(
                DataContractMaxSerializedSizeExceededError::new(65_001, 65_000)
            )),
            216
        );
        // A contract whose document types expand past the cap (protocol version 16).
        assert_eq!(
            discriminant_of(
                BasicError::DataContractExpandedDefinitionsSizeExceededError(
                    DataContractExpandedDefinitionsSizeExceededError::new(262_145, 262_144)
                )
            ),
            217
        );
        // A transition crediting a P2PKH or a P2SH address (protocol version 16).
        assert_eq!(
            discriminant_of(BasicError::DeprecatedPlatformAddressTypeError(
                DeprecatedPlatformAddressTypeError::new(PlatformAddress::P2pkh([1; 20]))
            )),
            218
        );
        // A key of a classical key type registered where its type is not allowed (protocol
        // version 16).
        assert_eq!(
            discriminant_of(BasicError::ClassicalIdentityPublicKeyNotAllowedError(
                ClassicalIdentityPublicKeyNotAllowedError::new(
                    1,
                    KeyType::ECDSA_P384,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::HIGH
                )
            )),
            219
        );
        assert_eq!(
            discriminant_of(BasicError::NonIncreasingBatchNonceError(
                NonIncreasingBatchNonceError::new(1)
            )),
            220
        );
        assert_eq!(
            discriminant_of(BasicError::MultipleBatchShieldedBundlesError(
                MultipleBatchShieldedBundlesError::new(1)
            )),
            221
        );
        assert_eq!(
            discriminant_of(BasicError::BatchDocumentEraseError(
                BatchDocumentEraseError::new(1)
            )),
            222
        );
        assert_eq!(
            discriminant_of(BasicError::BatchMintMissingRecipientError(
                BatchMintMissingRecipientError::new(1)
            )),
            223
        );
        // A temporary classical key without a budget such a key may carry (protocol version
        // 16).
        assert_eq!(
            discriminant_of(BasicError::TemporaryIdentityPublicKeyBudgetError(
                TemporaryIdentityPublicKeyBudgetError::new(1, None, 2)
            )),
            224
        );
        // The targets of a private document create of version 1 (protocol version 16).
        assert_eq!(
            discriminant_of(BasicError::InvalidPrivateDocumentTargetCountError(
                InvalidPrivateDocumentTargetCountError::new(5, 4)
            )),
            225
        );
        assert_eq!(
            discriminant_of(BasicError::DuplicatePrivateDocumentTargetError(
                DuplicatePrivateDocumentTargetError::new(0, 1)
            )),
            226
        );
        // The generated text the platform writes into one document (protocol version 16).
        assert_eq!(
            discriminant_of(BasicError::DocumentGeneratedPropertiesTooLargeError(
                DocumentGeneratedPropertiesTooLargeError::new(
                    "note".to_string(),
                    "lowerBody".to_string(),
                    65_535
                )
            )),
            227
        );
        // A key type that may not be a master key (protocol version 16).
        assert_eq!(
            discriminant_of(BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(
                IdentityPublicKeyTypeNotAllowedForMasterError::new(1, KeyType::ML_DSA_65)
            )),
            228
        );
        // A contract's fee shares declaration breaking one of its rules.
        assert_eq!(
            discriminant_of(BasicError::InvalidContractFeeSharesError(
                InvalidContractFeeSharesError::new("reason".to_string())
            )),
            229
        );
        // A fee share transition naming a number of shares no contract can have.
        assert_eq!(
            discriminant_of(BasicError::InvalidFeeShareAmountError(
                InvalidFeeShareAmountError::new(Identifier::from([1; 32]), 0, 1_000_000)
            )),
            230
        );
        // A transfer of fee shares to the signer.
        assert_eq!(
            discriminant_of(BasicError::FeeShareTransferToOurselfError(
                FeeShareTransferToOurselfError::new(
                    Identifier::from([1; 32]),
                    Identifier::from([2; 32])
                )
            )),
            231
        );
        // An offer of fee shares at a price no offer may have.
        assert_eq!(
            discriminant_of(BasicError::InvalidFeeSharePriceError(
                InvalidFeeSharePriceError::new(Identifier::from([1; 32]), 5, 0, 9)
            )),
            232
        );
        // A purchase of fee shares agreeing to a price no offer could ask for.
        assert_eq!(
            discriminant_of(BasicError::InvalidFeeShareAgreedPriceError(
                InvalidFeeShareAgreedPriceError::new(Identifier::from([1; 32]), 5, 4, 9)
            )),
            233
        );
        // A purchase of fee shares from the signer.
        assert_eq!(
            discriminant_of(BasicError::FeeSharePurchaseFromOurselfError(
                FeeSharePurchaseFromOurselfError::new(
                    Identifier::from([1; 32]),
                    Identifier::from([2; 32])
                )
            )),
            234
        );
        // Documents that ask for more draw work than a block may (protocol version 17).
        assert_eq!(
            discriminant_of(BasicError::RandomDrawWorkExceededError(
                RandomDrawWorkExceededError::new(2, 1)
            )),
            235
        );
        // One that no block has time for (protocol version 18).
        assert_eq!(
            discriminant_of(BasicError::StateTransitionTakesTooLongError(
                StateTransitionTakesTooLongError::new(2, 1)
            )),
            236
        );
        // One that creates more trees than blocks can remove (protocol version 18).
        assert_eq!(
            discriminant_of(BasicError::StateTransitionMaxExpiringTreesExceededError(
                StateTransitionMaxExpiringTreesExceededError::new(2, 1)
            )),
            237
        );
        // One whose documents expire faster than blocks delete them (protocol version 18).
        assert_eq!(
            discriminant_of(BasicError::StateTransitionMaxExpiringWeightExceededError(
                StateTransitionMaxExpiringWeightExceededError::new(2, 1)
            )),
            238
        );
    }

    /// The variants that shipped in 4.1 keep the discriminants they were released with, so an
    /// SDK built against 4.1 decodes the errors of a newer node as the same variants. A variant
    /// inserted anywhere before the tail moves these and fails this test.
    #[test]
    fn should_keep_the_discriminants_shipped_in_4_1() {
        assert_eq!(
            discriminant_of(BasicError::RedundantDocumentPaidForByTokenWithContractId(
                RedundantDocumentPaidForByTokenWithContractId::new(Identifier::from([1; 32]))
            )),
            140
        );
        // The last variant released in 4.1.
        assert_eq!(
            discriminant_of(BasicError::TokenPricingScheduleEmptyError(
                TokenPricingScheduleEmptyError::new(Identifier::from([1; 32]))
            )),
            172
        );
    }
}
