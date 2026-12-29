use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::prelude::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DataContract {
    /// Generation 2 (protocol version 18): generation 1, and one document of a type with a `ttl`
    /// that the contract gains weighs no more than
    /// `SystemLimits::max_document_expiration_weight_per_document`, as a block deletes it whole.
    ///
    /// A type that the contract has is left out. Its indexes and its `ttl` stay as they are (document
    /// type `validate_update`), so it weighs what it did, and its owner can go on to update it.
    #[inline(always)]
    pub(super) fn validate_gained_requirements_v2(
        &self,
        stored: Option<&DataContract>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = self.validate_gained_requirements_v1(stored, platform_version)?;
        let limits = &platform_version.system_limits;
        let Some(most) = limits.max_document_expiration_weight_per_document else {
            return Ok(result);
        };
        if !result.is_valid() {
            return Ok(result);
        }
        let is_stored = |name: &str| {
            stored.is_some_and(|stored| stored.document_type_optional_for_name(name).is_some())
        };
        let gained = self.document_types().iter();
        let gained = gained.filter(|(name, one)| {
            one.as_ref().documents_ttl_seconds().is_some() && !is_stored(name.as_str())
        });
        for (name, document_type) in gained {
            let weight = expiration_weight(document_type);
            if weight > most.into() {
                let details = format!(
                    "a document of type \"{name}\", which sets `ttl`, can weigh {weight} when it is \
                     deleted (1, and each property of each index once per window and per element of \
                     its typed array), over the maximum of {most}: lower a window's overlap, an \
                     indexed array's maxItems or the number of indexes"
                );
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(details),
                    )),
                ));
            }
        }
        Ok(result)
    }
}

