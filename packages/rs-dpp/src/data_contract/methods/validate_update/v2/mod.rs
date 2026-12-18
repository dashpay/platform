use crate::block::block_info::BlockInfo;
use crate::consensus::basic::BasicError;
use crate::consensus::state::data_contract::data_contract_update_action_not_allowed_error::DataContractUpdateActionNotAllowedError;
use crate::consensus::state::data_contract::document_type_update_error::DocumentTypeUpdateError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::class_methods::{
    first_repeated_key_of_definitions, first_repeated_key_of_schema,
};
use crate::data_contract::document_type::schema::{MemberPositionOrder, MemberPositionOrderError};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DataContract {
    /// Generation 2 (protocol version 15): generation 1, once no document type of the stored
    /// contract names a key twice in an object of its schema, or of the contract's `$defs`.
    ///
    /// From protocol version 15 registration refuses such a schema (`check_document_type_schema`
    /// 1), but a contract stored earlier may hold one. The checks of an update read the stored
    /// schema as JSON, which keeps the last entry of a repeated key, where the document type
    /// parser may have read the first, so they can not judge an update of it: an update of a
    /// contract whose stored schema repeats a key is refused. The new schema can not repeat
    /// the key either, so the schemas of such a contract stay as they were stored.
    ///
    /// The rule is about an update that submits schemas. A token configuration update submits
    /// none and stores the stored schemas and `$defs` as they are, so it does not come here.
    ///
    /// Once generation 1 accepts the update, every object the contract gains, in a type it has
    /// or in a type the update adds, has `required` lists a document can meet, and a type the
    /// update adds the member requiredness its lists name
    /// ([`DataContract::validate_gained_requirements`]); the objects the contract gains list
    /// their members at consecutive positions in map order, as at registration, and an object
    /// the contract has keeps its members' order and gains new ones at its next free positions
    /// ([`MemberPositionOrder`]).
    ///
    /// Delegating to generation 1 is safe because that generation is shipped and therefore
    /// frozen. The checks are independent and short-circuiting, so running the extra one first
    /// changes only which error is reported when an update violates several rules at once,
    /// never whether it is rejected.
    #[inline(always)]
    pub(super) fn validate_update_v2(
        &self,
        new_data_contract: &DataContract,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = self.validate_update_stored_schemas_repeat_no_key();
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_v1(new_data_contract, block_info, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        let result =
            new_data_contract.validate_gained_requirements(Some(self), platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        Ok(self.validate_update_member_position_order(new_data_contract, platform_version))
    }

    /// Refuses the update when an object of a document type's schema, or of the `$defs`, that
    /// the update adds does not list its members at consecutive positions, or takes them through
    /// a `$ref` from a schema that does not; or when an object the contract has changes its
    /// members' order, or gains one other than after them at its next free position. Objects
    /// are stored in map order, so an object the update adds is stored in position order, as a
    /// document type's own properties are, and a document stored before reads a member its
    /// object gains as absent. An object a contract stored before protocol version 15 with its
    /// members out of position order, or with gaps in their positions, stays as it is, and stays
    /// updatable.
    fn validate_update_member_position_order(
        &self,
        new_data_contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        let judge = MemberPositionOrder::new(
            self.schema_defs(),
            new_data_contract.schema_defs(),
            platform_version,
        );
        for (name, new_document_type) in new_data_contract.document_types() {
            let old_schema = self
                .document_types()
                .get(name)
                .map(|old_document_type| old_document_type.schema());
            if let Some(error) =
                judge.first_error_of_document_type(old_schema, new_document_type.schema())
            {
                return self.member_position_order_refusal(error, Some(name));
            }
        }
        if let Some((_, error)) = judge.first_error_of_definitions() {
            return self.member_position_order_refusal(error, None);
        }

        SimpleConsensusValidationResult::new()
    }

    /// The refusal of an update for `error`, found by the member position order check in
    /// the document type `document_type_name`, or in the contract's `$defs` (`None`).
    pub(super) fn member_position_order_refusal(
        &self,
        error: MemberPositionOrderError,
        document_type_name: Option<&str>,
    ) -> SimpleConsensusValidationResult {
        let error = match (error, document_type_name) {
            (MemberPositionOrderError::ListedOutOfPositionOrder(details), _) => {
                BasicError::ContractError(DataContractError::InvalidContractStructure(details))
                    .into()
            }
            (MemberPositionOrderError::AddedBeforeExistingMembers(details), Some(name)) => {
                DocumentTypeUpdateError::new(
                    self.id(),
                    name,
                    format!(
                        "an object keeps the order of its existing members and gains new ones \
                         only after them, at its next free positions: {details}"
                    ),
                )
                .into()
            }
            (MemberPositionOrderError::AddedBeforeExistingMembers(details), None) => {
                DataContractUpdateActionNotAllowedError::new(
                    self.id(),
                    format!(
                        "change the order of the members of a `$defs` definition, or add \
                         one other than after them at its next free position: {details}"
                    ),
                )
                .into()
            }
        };
        SimpleConsensusValidationResult::new_with_error(error)
    }

    /// Refuses the update when an object of a stored document type's schema, or of the
    /// stored `$defs` a type's parse reads, names a key more than once, as registration from
    /// protocol version 15 refuses a schema that does (the same walk). A type's schema is
    /// reported on the type, `$defs` on the contract.
    ///
    /// The walk reads each stored schema and the stored `$defs` once, so it is linear in the
    /// size of the stored contract, which the update already fetched and pays for: the count
    /// of values read, which registration bills on a refusal, is not billed here.
    fn validate_update_stored_schemas_repeat_no_key(&self) -> SimpleConsensusValidationResult {
        let mut read = 0;
        for (name, document_type) in self.document_types() {
            if let Some(repeated) = first_repeated_key_of_schema(document_type.schema(), &mut read)
            {
                return SimpleConsensusValidationResult::new_with_error(
                    DocumentTypeUpdateError::new(
                        self.id(),
                        name,
                        format!(
                            "its stored schema declares `{}` more than once {}, and a \
                             contract whose schema repeats a key can not be updated",
                            repeated.key(),
                            repeated.place()
                        ),
                    )
                    .into(),
                );
            }
        }
        if let Some(repeated) = first_repeated_key_of_definitions(self.schema_defs(), &mut read) {
            return SimpleConsensusValidationResult::new_with_error(
                DataContractUpdateActionNotAllowedError::new(
                    self.id(),
                    format!(
                        "update a contract whose stored `$defs` declare `{}` more than once {}",
                        repeated.key(),
                        repeated.place()
                    ),
                )
                .into(),
            );
        }

        SimpleConsensusValidationResult::new()
    }
}

#[cfg(test)]
mod tests {
    use crate::block::block_info::BlockInfo;
    use crate::consensus::basic::BasicError;
    use crate::consensus::state::state_error::StateError;
    use crate::consensus::ConsensusError;
    use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use crate::data_contract::accessors::v1::DataContractV1Setters;
    use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::DocumentPropertyType;
    use crate::data_contract::errors::DataContractError;
    use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
    use crate::data_contract::schema::DataContractSchemaMethodsV0;
    use crate::data_contract::serialized_version::DataContractInSerializationFormat;
    use crate::data_contract::DataContract;
    use crate::prelude::IdentityNonce;
    use crate::tests::fixtures::get_data_contract_fixture;
    use crate::validation::SimpleConsensusValidationResult;
    use crate::ProtocolError;
    use assert_matches::assert_matches;
    use platform_value::{platform_value, Value};
    use platform_version::version::PlatformVersion;
    use platform_version::TryIntoPlatformVersioned;
    use std::collections::BTreeMap;

    const TYPE_NAME: &str = "t";

    fn text(value: &str) -> Value {
        Value::Text(value.to_string())
    }

    fn string_a() -> Value {
        platform_value!({ "a": { "type": "string", "maxLength": 10, "position": 0 } })
    }

    fn integer_a() -> Value {
        platform_value!({ "a": { "type": "integer", "minimum": 0, "maximum": 100, "position": 0 } })
    }

    /// A document type schema holding `properties` once for each of `properties`, in order.
    fn schema(properties: Vec<Value>) -> Value {
        let mut entries = vec![(text("type"), text("object"))];
        entries.extend(
            properties
                .into_iter()
                .map(|properties| (text("properties"), properties)),
        );
        entries.push((text("additionalProperties"), Value::Bool(false)));
        Value::Map(entries)
    }

    /// The fixture contract with the type `t` of `stored_schema` and the `$defs`
    /// `stored_defs`, placed as a contract read back from state is parsed (without
    /// validation), and its update to `new_schema` and `new_defs`, parsed under full
    /// validation as a block parses the update's contract.
    fn stored_and_updated(
        stored_schema: Value,
        stored_defs: Option<BTreeMap<String, Value>>,
        new_schema: Value,
        new_defs: Option<BTreeMap<String, Value>>,
        platform_version: &PlatformVersion,
    ) -> (DataContract, DataContract) {
        let mut stored = get_data_contract_fixture(
            None,
            IdentityNonce::default(),
            platform_version.protocol_version,
        )
        .data_contract_owned();
        let with_fixture_defs = |contract: &DataContract, defs: Option<BTreeMap<String, Value>>| {
            defs.map(|defs| {
                let mut all = contract.schema_defs().cloned().unwrap_or_default();
                all.extend(defs);
                all
            })
        };
        if let Some(defs) = with_fixture_defs(&stored, stored_defs) {
            stored
                .set_schema_defs(Some(defs), false, &mut Vec::new(), platform_version)
                .expect("expected the stored $defs to be placed");
        }
        stored
            .set_document_schema(
                TYPE_NAME,
                stored_schema,
                false,
                &mut Vec::new(),
                platform_version,
            )
            .expect("expected the stored schema to load");

        let mut updated = stored.clone();
        updated.set_version(stored.version() + 1);
        if let Some(defs) = with_fixture_defs(&updated, new_defs) {
            updated
                .set_schema_defs(Some(defs), false, &mut Vec::new(), platform_version)
                .expect("expected the new $defs to be placed");
        }
        updated
            .set_document_schema(
                TYPE_NAME,
                new_schema,
                true,
                &mut Vec::new(),
                platform_version,
            )
            .expect("expected the new schema to register");
        (stored, updated)
    }

    fn parsed_type_of(contract: &DataContract, path: &str) -> DocumentPropertyType {
        contract
            .document_type_for_name(TYPE_NAME)
            .expect("expected the type")
            .flattened_properties()
            .get(path)
            .expect("expected the property")
            .property_type
            .clone()
    }

    fn assert_update_refused(stored: &DataContract, updated: &DataContract, key: &str) {
        let result = stored
            .validate_update(updated, &BlockInfo::default(), PlatformVersion::latest())
            .expect("expected the update to be judged");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::DocumentTypeUpdateError(e))]
                if e.additional_message().contains(&format!("declares `{key}` more than once"))
        );
    }

    /// The stored type reads one entry of a repeated root `properties`, the update keeps the
    /// other: whichever order, the update is refused, so the parsed type of `a` stays as it
    /// was stored.
    #[test]
    fn should_refuse_an_update_of_a_stored_schema_repeating_root_properties() {
        let platform_version = PlatformVersion::latest();
        for (stored_schema, new_properties) in [
            (schema(vec![string_a(), integer_a()]), integer_a()),
            (schema(vec![integer_a(), string_a()]), string_a()),
        ] {
            let (stored, updated) = stored_and_updated(
                stored_schema,
                None,
                schema(vec![new_properties]),
                None,
                platform_version,
            );
            assert_ne!(
                std::mem::discriminant(&parsed_type_of(&stored, "a")),
                std::mem::discriminant(&parsed_type_of(&updated, "a")),
            );
            assert_update_refused(&stored, &updated, "properties");
        }
    }

    /// The same for a repeated `properties` of a nested object.
    #[test]
    fn should_refuse_an_update_of_a_stored_schema_repeating_nested_properties() {
        let platform_version = PlatformVersion::latest();
        let note = |properties: Vec<Value>| {
            let mut entries = vec![
                (text("type"), text("object")),
                (text("position"), Value::U64(0)),
            ];
            entries.extend(
                properties
                    .into_iter()
                    .map(|properties| (text("properties"), properties)),
            );
            entries.push((text("additionalProperties"), Value::Bool(false)));
            schema(vec![platform_value!({ "note": Value::Map(entries) })])
        };
        let (stored, updated) = stored_and_updated(
            note(vec![string_a(), integer_a()]),
            None,
            note(vec![integer_a()]),
            None,
            platform_version,
        );
        assert_update_refused(&stored, &updated, "properties");
    }

    /// The same for a repeated key of the stored `$defs` a property of the type refers to.
    #[test]
    fn should_refuse_an_update_of_a_stored_definition_repeating_a_key() {
        let platform_version = PlatformVersion::latest();
        let word = |properties: Vec<Value>| {
            let mut entries = vec![(text("type"), text("object"))];
            entries.extend(
                properties
                    .into_iter()
                    .map(|properties| (text("properties"), properties)),
            );
            entries.push((text("additionalProperties"), Value::Bool(false)));
            BTreeMap::from([("word".to_string(), Value::Map(entries))])
        };
        let referring = schema(vec![
            platform_value!({ "w": { "$ref": "#/$defs/word", "position": 0 } }),
        ]);
        let (stored, updated) = stored_and_updated(
            referring.clone(),
            Some(word(vec![string_a(), integer_a()])),
            referring,
            Some(word(vec![integer_a()])),
            platform_version,
        );
        let result = stored
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::DataContractUpdateActionNotAllowedError(e))]
                if e.action().contains("`$defs` declare `properties` more than once at `$defs.word`")
        );
    }

    /// The stored `$defs` are read once, whatever the number of document types, and a
    /// type's own schema is reported before them.
    #[test]
    fn should_report_a_stored_schema_repeating_a_key_before_the_stored_definitions() {
        let platform_version = PlatformVersion::latest();
        let word = BTreeMap::from([(
            "word".to_string(),
            Value::Map(vec![
                (text("type"), text("string")),
                (text("type"), text("string")),
            ]),
        )]);
        let (stored, updated) = stored_and_updated(
            schema(vec![string_a(), string_a()]),
            Some(word),
            schema(vec![string_a()]),
            Some(BTreeMap::from([(
                "word".to_string(),
                platform_value!({ "type": "string" }),
            )])),
            platform_version,
        );
        assert_update_refused(&stored, &updated, "properties");
    }

    /// An update of a contract whose stored schema names each key once is judged as before.
    #[test]
    fn should_admit_an_update_of_a_stored_schema_naming_each_key_once() {
        let platform_version = PlatformVersion::latest();
        let (stored, updated) = stored_and_updated(
            schema(vec![string_a()]),
            None,
            schema(vec![string_a()]),
            None,
            platform_version,
        );
        let result = stored
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// The rule starts with protocol version 15: before it, an update of a contract whose
    /// stored schema names a key twice is judged by the rules of generation 1 alone.
    #[test]
    fn should_refuse_an_update_of_a_stored_schema_repeating_a_key_from_protocol_version_15() {
        for (platform_version, refused) in [
            (
                PlatformVersion::get(14).expect("protocol version 14"),
                false,
            ),
            (PlatformVersion::latest(), true),
        ] {
            let (stored, updated) = stored_and_updated(
                schema(vec![string_a(), string_a()]),
                None,
                schema(vec![string_a()]),
                None,
                platform_version,
            );
            let result = stored
                .validate_update(&updated, &BlockInfo::default(), platform_version)
                .expect("expected the update to be judged");
            assert_eq!(!result.is_valid(), refused, "{:?}", result.errors);
        }
    }

    /// A definition whose member is required from an earlier contract version, through the
    /// `required` beside a `$ref`, may be taken by a document type an update adds: no stored
    /// document holds the new type, and the member is stored with a presence byte whatever
    /// version it names.
    #[test]
    fn should_admit_a_new_document_type_taking_a_definition_whose_member_is_required_from_an_earlier_version(
    ) {
        let platform_version = PlatformVersion::latest();
        let definition = BTreeMap::from([(
            "m".to_string(),
            platform_value!({
                "type": "object",
                "properties": {
                    "y": { "type": "boolean", "position": 0 },
                    "x": { "type": "boolean", "position": 1, "requiredSince": 1 },
                },
                "additionalProperties": false,
            }),
        )]);
        let referencing = platform_value!({
            "type": "object",
            "properties": {
                "meta": { "$ref": "#/$defs/m", "position": 0, "required": ["y", "x"] },
            },
            "additionalProperties": false,
        });
        let (stored, mut updated) = stored_and_updated(
            referencing.clone(),
            Some(definition.clone()),
            referencing.clone(),
            Some(definition),
            platform_version,
        );
        updated
            .set_document_schema(
                "other",
                referencing,
                true,
                &mut Vec::new(),
                platform_version,
            )
            .expect("expected the new type to register");
        let result = stored
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// The bound on `requiredSince` (no annotation, on a property or an object's member, past
    /// the contract's version) is held where a contract is built from its serialized form, the
    /// form an update transition carries. A schema setter does not hold it, so a client may set a
    /// schema before bumping the version it updates the contract to.
    #[test]
    fn should_refuse_a_contract_whose_member_is_required_from_a_later_version_where_it_is_read() {
        let platform_version = PlatformVersion::latest();
        let stored = get_data_contract_fixture(
            None,
            IdentityNonce::default(),
            platform_version.protocol_version,
        )
        .data_contract_owned();
        let new_type = |required_since: u32| {
            platform_value!({
                "type": "object",
                "properties": {
                    "meta": {
                        "type": "object",
                        "position": 0,
                        "properties": {
                            "x": { "type": "boolean", "position": 0, "requiredSince": required_since },
                        },
                        "required": ["x"],
                        "additionalProperties": false,
                    },
                },
                "additionalProperties": false,
            })
        };
        let read = |required_since: u32| {
            let mut updated = stored.clone();
            updated
                .set_document_schema(
                    "other",
                    new_type(required_since),
                    true,
                    &mut Vec::new(),
                    platform_version,
                )
                .expect("a schema setter does not hold the bound");
            updated.set_version(stored.version() + 1);
            let carried: DataContractInSerializationFormat = updated
                .try_into_platform_versioned(platform_version)
                .expect("expected the serialized form");
            DataContract::try_from_platform_versioned(carried, true, &mut vec![], platform_version)
        };

        assert_matches!(
            read(3),
            Err(ProtocolError::ConsensusError(error)) if matches!(
                error.as_ref(),
                ConsensusError::BasicError(
                    BasicError::DataContractInvalidRequiredFieldsUpdateError(e)
                ) if e.details().contains("meta.x") && e.details().contains("requiredSince 3")
            )
        );
        let updated = read(2).expect("expected the update's contract to be read");
        let result = stored
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// A definition's member listed in the `required` beside a `$ref` may not gain
    /// `requiredSince` when only the definition changes: the member would then be stored with a
    /// presence byte the documents stored before do not hold. The document types are compared
    /// first and refuse it (10276); the contract's `$defs` check, after them, refuses it too
    /// (10213).
    #[test]
    fn should_refuse_a_definition_member_listed_beside_a_ref_gaining_required_since() {
        let platform_version = PlatformVersion::latest();
        let definition = |y: Value| {
            BTreeMap::from([(
                "m".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": {
                        "y": y,
                        "z": { "type": "boolean", "position": 1 },
                    },
                    "additionalProperties": false,
                }),
            )])
        };
        let referencing = platform_value!({
            "type": "object",
            "properties": {
                "meta": { "$ref": "#/$defs/m", "position": 0, "required": ["y"] },
            },
            "additionalProperties": false,
        });
        let (stored, updated) = stored_and_updated(
            referencing.clone(),
            Some(definition(
                platform_value!({ "type": "boolean", "position": 0 }),
            )),
            referencing,
            Some(definition(
                platform_value!({ "type": "boolean", "position": 0, "requiredSince": 2 }),
            )),
            platform_version,
        );
        let result = stored
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::DataContractInvalidRequiredFieldsUpdateError(e)
            )] if e.details().contains("meta.y") && e.details().contains("presence byte")
        );
    }

    /// A type whose only property is the object `meta`, holding `members` in the map order given.
    fn meta_type(members: Vec<(&str, u64)>) -> Value {
        let members = members
            .into_iter()
            .map(|(name, position)| {
                (
                    text(name),
                    platform_value!({ "type": "string", "maxLength": 10, "position": position }),
                )
            })
            .collect();
        platform_value!({
            "type": "object",
            "properties": {
                "meta": {
                    "type": "object",
                    "position": 0,
                    "properties": Value::Map(members),
                    "additionalProperties": false,
                },
            },
            "additionalProperties": false,
        })
    }

    fn judge(stored: Value, updated: Value) -> SimpleConsensusValidationResult {
        let platform_version = PlatformVersion::latest();
        let (stored, updated) = stored_and_updated(stored, None, updated, None, platform_version);
        stored
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged")
    }

    /// An object a contract stored before protocol version 15 may list its members out of
    /// position order; it is stored in that order, and stays updatable: a member it gains comes
    /// after its existing ones in its map and in position order, so documents stored before read
    /// it as absent.
    #[test]
    fn should_keep_an_object_listed_out_of_position_order_updatable() {
        let stored = meta_type(vec![("slug", 2), ("title", 0), ("description", 1)]);
        for (case, updated) in [
            ("unchanged", stored.clone()),
            (
                "a member after the existing ones in both orders",
                meta_type(vec![
                    ("slug", 2),
                    ("title", 0),
                    ("description", 1),
                    ("layout", 3),
                ]),
            ),
        ] {
            let result = judge(stored.clone(), updated);
            assert!(result.is_valid(), "{case}: {:?}", result.errors);
        }

        // An object starting at position 1 leaves position 0 free
        let records = meta_type(vec![("identity", 1)]);
        let result = judge(records, meta_type(vec![("identity", 1), ("contract", 0)]));
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::DocumentTypeUpdateError(e))]
                if e.additional_message().contains("'contract'")
                    && e.additional_message().contains("next free position")
        );
    }

    /// An object, a document type or a `$defs` definition an update adds lists its members in
    /// position order, as a contract's objects must at registration.
    #[test]
    fn should_hold_what_an_update_adds_to_position_order() {
        let listed_out_of_order = |result: SimpleConsensusValidationResult, case: &str| {
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(details)
                    ))] if details.contains("consecutive positions")
                ),
                "{case}: {:?}",
                result.errors
            );
        };

        let stored = platform_value!({
            "type": "object",
            "properties": { "a": { "type": "string", "maxLength": 10, "position": 0 } },
            "additionalProperties": false,
        });
        let with_meta = |members: Vec<(&str, u64)>| {
            let members: Vec<(Value, Value)> = members
                .into_iter()
                .map(|(name, position)| {
                    (
                        text(name),
                        platform_value!({ "type": "string", "maxLength": 10, "position": position }),
                    )
                })
                .collect();
            platform_value!({
                "type": "object",
                "properties": {
                    "a": { "type": "string", "maxLength": 10, "position": 0 },
                    "meta": {
                        "type": "object",
                        "position": 1,
                        "properties": Value::Map(members),
                        "additionalProperties": false,
                    },
                },
                "additionalProperties": false,
            })
        };
        let result = judge(stored.clone(), with_meta(vec![("x", 0), ("y", 1)]));
        assert!(
            result.is_valid(),
            "an added object in position order: {:?}",
            result.errors
        );
        listed_out_of_order(
            judge(stored.clone(), with_meta(vec![("y", 1), ("x", 0)])),
            "an added object out of position order",
        );

        let platform_version = PlatformVersion::latest();
        let (stored_contract, mut updated) =
            stored_and_updated(stored.clone(), None, stored.clone(), None, platform_version);
        updated
            .set_document_schema(
                "other",
                meta_type(vec![("y", 1), ("x", 0)]),
                false,
                &mut Vec::new(),
                platform_version,
            )
            .expect("expected the new type to be set");
        listed_out_of_order(
            stored_contract
                .validate_update(&updated, &BlockInfo::default(), platform_version)
                .expect("expected the update to be judged"),
            "a new document type with an object out of position order",
        );

        let definition = |members: Vec<(&str, u64)>| {
            let members = members
                .into_iter()
                .map(|(name, position)| {
                    (
                        text(name),
                        platform_value!({ "type": "string", "maxLength": 10, "position": position }),
                    )
                })
                .collect();
            BTreeMap::from([(
                "d".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": Value::Map(members),
                    "additionalProperties": false,
                }),
            )])
        };
        let (stored_contract, updated) = stored_and_updated(
            stored.clone(),
            None,
            stored.clone(),
            Some(definition(vec![("y", 1), ("x", 0)])),
            platform_version,
        );
        listed_out_of_order(
            stored_contract
                .validate_update(&updated, &BlockInfo::default(), platform_version)
                .expect("expected the update to be judged"),
            "a new definition out of position order",
        );
    }

    /// A type whose only property is the object `meta`, its members given in map order with the
    /// `position` value each writes.
    fn meta_type_with(members: Vec<(&str, Value)>) -> Value {
        let members = members
            .into_iter()
            .map(|(name, position)| {
                (
                    text(name),
                    platform_value!({ "type": "string", "maxLength": 10, "position": position }),
                )
            })
            .collect();
        platform_value!({
            "type": "object",
            "properties": {
                "meta": {
                    "type": "object",
                    "position": 0,
                    "properties": Value::Map(members),
                    "additionalProperties": false,
                },
            },
            "additionalProperties": false,
        })
    }

    /// A contract registered before protocol version 15 may hold an object whose positions have
    /// a gap, a repeat or a value that is not an integer. Its members are stored in map order,
    /// which no position decides, so the contract stays updatable: an unchanged object is not
    /// judged by the positions a new object is held to.
    #[test]
    fn should_keep_a_contract_stored_with_irregular_member_positions_updatable() {
        for (case, members) in [
            ("a gap", vec![("a", Value::U64(0)), ("b", Value::U64(2))]),
            ("a repeat", vec![("a", Value::U64(1)), ("b", Value::U64(1))]),
            (
                "a float",
                vec![("a", Value::U64(0)), ("b", Value::Float(1.0))],
            ),
        ] {
            let schema = meta_type_with(members);
            let result = judge(schema.clone(), schema);
            assert!(result.is_valid(), "{case}: {:?}", result.errors);
        }
    }

    /// An object a contract stored out of position order keeps its order and gains members at
    /// its next free positions, as DPNS `records`, which starts at 1, does.
    #[test]
    fn should_let_an_object_starting_above_0_gain_its_next_position() {
        let result = judge(
            meta_type(vec![("identity", 1)]),
            meta_type(vec![("identity", 1), ("contract", 2)]),
        );
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// A `$ref` an update adds takes its members from a `$defs` definition listed in position
    /// order: one into the type's own properties, or into a definition stored out of position
    /// order, would store a new property's members in another order than their positions.
    #[test]
    fn should_hold_a_ref_an_update_adds_to_a_definition_in_position_order() {
        let platform_version = PlatformVersion::latest();
        let out_of_order_definition = || {
            BTreeMap::from([(
                "m".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": {
                        "b": { "type": "string", "maxLength": 10, "position": 1 },
                        "a": { "type": "string", "maxLength": 10, "position": 0 },
                    },
                    "additionalProperties": false,
                }),
            )])
        };
        let stored = meta_type(vec![("b", 1), ("a", 0)]);
        let with_copy = |reference: &str| {
            let mut schema = stored.clone();
            let Value::Map(root) = &mut schema else {
                panic!("expected a map");
            };
            for (key, value) in root.iter_mut() {
                if key.as_text() == Some("properties") {
                    let Value::Map(properties) = value else {
                        panic!("expected a map");
                    };
                    properties.push((
                        text("copy"),
                        platform_value!({ "$ref": reference, "position": 1 }),
                    ));
                }
            }
            schema
        };
        for (case, reference, fragment) in [
            (
                "a $ref into the type's own properties",
                "#/properties/meta",
                "points into its `$defs`",
            ),
            (
                "a $ref to a definition stored out of position order",
                "#/$defs/m",
                "consecutive positions",
            ),
        ] {
            let (stored_contract, updated) = stored_and_updated(
                stored.clone(),
                Some(out_of_order_definition()),
                with_copy(reference),
                Some(out_of_order_definition()),
                platform_version,
            );
            let result = stored_contract
                .validate_update(&updated, &BlockInfo::default(), platform_version)
                .expect("expected the update to be judged");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(details)
                    ))] if details.contains(fragment)
                ),
                "{case}: {:?}",
                result.errors
            );
        }
    }

    /// A `$defs` definition keeps the order of its members, which no stored document may show:
    /// a type an update adds would store them in it. A member it gains comes after its existing
    /// ones in both orders. Both refusals name the definition
    /// (`DataContractUpdateActionNotAllowedError`).
    #[test]
    fn should_hold_a_definition_to_its_member_order_whether_a_type_references_it_or_not() {
        let platform_version = PlatformVersion::latest();
        let definition = |members: Vec<(&str, u64)>| {
            let members = members
                .into_iter()
                .map(|(name, position)| {
                    (
                        text(name),
                        platform_value!({ "type": "string", "maxLength": 10, "position": position }),
                    )
                })
                .collect();
            BTreeMap::from([(
                "m".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": Value::Map(members),
                    "additionalProperties": false,
                }),
            )])
        };
        let unreferencing = meta_type(vec![("x", 0)]);
        for (case, stored_definition, new_definition, fragment) in [
            (
                "an unreferenced definition whose members are reordered",
                definition(vec![("a", 0), ("b", 1)]),
                definition(vec![("b", 1), ("a", 0)]),
                "another order",
            ),
            (
                "a definition gaining a member below its existing positions",
                definition(vec![("z", 1)]),
                definition(vec![("z", 1), ("x", 0)]),
                "'x'",
            ),
        ] {
            let (stored_contract, updated) = stored_and_updated(
                unreferencing.clone(),
                Some(stored_definition),
                unreferencing.clone(),
                Some(new_definition),
                platform_version,
            );
            let result = stored_contract
                .validate_update(&updated, &BlockInfo::default(), platform_version)
                .expect("expected the update to be judged");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::StateError(
                        StateError::DataContractUpdateActionNotAllowedError(e)
                    )] if e.action().contains("$defs") && e.action().contains(fragment)
                ),
                "{case}: {:?}",
                result.errors
            );
        }
    }

    /// An object an existing object gains is held to consecutive positions, as one a type gains
    /// is; a definition a type references, reordered or gaining a member at another position than
    /// its next free one, is refused through that type.
    #[test]
    fn should_hold_an_object_an_existing_object_gains_and_a_referenced_definition() {
        let stored = platform_value!({
            "type": "object",
            "properties": {
                "meta": {
                    "type": "object",
                    "position": 0,
                    "properties": { "a": { "type": "string", "maxLength": 10, "position": 0 } },
                    "additionalProperties": false,
                },
            },
            "additionalProperties": false,
        });
        let updated = platform_value!({
            "type": "object",
            "properties": {
                "meta": {
                    "type": "object",
                    "position": 0,
                    "properties": {
                        "a": { "type": "string", "maxLength": 10, "position": 0 },
                        "inner": {
                            "type": "object",
                            "position": 1,
                            "properties": {
                                "q": { "type": "string", "maxLength": 10, "position": 1 },
                                "p": { "type": "string", "maxLength": 10, "position": 0 },
                            },
                            "additionalProperties": false,
                        },
                    },
                    "additionalProperties": false,
                },
            },
            "additionalProperties": false,
        });
        let result = judge(stored, updated);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(details)
                ))] if details.contains("'meta.inner'")
            ),
            "{:?}",
            result.errors
        );

        let platform_version = PlatformVersion::latest();
        let definition = |members: Vec<(&str, u64)>| {
            let members = members
                .into_iter()
                .map(|(name, position)| {
                    (
                        text(name),
                        platform_value!({ "type": "string", "maxLength": 10, "position": position }),
                    )
                })
                .collect();
            BTreeMap::from([(
                "m".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": Value::Map(members),
                    "additionalProperties": false,
                }),
            )])
        };
        let referencing = platform_value!({
            "type": "object",
            "properties": { "p": { "$ref": "#/$defs/m", "position": 0 } },
            "additionalProperties": false,
        });
        for (case, new_definition) in [
            ("reordered", definition(vec![("b", 1), ("a", 0)])),
            (
                "gaining a member at another position",
                definition(vec![("a", 0), ("b", 1), ("c", 5)]),
            ),
        ] {
            let (stored_contract, updated) = stored_and_updated(
                referencing.clone(),
                Some(definition(vec![("a", 0), ("b", 1)])),
                referencing.clone(),
                Some(new_definition),
                platform_version,
            );
            let result = stored_contract
                .validate_update(&updated, &BlockInfo::default(), platform_version)
                .expect("expected the update to be judged");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::StateError(
                        StateError::DocumentTypeUpdateError(_)
                    )]
                ),
                "{case}: {:?}",
                result.errors
            );
        }
    }

    fn string_at(position: u64) -> Value {
        platform_value!({ "type": "string", "maxLength": 10, "position": position })
    }

    fn object_of(members: Vec<(&str, Value)>) -> Value {
        let members = members
            .into_iter()
            .map(|(name, member)| (text(name), member))
            .collect();
        platform_value!({
            "type": "object",
            "properties": Value::Map(members),
            "additionalProperties": false,
        })
    }

    fn with_position(mut schema: Value, position: u64) -> Value {
        schema
            .insert("position".to_string(), Value::U64(position))
            .expect("expected a map");
        schema
    }

    fn type_with(properties: Vec<(&str, Value)>) -> Value {
        let mut schema = object_of(properties);
        schema
            .insert("required".to_string(), Value::Array(vec![]))
            .expect("expected a map");
        schema
    }

    /// An object a type takes through a `$ref` it keeps is held to the rule of an object the
    /// contract has (a member it gains takes its next free position) wherever it sits: beneath a
    /// schema the definitions walk does not enter (the `properties` written on a scalar), or in
    /// the type's own schema, which a pointer a contract registered before protocol version 15
    /// may name. Protocol version 14 does not judge positions.
    #[test]
    fn should_hold_the_object_a_kept_ref_points_at_to_its_next_free_position() {
        let scalar_holding = |inner: Value| {
            platform_value!({
                "type": "string",
                "maxLength": 5,
                "properties": { "inner": with_position(inner, 0) },
            })
        };
        let stored_inner = object_of(vec![("a", string_at(0))]);
        let new_inner = object_of(vec![("a", string_at(0)), ("c", string_at(5))]);
        let in_definitions = |inner: Value| {
            (
                type_with(vec![(
                    "p",
                    platform_value!({ "$ref": "#/$defs/s/properties/inner", "position": 0 }),
                )]),
                Some(BTreeMap::from([("s".to_string(), scalar_holding(inner))])),
            )
        };
        let in_the_type = |inner: Value| {
            (
                type_with(vec![
                    ("s", with_position(scalar_holding(inner), 0)),
                    (
                        "p",
                        platform_value!({
                            "$ref": "#/properties/s/properties/inner",
                            "position": 1,
                        }),
                    ),
                ]),
                None,
            )
        };
        for (case, (stored_schema, stored_definitions), (new_schema, new_definitions)) in [
            (
                "a pointer into $defs",
                in_definitions(stored_inner.clone()),
                in_definitions(new_inner.clone()),
            ),
            (
                "a pointer into the type's schema",
                in_the_type(stored_inner.clone()),
                in_the_type(new_inner.clone()),
            ),
        ] {
            for platform_version in [
                PlatformVersion::get(14).expect("expected protocol version 14"),
                PlatformVersion::latest(),
            ] {
                let (stored, updated) = stored_and_updated(
                    stored_schema.clone(),
                    stored_definitions.clone(),
                    new_schema.clone(),
                    new_definitions.clone(),
                    platform_version,
                );
                let result = stored
                    .validate_update(&updated, &BlockInfo::default(), platform_version)
                    .expect("expected the update to be judged");
                if platform_version.protocol_version < 15 {
                    assert!(result.is_valid(), "{case}: {:?}", result.errors);
                    continue;
                }
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::StateError(StateError::DocumentTypeUpdateError(e))]
                            if e.additional_message().contains("next free position, 1")
                    ),
                    "{case}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// A document type an update adds holds no stored document, and is held as every object an
    /// update adds is: each `required` list the validator reads for an object (its own, an
    /// inline object's, the one beside a `$ref`, the definition's, and those of the entries
    /// written beside a `$ref`, read together with the definition's member) names only members
    /// the object has, none a schema written for it with `additionalProperties: false` does not
    /// declare, and no more than the least `maxProperties` lets it hold; the type's own names
    /// only its properties, the system timestamps the validator leaves out aside; and each member
    /// is required exactly when a list names it, so the parser reading a required name of an
    /// enclosing property as naming a member (`meta_y` naming `meta.y`) is refused. Protocol
    /// version 14 judges none of it.
    #[test]
    fn should_hold_the_required_lists_of_a_document_type_an_update_adds() {
        let stored = type_with(vec![("q", string_at(0))]);
        let boolean_at =
            |position: u64| platform_value!({ "type": "boolean", "position": position });
        let definitions = BTreeMap::from([
            ("m".to_string(), object_of(vec![("y", boolean_at(0))])),
            (
                "n".to_string(),
                object_of(vec![(
                    "inner",
                    with_position(object_of(vec![("p", boolean_at(0))]), 0),
                )]),
            ),
            (
                "r".to_string(),
                object_of(vec![(
                    "inner",
                    platform_value!({
                        "type": "object",
                        "position": 0,
                        "properties": { "p": boolean_at(0) },
                        "required": ["p"],
                        "additionalProperties": false,
                    }),
                )]),
            ),
        ]);
        for (case, added, refused) in [
            (
                "an inline object requiring a name it does not have",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta": {
                            "type": "object",
                            "position": 0,
                            "properties": { "y": boolean_at(0) },
                            "required": ["w"],
                            "additionalProperties": false,
                        },
                    },
                    "additionalProperties": false,
                }),
                Some("'w'"),
            ),
            (
                "an inline object requiring more members than its maxProperties",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta": {
                            "type": "object",
                            "position": 0,
                            "properties": { "y": boolean_at(0), "z": boolean_at(1) },
                            "required": ["y", "z"],
                            "maxProperties": 1,
                            "additionalProperties": false,
                        },
                    },
                    "additionalProperties": false,
                }),
                Some("maxProperties"),
            ),
            (
                "an optional member the parser reads as required through an enclosing name",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta_y": string_at(0),
                        "meta": {
                            "type": "object",
                            "position": 1,
                            "properties": { "y": boolean_at(0) },
                            "additionalProperties": false,
                        },
                    },
                    "required": ["meta_y"],
                    "additionalProperties": false,
                }),
                Some("'meta.y'"),
            ),
            (
                "the type requiring more properties than its maxProperties",
                platform_value!({
                    "type": "object",
                    "properties": { "a": string_at(0), "b": string_at(1) },
                    "required": ["a", "b"],
                    "maxProperties": 1,
                    "additionalProperties": false,
                }),
                Some("maxProperties"),
            ),
            (
                "the type requiring a system timestamp and as many properties as its maxProperties",
                platform_value!({
                    "type": "object",
                    "properties": { "a": string_at(0), "b": string_at(1) },
                    "required": ["$createdAt", "a"],
                    "maxProperties": 1,
                    "additionalProperties": false,
                }),
                None,
            ),
            (
                "the type requiring a name that is not one of its properties",
                platform_value!({
                    "type": "object",
                    "properties": { "a": string_at(0) },
                    "required": ["a", "zzz"],
                    "additionalProperties": false,
                }),
                Some("'zzz'"),
            ),
            (
                "a $ref requiring a name its definition does not have",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta": { "$ref": "#/$defs/m", "position": 0, "required": ["typo"] },
                    },
                    "additionalProperties": false,
                }),
                Some("'typo'"),
            ),
            (
                "an entry beside a $ref requiring a name its definition's member does not have",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta": {
                            "$ref": "#/$defs/n",
                            "position": 0,
                            "required": ["inner"],
                            "properties": {
                                "inner": {
                                    "type": "object",
                                    "properties": { "p": { "type": "boolean" } },
                                    "required": ["zzz"],
                                    "additionalProperties": false,
                                },
                            },
                        },
                    },
                    "additionalProperties": false,
                }),
                Some("'zzz'"),
            ),
            (
                "an entry beside a $ref letting its definition's member hold fewer members than \
                 it requires",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta": {
                            "$ref": "#/$defs/r",
                            "position": 0,
                            "properties": {
                                "inner": {
                                    "type": "object",
                                    "properties": { "p": { "type": "boolean", "position": 0 } },
                                    "maxProperties": 0,
                                    "additionalProperties": false,
                                },
                            },
                        },
                    },
                    "additionalProperties": false,
                }),
                Some("maxProperties"),
            ),
            (
                "a $ref closed to members its own properties do not declare, requiring one",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta": {
                            "$ref": "#/$defs/m",
                            "position": 0,
                            "required": ["y"],
                            "additionalProperties": false,
                        },
                    },
                    "additionalProperties": false,
                }),
                Some("additionalProperties false"),
            ),
            (
                "the type requiring a system property it does not declare",
                platform_value!({
                    "type": "object",
                    "properties": { "a": string_at(0) },
                    "required": ["$ownerId", "a"],
                    "additionalProperties": false,
                }),
                Some("'$ownerId'"),
            ),
            (
                "a $ref requiring a member of its definition",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "meta": { "$ref": "#/$defs/m", "position": 0, "required": ["y"] },
                    },
                    "additionalProperties": false,
                }),
                None,
            ),
        ] {
            for platform_version in [
                PlatformVersion::get(14).expect("expected protocol version 14"),
                PlatformVersion::latest(),
            ] {
                let (stored_contract, mut updated) = stored_and_updated(
                    stored.clone(),
                    Some(definitions.clone()),
                    stored.clone(),
                    Some(definitions.clone()),
                    platform_version,
                );
                updated
                    .set_document_schema(
                        "added",
                        added.clone(),
                        false,
                        &mut Vec::new(),
                        platform_version,
                    )
                    .expect("expected the new type to be set");
                let result = stored_contract
                    .validate_update(&updated, &BlockInfo::default(), platform_version)
                    .expect("expected the update to be judged");
                match refused.filter(|_| platform_version.protocol_version >= 15) {
                    None => assert!(
                        result.is_valid(),
                        "{case} at protocol version {}: {:?}",
                        platform_version.protocol_version,
                        result.errors
                    ),
                    Some(fragment) => assert!(
                        matches!(
                            result.errors.as_slice(),
                            [ConsensusError::BasicError(
                                BasicError::DataContractInvalidRequiredFieldsUpdateError(e)
                            )] if e.details().contains(fragment)
                        ),
                        "{case}: {:?}",
                        result.errors
                    ),
                }
            }
        }
    }

    /// What an update gains in a document type the contract has is held as a type it adds is,
    /// through the contract's dispatcher: a `$ref` it adds names in the list beside it only
    /// members of its definition. Protocol version 14 judges none of it.
    #[test]
    fn should_hold_what_an_update_gains_in_a_type_the_contract_has() {
        let definitions = BTreeMap::from([(
            "m".to_string(),
            object_of(vec![(
                "y",
                platform_value!({ "type": "boolean", "position": 0 }),
            )]),
        )]);
        let stored = type_with(vec![("a", string_at(0))]);
        let gaining = |beside: Value| {
            type_with(vec![
                ("a", string_at(0)),
                (
                    "meta",
                    platform_value!({ "$ref": "#/$defs/m", "position": 1, "required": beside }),
                ),
            ])
        };
        for (case, beside, refused) in [
            (
                "a name its definition does not have",
                platform_value!(["typo"]),
                Some("'typo'"),
            ),
            ("a member of its definition", platform_value!(["y"]), None),
        ] {
            for platform_version in [
                PlatformVersion::get(14).expect("expected protocol version 14"),
                PlatformVersion::latest(),
            ] {
                let (stored_contract, updated) = stored_and_updated(
                    stored.clone(),
                    Some(definitions.clone()),
                    gaining(beside.clone()),
                    Some(definitions.clone()),
                    platform_version,
                );
                let result = stored_contract
                    .validate_update(&updated, &BlockInfo::default(), platform_version)
                    .expect("expected the update to be judged");
                match refused.filter(|_| platform_version.protocol_version >= 15) {
                    None => assert!(
                        result.is_valid(),
                        "{case} at protocol version {}: {:?}",
                        platform_version.protocol_version,
                        result.errors
                    ),
                    Some(fragment) => assert!(
                        matches!(
                            result.errors.as_slice(),
                            [ConsensusError::BasicError(
                                BasicError::DataContractInvalidRequiredFieldsUpdateError(e)
                            )] if e.details().contains(fragment)
                        ),
                        "{case}: {:?}",
                        result.errors
                    ),
                }
            }
        }
    }

    /// A `$ref` only the validator reads, written in an entry beside another `$ref`, is
    /// resolved as the validator resolves it, a number in its pointer indexing an array: the
    /// lists of the schema it reaches are held to the members the type parses, as every other
    /// list the validator reads for the object.
    #[test]
    fn should_read_a_ref_only_the_validator_reads_as_the_validator_resolves_it() {
        let platform_version = PlatformVersion::latest();
        let boolean_at =
            |position: u64| platform_value!({ "type": "boolean", "position": position });
        let definitions = BTreeMap::from([
            (
                "n".to_string(),
                object_of(vec![(
                    "inner",
                    with_position(object_of(vec![("p", boolean_at(0))]), 0),
                )]),
            ),
            (
                "shapes".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": { "p": boolean_at(0) },
                    "additionalProperties": false,
                    "enum": [{
                        "type": "object",
                        "properties": { "p": { "type": "boolean" } },
                        "required": ["zzz"],
                        "additionalProperties": false,
                    }],
                }),
            ),
        ]);
        let stored = type_with(vec![("q", string_at(0))]);
        let added = platform_value!({
            "type": "object",
            "properties": {
                "meta": {
                    "$ref": "#/$defs/n",
                    "position": 0,
                    "required": ["inner"],
                    "properties": { "inner": { "$ref": "#/$defs/shapes/enum/0" } },
                },
            },
            "additionalProperties": false,
        });
        let (stored_contract, mut updated) = stored_and_updated(
            stored.clone(),
            Some(definitions.clone()),
            stored,
            Some(definitions),
            platform_version,
        );
        updated
            .set_document_schema("added", added, true, &mut Vec::new(), platform_version)
            .expect("expected the new type to parse under full validation");
        let result = stored_contract
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::DataContractInvalidRequiredFieldsUpdateError(e)
                )] if e.details().contains("'zzz'")
            ),
            "{:?}",
            result.errors
        );
    }

    /// A `$ref` cycle a token-only contract stored before protocol version 15 in its `$defs`
    /// (no document type reads them, so no parse refused it) leaves the contract updatable: an
    /// update at protocol version 15 that keeps the cycle is accepted. A contract with a
    /// document type can hold no such cycle: its parse refuses one.
    #[test]
    fn should_keep_a_contract_updatable_whose_stored_definitions_hold_a_cycle() {
        let cyclic = BTreeMap::from([(
            "loop".to_string(),
            object_of(vec![(
                "next",
                platform_value!({ "$ref": "#/$defs/loop", "position": 0 }),
            )]),
        )]);
        let protocol_version_14 = PlatformVersion::get(14).expect("expected protocol version 14");
        let mut stored = get_data_contract_fixture(
            None,
            IdentityNonce::default(),
            protocol_version_14.protocol_version,
        )
        .data_contract_owned();
        stored.set_tokens(BTreeMap::from([(
            0,
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
        )]));
        stored
            .set_document_schemas(
                BTreeMap::new(),
                None,
                true,
                &mut Vec::new(),
                protocol_version_14,
            )
            .expect("expected a token-only contract to register at 14");
        stored
            .set_schema_defs(Some(cyclic), true, &mut Vec::new(), protocol_version_14)
            .expect("expected a token-only contract holding the cycle to register at 14");
        assert!(stored.document_types().is_empty());
        assert!(stored
            .schema_defs()
            .is_some_and(|definitions| definitions.contains_key("loop")));
        let mut updated = stored.clone();
        updated.set_version(stored.version() + 1);
        let result = stored
            .validate_update(&updated, &BlockInfo::default(), PlatformVersion::latest())
            .expect("expected the update to be judged");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// A token-only contract whose `$defs` hold `definitions`, stored as the parse of protocol
    /// version `platform_version` stores one, without the registration checks: no document
    /// type, so no parse reads the `$defs`.
    fn token_only_contract(
        definitions: BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut contract = get_data_contract_fixture(
            None,
            IdentityNonce::default(),
            platform_version.protocol_version,
        )
        .data_contract_owned();
        contract.set_tokens(BTreeMap::from([(
            0,
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
        )]));
        contract
            .set_document_schemas(
                BTreeMap::new(),
                None,
                true,
                &mut Vec::new(),
                platform_version,
            )
            .expect("expected a token-only contract to register");
        contract
            .set_schema_defs(Some(definitions), true, &mut Vec::new(), platform_version)
            .expect("expected the token-only contract's $defs to register");
        assert!(contract.document_types().is_empty());
        contract
    }

    /// A `$ref` an update adds in a token-only contract's `$defs`, which no parse reads, is
    /// refused when the document type parser can not read what it reaches as a property schema:
    /// it points at nothing, at a keyword's value, or at a map of members. One that reaches a
    /// scalar property's schema is accepted.
    #[test]
    fn should_refuse_a_ref_a_token_only_contract_gains_unless_it_reaches_a_property_schema() {
        let platform_version = PlatformVersion::latest();
        let kept = BTreeMap::from([("kept".to_string(), object_of(vec![("a", string_at(0))]))]);
        let stored = token_only_contract(kept.clone(), platform_version);
        for (case, reference, refused) in [
            ("nothing", "#/$defs/missing", Some("follows it to nothing")),
            (
                "a keyword's value",
                "#/$defs/kept/properties/a/type",
                Some("no property schema"),
            ),
            (
                "a map of members",
                "#/$defs/kept/properties",
                Some("no property schema"),
            ),
            (
                "a scalar property's schema",
                "#/$defs/kept/properties/a",
                None,
            ),
        ] {
            let mut with_reference = kept.clone();
            with_reference.insert(
                "added".to_string(),
                object_of(vec![(
                    "x",
                    platform_value!({ "$ref": reference, "position": 0 }),
                )]),
            );
            let mut updated = stored.clone();
            updated
                .set_schema_defs(
                    Some(with_reference),
                    true,
                    &mut Vec::new(),
                    platform_version,
                )
                .expect("expected the parse to store a token-only contract's $ref");
            updated.set_version(stored.version() + 1);
            let result = stored
                .validate_update(&updated, &BlockInfo::default(), platform_version)
                .expect("expected the update to be judged");
            match refused {
                None => assert!(result.is_valid(), "{case}: {:?}", result.errors),
                Some(fragment) => assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(BasicError::ContractError(
                            DataContractError::InvalidContractStructure(details)
                        ))] if details.contains(reference) && details.contains(fragment)
                    ),
                    "{case}: {:?}",
                    result.errors
                ),
            }
        }
    }

    /// A `$ref` a token-only contract stored pointing at nothing, which an update keeps, reaches
    /// a schema the contract gains once the update writes one there: through `validate_update`,
    /// an object there listed at consecutive positions is accepted, one listed otherwise, or a
    /// value that is no property schema, is refused. The walk of the definitions does not read
    /// the `properties` of the scalar holding the target, so only the `$ref` reaches it.
    #[test]
    fn should_judge_what_a_kept_token_only_ref_stored_pointing_at_nothing_comes_to_reach() {
        let protocol_version_14 = PlatformVersion::get(14).expect("expected protocol version 14");
        let latest = PlatformVersion::latest();
        let definitions = |new_members: Vec<(&str, Value)>| {
            let members = new_members
                .into_iter()
                .map(|(name, member)| (text(name), member))
                .collect();
            BTreeMap::from([
                (
                    // A scalar, whose `properties` the walk of the definitions does not read:
                    // only the `$ref` reaches what an update writes there
                    "holder".to_string(),
                    platform_value!({
                        "type": "string",
                        "maxLength": 1,
                        "properties": Value::Map(members),
                    }),
                ),
                (
                    "user".to_string(),
                    object_of(vec![(
                        "x",
                        platform_value!({
                            "$ref": "#/$defs/holder/properties/new",
                            "position": 0,
                        }),
                    )]),
                ),
            ])
        };
        let stored = token_only_contract(definitions(vec![]), protocol_version_14);
        let boolean_at =
            |position: u64| platform_value!({ "type": "boolean", "position": position });
        for (case, new, refused) in [
            (
                "an object listed at consecutive positions",
                with_position(
                    object_of(vec![("a", boolean_at(0)), ("b", boolean_at(1))]),
                    0,
                ),
                None,
            ),
            (
                "an object listed out of position order",
                with_position(
                    object_of(vec![("b", boolean_at(1)), ("a", boolean_at(0))]),
                    0,
                ),
                Some("'#/$defs/holder/properties/new'"),
            ),
            (
                "a value that is no property schema",
                platform_value!({ "description": "x" }),
                Some("no property schema"),
            ),
        ] {
            let mut updated = stored.clone();
            updated
                .set_schema_defs(
                    Some(definitions(vec![("new", new)])),
                    true,
                    &mut Vec::new(),
                    latest,
                )
                .expect("expected the parse to store a token-only contract's $defs");
            updated.set_version(stored.version() + 1);
            let result = stored
                .validate_update(&updated, &BlockInfo::default(), latest)
                .expect("expected the update to be judged");
            match refused {
                None => assert!(result.is_valid(), "{case}: {:?}", result.errors),
                Some(fragment) => assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(BasicError::ContractError(
                            DataContractError::InvalidContractStructure(details)
                        ))] if details.contains(fragment)
                    ),
                    "{case}: {:?}",
                    result.errors
                ),
            }
        }
    }

    /// A position a contract stored before protocol version 15 that no integer reads (a float
    /// such as 2^64) leaves the object's next free position unknown. The object keeps the rule
    /// of an object stored earlier: its members keep their order and the members an update adds
    /// come after them and follow one another, whatever position the first one takes.
    #[test]
    fn should_keep_an_object_whose_stored_position_no_integer_reads_updatable() {
        let unreadable = platform_value!({
            "type": "string",
            "maxLength": 10,
            "position": 18446744073709551616.0_f64,
        });
        let stored = type_with(vec![(
            "meta",
            with_position(
                object_of(vec![("a", unreadable.clone()), ("b", string_at(3))]),
                0,
            ),
        )]);
        let with_added = |added: Vec<(&str, Value)>| {
            let mut members = vec![("a", unreadable.clone()), ("b", string_at(3))];
            members.extend(added);
            type_with(vec![("meta", with_position(object_of(members), 0))])
        };
        for (case, updated) in [
            ("a member at 7", with_added(vec![("c", string_at(7))])),
            (
                "two members at 7 and 8",
                with_added(vec![("c", string_at(7)), ("d", string_at(8))]),
            ),
        ] {
            let result = judge(stored.clone(), updated);
            assert!(result.is_valid(), "{case}: {:?}", result.errors);
        }
        let result = judge(
            stored,
            with_added(vec![("c", string_at(7)), ("d", string_at(9))]),
        );
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::DocumentTypeUpdateError(_)
                )]
            ),
            "added members leaving a gap: {:?}",
            result.errors
        );
    }
}
