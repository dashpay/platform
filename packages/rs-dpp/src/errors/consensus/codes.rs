use crate::consensus::signature::SignatureError;
use crate::consensus::state::data_trigger::DataTriggerError;
use crate::data_contract::errors::DataContractError;

use crate::errors::consensus::{
    basic::BasicError, fee::fee_error::FeeError, state::state_error::StateError, ConsensusError,
};

pub trait ErrorWithCode {
    /// Returns the error code
    fn code(&self) -> u32;
}

impl ErrorWithCode for ConsensusError {
    fn code(&self) -> u32 {
        match self {
            Self::BasicError(e) => e.code(),
            Self::SignatureError(e) => e.code(),
            Self::StateError(e) => e.code(),
            Self::FeeError(e) => e.code(),

            #[cfg(test)]
            ConsensusError::TestConsensusError(_) => 1000,
            ConsensusError::DefaultError => 1, // this should never happen
        }
    }
}
impl ErrorWithCode for BasicError {
    fn code(&self) -> u32 {
        match self {
            // Versioning Errors: 10000-10099
            Self::UnsupportedVersionError(_) => 10000,
            Self::ProtocolVersionParsingError { .. } => 10001,
            Self::SerializedObjectParsingError { .. } => 10002,
            Self::UnsupportedProtocolVersionError(_) => 10003,
            Self::IncompatibleProtocolVersionError(_) => 10004,
            Self::VersionError(_) => 10005,
            Self::UnsupportedFeatureError(_) => 10006,

            // Structure Errors: 10100-10199
            Self::JsonSchemaCompilationError(..) => 10100,
            Self::JsonSchemaError(_) => 10101,
            Self::InvalidIdentifierError { .. } => 10102,
            Self::ValueError(_) => 10103,

            // DataContract Errors: 10200-10349
            Self::DataContractMaxDepthExceedError { .. } => 10200,
            Self::DuplicateIndexError { .. } => 10201,
            Self::IncompatibleRe2PatternError { .. } => 10202,
            Self::InvalidCompoundIndexError { .. } => 10203,
            Self::InvalidDataContractIdError { .. } => 10204,
            Self::InvalidIndexedPropertyConstraintError { .. } => 10205,
            Self::InvalidIndexPropertyTypeError { .. } => 10206,
            Self::InvalidJsonSchemaRefError { .. } => 10207,
            Self::SystemPropertyIndexAlreadyPresentError { .. } => 10208,
            Self::UndefinedIndexPropertyError { .. } => 10209,
            Self::UniqueIndicesLimitReachedError { .. } => 10210,
            Self::DuplicateIndexNameError { .. } => 10211,
            Self::InvalidDataContractVersionError { .. } => 10212,
            Self::IncompatibleDataContractSchemaError { .. } => 10213,
            Self::ContractError(DataContractError::DocumentTypesAreMissingError { .. }) => 10214,
            Self::DataContractImmutablePropertiesUpdateError { .. } => 10215,
            Self::DataContractUniqueIndicesChangedError { .. } => 10216,
            Self::DataContractInvalidIndexDefinitionUpdateError { .. } => 10217,
            Self::DataContractHaveNewUniqueIndexError { .. } => 10218,
            Self::InvalidDocumentTypeRequiredSecurityLevelError { .. } => 10219,
            Self::UnknownSecurityLevelError { .. } => 10220,
            Self::UnknownStorageKeyRequirementsError { .. } => 10221,
            Self::ContractError(DataContractError::DecodingContractError { .. }) => 10222,
            Self::ContractError(DataContractError::DecodingDocumentError { .. }) => 10223,
            Self::ContractError(DataContractError::InvalidDocumentTypeError { .. }) => 10224,
            Self::ContractError(DataContractError::MissingRequiredKey(_)) => 10225,
            Self::ContractError(DataContractError::FieldRequirementUnmet(_)) => 10226,
            Self::ContractError(DataContractError::KeyWrongType(_)) => 10227,
            Self::ContractError(DataContractError::ValueWrongType(_)) => 10228,
            Self::ContractError(DataContractError::ValueDecodingError(_)) => 10229,
            Self::ContractError(DataContractError::EncodingDataStructureNotSupported(_)) => 10230,
            Self::ContractError(DataContractError::InvalidContractStructure(_)) => 10231,
            Self::ContractError(DataContractError::DocumentTypeNotFound(_)) => 10232,
            Self::ContractError(DataContractError::DocumentTypeFieldNotFound(_)) => 10233,
            Self::ContractError(DataContractError::ReferenceDefinitionNotFound(_)) => 10234,
            Self::ContractError(DataContractError::DocumentOwnerIdMissing(_)) => 10235,
            Self::ContractError(DataContractError::DocumentIdMissing(_)) => 10236,
            Self::ContractError(DataContractError::Unsupported(_)) => 10237,
            Self::ContractError(DataContractError::CorruptedSerialization(_)) => 10238,
            Self::ContractError(DataContractError::JsonSchema(_)) => 10239,
            Self::ContractError(DataContractError::InvalidURI(_)) => 10240,
            Self::ContractError(DataContractError::KeyWrongBounds(_)) => 10241,
            Self::ContractError(DataContractError::KeyValueMustExist(_)) => 10242,
            Self::UnknownTransferableTypeError { .. } => 10243,
            Self::UnknownTradeModeError { .. } => 10244,
            Self::UnknownDocumentCreationRestrictionModeError { .. } => 10245,
            Self::IncompatibleDocumentTypeSchemaError { .. } => 10246,
            Self::ContractError(DataContractError::RegexError(_)) => 10247,
            Self::ContestedUniqueIndexOnMutableDocumentTypeError(_) => 10248,
            Self::ContestedUniqueIndexWithUniqueIndexError(_) => 10249,
            Self::DataContractTokenConfigurationUpdateError { .. } => 10250,
            Self::InvalidTokenBaseSupplyError(_) => 10251,
            Self::NonContiguousContractGroupPositionsError(_) => 10252,
            Self::NonContiguousContractTokenPositionsError(_) => 10253,
            Self::InvalidTokenDistributionFunctionDivideByZeroError(_) => 10254,
            Self::InvalidTokenDistributionFunctionInvalidParameterError(_) => 10255,
            Self::InvalidTokenDistributionFunctionInvalidParameterTupleError(_) => 10256,
            Self::InvalidTokenDistributionFunctionIncoherenceError(_) => 10257,
            Self::MissingDefaultLocalizationError(_) => 10258,
            Self::UnknownGasFeesPaidByError(_) => 10259,
            Self::UnknownDocumentActionTokenEffectError(_) => 10260,
            Self::TokenPaymentByBurningOnlyAllowedOnInternalTokenError(_) => 10261,
            Self::TooManyKeywordsError(_) => 10262,
            Self::DuplicateKeywordsError(_) => 10263,
            Self::InvalidDescriptionLengthError(_) => 10264,
            Self::NewTokensDestinationIdentityOptionRequiredError(_) => 10265,
            Self::InvalidTokenNameCharacterError(_) => 10266,
            Self::InvalidTokenNameLengthError(_) => 10267,
            Self::InvalidTokenLanguageCodeError(_) => 10268,
            Self::InvalidKeywordCharacterError(_) => 10269,
            Self::InvalidKeywordLengthError(_) => 10270,
            Self::DecimalsOverLimitError(_) => 10271,
            Self::InvalidTokenDistributionBlockIntervalTooShortError(_) => 10272,
            Self::InvalidTokenDistributionTimeIntervalTooShortError(_) => 10273,
            Self::InvalidTokenDistributionTimeIntervalNotMinuteAlignedError(_) => 10274,
            Self::RedundantDocumentPaidForByTokenWithContractId(_) => 10275,
            Self::DataContractInvalidRequiredFieldsUpdateError { .. } => 10276,
            Self::PreProgrammedDistributionAmountOverLimitError(_) => 10277,
            Self::TokenShieldedPoolIncompatibleRulesError(_) => 10278,
            Self::NonTransferableTokenShieldedPoolError(_) => 10279,
            Self::NonTransferableTokenPaymentMustBurnError(_) => 10280,
            Self::NonTransferableTokenTradeableError(_) => 10281,
            Self::DataContractCompiledMaxSizeExceededError(_) => 10282,
            Self::ContractError(DataContractError::DecodedValueBudgetExceeded(_)) => 10283,
            Self::InvalidDocumentTypeDefinitionError(_) => 10284,
            Self::DataContractMaxSerializedSizeExceededError(_) => 10285,
            Self::DataContractExpandedDefinitionsSizeExceededError(_) => 10286,

            // Group Errors: 10350-10399
            Self::GroupPositionDoesNotExistError(_) => 10350,
            Self::GroupActionNotAllowedOnTransitionError(_) => 10351,
            Self::GroupTotalPowerLessThanRequiredError(_) => 10352,
            Self::GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError(_) => 10353,
            Self::GroupExceedsMaxMembersError(_) => 10354,
            Self::GroupMemberHasPowerOfZeroError(_) => 10355,
            Self::GroupMemberHasPowerOverLimitError(_) => 10356,
            Self::MainGroupIsNotDefinedError(_) => 10357,
            Self::GroupRequiredPowerIsInvalidError(_) => 10358,
            Self::GroupHasTooFewMembersError(_) => 10359,

            // Contract groups
            Self::ContractGroupMembershipsOverLimitError(_) => 10360,
            Self::DuplicateContractGroupMembershipError(_) => 10361,
            Self::RedundantContractGroupMembershipError(_) => 10362,
            Self::ContractGroupMemberNotInContractError(_) => 10363,
            Self::InvalidContractGroupAdminsError(_) => 10364,
            // 10365 is unassigned: the registrant-not-owner rule became inexpressible when the
            // owner left the wire, before protocol version 14 shipped.
            Self::InvalidContractGroupNameLengthError(_) => 10366,
            Self::InvalidContractGroupDescriptionLengthError(_) => 10367,

            // Document Errors: 10400-10449
            Self::DataContractNotPresentError { .. } => 10400,
            Self::DuplicateDocumentTransitionsWithIdsError { .. } => 10401,
            Self::DuplicateDocumentTransitionsWithIndicesError { .. } => 10402,
            Self::InconsistentCompoundIndexDataError { .. } => 10403,
            Self::InvalidDocumentTransitionActionError { .. } => 10404,
            Self::InvalidDocumentTransitionIdError { .. } => 10405,
            Self::InvalidDocumentTypeError { .. } => 10406,
            Self::MissingDataContractIdBasicError { .. } => 10407,
            Self::MissingDocumentTransitionActionError { .. } => 10408,
            Self::MissingDocumentTransitionTypeError { .. } => 10409,
            Self::MissingDocumentTypeError { .. } => 10410,
            Self::MissingPositionsInDocumentTypePropertiesError { .. } => 10411,
            Self::MaxDocumentsTransitionsExceededError { .. } => 10412,
            Self::DocumentTransitionsAreAbsentError { .. } => 10413,
            Self::NonceOutOfBoundsError(_) => 10414,
            Self::InvalidDocumentTypeNameError(_) => 10415,
            Self::DocumentCreationNotAllowedError(_) => 10416,
            Self::DocumentFieldMaxSizeExceededError(_) => 10417,
            Self::ContestedDocumentsTemporarilyNotAllowedError(_) => 10418,
            Self::DocumentPropertyNotDistinctError(_) => 10419,
            Self::InvalidEncryptedPropertyShapeError(_) => 10420,
            Self::DocumentPropertyMaxBytesExceededError(_) => 10421,
            Self::DocumentPropertyConstraintViolatedError(_) => 10422,
            Self::DocumentReferencePreimageInvalidError(_) => 10423,
            Self::DocumentPropertyNotGeneratedError(_) => 10424,
            Self::DocumentTypePrivateError(_) => 10425,
            Self::InvalidPrivateDocumentEntryCountError(_) => 10426,
            Self::InvalidPrivateDocumentEntrySizeError(_) => 10427,
            Self::DuplicatePrivateDocumentEntryError(_) => 10428,

            // Token Errors: 10450-10499
            Self::InvalidTokenIdError(_) => 10450,
            Self::InvalidTokenPositionError(_) => 10451,
            Self::InvalidActionIdError(_) => 10452,
            Self::ContractHasNoTokensError(_) => 10453,
            Self::DestinationIdentityForTokenMintingNotSetError(_) => 10454,
            Self::ChoosingTokenMintRecipientNotAllowedError(_) => 10455,
            Self::TokenTransferToOurselfError(_) => 10456,
            Self::InvalidTokenConfigUpdateNoChangeError(_) => 10457,
            Self::InvalidTokenAmountError(_) => 10458,
            Self::InvalidTokenNoteTooBigError(_) => 10459,
            Self::TokenNoteOnlyAllowedWhenProposerError(_) => 10460,
            Self::TokenPricingScheduleEmptyError(_) => 10461,

            // Identity Errors: 10500-10599
            Self::DuplicatedIdentityPublicKeyBasicError(_) => 10500,
            Self::DuplicatedIdentityPublicKeyIdBasicError(_) => 10501,
            Self::IdentityAssetLockProofLockedTransactionMismatchError(_) => 10502,
            Self::IdentityAssetLockTransactionIsNotFoundError(_) => 10503,
            Self::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_) => 10504,
            Self::IdentityAssetLockTransactionOutputNotFoundError(_) => 10505,
            Self::InvalidAssetLockProofCoreChainHeightError(_) => 10506,
            Self::InvalidAssetLockProofTransactionHeightError(_) => 10507,
            Self::InvalidAssetLockTransactionOutputReturnSizeError(_) => 10508,
            Self::InvalidIdentityAssetLockTransactionError(_) => 10509,
            Self::InvalidIdentityAssetLockTransactionOutputError(_) => 10510,
            Self::InvalidIdentityPublicKeyDataError(_) => 10511,
            Self::InvalidInstantAssetLockProofError(_) => 10512,
            Self::InvalidInstantAssetLockProofSignatureError(_) => 10513,
            Self::InvalidIdentityAssetLockProofChainLockValidationError(_) => 10514,
            Self::DataContractBoundsNotPresentError(_) => 10515,
            Self::DisablingKeyIdAlsoBeingAddedInSameTransitionError(_) => 10516,
            Self::MissingMasterPublicKeyError(_) => 10517,
            Self::TooManyMasterPublicKeyError(_) => 10518,
            Self::InvalidIdentityPublicKeySecurityLevelError(_) => 10519,
            Self::InvalidIdentityKeySignatureError { .. } => 10520,
            Self::InvalidCreditWithdrawalTransitionOutputScriptError(_) => 10521,
            Self::InvalidCreditWithdrawalTransitionCoreFeeError(_) => 10522,
            Self::NotImplementedCreditWithdrawalTransitionPoolingError(_) => 10523,
            Self::InvalidIdentityCreditTransferAmountError(_) => 10524,
            Self::InvalidIdentityCreditWithdrawalTransitionAmountError(_) => 10525,
            Self::InvalidIdentityUpdateTransitionEmptyError(_) => 10526,
            Self::InvalidIdentityUpdateTransitionDisableKeysError(_) => 10527,
            Self::IdentityCreditTransferToSelfError(_) => 10528,
            Self::MasterPublicKeyUpdateError(_) => 10529,
            Self::IdentityAssetLockTransactionOutPointNotEnoughBalanceError(_) => 10530,
            Self::IdentityAssetLockStateTransitionReplayError(_) => 10531,
            Self::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError(_) => 10532,
            Self::InvalidKeyPurposeForContractBoundsError(_) => 10533,
            Self::IdentityAssetLockTransactionTooManyInputsError(_) => 10534,
            Self::ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError(_) => 10535,
            Self::IdentityPublicKeyLimitsNotAllowedError(_) => 10536,
            Self::InvalidIdentityPublicKeyBudgetError(_) => 10537,
            Self::IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError(_) => 10538,
            Self::IdentityKeyLimitsUpdateEmptyError(_) => 10539,
            Self::IdentityPublicKeyTypeNotAllowedForPurposeError(_) => 10540,
            Self::ClassicalIdentityPublicKeyNotAllowedError(_) => 10541,

            // State Transition Errors: 10600-10699
            Self::InvalidStateTransitionTypeError { .. } => 10600,
            Self::MissingStateTransitionTypeError { .. } => 10601,
            Self::StateTransitionMaxSizeExceededError { .. } => 10602,
            Self::StateTransitionNotActiveError(_) => 10603,

            // General Errors 10700-10799
            Self::OverflowError(_) => 10700,

            // Address Errors: 10800-10899
            Self::TransitionOverMaxInputsError(_) => 10800,
            Self::TransitionOverMaxOutputsError(_) => 10801,
            Self::InputWitnessCountMismatchError(_) => 10802,
            Self::TransitionNoInputsError(_) => 10803,
            Self::TransitionNoOutputsError(_) => 10804,
            Self::FeeStrategyEmptyError(_) => 10805,
            Self::FeeStrategyDuplicateError(_) => 10806,
            Self::FeeStrategyIndexOutOfBoundsError(_) => 10807,
            Self::FeeStrategyTooManyStepsError(_) => 10808,
            Self::InputBelowMinimumError(_) => 10809,
            Self::OutputBelowMinimumError(_) => 10810,
            Self::InputOutputBalanceMismatchError(_) => 10811,
            Self::OutputsNotGreaterThanInputsError(_) => 10812,
            Self::WithdrawalBalanceMismatchError(_) => 10813,
            Self::InsufficientFundingAmountError(_) => 10814,
            Self::InputsNotLessThanOutputsError(_) => 10815,
            Self::OutputAddressAlsoInputError(_) => 10816,
            Self::InvalidRemainderOutputCountError(_) => 10817,
            Self::WithdrawalBelowMinAmountError(_) => 10818,
            // Shielded transition errors (10819-10827)
            Self::ShieldedNoActionsError(_) => 10819,
            Self::ShieldedEmptyProofError(_) => 10820,
            Self::ShieldedZeroAnchorError(_) => 10821,
            Self::ShieldedInvalidValueBalanceError(_) => 10822,
            Self::ShieldedEncryptedNoteSizeMismatchError(_) => 10823,
            Self::ShieldedTooManyActionsError(_) => 10825,
            Self::ShieldedImplicitFeeCapExceededError(_) => 10826,
            Self::ShieldedInvalidDenominationError(_) => 10827,
            Self::InvalidTokenDistributionEpochIntervalTooShortError(_) => 10828,
            Self::InvalidTokenOncePerIdentityDistributionAmountError(_) => 10829,
            Self::DeprecatedPlatformAddressTypeError(_) => 10830,

            // Contract Moderation Errors: 10900-10949
            Self::InvalidContractModerationConfigError(_) => 10900,
            Self::ContractModerationSelfTargetError(_) => 10901,
            Self::DocumentActionFeesWithoutModerationError(_) => 10902,
            Self::ContractModerationReasonTooLongError(_) => 10903,
            Self::InvalidContractModerationReasonDocumentsError(_) => 10904,
            Self::InvalidContractModerationDocumentFieldsError(_) => 10905,

            // Moderation Team Errors: 11000-11099
            Self::ModerationCharterMalformedFieldError(_) => 11000,
            Self::ModerationCharterRewardSplitNotOneHundredError(_) => 11001,

            // Decision Proposal Errors: 11100-11149
            Self::DecisionProposalFundMismatchError(_) => 11100,
            Self::InvalidDecisionProposalRuleError(_) => 11101,
        }
    }
}

