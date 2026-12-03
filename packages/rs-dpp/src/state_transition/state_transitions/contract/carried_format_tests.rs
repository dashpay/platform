//! The format a contract create or update transition carries, by protocol version: format
//! version 1 (the JSON schemas) through protocol version 15, format version 3 (the typed
//! definitions) from 16, each refused outside its range.

use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::{PlatformSerializable, Signable};
use crate::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use crate::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV1,
};
use crate::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use crate::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use crate::state_transition::errors::StateTransitionError;
use crate::state_transition::StateTransition;
use crate::tests::fixtures::get_data_contract_fixture;
use crate::ProtocolError;
use platform_value::BinaryData;
use platform_version::version::PlatformVersion;
use platform_version::{TryFromPlatformVersioned, TryIntoPlatformVersioned};

fn version(protocol_version: u32) -> &'static PlatformVersion {
    PlatformVersion::get(protocol_version).expect("expected the protocol version")
}

/// A contract of the generation `platform_version` builds.
fn contract(platform_version: &PlatformVersion) -> DataContract {
    get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned()
}

/// A create and an update of `contract`, built at `platform_version` and signed.
fn transitions(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> [StateTransition; 2] {
    let mut create = DataContractCreateTransition::try_from_platform_versioned(
        contract.clone(),
        platform_version,
    )
    .expect("expected a create");
    let mut update: DataContractUpdateTransition = (contract.clone(), 3)
        .try_into_platform_versioned(platform_version)
        .expect("expected an update");
    match &mut create {
        DataContractCreateTransition::V0(v0) => v0.signature = BinaryData::new(vec![7; 65]),
        DataContractCreateTransition::V1(v1) => v1.signature = BinaryData::new(vec![7; 65]),
    }
    let DataContractUpdateTransition::V0(update_v0) = &mut update;
    update_v0.signature = BinaryData::new(vec![9; 65]);
    [create.into(), update.into()]
}

fn carried(state_transition: &StateTransition) -> &DataContractInSerializationFormat {
    match state_transition {
        StateTransition::DataContractCreate(create) => create.data_contract(),
        StateTransition::DataContractUpdate(update) => update.data_contract(),
        _ => panic!("expected a contract transition"),
    }
}

fn decoded(
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    let bytes = state_transition
        .serialize_to_bytes()
        .expect("expected the transition to encode");
    StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, platform_version)
}

fn assert_not_active(decoded: Result<StateTransition, ProtocolError>, what: &str) {
    assert!(
        matches!(
            decoded,
            Err(ProtocolError::StateTransitionError(
                StateTransitionError::StateTransitionIsNotActiveError { .. }
            ))
        ),
        "{what}: {decoded:?}"
    );
}

#[test]
fn should_carry_schemas_through_protocol_version_15_and_definitions_from_16() {
    let sixteen = version(16);
    for protocol_version in [9, 14, 15] {
        let platform_version = version(protocol_version);
        for transition in transitions(&contract(platform_version), platform_version) {
            assert!(
                matches!(
                    carried(&transition),
                    DataContractInSerializationFormat::V1(_)
                ),
                "{protocol_version}"
            );
            assert_eq!(
                decoded(&transition, platform_version).expect("expected it to decode"),
                transition,
                "{protocol_version}"
            );
            assert_not_active(
                decoded(&transition, sixteen),
                &format!("built at {protocol_version}, decoded at 16"),
            );
        }
    }
    for transition in transitions(&contract(sixteen), sixteen) {
        assert!(matches!(
            carried(&transition),
            DataContractInSerializationFormat::V3(_)
        ));
        assert_eq!(
            decoded(&transition, sixteen).expect("expected it to decode"),
            transition
        );
        for protocol_version in [1, 9, 13, 14, 15] {
            assert_not_active(
                decoded(&transition, version(protocol_version)),
                &format!("built at 16, decoded at {protocol_version}"),
            );
        }
    }
}

/// A transition built at protocol version 15 is what it was before transitions could carry
/// definitions: the same signable bytes and the same id as one carrying the contract converted
/// as it was then.
#[test]
fn should_build_a_protocol_version_15_transition_as_before() {
    let fifteen = version(15);
    let contract = contract(fifteen);
    let [create, update] = transitions(&contract, fifteen);
    let converted: DataContractInSerializationFormat = contract
        .clone()
        .try_into_platform_versioned(fifteen)
        .expect("expected the conversion");
    let StateTransition::DataContractCreate(DataContractCreateTransition::V1(create_v1)) = &create
    else {
        panic!("expected a version 1 create at protocol version 15");
    };
    let before_create: StateTransition =
        DataContractCreateTransition::V1(DataContractCreateTransitionV1 {
            data_contract: converted.clone(),
            ..create_v1.clone()
        })
        .into();
    let StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(update_v0)) = &update
    else {
        panic!("expected a version 0 update");
    };
    let before_update: StateTransition =
        DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
            data_contract: converted,
            ..update_v0.clone()
        })
        .into();
    for (built, before) in [(create, before_create), (update, before_update)] {
        assert_eq!(
            built.signable_bytes().expect("expected signable bytes"),
            before.signable_bytes().expect("expected signable bytes")
        );
        assert_eq!(
            built.transaction_id().expect("expected an id"),
            before.transaction_id().expect("expected an id")
        );
        assert_eq!(built, before);
    }
}

/// Bytes of a transition carrying definitions in a longer form than the one they are written
/// in are refused, so a transition carrying definitions has one id.
#[test]
fn should_refuse_a_transition_carrying_definitions_in_another_form() {
    let sixteen = version(16);
    let [create, _] = transitions(&contract(sixteen), sixteen);
    let bytes = create.serialize_to_bytes().expect("expected it to encode");
    // The contract's format tag, 3, follows the transition's own tags: written as the longer
    // form of the same integer it still reads as 3
    let tag = bytes
        .iter()
        .position(|byte| *byte == 3)
        .expect("expected the format tag");
    assert_eq!(
        tag, 2,
        "the transition's tag, the create's version, then the format's"
    );
    let mut longer = bytes[..tag].to_vec();
    longer.extend([251, 0, 3]);
    longer.extend(&bytes[tag + 1..]);
    let refusal = StateTransition::deserialize_from_bytes_untrusted_in_version(&longer, sixteen);
    assert!(
        matches!(
            &refusal,
            Err(ProtocolError::PlatformDeserializationError(message))
                if message.contains("not in the one form")
        ),
        "{refusal:?}"
    );
    // The bytes as written decode
    assert!(StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, sixteen).is_ok());
}
