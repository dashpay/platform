//! The format a contract create or update transition carries, by protocol version: format
//! version 1 (the JSON schemas) through protocol version 15, format version 3 (the typed
//! definitions) from 16, each refused outside its range.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::accessors::v1::DataContractV1Setters;
use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::v0::DataContractConfigV0;
use crate::data_contract::config::v1::{DataContractConfigGettersV1, DataContractConfigV1};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::errors::DataContractPartNotWhole;
use crate::data_contract::group::v0::GroupV0;
use crate::data_contract::group::Group;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, Signable};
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
use platform_value::Identifier;
use platform_version::version::PlatformVersion;
use platform_version::{TryFromPlatformVersioned, TryIntoPlatformVersioned};
use std::collections::BTreeMap;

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

/// `bytes` with the byte at `at`, a small integer, written in the longer form the platform
/// bincode configuration also reads it from: a marker (251) and a big endian u16.
fn in_a_longer_form(bytes: &[u8], at: usize) -> Vec<u8> {
    let mut longer = bytes[..at].to_vec();
    longer.extend([251, 0, bytes[at]]);
    longer.extend(&bytes[at + 1..]);
    longer
}

/// A decoder of a tagged transition.
type Decoder = fn(&[u8]) -> Result<StateTransition, ProtocolError>;

fn refused_as_not_the_one_form<T: std::fmt::Debug>(decoded: Result<T, ProtocolError>) -> bool {
    matches!(
        &decoded,
        Err(ProtocolError::PlatformDeserializationError(message))
            if message.contains("not in the one form")
    )
}

/// Every untrusted decoder of a transition holds a create or update carrying definitions to the
/// one form it encodes to, whatever the framing: a `StateTransition` with its tag, under its
/// byte budget, without it and exactly; the transition alone without the tag; and the create or
/// update decoded on its own. The bytes as written decode through each.
#[test]
fn should_refuse_a_transition_carrying_definitions_in_another_form_in_every_framing() {
    let sixteen = version(16);
    for transition in transitions(&contract(sixteen), sixteen) {
        let name = transition.name();
        let tagged = transition
            .serialize_to_bytes()
            .expect("expected it to encode");
        // The transition's tag, then its version: the version written in a longer form
        let untagged = &tagged[1..];
        let longer_tagged = in_a_longer_form(&tagged, 1);
        let longer_untagged = in_a_longer_form(untagged, 0);
        let state_transition_type = transition.state_transition_type();

        let tagged_decoders: [Decoder; 3] = [
            StateTransition::deserialize_from_bytes_untrusted,
            StateTransition::deserialize_from_bytes_untrusted_no_limit,
            StateTransition::deserialize_from_bytes_untrusted_exact,
        ];
        for decode in tagged_decoders {
            assert!(
                refused_as_not_the_one_form(decode(&longer_tagged)),
                "{name}"
            );
            assert_eq!(decode(&tagged).expect("expected it to decode"), transition);
        }
        assert!(
            refused_as_not_the_one_form(StateTransition::deserialize_untagged_untrusted_exact(
                state_transition_type,
                &longer_untagged
            )),
            "{name}"
        );
        assert_eq!(
            StateTransition::deserialize_untagged_untrusted_exact(state_transition_type, untagged)
                .expect("expected it to decode"),
            transition
        );
        match &transition {
            StateTransition::DataContractCreate(create) => {
                assert!(refused_as_not_the_one_form(
                    DataContractCreateTransition::deserialize_from_bytes_untrusted(
                        &longer_untagged
                    )
                ));
                assert!(refused_as_not_the_one_form(
                    DataContractCreateTransition::deserialize_from_bytes_untrusted_exact(
                        &longer_untagged
                    )
                ));
                assert_eq!(
                    &DataContractCreateTransition::deserialize_from_bytes_untrusted(untagged)
                        .expect("expected it to decode"),
                    create
                );
            }
            StateTransition::DataContractUpdate(update) => {
                assert!(refused_as_not_the_one_form(
                    DataContractUpdateTransition::deserialize_from_bytes_untrusted(
                        &longer_untagged
                    )
                ));
                assert!(refused_as_not_the_one_form(
                    DataContractUpdateTransition::deserialize_from_bytes_untrusted_exact(
                        &longer_untagged
                    )
                ));
                assert_eq!(
                    &DataContractUpdateTransition::deserialize_from_bytes_untrusted(untagged)
                        .expect("expected it to decode"),
                    update
                );
            }
            _ => panic!("expected a contract transition"),
        }

        // Bytes after the transition are the decoder's to judge, as for any transition: the
        // loose decoders read the transition before them, the exact one refuses them
        let mut followed = tagged.clone();
        followed.push(0);
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted(&followed)
                .expect("expected the transition before the suffix to decode"),
            transition
        );
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_exact(&followed),
            Err(ProtocolError::PlatformDeserializationError(message)) if message.contains("left over")
        ));
    }
}

