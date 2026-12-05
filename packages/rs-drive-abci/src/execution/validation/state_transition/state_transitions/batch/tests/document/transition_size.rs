//! End-to-end coverage for the size a state transition may take
//! (`max_state_transition_size`): 81,920 bytes from protocol version 16 and
//! 20,480 before. A document create is built to the byte, so each test holds a
//! real transition at the limit, which check_tx admits and a block executes,
//! and one a single byte longer, which both refuse for its size without a fee.

use super::*;

mod transition_size_tests {
    use super::super::reference_test_setup::{create_transition, process_and_commit};
    use super::*;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::platform_types::platform::PlatformRef;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::BasicError;
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::document::Document;
    use dpp::identity::{Identity, IdentityPublicKey};
    use dpp::platform_value::platform_value;
    use dpp::prelude::DataContract;
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use simple_signer::signer::SimpleSigner;

    /// The most bytes a state transition takes from protocol version 16.
    const LIMIT_FROM_VERSION_16: usize = 81_920;
    /// The most bytes a state transition takes through protocol version 15.
    const LIMIT_THROUGH_VERSION_15: usize = 20_480;

    /// Byte array properties of a `blob`. Seventeen of 5,120 bytes, the most one value takes
    /// (`max_field_value_size`), hold more than the largest transition.
    const PARTS: usize = 17;
    const PART_MAX_BYTES: usize = 5_120;

    fn part_name(part: usize) -> String {
        format!("part{part:02}")
    }

    /// A `blob` type: `PARTS` optional byte arrays.
    fn blob_schema() -> Value {
        let properties = (0..PARTS)
            .map(|part| {
                (
                    Value::Text(part_name(part)),
                    platform_value!({
                        "type": "array",
                        "byteArray": true,
                        "maxItems": PART_MAX_BYTES,
                        "position": part
                    }),
                )
            })
            .collect();
        platform_value!({
            "type": "object",
            "properties": Value::Map(properties),
            "additionalProperties": false
        })
    }

    /// One funded identity and one contract with the `blob` type, on a platform at
    /// `platform_version`.
    struct BlobFixture {
        platform: TempPlatform<MockCoreRPCLike>,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        identity: Identity,
        contract: DataContract,
        platform_version: &'static PlatformVersion,
    }

    impl BlobFixture {
        fn new(platform_version: &'static PlatformVersion) -> Self {
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) = setup_identity(&mut platform, 8192, dash_to_credits!(1));

            let mut contract = get_data_contract_fixture(
                Some(identity.id()),
                0,
                platform_version.protocol_version,
            )
            .data_contract_owned();
            contract
                .set_document_schema(
                    "blob",
                    blob_schema(),
                    true,
                    &mut Vec::new(),
                    platform_version,
                )
                .expect("expected to add the blob document type");
            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply the contract");

            Self {
                platform,
                signer,
                key,
                identity,
                contract,
                platform_version,
            }
        }

        /// A create of a `blob` holding `payload` bytes, spread evenly over its parts so that
        /// every part is set and none is over its size.
        async fn create_holding(&self, payload: usize, nonce: u64) -> StateTransition {
            let parts: Vec<(String, Value)> = (0..PARTS)
                .map(|part| {
                    let length = payload / PARTS + usize::from(part < payload % PARTS);
                    (part_name(part), Value::Bytes(vec![part as u8; length]))
                })
                .collect();
            let properties: Vec<(&str, Value)> = parts
                .iter()
                .map(|(name, value)| (name.as_str(), value.clone()))
                .collect();
            let (_, transition) = create_transition(
                &self.contract,
                "blob",
                &properties,
                self.identity.id(),
                &self.key,
                nonce,
                &self.signer,
                &mut StdRng::seed_from_u64(8193),
                self.platform_version,
            )
            .await;
            transition
        }

        /// A create of a `blob` that serializes to exactly `size` bytes. Every part stays
        /// well inside one width of its length prefix, so the bytes around the payload do
        /// not change with it and the second build lands on the size.
        async fn create_of_size(&self, size: usize, nonce: u64) -> StateTransition {
            let mut payload = size - 1_024;
            for _ in 0..3 {
                let transition = self.create_holding(payload, nonce).await;
                let serialized = serialized_size(&transition);
                if serialized == size {
                    return transition;
                }
                payload = payload + size - serialized;
            }
            panic!("no blob create of {size} bytes was built");
        }

