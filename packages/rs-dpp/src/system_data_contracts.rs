use crate::data_contract::DataContractFactory;
use crate::prelude::*;
use crate::ProtocolError;
use std::collections::{BTreeMap, BTreeSet};

use crate::data_contract::accessors::v0::DataContractV0Setters;
use crate::data_contract::config::v1::DataContractConfigSettersV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
pub use data_contracts::*;
use platform_version::version::PlatformVersion;

/// Every system contract the latest protocol version has: each of `SystemDataContract::ALL`
/// but the reserved `FeatureFlags` slot, which no version has, and the token market contract
/// before its protocol version (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`). Every other
/// system contract exists at the latest version. For the tests that load each of them: one
/// that does not load is a failure, not a contract to leave out.
#[cfg(test)]
pub(crate) fn system_data_contracts_at_latest() -> Vec<SystemDataContract> {
    use platform_version::version::feature_initial_protocol_versions::TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION;

    let latest = PlatformVersion::latest().protocol_version;
    SystemDataContract::ALL
        .into_iter()
        .filter(|system_contract| match system_contract {
            SystemDataContract::FeatureFlags => false,
            SystemDataContract::TokenMarket => latest >= TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION,
            _ => true,
        })
        .collect()
}

pub trait ConfigurationForSystemContract {
    fn configuration_in_platform_version(
        &self,
        version: &PlatformVersion,
    ) -> Result<DataContractConfig, ProtocolError>;
}

impl ConfigurationForSystemContract for SystemDataContract {
    fn configuration_in_platform_version(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<DataContractConfig, ProtocolError> {
        match self {
            SystemDataContract::Withdrawals => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(false);
                Ok(config)
            }
            SystemDataContract::MasternodeRewards => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(false);
                Ok(config)
            }
            // Reserved slot with no implementation. Any caller that reaches here
            // has a bug (they should have short-circuited on `source()` returning
            // `ContractReserved`). Return a harmless default config rather than
            // panicking so this failure mode stays non-fatal.
            SystemDataContract::FeatureFlags => {
                DataContractConfig::default_for_version(platform_version)
            }
            SystemDataContract::DPNS => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(false);
                Ok(config)
            }
            SystemDataContract::Dashpay => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(false);
                Ok(config)
            }
            SystemDataContract::WalletUtils => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(false);
                Ok(config)
            }
            SystemDataContract::TokenHistory => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(true);
                Ok(config)
            }
            SystemDataContract::KeywordSearch => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(true);
                Ok(config)
            }
            SystemDataContract::DocumentHistory => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(true);
                Ok(config)
            }
            SystemDataContract::AppConnect => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(true);
                Ok(config)
            }
            SystemDataContract::ModerationCharters => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(true);
                Ok(config)
            }
            SystemDataContract::DecisionProposals => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(true);
                Ok(config)
            }
            // Every integer of an order is a signed 8-byte value: the `depth` index of each
            // order type sums one of them, which a summed property must be, and a partial fill
            // rewrites `remaining` (and a bid's `escrow`) without changing the stored size of
            // the order.
            SystemDataContract::TokenMarket => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(false);
                Ok(config)
            }
            // `recipientKeyIndex` is stored as the four bytes of a key id.
            SystemDataContract::KeyExchange => {
                let mut config = DataContractConfig::default_for_version(platform_version)?;
                config.set_sized_integer_types_enabled(true);
                Ok(config)
            }
        }
    }
}

/// Builds a system contract from its source, under its published id, with full validation
/// except where this build refuses that as not supported
/// (`DataContractFactory::create_own_with_id`): a node's build refuses it nowhere.
///
/// The contract is parsed under the published id rather than one derived from the owner and
/// a nonce and renamed afterwards: the document types remember the contract id they belong
/// to, and the checks that compare against it read that one. The moderation charters
/// contract's key references require keys bound to its own document types (`boundTo`), which
/// would name the wrong contract under any other id.
fn create_data_contract(
    factory: &DataContractFactory,
    system_contract: SystemDataContract,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let DataContractSource {
        id_bytes,
        owner_id_bytes,
        version,
        definitions,
        document_schemas,
    } = system_contract
        .source(platform_version)
        .map_err(|e| ProtocolError::Generic(e.to_string()))?;

    let mut data_contract = factory.create_own_with_id(
        Identifier::from(id_bytes),
        Identifier::from(owner_id_bytes),
        0,
        document_schemas.into(),
        Some(system_contract.configuration_in_platform_version(platform_version)?),
        definitions.map(|def| def.into()),
    )?;

    data_contract.data_contract_mut().set_version(version);

    held_as_a_node_stores_it(data_contract.data_contract_owned(), platform_version)
}

/// `contract`, built from the JSON schemas of its source, held in the form a node stores a
/// contract in at `platform_version`.
///
/// Through protocol version 15 that is the contract as built: a contract is stored with its
/// schemas. From protocol version 16 a contract is stored as its typed definitions alone
/// (`contract_storage_serialization_version` 3), in the form it is held in, so the contract
/// is rebuilt here from the definitions its schemas read as, as a node reads it back from
/// state. The schemas of a system contract's source say `"type": "integer"`, which every
/// protocol version below 16 reads, and a definition names the type an integer property is
/// stored as: the names are those of the types the source's bounds and the contract's
/// `sizedIntegerTypes` give ([`DataContract::naming_integer_types`]), the ones the first block
/// of protocol version 16 writes for the same contract already in state. A system contract registered at genesis or by a protocol upgrade is then stored as
/// one registered by a transition is, a chain born at a version stores it as a chain upgraded
/// to that version does, and applying it again compares definitions with the definitions in
/// state. A schema of a system contract that reads as no definition is an error of the
/// contract's source.
fn held_as_a_node_stores_it(
    contract: DataContract,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .contract_storage_serialization_version
    {
        // A contract is stored with its schemas
        0..=2 => Ok(contract),
        3 => {
            // The sources serve every protocol version, and say `"type": "integer"` as the
            // ones before protocol version 16 read it: a definition names the type each
            // integer property is stored as
            let named = contract.naming_integer_types(platform_version)?;
            let definitions =
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    &named,
                    platform_version,
                )?;
            DataContract::try_from_platform_versioned(
                definitions,
                false,
                &mut vec![],
                platform_version,
            )
        }
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "load_system_data_contract (contract_storage_serialization_version)"
                .to_string(),
            known_versions: vec![0, 1, 2, 3],
            received: version,
        }),
    }
}

pub fn load_system_data_contract(
    system_contract: SystemDataContract,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let factory = DataContractFactory::new(platform_version.protocol_version)?;

    create_data_contract(&factory, system_contract, platform_version)
}

