use std::ops::RangeInclusive;

use bincode::{Decode, DecodeUntrusted, Encode};
use num_enum::{IntoPrimitive, TryFromPrimitive};
use platform_version::version::feature_initial_protocol_versions::{
    ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION, CONTRACT_FEE_CLAIM_INITIAL_PROTOCOL_VERSION,
    CONTRACT_USER_MODERATION_INITIAL_PROTOCOL_VERSION,
    IDENTITY_KEY_LIMITS_UPDATE_INITIAL_PROTOCOL_VERSION,
    IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
    SHIELDED_POOL_INITIAL_PROTOCOL_VERSION, SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION,
    SMART_CONTRACT_INITIAL_PROTOCOL_VERSION, TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
};
use platform_version::version::{ProtocolVersion, ALL_VERSIONS, LATEST_VERSION};

use serde_repr::{Deserialize_repr, Serialize_repr};

#[repr(u8)]
#[derive(
    Serialize_repr,
    Deserialize_repr,
    PartialEq,
    Eq,
    Clone,
    Copy,
    Debug,
    TryFromPrimitive,
    IntoPrimitive,
    Encode,
    Decode,
    Default,
    DecodeUntrusted,
)]
pub enum StateTransitionType {
    #[default]
    DataContractCreate = 0,
    Batch = 1,
    IdentityCreate = 2,
    IdentityTopUp = 3,
    DataContractUpdate = 4,
    IdentityUpdate = 5,
    IdentityCreditWithdrawal = 6,
    IdentityCreditTransfer = 7,
    MasternodeVote = 8,
    IdentityCreditTransferToAddresses = 9,
    IdentityCreateFromAddresses = 10,
    IdentityTopUpFromAddresses = 11,
    AddressFundsTransfer = 12,
    AddressFundingFromAssetLock = 13,
    AddressCreditWithdrawal = 14,
    Shield = 15,
    ShieldedTransfer = 16,
    Unshield = 17,
    ShieldFromAssetLock = 18,
    ShieldedWithdrawal = 19,
    IdentityCreateFromShieldedPool = 20,
    ShieldFromIdentity = 21,
    IdentityTopUpFromShieldedPool = 22,
    IdentityKeyLimitsUpdate = 23,
    ContractUserModeration = 24,
    ContractFeeClaim = 25,
    TokenShieldedTransferWithShieldedFee = 26,
    TokenUnshieldWithShieldedFee = 27,
    TokenPurchaseFromShieldedPool = 28,
    PrivateDocumentCreateFromShieldedPool = 29,
    SmartContract = 30,
}

