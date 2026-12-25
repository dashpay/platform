//! End-to-end coverage for the integer type names (protocol version 16): a contract whose
//! properties name the integer type they are stored as (`"type": "u8"`) is registered by a
//! signed contract create and read back holding those types; a document may send any integer
//! that fits the type, and is refused, by the document's schema, a value outside its range or
//! a number written with a fraction. A contract that still says `"type": "integer"` is
//! refused where its transition is built, and one carried as a definition saying it is
//! refused by registration. An update keeps an integer property by naming the type it has.
//!
//! At protocol version 15 the same contract says `"type": "integer"` and leaves the type to
//! its bounds: the document's schema knows a whole number and no width.

use super::*;

mod integer_type_name_tests {
    use super::super::reference_test_setup::{
        assert_successful, create_document, process_and_commit,
    };
    use super::*;
    use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::resign_with_contract;
    use crate::platform_types::platform_state::PlatformState;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::BasicError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
    use dpp::data_contract::document_type::DocumentPropertyType;
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey};
    use dpp::platform_value::platform_value;
    use dpp::prelude::DataContract;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
    use dpp::state_transition::StateTransition;
    use simple_signer::signer::SimpleSigner;
    use std::sync::Arc;

    fn version(protocol_version: u32) -> &'static PlatformVersion {
        PlatformVersion::get(protocol_version).expect("expected the protocol version")
    }

    /// A `counter` type of three integers: `small`, a byte; `wide`, a signed 64-bit integer;
    /// and `levels`, a list of up to four unsigned 16-bit integers. Written with the names of
    /// the types (`named`), as a contract of protocol version 16 is, or with `integer` and
    /// the bounds that give the same types, as one of protocol version 15 is.
    fn counter_schema(named: bool) -> Value {
        let integer = |name: &'static str| if named { name } else { "integer" };
        platform_value!({
            "type": "object",
            "properties": {
                "small": { "type": integer("u8"), "minimum": 0, "maximum": 255, "position": 0 },
                "wide": { "type": integer("i64"), "position": 1 },
                "levels": {
                    "type": "array",
                    "items": { "type": integer("u16"), "minimum": 0, "maximum": 65535 },
                    "maxItems": 4,
                    "position": 2
                }
            },
            "required": ["small"],
            "additionalProperties": false
        })
    }

    fn counter_contract_value(contract_id: Identifier, owner_id: Identifier, named: bool) -> Value {
        platform_value!({
            "$formatVersion": "1",
            "id": contract_id,
            "ownerId": owner_id,
            "version": 1,
            "documentSchemas": { "counter": counter_schema(named) }
        })
    }

    struct CounterFixture {
        version: &'static PlatformVersion,
        platform: TempPlatform<MockCoreRPCLike>,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        identity: Identity,
        owner: Identifier,
        /// The contract as the create sent it
        sent: DataContract,
        /// The contract read back from state
        stored: DataContract,
        next_nonce: u64,
        rng: StdRng,
    }

    impl CounterFixture {
        /// The counter contract registered by a signed create at `version`, written as a
        /// contract of that version is.
        async fn at(version: &'static PlatformVersion) -> Self {
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(version.protocol_version)
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) = setup_identity(&mut platform, 981, dash_to_credits!(1));

            let identity_nonce = 1;
            let contract_id =
                DataContract::generate_data_contract_id_v0(identity.id(), identity_nonce);
            let named = version.protocol_version >= 16;
            let sent = DataContract::from_value(
                counter_contract_value(contract_id, identity.id(), named),
                true,
                version,
            )
            .expect("the counter contract parses");
            let create = DataContractCreateTransition::new_from_data_contract(
                sent.clone(),
                identity_nonce,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                &signer,
                version,
                None,
            )
            .await
            .expect("expected the contract create");
            let platform_state = platform.state.load();
            assert_successful(
                &process_and_commit(&platform, &platform_state, &create, version),
                "the counter contract registers",
            );
            let stored = Self::fetch_contract(&platform, contract_id, version);

            Self {
                version,
                platform,
                signer,
                key,
                owner: identity.id(),
                identity,
                sent,
                stored,
                next_nonce: identity_nonce + 1,
                rng: StdRng::seed_from_u64(982),
            }
        }

        fn fetch_contract(
            platform: &TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            version: &PlatformVersion,
        ) -> DataContract {
            platform
                .drive
                .fetch_contract(contract_id.to_buffer(), None, None, None, version)
                .unwrap()
                .expect("the contract is stored")
                .unwrap()
                .contract
                .clone()
        }

        /// The type the stored contract stores `property` of a counter as.
        fn stored_type(&self, property: &str) -> DocumentPropertyType {
            self.stored
                .document_type_for_name("counter")
                .expect("the counter type")
                .properties()[property]
                .property_type
                .clone()
        }

        /// Creates a counter with `properties`, and says how the block took it.
        async fn create(&mut self, properties: &[(&str, Value)]) -> StateTransitionExecutionResult {
            let platform_state: Arc<PlatformState> = self.platform.state.load_full();
            let nonce = self.next_nonce;
            self.next_nonce += 1;
            let (_, result) = create_document(
                &self.platform,
                &platform_state,
                &self.stored,
                "counter",
                properties,
                self.owner,
                &self.key,
                nonce,
                &self.signer,
                &mut self.rng,
                self.version,
            )
            .await;
            result
                .execution_results()
                .first()
                .expect("expected one execution result")
                .clone()
        }

        /// Sends a signed update giving the counter type `schema`.
        async fn update_to(&mut self, schema: Value) -> StateTransitionExecutionResult {
            let mut updated = self.sent.clone();
            updated.set_version(2);
            updated
                .set_document_schema("counter", schema, false, &mut Vec::new(), self.version)
                .expect("the schema is placed");
            let nonce = self.next_nonce;
            self.next_nonce += 1;
            let update = DataContractUpdateTransition::new_from_data_contract(
                updated,
                &self.identity.clone().into_partial_identity_info(),
                self.key.id(),
                nonce,
                0,
                &self.signer,
                self.version,
                None,
            )
            .await
            .expect("expected the contract update");
            let platform_state = self.platform.state.load();
            process_and_commit(&self.platform, &platform_state, &update, self.version)
                .execution_results()
                .first()
                .expect("expected one execution result")
                .clone()
        }
    }

    /// Whether the block refused the document, paid, for a value that is not of the `type`
    /// its property at `path` declares.
    fn refused_for_its_type(result: &StateTransitionExecutionResult, path: &str) -> bool {
        matches!(
            result,
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::JsonSchemaError(error)),
                ..
            } if error.keyword() == "type" && error.instance_path() == path
        )
    }

    fn accepted(result: &StateTransitionExecutionResult) -> bool {
        matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        )
    }

    /// The contract is held as it names its types, at 16 as the types its bounds gave at 15.
    #[tokio::test]
    async fn should_store_each_integer_property_as_the_type_it_names() {
        let named = CounterFixture::at(PlatformVersion::latest()).await;
        let left_to_its_bounds = CounterFixture::at(version(15)).await;
        assert!(named.stored.is_held_as_definitions());
        assert!(!left_to_its_bounds.stored.is_held_as_definitions());

        for fixture in [&named, &left_to_its_bounds] {
            assert_eq!(fixture.stored_type("small"), DocumentPropertyType::U8);
            assert_eq!(fixture.stored_type("wide"), DocumentPropertyType::I64);
            let DocumentPropertyType::TypedArray(levels) = fixture.stored_type("levels") else {
                panic!("expected a typed array");
            };
            assert_eq!(*levels.item_type, DocumentPropertyType::U16);
        }

        // The schema the contract writes back to says the names
        let written = named
            .stored
            .to_value(PlatformVersion::latest())
            .expect("the contract writes its value");
        let type_at = |path: &str| {
            written
                .get_value_at_path(&format!("documentSchemas.counter.properties.{path}.type"))
                .expect("expected a type")
                .to_text()
                .expect("expected text")
        };
        assert_eq!(type_at("small"), "u8");
        assert_eq!(type_at("wide"), "i64");
        assert_eq!(type_at("levels.items"), "u16");
    }

    /// A document sends any integer that fits the type its property names: the form the
    /// value is given in does not have to be the type's own.
    #[tokio::test]
    async fn should_accept_an_integer_of_any_form_that_fits_the_named_type() {
        let mut fixture = CounterFixture::at(PlatformVersion::latest()).await;
        for (what, properties) in [
            ("the type's own form", vec![("small", Value::U8(255))]),
            ("a wider unsigned form", vec![("small", Value::U64(200))]),
            ("a signed form", vec![("small", Value::I32(7))]),
            ("a 128-bit form", vec![("small", Value::U128(0))]),
            (
                "a narrower form for a wide type",
                vec![("small", Value::U8(1)), ("wide", Value::I8(-3))],
            ),
            (
                "the least of a signed type",
                vec![("small", Value::U8(1)), ("wide", Value::I64(i64::MIN))],
            ),
            (
                "elements of several forms",
                vec![
                    ("small", Value::U8(1)),
                    (
                        "levels",
                        Value::Array(vec![Value::U8(0), Value::U64(65535), Value::I64(300)]),
                    ),
                ],
            ),
        ] {
            let result = fixture.create(&properties).await;
            assert!(accepted(&result), "{what}: {result:?}");
        }
    }

    /// A value outside the range of the named type, and a number written with a fraction,
    /// fails the property's `type` in the document's schema.
    #[tokio::test]
    async fn should_refuse_a_value_outside_the_type_a_property_names() {
        let mut fixture = CounterFixture::at(PlatformVersion::latest()).await;
        for (what, properties, path) in [
            ("past a byte", vec![("small", Value::U64(256))], "/small"),
            ("below zero", vec![("small", Value::I64(-1))], "/small"),
            (
                "a float with no fraction",
                vec![("small", Value::Float(5.0))],
                "/small",
            ),
            (
                "past a signed 64-bit integer",
                vec![("small", Value::U8(1)), ("wide", Value::U64(u64::MAX))],
                "/wide",
            ),
            (
                "an element past its type",
                vec![
                    ("small", Value::U8(1)),
                    (
                        "levels",
                        Value::Array(vec![Value::U64(1), Value::U64(65536)]),
                    ),
                ],
                "/levels/1",
            ),
        ] {
            let result = fixture.create(&properties).await;
            assert!(refused_for_its_type(&result, path), "{what}: {result:?}");
        }
    }

    /// At protocol version 15 the document's schema knows `integer` and no width: the same
    /// values are not refused for their `type` there.
    #[tokio::test]
    async fn should_not_hold_a_value_to_a_width_in_the_schema_of_protocol_version_15() {
        let mut fixture = CounterFixture::at(version(15)).await;
        for (what, properties, path) in [
            (
                "past a signed 64-bit integer",
                vec![("small", Value::U8(1)), ("wide", Value::U64(u64::MAX))],
                "/wide",
            ),
            (
                "a float with no fraction",
                vec![("small", Value::U8(1)), ("wide", Value::Float(5.0))],
                "/wide",
            ),
        ] {
            let result = fixture.create(&properties).await;
            assert!(!refused_for_its_type(&result, path), "{what}: {result:?}");
            // And no document is stored: the value is caught where the document is encoded
            assert!(!accepted(&result), "{what}: {result:?}");
        }
    }

    /// A contract that still says `"type": "integer"` is refused where the create is built,
    /// with the type to name; with its types named it registers, storing each as before.
    #[tokio::test]
    async fn should_refuse_to_build_a_create_that_names_no_integer_type() {
        let latest = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let (identity, signer, key) = setup_identity(&mut platform, 983, dash_to_credits!(1));
        let identity_nonce = 1;
        let contract_id = DataContract::generate_data_contract_id_v0(identity.id(), identity_nonce);
        let written_before = DataContract::from_value(
            counter_contract_value(contract_id, identity.id(), false),
            true,
            latest,
        )
        .expect("the schema parser still reads a contract written before");

        let create = |contract: DataContract| {
            let identity = identity.clone();
            let signer = &signer;
            let key = &key;
            async move {
                DataContractCreateTransition::new_from_data_contract(
                    contract,
                    identity_nonce,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    signer,
                    latest,
                    None,
                )
                .await
            }
        };
        let refusal = create(written_before.clone())
            .await
            .expect_err("expected no create of a contract that names no integer type")
            .to_string();
        assert!(
            refusal.contains("`small` declares `\"type\": \"integer\"`")
                && refusal.contains("stored as `u8`"),
            "{refusal}"
        );

        let named = written_before
            .naming_integer_types(latest)
            .expect("expected the contract to name its integer types");
        let create = create(named).await.expect("expected the contract create");
        let platform_state = platform.state.load();
        assert_successful(
            &process_and_commit(&platform, &platform_state, &create, latest),
            "the contract registers once it names its integer types",
        );
        let stored = CounterFixture::fetch_contract(&platform, contract_id, latest);
        let counter = stored
            .document_type_for_name("counter")
            .expect("the counter type");
        assert_eq!(
            counter.properties()["small"].property_type,
            DocumentPropertyType::U8
        );
        assert_eq!(
            counter.properties()["wide"].property_type,
            DocumentPropertyType::I64
        );
    }

    /// A transition can be written by hand to carry a definition that says `integer`: the
    /// block refuses it, and nothing is stored.
    #[tokio::test]
    async fn should_refuse_a_carried_definition_that_names_no_integer_type() {
        let latest = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let (identity, signer, key) = setup_identity(&mut platform, 984, dash_to_credits!(1));
        let identity_nonce = 1;
        let contract_id = DataContract::generate_data_contract_id_v0(identity.id(), identity_nonce);
        let named = DataContract::from_value(
            counter_contract_value(contract_id, identity.id(), true),
            true,
            latest,
        )
        .expect("the counter contract parses");
        let mut create: StateTransition = DataContractCreateTransition::new_from_data_contract(
            named,
            identity_nonce,
            &identity.clone().into_partial_identity_info(),
            key.id(),
            &signer,
            latest,
            None,
        )
        .await
        .expect("expected the contract create");

        // The grammar reads `integer`, which a `contains` may say: the definition is put in
        // the carried contract as the bytes of a transition could hold it
        let unnamed: DocumentTypeDefinition = serde_json::from_value(
            counter_schema(false)
                .try_into_validating_json()
                .expect("expected the schema as JSON"),
        )
        .expect("expected the grammar to read the schema");
        let bytes = resign_with_contract(
            &mut create,
            |carried| {
                let DataContractInSerializationFormat::V3(v3) = carried else {
                    panic!("expected the create to carry typed definitions");
                };
                v3.document_definitions
                    .insert("counter".to_string(), unnamed);
            },
            &key,
            &signer,
        )
        .await;

        let platform_state = platform.state.load();
        let transaction = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &[bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                latest,
                false,
                None,
            )
            .expect("expected to process the transition");
        let refused_as_a_definition = result.execution_results().iter().any(|result| {
            let error = match result {
                StateTransitionExecutionResult::PaidConsensusError { error, .. } => error,
                StateTransitionExecutionResult::UnpaidConsensusError(error) => error,
                _ => return false,
            };
            matches!(
                error,
                ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(error))
                    if error.to_string().contains("names no type a value is stored as")
            )
        });
        assert!(refused_as_a_definition, "{:?}", result.execution_results());
    }

    /// Registration holds the bounds of a property to the type it names.
    #[tokio::test]
    async fn should_refuse_a_contract_whose_bound_lies_outside_the_type_it_names() {
        let latest = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let (identity, signer, key) = setup_identity(&mut platform, 985, dash_to_credits!(1));
        let identity_nonce = 1;
        let contract_id = DataContract::generate_data_contract_id_v0(identity.id(), identity_nonce);
        let mut value = counter_contract_value(contract_id, identity.id(), true);
        value
            .set_value_at_path(
                "documentSchemas.counter.properties.small",
                "maximum",
                Value::U64(256),
            )
            .expect("expected to set the bound");
        // Built without the rules of registration, which the block applies
        let contract = DataContract::from_value(value, false, latest)
            .expect("the contract builds without the rules of registration");
        let create = DataContractCreateTransition::new_from_data_contract(
            contract,
            identity_nonce,
            &identity.clone().into_partial_identity_info(),
            key.id(),
            &signer,
            latest,
            None,
        )
        .await
        .expect("expected the contract create");
        let platform_state = platform.state.load();
        let result = process_and_commit(&platform, &platform_state, &create, latest);
        let refused_for_its_bound = result.execution_results().iter().any(|result| {
            let error = match result {
                StateTransitionExecutionResult::PaidConsensusError { error, .. } => error,
                StateTransitionExecutionResult::UnpaidConsensusError(error) => error,
                _ => return false,
            };
            matches!(
                error,
                ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(error))
                    if error.to_string().contains("properties.small.maximum")
                        && error.to_string().contains("`u8`, from 0 to 255")
            )
        });
        assert!(refused_for_its_bound, "{:?}", result.execution_results());
    }

    /// An update keeps an integer property by naming the type it has. Naming another type is
    /// a change of `type`, refused as one always was.
    #[tokio::test]
    async fn should_keep_an_integer_property_by_naming_its_type_on_update() {
        let mut fixture = CounterFixture::at(PlatformVersion::latest()).await;
        let mut widened = counter_schema(true);
        widened
            .set_value_at_path("properties.small", "type", Value::Text("u16".to_string()))
            .expect("expected to set the type");
        let result = fixture.update_to(widened).await;
        assert!(!accepted(&result), "{result:?}");

        let mut with_a_property = counter_schema(true);
        with_a_property
            .set_value_at_path(
                "properties",
                "extra",
                platform_value!({ "type": "i32", "position": 3 }),
            )
            .expect("expected to add a property");
        let result = fixture.update_to(with_a_property).await;
        assert!(accepted(&result), "{result:?}");
        let stored =
            CounterFixture::fetch_contract(&fixture.platform, fixture.stored.id(), fixture.version);
        let counter = stored
            .document_type_for_name("counter")
            .expect("the counter type");
        assert_eq!(
            counter.properties()["small"].property_type,
            DocumentPropertyType::U8
        );
        assert_eq!(
            counter.properties()["extra"].property_type,
            DocumentPropertyType::I32
        );
    }
}