pub fn load_system_data_contracts(
    system_contracts: BTreeSet<SystemDataContract>,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<SystemDataContract, DataContract>, ProtocolError> {
    let factory = DataContractFactory::new(platform_version.protocol_version)?;

    system_contracts
        .into_iter()
        .map(|system_contract| {
            let data_contract = create_data_contract(&factory, system_contract, platform_version)?;

            Ok((system_contract, data_contract))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::serialized_version::DataContractInSerializationFormat;
    use crate::serialization::PlatformSerializableWithPlatformVersion;
    use platform_version::TryIntoPlatformVersioned;
    /// A system contract is written by genesis and protocol upgrades, which nothing refuses
    /// before Drive does, so each must fit the contract size caps at every protocol version
    /// that has it: its bytes in the format transitions carry, and the bytes a node holds to
    /// that cap where it stores a contract, under `max_serialized_size`, and its bytes with
    /// its compiled document types under `max_compiled_contract_size`, whether a node stores
    /// them (protocol version 15) or measures them (from protocol version 16, where a system
    /// contract is stored as its typed definitions alone).
    #[cfg(feature = "validation")]
    #[test]
    fn should_fit_every_system_contract_under_the_contract_size_caps() {
        use crate::serialization::PlatformSerializableWithPlatformVersion;
        use platform_version::version::PLATFORM_VERSIONS;

        for platform_version in PLATFORM_VERSIONS.iter() {
            let contract_versions = &platform_version.system_data_contracts;
            for system_contract in SystemDataContract::ALL {
                // Only the contracts a version has; any of them failing to load fails the test
                let absent = match system_contract {
                    // A reserved slot, with no contract at any version
                    SystemDataContract::FeatureFlags => true,
                    // Inserted by the upgrade to protocol version 13; earlier meta-schemas
                    // refuse its schema
                    SystemDataContract::DocumentHistory => platform_version.protocol_version < 13,
                    SystemDataContract::AppConnect => contract_versions.app_connect == 0,
                    SystemDataContract::ModerationCharters => {
                        contract_versions.moderation_charters == 0
                    }
                    SystemDataContract::DecisionProposals => {
                        contract_versions.decision_proposals == 0
                    }
                    SystemDataContract::TokenMarket => contract_versions.token_market == 0,
                    SystemDataContract::KeyExchange => contract_versions.key_exchange == 0,
                    SystemDataContract::Withdrawals
                    | SystemDataContract::MasternodeRewards
                    | SystemDataContract::DPNS
                    | SystemDataContract::Dashpay
                    | SystemDataContract::WalletUtils
                    | SystemDataContract::TokenHistory
                    | SystemDataContract::KeywordSearch => false,
                };
                if absent {
                    continue;
                }
                let contract = load_system_data_contract(system_contract, platform_version)
                    .unwrap_or_else(|error| {
                        panic!(
                            "{system_contract:?} does not load at protocol version {}: {error}",
                            platform_version.protocol_version
                        )
                    });
                let origin = format!(
                    "{system_contract:?} at protocol version {}",
                    platform_version.protocol_version
                );
                let carried_size = contract
                    .serialize_to_bytes_with_platform_version(platform_version)
                    .expect("expected the system contract to serialize")
                    .len();
                assert!(
                    carried_size
                        <= platform_version.dpp.contract_versions.max_serialized_size as usize,
                    "{origin} serializes to {carried_size} bytes"
                );
                let stored = contract
                    .serialize_to_storage_bytes_with_capped_sizes(platform_version)
                    .expect("expected the system contract to serialize for storage");
                assert!(
                    stored.carried_size
                        <= platform_version.dpp.contract_versions.max_serialized_size as usize,
                    "{origin} is held to {} bytes without its compiled document types",
                    stored.carried_size
                );
                if let Some(max_compiled_size) =
                    platform_version.system_limits.max_compiled_contract_size
                {
                    assert!(
                        stored.compiled_size <= max_compiled_size as usize,
                        "{origin} compiles to {} bytes",
                        stored.compiled_size
                    );
                }
                // From protocol version 16 a system contract is held, and so stored, as its
                // typed definitions
                assert_eq!(
                    contract.is_held_as_definitions(),
                    platform_version.protocol_version >= 16,
                    "{origin}"
                );
                assert_eq!(
                    stored.bytes.first() == Some(&3),
                    platform_version.protocol_version >= 16,
                    "{origin}"
                );
            }
        }
    }

    /// The loader holds a system contract in the form the version stores a contract in, and
    /// refuses a version whose stored format it does not know, where it would otherwise hand
    /// back a contract held as a version before 16 holds it.
    #[test]
    fn should_refuse_to_load_a_system_contract_for_an_unknown_stored_format() {
        let mut unknown = PlatformVersion::latest().clone();
        unknown
            .dpp
            .contract_versions
            .contract_storage_serialization_version = 4;
        assert!(matches!(
            load_system_data_contract(SystemDataContract::DPNS, &unknown),
            Err(ProtocolError::UnknownVersionMismatch { known_versions, received: 4, .. })
                if known_versions == vec![0, 1, 2, 3]
        ));
    }

    /// An object's path, with its members' names and positions in map order.
    type ObjectMembers = (String, Vec<(String, Option<u64>)>);

    /// The objects of `properties` (a `properties` map) and of the objects inside them, at
    /// every depth.
    fn object_members(
        properties: &serde_json::Map<String, serde_json::Value>,
        path: &str,
        objects: &mut Vec<ObjectMembers>,
    ) {
        for (name, schema) in properties {
            let Some(serde_json::Value::Object(members)) = schema.get("properties") else {
                continue;
            };
            let path = format!("{path}.{name}");
            objects.push((
                path.clone(),
                members
                    .iter()
                    .map(|(member, schema)| {
                        let position = schema.get("position").and_then(serde_json::Value::as_u64);
                        (member.clone(), position)
                    })
                    .collect(),
            ));
            object_members(members, &path, objects);
        }
    }

    /// An object stores its members in the schema's map order, and from protocol version 15 a
    /// contract's objects must list them in position order, one after another. Every object of
    /// every system contract, at every protocol version that has it, already does, so the system
    /// contracts pass the rule new contracts are held to, and their objects are stored in their
    /// position order.
    #[test]
    fn should_write_every_system_contract_object_in_position_order() {
        use platform_version::version::PLATFORM_VERSIONS;

        let mut seen = BTreeSet::new();
        for platform_version in PLATFORM_VERSIONS.iter() {
            for system_contract in SystemDataContract::ALL {
                // A contract a version does not have fails to load its source
                let Ok(source) = system_contract.source(platform_version) else {
                    continue;
                };
                let mut objects = Vec::new();
                if let Some(document_schemas) = source.document_schemas.as_object() {
                    for (name, schema) in document_schemas {
                        if let Some(serde_json::Value::Object(properties)) =
                            schema.get("properties")
                        {
                            object_members(properties, name, &mut objects);
                        }
                    }
                }
                if let Some(definitions) = source
                    .definitions
                    .as_ref()
                    .and_then(serde_json::Value::as_object)
                {
                    object_members(definitions, "$defs", &mut objects);
                }
                for (path, members) in objects {
                    let origin = format!(
                        "{system_contract:?} {path} at protocol version {}",
                        platform_version.protocol_version
                    );
                    let first = members.first().and_then(|(_, position)| *position);
                    for (index, (member, position)) in members.iter().enumerate() {
                        assert_eq!(
                            *position,
                            first.map(|first| first + index as u64),
                            "{origin}: member {member} is not where its position puts it"
                        );
                    }
                    seen.insert(format!("{system_contract:?} {path}"));
                }
            }
        }
        // The objects the system contracts are known to have: a contract that stopped loading
        // would leave them out
        for object in [
            "DPNS domain.records",
            "DPNS domain.subdomainRules",
            "ModerationCharters submittedCharter.rewardSplit",
        ] {
            assert!(seen.contains(object), "{object} was not checked: {seen:?}");
        }
    }

    #[test]
    fn test_load_system_data_contract_v8_vs_v9() {
        let contract_1 = load_system_data_contract(
            SystemDataContract::TokenHistory,
            PlatformVersion::get(8).unwrap(),
        )
        .expect("data_contract");
        let contract_2 = load_system_data_contract(
            SystemDataContract::TokenHistory,
            PlatformVersion::get(9).unwrap(),
        )
        .expect("data_contract");
        assert_ne!(contract_1, contract_2);
    }

    #[test]
    fn serialize_withdrawal_contract_v1_vs_v9() {
        let contract_1 = load_system_data_contract(
            SystemDataContract::Withdrawals,
            PlatformVersion::get(1).unwrap(),
        )
        .expect("data_contract");
        let contract_2 = load_system_data_contract(
            SystemDataContract::Withdrawals,
            PlatformVersion::get(9).unwrap(),
        )
        .expect("data_contract");

        assert_ne!(contract_1, contract_2);
        let v1_ser: DataContractInSerializationFormat = contract_1
            .clone()
            .try_into_platform_versioned(PlatformVersion::get(1).unwrap())
            .expect("expected to serialize");
        let v2_ser: DataContractInSerializationFormat = contract_2
            .clone()
            .try_into_platform_versioned(PlatformVersion::get(1).unwrap())
            .expect("expected to serialize");
        assert_eq!(v1_ser, v2_ser);

        let v1_bytes = contract_1
            .serialize_to_bytes_with_platform_version(PlatformVersion::get(1).unwrap())
            .expect("expected to serialize");
        let v8_bytes = contract_1
            .serialize_to_bytes_with_platform_version(PlatformVersion::get(8).unwrap())
            .expect("expected to serialize");
        let v9_bytes = contract_1
            .serialize_to_bytes_with_platform_version(PlatformVersion::get(9).unwrap())
            .expect("expected to serialize");
        assert_eq!(v1_bytes.len(), 1747);
        assert_eq!(v8_bytes.len(), 1747);
        assert_eq!(v9_bytes.len(), 1757); // this will still use a config v0 without sized_integer_types

        let v1_bytes = contract_2
            .serialize_to_bytes_with_platform_version(PlatformVersion::get(8).unwrap())
            .expect("expected to serialize");
        let v8_bytes = contract_2
            .serialize_to_bytes_with_platform_version(PlatformVersion::get(8).unwrap())
            .expect("expected to serialize");
        let v9_bytes = contract_2
            .serialize_to_bytes_with_platform_version(PlatformVersion::get(9).unwrap())
            .expect("expected to serialize");
        assert_eq!(v1_bytes.len(), 1747);
        assert_eq!(v8_bytes.len(), 1747);
        assert_eq!(v9_bytes.len(), 1758); // this will use a config v1 in serialization with sized_integer_types
    }
}

#[cfg(all(test, feature = "app-connect-contract", feature = "validation"))]
mod app_connect_tests {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::random_document::CreateRandomDocument;
    use crate::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
    use crate::document::{Document, DocumentV0Getters, DocumentV0Setters};
    use platform_value::Value;

    fn response(contract: &DataContract) -> Document {
        let mut document = contract
            .document_type_for_name("loginKeyResponse")
            .expect("response type")
            .random_document(Some(42), PlatformVersion::latest())
            .expect("response document");
        document.set_properties(BTreeMap::from([
            (
                "appEphemeralPubKeyHash".into(),
                Value::Bytes(vec![0x11; 20]),
            ),
            ("walletEphemeralPubKey".into(), Value::Bytes(vec![0x22; 33])),
            ("encryptedPayload".into(), Value::Bytes(vec![0x33; 60])),
        ]));
        document
    }

    #[test]
    fn should_validate_app_connect_response_lengths() {
        let platform_version = PlatformVersion::latest();
        let contract = load_system_data_contract(SystemDataContract::AppConnect, platform_version)
            .expect("system contract");
        for (property, length, expected) in [
            ("appEphemeralPubKeyHash", 19, false),
            ("appEphemeralPubKeyHash", 20, true),
            ("appEphemeralPubKeyHash", 21, false),
            ("walletEphemeralPubKey", 32, false),
            ("walletEphemeralPubKey", 33, true),
            ("walletEphemeralPubKey", 34, false),
            ("encryptedPayload", 59, false),
            ("encryptedPayload", 60, true),
            ("encryptedPayload", 572, true),
            ("encryptedPayload", 573, false),
        ] {
            let mut document = response(&contract);
            document.set(property, Value::Bytes(vec![0x44; length]));
            let result = contract
                .validate_document("loginKeyResponse", &document, platform_version)
                .expect("validation executes");
            assert_eq!(
                result.is_valid(),
                expected,
                "{property}: {length} bytes: {result:?}"
            );
        }
    }

    #[test]
    fn should_require_only_the_three_app_connect_response_properties() {
        let platform_version = PlatformVersion::latest();
        let contract = load_system_data_contract(SystemDataContract::AppConnect, platform_version)
            .expect("system contract");
        assert_eq!(contract.document_types().len(), 1);
        for property in [
            "appEphemeralPubKeyHash",
            "walletEphemeralPubKey",
            "encryptedPayload",
        ] {
            let mut document = response(&contract);
            document.properties_mut().remove(property);
            assert!(
                !contract
                    .validate_document("loginKeyResponse", &document, platform_version)
                    .expect("validation executes")
                    .is_valid(),
                "{property} is required"
            );
        }
        let mut document = response(&contract);
        document.set("contractId", Value::Bytes(vec![0x55; 32]));
        assert!(
            !contract
                .validate_document("loginKeyResponse", &document, platform_version)
                .expect("validation executes")
                .is_valid(),
            "the former contractId field is not admitted"
        );
    }
}

#[cfg(all(test, feature = "moderation-charters-contract", feature = "validation"))]
mod moderation_charters_tests {
    use super::*;
    use crate::consensus::basic::document::PropertyConstraintViolation;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::accessors::{
        DocumentTypeV0Getters, DocumentTypeV2Getters,
    };
    use crate::data_contract::document_type::random_document::CreateRandomDocument;
    use crate::data_contract::document_type::{
        ContestedIndexResolution, ContractReferenceModeration, DistinctFrom,
        DocumentPropertyReferenceTarget, DocumentPropertyType, DocumentType, EncryptedForRecipient,
        EncryptionScheme, KeyReferenceIdentityProperty, LookupKeySource, PropertyReference,
        StringPropertySizes,
    };
    use crate::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
    use crate::document::{Document, DocumentV0Getters, DocumentV0Setters};
    use crate::identity::Purpose;
    use crate::moderation_charter::{
        property_names, ElectedCharter, ModerationCharterRewardSplit, SubmittedCharter,
        ADDED_MODERATOR_DOCUMENT_TYPE_NAME, ELECTED_CHARTER_DOCUMENT_TYPE_NAME,
        JOIN_REQUEST_DOCUMENT_TYPE_NAME, MODERATION_CHARTERS_CONTRACT_ID,
        REASON_DOCUMENT_TYPE_NAME, REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
        RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
    };
    use platform_value::{Identifier, Value};

    fn contract() -> DataContract {
        load_system_data_contract(
            SystemDataContract::ModerationCharters,
            PlatformVersion::latest(),
        )
        .expect("the moderation charters contract loads")
    }

    fn document_type<'a>(contract: &'a DataContract, name: &str) -> &'a DocumentType {
        contract
            .document_types()
            .get(name)
            .unwrap_or_else(|| panic!("the {name} type"))
    }

    fn reference<'a>(
        contract: &'a DataContract,
        type_name: &str,
        property: &str,
    ) -> PropertyReference<'a> {
        document_type(contract, type_name)
            .flattened_properties()
            .get(property)
            .unwrap_or_else(|| panic!("{type_name}.{property}"))
            .property_type
            .reference()
            .unwrap_or_else(|| panic!("{type_name}.{property} declares a reference"))
    }

    fn proposal() -> SubmittedCharter {
        SubmittedCharter {
            target_contract_id: Identifier::from([9u8; 32]),
            description: "We remove spam and doxing within a day.".to_string(),
            reasons: vec![Identifier::from([3u8; 32]), Identifier::from([4u8; 32])],
            moderators_share: None,
            reward_split: ModerationCharterRewardSplit {
                leader: 10,
                equal: 40,
                actions: 50,
            },
        }
    }

    fn document_with(
        contract: &DataContract,
        type_name: &str,
        properties: std::collections::BTreeMap<String, Value>,
    ) -> Document {
        let mut document = document_type(contract, type_name)
            .random_document(Some(42), PlatformVersion::latest())
            .expect("a random document");
        document.set_properties(properties);
        document
    }

    fn schema_validation(
        contract: &DataContract,
        type_name: &str,
        document: &Document,
    ) -> Vec<ConsensusError> {
        contract
            .validate_document(type_name, document, PlatformVersion::latest())
            .expect("validation executes")
            .errors
    }

    /// The members a charter elects bound how many approvals a `deleteSettled` rule may ask
    /// for, through `SystemLimits::max_moderation_charter_elected_members`: the limit and the
    /// schema must agree.
    #[test]
    fn should_elect_as_many_members_as_the_system_limit_says() {
        let contract = contract();
        let members = document_type(&contract, ELECTED_CHARTER_DOCUMENT_TYPE_NAME)
            .schema()
            .get_optional_value("properties")
            .ok()
            .flatten()
            .and_then(|properties| properties.get_optional_value("members").ok().flatten())
            .and_then(|members| {
                members
                    .get_optional_integer::<u16>("maxItems")
                    .ok()
                    .flatten()
            })
            .expect("electedCharter.members declares maxItems");
        assert_eq!(
            members,
            PlatformVersion::latest()
                .system_limits
                .max_moderation_charter_elected_members
        );
    }

    #[test]
    fn should_spell_the_same_id_in_the_crate_and_in_dpp() {
        assert_eq!(
            moderation_charters_contract::ID,
            MODERATION_CHARTERS_CONTRACT_ID
        );
        assert_eq!(contract().id(), MODERATION_CHARTERS_CONTRACT_ID);
    }

    /// The document types remember the contract id they were parsed under, and the key bound
    /// and lookup checks compare against it, so the contract has to be built under its
    /// published id rather than renamed afterwards.
    #[test]
    fn should_parse_every_document_type_under_the_published_id() {
        let contract = contract();
        let mut names: Vec<&str> = contract
            .document_types()
            .keys()
            .map(String::as_str)
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
                ELECTED_CHARTER_DOCUMENT_TYPE_NAME,
                JOIN_REQUEST_DOCUMENT_TYPE_NAME,
                REASON_DOCUMENT_TYPE_NAME,
                REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
                RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME,
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
            ]
        );
        for name in names {
            let document_type = document_type(&contract, name);
            assert_eq!(
                document_type.data_contract_id(),
                MODERATION_CHARTERS_CONTRACT_ID
            );
            assert!(!document_type.documents_mutable(), "{name} is immutable");
            // A team change is undone by deleting it: an addition takes the member off, a
            // removal puts them back, a resignation request is withdrawn. What makes the
            // charter is final.
            assert_eq!(
                document_type.documents_can_be_deleted(),
                [
                    ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
                    REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
                    RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME,
                ]
                .contains(&name),
                "{name}: only the team changes can be deleted"
            );
        }
    }

    #[test]
    fn should_declare_only_the_elected_charter_as_a_no_locking_contest() {
        let contract = contract();
        for name in [
            REASON_DOCUMENT_TYPE_NAME,
            SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
            JOIN_REQUEST_DOCUMENT_TYPE_NAME,
            ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
            REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
            RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME,
        ] {
            assert!(
                document_type(&contract, name)
                    .find_contested_index()
                    .is_none(),
                "{name} is not contested"
            );
        }
        let index = document_type(&contract, ELECTED_CHARTER_DOCUMENT_TYPE_NAME)
            .find_contested_index()
            .expect("the elected charter type has a contested index");
        assert_eq!(index.name, "byTargetContract");
        assert!(index.unique);
        assert_eq!(
            index
                .properties
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            vec![property_names::TARGET_CONTRACT_ID]
        );
        assert_eq!(
            index
                .contested_index
                .as_ref()
                .expect("contested")
                .resolution,
            ContestedIndexResolution::MasternodeVoteNoLocking
        );
    }

    #[test]
    fn should_let_teams_form_before_the_election_opens() {
        let contract = contract();
        let moderation =
            |type_name| match reference(&contract, type_name, property_names::TARGET_CONTRACT_ID) {
                PropertyReference::Value(DocumentPropertyReferenceTarget::Contract {
                    contract_requirements,
                }) => contract_requirements.moderation,
                other => panic!("{type_name}.targetContractId: {other:?}"),
            };
        assert_eq!(
            moderation(SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME),
            Some(ContractReferenceModeration::Elected)
        );
        assert_eq!(
            moderation(ELECTED_CHARTER_DOCUMENT_TYPE_NAME),
            Some(ContractReferenceModeration::ElectionOpen)
        );
    }

    #[test]
    fn should_list_reasons_as_references_to_reason_documents() {
        let contract = contract();
        match reference(
            &contract,
            SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
            property_names::REASONS,
        ) {
            PropertyReference::Elements {
                target:
                    DocumentPropertyReferenceTarget::PermanentDocument {
                        contract_id: None,
                        document_type_name,
                        ..
                    },
                max_items,
            } => {
                assert_eq!(document_type_name, REASON_DOCUMENT_TYPE_NAME);
                assert_eq!(max_items, 64);
            }
            other => panic!("reasons: {other:?}"),
        }
    }

    #[test]
    fn should_address_a_join_request_to_the_leader_under_bound_keys() {
        let contract = contract();
        match reference(
            &contract,
            JOIN_REQUEST_DOCUMENT_TYPE_NAME,
            "submittedCharterId",
        ) {
            PropertyReference::Value(DocumentPropertyReferenceTarget::PermanentDocument {
                document_type_name,
                property_agreement,
                ..
            }) => {
                assert_eq!(document_type_name, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME);
                assert_eq!(
                    property_agreement.get("recipientId").map(String::as_str),
                    Some("$ownerId"),
                    "the recipient is the proposal's owner"
                );
            }
            other => panic!("submittedCharterId: {other:?}"),
        }
        match reference(&contract, JOIN_REQUEST_DOCUMENT_TYPE_NAME, "recipientId") {
            PropertyReference::Value(DocumentPropertyReferenceTarget::IdentityPublicKey {
                key_id_property,
                key_requirements,
            }) => {
                assert_eq!(key_id_property, "recipientKeyId");
                assert_eq!(key_requirements.purpose, Some(Purpose::DECRYPTION));
                assert_eq!(
                    key_requirements.bound_to.as_deref(),
                    Some(SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME)
                );
            }
            other => panic!("recipientId: {other:?}"),
        }
        match reference(&contract, JOIN_REQUEST_DOCUMENT_TYPE_NAME, "senderKeyId") {
            PropertyReference::KeyId(key_reference) => {
                assert_eq!(
                    key_reference.identity_property,
                    KeyReferenceIdentityProperty::OwnerId
                );
                assert_eq!(
                    key_reference.key_requirements.purpose,
                    Some(Purpose::ENCRYPTION)
                );
                assert_eq!(
                    key_reference.key_requirements.bound_to.as_deref(),
                    Some(JOIN_REQUEST_DOCUMENT_TYPE_NAME)
                );
            }
            other => panic!("senderKeyId: {other:?}"),
        }
        let encrypted_for = document_type(&contract, JOIN_REQUEST_DOCUMENT_TYPE_NAME)
            .flattened_properties()
            .get("encryptedMessage")
            .and_then(|property| property.encrypted_for.clone())
            .expect("the message declares its envelope");
        assert_eq!(
            encrypted_for.recipient,
            EncryptedForRecipient::Property("recipientId".to_string())
        );
        assert_eq!(encrypted_for.recipient_key, "recipientKeyId");
        assert_eq!(encrypted_for.sender_key, "senderKeyId");
        assert_eq!(
            encrypted_for.scheme,
            EncryptionScheme::EcdhSecp256k1Aes256Cbc
        );
    }

    #[test]
    fn should_open_the_contest_only_from_the_leaders_own_proposal() {
        let contract = contract();
        match reference(
            &contract,
            ELECTED_CHARTER_DOCUMENT_TYPE_NAME,
            property_names::SUBMITTED_CHARTER_ID,
        ) {
            PropertyReference::Value(DocumentPropertyReferenceTarget::PermanentDocument {
                document_type_name,
                property_agreement,
                ..
            }) => {
                assert_eq!(document_type_name, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME);
                assert_eq!(
                    property_agreement.get("$ownerId").map(String::as_str),
                    Some("$ownerId")
                );
                assert_eq!(
                    property_agreement
                        .get(property_names::TARGET_CONTRACT_ID)
                        .map(String::as_str),
                    Some(property_names::TARGET_CONTRACT_ID)
                );
            }
            other => panic!("submittedCharterId: {other:?}"),
        }
    }

    #[test]
    fn should_choose_members_only_from_the_proposals_join_requests() {
        let contract = contract();
        let members = document_type(&contract, ELECTED_CHARTER_DOCUMENT_TYPE_NAME)
            .flattened_properties()
            .get(property_names::MEMBERS)
            .expect("members")
            .clone();
        match members.property_type.reference() {
            Some(PropertyReference::Elements {
                target:
                    DocumentPropertyReferenceTarget::PermanentDocumentLookup {
                        document_type_name,
                        lookup,
                        ..
                    },
                max_items,
            }) => {
                assert_eq!(document_type_name, JOIN_REQUEST_DOCUMENT_TYPE_NAME);
                assert_eq!(max_items, 15);
                assert_eq!(
                    lookup.resolve_index(
                        document_type(&contract, JOIN_REQUEST_DOCUMENT_TYPE_NAME).as_ref()
                    ),
                    Ok("bySubmittedCharter".to_string())
                );
                assert_eq!(
                    lookup.keys.get(property_names::SUBMITTED_CHARTER_ID),
                    Some(&LookupKeySource::Property(
                        property_names::SUBMITTED_CHARTER_ID.to_string()
                    ))
                );
                assert_eq!(
                    lookup.keys.get("$ownerId"),
                    Some(&LookupKeySource::ReferenceValue)
                );
            }
            other => panic!("members: {other:?}"),
        }
        let DocumentPropertyType::TypedArray(typed_array) = &members.property_type else {
            panic!("members is a typed array");
        };
        assert!(typed_array.unique_items);
        assert_eq!(typed_array.min_items.unwrap_or_default(), 0);
        assert_eq!(
            members.distinct_from,
            Some(DistinctFrom::OwnerId),
            "the leader cannot list themself"
        );
        let join_request = document_type(&contract, JOIN_REQUEST_DOCUMENT_TYPE_NAME);
        let index = join_request
            .indexes()
            .get("bySubmittedCharter")
            .expect("the join request's unique index");
        assert!(index.unique);
        assert!(
            !join_request.documents_transferable().is_transferable(),
            "a lookup may key on $ownerId only on a type that cannot change hands"
        );
    }

    #[test]
    fn should_round_trip_a_proposal_through_the_system_contract() {
        let contract = contract();
        let proposal = proposal();
        let document = document_with(
            &contract,
            SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
            proposal.to_document_properties(),
        );
        assert_eq!(
            schema_validation(&contract, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME, &document),
            vec![],
            "the encoded proposal passes the schema"
        );
        let read = SubmittedCharter::from_document_properties(document.properties())
            .into_data()
            .expect("the proposal reads");
        assert_eq!(read, proposal);
    }

    /// A proposal's reward split is held to 100 by a `propertyConstraints` rule, which
    /// the contract's document validation applies, so consensus checks it on every create
    /// and a client validating the document sees the same answer.
    #[test]
    fn should_hold_a_proposal_reward_split_to_one_hundred() {
        let contract = contract();
        let submitted_charter = document_type(&contract, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME);
        assert_eq!(
            submitted_charter
                .property_constraints()
                .keys()
                .collect::<Vec<_>>(),
            ["rewardSplitIsWhole"]
        );
        let judge = |leader: u8, equal: u8, actions: u8| {
            let mut proposal = proposal();
            proposal.reward_split = ModerationCharterRewardSplit {
                leader,
                equal,
                actions,
            };
            let document = document_with(
                &contract,
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                proposal.to_document_properties(),
            );
            schema_validation(&contract, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME, &document)
        };
        assert_eq!(judge(10, 40, 50), vec![]);
        assert_eq!(judge(100, 0, 0), vec![]);
        for (leader, equal, actions) in [(10, 40, 40), (40, 40, 40), (0, 0, 0)] {
            let errors = judge(leader, equal, actions);
            assert!(
                matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DocumentPropertyConstraintViolatedError(e)
                    )] if e.constraint() == "rewardSplitIsWhole"
                        && e.violation() == PropertyConstraintViolation::NotMet
                ),
                "{leader} + {equal} + {actions}: {errors:?}"
            );
        }
    }

    #[test]
    fn should_round_trip_an_elected_charter_through_the_system_contract() {
        let contract = contract();
        let charter = ElectedCharter {
            target_contract_id: Identifier::from([9u8; 32]),
            submitted_charter_id: Identifier::from([7u8; 32]),
            members: vec![Identifier::from([2u8; 32]), Identifier::from([5u8; 32])],
        };
        let document = document_with(
            &contract,
            ELECTED_CHARTER_DOCUMENT_TYPE_NAME,
            charter.to_document_properties(),
        );
        assert_eq!(
            schema_validation(&contract, ELECTED_CHARTER_DOCUMENT_TYPE_NAME, &document),
            vec![],
            "the encoded elected charter passes the schema"
        );
        let read = ElectedCharter::from_document_properties(document.properties())
            .into_data()
            .expect("the elected charter reads back");
        assert_eq!(read, charter);
    }

    #[test]
    fn should_refuse_through_the_schema_what_it_can_express() {
        let contract = contract();
        let too_many =
            |count: u8| Value::Array((0..count).map(|i| Value::Identifier([i; 32])).collect());
        for (type_name, property, value, expected_keyword) in [
            (
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                property_names::DESCRIPTION,
                Value::Text("a".repeat(4097)),
                "maxLength",
            ),
            (
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                property_names::DESCRIPTION,
                Value::Text(String::new()),
                "minLength",
            ),
            (
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                property_names::REASONS,
                too_many(65),
                "maxItems",
            ),
            (
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                property_names::REASONS,
                Value::Array(vec![Value::Identifier([3; 32]), Value::Identifier([3; 32])]),
                "uniqueItems",
            ),
            (
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                property_names::MODERATORS_SHARE,
                Value::U8(101),
                "maximum",
            ),
            (
                ELECTED_CHARTER_DOCUMENT_TYPE_NAME,
                property_names::MEMBERS,
                too_many(16),
                "maxItems",
            ),
        ] {
            let properties = if type_name == SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME {
                proposal().to_document_properties()
            } else {
                ElectedCharter {
                    target_contract_id: Identifier::from([9u8; 32]),
                    submitted_charter_id: Identifier::from([7u8; 32]),
                    members: vec![],
                }
                .to_document_properties()
            };
            let mut document = document_with(&contract, type_name, properties);
            document.set(property, value);
            let errors = schema_validation(&contract, type_name, &document);
            let message = format!("{errors:?}");
            assert!(
                !errors.is_empty() && message.contains(expected_keyword),
                "{type_name}.{property}: expected a {expected_keyword} error, got {message}"
            );
        }
        for property in [
            property_names::TARGET_CONTRACT_ID,
            property_names::DESCRIPTION,
            property_names::REASONS,
            property_names::REWARD_SPLIT,
        ] {
            let mut document = document_with(
                &contract,
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                proposal().to_document_properties(),
            );
            document.properties_mut().remove(property);
            assert!(
                !schema_validation(&contract, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME, &document)
                    .is_empty(),
                "{property} is required"
            );
        }
    }

    /// The description's cap is 4096 bytes, not just 4096 characters: the schema's `maxBytes`,
    /// which document validation checks after the JSON schema, so clients refuse an oversized
    /// description before they broadcast it.
    #[test]
    fn should_refuse_a_description_over_4096_bytes_within_4096_characters() {
        let contract = contract();
        assert_eq!(
            document_type(&contract, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME)
                .flattened_properties()
                .get(property_names::DESCRIPTION)
                .expect("the description")
                .property_type,
            DocumentPropertyType::String(StringPropertySizes {
                min_length: Some(1),
                max_length: Some(4096),
                max_bytes: Some(4096),
            })
        );
        let with_description = |description: String| {
            document_with(
                &contract,
                SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME,
                SubmittedCharter {
                    description,
                    ..proposal()
                }
                .to_document_properties(),
            )
        };

        // At the cap, in one-byte and in two-byte characters
        for description in ["a".repeat(4096), "é".repeat(2048)] {
            let document = with_description(description);
            assert_eq!(
                schema_validation(&contract, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME, &document),
                vec![]
            );
        }

        // 2049 characters are within maxLength, but their 4098 bytes are over maxBytes
        let document = with_description("é".repeat(2049));
        assert!(matches!(
            schema_validation(&contract, SUBMITTED_CHARTER_DOCUMENT_TYPE_NAME, &document)
                .as_slice(),
            [ConsensusError::BasicError(BasicError::DocumentPropertyMaxBytesExceededError(e))]
                if e.property() == property_names::DESCRIPTION
                    && e.byte_length() == 4098
                    && e.max_bytes() == 4096
        ));
    }

    /// After the election the leader adds members from the same join requests and removes
    /// elected members, and a member asks to leave: each change is written once per member,
    /// and only by the one entitled to it.
    #[test]
    fn should_let_only_the_leader_change_the_team_and_only_a_member_resign() {
        let contract = contract();
        let charter_agreement =
            |type_name| match reference(&contract, type_name, property_names::ELECTED_CHARTER_ID) {
                PropertyReference::Value(DocumentPropertyReferenceTarget::PermanentDocument {
                    document_type_name,
                    property_agreement,
                    ..
                }) => {
                    assert_eq!(document_type_name, ELECTED_CHARTER_DOCUMENT_TYPE_NAME);
                    property_agreement.clone()
                }
                other => panic!("{type_name}.electedCharterId: {other:?}"),
            };

        let added = charter_agreement(ADDED_MODERATOR_DOCUMENT_TYPE_NAME);
        assert_eq!(added.get("$ownerId").map(String::as_str), Some("$ownerId"));
        assert_eq!(
            added
                .get(property_names::SUBMITTED_CHARTER_ID)
                .map(String::as_str),
            Some(property_names::SUBMITTED_CHARTER_ID)
        );
        let removed = charter_agreement(REMOVED_MODERATOR_DOCUMENT_TYPE_NAME);
        assert_eq!(
            removed.get("$ownerId").map(String::as_str),
            Some("$ownerId")
        );
        let resignation = charter_agreement(RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME);
        assert_eq!(
            resignation.get("recipientId").map(String::as_str),
            Some("$ownerId"),
            "a resignation is addressed to the charter's leader"
        );

        match reference(
            &contract,
            ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
            property_names::MEMBER_ID,
        ) {
            PropertyReference::Value(
                DocumentPropertyReferenceTarget::PermanentDocumentLookup {
                    document_type_name,
                    lookup,
                    ..
                },
            ) => {
                assert_eq!(document_type_name, JOIN_REQUEST_DOCUMENT_TYPE_NAME);
                assert_eq!(
                    lookup.resolve_index(
                        document_type(&contract, JOIN_REQUEST_DOCUMENT_TYPE_NAME).as_ref()
                    ),
                    Ok("bySubmittedCharter".to_string())
                );
                assert_eq!(
                    lookup.keys.get("$ownerId"),
                    Some(&LookupKeySource::ReferenceValue)
                );
            }
            other => panic!("addedModerator.memberId: {other:?}"),
        }
        // Only an elected member can be removed; an added one is taken off by deleting the
        // addition
        match reference(
            &contract,
            REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
            property_names::MEMBER_ID,
        ) {
            PropertyReference::Value(DocumentPropertyReferenceTarget::ListElement(listed)) => {
                assert_eq!(
                    listed.document_type_name,
                    ELECTED_CHARTER_DOCUMENT_TYPE_NAME
                );
                assert_eq!(listed.in_list, property_names::MEMBERS);
                assert_eq!(
                    listed.document_id_property(),
                    Some(property_names::ELECTED_CHARTER_ID)
                );
            }
            other => panic!("removedModerator.memberId: {other:?}"),
        }
        for type_name in [
            ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
            REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
        ] {
            let member = document_type(&contract, type_name)
                .flattened_properties()
                .get(property_names::MEMBER_ID)
                .expect("memberId");
            assert_eq!(
                member.distinct_from,
                Some(DistinctFrom::OwnerId),
                "{type_name}: the leader is not a member"
            );
        }

        for (type_name, index_name, member_property) in [
            (
                ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
                "byElectedCharterMember",
                property_names::MEMBER_ID,
            ),
            (
                REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
                "byElectedCharterMember",
                property_names::MEMBER_ID,
            ),
            (
                RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME,
                "byElectedCharterOwner",
                "$ownerId",
            ),
        ] {
            let index = document_type(&contract, type_name)
                .indexes()
                .get(index_name)
                .unwrap_or_else(|| panic!("{type_name}.{index_name}"));
            assert!(index.unique, "{type_name}: once per member and charter");
            assert_eq!(
                index
                    .properties
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>(),
                vec![property_names::ELECTED_CHARTER_ID, member_property]
            );
        }
    }

    /// Only a member of the seated team may ask to leave: the writer is listed in the elected
    /// charter's `members`, or the leader added it after the election and has not deleted the
    /// addition. The request is
    /// deletable, which withdraws it, and carries a message only the leader can read.
    #[test]
    fn should_let_only_a_team_member_ask_to_leave() {
        let contract = contract();
        let resignation = document_type(&contract, RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME);
        assert!(resignation.documents_can_be_deleted());

        let Some(DocumentPropertyReferenceTarget::AnyOf(operands)) = resignation.owner_reference()
        else {
            panic!(
                "the writer must meet any of the membership targets: {:?}",
                resignation.owner_reference()
            );
        };
        match operands.operands() {
            [DocumentPropertyReferenceTarget::ListElement(listed), DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                document_type_name,
                lookup,
                ..
            }] => {
                assert_eq!(
                    listed.document_type_name,
                    ELECTED_CHARTER_DOCUMENT_TYPE_NAME
                );
                assert_eq!(listed.in_list, property_names::MEMBERS);
                assert_eq!(
                    listed.document_id_property(),
                    Some(property_names::ELECTED_CHARTER_ID)
                );
                assert_eq!(document_type_name, ADDED_MODERATOR_DOCUMENT_TYPE_NAME);
                assert_eq!(
                    lookup.resolve_index(
                        document_type(&contract, ADDED_MODERATOR_DOCUMENT_TYPE_NAME).as_ref()
                    ),
                    Ok("byElectedCharterMember".to_string())
                );
                assert_eq!(
                    lookup.keys.get(property_names::MEMBER_ID),
                    Some(&LookupKeySource::ReferenceValue)
                );
            }
            other => panic!("resignation membership operands: {other:?}"),
        }

        let encrypted_for = resignation
            .flattened_properties()
            .get("encryptedMessage")
            .and_then(|property| property.encrypted_for.clone())
            .expect("the message declares its envelope");
        assert_eq!(
            encrypted_for.recipient,
            EncryptedForRecipient::Property("recipientId".to_string())
        );
        match reference(
            &contract,
            RESIGNATION_REQUEST_DOCUMENT_TYPE_NAME,
            "senderKeyId",
        ) {
            PropertyReference::KeyId(key_reference) => {
                assert_eq!(
                    key_reference.key_requirements.bound_to.as_deref(),
                    Some(JOIN_REQUEST_DOCUMENT_TYPE_NAME),
                    "the member's encryption key is the one its join request used"
                );
            }
            other => panic!("senderKeyId: {other:?}"),
        }
    }
}

