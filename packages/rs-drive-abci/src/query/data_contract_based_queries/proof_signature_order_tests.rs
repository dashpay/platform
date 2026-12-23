//! A client checks the signature on a proof's root before it builds a contract from the proof.
//!
//! Each reader of a proved contract is given two proofs of state a node holds, both real, so
//! both pass the check of the proof against its own root:
//!
//! * one whose contract is the contract a node stored, which the reader gives once the
//!   signature verifies;
//! * one whose contract bytes are no contract, which the reader refuses when it builds them.
//!
//! With no key to check the signature with, a reader stops at the signature for both: it has
//! built nothing, so the bytes that are no contract are not what it reports. With the key of
//! the quorum that signed the root, it goes on to the build and refuses them there.

use crate::query::tests::{
    quorum_secret_key, setup_platform, signed_proof, store_data_contract,
    NoQuorumKeysContextProvider,
};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dapi_grpc::platform::v0::get_data_contract_history_request::GetDataContractHistoryRequestV0;
use dapi_grpc::platform::v0::get_data_contract_request::GetDataContractRequestV0;
use dapi_grpc::platform::v0::get_data_contracts_by_range_request::GetDataContractsByRangeRequestV0;
use dapi_grpc::platform::v0::get_data_contracts_latest_versions_request::GetDataContractsLatestVersionsRequestV0;
use dapi_grpc::platform::v0::get_data_contracts_request::GetDataContractsRequestV0;
use dapi_grpc::platform::v0::{
    get_data_contract_history_request, get_data_contract_history_response,
    get_data_contract_request, get_data_contract_response, get_data_contracts_by_range_request,
    get_data_contracts_latest_versions_request, get_data_contracts_latest_versions_response,
    get_data_contracts_request, get_data_contracts_response,
    wait_for_state_transition_result_response, BroadcastStateTransitionRequest,
    GetDataContractHistoryRequest, GetDataContractHistoryResponse, GetDataContractRequest,
    GetDataContractResponse, GetDataContractsByRangeRequest, GetDataContractsLatestVersionsRequest,
    GetDataContractsLatestVersionsResponse, GetDataContractsRequest, GetDataContractsResponse,
    Proof, ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dpp::block::block_info::BlockInfo;
use dpp::bls::SecretKey;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::Identity;
use dpp::prelude::{CoreBlockHeight, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0,
};
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::PlatformVersion;
use drive::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
use drive::grovedb::Element;
use drive::util::common::encode::encode_u64;
use drive::util::grove_operations::DirectQueryType;
use drive_proof_verifier::types::data_contracts_by_range::DataContractsByRange;
use drive_proof_verifier::types::data_contracts_latest_versions::{
    DataContractLatestVersion, DataContractsLatestVersions,
};
use drive_proof_verifier::types::{DataContractHistory, DataContracts};
use drive_proof_verifier::{ContextProvider, ContextProviderError, Error, FromProof};
use std::sync::Arc;

/// The time the contract keeping its history is stored at, the key of its one revision
const REVISION_TIME_MS: u64 = 1_755_000_000_000;

/// Bytes no reader builds a contract from
const NO_CONTRACT: [u8; 40] = [0xff; 40];

const QUORUM_HASH: [u8; 32] = [3; 32];

/// Serves the public key of the quorum the tests sign with, and no contract
struct SigningQuorumContextProvider {
    public_key: [u8; 48],
}

impl ContextProvider for SigningQuorumContextProvider {
    fn get_data_contract(
        &self,
        _id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(None)
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Ok(self.public_key)
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

/// A node's state with two contracts, one of them keeping its history, and the identity that
/// owns the first
struct ProvedState {
    platform: TempPlatform<MockCoreRPCLike>,
    version: &'static PlatformVersion,
    contract: DataContract,
    contract_with_history: DataContract,
}

impl ProvedState {
    fn new() -> Self {
        let (platform, _state, version) = setup_platform(None, Network::Testnet, None);

        let contract =
            get_data_contract_fixture(Some(Identifier::from([8; 32])), 0, version.protocol_version)
                .data_contract_owned();
        store_data_contract(&platform, &contract, version);

        let mut contract_with_history =
            get_data_contract_fixture(Some(Identifier::from([9; 32])), 1, version.protocol_version)
                .data_contract_owned();
        contract_with_history.config_mut().set_keeps_history(true);
        platform
            .drive
            .apply_contract(
                &contract_with_history,
                BlockInfo {
                    time_ms: REVISION_TIME_MS,
                    ..Default::default()
                },
                true,
                None,
                None,
                version,
            )
            .expect("expected to store the contract keeping its history");

        // The proof of a contract create also carries the balance of the contract's owner
        let mut owner =
            Identity::random_identity(2, Some(21), version).expect("expected a random identity");
        owner.set_id(contract.owner_id());
        platform
            .drive
            .add_new_identity(owner, false, &BlockInfo::default(), true, None, version)
            .expect("expected to add the contract's owner");

        Self {
            platform,
            version,
            contract,
            contract_with_history,
        }
    }

    /// Puts bytes that are no contract where state holds each of the two contracts
    fn replace_the_contracts_with_bytes_that_are_no_contract(&self) {
        let id = self.contract.id();
        let id_with_history = self.contract_with_history.id();
        let stored_at: [(Vec<&[u8]>, Vec<u8>); 2] = [
            (contract_root_path(id.as_bytes()).to_vec(), vec![0]),
            (
                contract_keeping_history_root_path(id_with_history.as_bytes()).to_vec(),
                encode_u64(REVISION_TIME_MS),
            ),
        ];
        for (path, key) in stored_at {
            self.platform
                .drive
                .grove_insert(
                    path.as_slice().into(),
                    &key,
                    Element::Item(NO_CONTRACT.to_vec(), None),
                    None,
                    None,
                    &mut vec![],
                    &self.version.drive,
                )
                .expect("expected to replace the stored contract");
        }

        // The reference to the latest revision of the contract keeping its history is written
        // again as it is stored, so that it follows the revision that changed under it
        let history_path = contract_keeping_history_root_path(id_with_history.as_bytes());
        let latest_reference = self
            .platform
            .drive
            .grove_get_raw(
                (&history_path).into(),
                &[0],
                DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                &self.version.drive,
            )
            .expect("expected to read the reference to the latest revision")
            .expect("expected a reference to the latest revision");
        assert!(matches!(latest_reference, Element::Reference(..)));
        self.platform
            .drive
            .grove_insert(
                (&history_path).into(),
                &[0],
                latest_reference,
                None,
                None,
                &mut vec![],
                &self.version.drive,
            )
            .expect("expected to write the reference again");
        self.platform.drive.cache.data_contracts.clear();
    }

    fn metadata(&self) -> ResponseMetadata {
        ResponseMetadata {
            height: 42,
            core_chain_locked_height: 12,
            epoch: 0,
            time_ms: REVISION_TIME_MS,
            protocol_version: self.version.protocol_version,
            chain_id: "proof-signature-order".to_string(),
        }
    }

    /// The proof as a node answers with it: signed by the quorum over the root of state
    fn signed(&self, grovedb_proof: Vec<u8>) -> Proof {
        let root_hash = self
            .platform
            .drive
            .grove
            .root_hash(None, &self.version.drive.grove_version)
            .unwrap()
            .expect("expected the root hash of state");
        signed_proof(
            grovedb_proof,
            &root_hash,
            &self.metadata(),
            &quorum_secret_key(),
            QUORUM_HASH,
        )
    }

    fn contract_request(&self) -> GetDataContractRequest {
        GetDataContractRequest {
            version: Some(get_data_contract_request::Version::V0(
                GetDataContractRequestV0 {
                    id: self.contract.id().to_vec(),
                    prove: true,
                },
            )),
        }
    }

    fn contract_response(&self) -> GetDataContractResponse {
        let proof = self
            .platform
            .drive
            .prove_contract(self.contract.id().to_buffer(), None, self.version)
            .expect("expected to prove the contract");
        GetDataContractResponse {
            version: Some(get_data_contract_response::Version::V0(
                get_data_contract_response::GetDataContractResponseV0 {
                    result: Some(
                        get_data_contract_response::get_data_contract_response_v0::Result::Proof(
                            self.signed(proof),
                        ),
                    ),
                    metadata: Some(self.metadata()),
                },
            )),
        }
    }

    fn contracts_response(&self, grovedb_proof: Vec<u8>) -> GetDataContractsResponse {
        GetDataContractsResponse {
            version: Some(get_data_contracts_response::Version::V0(
                get_data_contracts_response::GetDataContractsResponseV0 {
                    result: Some(
                        get_data_contracts_response::get_data_contracts_response_v0::Result::Proof(
                            self.signed(grovedb_proof),
                        ),
                    ),
                    metadata: Some(self.metadata()),
                },
            )),
        }
    }

    /// The contract alone
    fn contract(&self, provider: &dyn ContextProvider) -> Result<(), Error> {
        <DataContract as FromProof<GetDataContractRequest>>::maybe_from_proof(
            self.contract_request(),
            self.contract_response(),
            Network::Testnet,
            self.version,
            provider,
        )
        .map(|contract| assert_eq!(contract.as_ref(), Some(&self.contract)))
    }

    /// The contract with the bytes it is stored in
    fn contract_with_bytes(&self, provider: &dyn ContextProvider) -> Result<(), Error> {
        <(DataContract, Vec<u8>) as FromProof<GetDataContractRequest>>::maybe_from_proof(
            self.contract_request(),
            self.contract_response(),
            Network::Testnet,
            self.version,
            provider,
        )
        .map(|contract| {
            let (contract, _bytes) = contract.expect("expected the contract");
            assert_eq!(contract, self.contract);
        })
    }

    /// The contract among several asked for by id
    fn contracts(&self, provider: &dyn ContextProvider) -> Result<(), Error> {
        let id = self.contract.id().to_buffer();
        let proof = self
            .platform
            .drive
            .prove_contracts(&[id], None, self.version)
            .expect("expected to prove the contracts");
        let request = GetDataContractsRequest {
            version: Some(get_data_contracts_request::Version::V0(
                GetDataContractsRequestV0 {
                    ids: vec![id.to_vec()],
                    prove: true,
                },
            )),
        };
        <DataContracts as FromProof<GetDataContractsRequest>>::maybe_from_proof(
            request,
            self.contracts_response(proof),
            Network::Testnet,
            self.version,
            provider,
        )
        .map(|contracts| {
            let contracts = contracts.expect("expected the contracts");
            assert_eq!(
                contracts.get(&self.contract.id()),
                Some(&Some(self.contract.clone()))
            );
        })
    }

    /// The contract with its latest version, as the proof of several contracts carries it
    fn contracts_latest_versions(&self, provider: &dyn ContextProvider) -> Result<(), Error> {
        let id = self.contract.id().to_buffer();
        let proof = self
            .platform
            .drive
            .prove_contracts(&[id], None, self.version)
            .expect("expected to prove the contracts");
        let request = GetDataContractsLatestVersionsRequest {
            version: Some(get_data_contracts_latest_versions_request::Version::V0(
                GetDataContractsLatestVersionsRequestV0 {
                    ids: vec![id.to_vec()],
                    include_contracts: true,
                    prove: true,
                },
            )),
        };
        let response = GetDataContractsLatestVersionsResponse {
            version: Some(get_data_contracts_latest_versions_response::Version::V0(
                get_data_contracts_latest_versions_response::GetDataContractsLatestVersionsResponseV0 {
                    result: Some(
                        get_data_contracts_latest_versions_response::get_data_contracts_latest_versions_response_v0::Result::Proof(
                            self.signed(proof),
                        ),
                    ),
                    metadata: Some(self.metadata()),
                },
            )),
        };
        <DataContractsLatestVersions as FromProof<GetDataContractsLatestVersionsRequest>>::maybe_from_proof(
            request,
            response,
            Network::Testnet,
            self.version,
            provider,
        )
        .map(|versions| {
            let versions = versions.expect("expected the latest versions");
            assert_eq!(
                versions.0.get(&self.contract.id()),
                Some(&Some(DataContractLatestVersion {
                    version: self.contract.version(),
                    data_contract: Some(self.contract.clone()),
                }))
            );
        })
    }

    /// The revisions of the contract keeping its history
    fn contract_history(&self, provider: &dyn ContextProvider) -> Result<(), Error> {
        let id = self.contract_with_history.id();
        let proof = self
            .platform
            .drive
            .prove_contract_history(id.to_buffer(), None, 0, None, None, self.version)
            .expect("expected to prove the contract's history");
        let request = GetDataContractHistoryRequest {
            version: Some(get_data_contract_history_request::Version::V0(
                GetDataContractHistoryRequestV0 {
                    id: id.to_vec(),
                    limit: None,
                    offset: None,
                    start_at_ms: 0,
                    prove: true,
                },
            )),
        };
        let response = GetDataContractHistoryResponse {
            version: Some(get_data_contract_history_response::Version::V0(
                get_data_contract_history_response::GetDataContractHistoryResponseV0 {
                    result: Some(
                        get_data_contract_history_response::get_data_contract_history_response_v0::Result::Proof(
                            self.signed(proof),
                        ),
                    ),
                    metadata: Some(self.metadata()),
                },
            )),
        };
        <DataContractHistory as FromProof<GetDataContractHistoryRequest>>::maybe_from_proof(
            request,
            response,
            Network::Testnet,
            self.version,
            provider,
        )
        .map(|history| {
            let history = history.expect("expected the contract's history");
            assert_eq!(
                history.get(&REVISION_TIME_MS),
                Some(&self.contract_with_history)
            );
        })
    }

    /// The page of every contract in state
    fn contracts_by_range(&self, provider: &dyn ContextProvider) -> Result<(), Error> {
        let limit = 10;
        let proof = self
            .platform
            .drive
            .prove_contracts_by_range(None, limit, false, None, self.version)
            .expect("expected to prove the page of contracts");
        let request = GetDataContractsByRangeRequest {
            version: Some(get_data_contracts_by_range_request::Version::V0(
                GetDataContractsByRangeRequestV0 {
                    limit: Some(limit as u32),
                    start: None,
                    ids_only: false,
                    prove: true,
                },
            )),
        };
        <DataContractsByRange as FromProof<GetDataContractsByRangeRequest>>::maybe_from_proof(
            request,
            self.contracts_response(proof),
            Network::Testnet,
            self.version,
            provider,
        )
        .map(|page| {
            let page = page.expect("expected the page of contracts");
            assert_eq!(
                page.0.get(&self.contract.id()),
                Some(&Some(self.contract.clone()))
            );
        })
    }

    /// The contract as the proof of the transition that created it carries it
    fn contract_create_outcome(&self, provider: &dyn ContextProvider) -> Result<(), Error> {
        let transition = StateTransition::DataContractCreate(DataContractCreateTransition::V0(
            DataContractCreateTransitionV0 {
                data_contract:
                    DataContractInSerializationFormat::try_from_data_contract_for_transition(
                        &self.contract,
                        self.version,
                    )
                    .expect("expected the contract in the format a transition carries"),
                identity_nonce: 0,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            },
        ));
        let proof = self
            .platform
            .drive
            .prove_state_transition(&transition, None, self.version)
            .expect("expected to prove the transition")
            .into_data()
            .expect("expected proof bytes");
        let request = BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition"),
        };
        let response = WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V0(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV0 {
                    result: Some(
                        wait_for_state_transition_result_response::wait_for_state_transition_result_response_v0::Result::Proof(
                            self.signed(proof),
                        ),
                    ),
                    metadata: Some(self.metadata()),
                    state_before_block: None,
                    transaction_receipt: None,
                },
            )),
        };
        <StateTransitionProofOutcome as FromProof<BroadcastStateTransitionRequest>>::maybe_from_proof(
            request,
            response,
            Network::Testnet,
            self.version,
            provider,
        )
        .map(|outcome| {
            let outcome = outcome.expect("expected the outcome of the transition");
            match outcome.into_result() {
                StateTransitionProofResult::VerifiedDataContract(contract) => {
                    assert_eq!(contract.id(), self.contract.id())
                }
                other => panic!("expected the contract, got {other:?}"),
            }
        })
    }

    /// Every reader of a proved contract, by name
    #[allow(clippy::type_complexity)]
    fn readers(
        &self,
    ) -> [(
        &'static str,
        Box<dyn Fn(&dyn ContextProvider) -> Result<(), Error> + '_>,
    ); 7] {
        [
            ("contract", Box::new(|provider| self.contract(provider))),
            (
                "contract with its bytes",
                Box::new(|provider| self.contract_with_bytes(provider)),
            ),
            ("contracts", Box::new(|provider| self.contracts(provider))),
            (
                "contracts latest versions",
                Box::new(|provider| self.contracts_latest_versions(provider)),
            ),
            (
                "contract history",
                Box::new(|provider| self.contract_history(provider)),
            ),
            (
                "contracts by range",
                Box::new(|provider| self.contracts_by_range(provider)),
            ),
            (
                "contract create outcome",
                Box::new(|provider| self.contract_create_outcome(provider)),
            ),
        ]
    }
}