/// The most that a document of this type can weigh when a block deletes it.
fn expiration_weight(document_type: &DocumentType) -> u64 {
    let document_type = document_type.as_ref();
    let properties = document_type.flattened_properties();
    let indexes = document_type.indexes().values();
    let levels = indexes.map(|index| index.levels_per_document(properties));
    levels.fold(1, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::block_info::BlockInfo;
    use crate::consensus::basic::data_contract::DataContractInvalidIndexDefinitionUpdateError;
    use crate::consensus::state::data_contract::document_type_update_error::DocumentTypeUpdateError;
    use crate::data_contract::accessors::v0::DataContractV0Setters;
    use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
    use crate::data_contract::schema::DataContractSchemaMethodsV0;
    use crate::tests::fixtures::get_data_contract_fixture;
    use assert_matches::assert_matches;
    use platform_value::{platform_value, Value};

    /// A type with so many indexes of two properties over 24 windows.
    fn notes(indexes: u32, has_ttl: bool) -> Value {
        let index = |number: u32| {
            platform_value!({
                "name": format!("index{number}"),
                "properties": [{ "$createdAt": "asc" }, { "word": "asc" }],
                "timeRange": { "on": "$createdAt", "range": 2_400, "step": 100, "phase": number },
            })
        };
        let mut schema = platform_value!({
            "type": "object",
            "properties": { "word": { "type": "string", "maxLength": 9, "position": 0 } },
            "required": ["$createdAt"],
            "indices": Value::Array((0..indexes).map(index).collect()),
            "additionalProperties": false,
        });
        if has_ttl {
            schema.insert("ttl".to_string(), Value::U64(3_600)).unwrap();
        }
        schema
    }

    /// The fixture contract with these types besides its own.
    fn contract(types: &[(&str, Value)], version: u32) -> DataContract {
        let platform_version = PlatformVersion::latest();
        let protocol_version = platform_version.protocol_version;
        let fixture = get_data_contract_fixture(Some([1; 32].into()), 1, protocol_version);
        let mut contract = fixture.data_contract_owned();
        for (name, schema) in types {
            contract
                .set_document_schema(name, schema.clone(), true, &mut vec![], platform_version)
                .unwrap();
        }
        contract.set_version(version);
        contract
    }

    fn assert_too_heavy(result: SimpleConsensusValidationResult, weight: &str) {
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::ContractError(
                DataContractError::InvalidContractStructure(details)
            ))] if details.contains(weight) && details.contains("maximum of 512")
        );
    }

    #[test]
    fn should_refuse_a_new_type_whose_documents_take_too_long_to_delete() {
        let latest = PlatformVersion::latest();
        // Ten indexes of 48 levels, and the document itself.
        let fits = contract(&[("note", notes(10, true))], 1);
        let result = fits.validate_gained_requirements(None, latest).unwrap();
        assert!(result.is_valid(), "{:?}", result.errors);

        let mut heavy = notes(10, true);
        let indices = heavy.get_array_mut_ref("indices").unwrap();
        for index in indices.iter_mut().take(2) {
            let properties = index.get_array_mut_ref("properties").unwrap();
            properties.push(platform_value!({ "$ownerId": "asc" }));
        }
        let too_heavy = contract(&[("note", heavy.clone())], 1);
        let refused = too_heavy
            .validate_gained_requirements(None, latest)
            .unwrap();
        assert_too_heavy(refused, "weigh 529");

        // The limit is only for what a block deletes by itself, and only from protocol version 18 on.
        heavy.remove("ttl").unwrap();
        let stays = contract(&[("note", heavy)], 1);
        let result = stays.validate_gained_requirements(None, latest).unwrap();
        assert!(result.is_valid(), "{:?}", result.errors);
        let before = PlatformVersion::get(17).unwrap();
        let result = too_heavy.validate_gained_requirements(None, before);
        assert!(result.unwrap().is_valid());
    }

    /// Its owner can go on to change the rest of the contract, but not to add a type like it.
    #[test]
    fn should_leave_a_type_as_it_is_that_the_contract_has() {
        let latest = PlatformVersion::latest();
        // Nine indexes of 72 levels, and the document itself.
        let heavy = |indexes: u32, has_ttl: bool| {
            let mut heavy = notes(indexes, has_ttl);
            for index in heavy.get_array_mut_ref("indices").unwrap() {
                let properties = index.get_array_mut_ref("properties").unwrap();
                properties.push(platform_value!({ "$ownerId": "asc" }));
            }
            heavy
        };
        let stored = contract(&[("note", heavy(9, true))], 1);
        let update = |types: &[(&str, Value)]| {
            let updated = contract(types, 2);
            stored
                .validate_update(&updated, &BlockInfo::default(), latest)
                .unwrap()
        };

        let same = update(&[("note", heavy(9, true))]);
        assert!(same.is_valid(), "{:?}", same.errors);
        let mut larger = heavy(9, true);
        larger
            .set_value_at_path(
                "properties",
                "other",
                platform_value!({ "type": "string", "maxLength": 9, "position": 1 }),
            )
            .unwrap();
        let with_a_property = update(&[("note", larger)]);
        assert!(with_a_property.is_valid(), "{:?}", with_a_property.errors);
        let with_a_light_type = update(&[("note", heavy(9, true)), ("light", notes(2, true))]);
        assert!(
            with_a_light_type.is_valid(),
            "{:?}",
            with_a_light_type.errors
        );

        let with_a_heavy_type = update(&[("note", heavy(9, true)), ("other", heavy(9, true))]);
        assert_too_heavy(with_a_heavy_type, "\"other\"");

        // It weighs what it did, as its indexes and its `ttl` stay as they are.
        let result = update(&[("note", heavy(10, true))]);
        assert_eq!(
            result.errors,
            [DataContractInvalidIndexDefinitionUpdateError::new(
                "note".to_string(),
                "added index 'index9'".to_string(),
            )
            .into()]
        );
        let stays = contract(&[("note", heavy(9, false))], 1);
        let expires = contract(&[("note", heavy(9, true))], 2);
        let result = stays.validate_update(&expires, &BlockInfo::default(), latest);
        let details =
            "document type can not change the time to live of its documents: changing from \
                       no time to live to 3600 seconds";
        assert_eq!(
            result.unwrap().errors,
            [DocumentTypeUpdateError::new(stays.id(), "note", details).into()]
        );
    }
}
