//! A contract written for protocol version 15 and below, with its integer properties naming
//! the types they are stored as.
//!
//! From protocol version 16 an integer property names its type (`"type": "u16"`), and a
//! contract transition carries no `"type": "integer"` for a value that is stored. A contract
//! written before that says `"type": "integer"` and leaves the type to its bounds and to its
//! config's `sizedIntegerTypes`. [`DataContract::naming_integer_types`] rewrites such a
//! contract into the one that names what was read off them
//! ([`DocumentType::schema_naming_integer_types`]), so that it builds the document types it
//! built before: what a client does once to a contract of its own before it registers or
//! updates it, and what a node does to the contracts it holds.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::v1::DataContractConfigGettersV1;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use platform_version::TryIntoPlatformVersioned;

impl DataContractInSerializationFormat {
    /// The contract with each `"type": "integer"` of a value it stores, in its document
    /// schemas and its `$defs`, naming the integer type the schema parser of protocol version
    /// 15 stores it as under the contract's config
    /// ([`DocumentType::schema_naming_integer_types`]). Nothing else changes.
    ///
    /// A contract in format version 3 holds typed definitions, which name their types
    /// already, and is returned as it is. One in format version 2, the stored format, is
    /// returned in format version 1: its compiled document types would no longer be those of
    /// the schemas rewritten.
    pub fn naming_integer_types(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let mut format = self.into_schema_form();
        if matches!(format, DataContractInSerializationFormat::V3(_)) {
            return Ok(format);
        }
        let sized_integer_types = format.config().sized_integer_types();
        let named_schema_defs = format
            .schema_defs()
            .map(|schema_defs| {
                DocumentType::schema_defs_naming_integer_types(
                    schema_defs,
                    sized_integer_types,
                    platform_version,
                )
            })
            .transpose()?
            .flatten();
        let mut named_schemas = Vec::new();
        for (name, schema) in format.document_schemas() {
            if let Some(named) = DocumentType::schema_naming_integer_types(
                schema,
                format.schema_defs(),
                sized_integer_types,
                platform_version,
            )? {
                named_schemas.push((name.clone(), named));
            }
        }
        let document_schemas = format.document_schemas_mut()?;
        for (name, named) in named_schemas {
            document_schemas.insert(name, named);
        }
        if let Some(named_schema_defs) = named_schema_defs {
            match &mut format {
                DataContractInSerializationFormat::V0(v0) => {
                    v0.schema_defs = Some(named_schema_defs)
                }
                DataContractInSerializationFormat::V1(v1) => {
                    v1.schema_defs = Some(named_schema_defs)
                }
                // Neither is reached: format version 2 was put in format version 1 above, and
                // format version 3 returned
                DataContractInSerializationFormat::V2(_)
                | DataContractInSerializationFormat::V3(_) => {}
            }
        }
        Ok(format)
    }
}

