//! The most different contracts the references of one document write read
//! (`max_referenced_contracts_per_document`, protocol version 16).
//!
//! The fixture's `list` holds up to 20 contracts in `contracts`, one more in
//! `featuredContractId`, in `noteId` a document of another contract, in `either` a document of
//! that contract or an identity, and in the immutable `draftId` a deletable document of a third.

use super::*;

mod referenced_contracts_limit_tests {
    use super::super::reference_test_setup::{
        assert_successful, create_document, delete_document, register_contract_at,
        ReferenceTestSetup,
    };
    use super::*;
    use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::data_contract::DataContract;
    use dpp::identifier::Identifier;
    use drive::util::test_helpers::setup_contract;

    const CONTRACT_PATH: &str = "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-of-contracts.json";

    /// The contract each referenced contract is a copy of.
    const REFERENCED_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-contract-ref.json";

    /// The contract whose `draft` documents `draftId` names.
    const DRAFTS_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-deletable-doc.json";

    fn limit() -> usize {
        usize::from(
            PlatformVersion::latest()
                .system_limits
                .max_referenced_contracts_per_document
                .expect("expected the latest version to limit the contracts a write reads"),
        )
    }

    /// The id of the referenced contract `index`, in state or not.
    fn contract_id(index: usize) -> Identifier {
        Identifier::from([0x40 + index as u8; 32])
    }

    /// Writes the first `count` referenced contracts to state.
    fn write_contracts(
        platform: &TempPlatform<MockCoreRPCLike>,
        count: usize,
        platform_version: &PlatformVersion,
    ) {
        for index in 0..count {
            setup_contract(
                &platform.drive,
                REFERENCED_CONTRACT_PATH,
                Some(contract_id(index).to_buffer()),
                None,
                None::<fn(&mut DataContract)>,
                None,
                Some(platform_version),
            );
        }
    }

    fn list(indexes: impl IntoIterator<Item = usize>) -> Value {
        Value::Array(
            indexes
                .into_iter()
                .map(|index| Value::Identifier(contract_id(index).to_buffer()))
                .collect(),
        )
    }