/// A transition carrying schemas decodes as it always did: from a longer form of an integer,
/// which the platform bincode configuration reads, and with bytes after it in a loose decode.
#[test]
fn should_decode_a_transition_carrying_schemas_as_before_in_every_framing() {
    let fifteen = version(15);
    for transition in transitions(&contract(fifteen), fifteen) {
        let tagged = transition
            .serialize_to_bytes()
            .expect("expected it to encode");
        // The transition's tag, then its version: the version written in a longer form
        let longer_tagged = in_a_longer_form(&tagged, 1);
        let longer_untagged = in_a_longer_form(&tagged[1..], 0);
        for bytes in [&tagged, &longer_tagged] {
            assert_eq!(
                StateTransition::deserialize_from_bytes_untrusted(bytes)
                    .expect("expected it to decode"),
                transition
            );
            assert_eq!(
                StateTransition::deserialize_from_bytes_untrusted_exact(bytes)
                    .expect("expected it to decode"),
                transition
            );
        }
        assert_eq!(
            StateTransition::deserialize_untagged_untrusted_exact(
                transition.state_transition_type(),
                &longer_untagged
            )
            .expect("expected it to decode"),
            transition
        );
        let mut followed = longer_tagged.clone();
        followed.push(0);
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted(&followed)
                .expect("expected it to decode"),
            transition
        );
    }
}

/// A client asks whether the contract a transition carries is in a format a network at a
/// protocol version takes, without the `validation` feature: schemas through protocol version
/// 15, definitions from 16. It agrees with the decoding a node runs.
#[test]
fn should_say_at_which_protocol_versions_a_transition_carries_its_contract_format() {
    for built_at in [15, 16] {
        for transition in transitions(&contract(version(built_at)), version(built_at)) {
            for protocol_version in [14, 15, 16] {
                let carried_there =
                    carried(&transition).is_carried_by_a_transition_at(protocol_version);
                assert_eq!(
                    carried_there,
                    (built_at == 16) == (protocol_version >= 16),
                    "built at {built_at}, asked at {protocol_version}"
                );
                assert_eq!(
                    carried_there,
                    decoded(&transition, version(protocol_version)).is_ok(),
                    "built at {built_at}, decoded at {protocol_version}"
                );
            }
        }
    }
}

/// A contract of `types` document types, each of `properties` short text properties.
fn contract_of(
    types: usize,
    properties: usize,
    platform_version: &PlatformVersion,
) -> DataContract {
    let schemas: serde_json::Map<String, serde_json::Value> = (0..types)
        .map(|document_type| {
            let members: serde_json::Map<String, serde_json::Value> = (0..properties)
                .map(|position| {
                    (
                        format!("p{position}"),
                        serde_json::json!({
                            "type": "string",
                            "maxLength": 20,
                            "position": position,
                        }),
                    )
                })
                .collect();
            (
                format!("t{document_type}"),
                serde_json::json!({
                    "type": "object",
                    "properties": members,
                    "additionalProperties": false,
                }),
            )
        })
        .collect();
    let format: DataContractInSerializationFormat = serde_json::from_value(serde_json::json!({
        "$formatVersion": "1",
        "id": platform_value::Identifier::new([7; 32]),
        "ownerId": platform_value::Identifier::new([8; 32]),
        "version": 1,
        "documentSchemas": schemas,
    }))
    .expect("expected the contract to read");
    DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
        .expect("expected the contract to build")
}