        fn check_tx(&self, transition: &StateTransition) -> Vec<ConsensusError> {
            let platform_state = self.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &self.platform.drive,
                state: &platform_state,
                config: &self.platform.config,
                core_rpc: &self.platform.core_rpc,
            };
            self.platform
                .check_tx(
                    &transition
                        .serialize_to_bytes()
                        .expect("expected to serialize"),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    self.platform_version,
                )
                .expect("expected to check tx")
                .errors
        }

        fn process_block(&self, transition: &StateTransition) -> StateTransitionExecutionResult {
            let platform_state = self.platform.state.load();
            process_and_commit(
                &self.platform,
                &platform_state,
                transition,
                self.platform_version,
            )
            .into_execution_results()
            .remove(0)
        }

        /// The stored blobs, read back from Drive.
        fn stored_blobs(&self) -> Vec<Document> {
            let query = DriveDocumentQuery::from_sql_expr(
                "select * from blob",
                &self.contract,
                Some(&self.platform.config.drive),
                self.platform_version,
            )
            .expect("expected a document query");
            self.platform
                .drive
                .query_documents(query, None, false, None, None)
                .expect("expected a query result")
                .documents()
                .to_vec()
        }

        fn balance(&self) -> Credits {
            self.platform
                .drive
                .fetch_identity_balance(self.identity.id().to_buffer(), None, self.platform_version)
                .expect("expected to fetch the balance")
                .expect("expected the identity to have a balance")
        }

        /// check_tx admits `transition` and a block executes it: the blob is stored whole and
        /// paid for.
        fn assert_accepted(&self, transition: &StateTransition) {
            let blobs_before = self.stored_blobs().len();
            let balance_before = self.balance();

            let errors = self.check_tx(transition);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                self.process_block(transition),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            let blobs = self.stored_blobs();
            assert_eq!(blobs.len(), blobs_before + 1);
            assert!(self.balance() < balance_before);
        }

        /// check_tx refuses `transition` for its size, and a block refuses it without a fee:
        /// nothing is stored and the identity pays nothing.
        fn assert_refused_for_its_size(&self, transition: &StateTransition, max_size: usize) {
            let size = serialized_size(transition) as u64;
            let blobs_before = self.stored_blobs().len();
            let balance_before = self.balance();

            let errors = self.check_tx(transition);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionMaxSizeExceededError(error)
                )] if error.actual_size_bytes() == size
                    && error.max_size_bytes() == max_size as u64,
                "{errors:?}"
            );
            assert_matches!(
                self.process_block(transition),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionMaxSizeExceededError(error)
                )) if error.actual_size_bytes() == size
                    && error.max_size_bytes() == max_size as u64
            );

            assert_eq!(self.stored_blobs().len(), blobs_before);
            assert_eq!(self.balance(), balance_before);
        }
    }

    fn serialized_size(transition: &StateTransition) -> usize {
        transition
            .serialize_to_bytes()
            .expect("expected to serialize")
            .len()
    }

    /// From protocol version 16 a state transition takes up to 81,920 bytes: a document create
    /// of exactly that size is admitted and executed, and one of 81,921 bytes is refused.
    #[tokio::test]
    async fn should_accept_a_transition_of_81920_bytes_and_refuse_one_byte_more() {
        let fixture = BlobFixture::new(PlatformVersion::latest());

        let at_the_limit = fixture.create_of_size(LIMIT_FROM_VERSION_16, 1).await;
        assert_eq!(serialized_size(&at_the_limit), 81_920);
        fixture.assert_accepted(&at_the_limit);

        let one_byte_more = fixture.create_of_size(LIMIT_FROM_VERSION_16 + 1, 2).await;
        assert_eq!(serialized_size(&one_byte_more), 81_921);
        fixture.assert_refused_for_its_size(&one_byte_more, LIMIT_FROM_VERSION_16);
    }
    /// Protocol version 15 keeps its limit of 20,480 bytes: a document create of exactly that
    /// size is admitted and executed there, one of 20,481 bytes is refused, and so is one of
    /// the 81,920 bytes protocol version 16 admits.
    #[tokio::test]
    async fn should_refuse_a_transition_over_20480_bytes_at_protocol_version_15() {
        let fixture =
            BlobFixture::new(PlatformVersion::get(15).expect("expected protocol version 15"));

        let at_the_limit = fixture.create_of_size(LIMIT_THROUGH_VERSION_15, 1).await;
        assert_eq!(serialized_size(&at_the_limit), 20_480);
        fixture.assert_accepted(&at_the_limit);

        let one_byte_more = fixture
            .create_of_size(LIMIT_THROUGH_VERSION_15 + 1, 2)
            .await;
        assert_eq!(serialized_size(&one_byte_more), 20_481);
        fixture.assert_refused_for_its_size(&one_byte_more, LIMIT_THROUGH_VERSION_15);

        let of_the_later_limit = fixture.create_of_size(LIMIT_FROM_VERSION_16, 2).await;
        fixture.assert_refused_for_its_size(&of_the_later_limit, LIMIT_THROUGH_VERSION_15);
    }
}