#[cfg(test)]
mod dpns_v3_tests {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::accessors::{
        DocumentTypeV0Getters, DocumentTypeV2Getters,
    };
    use crate::data_contract::document_type::property_constraints::{
        AggregateBinding, AggregateKind, AggregateRead, ConstraintComparison, ConstraintExpression,
        EqualityKind, PropertyConstraint,
    };
    use crate::data_contract::document_type::{
        ChooseFirstOrder, DocumentReferenceKind, DocumentTypeRef, HashFunction, LookupChooseFirst,
        LookupHashKey, LookupKeyParam, LookupKeySource,
    };
    use crate::util::hash::hash_double;
    use platform_value::{Identifier, Value};
    use std::collections::BTreeMap;

    /// DPNS v3, registered as the chain registers it, under full validation.
    fn dpns() -> DataContract {
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("DPNS v3 registers under full validation")
    }

    fn document_type<'a>(contract: &'a DataContract, name: &str) -> DocumentTypeRef<'a> {
        contract
            .document_type_for_name(name)
            .unwrap_or_else(|_| panic!("the {name} type"))
    }

    fn name_params() -> Vec<LookupKeyParam> {
        vec![
            LookupKeyParam::Property("normalizedLabel".to_string()),
            LookupKeyParam::Const(".".to_string()),
            LookupKeyParam::Property("normalizedParentDomainName".to_string()),
        ]
    }

    /// A domain finds its creator's own preorder by the creator's id and the hash of the
    /// normalized name, made in an earlier block, chosen first by creation height among the
    /// preorders of the name that hold the hash of their own owner's id and the name, and
    /// deletes it. The salt stays declared, unused, so domains written under v1 and v2 decode
    #[test]
    fn should_find_the_creators_own_preorder_chosen_first_among_those_of_the_name() {
        let contract = dpns();
        let domain = document_type(&contract, "domain");
        let declaration = domain
            .creator_reference()
            .and_then(|target| target.as_any_document_reference())
            .expect("the domain's creatorRefersTo is a document reference");
        assert_eq!(declaration.document_type_name, "preorder");
        assert_eq!(declaration.kind, DocumentReferenceKind::Deletable);
        let lookup = declaration.lookup.expect("found by findBy");
        assert_eq!(lookup.keys.get("$ownerId"), Some(&LookupKeySource::OwnerId));
        assert_eq!(
            lookup.keys.get("nameHash"),
            Some(&LookupKeySource::Hash(LookupHashKey {
                function: HashFunction::Sha256d,
                params: name_params(),
            }))
        );
        assert_eq!(lookup.minimum_age_blocks, Some(1));
        assert_eq!(
            lookup.choose_first,
            Some(LookupChooseFirst {
                among: "nameHash".to_string(),
                valid_when_property: "ownerNameHash".to_string(),
                valid_when: LookupHashKey {
                    function: HashFunction::Sha256d,
                    params: [vec![LookupKeyParam::Writer], name_params()].concat(),
                },
                by: vec![ChooseFirstOrder {
                    property: "$createdAtBlockHeight".to_string(),
                    ascending: true,
                }],
            })
        );
        assert!(lookup.consume);

        let salt = domain
            .flattened_properties()
            .get("preorderSalt")
            .expect("preorderSalt stays declared");
        assert!(salt.transient);
        assert!(salt.property_type.reference().is_none());
        assert!(salt.revealed_reference.is_none());
        assert!(!domain.required_fields().contains("preorderSalt"));
    }

    /// The preorder of `b0b.dash` by an identity holds the double SHA-256 of the normalized
    /// label, "." and the normalized parent, and, to count, the same with that identity's id
    /// first
    #[test]
    fn should_hash_the_normalized_name_and_the_creator_with_it() {
        let contract = dpns();
        let domain = document_type(&contract, "domain");
        let lookup = domain
            .creator_reference()
            .and_then(|target| target.as_any_document_reference())
            .and_then(|declaration| declaration.lookup)
            .expect("the creator reference is found by findBy");
        let name_key = domain
            .creator_reference()
            .and_then(|target| target.lookup_hash_key())
            .expect("the creator reference holds a findBy function");
        let owner_name_key = &lookup
            .choose_first
            .as_ref()
            .expect("the creator reference chooses the first preorder")
            .valid_when;
        let creator = Identifier::from([3; 32]);
        let data = BTreeMap::from([
            (
                "normalizedLabel".to_string(),
                Value::Text("b0b".to_string()),
            ),
            (
                "normalizedParentDomainName".to_string(),
                Value::Text("dash".to_string()),
            ),
        ]);

        let (name_hash, _) = name_key
            .key_value(domain, None, creator, &data)
            .expect("the name preimage assembles");
        let (owner_name_hash, _) = owner_name_key
            .key_value(domain, None, creator, &data)
            .expect("the owner and name preimage assembles");

        assert_eq!(name_hash, hash_double(b"b0b.dash"));
        let mut preimage = creator.to_buffer().to_vec();
        preimage.extend(b"b0b.dash");
        assert_eq!(owner_name_hash, hash_double(preimage));
    }

    /// A preorder lives an hour, is unique per owner and name hash, and is indexed by its
    /// name hash and creation height
    #[test]
    fn should_expire_preorders_after_an_hour_and_index_them_by_name_hash() {
        let contract = dpns();
        let preorder = document_type(&contract, "preorder");
        assert_eq!(preorder.documents_ttl_seconds(), Some(3600));

        let index_properties = |name: &str| {
            let index = preorder
                .indexes()
                .get(name)
                .unwrap_or_else(|| panic!("the {name} index"));
            (
                index
                    .properties
                    .iter()
                    .map(|property| property.name.clone())
                    .collect::<Vec<_>>(),
                index.unique,
            )
        };
        assert_eq!(
            index_properties("ownerAndNameHash"),
            (vec!["$ownerId".to_string(), "nameHash".to_string()], true)
        );
        assert_eq!(
            index_properties("nameHashAndHeight"),
            (
                vec!["nameHash".to_string(), "$createdAtBlockHeight".to_string()],
                false
            )
        );
    }

    /// A name holds at most `max_choose_first_candidates` preorders, counted by its name hash
    /// through the countable `nameHash` index: the competitors a reveal reads are then always
    /// all of those before the revealer's own, so none can be pushed past the read
    #[test]
    fn should_hold_a_name_to_the_preorders_a_reveal_reads() {
        let contract = dpns();
        let preorder = document_type(&contract, "preorder");
        let index = preorder
            .indexes()
            .get("nameHash")
            .expect("the nameHash index");
        assert!(index.countable.is_countable());
        assert!(!index.unique);

        let cap = preorder
            .property_constraints()
            .get("atMostAThousandPerName")
            .expect("the per-name preorder cap");
        let by_name_hash = AggregateRead {
            kind: AggregateKind::Count,
            document_type: "preorder".to_string(),
            filter: [(
                "nameHash".to_string(),
                AggregateBinding::Property {
                    path: "nameHash".to_string(),
                    kind: Some(EqualityKind::Bytes),
                },
            )]
            .into(),
            of_own_type: true,
        };
        assert_eq!(
            cap,
            &PropertyConstraint::Compare {
                comparison: ConstraintComparison::LessThanOrEqual,
                left: ConstraintExpression::Aggregate(by_name_hash.clone()),
                right: ConstraintExpression::Value(i128::from(
                    PlatformVersion::latest()
                        .system_limits
                        .max_choose_first_candidates
                )),
            }
        );
        assert_eq!(
            by_name_hash
                .answering_index(&preorder)
                .map(|index| index.name.as_str()),
            Some("nameHash")
        );
    }

    /// A name's owner may delete it, which frees the name, or tombstone it: a tombstone is
    /// created by the owner of the domain of that name, found through the domain's unique
    /// index, and the create deletes the domain. A tombstone itself never changes, moves or
    /// leaves, and says so, with what may one day undo it
    #[test]
    fn should_tombstone_a_name_by_consuming_its_owners_domain() {
        let contract = dpns();
        assert!(document_type(&contract, "domain").documents_can_be_deleted());

        let tombstone = document_type(&contract, "tombstone");
        assert!(!tombstone.documents_mutable());
        assert!(!tombstone.documents_can_be_deleted());
        assert!(!tombstone.documents_transferable().is_transferable());

        let target = tombstone
            .flattened_properties()
            .get("normalizedLabel")
            .and_then(|property| property.revealed_reference.as_ref())
            .expect("the tombstone's normalizedLabel carries a refersTo");
        let declaration = target
            .as_any_document_reference()
            .expect("the tombstone refers to a document");
        assert_eq!(declaration.document_type_name, "domain");
        assert_eq!(declaration.kind, DocumentReferenceKind::Deletable);
        assert_eq!(
            declaration.property_agreement.get("$ownerId"),
            Some(&"$ownerId".to_string()),
            "only the domain's owner tombstones it"
        );
        let lookup = declaration.lookup.expect("found by findBy");
        assert_eq!(
            lookup.keys,
            BTreeMap::from([
                (
                    "normalizedLabel".to_string(),
                    LookupKeySource::ReferenceValue
                ),
                (
                    "normalizedParentDomainName".to_string(),
                    LookupKeySource::Property("normalizedParentDomainName".to_string())
                ),
            ])
        );
        assert!(lookup.consume);

        let description = tombstone
            .schema()
            .get_str("description")
            .expect("the tombstone type describes itself");
        assert!(
            description.contains(
                "may later be brought back and redistributed through a direct or indirect \
                 will of the DAO"
            ),
            "{description}"
        );
    }

    /// A name is refused while a tombstone of it exists, counted by the name through the
    /// tombstone's countable index
    #[test]
    fn should_refuse_a_name_while_its_tombstone_exists() {
        let contract = dpns();
        let domain = document_type(&contract, "domain");
        let tombstone = document_type(&contract, "tombstone");

        let rule = domain
            .property_constraints()
            .get("nameIsNotTombstoned")
            .expect("the tombstone rule");
        let text = |path: &str| AggregateBinding::Property {
            path: path.to_string(),
            kind: Some(EqualityKind::Text),
        };
        let tombstones_of_the_name = AggregateRead {
            kind: AggregateKind::Count,
            document_type: "tombstone".to_string(),
            filter: [
                ("normalizedLabel".to_string(), text("normalizedLabel")),
                (
                    "normalizedParentDomainName".to_string(),
                    text("normalizedParentDomainName"),
                ),
            ]
            .into(),
            of_own_type: false,
        };
        assert_eq!(
            rule,
            &PropertyConstraint::Compare {
                comparison: ConstraintComparison::Equal,
                left: ConstraintExpression::Aggregate(tombstones_of_the_name.clone()),
                right: ConstraintExpression::Value(0),
            }
        );
        assert_eq!(
            tombstones_of_the_name
                .answering_index(&tombstone)
                .map(|index| index.name.as_str()),
            Some("parentNameAndLabel")
        );
    }
}