impl ErrorWithCode for SignatureError {
    fn code(&self) -> u32 {
        match self {
            Self::IdentityNotFoundError { .. } => 20000,
            Self::InvalidIdentityPublicKeyTypeError { .. } => 20001,
            Self::InvalidStateTransitionSignatureError { .. } => 20002,
            Self::MissingPublicKeyError { .. } => 20003,
            Self::InvalidSignaturePublicKeySecurityLevelError { .. } => 20004,
            Self::WrongPublicKeyPurposeError { .. } => 20005,
            Self::PublicKeyIsDisabledError { .. } => 20006,
            Self::PublicKeySecurityLevelNotMetError { .. } => 20007,
            Self::SignatureShouldNotBePresentError(_) => 20008,
            Self::BasicECDSAError(_) => 20009,
            Self::BasicBLSError(_) => 20010,
            Self::InvalidSignaturePublicKeyPurposeError(_) => 20011,
            Self::UncompressedPublicKeyNotAllowedError(_) => 20012,
            Self::ContractBoundedKeyOutOfBoundsError(_) => 20014,
            Self::ContractBoundedKeyNonBatchError(_) => 20013,
            Self::PublicKeyBudgetExhaustedError(_) => 20015,
            Self::PublicKeyExpiredError(_) => 20016,
            Self::PublicKeyWithLimitsCannotUpdateKeyLimitsError(_) => 20017,
            Self::PublicKeyWithLimitsCannotSignDataContractTransitionError(_) => 20018,
            Self::BasicMLDSAError(_) => 20019,
            Self::BasicSLHDSAError(_) => 20020,
            Self::BasicECDSAP384Error(_) => 20021,
            Self::BasicMLDSAECDSAP384Error(_) => 20022,
            Self::BasicMLDSA44Error(_) => 20023,
        }
    }
}

