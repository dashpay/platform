//! How long a contract's description may be, through `check_tx` and block processing. A new
//! contract's description is counted in bytes up to protocol version 15 and in characters from
//! 16; an updated one's in characters at both.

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
use platform_version::version::{PlatformVersion, ProtocolVersion};
use simple_signer::signer::SimpleSigner;

/// 40 characters taking 160 bytes: within the limits counted in characters, past them in bytes.
const FORTY_CHARACTERS_OF_160_BYTES: &str =
    "🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀";

/// 2 characters taking 3 bytes: short of the limits counted in characters, within them in bytes.
const TWO_CHARACTERS_OF_3_BYTES: &str = "né";

/// The last protocol version whose new contracts have their description counted in bytes.
const COUNTING_BYTES: ProtocolVersion = 15;

/// The first that counts it in characters.
const COUNTING_CHARACTERS: ProtocolVersion = 16;

/// A platform at `platform_version` with the identity that registers and updates the contract.
struct Owner {
    platform_version: &'static PlatformVersion,
    platform: TempPlatform<MockCoreRPCLike>,
    identity: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
}

impl Owner {
    fn at(protocol_version: ProtocolVersion) -> Self {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let (identity, signer, key) = setup_identity(&mut platform, 5081, dash_to_credits!(3.0));
        Self {
            platform_version: PlatformVersion::get(protocol_version)
                .expect("expected the protocol version"),
            platform,
            identity,
            signer,
            key,
        }
    }

    /// Registers the fixture contract with `description`, returning its id and what `check_tx`
    /// and one block made of the transition.
    async fn register(&self, description: &str) -> (Identifier, Outcome) {
        let platform_version = self.platform_version;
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
        let platform_version = self.platform_version;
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
                self.platform_version,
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
            load_system_data_contract(SystemDataContract::KeywordSearch, self.platform_version)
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

/// Asserts that `check_tx` and the block refuse to register a contract with `description` for its
/// length, unpaid, naming the contract.
async fn assert_registration_refused(owner: &Owner, description: &str) {
    let (contract_id, outcome) = owner.register(description).await;
    let refuses = |error: &ConsensusError| {
        matches!(
            error,
            ConsensusError::BasicError(BasicError::InvalidDescriptionLengthError(error))
                if *error.data_contract_id() == contract_id && error.description() == description
        )
    };
    assert_matches!(outcome.check_tx.as_deref(), Ok([error]) if refuses(error));
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::UnpaidConsensusError(error) if refuses(error)
    );
}

/// Registers a contract with `description`, asserting that it is accepted and that the contract
/// and both documents of the keyword search contract hold the description.
async fn assert_registered(owner: &Owner, description: &str) -> (Identifier, Outcome) {
    let (contract_id, outcome) = owner.register(description).await;
    assert_accepted(&outcome);
    assert_eq!(
        owner
            .stored_contract(contract_id)
            .description()
            .map(String::as_str),
        Some(description)
    );
    for document_type_name in ["shortDescription", "fullDescription"] {
        assert_eq!(
            owner.searchable_descriptions(document_type_name),
            [description]
        );
    }
    (contract_id, outcome)
}

#[tokio::test]
async fn should_count_a_new_contracts_description_in_bytes_at_protocol_version_15() {
    assert_registration_refused(&Owner::at(COUNTING_BYTES), FORTY_CHARACTERS_OF_160_BYTES).await;
    assert_registered(&Owner::at(COUNTING_BYTES), TWO_CHARACTERS_OF_3_BYTES).await;
}

#[tokio::test]
async fn should_count_a_new_contracts_description_in_characters_at_protocol_version_16() {
    assert_registered(
        &Owner::at(COUNTING_CHARACTERS),
        FORTY_CHARACTERS_OF_160_BYTES,
    )
    .await;

    let owner = Owner::at(COUNTING_CHARACTERS);
    assert_registration_refused(&owner, TWO_CHARACTERS_OF_3_BYTES).await;
    assert_registration_refused(&owner, &"🦀".repeat(101)).await;
}

#[tokio::test]
async fn should_store_charge_for_and_keep_the_longest_description_a_new_contract_takes() {
    let owner = Owner::at(COUNTING_CHARACTERS);
    let longest = "🦀".repeat(100);
    assert_eq!(longest.len(), 400);

    let (contract_id, outcome) = assert_registered(&owner, &longest).await;
    let StateTransitionExecutionResult::SuccessfulExecution {
        estimated_fees: Some(estimated),
        fee_result: charged,
        ..
    } = &outcome.block
    else {
        panic!("expected an estimate and a fee: {:?}", outcome.block);
    };
    assert!(
        estimated.storage_fee >= charged.storage_fee
            && estimated.processing_fee >= charged.processing_fee
            && estimated.archive_fee >= charged.archive_fee,
        "estimated {estimated:?}, charged {charged:?}"
    );

    // An update that leaves the description alone
    let outcome = owner.update(contract_id, &longest).await;
    assert_accepted(&outcome);
    let updated = owner.stored_contract(contract_id);
    assert_eq!(updated.version(), 2);
    assert_eq!(updated.description(), Some(&longest));
    assert_eq!(owner.searchable_descriptions("shortDescription"), [longest]);
}

#[tokio::test]
async fn should_count_an_updated_description_in_characters_at_protocol_versions_15_and_16() {
    for protocol_version in [COUNTING_BYTES, COUNTING_CHARACTERS] {
        let owner = Owner::at(protocol_version);
        let (contract_id, _) = assert_registered(&owner, "a described contract").await;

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

    for protocol_version in [COUNTING_BYTES, COUNTING_CHARACTERS] {
        let owner = Owner::at(protocol_version);
        let (contract_id, _) = assert_registered(&owner, "a described contract").await;

        let outcome = owner
            .update(contract_id, FORTY_CHARACTERS_OF_160_BYTES)
            .await;
        assert_accepted(&outcome);
        assert_eq!(
            owner.searchable_descriptions("shortDescription"),
            [FORTY_CHARACTERS_OF_160_BYTES]
        );
    }
}