#[cfg(test)]
mod dashpay_tests {
    use super::*;
    use crate::address_funds::PlatformAddress;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::accessors::{
        DocumentTypeV0Getters, DocumentTypeV2Getters,
    };
    use crate::data_contract::document_type::property_constraints::{
        AffixPosition, BytesOperand, ConstraintExpression, PropertyConstraint,
    };
    use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
    use crate::data_contract::document_type::PropertyReference;
    use crate::data_contract::document_type::{
        ByteArrayPropertySizes, DistinctFrom, DocumentPropertyReferenceTarget,
        DocumentPropertyType, DocumentTypeRef, EncryptedFor, EncryptedForRecipient,
        EncryptionScheme,
    };
    use crate::document::serialization_traits::DocumentPlatformConversionMethodsV0;
    use crate::document::{Document, DocumentV0, DocumentV0Getters};
    use platform_value::{Identifier, Value};
    use std::collections::BTreeMap;

    /// The latest DashPay, v4, registered as the chain registers it, under full validation.
    fn dashpay() -> DataContract {
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
            .expect("DashPay v4 registers under full validation")
    }

    fn document_type<'a>(contract: &'a DataContract, name: &str) -> DocumentTypeRef<'a> {
        contract
            .document_type_for_name(name)
            .unwrap_or_else(|_| panic!("the {name} type"))
    }

    /// The upgrade to protocol version 15 replaces DashPay v2 with v3 through
    /// `apply_contract`, which runs no contract update checks, as the upgrade to 14
    /// replaced v1 with v2. Documents written under either are read with v3's types
    /// from then on, so every property v1 or v2 declares must be stored exactly as
    /// it was. DashPay keeps sized integer types off: an integer is an i64 whatever
    /// its bounds, so the key indexes' new `maximum` changes nothing stored.
    /// The bytes of an envelope around a private entry's payload, fixed by the private document
    /// envelope (version 1): the commitment (32), the ephemeral key (33), the body's tag (16) and
    /// the sender-recovery ciphertext (81) around the body, and the body's own header before the
    /// payload (version, auth mode, sender id, sender key id, auth, recipient id, payload length:
    /// 1 + 1 + 32 + 4 + 65 + 32 + 2).
    const PRIVATE_ENTRY_WRAPPER_BYTES: usize = 162;
    const PRIVATE_ENTRY_BODY_HEADER_BYTES: usize = 137;

    /// The type's properties in the document property encoding, as a private entry's payload
    /// carries them: each in position order, an optional one led by a presence byte.
    fn payload(document_type: DocumentTypeRef, properties: &BTreeMap<String, Value>) -> Vec<u8> {
        let mut bytes = vec![];
        for (name, property) in document_type.properties() {
            match properties.get(name) {
                Some(value) => {
                    if !property.required {
                        bytes.push(1);
                    }
                    bytes.extend(
                        property
                            .property_type
                            .encode_value_ref_with_size(value, property.required)
                            .expect("the value encodes"),
                    );
                }
                None => bytes.push(0),
            }
        }
        bytes
    }

    /// `privateContactRequest` is private, and its entries take the smallest size that holds its
    /// largest payload in the envelope: every property at its largest, `accountReference` an
    /// 8-byte integer as DashPay stores every integer, is 290 bytes, so 137 + 290 + 162 = 589.
    /// The entry size is frozen with the contract, so this pins it to the properties.
    #[test]
    fn should_size_private_contact_requests_to_hold_their_largest_payload() {
        let contract = dashpay();
        let private_contact_request = document_type(&contract, "privateContactRequest");
        let entry_size = private_contact_request
            .private_document()
            .expect("privateContactRequest is private")
            .entry_size() as usize;
        assert!(!private_contact_request.documents_mutable());
        assert!(!private_contact_request.documents_can_be_deleted());

        let largest = BTreeMap::from([
            ("accountReference".to_string(), Value::U32(u32::MAX)),
            ("extendedPublicKey".to_string(), Value::Bytes(vec![1; 69])),
            ("accountLabel".to_string(), Value::Text("a".repeat(63))),
            ("autoAcceptProof".to_string(), Value::Bytes(vec![2; 102])),
            ("shieldedAddress".to_string(), Value::Bytes(vec![3; 43])),
        ]);
        let largest_payload = payload(private_contact_request, &largest);
        assert_eq!(largest_payload.len(), 290);
        assert_eq!(
            PRIVATE_ENTRY_BODY_HEADER_BYTES + largest_payload.len() + PRIVATE_ENTRY_WRAPPER_BYTES,
            entry_size
        );

        // The payload is the document's own property encoding: a document of the type
        // serializes to its system fields followed by exactly these bytes.
        let document = DocumentV0 {
            id: Identifier::from([4; 32]),
            owner_id: Identifier::from([5; 32]),
            properties: largest,
            ..Default::default()
        };
        let serialized = document
            .serialize(
                private_contact_request,
                &contract,
                PlatformVersion::latest(),
            )
            .expect("the document serializes");
        assert!(serialized.ends_with(&largest_payload));

        // The smallest payload: the two required properties and three absent ones.
        let smallest = BTreeMap::from([
            ("accountReference".to_string(), Value::U32(0)),
            ("extendedPublicKey".to_string(), Value::Bytes(vec![1; 69])),
        ]);
        assert_eq!(
            payload(private_contact_request, &smallest).len(),
            8 + 69 + 3
        );
    }

    /// A stored document holds its properties in the order of their positions, without their
    /// names, an optional one led by a presence byte. So what an older DashPay stored reads
    /// back under the latest when every property of the older, in that order, is stored the
    /// same way by the property the latest has at its place, and the latest only adds optional
    /// properties after them.
    ///
    /// The property keeps its name too. A client reads and writes a document by the names of
    /// the contract it was built with, which may be a later DashPay than the one of the
    /// network it talks to: a property renamed in place would have such a client read a value
    /// the older network still takes under a name that network does not have.
    #[test]
    fn should_store_every_older_dashpay_property_as_it_was_stored_under_its_name() {
        let latest = dashpay();
        for protocol_version in [13, 14, 15] {
            let older = load_system_data_contract(
                SystemDataContract::Dashpay,
                PlatformVersion::get(protocol_version).expect("a known protocol version"),
            )
            .expect("an older DashPay");
            for (type_name, older_type) in older.document_types() {
                let latest_type = latest
                    .document_type_for_name(type_name)
                    .unwrap_or_else(|_| panic!("the latest DashPay keeps the {type_name} type"));
                let mut latest_properties = latest_type.properties().iter();
                for (name, older_property) in older_type.properties() {
                    let (latest_name, latest_property) = latest_properties
                        .next()
                        .unwrap_or_else(|| panic!("the latest DashPay keeps {type_name}.{name}"));
                    assert_eq!(
                        latest_name, name,
                        "{type_name}.{name} of protocol version {protocol_version} must keep \
                         its name and its place"
                    );
                    assert_eq!(
                        (
                            older_property.property_type.stored_encoding(),
                            older_property.required,
                            older_property.transient,
                        ),
                        (
                            latest_property.property_type.stored_encoding(),
                            latest_property.required,
                            latest_property.transient,
                        ),
                        "{type_name}.{name} must be stored as DashPay at protocol version \
                         {protocol_version} stored it"
                    );
                }
                for (latest_name, latest_property) in latest_properties {
                    assert!(
                        !latest_property.required,
                        "{type_name}.{latest_name}, which DashPay at protocol version \
                         {protocol_version} does not have, must be optional"
                    );
                }
            }
        }
    }

    /// The two checks of the contact request data trigger, as declarations: the
    /// recipient is an identity, and not the writer. The three ECDH fields name their
    /// encryption, so their lengths must be an IV plus whole AES blocks.
    #[test]
    fn should_declare_the_contact_request_checks_and_encryption() {
        let contract = dashpay();
        let contact_request = document_type(&contract, "contactRequest");
        let to_user_id = contact_request
            .flattened_properties()
            .get("toUserId")
            .expect("toUserId");

        assert_eq!(
            to_user_id.property_type,
            DocumentPropertyType::IdentifierWithReference(
                DocumentPropertyReferenceTarget::Identity
            )
        );
        assert_eq!(to_user_id.distinct_from, Some(DistinctFrom::OwnerId));

        let recipe = EncryptedFor {
            recipient: EncryptedForRecipient::Property("toUserId".to_string()),
            recipient_key: "recipientKeyIndex".to_string(),
            sender_key: "senderKeyIndex".to_string(),
            scheme: EncryptionScheme::EcdhSecp256k1Aes256Cbc,
        };
        let mut encrypted = contact_request
            .encrypted_properties()
            .into_iter()
            .map(|(path, encrypted_for)| (path.as_str(), encrypted_for.clone()))
            .collect::<Vec<_>>();
        encrypted.sort_by_key(|(path, _)| *path);
        assert_eq!(
            encrypted,
            vec![
                ("encryptedAccountLabel", recipe.clone()),
                ("encryptedPublicKey", recipe.clone()),
                ("encryptedShieldedAddress", recipe),
            ]
        );
    }

    /// A contact request may carry the sender's shielded payment address for this
    /// contact: 43 bytes encrypted as `encryptedPublicKey` is, so an IV and three AES
    /// blocks (64 bytes), with the 80-byte length kept for a later encoding. The
    /// property is optional and the last in position.
    #[test]
    fn should_let_a_contact_request_carry_an_encrypted_shielded_address() {
        let contract = dashpay();
        let contact_request = document_type(&contract, "contactRequest");

        let (last_name, last_property) = contact_request
            .properties()
            .last()
            .expect("contactRequest has properties");
        assert_eq!(last_name, "encryptedShieldedAddress");
        assert!(!last_property.required);
        assert_eq!(
            last_property.property_type,
            DocumentPropertyType::ByteArray(ByteArrayPropertySizes {
                min_size: Some(64),
                max_size: Some(80),
            })
        );

        // The private request carries the same address in the clear, inside its
        // encrypted entry, so it has no encrypted form of it.
        assert!(document_type(&contract, "privateContactRequest")
            .flattened_properties()
            .get("encryptedShieldedAddress")
            .is_none());
    }

    /// A contact request stored under DashPay v2 ends before the property v3 adds.
    /// Read under v3 it is the same document, without a shielded address.
    #[test]
    fn should_read_a_contact_request_stored_before_the_shielded_address_existed() {
        let v3 = dashpay();
        let protocol_version_14 = PlatformVersion::get(14).expect("protocol version 14");
        let v2 = load_system_data_contract(SystemDataContract::Dashpay, protocol_version_14)
            .expect("DashPay v2");
        assert!(document_type(&v2, "contactRequest")
            .flattened_properties()
            .get("encryptedShieldedAddress")
            .is_none());

        let stored_under_v2 = DocumentV0 {
            id: Identifier::from([4; 32]),
            owner_id: Identifier::from([5; 32]),
            properties: BTreeMap::from([
                ("toUserId".to_string(), Value::Identifier([6; 32])),
                ("encryptedPublicKey".to_string(), Value::Bytes(vec![7; 96])),
                ("senderKeyIndex".to_string(), Value::I64(2)),
                ("recipientKeyIndex".to_string(), Value::I64(3)),
                ("accountReference".to_string(), Value::I64(0x0123_4567)),
                (
                    "encryptedAccountLabel".to_string(),
                    Value::Bytes(vec![8; 48]),
                ),
                ("autoAcceptProof".to_string(), Value::Bytes(vec![9; 38])),
            ]),
            created_at: Some(1_700_000_000_000),
            created_at_core_block_height: Some(2_000_000),
            ..Default::default()
        };
        let bytes = stored_under_v2
            .serialize(
                document_type(&v2, "contactRequest"),
                &v2,
                protocol_version_14,
            )
            .expect("the contact request serializes under v2");

        let read = Document::from_bytes(
            &bytes,
            document_type(&v3, "contactRequest"),
            PlatformVersion::latest(),
        )
        .expect("a v2 contact request reads under v3");
        assert_eq!(read.properties(), &stored_under_v2.properties);
        assert_eq!(read.id(), stored_under_v2.id);
        assert_eq!(read.owner_id(), stored_under_v2.owner_id);
        assert_eq!(read.created_at(), stored_under_v2.created_at);
        assert_eq!(
            read.created_at_core_block_height(),
            stored_under_v2.created_at_core_block_height
        );

        // With the address, the stored form grows by the property and nothing else moves.
        let mut with_address = stored_under_v2.clone();
        with_address.properties.insert(
            "encryptedShieldedAddress".to_string(),
            Value::Bytes(vec![10; 64]),
        );
        let bytes = with_address
            .serialize(
                document_type(&v3, "contactRequest"),
                &v3,
                PlatformVersion::latest(),
            )
            .expect("the contact request serializes under v3");
        let read = Document::from_bytes(
            &bytes,
            document_type(&v3, "contactRequest"),
            PlatformVersion::latest(),
        )
        .expect("a v3 contact request reads back");
        assert_eq!(read.properties(), &with_address.properties);
    }

    /// From protocol version 16 a contact request is a document of its own type,
    /// `contactRequestV2`, whose key comes from a key exchange between the two identities
    /// (the `keyExchange` type of the key exchange system contract). It has the properties of
    /// `contactRequest` but the two key indexes, which the exchange names, and one more
    /// required property, `keyExchangeId`: the exchange, which must be between the request's
    /// writer and its recipient, written by either. No property of the type declares
    /// `encryptedFor`, whose one scheme is the secp256k1 key exchange, and the type requires no
    /// bounded key: the key is bound to the exchange's document type.
    #[test]
    fn should_define_contact_request_v2_as_a_contact_request_that_names_a_key_exchange() {
        let contract = dashpay();
        let classical = document_type(&contract, "contactRequest");
        let v2 = document_type(&contract, "contactRequestV2");

        let shared = [
            "toUserId",
            "encryptedPublicKey",
            "accountReference",
            "encryptedAccountLabel",
            "autoAcceptProof",
            "encryptedShieldedAddress",
        ];
        let names = v2
            .properties()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(names[..6], shared, "in position order");
        assert_eq!(names[6..], ["keyExchangeId"]);
        for name in shared {
            let in_classical = &classical.properties()[name];
            let in_v2 = &v2.properties()[name];
            assert_eq!(in_v2.property_type, in_classical.property_type, "{name}");
            assert_eq!(in_v2.required, in_classical.required, "{name}");
            assert_eq!(in_v2.transient, in_classical.transient, "{name}");
            assert_eq!(in_v2.encrypted_for, None, "{name}");
        }
        assert_eq!(
            v2.properties()["toUserId"].distinct_from,
            classical.properties()["toUserId"].distinct_from
        );
        for key_index in ["senderKeyIndex", "recipientKeyIndex"] {
            assert!(classical.properties().contains_key(key_index));
            assert!(!v2.properties().contains_key(key_index), "{key_index}");
        }

        // The exchange: a document of the key exchange contract's one type, whose writer and
        // recipient are this request's writer and recipient, or the reverse.
        let key_exchange_id = &v2.properties()["keyExchangeId"];
        assert!(key_exchange_id.required);
        assert_eq!(key_exchange_id.encrypted_for, None);
        let Some(PropertyReference::Value(DocumentPropertyReferenceTarget::AnyOf(operands))) =
            key_exchange_id.property_type.reference()
        else {
            panic!(
                "keyExchangeId refers to any of two exchanges: {:?}",
                key_exchange_id.property_type
            );
        };
        let directions = operands
            .operands()
            .iter()
            .map(|operand| match operand {
                DocumentPropertyReferenceTarget::PermanentDocument {
                    contract_id,
                    document_type_name,
                    property_agreement,
                    ..
                } => {
                    assert_eq!(*contract_id, Some(SystemDataContract::KeyExchange.id()));
                    assert_eq!(
                        document_type_name,
                        key_exchange_contract::v1::document_types::key_exchange::NAME
                    );
                    // The referring property, then the exchange's property it must equal.
                    property_agreement
                        .iter()
                        .map(|(referring, referenced)| (referring.as_str(), referenced.as_str()))
                        .collect::<Vec<_>>()
                }
                other => panic!("an exchange document: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            directions,
            [
                // Written by the request's writer to its recipient.
                vec![("$ownerId", "$ownerId"), ("toUserId", "toUserId")],
                // Written by the request's recipient to its writer.
                vec![("$ownerId", "toUserId"), ("toUserId", "$ownerId")],
            ]
        );

        // What the classical type requires but the two key indexes, and the exchange.
        let mut required = v2
            .required_fields()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        required.sort_unstable();
        assert_eq!(
            required,
            [
                "$createdAt",
                "$createdAtCoreBlockHeight",
                "accountReference",
                "encryptedPublicKey",
                "keyExchangeId",
                "toUserId",
            ]
        );

        // The same indices and the same rules for a stored request. No bounded key: the key
        // a request is encapsulated to is bound to the exchange's document type.
        assert_eq!(v2.indexes(), classical.indexes());
        assert_eq!(v2.indexes().len(), 4);
        assert!(!v2.documents_mutable());
        assert!(!v2.documents_can_be_deleted());
        assert_eq!(
            v2.creation_restriction_mode(),
            CreationRestrictionMode::NoRestrictions
        );
        assert!(classical
            .requires_identity_encryption_bounded_key()
            .is_some());
        assert!(v2.requires_identity_encryption_bounded_key().is_none());
        assert!(v2.requires_identity_decryption_bounded_key().is_none());

        // No DashPay type carries the exchange's own properties.
        for name in ["kemCiphertext", "senderRecovery"] {
            for document_type_name in [
                "contactRequest",
                "contactRequestV2",
                "privateContactRequest",
            ] {
                assert!(document_type(&contract, document_type_name)
                    .flattened_properties()
                    .get(name)
                    .is_none());
            }
        }
    }

    /// DashPay v4 keeps the `contactRequest` type with everything v3 gives it, so that stored
    /// requests stay readable and queryable, and closes it to new documents: from protocol
    /// version 16 a contact request is a `contactRequestV2`.
    #[test]
    fn should_close_the_contact_request_type_to_new_documents_and_change_nothing_else_of_it() {
        let v4 = dashpay();
        let protocol_version_15 = PlatformVersion::get(15).expect("protocol version 15");
        let v3 = load_system_data_contract(SystemDataContract::Dashpay, protocol_version_15)
            .expect("DashPay v3");
        let before = document_type(&v3, "contactRequest");
        let after = document_type(&v4, "contactRequest");

        assert_eq!(
            before.creation_restriction_mode(),
            CreationRestrictionMode::NoRestrictions
        );
        assert_eq!(
            after.creation_restriction_mode(),
            CreationRestrictionMode::NoCreationAllowed
        );

        assert_eq!(after.properties(), before.properties());
        assert_eq!(after.required_fields(), before.required_fields());
        assert_eq!(after.indexes(), before.indexes());
        assert_eq!(after.documents_mutable(), before.documents_mutable());
        assert_eq!(
            after.documents_can_be_deleted(),
            before.documents_can_be_deleted()
        );
        assert_eq!(
            after.documents_keep_history(),
            before.documents_keep_history()
        );
        assert_eq!(
            after.documents_transferable(),
            before.documents_transferable()
        );
        assert_eq!(after.trade_mode(), before.trade_mode());
        assert_eq!(
            after.requires_identity_encryption_bounded_key(),
            before.requires_identity_encryption_bounded_key()
        );
        assert_eq!(
            after.requires_identity_decryption_bounded_key(),
            before.requires_identity_decryption_bounded_key()
        );

        // Of the three request types, only the classical one is closed.
        for open in ["contactRequestV2", "privateContactRequest"] {
            assert_eq!(
                document_type(&v4, open).creation_restriction_mode(),
                CreationRestrictionMode::NoRestrictions,
                "{open}"
            );
        }
    }

    /// Closing `contactRequest` to new documents leaves its stored form alone: a request stored
    /// under DashPay v3 is read under v4 as the same document, and v4 writes it as the same
    /// bytes. A `contactRequestV2` with the same values, the exchange it names in place of the
    /// two key indexes, reads back as it was written.
    #[test]
    fn should_store_a_contact_request_as_before_and_read_a_contact_request_v2_back() {
        let v4 = dashpay();
        let protocol_version_15 = PlatformVersion::get(15).expect("protocol version 15");
        let v3 = load_system_data_contract(SystemDataContract::Dashpay, protocol_version_15)
            .expect("DashPay v3");
        assert!(v3.document_type_for_name("contactRequestV2").is_err());

        let classical = DocumentV0 {
            id: Identifier::from([4; 32]),
            owner_id: Identifier::from([5; 32]),
            properties: BTreeMap::from([
                ("toUserId".to_string(), Value::Identifier([6; 32])),
                ("encryptedPublicKey".to_string(), Value::Bytes(vec![7; 96])),
                ("senderKeyIndex".to_string(), Value::I64(2)),
                ("recipientKeyIndex".to_string(), Value::I64(3)),
                ("accountReference".to_string(), Value::I64(0x0123_4567)),
                (
                    "encryptedAccountLabel".to_string(),
                    Value::Bytes(vec![8; 48]),
                ),
                ("autoAcceptProof".to_string(), Value::Bytes(vec![9; 38])),
                (
                    "encryptedShieldedAddress".to_string(),
                    Value::Bytes(vec![10; 64]),
                ),
            ]),
            created_at: Some(1_700_000_000_000),
            created_at_core_block_height: Some(2_000_000),
            ..Default::default()
        };
        let under_v3 = classical
            .serialize(
                document_type(&v3, "contactRequest"),
                &v3,
                protocol_version_15,
            )
            .expect("the contact request serializes under v3");

        let read = Document::from_bytes(
            &under_v3,
            document_type(&v4, "contactRequest"),
            PlatformVersion::latest(),
        )
        .expect("a v3 contact request reads under v4");
        assert_eq!(read.properties(), &classical.properties);
        assert_eq!(read.id(), classical.id);
        assert_eq!(read.owner_id(), classical.owner_id);
        assert_eq!(read.created_at(), classical.created_at);
        assert_eq!(
            read.created_at_core_block_height(),
            classical.created_at_core_block_height
        );
        let under_v4 = classical
            .serialize(
                document_type(&v4, "contactRequest"),
                &v4,
                PlatformVersion::latest(),
            )
            .expect("the contact request serializes under v4");
        assert_eq!(under_v4, under_v3);

        // The same request as a `contactRequestV2`: without the two key indexes, with the
        // exchange it names. It reads back as it was written.
        let mut v2 = classical.clone();
        v2.properties.remove("senderKeyIndex");
        v2.properties.remove("recipientKeyIndex");
        v2.properties
            .insert("keyExchangeId".to_string(), Value::Identifier([11; 32]));
        let v2_bytes = v2
            .serialize(
                document_type(&v4, "contactRequestV2"),
                &v4,
                PlatformVersion::latest(),
            )
            .expect("the contact request serializes as a contactRequestV2");
        let read = Document::from_bytes(
            &v2_bytes,
            document_type(&v4, "contactRequestV2"),
            PlatformVersion::latest(),
        )
        .expect("a contactRequestV2 reads back");
        assert_eq!(read.properties(), &v2.properties);

        // Without the exchange it does not serialize: a required property is stored without
        // a byte saying whether it is there.
        let mut without_exchange = v2.clone();
        without_exchange.properties.remove("keyExchangeId");
        assert!(without_exchange
            .serialize(
                document_type(&v4, "contactRequestV2"),
                &v4,
                PlatformVersion::latest(),
            )
            .is_err());
    }

    /// The profile's three rules. The Core address starts with its DIP-33 type byte, 0x00
    /// (P2PKH) or 0x01 (P2SH); a profile without it reads its first byte as 0, so the rule
    /// holds. The post-quantum Platform address starts with 0x02 (P2PQKH) or 0x03 (P2PQSH),
    /// the two types a state transition credits from protocol version 16; a byte left out
    /// reads as 0, which is neither, so the rule tests for the property first. And the
    /// Platform address of the two earlier types is left out or is the 21 bytes the stored
    /// profile holds: of two arrays of one fixed size, one starts with the other when they are
    /// the same bytes, and a create has no stored profile to start with.
    #[test]
    fn should_hold_each_profile_payment_address_to_its_rule() {
        let contract = dashpay();
        let profile = document_type(&contract, "profile");
        let rules = profile.property_constraints();
        let type_byte_in = |address: &str, values: [i128; 2]| PropertyConstraint::In {
            operand: ConstraintExpression::ByteAt {
                path: address.to_string(),
                index: 0,
            },
            values: values.into(),
        };

        assert_eq!(rules.len(), 3);
        assert_eq!(
            rules.get("corePaymentAddressType"),
            Some(&type_byte_in("corePaymentAddress", [0, 1]))
        );
        assert_eq!(
            rules.get("postQuantumPlatformPaymentAddressType"),
            Some(&PropertyConstraint::IfThen {
                condition: Box::new(PropertyConstraint::Present(
                    "postQuantumPlatformPaymentAddress".to_string()
                )),
                then: Box::new(type_byte_in("postQuantumPlatformPaymentAddress", [2, 3])),
                otherwise: None,
            })
        );
        assert_eq!(
            rules.get("platformPaymentAddressKept"),
            Some(&PropertyConstraint::AnyOf(vec![
                PropertyConstraint::Absent("platformPaymentAddress".to_string()),
                PropertyConstraint::BytesAffix {
                    position: AffixPosition::Start,
                    bytes: BytesOperand::Property("platformPaymentAddress".to_string()),
                    affix: BytesOperand::Property("$old.platformPaymentAddress".to_string()),
                },
            ]))
        );
    }

    /// The post-quantum Platform address of a profile is the storage form of one: 33 bytes,
    /// in a property of its own after every property DashPay v3 has. The address of the two
    /// earlier types keeps its name, its place and its 21 bytes.
    #[test]
    fn should_size_the_post_quantum_platform_address_of_a_profile() {
        let contract = dashpay();
        let profile = document_type(&contract, "profile");
        let fixed = |size| {
            DocumentPropertyType::ByteArray(ByteArrayPropertySizes {
                min_size: Some(size),
                max_size: Some(size),
            })
        };
        let names = profile.properties().keys().collect::<Vec<_>>();
        assert_eq!(names[6], "platformPaymentAddress");
        assert_eq!(
            names.last().copied(),
            Some(&"postQuantumPlatformPaymentAddress".to_string())
        );
        assert_eq!(
            profile.properties()["platformPaymentAddress"].property_type,
            fixed(21)
        );
        assert_eq!(
            profile.properties()["postQuantumPlatformPaymentAddress"].property_type,
            fixed(33)
        );
        for address in [
            PlatformAddress::P2pqkh([7; 32]),
            PlatformAddress::P2pqsh([7; 32]),
        ] {
            assert_eq!(address.to_bytes().len(), 33);
        }
    }

    /// A profile stored under DashPay v3 with every payment address reads back under v4 as
    /// it was written, name for name: a client built with v4 reads the profiles of a network
    /// that is still at v3, its Platform address included. A v4 profile with the post-quantum
    /// address reads back under v4 as written.
    #[test]
    fn should_read_a_profile_stored_before_the_post_quantum_address_existed() {
        let protocol_version_15 = PlatformVersion::get(15).expect("protocol version 15");
        let v3 = load_system_data_contract(SystemDataContract::Dashpay, protocol_version_15)
            .expect("DashPay v3");
        let v4 = dashpay();

        let mut earlier_address = vec![1u8];
        earlier_address.extend([9u8; 20]);
        let properties = BTreeMap::from([
            ("displayName".to_string(), Value::Text("Bob".to_string())),
            ("corePaymentAddress".to_string(), Value::Bytes(vec![0; 21])),
            (
                "platformPaymentAddress".to_string(),
                Value::Bytes(earlier_address),
            ),
            ("shieldedAddress".to_string(), Value::Bytes(vec![5; 43])),
        ]);
        let stored = DocumentV0 {
            id: Identifier::from([4; 32]),
            owner_id: Identifier::from([5; 32]),
            properties,
            revision: Some(1),
            created_at: Some(1_000),
            updated_at: Some(2_000),
            ..Default::default()
        };
        let under_v3 = stored
            .serialize(document_type(&v3, "profile"), &v3, protocol_version_15)
            .expect("the profile serializes under v3");

        let read = Document::from_bytes(
            &under_v3,
            document_type(&v4, "profile"),
            PlatformVersion::latest(),
        )
        .expect("a v3 profile reads under v4");
        assert_eq!(read.properties(), &stored.properties);
        assert_eq!(read.id(), stored.id);
        assert_eq!(read.owner_id(), stored.owner_id);
        assert_eq!(read.revision(), stored.revision);
        assert_eq!(read.created_at(), stored.created_at);
        assert_eq!(read.updated_at(), stored.updated_at);

        let mut with_post_quantum_address = stored.clone();
        with_post_quantum_address.properties.insert(
            "postQuantumPlatformPaymentAddress".to_string(),
            Value::Bytes(PlatformAddress::P2pqkh([7; 32]).to_bytes()),
        );
        let bytes = with_post_quantum_address
            .serialize(
                document_type(&v4, "profile"),
                &v4,
                PlatformVersion::latest(),
            )
            .expect("the profile serializes under v4");
        let read = Document::from_bytes(
            &bytes,
            document_type(&v4, "profile"),
            PlatformVersion::latest(),
        )
        .expect("a v4 profile reads back");
        assert_eq!(read.properties(), &with_post_quantum_address.properties);
    }
}

#[cfg(all(test, feature = "token-market-contract", feature = "validation"))]
mod token_market_tests {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::accessors::{
        DocumentTypeV0Getters, DocumentTypeV2Getters,
    };
    use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
    use crate::data_contract::document_type::DocumentPropertyType;
    use crate::document::transfer::Transferable;
    use crate::nft::TradeMode;
    use crate::system_data_contracts::token_market_contract::v1::document_types::{ask, bid};
    use platform_version::version::mocks::v6_test::TEST_PLATFORM_V6;

    /// The order types are what the marketplace transitions rely on: only they create orders,
    /// orders stay mutable and deletable so a partial fill can rewrite them and a close can
    /// delete them with their storage flags, every integer is a signed 8-byte value, and the
    /// `depth` index sums what the order holds in escrow.
    #[test]
    fn should_load_the_order_types_the_marketplace_writes() {
        // No protocol version of this release starts the token marketplace: the mock version
        // with it does.
        let contract =
            load_system_data_contract(SystemDataContract::TokenMarket, &TEST_PLATFORM_V6)
                .expect("the token market contract loads with full validation");
        assert_eq!(contract.id(), token_market_contract::ID);
        assert_eq!(contract.owner_id(), token_market_contract::OWNER_ID);
        assert_eq!(contract.document_types().len(), 2);

        for (name, summed) in [
            (ask::NAME, ask::properties::REMAINING),
            (bid::NAME, bid::properties::ESCROW),
        ] {
            let document_type = contract
                .document_type_for_name(name)
                .unwrap_or_else(|_| panic!("the {name} type"));
            assert!(document_type.documents_mutable(), "{name} is mutable");
            assert!(
                document_type.documents_can_be_deleted(),
                "{name} is deletable"
            );
            assert_eq!(
                document_type.creation_restriction_mode(),
                CreationRestrictionMode::NoCreationAllowed,
                "only the marketplace transitions create {name} orders"
            );
            // The data trigger bindings refuse a user's replace and delete; these defaults
            // refuse the remaining document transitions (transfer, purchase, price update and
            // index-only delete), so a schema edit that enables one fails here.
            assert_eq!(
                document_type.documents_transferable(),
                Transferable::Never,
                "{name} orders cannot be transferred"
            );
            assert_eq!(
                document_type.trade_mode(),
                TradeMode::None,
                "{name} orders cannot be priced or purchased as documents"
            );
            assert!(
                !document_type.index_only(),
                "{name} orders are not index-only"
            );
            for property in document_type.properties().values() {
                if matches!(
                    property.property_type,
                    DocumentPropertyType::U8
                        | DocumentPropertyType::U16
                        | DocumentPropertyType::U32
                        | DocumentPropertyType::U64
                        | DocumentPropertyType::I8
                        | DocumentPropertyType::I16
                        | DocumentPropertyType::I32
                ) {
                    panic!("{name} stores an integer narrower than i64 or unsigned");
                }
            }
            let depth = document_type
                .indexes()
                .get(ask::indexes::DEPTH)
                .unwrap_or_else(|| panic!("{name} has a depth index"));
            assert_eq!(depth.summable.as_deref(), Some(summed));
            // Prices are per whole token at each order's decimals, so the book and the depth
            // sums are kept apart per scale: a query names the token and the decimals.
            let index_properties = |index_name: &str| -> Vec<String> {
                document_type
                    .indexes()
                    .get(index_name)
                    .unwrap_or_else(|| panic!("{name} has a {index_name} index"))
                    .properties
                    .iter()
                    .map(|property| property.name.clone())
                    .collect()
            };
            assert_eq!(
                index_properties(ask::indexes::DEPTH),
                ["tokenId", "decimals", "price"]
            );
            assert_eq!(
                index_properties(ask::indexes::BOOK),
                ["tokenId", "decimals", "price", "$createdAt"]
            );
        }
    }

    #[test]
    fn should_not_exist_before_protocol_version_16() {
        for protocol_version in [14, 15] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the protocol version");
            assert!(
                load_system_data_contract(SystemDataContract::TokenMarket, platform_version)
                    .is_err(),
                "protocol version {protocol_version}"
            );
        }
    }
}