fn signing_quorum() -> SigningQuorumContextProvider {
    SigningQuorumContextProvider {
        public_key: quorum_secret_key().public_key().to_bytes(),
    }
}

#[test]
fn should_give_the_contract_a_signed_proof_carries() {
    let state = ProvedState::new();
    for (reader, read) in state.readers() {
        read(&signing_quorum())
            .unwrap_or_else(|error| panic!("{reader}: expected the proof to verify: {error:?}"));
    }
}

#[test]
fn should_check_the_signature_before_building_a_contract_from_a_proof() {
    let state = ProvedState::new();
    state.replace_the_contracts_with_bytes_that_are_no_contract();

    // Every reader is tried, so that a failure names each reader that builds too early
    let mut built_too_early = Vec::new();
    for (reader, read) in state.readers() {
        // No key to check the signature with: the reader stops there, and has not read the
        // bytes that are no contract
        let error = read(&NoQuorumKeysContextProvider)
            .expect_err("the signature cannot be checked without the quorum's key");
        if !matches!(error, Error::QuorumKeyUnavailable { .. }) {
            built_too_early.push(format!("{reader}: {error:?}"));
        }

        // The key of the quorum that signed the root: the reader goes on to build the
        // contract, and refuses the bytes
        let error =
            read(&signing_quorum()).expect_err("bytes that are no contract build no contract");
        assert!(
            matches!(
                error,
                Error::DriveError { .. } | Error::ProtocolError { .. }
            ),
            "{reader}: expected the build to refuse the bytes once the signature verified, \
             got {error:?}"
        );
    }
    assert!(
        built_too_early.is_empty(),
        "expected each reader to stop at the quorum key before any contract is built: \
         {built_too_early:#?}"
    );
}

#[test]
fn should_refuse_a_proof_signed_by_another_quorum_before_building_a_contract() {
    let state = ProvedState::new();
    state.replace_the_contracts_with_bytes_that_are_no_contract();
    // A quorum the proofs are not signed by
    let another_quorum = SigningQuorumContextProvider {
        public_key: SecretKey::from_be_bytes(&[5; 32])
            .expect("a valid secret key")
            .public_key()
            .to_bytes(),
    };

    let mut built_too_early = Vec::new();
    for (reader, read) in state.readers() {
        let error = read(&another_quorum).expect_err("the signature is another quorum's");
        if !matches!(error, Error::InvalidSignature { .. }) {
            built_too_early.push(format!("{reader}: {error:?}"));
        }
    }
    assert!(
        built_too_early.is_empty(),
        "expected each reader to refuse the signature before any contract is built: \
         {built_too_early:#?}"
    );
}