impl ErrorWithCode for FeeError {
    fn code(&self) -> u32 {
        match self {
            Self::BalanceIsNotEnoughError { .. } => 30000,
        }
    }
}

impl ErrorWithCode for StateError {
    fn code(&self) -> u32 {
        match self {
            // Data contract Errors: 40000-40099
            Self::DataContractAlreadyPresentError { .. } => 40000,
            Self::DataContractIsReadonlyError { .. } => 40001,
            Self::DataContractConfigUpdateError { .. } => 40002,
            Self::DataContractUpdatePermissionError(_) => 40003,
            Self::DataContractUpdateActionNotAllowedError(_) => 40004,
            Self::PreProgrammedDistributionTimestampInPastError(_) => 40005,
            Self::IdentityInTokenConfigurationNotFoundError(_) => 40006,
            Self::IdentityMemberOfGroupNotFoundError(_) => 40007,
            Self::DataContractNotFoundError(_) => 40008,
            Self::InvalidTokenPositionStateError(_) => 40009,

            // Document Errors: 40100-40199
            Self::DocumentAlreadyPresentError { .. } => 40100,
            Self::DocumentNotFoundError { .. } => 40101,
            Self::DocumentOwnerIdMismatchError { .. } => 40102,
            Self::DocumentTimestampsMismatchError { .. } => 40103,
            Self::DocumentTimestampWindowViolationError { .. } => 40104,
            Self::DuplicateUniqueIndexError { .. } => 40105,
            Self::InvalidDocumentRevisionError { .. } => 40106,
            Self::DocumentTimestampsAreEqualError(_) => 40107,
            Self::DocumentNotForSaleError(_) => 40108,
            Self::DocumentIncorrectPurchasePriceError(_) => 40109,
            Self::DocumentContestCurrentlyLockedError(_) => 40110,
            Self::DocumentContestNotJoinableError(_) => 40111,
            Self::DocumentContestIdentityAlreadyContestantError(_) => 40112,
            Self::DocumentContestDocumentWithSameIdAlreadyPresentError(_) => 40113,
            Self::DocumentContestNotPaidForError(_) => 40114,
            Self::RequiredTokenPaymentInfoNotSetError(_) => 40115,
            Self::IdentityHasNotAgreedToPayRequiredTokenAmountError(_) => 40116,
            Self::IdentityTryingToPayWithWrongTokenError(_) => 40117,
            Self::DocumentContestIndexMismatchError(_) => 40118,
            Self::DocumentContestNotRequiredError(_) => 40119,
            Self::ReferencedEntityNotFoundError(_) => 40120,
            Self::ReferencedDocumentTypeNotFoundError(_) => 40121,
            Self::ReferencedDocumentTypeDeletableError(_) => 40122,
            Self::ReferencedIdentityKeyNotFoundError(_) => 40123,
            Self::ReferencedIdentityKeyDisabledError(_) => 40124,
            Self::ReferencedKeyIdPropertyInvalidError(_) => 40125,
            Self::ReferencedDocumentPropertyAgreementInvalidError(_) => 40126,
            Self::ReferencedDocumentPropertyMismatchError(_) => 40127,
            Self::DocumentImmutablePropertyChangedError(_) => 40128,
            Self::GasFeesPaidByNotAllowedError(_) => 40129,
            Self::InconsistentGasFeesPaidByInBatchError(_) => 40130,
            Self::ReferencedDocumentTypeNotDeletableError(_) => 40131,
            Self::DocumentActionFeeAgreementNotSetError(_) => 40132,
            Self::DocumentActionFeeAgreementMismatchError(_) => 40133,
            Self::DocumentActionFeeMultiplierNotToleratedError(_) => 40134,
            Self::ReferencedContractRequirementNotMetError(_) => 40135,
            Self::ReferencedIdentityKeyRequirementNotMetError(_) => 40136,
            Self::ReferencedDocumentLookupInvalidError(_) => 40137,
            Self::ReferencedDocumentListInvalidError(_) => 40138,
            Self::DocumentActionFeeModeratorsShareMismatchError(_) => 40139,
            Self::DocumentExpiredError(_) => 40140,
            Self::DocumentContestMaximumContendersReachedError(_) => 40141,
            Self::ReferencedDocumentRequirementNotMetError(_) => 40142,
            Self::ReferencedDocumentTypeNotModeratedError(_) => 40143,
            Self::ReferencedDocumentTypeModeratedError(_) => 40144,
            Self::ReferencedDocumentRemovedError(_) => 40145,
            Self::ReferencedDocumentTypeIndexOnlyError(_) => 40146,
            Self::DocumentDeleteConstraintViolatedError(_) => 40147,
            Self::ReferencedDocumentRuleReadInvalidError(_) => 40148,
            Self::ReferencedDocumentPrecededError(_) => 40149,
            Self::ReferencedDocumentTypePrivateError(_) => 40150,
            Self::DocumentTypeNotPrivateError(_) => 40151,
            Self::PrivateDocumentEntrySizeMismatchError(_) => 40152,
            Self::ReferencedDocumentTypeRequirementNotMetError(_) => 40153,
            Self::DocumentSumOverflowError(_) => 40154,

            // Identity Errors: 40200-40299
            Self::IdentityAlreadyExistsError(_) => 40200,
            Self::IdentityPublicKeyIsReadOnlyError { .. } => 40201,
            Self::InvalidIdentityPublicKeyIdError { .. } => 40202,
            Self::InvalidIdentityRevisionError { .. } => 40203,
            Self::InvalidIdentityNonceError(_) => 40204,
            Self::MaxIdentityPublicKeyLimitReachedError { .. } => 40205,
            Self::DuplicatedIdentityPublicKeyStateError { .. } => 40206,
            Self::DuplicatedIdentityPublicKeyIdStateError { .. } => 40207,
            Self::IdentityPublicKeyIsDisabledError { .. } => 40208,
            Self::MissingIdentityPublicKeyIdsError { .. } => 40209,
            Self::IdentityInsufficientBalanceError(_) => 40210,
            Self::IdentityPublicKeyAlreadyExistsForUniqueContractBoundsError(_) => 40211,
            Self::DocumentTypeUpdateError(_) => 40212,
            Self::MissingTransferKeyError(_) => 40214,
            Self::NoTransferKeyForCoreWithdrawalAvailableError(_) => 40215,
            Self::RecipientIdentityDoesNotExistError(_) => 40216,
            Self::IdentityToFreezeDoesNotExistError(_) => 40217,
            Self::IdentityPublicKeyBudgetExceededError(_) => 40218,
            Self::IdentityPublicKeyAlreadyExpiredError(_) => 40219,
            Self::IdentityPublicKeyLimitNotSetError(_) => 40220,
            Self::IdentityPublicKeyLimitNotRaisedError(_) => 40221,
            Self::GasSponsorInsufficientBalanceError(_) => 40222,

            // Voting Errors: 40300-40399
            Self::MasternodeNotFoundError(_) => 40300,
            Self::VotePollNotFoundError(_) => 40301,
            Self::VotePollNotAvailableForVotingError(_) => 40302,
            Self::MasternodeVotedTooManyTimesError(_) => 40303,
            Self::MasternodeVoteAlreadyPresentError(_) => 40304,
            Self::MasternodeIncorrectVotingAddressError(_) => 40305,
            Self::MasternodeIncorrectVoterIdentityIdError(_) => 40306,
            Self::VoteChoiceNotAllowedForVotePollError(_) => 40307,
            Self::YesNoVotePollNotAvailableForVotingError(_) => 40308,

            // Prefunded specialized balances Errors: 40400-40499
            Self::PrefundedSpecializedBalanceInsufficientError(_) => 40400,
            Self::PrefundedSpecializedBalanceNotFoundError(_) => 40401,

            // Data trigger errors: 40500-40699
            Self::DataTriggerError(ref e) => e.code(),

            // Address errors
            Self::AddressDoesNotExistError(_) => 40600,
            Self::AddressNotEnoughFundsError(_) => 40601,
            Self::AddressesNotEnoughFundsError(_) => 40602,
            Self::AddressInvalidNonceError(_) => 40603,

            // Token errors: 40700-40799
            Self::IdentityDoesNotHaveEnoughTokenBalanceError(_) => 40700,
            Self::UnauthorizedTokenActionError(_) => 40701,
            Self::IdentityTokenAccountFrozenError(_) => 40702,
            Self::IdentityTokenAccountNotFrozenError(_) => 40703,
            Self::TokenSettingMaxSupplyToLessThanCurrentSupplyError(_) => 40704,
            Self::TokenMintPastMaxSupplyError(_) => 40705,
            Self::NewTokensDestinationIdentityDoesNotExistError(_) => 40706,
            Self::NewAuthorizedActionTakerIdentityDoesNotExistError(_) => 40707,
            Self::NewAuthorizedActionTakerGroupDoesNotExistError(_) => 40708,
            Self::NewAuthorizedActionTakerMainGroupNotSetError(_) => 40709,
            Self::InvalidGroupPositionError(_) => 40710,
            Self::TokenIsPausedError(_) => 40711,
            Self::IdentityTokenAccountAlreadyFrozenError(_) => 40712,
            Self::TokenAlreadyPausedError(_) => 40713,
            Self::TokenNotPausedError(_) => 40714,
            Self::InvalidTokenClaimPropertyMismatch(_) => 40715,
            Self::InvalidTokenClaimNoCurrentRewards(_) => 40716,
            Self::InvalidTokenClaimWrongClaimant(_) => 40717,
            Self::TokenTransferRecipientIdentityNotExistError(_) => 40718,
            Self::TokenDirectPurchaseUserPriceTooLow(_) => 40719,
            Self::TokenAmountUnderMinimumSaleAmount(_) => 40720,
            Self::TokenNotForDirectSale(_) => 40721,
            Self::TokenOncePerIdentityDistributionAlreadyClaimedError(_) => 40722,
            Self::TokenShieldedPoolNotEnabledError(_) => 40723,
            Self::TokenShieldedPaymentAmountMismatchError(_) => 40724,
            Self::TokenShieldedPaymentNotRequiredError(_) => 40725,
            Self::TokenNotTransferableError(_) => 40726,

            // Group errors: 40800-40899
            Self::IdentityNotMemberOfGroupError(_) => 40800,
            Self::GroupActionDoesNotExistError(_) => 40801,
            Self::GroupActionAlreadyCompletedError(_) => 40802,
            Self::GroupActionAlreadySignedByIdentityError(_) => 40803,
            Self::ModificationOfGroupActionMainParametersNotPermittedError(_) => 40804,

            // Shielded errors: 40900-40999
            Self::InvalidAnchorError(_) => 40900,
            Self::NullifierAlreadySpentError(_) => 40901,
            Self::InvalidShieldedProofError(_) => 40902,
            Self::InsufficientPoolNotesError(_) => 40903,
            Self::InsufficientShieldedFeeError(_) => 40904,

            // Contract group errors: 41000-41099
            Self::ContractGroupAlreadyExistsError(_) => 41000,
            Self::ContractGroupNotFoundError(_) => 41001,
            Self::IdentityNotContractGroupOwnerOrAdminError(_) => 41002,
            Self::ContractGroupAdminNotFoundError(_) => 41003,

            // Contract moderation errors: 41100-41199
            Self::ContractModerationNotEnabledError(_) => 41100,
            Self::IdentityNotContractModeratorError(_) => 41101,
            Self::ContractModerationTargetNotAllowedError(_) => 41102,
            Self::ContractUserAlreadyBannedError(_) => 41103,
            Self::ContractUserNotBannedError(_) => 41104,
            Self::ContractUserNotSuspendedError(_) => 41105,
            Self::ContractSuspensionNotInFutureError(_) => 41106,
            Self::ContractUserBannedError(_) => 41107,
            Self::ContractUserSuspendedError(_) => 41108,
            Self::ContractModerationTargetNotFoundError(_) => 41109,
            Self::ContractModeratorIdentityNotFoundError(_) => 41110,
            Self::ContractFeesAlreadyClaimedThisEpochError(_) => 41111,
            Self::ContractFeesNothingToClaimError(_) => 41112,
            Self::ContractFeeClaimNotAllowedError(_) => 41113,
            Self::ContractModerationCounterpartyBarredError(_) => 41114,
            Self::DocumentTypeNotDeletableByModeratorsError(_) => 41115,
            Self::DocumentModerationWindowElapsedError(_) => 41116,
            Self::ContractUserNotWarnedError(_) => 41117,
            Self::ContractUserWarningLimitReachedError(_) => 41118,
            Self::ContractDocumentRemovalNotFoundError(_) => 41119,
            Self::DocumentRestoreWindowElapsedError(_) => 41120,
            Self::DocumentRestoreHashMismatchError(_) => 41121,
            Self::ContractDocumentAlreadyRestoredError(_) => 41122,
            Self::DocumentFieldNotChangeableByModeratorsError(_) => 41123,
            Self::DocumentModeratorFieldNotWritableError(_) => 41124,

            // Contract moderation team errors: 41200-41299
            Self::ContractModeratedDocumentTypeNotYetUsableError(_) => 41200,
            Self::ContractModerationAbilityNotGrantedError(_) => 41201,
            Self::ModerationCharterAddedModeratorLimitReachedError(_) => 41202,
            Self::ModerationReasonNotListedError(_) => 41203,
            Self::DocumentTypeNotDeletableOnceSettledError(_) => 41204,
            Self::ContractModerationTeamNotSeatedError(_) => 41205,
            Self::DocumentNotSettledError(_) => 41206,
            Self::ContractTeamActionDoesNotExistError(_) => 41207,
            Self::ContractTeamActionAlreadySignedError(_) => 41208,
            Self::SettledDeletionNotRestorableError(_) => 41209,
            Self::ContractTeamActionAlreadyCompletedError(_) => 41210,
            Self::ContractTeamActionDocumentChangedError(_) => 41211,
            Self::ContractTeamMemberAddedAfterDocumentError(_) => 41212,

            // Decision Proposal Errors: 41300-41349
            Self::DecisionProposalEndDateOutOfRangeError(_) => 41300,

            // Emergency Switch Errors: 41400-41449
            Self::StateTransitionRefusedByEmergencySwitchError(_) => 41400,
            Self::EmergencySwitchDoesNotExistError(_) => 41401,
            Self::EmergencySwitchVoterNotEvonodeError(_) => 41402,
            Self::EmergencySwitchFlipUnchangedError(_) => 41403,
            Self::EmergencySwitchFlipChangeLimitReachedError(_) => 41404,
            Self::EmergencySwitchFlipWithdrawalWhilePausedError(_) => 41405,
            Self::EmergencySwitchAlreadyOffError(_) => 41406,

            // Withdrawal Errors: 41500-41549
            Self::LargeWithdrawalTotalCreditsTooLowError(_) => 41500,
        }
    }
}

impl ErrorWithCode for DataTriggerError {
    fn code(&self) -> u32 {
        match self {
            Self::DataTriggerConditionError { .. } => 40500,
            Self::DataTriggerExecutionError { .. } => 40501,
            Self::DataTriggerInvalidResultError { .. } => 40502,
        }
    }
}