impl DataContract {
    /// This contract with each of its integer properties naming the type it is stored as: the
    /// contract its schemas build once every `"type": "integer"` of a value that is stored
    /// names the integer type this contract stores it as
    /// ([`DataContractInSerializationFormat::naming_integer_types`]). Its document types are
    /// the ones it has: a property keeps its type, which it now names.
    ///
    /// A contract held as typed definitions names its types already and is returned as it
    /// is, as is one whose schemas hold no `"type": "integer"` to name. Any other is read
    /// again from its rewritten schemas, without the rules of
    /// registration, at `platform_version`, which reads the names (protocol version 16 and
    /// later: an earlier one refuses a schema naming an integer type).
    pub fn naming_integer_types(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<DataContract, ProtocolError> {
        if self.is_held_as_definitions() {
            return Ok(self.clone());
        }
        let format: DataContractInSerializationFormat =
            self.try_into_platform_versioned(platform_version)?;
        let named = format.clone().naming_integer_types(platform_version)?;
        // A contract with no `"type": "integer"` left to name is the one it is
        if named == format {
            return Ok(self.clone());
        }
        DataContract::try_from_platform_versioned(named, false, &mut vec![], platform_version)
    }

    /// [`Self::naming_integer_types`] of a contract whose documents are stored already,
    /// refused where the contract named would store a property as another type than this
    /// contract's document types store it as. The types a contract's documents are stored
    /// in are the ones its document types were compiled with, and a name read off its
    /// schemas is held to them here: a contract compiled under another config than the one
    /// it holds, or by a rule of an earlier parser the naming does not follow, is not given
    /// names its documents were never stored under.
    pub fn naming_stored_integer_types(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<DataContract, ProtocolError> {
        let named = self.naming_integer_types(platform_version)?;
        let document_types = self.document_types();
        let named_document_types = named.document_types();
        let stored_otherwise = document_types.iter().find_map(|(name, document_type)| {
            let Some(named_document_type) = named_document_types.get(name) else {
                return Some(format!("document type {name} is not built"));
            };
            let properties = document_type.flattened_properties();
            let named_properties = named_document_type.flattened_properties();
            if properties.len() != named_properties.len() {
                return Some(format!("document type {name} holds other properties"));
            }
            properties.iter().find_map(|(path, property)| {
                let named_type = named_properties
                    .get(path)
                    .map(|named_property| &named_property.property_type);
                (named_type != Some(&property.property_type)).then(|| {
                    format!(
                        "`{path}` of document type {name} is stored as {}, and named as {}",
                        property.property_type.name(),
                        named_type.map_or("no property".to_string(), |named| named.name()),
                    )
                })
            })
        });
        match stored_otherwise {
            None => Ok(named),
            Some(difference) => Err(ProtocolError::DataContractError(
                DataContractError::InvalidContractStructure(format!(
                    "naming the integer types of the contract would change a type its                      documents are stored as: {difference}"
                )),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::block_info::BlockInfo;
    use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use crate::data_contract::config::v1::DataContractConfigSettersV1;
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::DocumentPropertyType;
    use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
    use crate::data_contract::serialized_version::{
        ContractKeptAsStored, StoredContractAsDefinitions,
    };
    use crate::data_contracts::SystemDataContract;
    use crate::system_data_contracts::load_system_data_contract;
    use platform_value::{platform_value, Identifier, Value};

    /// A contract written before protocol version 16: a `tally` type whose integers are
    /// declared as `integer`, one of them through the contract's `$defs`.
    fn written_before(
        sized_integer_types: bool,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut config = DataContractConfig::default_for_version(platform_version)
            .expect("expected a default config");
        config.set_sized_integer_types_enabled(sized_integer_types);
        let value = platform_value!({
            "$formatVersion": "1",
            "id": Identifier::new([3; 32]),
            "ownerId": Identifier::new([4; 32]),
            "version": 1,
            "config": platform_value::to_value(&config).expect("expected the config to write"),
            "schemaDefs": {
                "score": { "type": "integer", "minimum": 0, "maximum": 1000 }
            },
            "documentSchemas": {
                "tally": {
                    "type": "object",
                    "properties": {
                        "count": { "type": "integer", "minimum": 0, "maximum": 9, "position": 0 },
                        "score": { "$ref": "#/$defs/score", "position": 1 },
                        "label": { "type": "string", "maxLength": 20, "position": 2 }
                    },
                    "additionalProperties": false
                }
            }
        });
        DataContract::from_value(value, false, platform_version).expect("expected the contract")
    }

    fn type_of(contract: &DataContract, property: &str) -> DocumentPropertyType {
        contract
            .document_type_for_name("tally")
            .expect("expected the tally type")
            .properties()[property]
            .property_type
            .clone()
    }

    fn written_type(contract: &DataContract, path: &str) -> String {
        contract
            .to_value(PlatformVersion::latest())
            .expect("expected the contract to write its value")
            .get_value_at_path(path)
            .expect("expected a type")
            .to_text()
            .expect("expected text")
    }

    #[test]
    fn should_name_the_type_each_integer_property_is_stored_as() {
        let latest = PlatformVersion::latest();
        for (sized, count, score) in [
            (true, DocumentPropertyType::U8, DocumentPropertyType::U16),
            (false, DocumentPropertyType::I64, DocumentPropertyType::I64),
        ] {
            let before = written_before(sized, latest);
            assert_eq!(type_of(&before, "count"), count);
            assert_eq!(type_of(&before, "score"), score);

            let named = before
                .naming_integer_types(latest)
                .expect("expected the integer types to be named");
            // Each property is stored as it was
            assert_eq!(type_of(&named, "count"), count);
            assert_eq!(type_of(&named, "score"), score);
            // And says so
            assert_eq!(
                written_type(&named, "documentSchemas.tally.properties.count.type"),
                count.name()
            );
            assert_eq!(written_type(&named, "schemaDefs.score.type"), score.name());
            // Nothing else of the contract changes
            assert_eq!(named.id(), before.id());
            assert_eq!(named.config(), before.config());
            assert_eq!(
                written_type(&named, "documentSchemas.tally.properties.label.type"),
                "string"
            );

            // Naming again changes nothing, and the contract reads as typed definitions
            assert_eq!(
                named
                    .naming_integer_types(latest)
                    .expect("expected nothing to name"),
                named
            );
            let definitions =
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    &named, latest,
                )
                .expect("expected the named contract to read as definitions");
            let held =
                DataContract::try_from_platform_versioned(definitions, true, &mut vec![], latest)
                    .expect("expected the definitions to register");
            assert!(held.is_held_as_definitions());
            assert_eq!(type_of(&held, "count"), count);
            assert_eq!(type_of(&held, "score"), score);
            // A contract held as definitions names its types already
            assert_eq!(
                held.naming_integer_types(latest)
                    .expect("expected nothing to name"),
                held
            );
            // And the contract written before is the same contract as the one it holds now
            assert!(held.declares_the_same_as(&before, latest));
            assert!(before.declares_the_same_as(&held, latest));

            // The contract written before does not read as definitions as it is
            let refusal =
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    &before, latest,
                )
                .expect_err("expected a contract that names no integer type to be refused")
                .to_string();
            assert!(
                refusal.contains("names no type a value is stored as"),
                "{refusal}"
            );
        }
    }

    /// A name is no type before protocol version 16: there is nothing to name a contract's
    /// integers with there.
    #[test]
    fn should_refuse_to_name_integer_types_before_protocol_version_16() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        written_before(true, version_15)
            .naming_integer_types(version_15)
            .expect_err("expected protocol version 15 to read no name");
    }

    /// The system contracts, whose sources say `integer` for every protocol version, are held
    /// from protocol version 16 with their types named: each integer property is the type
    /// it is at protocol version 15.
    #[test]
    fn should_hold_every_system_contract_with_the_integer_types_it_had() {
        let latest = PlatformVersion::latest();
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let mut integers = 0;
        for system_contract in SystemDataContract::ALL {
            // The contracts both versions have
            let (Ok(before), Ok(now)) = (
                load_system_data_contract(system_contract, version_15),
                load_system_data_contract(system_contract, latest),
            ) else {
                continue;
            };
            assert!(now.is_held_as_definitions(), "{system_contract:?}");
            for (name, document_type) in before.document_types() {
                let Some(now_type) = now.document_types().get(name) else {
                    continue;
                };
                for (property, declared) in document_type.flattened_properties() {
                    if declared.property_type.integer_type_name().is_none() {
                        continue;
                    }
                    let Some(now_declared) = now_type.flattened_properties().get(property) else {
                        continue;
                    };
                    assert_eq!(
                        now_declared.property_type, declared.property_type,
                        "{system_contract:?} {name}.{property}"
                    );
                    integers += 1;
                }
            }
        }
        assert!(integers > 20, "{integers}");
    }

    /// What a `Value` holds is untouched where there is nothing to name.
    #[test]
    fn should_return_a_contract_without_integers_as_it_is() {
        let latest = PlatformVersion::latest();
        let value: Value = platform_value!({
            "$formatVersion": "1",
            "id": Identifier::new([3; 32]),
            "ownerId": Identifier::new([4; 32]),
            "version": 1,
            "documentSchemas": {
                "note": {
                    "type": "object",
                    "properties": { "text": { "type": "string", "maxLength": 20, "position": 0 } },
                    "additionalProperties": false
                }
            }
        });
        let contract = DataContract::from_value(value, false, latest).expect("expected a contract");
        assert_eq!(
            contract
                .naming_integer_types(latest)
                .expect("expected nothing to name"),
            contract
        );
    }

    /// The types a contract's documents are stored in are the ones its document types were
    /// compiled with. A contract whose config changed after they were compiled reads other
    /// types off its schemas: the names are refused for a contract with stored documents,
    /// and given by the plain converter, which a new contract uses.
    #[test]
    fn should_refuse_names_the_documents_of_a_contract_were_not_stored_under() {
        let latest = PlatformVersion::latest();
        let sized = written_before(true, latest);
        let named = sized
            .naming_stored_integer_types(latest)
            .expect("expected the types the contract stores to be named");
        assert_eq!(type_of(&named, "count"), DocumentPropertyType::U8);

        // Compiled without sized integers, then given a config that sizes them
        let mut recompiled_never = written_before(false, latest);
        assert_eq!(
            type_of(&recompiled_never, "count"),
            DocumentPropertyType::I64
        );
        let mut config = recompiled_never.config().clone();
        config.set_sized_integer_types_enabled(true);
        recompiled_never.set_config(config);

        let error = recompiled_never
            .naming_stored_integer_types(latest)
            .expect_err("expected names the documents were not stored under to be refused");
        assert!(
            error
                .to_string()
                .contains("is stored as i64, and named as u8"),
            "{error}"
        );
        assert_eq!(
            type_of(
                &recompiled_never
                    .naming_integer_types(latest)
                    .expect("expected the plain converter to name what the schemas read as"),
                "count"
            ),
            DocumentPropertyType::U8
        );
    }

    /// An update is judged against the types the stored contract's documents are stored as.
    /// Where the names read off its schemas are other types, the stored contract is judged
    /// as it is stored, and an update that names any type for the property is a change of
    /// its type, refused: no update makes a stored document read as another type.
    #[test]
    fn should_refuse_an_update_naming_a_type_the_documents_were_not_stored_under() {
        let latest = PlatformVersion::latest();
        let update_of = |stored: &DataContract| {
            let mut named = stored
                .naming_integer_types(latest)
                .expect("expected the schemas to be named");
            named.increment_version();
            let carried = DataContract::try_from_platform_versioned(
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    &named, latest,
                )
                .expect("expected the update as definitions"),
                false,
                &mut vec![],
                latest,
            )
            .expect("expected the update to build");
            assert_eq!(type_of(&carried, "count"), DocumentPropertyType::U8);
            stored
                .validate_update(&carried, &BlockInfo::default(), latest)
                .expect("expected a verdict")
        };

        // Stored as the `u8` its schemas read as: naming it changes nothing
        let stored = written_before(true, latest);
        let verdict = update_of(&stored);
        assert!(verdict.is_valid(), "{:?}", verdict.errors);

        // Stored as `i64`, under a config that now reads `u8` off the same schemas
        let mut stored_otherwise = written_before(false, latest);
        let mut config = stored_otherwise.config().clone();
        config.set_sized_integer_types_enabled(true);
        stored_otherwise.set_config(config);
        assert_eq!(
            type_of(&stored_otherwise, "count"),
            DocumentPropertyType::I64
        );
        let verdict = update_of(&stored_otherwise);
        assert!(!verdict.is_valid(), "expected the update to be refused");
    }

    /// The rewrite of stored contracts keeps a contract with a transient integer as schemas:
    /// a transient value is never stored, so it was held to no range, and nobody asked for
    /// the rewrite. Its owner can still update it. The update carries definitions, which
    /// name every integer property: naming the transient one as the type its bounds give is
    /// the property unchanged, and naming another type is a change of type, refused.
    #[test]
    fn should_let_an_owner_name_a_transient_integer_the_rewrite_left_as_it_was() {
        let latest = PlatformVersion::latest();
        let stored = DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::new([5; 32]),
                "ownerId": Identifier::new([6; 32]),
                "version": 1,
                "config": platform_value::to_value(
                    DataContractConfig::default_for_version(latest).expect("expected a config")
                )
                .expect("expected the config to write"),
                "documentSchemas": {
                    "tally": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string", "maxLength": 20, "position": 0 },
                            "count": { "type": "integer", "maximum": 10, "position": 1 }
                        },
                        "transient": ["count"],
                        "additionalProperties": false
                    }
                }
            }),
            false,
            latest,
        )
        .expect("expected the contract");
        assert_eq!(type_of(&stored, "count"), DocumentPropertyType::U8);

        // The rewrite leaves it stored as it is
        let stored_bytes = stored
            .serialize_to_storage_bytes(latest)
            .expect("expected the contract to be stored");
        assert!(matches!(
            DataContract::stored_bytes_as_definitions(&stored_bytes, latest)
                .expect("expected the latest protocol version to store definitions"),
            StoredContractAsDefinitions::Kept(
                ContractKeptAsStored::NamedTypesRefuseAcceptedDocuments(_)
            )
        ));

        let update_naming = |name: &str| {
            let mut value = stored
                .naming_integer_types(latest)
                .expect("expected the schemas to be named")
                .to_value(latest)
                .expect("expected the contract to write its value");
            value
                .set_value_at_path(
                    "documentSchemas.tally.properties.count",
                    "type",
                    name.into(),
                )
                .expect("expected the type to be set");
            value
                .set_value("version", 2u32.into())
                .expect("expected the version to be set");
            let named = DataContract::from_value(value, false, latest)
                .expect("expected the update to build");
            let carried = DataContract::try_from_platform_versioned(
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    &named, latest,
                )
                .expect("expected the update as definitions"),
                false,
                &mut vec![],
                latest,
            )
            .expect("expected the update to build from its definitions");
            stored
                .validate_update(&carried, &BlockInfo::default(), latest)
                .expect("expected a verdict")
        };

        let unchanged = update_naming("u8");
        assert!(unchanged.is_valid(), "{:?}", unchanged.errors);
        assert!(!update_naming("i64").is_valid());
    }
}
