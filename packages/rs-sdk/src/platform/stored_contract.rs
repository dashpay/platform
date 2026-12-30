//! Reading a data contract an app stored on an earlier run.

use crate::Sdk;
use dpp::prelude::DataContract;
use dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
use dpp::version::PLATFORM_VERSIONS;
use dpp::ProtocolError;

impl Sdk {
    /// The data contract an app stored as `bytes`, its platform serialization, read without
    /// validating it again.
    ///
    /// It is read at the SDK's protocol version ([`Sdk::version`]). When that version cannot
    /// read it, each later version this build knows is tried in ascending order, and the first
    /// that reads it is used. An SDK starts below its network's version and learns it from the
    /// first verified answer, so at the start of an app, or offline, it can be behind the
    /// contracts the app stored. Those came from proved answers of the network: a form only a
    /// later version reads shows that the network already runs that version.
    ///
    /// Neither the SDK's version nor the version it has verified changes: the bytes are the
    /// caller's and prove nothing about the network.
    ///
    /// A contract the SDK's version does read is read as that version reads it, which leaves
    /// out what only a later version knows. Read it again once the SDK has learned the
    /// network's version.
    ///
    /// # Errors
    ///
    /// When no version reads the bytes, the error of the newest version tried. An earlier one
    /// may only say that it does not know the contract's format, which hides what is wrong.
    pub fn read_stored_data_contract(&self, bytes: &[u8]) -> Result<DataContract, ProtocolError> {
        let sdk_version = self.version();
        let mut contract = DataContract::versioned_deserialize_untrusted(bytes, false, sdk_version);
        let later_versions = PLATFORM_VERSIONS
            .iter()
            .filter(|version| version.protocol_version > sdk_version.protocol_version);
        for version in later_versions {
            if contract.is_ok() {
                break;
            }
            contract = DataContract::versioned_deserialize_untrusted(bytes, false, version);
        }
        contract
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use crate::{Sdk, SdkBuilder};
    use dpp::bincode;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContractFactory;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::platform_value::platform_value;
    use dpp::prelude::{DataContract, Identifier};
    use dpp::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;

    fn version(protocol_version: u32) -> &'static PlatformVersion {
        PlatformVersion::get(protocol_version).expect("a known protocol version")
    }

    /// An SDK that starts at `protocol_version` and has no verified answer yet.
    fn sdk_starting_at(protocol_version: u32) -> Sdk {
        SdkBuilder::new_mock()
            .with_initial_version(version(protocol_version))
            .build()
            .expect("the mock SDK builds")
    }

    fn assert_version_not_moved(sdk: &Sdk, protocol_version: u32) {
        let info = sdk.protocol_version_info();
        assert_eq!(info.effective_version, protocol_version);
        assert_eq!(info.verified_version, None);
    }

    /// A contract held as typed definitions, as the latest protocol version stores one, under
    /// an id no system contract has.
    fn contract_of_definitions() -> DataContract {
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("the DPNS contract loads");
        contract.set_id(Identifier::new([0x66; 32]));
        assert!(contract.is_held_as_definitions());
        contract
    }

    /// The refusal of `bytes` read at `protocol_version` alone.
    fn refusal_at(bytes: &[u8], protocol_version: u32) -> String {
        DataContract::versioned_deserialize_untrusted(bytes, false, version(protocol_version))
            .expect_err("the version refuses the bytes")
            .to_string()
    }

    #[test]
    fn should_read_a_contract_only_a_later_version_reads_and_keep_the_sdk_version() {
        let contract = contract_of_definitions();
        let bytes = contract
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("the contract serializes");
        refusal_at(&bytes, 14);
        let sdk = sdk_starting_at(14);

        let read = sdk
            .read_stored_data_contract(&bytes)
            .expect("a later version reads the contract");

        assert_eq!(read.id(), contract.id());
        assert!(read.is_held_as_definitions());
        assert_version_not_moved(&sdk, 14);
    }

    /// Protocol version 13 reads the contract and does not know `propertyConstraints`, which 14
    /// introduced: the rule is there only when a later version than the SDK's read it.
    #[test]
    fn should_read_a_contract_at_the_sdk_version_when_that_version_reads_it() {
        let bytes = DataContractFactory::new(14)
            .expect("the factory of protocol version 14")
            .create_with_value_config(
                Identifier::new([0x67; 32]),
                1,
                platform_value!({
                    "offer": {
                        "type": "object",
                        "properties": {
                            "price": { "type": "integer", "minimum": 0, "position": 0 },
                            "discount": { "type": "integer", "minimum": 0, "position": 1 },
                        },
                        "required": ["price", "discount"],
                        "additionalProperties": false,
                        "propertyConstraints": {
                            "discountBelowPrice": { "lessThan": ["discount", "price"] },
                        },
                    },
                }),
                None,
                None,
            )
            .expect("a valid contract")
            .data_contract_owned()
            .serialize_to_bytes_with_platform_version(version(14))
            .expect("the contract serializes");
        let rules_read_by_an_sdk_at = |protocol_version| {
            let sdk = sdk_starting_at(protocol_version);
            let contract = sdk
                .read_stored_data_contract(&bytes)
                .expect("the SDK's version reads the contract");
            assert_version_not_moved(&sdk, protocol_version);
            let offer = contract
                .document_type_for_name("offer")
                .expect("the offer type");
            offer.property_constraints().len()
        };

        assert_eq!(rules_read_by_an_sdk_at(14), 1);
        assert_eq!(rules_read_by_an_sdk_at(13), 0);
    }

    #[test]
    fn should_refuse_bytes_no_version_reads() {
        let sdk = sdk_starting_at(14);

        assert!(sdk.read_stored_data_contract(&[0xFF; 64]).is_err());
        assert!(sdk.read_stored_data_contract(&[]).is_err());
        assert_version_not_moved(&sdk, 14);
    }

    /// A contract of definitions that declares nothing is refused by every version: by 14 for
    /// its format, and by the latest for what is wrong with it.
    #[test]
    fn should_give_the_error_of_the_newest_version_when_none_reads_the_contract() {
        let latest = PlatformVersion::latest();
        let mut format = DataContractInSerializationFormat::try_from_data_contract_for_client(
            &contract_of_definitions(),
            latest,
        )
        .expect("the contract's client format");
        let DataContractInSerializationFormat::V3(definitions) = &mut format else {
            panic!("a contract held as definitions is written as them");
        };
        definitions.definitions = None;
        definitions.document_definitions = BTreeMap::new();
        let bytes = bincode::encode_to_vec(&format, PLATFORM_BINCODE_CONFIG)
            .expect("the contract serializes");
        let newest_refusal = refusal_at(&bytes, latest.protocol_version);
        assert_ne!(newest_refusal, refusal_at(&bytes, 14));

        let refusal = sdk_starting_at(14)
            .read_stored_data_contract(&bytes)
            .expect_err("no version reads the contract");

        assert_eq!(refusal.to_string(), newest_refusal);
    }
}