    /// The write was refused, paid, by the reference at `path` (40157).
    fn assert_too_many_contracts(result: &StateTransitionsProcessingResult, path: &str) {
        assert_matches!(
            result.execution_results().as_slice(),
            [PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::DocumentReferencesTooManyContractsError(e)
                ),
                ..
            }] if e.path() == path
                && e.document_type_name() == "list"
                && usize::from(e.max_contracts()) == limit(),
            "{result:?}"
        );
    }

    /// A write reading as many contracts as the limit goes through. A contract named again, by
    /// the same list or by another property, is not another contract.
    #[tokio::test]
    async fn should_create_a_document_naming_as_many_contracts_as_the_limit() {
        let mut setup = ReferenceTestSetup::new(CONTRACT_PATH, 433);
        write_contracts(&setup.platform, limit(), PlatformVersion::latest());

        let (_, result) = setup
            .create(
                "list",
                &[
                    ("contracts", list((0..limit()).chain([0, 1]))),
                    ("featuredContractId", contract_id(2).into()),
                ],
            )
            .await;
        assert_successful(&result, "each contract counts once");
    }

    /// One contract more refuses the write at the reference naming it, before that contract is
    /// read: it is not in state, and the refusal is not that it does not exist.
    #[tokio::test]
    async fn should_refuse_a_document_naming_one_contract_more_before_reading_it() {
        let mut setup = ReferenceTestSetup::new(CONTRACT_PATH, 434);
        write_contracts(&setup.platform, limit(), PlatformVersion::latest());

        let (_, result) = setup
            .create("list", &[("contracts", list(0..=limit()))])
            .await;
        assert_too_many_contracts(&result, &format!("contracts[{}]", limit()));

        // The references of all the properties count together
        let (_, result) = setup
            .create(
                "list",
                &[
                    ("contracts", list(0..limit())),
                    ("featuredContractId", contract_id(limit()).into()),
                ],
            )
            .await;
        assert_too_many_contracts(&result, "featuredContractId");
    }

    /// A reference to a document of another contract reads that contract, which counts with
    /// the ones the other references name.
    #[tokio::test]
    async fn should_count_the_contract_of_a_document_reference() {
        let mut setup = ReferenceTestSetup::new(CONTRACT_PATH, 435);
        write_contracts(&setup.platform, limit(), PlatformVersion::latest());

        let (_, result) = setup
            .create(
                "list",
                &[
                    ("contracts", list(0..limit())),
                    ("noteId", Identifier::from([9; 32]).into()),
                ],
            )
            .await;
        assert_too_many_contracts(&result, "noteId");
    }

    /// A replace counts the contracts it reads: the references it leaves as they were are not
    /// checked again, so a full list can change one contract or another property.
    #[tokio::test]
    async fn should_count_only_the_contracts_a_replace_reads() {
        let mut setup = ReferenceTestSetup::new(CONTRACT_PATH, 436);
        write_contracts(&setup.platform, limit() + 1, PlatformVersion::latest());
        let (mut document, result) = setup
            .create("list", &[("contracts", list(0..limit()))])
            .await;
        assert_successful(&result, "as many contracts as the limit");

        document.set("contracts", list(1..=limit()));
        document.set("title", "changed".into());
        let result = setup.replace("list", &mut document).await;
        assert_successful(&result, "the replace reads the one contract it adds");
    }

    /// The clear of an immutable reference whose document is gone reads that document's
    /// contract, which counts with the contracts the replace's other references name.
    #[tokio::test]
    async fn should_count_the_contract_of_a_dead_reference_a_replace_clears() {
        let platform_version = PlatformVersion::latest();
        let mut setup = ReferenceTestSetup::new(CONTRACT_PATH, 438);
        write_contracts(&setup.platform, limit(), platform_version);
        let drafts = register_contract_at(
            &setup.platform,
            DRAFTS_CONTRACT_PATH,
            setup.owner,
            true,
            platform_version,
        );
        let (draft, result) = create_document(
            &setup.platform,
            &setup.platform_state,
            &drafts,
            "draft",
            &[("topic", "dash".into())],
            setup.owner,
            &setup.key,
            2,
            &setup.signer,
            &mut setup.rng,
            platform_version,
        )
        .await;
        assert_successful(&result, "the draft is created");
        let (mut document, result) = setup
            .create("list", &[("draftId", draft.id().into())])
            .await;
        assert_successful(&result, "the list names the draft");
        let result = delete_document(
            &setup.platform,
            &setup.platform_state,
            &drafts,
            "draft",
            &draft,
            &setup.key,
            3,
            &setup.signer,
            platform_version,
        )
        .await;
        assert_successful(&result, "the draft is deleted");

        document.remove("draftId");
        document.set("contracts", list(0..limit()));
        let result = setup.replace("list", &mut document).await;
        assert_too_many_contracts(&result, &format!("contracts[{}]", limit() - 1));

        document.set("contracts", list(0..limit() - 1));
        let result = setup.replace("list", &mut document).await;
        assert_successful(&result, "the cleared reference leaves room for one less");
    }

    /// One contract too many refuses the write from within a reference expression too, though
    /// a later operand of the `anyOf` would hold.
    #[tokio::test]
    async fn should_refuse_the_write_when_an_any_of_reaches_one_contract_more() {
        let mut setup = ReferenceTestSetup::new(CONTRACT_PATH, 439);
        write_contracts(&setup.platform, limit(), PlatformVersion::latest());
        let owner = setup.owner;

        let (_, result) = setup
            .create(
                "list",
                &[
                    ("contracts", list(0..limit() - 1)),
                    ("either", owner.into()),
                ],
            )
            .await;
        assert_successful(&result, "the first operand fails and the identity exists");

        let (_, result) = setup
            .create(
                "list",
                &[("contracts", list(0..limit())), ("either", owner.into())],
            )
            .await;
        assert_too_many_contracts(&result, "either");
    }

    /// Protocol version 15 limits the references of a document and not the contracts they
    /// name.
    #[tokio::test]
    async fn should_not_limit_the_contracts_at_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load_full();
        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_contract_at(
            &platform,
            CONTRACT_PATH,
            identity.id(),
            true,
            platform_version,
        );
        write_contracts(&platform, limit() + 1, platform_version);

        let (_, result) = create_document(
            &platform,
            &platform_state,
            &contract,
            "list",
            &[("contracts", list(0..=limit()))],
            identity.id(),
            &key,
            2,
            &signer,
            &mut StdRng::seed_from_u64(437),
            platform_version,
        )
        .await;
        assert_successful(&result, "protocol version 15 has no limit");
    }
}