/// A transition carrying definitions is bounded by its bytes, the size of a state transition,
/// and by nothing else when it is decoded: not by how much memory the definitions take once
/// decoded, which depends on how the types that hold them are laid out. A contract of many
/// document types, and one of document types with many properties, each within the size of a
/// state transition, decode as the transitions they were written from.
#[test]
fn should_decode_a_transition_carrying_many_definitions_whatever_they_take_in_memory() {
    let platform_version = version(16);
    let max_size = platform_version.system_limits.max_state_transition_size as usize;
    for (types, properties) in [(1000, 1), (10, 100), (1, 100)] {
        let contract = contract_of(types, properties, platform_version);
        for state_transition in transitions(&contract, platform_version) {
            assert!(matches!(
                carried(&state_transition),
                DataContractInSerializationFormat::V3(_)
            ));
            let bytes = state_transition
                .serialize_to_bytes()
                .expect("expected the transition to encode");
            assert!(
                bytes.len() <= max_size,
                "{types} document types of {properties} properties take {} bytes",
                bytes.len()
            );
            let decoded = StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                &bytes,
                platform_version,
            )
            .unwrap_or_else(|error| {
                panic!("{types} document types of {properties} properties: {error}")
            });
            assert_eq!(decoded, state_transition);
        }
    }
}

/// The fixture contract of the latest version with a version 0 config: one every protocol
/// version's config holds, to which one thing at a time is added.
fn latest_contract_with_a_version_0_config() -> DataContract {
    let mut contract = contract(PlatformVersion::latest());
    contract.set_config(DataContractConfig::V0(DataContractConfigV0::default()));
    contract
}

fn refused_as_dropping(contract: &DataContract, platform_version: &PlatformVersion, what: &str) {
    let refusal = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        contract,
        platform_version,
    );
    assert!(
        matches!(&refusal, Err(ProtocolError::NotSupported(message)) if message.contains(what)),
        "{what} at protocol version {}: {refusal:?}",
        platform_version.protocol_version
    );
}

/// A transition is signed, so the contract it carries must be the contract given: below
/// protocol version 9 the format a transition carries (format version 0) has no tokens,
/// groups, keywords or description, and the config (version 0) no `sizedIntegerTypes`. A
/// contract declaring any of them is refused there, naming what would be dropped, by the
/// conversion and by the transition constructors through it. From protocol version 9 the
/// format holds them all.
#[test]
fn should_refuse_a_transition_that_would_drop_what_the_contract_declares() {
    let eight = version(8);
    let lossless = latest_contract_with_a_version_0_config();
    DataContractInSerializationFormat::try_from_data_contract_for_transition(&lossless, eight)
        .expect("expected a contract that loses nothing to convert at 8");

    let mut with_a_token = lossless.clone();
    with_a_token.set_tokens(BTreeMap::from([(
        0,
        TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
    )]));
    let mut with_a_group = lossless.clone();
    with_a_group.set_groups(BTreeMap::from([(
        0,
        Group::V0(GroupV0 {
            members: BTreeMap::from([(Identifier::new([1; 32]), 1)]),
            required_power: 1,
        }),
    )]));
    let mut with_keywords = lossless.clone();
    with_keywords.set_keywords(vec!["music".to_string()]);
    let mut with_a_description = lossless.clone();
    with_a_description.set_description(Some("A contract".to_string()));
    let mut with_sized_integer_types = lossless.clone();
    with_sized_integer_types.set_config(DataContractConfig::V1(DataContractConfigV1 {
        sized_integer_types: true,
        ..DataContractConfigV1::default()
    }));

    for (contract, what) in [
        (&with_a_token, "tokens"),
        (&with_a_group, "groups"),
        (&with_keywords, "keywords"),
        (&with_a_description, "description"),
        (&with_sized_integer_types, "sizedIntegerTypes"),
    ] {
        for protocol_version in [1, 8] {
            refused_as_dropping(contract, version(protocol_version), what);
        }
        assert!(
            DataContractCreateTransition::try_from_platform_versioned(contract.clone(), eight)
                .is_err(),
            "a create of a contract with {what}"
        );
        // From 9 the format holds it
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            contract,
            version(9),
        )
        .unwrap_or_else(|error| panic!("{what} at 9: {error}"));
    }

    // A version 1 config without sized integer types says what a version 0 says
    let mut without_sized_integer_types = lossless.clone();
    without_sized_integer_types.set_config(DataContractConfig::V1(DataContractConfigV1 {
        sized_integer_types: false,
        ..DataContractConfigV1::default()
    }));
    DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &without_sized_integer_types,
        eight,
    )
    .expect("expected a config that loses nothing to convert at 8");
}