impl StateTransitionType {
    /// The protocol versions in which every transition of this type is active, or `None` when
    /// that depends on the transition's contents (its contract, keys, vote poll or version: a
    /// private document create of version 1, which names its targets, exists from protocol version
    /// 16, one of version 0 from 15), for
    /// which only [`StateTransition::active_version_range`] can answer.
    ///
    /// This is the single definition of those fixed ranges: `active_version_range` reads it for
    /// every type it does not decide from contents, so a caller that has not built its
    /// transition yet, such as a wallet planning a spend, checks the range consensus applies.
    ///
    /// [`StateTransition::active_version_range`]: crate::state_transition::StateTransition::active_version_range
    pub fn fixed_active_version_range(self) -> Option<RangeInclusive<ProtocolVersion>> {
        match self {
            StateTransitionType::DataContractCreate
            | StateTransitionType::DataContractUpdate
            | StateTransitionType::Batch
            | StateTransitionType::IdentityCreate
            | StateTransitionType::IdentityUpdate
            | StateTransitionType::IdentityCreateFromAddresses
            | StateTransitionType::IdentityCreateFromShieldedPool
            | StateTransitionType::MasternodeVote
            | StateTransitionType::ShieldFromAssetLock
            | StateTransitionType::PrivateDocumentCreateFromShieldedPool => None,
            StateTransitionType::IdentityTopUp
            | StateTransitionType::IdentityCreditWithdrawal
            | StateTransitionType::IdentityCreditTransfer => Some(ALL_VERSIONS),
            StateTransitionType::IdentityCreditTransferToAddresses
            | StateTransitionType::IdentityTopUpFromAddresses
            | StateTransitionType::AddressFundsTransfer
            | StateTransitionType::AddressFundingFromAssetLock
            | StateTransitionType::AddressCreditWithdrawal => {
                Some(ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::Shield
            | StateTransitionType::ShieldedTransfer
            | StateTransitionType::Unshield
            | StateTransitionType::ShieldedWithdrawal => {
                Some(SHIELDED_POOL_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::ShieldFromIdentity => {
                Some(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::IdentityTopUpFromShieldedPool => {
                Some(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::IdentityKeyLimitsUpdate => {
                Some(IDENTITY_KEY_LIMITS_UPDATE_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::ContractUserModeration => {
                Some(CONTRACT_USER_MODERATION_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::ContractFeeClaim => {
                Some(CONTRACT_FEE_CLAIM_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::SmartContract => {
                Some(SMART_CONTRACT_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
            StateTransitionType::TokenShieldedTransferWithShieldedFee
            | StateTransitionType::TokenUnshieldWithShieldedFee
            | StateTransitionType::TokenPurchaseFromShieldedPool => {
                Some(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION)
            }
        }
    }
}

impl std::fmt::Display for StateTransitionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::TryFrom;

    #[test]
    fn test_default_is_data_contract_create() {
        let default = StateTransitionType::default();
        assert_eq!(default, StateTransitionType::DataContractCreate);
    }

    #[test]
    fn test_display_all_variants() {
        let cases: Vec<(StateTransitionType, &str)> = vec![
            (
                StateTransitionType::DataContractCreate,
                "DataContractCreate",
            ),
            (StateTransitionType::Batch, "Batch"),
            (StateTransitionType::IdentityCreate, "IdentityCreate"),
            (StateTransitionType::IdentityTopUp, "IdentityTopUp"),
            (
                StateTransitionType::DataContractUpdate,
                "DataContractUpdate",
            ),
            (StateTransitionType::IdentityUpdate, "IdentityUpdate"),
            (
                StateTransitionType::IdentityCreditWithdrawal,
                "IdentityCreditWithdrawal",
            ),
            (
                StateTransitionType::IdentityCreditTransfer,
                "IdentityCreditTransfer",
            ),
            (StateTransitionType::MasternodeVote, "MasternodeVote"),
            (
                StateTransitionType::IdentityCreditTransferToAddresses,
                "IdentityCreditTransferToAddresses",
            ),
            (
                StateTransitionType::IdentityCreateFromAddresses,
                "IdentityCreateFromAddresses",
            ),
            (
                StateTransitionType::IdentityTopUpFromAddresses,
                "IdentityTopUpFromAddresses",
            ),
            (
                StateTransitionType::AddressFundsTransfer,
                "AddressFundsTransfer",
            ),
            (
                StateTransitionType::AddressFundingFromAssetLock,
                "AddressFundingFromAssetLock",
            ),
            (
                StateTransitionType::AddressCreditWithdrawal,
                "AddressCreditWithdrawal",
            ),
            (StateTransitionType::Shield, "Shield"),
            (StateTransitionType::ShieldedTransfer, "ShieldedTransfer"),
            (StateTransitionType::Unshield, "Unshield"),
            (
                StateTransitionType::ShieldFromAssetLock,
                "ShieldFromAssetLock",
            ),
            (
                StateTransitionType::ShieldedWithdrawal,
                "ShieldedWithdrawal",
            ),
            (
                StateTransitionType::IdentityCreateFromShieldedPool,
                "IdentityCreateFromShieldedPool",
            ),
            (
                StateTransitionType::ShieldFromIdentity,
                "ShieldFromIdentity",
            ),
            (
                StateTransitionType::IdentityTopUpFromShieldedPool,
                "IdentityTopUpFromShieldedPool",
            ),
            (
                StateTransitionType::IdentityKeyLimitsUpdate,
                "IdentityKeyLimitsUpdate",
            ),
            (
                StateTransitionType::ContractUserModeration,
                "ContractUserModeration",
            ),
            (StateTransitionType::ContractFeeClaim, "ContractFeeClaim"),
            (StateTransitionType::SmartContract, "SmartContract"),
            (
                StateTransitionType::TokenShieldedTransferWithShieldedFee,
                "TokenShieldedTransferWithShieldedFee",
            ),
            (
                StateTransitionType::TokenUnshieldWithShieldedFee,
                "TokenUnshieldWithShieldedFee",
            ),
            (
                StateTransitionType::TokenPurchaseFromShieldedPool,
                "TokenPurchaseFromShieldedPool",
            ),
            (
                StateTransitionType::PrivateDocumentCreateFromShieldedPool,
                "PrivateDocumentCreateFromShieldedPool",
            ),
        ];
        for (variant, expected) in cases {
            assert_eq!(
                format!("{}", variant),
                expected,
                "Display mismatch for {:?}",
                variant
            );
        }
    }

    #[test]
    fn test_try_from_u8_all_valid() {
        let pairs: Vec<(u8, StateTransitionType)> = vec![
            (0, StateTransitionType::DataContractCreate),
            (1, StateTransitionType::Batch),
            (2, StateTransitionType::IdentityCreate),
            (3, StateTransitionType::IdentityTopUp),
            (4, StateTransitionType::DataContractUpdate),
            (5, StateTransitionType::IdentityUpdate),
            (6, StateTransitionType::IdentityCreditWithdrawal),
            (7, StateTransitionType::IdentityCreditTransfer),
            (8, StateTransitionType::MasternodeVote),
            (9, StateTransitionType::IdentityCreditTransferToAddresses),
            (10, StateTransitionType::IdentityCreateFromAddresses),
            (11, StateTransitionType::IdentityTopUpFromAddresses),
            (12, StateTransitionType::AddressFundsTransfer),
            (13, StateTransitionType::AddressFundingFromAssetLock),
            (14, StateTransitionType::AddressCreditWithdrawal),
            (15, StateTransitionType::Shield),
            (16, StateTransitionType::ShieldedTransfer),
            (17, StateTransitionType::Unshield),
            (18, StateTransitionType::ShieldFromAssetLock),
            (19, StateTransitionType::ShieldedWithdrawal),
            (20, StateTransitionType::IdentityCreateFromShieldedPool),
            (21, StateTransitionType::ShieldFromIdentity),
            (22, StateTransitionType::IdentityTopUpFromShieldedPool),
            (23, StateTransitionType::IdentityKeyLimitsUpdate),
            (24, StateTransitionType::ContractUserModeration),
            (25, StateTransitionType::ContractFeeClaim),
            (30, StateTransitionType::SmartContract),
            (
                26,
                StateTransitionType::TokenShieldedTransferWithShieldedFee,
            ),
            (27, StateTransitionType::TokenUnshieldWithShieldedFee),
            (28, StateTransitionType::TokenPurchaseFromShieldedPool),
            (
                29,
                StateTransitionType::PrivateDocumentCreateFromShieldedPool,
            ),
            (30, StateTransitionType::SmartContract),
        ];
        for (val, expected) in pairs {
            let result = StateTransitionType::try_from(val).unwrap();
            assert_eq!(result, expected, "TryFrom<u8> failed for {}", val);
        }
    }

    #[test]
    fn test_try_from_u8_invalid() {
        assert!(StateTransitionType::try_from(31u8).is_err());
        assert!(StateTransitionType::try_from(255u8).is_err());
    }

    #[test]
    fn test_into_u8_roundtrip() {
        let all_variants = vec![
            StateTransitionType::DataContractCreate,
            StateTransitionType::Batch,
            StateTransitionType::IdentityCreate,
            StateTransitionType::IdentityTopUp,
            StateTransitionType::DataContractUpdate,
            StateTransitionType::IdentityUpdate,
            StateTransitionType::IdentityCreditWithdrawal,
            StateTransitionType::IdentityCreditTransfer,
            StateTransitionType::MasternodeVote,
            StateTransitionType::IdentityCreditTransferToAddresses,
            StateTransitionType::IdentityCreateFromAddresses,
            StateTransitionType::IdentityTopUpFromAddresses,
            StateTransitionType::AddressFundsTransfer,
            StateTransitionType::AddressFundingFromAssetLock,
            StateTransitionType::AddressCreditWithdrawal,
            StateTransitionType::Shield,
            StateTransitionType::ShieldedTransfer,
            StateTransitionType::Unshield,
            StateTransitionType::ShieldFromAssetLock,
            StateTransitionType::ShieldedWithdrawal,
            StateTransitionType::IdentityCreateFromShieldedPool,
            StateTransitionType::ShieldFromIdentity,
            StateTransitionType::IdentityTopUpFromShieldedPool,
            StateTransitionType::IdentityKeyLimitsUpdate,
            StateTransitionType::ContractUserModeration,
            StateTransitionType::ContractFeeClaim,
            StateTransitionType::SmartContract,
            StateTransitionType::TokenShieldedTransferWithShieldedFee,
            StateTransitionType::TokenUnshieldWithShieldedFee,
            StateTransitionType::TokenPurchaseFromShieldedPool,
            StateTransitionType::PrivateDocumentCreateFromShieldedPool,
        ];
        for variant in all_variants {
            let val: u8 = variant.into();
            let roundtripped = StateTransitionType::try_from(val).unwrap();
            assert_eq!(variant, roundtripped, "roundtrip failed for {:?}", variant);
        }
    }

    /// Pins every type's fixed range to the values `StateTransition::active_version_range`
    /// returned before it read them from the type, so moving the table changed no consensus.
    #[test]
    fn should_keep_every_fixed_active_version_range() {
        use StateTransitionType as T;
        let content_dependent = [
            T::DataContractCreate,
            T::DataContractUpdate,
            T::Batch,
            T::IdentityCreate,
            T::IdentityUpdate,
            T::IdentityCreateFromAddresses,
            T::IdentityCreateFromShieldedPool,
            T::MasternodeVote,
            T::ShieldFromAssetLock,
            // Version 0 from protocol version 15, version 1, which names its targets, from 16
            T::PrivateDocumentCreateFromShieldedPool,
        ];
        let fixed = [
            (T::IdentityTopUp, ALL_VERSIONS),
            (T::IdentityCreditWithdrawal, ALL_VERSIONS),
            (T::IdentityCreditTransfer, ALL_VERSIONS),
            (T::IdentityCreditTransferToAddresses, 11..=LATEST_VERSION),
            (T::IdentityTopUpFromAddresses, 11..=LATEST_VERSION),
            (T::AddressFundsTransfer, 11..=LATEST_VERSION),
            (T::AddressFundingFromAssetLock, 11..=LATEST_VERSION),
            (T::AddressCreditWithdrawal, 11..=LATEST_VERSION),
            (T::Shield, 12..=LATEST_VERSION),
            (T::ShieldedTransfer, 12..=LATEST_VERSION),
            (T::Unshield, 12..=LATEST_VERSION),
            (T::ShieldedWithdrawal, 12..=LATEST_VERSION),
            (T::ShieldFromIdentity, 14..=LATEST_VERSION),
            (T::IdentityTopUpFromShieldedPool, 14..=LATEST_VERSION),
            (T::IdentityKeyLimitsUpdate, 14..=LATEST_VERSION),
            (T::ContractUserModeration, 14..=LATEST_VERSION),
            (T::ContractFeeClaim, 14..=LATEST_VERSION),
            (T::SmartContract, 17..=LATEST_VERSION),
            (T::TokenShieldedTransferWithShieldedFee, 14..=LATEST_VERSION),
            (T::TokenUnshieldWithShieldedFee, 14..=LATEST_VERSION),
            (T::TokenPurchaseFromShieldedPool, 14..=LATEST_VERSION),
        ];
        for ty in content_dependent {
            assert_eq!(ty.fixed_active_version_range(), None, "{ty}");
        }
        for (ty, range) in fixed.clone() {
            assert_eq!(ty.fixed_active_version_range(), Some(range), "{ty}");
        }
        // Every type is in exactly one of the two lists.
        let listed = content_dependent.len() + fixed.len();
        let all = (0..=u8::MAX)
            .filter(|byte| T::try_from(*byte).is_ok())
            .count();
        assert_eq!(listed, all);
    }

    #[test]
    #[allow(clippy::clone_on_copy)]
    fn test_clone_and_copy() {
        let original = StateTransitionType::MasternodeVote;
        let cloned = original.clone();
        let copied = original;
        assert_eq!(original, cloned);
        assert_eq!(original, copied);
    }

    #[test]
    fn test_equality() {
        assert_eq!(
            StateTransitionType::DataContractCreate,
            StateTransitionType::DataContractCreate
        );
        assert_ne!(
            StateTransitionType::DataContractCreate,
            StateTransitionType::Batch
        );
    }
}
