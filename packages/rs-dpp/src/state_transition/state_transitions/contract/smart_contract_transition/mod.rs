//! Everything a transaction does with the code of a data contract (protocol version 17).
//!
//! An identity calls a method, deploys a version or manages the ones there are; which of them is
//! its [`SmartContractAction`]. Deploying and managing is the contract owner's, and so is
//! uploading code; anybody may call, give and propose. A contract has no code until its first
//! version is deployed.
//!
//! Signed with an authentication key under the signer's nonce for the contract, and paid for by
//! the signer. A key below the critical level may sign a call that hands the contract nothing.

pub mod accessors;
pub mod fields;
mod identity_signed;
pub mod methods;
mod state_transition_estimated_fee_validation;
mod state_transition_like;
pub mod v0;
mod version;

#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;
use crate::state_transition::smart_contract_transition::v0::SmartContractTransitionV0Signable;
use crate::state_transition::StateTransitionFieldTypes;
use fields::*;

use crate::identity::state_transition::OptionallyAssetLockProved;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize, PlatformSignable,
};
use platform_versioning::PlatformVersioned;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

pub use crate::smart_contract::action::SmartContractAction;

#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[derive(
    Debug,
    Clone,
    Encode,
    Decode,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PlatformSerialize,
    PlatformSignable,
    PlatformVersioned,
    From,
    PartialEq,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(unversioned)] //versioned directly, no need to use platform_version
#[platform_version_path_bounds(
    "dpp.state_transition_serialization_versions.smart_contract_state_transition"
)]
pub enum SmartContractTransition {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(SmartContractTransitionV0),
}

impl OptionallyAssetLockProved for SmartContractTransition {}

