//! How long a contract's description may be, through `check_tx` and block processing: a new
//! contract's description is measured in bytes and an updated one's in characters, so each
//! transition accepts a description the other refuses.

use super::contract_structure_test_harness::{check_and_process, Outcome};
use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
use dpp::data_contract::DataContract;
use dpp::document::DocumentV0Getters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tests::fixtures::get_data_contract_fixture;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use drive::query::DriveDocumentQuery;
use platform_version::version::PlatformVersion;
use simple_signer::signer::SimpleSigner;

/// 40 characters taking 160 bytes: within the limits counted in characters, past them in bytes.
const FORTY_CHARACTERS_OF_160_BYTES: &str =
    "🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀";

/// 2 characters taking 3 bytes: short of the limits counted in characters, within them in bytes.
const TWO_CHARACTERS_OF_3_BYTES: &str = "né";

/// A platform at the latest protocol version with the identity that registers and updates the
/// contract.
struct Owner {
    platform: TempPlatform<MockCoreRPCLike>,
    identity: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
}

impl Owner {
    fn new() -> Self {
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (identity, signer, key) = setup_identity(&mut platform, 5081, dash_to_credits!(3.0));
        Self {
            platform,
            identity,
            signer,
            key,
        }
    }

    /// Registers the fixture contract with `description`, returning its id and what `check_tx`
    /// and one block made of the transition.
    async fn register(&self, description: &str) -> (Identifier, Outcome) {
        let platform_version = PlatformVersion::latest();
        let mut data_contract = get_data_contract_fixture(
            Some(self.identity.id()),
            1,
            platform_version.protocol_version,
        )
        .data_contract_owned();
        data_contract.set_description(Some(description.to_string()));

        let state_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &self.identity.clone().into_partial_identity_info(),
            self.key.id(),
            &self.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to create the contract create transition");
        let StateTransition::DataContractCreate(create) = &state_transition else {
            panic!("expected a contract create transition");
        };
        let contract_id = create.data_contract().id();

        let owner_id = self.identity.id();
        let outcome = check_and_process(
            &self.platform,
            owner_id,
            state_transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition"),
            |platform| {
                platform
                    .drive
                    .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
                    .expect("expected to fetch the identity nonce")
            },
            platform_version,
        );
        (contract_id, outcome)
    }

    /// Updates the stored contract `contract_id` to its next version with `description`.
    async fn update(&self, contract_id: Identifier, description: &str) -> Outcome {
        let platform_version = PlatformVersion::latest();
        let mut data_contract = self.stored_contract(contract_id);
        data_contract.increment_version();
        data_contract.set_description(Some(description.to_string()));
        let contract_nonce = u64::from(data_contract.version());

        let state_transition = DataContractUpdateTransition::new_from_data_contract(
            data_contract,
            &self.identity.clone().into_partial_identity_info(),
            self.key.id(),
            contract_nonce,
            0,
            &self.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to create the contract update transition");

        let owner_id = self.identity.id();
        check_and_process(
            &self.platform,
            owner_id,
            state_transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition"),
            |platform| {
                platform
                    .drive
                    .fetch_identity_contract_nonce(
                        owner_id.to_buffer(),
                        contract_id.to_buffer(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch the contract nonce")
            },
            platform_version,
        )
    }

    fn stored_contract(&self, contract_id: Identifier) -> DataContract {
        self.platform
            .drive
            .fetch_contract(
                contract_id.to_buffer(),
                None,
                None,
                None,
                PlatformVersion::latest(),
            )
            .value
            .expect("expected to fetch the contract")
            .expect("expected the contract to be stored")
            .contract
            .clone()
    }

    /// The descriptions the keyword search contract's `document_type_name` documents hold.
    fn searchable_descriptions(&self, document_type_name: &str) -> Vec<String> {
        let search_contract =
            load_system_data_contract(SystemDataContract::KeywordSearch, PlatformVersion::latest())
                .expect("expected the keyword search contract");
        let document_type = search_contract
            .document_type_for_name(document_type_name)
            .expect("expected the document type");
        self.platform
            .drive
            .query_documents(
                DriveDocumentQuery::all_items_query(&search_contract, document_type, None),
                None,
                false,
                None,
                None,
            )
            .expect("expected to query the documents")
            .documents()
            .iter()
            .map(|document| {
                document
                    .properties()
                    .get_string("description")
                    .expect("expected a description")
            })
            .collect()
    }
}

fn assert_accepted(outcome: &Outcome) {
    assert_matches!(outcome.check_tx.as_deref(), Ok([]));
    assert_matches!(
        outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
}

#[tokio::test]
async fn should_measure_the_most_a_description_takes_in_bytes_at_create_and_in_characters_at_update(
) {
    let owner = Owner::new();

    let (contract_id, outcome) = owner.register(FORTY_CHARACTERS_OF_160_BYTES).await;
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(BasicError::InvalidDescriptionLengthError(error))])
            if *error.data_contract_id() == contract_id
                && error.description() == FORTY_CHARACTERS_OF_160_BYTES
    );
    assert_matches!(
        outcome.block,
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::InvalidDescriptionLengthError(_)
        ))
    );

    let (contract_id, outcome) = owner.register("a described contract").await;
    assert_accepted(&outcome);
    let outcome = owner
        .update(contract_id, FORTY_CHARACTERS_OF_160_BYTES)
        .await;
    assert_accepted(&outcome);
    assert_eq!(
        owner
            .stored_contract(contract_id)
            .description()
            .map(String::as_str),
        Some(FORTY_CHARACTERS_OF_160_BYTES)
    );
    assert_eq!(
        owner.searchable_descriptions("shortDescription"),
        [FORTY_CHARACTERS_OF_160_BYTES]
    );
}

#[tokio::test]
async fn should_measure_the_least_a_description_takes_in_bytes_at_create_and_in_characters_at_update(
) {
    let owner = Owner::new();

    let (contract_id, outcome) = owner.register(TWO_CHARACTERS_OF_3_BYTES).await;
    assert_accepted(&outcome);
    assert_eq!(
        owner
            .stored_contract(contract_id)
            .description()
            .map(String::as_str),
        Some(TWO_CHARACTERS_OF_3_BYTES)
    );
    for document_type_name in ["shortDescription", "fullDescription"] {
        assert_eq!(
            owner.searchable_descriptions(document_type_name),
            [TWO_CHARACTERS_OF_3_BYTES]
        );
    }

    let owner = Owner::new();
    let (contract_id, outcome) = owner.register("a described contract").await;
    assert_accepted(&outcome);
    let outcome = owner.update(contract_id, TWO_CHARACTERS_OF_3_BYTES).await;
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidDescriptionLengthError(error)),
            ..
        } if *error.data_contract_id() == contract_id
            && error.description() == TWO_CHARACTERS_OF_3_BYTES
    );
    assert_eq!(
        owner.searchable_descriptions("shortDescription"),
        ["a described contract"]
    );
}