#[cfg(all(test, feature = "key-exchange-contract", feature = "validation"))]
mod key_exchange_tests {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::random_document::CreateRandomDocument;
    use crate::data_contract::document_type::{
        ByteArrayPropertySizes, DistinctFrom, DocumentPropertyReferenceTarget,
        DocumentPropertyType, DocumentTypeRef,
    };
    use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
    use crate::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
    use crate::document::serialization_traits::DocumentPlatformConversionMethodsV0;
    use crate::document::transfer::Transferable;
    use crate::document::{Document, DocumentV0Getters, DocumentV0Setters};
    use crate::identity::Purpose;
    use crate::nft::TradeMode;
    use crate::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
    use platform_value::{Identifier, Value};
    use std::collections::BTreeMap;

    /// The key exchange contract, registered as the chain registers it, under full validation.
    fn contract() -> DataContract {
        load_system_data_contract(SystemDataContract::KeyExchange, PlatformVersion::latest())
            .expect("the key exchange contract registers under full validation")
    }

    fn document_type(contract: &DataContract) -> DocumentTypeRef<'_> {
        contract
            .document_type_for_name(key_exchange::NAME)
            .expect("the keyExchange type")
    }

    /// An exchange from the identity `[1; 32]` to the identity `[2; 32]`, with the properties
    /// given.
    fn exchange(contract: &DataContract, properties: BTreeMap<String, Value>) -> Document {
        let mut document = document_type(contract)
            .random_document(Some(7), PlatformVersion::latest())
            .expect("a random document");
        document.set_owner_id(Identifier::from([1; 32]));
        document.set_properties(properties);
        document
    }

    fn properties() -> BTreeMap<String, Value> {
        BTreeMap::from([
            (
                key_exchange::properties::TO_USER_ID.to_string(),
                Value::Identifier([2; 32]),
            ),
            (
                key_exchange::properties::RECIPIENT_KEY_INDEX.to_string(),
                Value::U32(5),
            ),
            (
                key_exchange::properties::KEM_CIPHERTEXT.to_string(),
                Value::Bytes(vec![0xC1; key_exchange::KEM_CIPHERTEXT_LENGTH]),
            ),
            (
                key_exchange::properties::SENDER_RECOVERY.to_string(),
                Value::Bytes(vec![0x5E; key_exchange::SENDER_RECOVERY_LENGTH]),
            ),
        ])
    }

    fn is_valid(contract: &DataContract, document: &Document) -> bool {
        contract
            .validate_document(key_exchange::NAME, document, PlatformVersion::latest())
            .expect("validation executes")
            .is_valid()
    }

    /// The one document type is what other contracts rely on: a document is never replaced,
    /// deleted, transferred or sold, so a reference to one holds for good.
    #[test]
    fn should_hold_one_document_type_whose_documents_never_change() {
        let contract = contract();
        assert_eq!(contract.id(), key_exchange_contract::ID);
        assert_eq!(contract.owner_id(), key_exchange_contract::OWNER_ID);
        assert_eq!(contract.document_types().len(), 1);

        let document_type = document_type(&contract);
        assert!(!document_type.documents_mutable());
        assert!(!document_type.documents_can_be_deleted());
        assert_eq!(document_type.documents_transferable(), Transferable::Never);
        assert_eq!(document_type.trade_mode(), TradeMode::None);
        // Any number of decryption keys may be bound to the type, with a pointer to the
        // newest, and no encryption key: the sender needs none.
        assert_eq!(
            document_type.requires_identity_decryption_bounded_key(),
            Some(StorageKeyRequirements::MultipleReferenceToLatest)
        );
        assert_eq!(
            document_type.requires_identity_encryption_bounded_key(),
            None
        );
    }

    /// The recipient and its key are one reference to an identity key: a DECRYPTION key bound
    /// to this document type. The recipient is not the writer.
    #[test]
    fn should_address_an_exchange_to_a_bound_decryption_key_of_another_identity() {
        let contract = contract();
        let document_type = document_type(&contract);
        let to_user_id = document_type
            .flattened_properties()
            .get(key_exchange::properties::TO_USER_ID)
            .expect("toUserId");

        match &to_user_id.property_type {
            DocumentPropertyType::IdentifierWithReference(
                DocumentPropertyReferenceTarget::IdentityPublicKey {
                    key_id_property,
                    key_requirements,
                },
            ) => {
                assert_eq!(
                    key_id_property,
                    key_exchange::properties::RECIPIENT_KEY_INDEX
                );
                assert_eq!(key_requirements.purpose, Some(Purpose::DECRYPTION));
                assert_eq!(
                    key_requirements.bound_to.as_deref(),
                    Some(key_exchange::NAME)
                );
            }
            other => panic!("toUserId: {other:?}"),
        }
        assert_eq!(to_user_id.distinct_from, Some(DistinctFrom::OwnerId));
    }

    /// Every property is stored at one fixed size, in position order: the identifier, the four
    /// bytes of a key id, the ciphertext and the sender's recovery.
    #[test]
    fn should_store_every_property_at_a_fixed_size_in_position_order() {
        let contract = contract();
        let document_type = document_type(&contract);
        let stored: Vec<(&str, DocumentPropertyType)> = document_type
            .properties()
            .iter()
            .map(|(name, property)| (name.as_str(), property.property_type.clone()))
            .collect();

        assert_eq!(stored.len(), 4);
        assert_eq!(stored[0].0, key_exchange::properties::TO_USER_ID);
        assert!(matches!(
            stored[0].1,
            DocumentPropertyType::IdentifierWithReference(_)
        ));
        assert_eq!(
            stored[1],
            (
                key_exchange::properties::RECIPIENT_KEY_INDEX,
                DocumentPropertyType::U32
            )
        );
        for (position, name, length) in [
            (
                2,
                key_exchange::properties::KEM_CIPHERTEXT,
                key_exchange::KEM_CIPHERTEXT_LENGTH,
            ),
            (
                3,
                key_exchange::properties::SENDER_RECOVERY,
                key_exchange::SENDER_RECOVERY_LENGTH,
            ),
        ] {
            assert_eq!(
                stored[position],
                (
                    name,
                    DocumentPropertyType::ByteArray(ByteArrayPropertySizes {
                        min_size: Some(length as u16),
                        max_size: Some(length as u16),
                    })
                )
            );
        }
        let required: Vec<&str> = document_type
            .required_fields()
            .iter()
            .map(String::as_str)
            .collect();
        for name in [
            "$createdAt",
            key_exchange::properties::TO_USER_ID,
            key_exchange::properties::RECIPIENT_KEY_INDEX,
            key_exchange::properties::KEM_CIPHERTEXT,
            key_exchange::properties::SENDER_RECOVERY,
        ] {
            assert!(required.contains(&name), "{name} is required");
        }
    }

    /// The three ways a wallet reads exchanges, none unique: a pair may exchange again.
    #[test]
    fn should_index_exchanges_by_sender_by_recipient_and_by_pair_without_uniqueness() {
        let contract = contract();
        let document_type = document_type(&contract);
        let indexes: BTreeMap<&str, (Vec<&str>, bool)> = document_type
            .indexes()
            .values()
            .map(|index| {
                (
                    index.name.as_str(),
                    (
                        index
                            .properties
                            .iter()
                            .map(|property| property.name.as_str())
                            .collect(),
                        index.unique,
                    ),
                )
            })
            .collect();

        assert_eq!(
            indexes,
            BTreeMap::from([
                (
                    key_exchange::indexes::BY_OWNER,
                    (vec!["$ownerId", "$createdAt"], false)
                ),
                (
                    key_exchange::indexes::BY_RECIPIENT,
                    (vec!["toUserId", "$createdAt"], false)
                ),
                (
                    key_exchange::indexes::BY_PAIR,
                    (vec!["$ownerId", "toUserId", "$createdAt"], false)
                ),
            ])
        );
    }

    /// The schema holds the two byte arrays to their one size and every property to being
    /// there. What the bytes are is the two identities' business.
    #[test]
    fn should_refuse_through_the_schema_a_wrong_size_or_a_missing_property() {
        let contract = contract();
        assert!(is_valid(&contract, &exchange(&contract, properties())));

        for (name, length) in [
            (
                key_exchange::properties::KEM_CIPHERTEXT,
                key_exchange::KEM_CIPHERTEXT_LENGTH,
            ),
            (
                key_exchange::properties::SENDER_RECOVERY,
                key_exchange::SENDER_RECOVERY_LENGTH,
            ),
        ] {
            for wrong in [length - 1, length + 1] {
                let mut properties = properties();
                properties.insert(name.to_string(), Value::Bytes(vec![0; wrong]));
                assert!(
                    !is_valid(&contract, &exchange(&contract, properties)),
                    "{name} of {wrong} bytes"
                );
            }
        }
        for name in [
            key_exchange::properties::TO_USER_ID,
            key_exchange::properties::RECIPIENT_KEY_INDEX,
            key_exchange::properties::KEM_CIPHERTEXT,
            key_exchange::properties::SENDER_RECOVERY,
        ] {
            let mut properties = properties();
            properties.remove(name);
            assert!(
                !is_valid(&contract, &exchange(&contract, properties)),
                "without {name}"
            );
        }
        let mut with_sender_key = properties();
        with_sender_key.insert("senderKeyIndex".to_string(), Value::U32(1));
        assert!(!is_valid(&contract, &exchange(&contract, with_sender_key)));
    }

    /// A stored exchange reads back as written.
    #[test]
    fn should_read_a_stored_exchange_back_as_written() {
        let platform_version = PlatformVersion::latest();
        let contract = contract();
        let document_type = document_type(&contract);
        let document = exchange(&contract, properties());

        let stored = document
            .serialize(document_type, &contract, platform_version)
            .expect("an exchange serializes");
        let read = Document::from_bytes(&stored, document_type, platform_version)
            .expect("a stored exchange reads back");
        assert_eq!(read.properties(), document.properties());
        assert_eq!(read.owner_id(), document.owner_id());
    }

    #[test]
    fn should_not_exist_before_protocol_version_16() {
        for protocol_version in [14, 15] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the protocol version");
            assert!(
                load_system_data_contract(SystemDataContract::KeyExchange, platform_version)
                    .is_err(),
                "protocol version {protocol_version}"
            );
        }
    }
}