impl StateTransitionFieldTypes for SmartContractTransition {
    fn binary_property_paths() -> Vec<&'static str> {
        vec![SIGNATURE]
    }

    fn identifiers_property_paths() -> Vec<&'static str> {
        vec![OWNER_ID, DATA_CONTRACT_ID]
    }

    fn signature_property_paths() -> Vec<&'static str> {
        vec![SIGNATURE, SIGNATURE_PUBLIC_KEY_ID]
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::fee::Credits;
    use crate::identity::{Purpose, SecurityLevel};
    use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, Signable};
    use crate::smart_contract::action::{
        ContractCodeUpload, ContractDeployment, ContractDeposit, ContractMethodCall,
    };
    use crate::smart_contract::asset::{ContractAmount, ContractAsset};
    use crate::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
    use crate::state_transition::{
        StateTransitionHasUserFeeIncrease, StateTransitionIdentityEstimatedFeeValidation,
        StateTransitionIdentitySigned, StateTransitionLike, StateTransitionOwned,
        StateTransitionSingleSigned, StateTransitionType,
    };
    use crate::version::PlatformVersion;
    use dashvm_abi::manifest::{Manifest, ManifestV0, Policy};
    use platform_value::{BinaryData, Identifier};

    fn call(deposits: Vec<ContractAmount>) -> SmartContractAction {
        SmartContractAction::Call(ContractMethodCall {
            method: "increment".to_string(),
            version: None,
            arguments: BinaryData::new(vec![1, 2, 3]),
            deposits,
            rights: vec![],
            max_units: 1_000,
            max_fee: 50_000,
        })
    }

    fn transition(action: SmartContractAction) -> SmartContractTransition {
        SmartContractTransition::V0(SmartContractTransitionV0 {
            owner_id: Identifier::new([1; 32]),
            data_contract_id: Identifier::new([2; 32]),
            identity_contract_nonce: 10,
            action,
            user_fee_increase: 2,
            signature_public_key_id: 0,
            signature: vec![0u8; 65].into(),
        })
    }

    const CREDITS: ContractAmount = ContractAmount {
        asset: ContractAsset::Credits,
        amount: 7,
    };

    #[test]
    fn should_round_trip_through_bytes() {
        let transition = transition(call(vec![CREDITS]));
        let bytes = transition.serialize_to_bytes().expect("should serialize");
        assert_eq!(
            SmartContractTransition::deserialize_from_bytes_untrusted(&bytes)
                .expect("should deserialize"),
            transition
        );
    }

    #[test]
    fn should_report_its_type_and_identifiers() {
        let mut transition = transition(call(vec![]));
        assert_eq!(
            transition.state_transition_type(),
            StateTransitionType::SmartContract
        );
        assert_eq!(
            transition.modified_data_ids(),
            vec![transition.data_contract_id()]
        );
        assert_eq!(transition.owner_id(), Identifier::new([1; 32]));
        assert_eq!(transition.user_fee_increase(), 2);
        let identifiers = transition.unique_identifiers();
        transition.set_identity_contract_nonce(11);
        assert_ne!(transition.unique_identifiers(), identifiers);
    }

    #[test]
    fn should_sign_everything_but_the_signature() {
        let signed = transition(call(vec![]));
        let bytes = signed.signable_bytes().expect("should have signable bytes");
        let mut resigned = signed.clone();
        resigned.set_signature(BinaryData::new(vec![9; 65]));
        resigned.set_signature_public_key_id(4);
        assert_eq!(resigned.signable_bytes().expect("should sign"), bytes);
        let mut changed = signed;
        changed.set_action(call(vec![CREDITS]));
        assert_ne!(changed.signable_bytes().expect("should sign"), bytes);
    }

    #[test]
    fn should_let_a_high_level_key_sign_a_call_that_hands_over_nothing() {
        let levels =
            |action| transition(action).security_level_requirement(Purpose::AUTHENTICATION);
        assert_eq!(
            levels(call(vec![])),
            vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH]
        );
        assert_eq!(levels(call(vec![CREDITS])), vec![SecurityLevel::CRITICAL]);
        assert_eq!(
            levels(SmartContractAction::CancelPendingVersion { version: 1 }),
            vec![SecurityLevel::CRITICAL]
        );
    }

    /// The credits the balance must hold for `action`, found where the check changes its mind.
    fn assert_needed(action: SmartContractAction, needed: Credits) {
        let affords = |balance| {
            transition(action.clone())
                .validate_estimated_fee(balance, PlatformVersion::latest())
                .expect("should validate")
                .is_valid()
        };
        assert!(affords(needed), "{needed} for {action:?}");
        assert!(!affords(needed - 1), "{needed} for {action:?}");
    }

    /// `fee` with the fee increase of [`transition`], which is 2 percent.
    fn raised(fee: Credits) -> Credits {
        fee + fee * 2 / 100
    }

    fn floor() -> Credits {
        PlatformVersion::latest()
            .fee_version
            .state_transition_min_fees
            .credit_transfer
    }

    #[test]
    fn should_need_the_declared_fee_and_the_deposits_in_the_balance() {
        // What a call may cost includes the least any transition costs, and its fee increase.
        for max_fee in [floor() / 2, 2 * floor()] {
            let mut action = call(vec![CREDITS]);
            if let SmartContractAction::Call(call) = &mut action {
                call.max_fee = max_fee;
            }
            assert_needed(action, raised(floor()).max(max_fee) + CREDITS.amount);
        }

        let deposit = SmartContractAction::Deposit(ContractDeposit {
            bucket: "main".to_string(),
            amounts: vec![CREDITS],
        });
        assert_needed(deposit, raised(floor()) + CREDITS.amount);
    }

    #[test]
    fn should_raise_the_check_of_code_and_not_the_poll_by_the_fee_increase() {
        let platform_version = PlatformVersion::latest();
        let modules = vec![BinaryData::new(vec![0; 1_000])];
        let least = |action: &SmartContractAction| {
            action
                .minimum_fee(platform_version)
                .expect("should have a price")
        };

        let store = SmartContractAction::StoreCode(ContractCodeUpload {
            modules: modules.clone(),
        });
        assert!(least(&store) > 0);
        assert_eq!(store.fixed_fee(platform_version), 0);
        let needed = raised(floor() + least(&store));
        assert_needed(store, needed);

        let deploy = SmartContractAction::Deploy(ContractDeployment {
            manifest: Manifest::V0(ManifestV0 {
                abi_version: 1,
                modules: vec![],
                methods: vec![],
                predicates: vec![],
                capabilities: vec![],
                policy: Policy::default(),
            }),
            modules,
        });
        let poll = platform_version.fee_version.smart_contract.version_poll_fee;
        assert_eq!(deploy.fixed_fee(platform_version), poll);
        let checked = least(&deploy) - poll;
        assert!(checked > 0);
        assert_needed(deploy, raised(floor() + checked) + poll);
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(crate) mod json_convertible_tests {
    use super::*;
    use crate::smart_contract::action::{ContractDeployment, ContractMethodCall};
    use crate::smart_contract::asset::{ContractAmount, ContractAsset, ContractRight};
    use dashvm_abi::manifest::{
        Capability, Deposits, Manifest, ManifestV0, Module, Policy, TokenDeposits,
    };
    use platform_value::{BinaryData, Bytes32, Identifier};
    use serde_json::json;

    pub(crate) fn fixture() -> SmartContractTransition {
        let token = ContractAmount {
            asset: ContractAsset::Token {
                token_id: Identifier::new([0x77; 32]),
            },
            amount: 5,
        };
        SmartContractTransition::V0(SmartContractTransitionV0 {
            owner_id: Identifier::new([0x55; 32]),
            data_contract_id: Identifier::new([0x66; 32]),
            identity_contract_nonce: 17,
            action: SmartContractAction::Call(ContractMethodCall {
                method: "swap".to_string(),
                version: Some(3),
                arguments: BinaryData::new(vec![1, 2, 3]),
                deposits: vec![ContractAmount {
                    asset: ContractAsset::Credits,
                    amount: u64::MAX,
                }],
                rights: vec![ContractRight::Pull { amount: token }],
                max_units: 1_000,
                max_fee: 2_000,
            }),
            user_fee_increase: 4,
            signature_public_key_id: 6,
            signature: BinaryData::new(vec![0xd4; 3]),
        })
    }

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "ownerId": Identifier::new([0x55; 32]),
                "dataContractId": Identifier::new([0x66; 32]),
                "identityContractNonce": 17,
                "action": {
                    "$type": "call",
                    "method": "swap",
                    "version": 3,
                    "arguments": "AQID",
                    "deposits": [
                        {"asset": {"$type": "credits"}, "amount": "18446744073709551615"}
                    ],
                    "rights": [{
                        "$type": "pull",
                        "amount": {
                            "asset": {"$type": "token", "tokenId": Identifier::new([0x77; 32])},
                            "amount": 5
                        }
                    }],
                    "maxUnits": 1_000,
                    "maxFee": 2_000
                },
                "userFeeIncrease": 4,
                "signaturePublicKeyId": 6,
                "signature": "1NTU",
            })
        );
        let recovered = SmartContractTransition::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        let recovered = SmartContractTransition::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn should_round_trip_a_manifest() {
        use crate::serialization::{JsonConvertible, ValueConvertible};
        let takes_token = Deposits {
            tokens: TokenDeposits::Listed(vec![[0x77; 32]]),
            ..Default::default()
        };
        let manifest = Manifest::V0(ManifestV0 {
            abi_version: 1,
            modules: vec![Module {
                name: "pool".to_string(),
                code_hash: [1; 32],
                exports: vec!["swap".to_string()],
                dependencies: vec![],
            }],
            methods: vec![],
            predicates: vec![],
            capabilities: vec![Capability::Tokens],
            policy: Policy {
                deposits: takes_token,
                ..Default::default()
            },
        });
        let SmartContractTransition::V0(mut original) = fixture();
        original.action = SmartContractAction::Deploy(ContractDeployment {
            manifest,
            modules: vec![],
        });
        let original = SmartContractTransition::V0(original);

        let json = original.to_json().expect("to_json");
        let manifest = &json["action"]["manifest"];
        assert_eq!(
            manifest["modules"][0]["codeHash"],
            json!(Bytes32::new([1; 32]))
        );
        assert_eq!(
            manifest["policy"]["deposits"]["tokens"],
            json!({ "listed": [Identifier::new([0x77; 32])] })
        );
        let recovered = SmartContractTransition::from_json(json).expect("from_json");
        assert_eq!(original, recovered);

        let value = original.to_object().expect("to_object");
        let recovered = SmartContractTransition::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn should_read_a_call_without_its_empty_lists() {
        let action: SmartContractAction = serde_json::from_value(json!({
            "$type": "call",
            "method": "swap",
            "arguments": "",
            "maxUnits": 1_000,
            "maxFee": "2000",
        }))
        .expect("expected an action");
        let SmartContractAction::Call(call) = action else {
            panic!("expected a call");
        };
        assert_eq!((call.version, call.max_fee), (None, 2_000));
        assert!(call.deposits.is_empty() && call.rights.is_empty());
    }
}