/// A contract that loses nothing converts for a transition exactly as it converted before: at
/// every protocol version up to 15, the format the version selects, as
/// `try_from_platform_versioned` gives it.
#[test]
fn should_convert_a_contract_that_loses_nothing_as_before() {
    for protocol_version in [1, 8, 9, 13, 14, 15] {
        let platform_version = version(protocol_version);
        let contract = contract(platform_version);
        assert_eq!(
            DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &contract,
                platform_version
            )
            .unwrap_or_else(|error| panic!("{protocol_version}: {error}")),
            DataContractInSerializationFormat::try_from_platform_versioned(
                &contract,
                platform_version
            )
            .unwrap_or_else(|error| panic!("{protocol_version}: {error}")),
            "{protocol_version}"
        );
    }
}

/// A contract built at protocol version 1 holds a generation 0 config, which a network
/// registers through protocol version 9 and not from 10 (nodes refuse it from 12). The
/// conversion for a transition refuses it there before anything is signed, saying which
/// generation the network registers and the way out, and the transition constructors refuse
/// it through it. The config is not raised on the way out: the client rebuilds the contract
/// for the network, and what it then holds is what it registers.
#[test]
fn should_refuse_a_config_generation_the_network_does_not_register() {
    let draft = contract(version(1));
    assert_eq!(draft.config().version(), 0);

    for protocol_version in [1, 8, 9] {
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &draft,
            version(protocol_version),
        )
        .unwrap_or_else(|error| panic!("a generation 0 config at {protocol_version}: {error}"));
    }

    for protocol_version in [10, 12, 15, 16] {
        let platform_version = version(protocol_version);
        let refusal = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &draft,
            platform_version,
        )
        .expect_err("expected a generation 0 config refused");
        let ProtocolError::DataContractNotWholeError(not_whole) = &refusal else {
            panic!("at {protocol_version}: {refusal}");
        };
        assert!(not_whole.is_for_registration());
        assert_eq!(not_whole.protocol_version(), protocol_version);
        assert_eq!(
            not_whole.part(),
            &DataContractPartNotWhole::ConfigGeneration {
                held: 0,
                minimum: 1
            }
        );
        assert!(
            DataContractCreateTransition::try_from_platform_versioned(
                draft.clone(),
                platform_version
            )
            .is_err(),
            "a create at {protocol_version}"
        );
        let update: Result<DataContractUpdateTransition, _> =
            (draft.clone(), 3).try_into_platform_versioned(platform_version);
        assert!(update.is_err(), "an update at {protocol_version}");
    }

    assert_eq!(
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &draft,
            version(16)
        )
        .expect_err("expected a generation 0 config refused")
        .to_string(),
        "the data contract cannot be registered as it is held on a network at protocol version \
         16: a node there does not register a config of generation 0: the lowest generation it \
         registers is 1. Rebuild the contract at protocol version 16 first (`rebuild_at`, \
         `rebuildAt` in JavaScript), then build the transition from the rebuilt contract"
    );

    // Rebuilt for the network, the contract converts, and carries what it now holds: the
    // lowest generation the network registers, every value kept, integer properties unsized
    let latest = PlatformVersion::latest();
    let mut rebuilt = draft.clone();
    rebuilt
        .rebuild_at(latest)
        .expect("expected the draft to rebuild");
    let carried =
        DataContractInSerializationFormat::try_from_data_contract_for_transition(&rebuilt, latest)
            .expect("expected the rebuilt contract to convert");
    assert_eq!(carried.config(), rebuilt.config());
    assert_eq!(carried.config().version(), 1);
    assert!(!carried.config().sized_integer_types());
    assert_eq!(draft.config().version(), 0, "the draft is as it was");
}
