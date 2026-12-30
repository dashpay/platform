//! One or more requests per proved endpoint, with the `FromProof` implementation that reads
//! the answer.
//!
//! The seed generator (`rs-drive-abci/src/query/proof_fuzz_seeds.rs`) includes this file: it
//! answers every request from a populated Drive state, signs the answers and records them.
//! The fuzz target then verifies mutations of the recorded answers for the same requests.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::Arc;

use dapi_grpc::platform::v0::{
    get_contested_resource_identity_votes_request::GetContestedResourceIdentityVotesRequestV0,
    get_contested_resource_vote_state_request::{
        get_contested_resource_vote_state_request_v0::ResultType,
        GetContestedResourceVoteStateRequestV0,
    },
    get_contested_resource_voters_for_identity_request::GetContestedResourceVotersForIdentityRequestV0,
    get_contested_resources_request::GetContestedResourcesRequestV0,
    get_contract_execution_request::{
        get_contract_execution_request_v0::{self as code, Query as CodeQuery},
        GetContractExecutionRequestV0,
    },
    get_contract_document_removals_request::{
        get_contract_document_removals_request_v0::Selection as RemovalSelection, DocumentIds,
        GetContractDocumentRemovalsRequestV0, Page,
    },
    get_contract_group_members_request::{
        get_contract_group_members_request_v0::Members, ContractMembersQuery,
        DocumentTypeMembersQuery, GetContractGroupMembersRequestV0, TokenMembersQuery,
    },
    get_document_history_request::{
        get_document_history_request_v1::Filter, GetDocumentHistoryRequestV1,
    },
    get_identity_by_non_unique_public_key_hash_request::GetIdentityByNonUniquePublicKeyHashRequestV1,
    get_identity_by_non_unique_public_key_hash_request::GetIdentityByNonUniquePublicKeyHashRequestV2,
    get_identity_by_public_key_hash_request::{
        GetIdentityByPublicKeyHashRequestV0, GetIdentityByPublicKeyHashRequestV1,
    },
    get_identity_keys_request::{GetIdentityKeysRequestV0, GetIdentityKeysRequestV1},
    get_identity_request::{GetIdentityRequestV0, GetIdentityRequestV1},
    identity_key_selection::{
        self, CurrentContractBoundKey, LastKeyOfKind, SelectedKeys, Selection,
    },
    get_token_perpetual_distribution_last_claim_request::{
        ContractTokenInfo, GetTokenPerpetualDistributionLastClaimRequestV0,
    },
    get_vote_polls_by_end_date_request::GetVotePollsByEndDateRequestV0,
    key_request_type::Request as KeyRequest,
    *,
};
use dapi_grpc::platform::v0::{ContractModerationList, IdentityKeySelection};
use dapi_grpc::platform::VersionedGrpcResponse;
use dapi_grpc::Message;
use dash_platform_queries::documents::chained_document_query::ChainedDocumentQuery;
use dash_platform_queries::documents::composite_document_query::{
    CompositeBindingSource, CompositeSubQuery,
};
use dash_platform_queries::documents::document_query::{DocumentQuery, RankingDirection};
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::balances::total_single_token_balance::TotalSingleTokenBalance;
use dpp::dashcore::hashes::hash160;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_moment::RewardDistributionMoment;
use dpp::data_contract::config::moderation::ContractModerationListStatuses;
use dpp::data_contract::group::Group;
use dpp::data_contract::TokenConfiguration;
use dpp::identity::identities_contract_keys::IdentitiesContractKeys;
use dpp::identity::KeyType;
use dpp::platform_value::Value;
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier, Identity};
use dpp::platform_value::Bytes32;
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::module_hash;
use dpp::smart_contract::poll::ContractPollSubject;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_create_transition::{
    DocumentCreateTransition, DocumentCreateTransitionV0,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::tokens::contract_info::TokenContractInfo;
use dpp::version::{PlatformVersion, TryFromPlatformVersioned};
use dpp::voting::vote_polls::yes_no_vote_poll::YesNoVotePollPurpose;
use drive::grovedb::GroveTrunkQueryResult;
use drive::query::smart_contract_query::SmartContractQueryResult;
use drive::query::{
    HavingAggregate, HavingAggregateFunction, HavingClause, HavingOperator, HavingRightOperand,
    OrderClause, SelectProjection, WhereClause, WhereOperator,
};
use drive_proof_verifier::types::{
    contract_fee_shares::*, contract_groups::*, contract_moderation::*, data_contracts_by_range::*,
    data_contracts_latest_versions::*, emergency_switches::*, groups::*,
    identity_keys_remaining_budgets::*, identity_token_balance::*, private_document_entries::*, token_info::*, token_status::*,
    yes_no_vote_polls::*, *,
};
use drive_proof_verifier::{
    ChainedDocuments, CompositeDocuments, ContextProvider, ContextProviderError, DocumentAverage, DocumentCount,
    DocumentHavingEntries, DocumentRankedEntries, DocumentSplitAverages, DocumentSplitCounts,
    DocumentSplitSums, DocumentSum, Error, FromProof,
};

/// The network the recorded answers are verified for.
pub const NETWORK: Network = Network::Testnet;

/// The contracts the requests name, by the name the generator records them under.
pub type Contracts = BTreeMap<String, Arc<DataContract>>;

pub const DPNS: &str = "dpns";
pub const DASHPAY: &str = "dashpay";
pub const FEED: &str = "feed";
pub const LIKES: &str = "likes";
pub const RESTAURANTS: &str = "restaurants";
pub const TIP_JAR: &str = "tip-jar";
pub const GRADES: &str = "grades";
/// The type of [`DASHPAY`] whose documents are encrypted entries.
pub const PRIVATE_DOCUMENT_TYPE: &str = "privateContactRequest";
pub const HISTORY: &str = "history";
pub const MODERATED: &str = "moderated";
pub const TEAM: &str = "team";
pub const TOKENS: &str = "tokens";

/// Identities 1 to 3 exist, 9 does not.
pub const IDENTITIES: [[u8; 32]; 3] = [[1; 32], [2; 32], [3; 32]];
pub const ABSENT: [u8; 32] = [9; 32];
/// The data of a key only identity 1 has (the generator of secp256k1), and of a hash key
/// several identities share.
pub const UNIQUE_KEY: [u8; 33] = [
    0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87, 0x0b,
    0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16, 0xf8, 0x17,
    0x98,
];
pub const SHARED_KEY_HASH: [u8; 20] = [0x55; 20];
pub const BUDGETED_KEY_ID: u32 = 40;
/// The seed of the post-quantum key stored for a platform address.
pub const ADDRESS_KEY_SEED: [u8; 32] = [7; 32];
/// The hashes of two P2PKH platform addresses.
pub const ADDRESS_HASHES: [[u8; 20]; 2] = [[10; 20], [11; 20]];
pub const OUTPOINT: [u8; 36] = [6; 36];
pub const GROUP_ACTION: [u8; 32] = [0x31; 32];
pub const CONTRACT_GROUP: [u8; 32] = [0x32; 32];
pub const PROPOSER: [u8; 32] = [0x33; 32];
pub const BALANCE: [u8; 32] = [0x34; 32];
pub const NULLIFIER: [u8; 32] = [0x35; 32];
/// The module of the contract with code, [`TIP_JAR`], and one of the buckets it holds credits in.
pub const MODULE: [u8; 100] = [0x37; 100];
pub const BUCKET: &str = "tips";
/// The manifest its versions 1 and 2 are said to have.
pub const MANIFEST_HASH: [u8; 32] = [0x38; 32];
/// The receipts of two of its calls, and two calls it scheduled.
pub const RECEIPTS: [[u8; 32]; 2] = [[0x41; 32], [0x42; 32]];
pub const JOBS: [[u8; 32]; 2] = [[0x43; 32], [0x44; 32]];
pub const POST_A: [u8; 32] = [0xA1; 32];
pub const POST_B: [u8; 32] = [0xB2; 32];
/// The visit of restaurant alpha by 5 guests that identity 2 recorded.
pub const VISIT: [u8; 32] = [20; 32];
pub const CONTENDERS: [[u8; 32]; 2] = [[0x41; 32], [0x42; 32]];

/// The poll masternodes answer yes or no.
pub const PROPOSAL: YesNoVotePollPurpose = YesNoVotePollPurpose::DecisionProposal {
    document_id: Identifier::new([0x37; 32]),
};

/// The post-quantum key a platform address stores.
pub fn address_key() -> AddressPublicKey {
    AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &ADDRESS_KEY_SEED)
        .expect("a seed makes a key")
}

/// Knows the recorded contracts with their tokens, and answers `quorum_key` for any quorum.
pub struct Provider<'a> {
    pub contracts: &'a Contracts,
    pub quorum_key: Option<[u8; 48]>,
}

impl ContextProvider for Provider<'_> {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        let contract = self
            .contracts
            .values()
            .find(|contract| contract.id() == *id);
        Ok(contract.cloned())
    }

    fn get_token_configuration(
        &self,
        token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        let contract = &self.contracts[TOKENS];
        let token = contract.tokens().iter().find(|(position, _)| {
            calculate_token_id(contract.id().as_bytes(), **position) == token_id.to_buffer()
        });
        Ok(token.map(|(_, configuration)| configuration.clone()))
    }

    fn get_quorum_public_key(
        &self,
        _: u32,
        _: [u8; 32],
        _: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        self.quorum_key.ok_or_else(|| {
            ContextProviderError::InvalidQuorum("the quorum did not sign this root".to_string())
        })
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

type Verify = dyn Fn(&PlatformVersion, &[u8], &dyn ContextProvider) -> Result<Vec<String>, Error>
    + Send
    + Sync;

/// An input of the fuzz target: the name of a case, a zero byte and the GroveDB proof to answer
/// it with. The nightly run keeps inputs for good, so a case with inputs keeps its name.
pub fn input(case: &str, grovedb_proof: &[u8]) -> Vec<u8> {
    [case.as_bytes(), &[0], grovedb_proof].concat()
}

/// A request and the way its answer is read.
pub struct Case {
    pub name: &'static str,
    /// The protobuf name of [`Self::request`], such as `GetIdentityRequest`.
    pub request_type: &'static str,
    /// The encoded request.
    pub request: Vec<u8>,
    verify: Box<Verify>,
    signed_parts: fn(&[u8]) -> (Proof, ResponseMetadata),
}

impl Case {
    /// The name of the versioned message in [`Self::request`], such as `GetIdentityRequestV1`.
    pub fn versioned_request_type(&self) -> String {
        match self.request.first() {
            // Version N is field N + 1 of the request
            Some(key) if self.request_type.starts_with("Get") => {
                format!("{}V{}", self.request_type, (key >> 3) - 1)
            }
            _ => self.request_type.to_string(),
        }
    }

    /// Verifies the encoded `response`, returning the facts it proves in their debug form: one,
    /// the whole result, unless a proof of the request may leave facts out.
    pub fn verify(
        &self,
        platform_version: &PlatformVersion,
        response: &[u8],
        provider: &dyn ContextProvider,
    ) -> Result<Vec<String>, Error> {
        (self.verify)(platform_version, response, provider)
    }

    /// The proof and the metadata of the encoded `response`.
    pub fn signed_parts(&self, response: &[u8]) -> (Proof, ResponseMetadata) {
        (self.signed_parts)(response)
    }

    /// The encoded `response` with its proof and metadata replaced. Each response type holds
    /// them under its own field numbers, so they are found by their bytes.
    pub fn with_signed_parts(
        &self,
        response: &[u8],
        proof: &Proof,
        metadata: &ResponseMetadata,
    ) -> Vec<u8> {
        let (old_proof, old_metadata) = self.signed_parts(response);
        let (old_proof, old_metadata) = (old_proof.encode_to_vec(), old_metadata.encode_to_vec());
        let (proof, metadata) = (proof.encode_to_vec(), metadata.encode_to_vec());
        let mut message = response;
        let (version, mut fields) = next_field(&mut message);
        let mut body = Vec::with_capacity(response.len() + proof.len());
        while !fields.is_empty() {
            let (key, value) = next_field(&mut fields);
            let value = if value == old_proof {
                &proof
            } else if value == old_metadata {
                &metadata
            } else {
                value
            };
            put_field(&mut body, key, value);
        }
        let mut replaced = Vec::with_capacity(body.len() + 8);
        put_field(&mut replaced, version, &body);
        replaced
    }
}

/// Takes one length-delimited protobuf field off `bytes`, returning its key and value.
fn next_field<'a>(bytes: &mut &'a [u8]) -> (u8, &'a [u8]) {
    let key = bytes[0];
    assert!(key < 0x80 && key & 7 == 2, "not a length-delimited field");
    let length_bytes = 1 + bytes[1..].iter().take_while(|byte| **byte >= 0x80).count();
    let length = bytes[1..=length_bytes]
        .iter()
        .rev()
        .fold(0, |length, byte| length << 7 | usize::from(byte & 0x7F));
    let (value, rest) = bytes[1 + length_bytes..].split_at(length);
    *bytes = rest;
    (key, value)
}

fn put_field(bytes: &mut Vec<u8>, key: u8, value: &[u8]) {
    bytes.push(key);
    let mut length = value.len();
    while length >= 0x80 {
        bytes.push(length as u8 | 0x80);
        length >>= 7;
    }
    bytes.push(length as u8);
    bytes.extend_from_slice(value);
}

fn signed_parts<R: VersionedGrpcResponse + Message + Default>(
    response: &[u8],
) -> (Proof, ResponseMetadata) {
    let response = R::decode(response).expect("a response decodes");
    let Ok(proof) = response.proof() else {
        panic!("the response carries no proof")
    };
    let Ok(metadata) = response.metadata() else {
        panic!("the response carries no metadata")
    };
    (proof.clone(), metadata.clone())
}

fn whole<T: Debug>(proven: Option<T>) -> Vec<String> {
    vec![format!("{proven:?}")]
}

/// The facts of the top of the address tree. A proof may cut the tree off higher than Drive
/// does: it then names the node to go on from, and proves neither the presence nor the absence
/// of the addresses below that.
fn trunk_facts(proven: Option<GroveTrunkQueryResult>) -> Vec<String> {
    let trunk = proven.expect("a trunk is always proved");
    let mut facts: Vec<_> = trunk
        .elements
        .iter()
        .map(|(address, element)| format!("{address:?}: {element:?}"))
        .collect();
    let absent = [&[0][..], &ABSENT[..20]].concat();
    for address in ADDRESS_HASHES.map(address).into_iter().chain([absent]) {
        if !trunk.elements.contains_key(&address) && trunk.trace_key_to_leaf(&address).is_none() {
            facts.push(format!("{address:?} is absent"));
        }
    }
    facts
}

/// The stored form of a P2PKH address.
fn address(hash: [u8; 20]) -> Vec<u8> {
    PlatformAddress::P2pkh(hash).to_bytes()
}

/// [`signed_parts`] of the one response the trait does not cover, as its first version holds
/// two proofs.
fn shared_key_signed_parts(response: &[u8]) -> (Proof, ResponseMetadata) {
    use get_identity_by_non_unique_public_key_hash_response::{
        get_identity_by_non_unique_public_key_hash_response_v1::Result::Proof as V1Proof,
        get_identity_by_non_unique_public_key_hash_response_v2::Result::Proof as V2Proof, Version,
    };
    let response =
        GetIdentityByNonUniquePublicKeyHashResponse::decode(response).expect("a response decodes");
    let (proof, metadata) = match response.version {
        Some(Version::V1(response)) => match response.result {
            Some(V1Proof(proof)) => (proof, response.metadata),
            _ => panic!("the response is not proved"),
        },
        Some(Version::V2(response)) => match response.result {
            Some(V2Proof(proof)) => (proof, response.metadata),
            _ => panic!("the response is not proved"),
        },
        _ => panic!("no case makes a V0 request"),
    };
    (proof, metadata.expect("the response carries metadata"))
}

fn new_case<T, Q>(
    name: &'static str,
    wire_request: impl Message,
    query: Q,
    signed_parts: fn(&[u8]) -> (Proof, ResponseMetadata),
    facts: fn(Option<T>) -> Vec<String>,
) -> Case
where
    T: FromProof<Q, Request = Q> + 'static,
    T::Response: Message + Default,
    Q: Clone + Send + Sync + 'static,
{
    fn type_name<M>(_: &M) -> &'static str {
        std::any::type_name::<M>()
            .rsplit("::")
            .next()
            .expect("a type has a name")
    }
    Case {
        name,
        request_type: type_name(&wire_request),
        request: wire_request.encode_to_vec(),
        verify: Box::new(move |platform_version, response, provider| {
            let response =
                T::Response::decode(response).map_err(|error| Error::ResponseDecodeError {
                    error: error.to_string(),
                })?;
            T::maybe_from_proof(query.clone(), response, NETWORK, platform_version, provider)
                .map(facts)
        }),
        signed_parts,
    }
}

/// A case whose query is the wire request itself.
fn case<T, R>(name: &'static str, request: impl Into<R>) -> Case
where
    T: FromProof<R, Request = R> + Debug + 'static,
    T::Response: VersionedGrpcResponse + Message + Default,
    R: Message + Clone + 'static,
{
    let request = request.into();
    new_case::<T, R>(
        name,
        request.clone(),
        request,
        signed_parts::<T::Response>,
        whole,
    )
}

/// A case whose query is encoded into a `GetDocumentsRequest`.
fn documents<T, Q>(name: &'static str, query: Q, platform_version: &PlatformVersion) -> Case
where
    T: FromProof<Q, Request = Q, Response = GetDocumentsResponse> + Debug + 'static,
    Q: Clone + Send + Sync + 'static,
    GetDocumentsRequest: TryFromPlatformVersioned<Q>,
    <GetDocumentsRequest as TryFromPlatformVersioned<Q>>::Error: Debug,
{
    let request = GetDocumentsRequest::try_from_platform_versioned(query.clone(), platform_version)
        .unwrap_or_else(|error| panic!("{name} does not encode: {error:?}"));
    new_case::<T, Q>(
        name,
        request,
        query,
        signed_parts::<GetDocumentsResponse>,
        whole,
    )
}

fn equal(field: &str, value: impl Into<Value>) -> WhereClause {
    WhereClause {
        field: field.to_string(),
        operator: WhereOperator::Equal,
        value: value.into(),
    }
}

fn ascending(field: &str) -> OrderClause {
    OrderClause {
        field: field.to_string(),
        ascending: true,
    }
}

/// Every request, over `contracts`.
pub fn cases(contracts: &Contracts, platform_version: &PlatformVersion) -> Vec<Case> {
    let mut cases = identity_cases(contracts);
    cases.extend(contract_cases(contracts));
    cases.extend(contract_code_cases(contracts));
    cases.extend(moderation_cases(contracts));
    cases.extend(token_cases(contracts));
    cases.extend(voting_cases(contracts, platform_version));
    cases.extend(address_and_shielded_cases());
    cases.extend(system_cases());
    cases.extend(document_cases(contracts, platform_version));
    cases.extend(outcome_cases(contracts));
    cases
}

fn identity_cases(contracts: &Contracts) -> Vec<Case> {
    let id = IDENTITIES[0].to_vec();
    let ids = [IDENTITIES[0], IDENTITIES[1], ABSENT]
        .map(Vec::from)
        .to_vec();
    let all_keys = Some(KeyRequestType {
        request: Some(KeyRequest::AllKeys(AllKeys {})),
    });
    let selected_keys = IdentityKeySelection {
        selection: Some(Selection::SelectedKeys(SelectedKeys {
            key_ids: vec![0, 99],
            last_of_kinds: vec![LastKeyOfKind {
                purpose: KeyPurpose::Transfer as i32,
                security_level: None,
            }],
            current_contract_bound: vec![CurrentContractBoundKey {
                contract_id: contracts[DASHPAY].id().to_vec(),
                document_type_name: Some("contactRequest".to_string()),
                purpose: KeyPurpose::Encryption as i32,
            }],
        })),
    };
    let shared_key_with_keys = GetIdentityByNonUniquePublicKeyHashRequest::from(
        GetIdentityByNonUniquePublicKeyHashRequestV2 {
            public_key_hash: SHARED_KEY_HASH.to_vec(),
            start_after: None,
            prove: true,
            keys: Some(selected_keys.clone()),
        },
    );
    let shared_key = GetIdentityByNonUniquePublicKeyHashRequest::from(
        GetIdentityByNonUniquePublicKeyHashRequestV1 {
            public_key_hash: SHARED_KEY_HASH.to_vec(),
            start_after: None,
            prove: true,
        },
    );
    vec![
        case::<Identity, GetIdentityRequest>(
            "identity",
            GetIdentityRequestV0 {
                id: id.clone(),
                prove: true,
            },
        ),
        case::<Identity, GetIdentityRequest>(
            "identity-absent",
            GetIdentityRequestV0 {
                id: ABSENT.to_vec(),
                prove: true,
            },
        ),
        case::<Identity, GetIdentityByPublicKeyHashRequest>(
            "identity-by-unique-key",
            GetIdentityByPublicKeyHashRequestV0 {
                public_key_hash: hash160::Hash::hash(&UNIQUE_KEY).to_byte_array().to_vec(),
                prove: true,
            },
        ),
        new_case::<Identity, _>(
            "identity-by-shared-key",
            shared_key.clone(),
            shared_key,
            shared_key_signed_parts,
            whole,
        ),
        case::<IdentityWithKeys, GetIdentityRequest>(
            "identity-with-keys",
            GetIdentityRequestV1 {
                id: id.clone(),
                prove: true,
                keys: Some(selected_keys.clone()),
            },
        ),
        case::<IdentityWithKeys, GetIdentityRequest>(
            "identity-with-all-keys",
            GetIdentityRequestV1 {
                id: id.clone(),
                prove: true,
                keys: Some(IdentityKeySelection {
                    selection: Some(Selection::AllKeys(identity_key_selection::AllKeys {})),
                }),
            },
        ),
        case::<IdentityWithKeys, GetIdentityByPublicKeyHashRequest>(
            "identity-with-keys-by-unique-key",
            GetIdentityByPublicKeyHashRequestV1 {
                public_key_hash: hash160::Hash::hash(&UNIQUE_KEY).to_byte_array().to_vec(),
                prove: true,
                keys: Some(selected_keys.clone()),
            },
        ),
        new_case::<IdentityWithKeys, _>(
            "identity-with-keys-by-shared-key",
            shared_key_with_keys.clone(),
            shared_key_with_keys,
            shared_key_signed_parts,
            whole,
        ),
        case::<IdentityKeysPage, GetIdentityKeysRequest>(
            "identity-keys-page",
            GetIdentityKeysRequestV1 {
                identity_id: id.clone(),
                request_type: all_keys.clone(),
                limit: None,
                offset: None,
                prove: true,
                start_after_key_id: Some(1),
            },
        ),
        case::<IdentityPublicKeys, GetIdentityKeysRequest>(
            "identity-keys",
            GetIdentityKeysRequestV0 {
                identity_id: id.clone(),
                request_type: all_keys,
                limit: None,
                offset: None,
                prove: true,
            },
        ),
        case::<IdentityPublicKeys, GetIdentityKeysRequest>(
            "identity-specific-keys",
            GetIdentityKeysRequestV0 {
                identity_id: id.clone(),
                request_type: Some(KeyRequestType {
                    request: Some(KeyRequest::SpecificKeys(SpecificKeys {
                        key_ids: vec![0, 1],
                    })),
                }),
                limit: None,
                offset: None,
                prove: true,
            },
        ),
        case::<IdentityKeysRemainingBudgets, GetIdentityKeysRemainingBudgetsRequest>(
            "identity-key-budgets",
            get_identity_keys_remaining_budgets_request::GetIdentityKeysRemainingBudgetsRequestV0 {
                identity_id: id.clone(),
                key_ids: vec![BUDGETED_KEY_ID, 0],
                prove: true,
            },
        ),
        case::<IdentityBalance, GetIdentityBalanceRequest>(
            "identity-balance",
            get_identity_balance_request::GetIdentityBalanceRequestV0 {
                id: id.clone(),
                prove: true,
            },
        ),
        case::<IdentityBalances, GetIdentitiesBalancesRequest>(
            "identities-balances",
            get_identities_balances_request::GetIdentitiesBalancesRequestV0 { ids, prove: true },
        ),
        case::<IdentityBalanceAndRevision, GetIdentityBalanceAndRevisionRequest>(
            "identity-balance-and-revision",
            get_identity_balance_and_revision_request::GetIdentityBalanceAndRevisionRequestV0 {
                id: id.clone(),
                prove: true,
            },
        ),
        case::<IdentityNonceFetcher, GetIdentityNonceRequest>(
            "identity-nonce",
            get_identity_nonce_request::GetIdentityNonceRequestV0 {
                identity_id: id.clone(),
                prove: true,
            },
        ),
        case::<IdentityContractNonceFetcher, GetIdentityContractNonceRequest>(
            "identity-contract-nonce",
            get_identity_contract_nonce_request::GetIdentityContractNonceRequestV0 {
                identity_id: id.clone(),
                contract_id: contracts[DPNS].id().to_vec(),
                prove: true,
            },
        ),
        case::<IdentitiesContractKeys, GetIdentitiesContractKeysRequest>(
            "identities-contract-keys",
            get_identities_contract_keys_request::GetIdentitiesContractKeysRequestV0 {
                identities_ids: vec![id],
                contract_id: contracts[DASHPAY].id().to_vec(),
                document_type_name: Some("contactRequest".to_string()),
                purposes: vec![KeyPurpose::Encryption as i32, KeyPurpose::Decryption as i32],
                prove: true,
            },
        ),
    ]
}

fn contract_cases(contracts: &Contracts) -> Vec<Case> {
    let id = contracts[LIKES].id().to_vec();
    let ids = vec![id.clone(), contracts[TOKENS].id().to_vec(), ABSENT.to_vec()];
    let history = contracts[HISTORY].id().to_vec();
    vec![
        case::<DataContract, GetDataContractRequest>(
            "data-contract",
            get_data_contract_request::GetDataContractRequestV0 {
                id: id.clone(),
                prove: true,
            },
        ),
        case::<DataContracts, GetDataContractsRequest>(
            "data-contracts",
            get_data_contracts_request::GetDataContractsRequestV0 {
                ids: ids.clone(),
                prove: true,
            },
        ),
        case::<DataContractsLatestVersions, GetDataContractsLatestVersionsRequest>(
            "data-contracts-latest-versions",
            get_data_contracts_latest_versions_request::GetDataContractsLatestVersionsRequestV0 {
                ids,
                include_contracts: true,
                prove: true,
            },
        ),
        case::<DataContractsByRange, GetDataContractsByRangeRequest>(
            "data-contracts-by-range",
            get_data_contracts_by_range_request::GetDataContractsByRangeRequestV0 {
                limit: Some(3),
                start: None,
                ids_only: false,
                prove: true,
            },
        ),
        case::<DataContractHistory, GetDataContractHistoryRequest>(
            "data-contract-history",
            get_data_contract_history_request::GetDataContractHistoryRequestV0 {
                id: history.clone(),
                limit: Some(5),
                offset: None,
                start_at_ms: 0,
                prove: true,
            },
        ),
        case::<DocumentHistory, GetDocumentHistoryRequest>(
            "document-history",
            GetDocumentHistoryRequestV1 {
                data_contract_id: history,
                document_type_name: "entry".to_string(),
                document_id: POST_A.to_vec(),
                limit: Some(5),
                prove: true,
                filter: Some(Filter::StartAtMs(0)),
            },
        ),
        case::<ContractGroupInfo, GetContractGroupInfoRequest>(
            "contract-group-info",
            get_contract_group_info_request::GetContractGroupInfoRequestV0 {
                contract_group_id: CONTRACT_GROUP.to_vec(),
                prove: true,
            },
        ),
        case::<PrivateDocumentEntries, GetPrivateDocumentEntriesRequest>(
            "private-document-entries",
            get_private_document_entries_request::GetPrivateDocumentEntriesRequestV1 {
                data_contract_id: contracts[DASHPAY].id().to_vec(),
                document_type_name: PRIVATE_DOCUMENT_TYPE.to_string(),
                bucket: 0,
                start_position: 0,
                prove: true,
            },
        ),
        contract_group_members(
            "contract-group-contracts",
            Members::Contracts(ContractMembersQuery { start_after: None }),
        ),
        contract_group_members(
            "contract-group-document-types",
            Members::DocumentTypes(DocumentTypeMembersQuery { start_after: None }),
        ),
        contract_group_members(
            "contract-group-tokens",
            Members::Tokens(TokenMembersQuery { start_after: None }),
        ),
        case::<ContractGroupMembershipsForContract, GetContractGroupsForContractRequest>(
            "contract-groups-for-contract",
            get_contract_groups_for_contract_request::GetContractGroupsForContractRequestV0 {
                contract_id: id,
                prove: true,
            },
        ),
    ]
}

fn contract_group_members(name: &'static str, members: Members) -> Case {
    case::<ContractGroupMembersPage, GetContractGroupMembersRequest>(
        name,
        GetContractGroupMembersRequestV0 {
            contract_group_id: CONTRACT_GROUP.to_vec(),
            members: Some(members),
            limit: Some(5),
            prove: true,
        },
    )
}

/// What the evonodes vote about when they say that `version` of a contract is ready.
pub fn version_is_ready(version: u32) -> ContractPollSubject {
    ContractPollSubject::VersionReady {
        version,
        manifest_hash: Bytes32::new(MANIFEST_HASH),
    }
}

/// The poll about `version` of the contract with code.
pub fn code_poll_id(contracts: &Contracts, version: u32) -> Identifier {
    version_is_ready(version)
        .poll_id(contracts[TIP_JAR].id())
        .expect("a poll has an id")
}

/// Everything a node proves about contracts with code.
fn contract_code_cases(contracts: &Contracts) -> Vec<Case> {
    let contract_id = contracts[TIP_JAR].id().to_vec();
    let poll_id = code_poll_id(contracts, 2).to_vec();
    let limit = Some(5);
    [
        (
            "contract-code-state",
            CodeQuery::State(code::State {
                contract_id: contract_id.clone(),
            }),
        ),
        (
            "contract-code-state-absent",
            CodeQuery::State(code::State {
                contract_id: contracts[LIKES].id().to_vec(),
            }),
        ),
        (
            "contract-code-versions",
            CodeQuery::Versions(code::Versions {
                contract_id: contract_id.clone(),
                start_after: Some(1),
                limit,
            }),
        ),
        (
            "contract-code-modules",
            CodeQuery::Modules(code::Modules {
                code_hashes: vec![module_hash(&MODULE).to_vec(), ABSENT.to_vec()],
            }),
        ),
        (
            "contract-code-credits",
            CodeQuery::Credits(code::Credits {
                contract_id: contract_id.clone(),
                buckets: vec![BUCKET.to_string(), "empty".to_string()],
            }),
        ),
        (
            "contract-code-buckets",
            CodeQuery::Buckets(code::Buckets {
                contract_id: contract_id.clone(),
                start_after: None,
                limit,
            }),
        ),
        (
            "contract-code-receipts",
            CodeQuery::Receipts(code::Receipts {
                contract_id: contract_id.clone(),
                receipt_ids: vec![RECEIPTS[0].to_vec(), ABSENT.to_vec()],
            }),
        ),
        (
            "contract-code-jobs",
            CodeQuery::Jobs(code::Jobs {
                contract_id: contract_id.clone(),
                start_after: Some(JOBS[0].to_vec()),
                limit,
            }),
        ),
        (
            "contract-code-job",
            CodeQuery::Job(code::Job {
                contract_id,
                job_id: JOBS[0].to_vec(),
            }),
        ),
        (
            "contract-code-polls",
            CodeQuery::Polls(code::Polls {
                poll_ids: vec![poll_id.clone(), ABSENT.to_vec()],
            }),
        ),
        (
            "contract-code-open-polls",
            CodeQuery::OpenPolls(code::OpenPolls {
                start_after: None,
                limit,
            }),
        ),
        (
            "contract-code-poll-votes",
            CodeQuery::PollVotes(code::PollVotes {
                poll_id: poll_id.clone(),
                start_after: None,
                limit,
            }),
        ),
        (
            "contract-code-poll-vote",
            CodeQuery::PollVote(code::PollVote {
                poll_id,
                pro_tx_hash: PROPOSER.to_vec(),
            }),
        ),
    ]
    .into_iter()
    .map(|(name, query)| {
        case::<SmartContractQueryResult, GetContractExecutionRequest>(
            name,
            GetContractExecutionRequestV0 {
                query: Some(query),
                prove: true,
            },
        )
    })
    .collect()
}

fn moderation_cases(contracts: &Contracts) -> Vec<Case> {
    let moderated = contracts[MODERATED].id().to_vec();
    let team = contracts[TEAM].id().to_vec();
    let removals = |name, selection| {
        case::<ContractDocumentRemovals, GetContractDocumentRemovalsRequest>(
            name,
            GetContractDocumentRemovalsRequestV0 {
                contract_id: team.clone(),
                document_type_name: "post".to_string(),
                selection: Some(selection),
                prove: true,
            },
        )
    };
    let entries = |name, list: ContractModerationList| {
        case::<ContractModerationEntries, GetContractModerationEntriesRequest>(
            name,
            get_contract_moderation_entries_request::GetContractModerationEntriesRequestV0 {
                contract_id: moderated.clone(),
                list: list as i32,
                start_after: None,
                limit: Some(5),
                prove: true,
            },
        )
    };
    let fee_share_holding = |name, identity_id: [u8; 32]| {
        case::<ContractFeeShareHoldingState, GetContractFeeShareHoldingRequest>(
            name,
            get_contract_fee_share_holding_request::GetContractFeeShareHoldingRequestV0 {
                contract_id: team.clone(),
                identity_id: identity_id.to_vec(),
                prove: true,
            },
        )
    };
    let fee_share_holders = |name, start_after: Option<[u8; 32]>| {
        case::<ContractFeeShareHolders, GetContractFeeShareHoldersRequest>(
            name,
            get_contract_fee_share_holders_request::GetContractFeeShareHoldersRequestV0 {
                contract_id: team.clone(),
                start_after: start_after.map(Vec::from),
                limit: Some(2),
                prove: true,
            },
        )
    };
    let fee_share_offers = |name, start_after: Option<[u8; 32]>, limit| {
        case::<ContractFeeShareOffers, GetContractFeeShareOffersRequest>(
            name,
            get_contract_fee_share_offers_request::GetContractFeeShareOffersRequestV0 {
                contract_id: team.clone(),
                start_after: start_after.map(Vec::from),
                limit: Some(limit),
                prove: true,
            },
        )
    };
    vec![
        case::<ContractModerationListStatuses, GetContractModerationStatusRequest>(
            "contract-moderation-status",
            get_contract_moderation_status_request::GetContractModerationStatusRequestV0 {
                contract_id: moderated.clone(),
                identity_id: IDENTITIES[1].to_vec(),
                lists: vec![
                    ContractModerationList::Banlist as i32,
                    ContractModerationList::Suspensions as i32,
                    ContractModerationList::Warnings as i32,
                ],
                prove: true,
            },
        ),
        entries("contract-bans", ContractModerationList::Banlist),
        entries("contract-suspensions", ContractModerationList::Suspensions),
        entries("contract-warnings", ContractModerationList::Warnings),
        removals(
            "contract-document-removals",
            RemovalSelection::DocumentIds(DocumentIds {
                document_ids: vec![POST_A.to_vec(), ABSENT.to_vec()],
            }),
        ),
        removals(
            "contract-document-removals-page",
            RemovalSelection::Page(Page {
                start_after: None,
                limit: Some(5),
            }),
        ),
        case::<ContractTeamActions, GetContractTeamActionsRequest>(
            "contract-team-actions",
            get_contract_team_actions_request::GetContractTeamActionsRequestV0 {
                contract_id: team.clone(),
                status: 0,
                start_at_action_id: None,
                count: Some(5),
                prove: true,
            },
        ),
        case::<ContractTeamActionSigners, GetContractTeamActionSignersRequest>(
            "contract-team-action-signers",
            get_contract_team_action_signers_request::GetContractTeamActionSignersRequestV0 {
                contract_id: team.clone(),
                status: 0,
                action_id: IDENTITIES[0].to_vec(),
                prove: true,
            },
        ),
        case::<ContractModerationActionCounts, GetContractModerationActionCountsRequest>(
            "contract-moderation-action-counts",
            get_contract_moderation_action_counts_request::GetContractModerationActionCountsRequestV0 {
                contract_id: team.clone(),
                prove: true,
            },
        ),
        case::<ContractFeePots, GetContractFeePotsRequest>(
            "contract-fee-pots",
            get_contract_fee_pots_request::GetContractFeePotsRequestV0 {
                contract_id: team.clone(),
                prove: true,
            },
        ),
        fee_share_holding("contract-fee-share-holding", IDENTITIES[1]),
        // Proves the pot and what was paid out of it, beside the absence of a holding
        fee_share_holding("contract-fee-share-holding-of-another", ABSENT),
        fee_share_holders("contract-fee-share-holders", None),
        fee_share_holders("contract-fee-share-holders-after", Some(IDENTITIES[1])),
        // The first and the third holder offer shares
        fee_share_offers("contract-fee-share-offers", None, 2),
        // One offer, then the end of the offers
        fee_share_offers("contract-fee-share-offers-after", Some(IDENTITIES[0]), 2),
        // A page of one that ends before the last offer
        fee_share_offers("contract-fee-share-offers-first", None, 1),
    ]
}

fn token_cases(contracts: &Contracts) -> Vec<Case> {
    let contract_id = contracts[TOKENS].id();
    let token = |position| calculate_token_id(contract_id.as_bytes(), position).to_vec();
    let token_ids = vec![token(0), token(1), token(2)];
    let identity_ids = IDENTITIES.map(Vec::from).to_vec();
    let identity_id = IDENTITIES[1].to_vec();
    let contract_id = contract_id.to_vec();
    vec![
        case::<IdentityTokenBalances, GetIdentityTokenBalancesRequest>(
            "identity-token-balances",
            get_identity_token_balances_request::GetIdentityTokenBalancesRequestV0 {
                identity_id: identity_id.clone(),
                token_ids: token_ids.clone(),
                prove: true,
            },
        ),
        case::<IdentitiesTokenBalances, GetIdentitiesTokenBalancesRequest>(
            "identities-token-balances",
            get_identities_token_balances_request::GetIdentitiesTokenBalancesRequestV0 {
                token_id: token(0),
                identity_ids: identity_ids.clone(),
                prove: true,
            },
        ),
        case::<IdentityTokenInfos, GetIdentityTokenInfosRequest>(
            "identity-token-infos",
            get_identity_token_infos_request::GetIdentityTokenInfosRequestV0 {
                identity_id: identity_id.clone(),
                token_ids: token_ids.clone(),
                prove: true,
            },
        ),
        case::<IdentitiesTokenInfos, GetIdentitiesTokenInfosRequest>(
            "identities-token-infos",
            get_identities_token_infos_request::GetIdentitiesTokenInfosRequestV0 {
                token_id: token(0),
                identity_ids,
                prove: true,
            },
        ),
        case::<TokenStatuses, GetTokenStatusesRequest>(
            "token-statuses",
            get_token_statuses_request::GetTokenStatusesRequestV0 {
                token_ids: token_ids.clone(),
                prove: true,
            },
        ),
        case::<TokenDirectPurchasePrices, GetTokenDirectPurchasePricesRequest>(
            "token-direct-purchase-prices",
            get_token_direct_purchase_prices_request::GetTokenDirectPurchasePricesRequestV0 {
                token_ids,
                prove: true,
            },
        ),
        case::<TokenContractInfo, GetTokenContractInfoRequest>(
            "token-contract-info",
            get_token_contract_info_request::GetTokenContractInfoRequestV0 {
                token_id: token(0),
                prove: true,
            },
        ),
        case::<TokenPreProgrammedDistributions, GetTokenPreProgrammedDistributionsRequest>(
            "token-pre-programmed-distributions",
            get_token_pre_programmed_distributions_request::GetTokenPreProgrammedDistributionsRequestV0 {
                token_id: token(2),
                start_at_info: None,
                limit: Some(5),
                prove: true,
            },
        ),
        case::<RewardDistributionMoment, GetTokenPerpetualDistributionLastClaimRequest>(
            "token-perpetual-distribution-last-claim",
            GetTokenPerpetualDistributionLastClaimRequestV0 {
                token_id: token(1),
                contract_info: Some(ContractTokenInfo {
                    contract_id: contract_id.clone(),
                    token_contract_position: 1,
                }),
                identity_id,
                prove: true,
            },
        ),
        case::<TotalSingleTokenBalance, GetTokenTotalSupplyRequest>(
            "token-total-supply",
            get_token_total_supply_request::GetTokenTotalSupplyRequestV0 {
                token_id: token(0),
                prove: true,
            },
        ),
        case::<Group, GetGroupInfoRequest>(
            "group-info",
            get_group_info_request::GetGroupInfoRequestV0 {
                contract_id: contract_id.clone(),
                group_contract_position: 1,
                prove: true,
            },
        ),
        case::<Groups, GetGroupInfosRequest>(
            "group-infos",
            get_group_infos_request::GetGroupInfosRequestV0 {
                contract_id: contract_id.clone(),
                start_at_group_contract_position: None,
                count: Some(5),
                prove: true,
            },
        ),
        case::<GroupActions, GetGroupActionsRequest>(
            "group-actions",
            get_group_actions_request::GetGroupActionsRequestV0 {
                contract_id: contract_id.clone(),
                group_contract_position: 1,
                status: 0,
                start_at_action_id: None,
                count: Some(5),
                prove: true,
            },
        ),
        case::<GroupActionSigners, GetGroupActionSignersRequest>(
            "group-action-signers",
            get_group_action_signers_request::GetGroupActionSignersRequestV0 {
                contract_id,
                group_contract_position: 1,
                status: 0,
                action_id: GROUP_ACTION.to_vec(),
                prove: true,
            },
        ),
    ]
}

fn voting_cases(contracts: &Contracts, platform_version: &PlatformVersion) -> Vec<Case> {
    let vote_poll_id = PROPOSAL
        .unique_id(platform_version)
        .expect("a poll has an id")
        .to_vec();
    let contract_id = contracts[DPNS].id().to_vec();
    let index_value = |text: &str| {
        dpp::bincode::encode_to_vec(
            Value::Text(text.to_string()),
            dpp::bincode::config::standard(),
        )
        .expect("an index value encodes")
    };
    let name = || vec![index_value("dash"), index_value("quantum")];
    let document_type_name = "domain".to_string();
    let index_name = "parentNameAndLabel".to_string();
    let vote_state = |name_of_case, result_type: ResultType, index_values| {
        case::<Contenders, GetContestedResourceVoteStateRequest>(
            name_of_case,
            GetContestedResourceVoteStateRequestV0 {
                contract_id: contract_id.clone(),
                document_type_name: document_type_name.clone(),
                index_name: index_name.clone(),
                index_values,
                result_type: result_type as i32,
                allow_include_locked_and_abstaining_vote_tally: true,
                start_at_identifier_info: None,
                count: Some(5),
                prove: true,
            },
        )
    };
    vec![
        vote_state("contest-documents", ResultType::Documents, name()),
        vote_state("contest-tally", ResultType::VoteTally, name()),
        vote_state(
            "contest-documents-and-tally",
            ResultType::DocumentsAndVoteTally,
            name(),
        ),
        vote_state(
            "contest-absent",
            ResultType::DocumentsAndVoteTally,
            vec![index_value("dash"), index_value("nobody")],
        ),
        case::<ContestedResources, GetContestedResourcesRequest>(
            "contested-resources",
            GetContestedResourcesRequestV0 {
                contract_id: contract_id.clone(),
                document_type_name: document_type_name.clone(),
                index_name: index_name.clone(),
                start_index_values: vec![index_value("dash")],
                end_index_values: vec![],
                start_at_value_info: None,
                count: Some(5),
                order_ascending: true,
                prove: true,
            },
        ),
        case::<Voters, GetContestedResourceVotersForIdentityRequest>(
            "contest-voters",
            GetContestedResourceVotersForIdentityRequestV0 {
                contract_id: contract_id.clone(),
                document_type_name: document_type_name.clone(),
                index_name: index_name.clone(),
                index_values: name(),
                contestant_id: CONTENDERS[0].to_vec(),
                start_at_identifier_info: None,
                count: Some(5),
                order_ascending: true,
                prove: true,
            },
        ),
        case::<ResourceVotesByIdentity, GetContestedResourceIdentityVotesRequest>(
            "votes-by-identity",
            GetContestedResourceIdentityVotesRequestV0 {
                identity_id: PROPOSER.to_vec(),
                limit: Some(5),
                offset: None,
                order_ascending: true,
                start_at_vote_poll_id_info: None,
                prove: true,
            },
        ),
        case::<VotePollsGroupedByTimestamp, GetVotePollsByEndDateRequest>(
            "vote-polls-by-end-date",
            GetVotePollsByEndDateRequestV0 {
                start_time_info: None,
                end_time_info: None,
                limit: Some(5),
                offset: None,
                ascending: true,
                prove: true,
            },
        ),
        case::<YesNoVotePollState, GetYesNoVotePollStateRequest>(
            "yes-no-poll",
            get_yes_no_vote_poll_state_request::GetYesNoVotePollStateRequestV0 {
                vote_poll_id: vote_poll_id.clone(),
                prove: true,
            },
        ),
        case::<MasternodeYesNoVote, GetMasternodeYesNoVoteRequest>(
            "masternode-yes-no-vote",
            get_masternode_yes_no_vote_request::GetMasternodeYesNoVoteRequestV0 {
                pro_tx_hash: PROPOSER.to_vec(),
                vote_poll_id,
                prove: true,
            },
        ),
        case::<EmergencySwitchStatuses, GetEmergencySwitchesRequest>(
            "emergency-switches",
            get_emergency_switches_request::GetEmergencySwitchesRequestV0 { prove: true },
        ),
        case::<EmergencySwitchFlips, GetEmergencySwitchFlipsRequest>(
            "emergency-switch-flips",
            get_emergency_switch_flips_request::GetEmergencySwitchFlipsRequestV0 {
                switch_id: 1,
                start_at_pro_tx_hash: None,
                start_at_included: false,
                limit: Some(5),
                prove: true,
            },
        ),
        case::<PrefundedSpecializedBalance, GetPrefundedSpecializedBalanceRequest>(
            "prefunded-specialized-balance",
            get_prefunded_specialized_balance_request::GetPrefundedSpecializedBalanceRequestV0 {
                id: BALANCE.to_vec(),
                prove: true,
            },
        ),
    ]
}

fn address_and_shielded_cases() -> Vec<Case> {
    let trunk_request = GetAddressesTrunkStateRequest::from(
        get_addresses_trunk_state_request::GetAddressesTrunkStateRequestV0 {},
    );
    let addresses = ADDRESS_HASHES.map(address).to_vec();
    vec![
        case::<AddressInfo, GetAddressInfoRequest>(
            "address-info",
            get_address_info_request::GetAddressInfoRequestV0 {
                address: addresses[0].clone(),
                prove: true,
            },
        ),
        case::<AddressInfos, GetAddressesInfosRequest>(
            "addresses-infos",
            get_addresses_infos_request::GetAddressesInfosRequestV0 {
                addresses,
                prove: true,
            },
        ),
        case::<AddressPublicKeys, GetAddressesPublicKeysRequest>(
            "addresses-public-keys",
            get_addresses_public_keys_request::GetAddressesPublicKeysRequestV0 {
                addresses: vec![address_key().address().to_bytes(), [&[2][..], &ABSENT].concat()],
                prove: true,
            },
        ),
        new_case::<GroveTrunkQueryResult, _>(
            "addresses-trunk-state",
            trunk_request,
            trunk_request,
            signed_parts::<GetAddressesTrunkStateResponse>,
            trunk_facts,
        ),
        case::<RecentAddressBalanceChanges, GetRecentAddressBalanceChangesRequest>(
            "recent-address-balance-changes",
            get_recent_address_balance_changes_request::GetRecentAddressBalanceChangesRequestV0 {
                start_height: 0,
                prove: true,
                start_height_exclusive: false,
            },
        ),
        case::<RecentCompactedAddressBalanceChanges, GetRecentCompactedAddressBalanceChangesRequest>(
            "recent-compacted-address-balance-changes",
            get_recent_compacted_address_balance_changes_request::GetRecentCompactedAddressBalanceChangesRequestV0 {
                start_block_height: 2,
                prove: true,
            },
        ),
        case::<ShieldedEncryptedNotes, GetShieldedEncryptedNotesRequest>(
            "shielded-encrypted-notes",
            get_shielded_encrypted_notes_request::GetShieldedEncryptedNotesRequestV0 {
                start_index: 0,
                count: 5,
                prove: true,
                token_id: None,
            },
        ),
        case::<ShieldedAnchors, GetShieldedAnchorsRequest>(
            "shielded-anchors",
            get_shielded_anchors_request::GetShieldedAnchorsRequestV0 {
                prove: true,
                token_id: None,
            },
        ),
        case::<MostRecentShieldedAnchor, GetMostRecentShieldedAnchorRequest>(
            "most-recent-shielded-anchor",
            get_most_recent_shielded_anchor_request::GetMostRecentShieldedAnchorRequestV0 {
                prove: true,
                token_id: None,
            },
        ),
        case::<ShieldedPoolState, GetShieldedPoolStateRequest>(
            "shielded-pool-state",
            get_shielded_pool_state_request::GetShieldedPoolStateRequestV0 {
                prove: true,
                token_id: None,
            },
        ),
        case::<ShieldedNotesCount, GetShieldedNotesCountRequest>(
            "shielded-notes-count",
            get_shielded_notes_count_request::GetShieldedNotesCountRequestV0 {
                prove: true,
                token_id: None,
            },
        ),
        case::<ShieldedNullifierStatuses, GetShieldedNullifiersRequest>(
            "shielded-nullifiers",
            get_shielded_nullifiers_request::GetShieldedNullifiersRequestV0 {
                nullifiers: vec![NULLIFIER.to_vec(), ABSENT.to_vec()],
                prove: true,
                token_id: None,
            },
        ),
    ]
}

fn system_cases() -> Vec<Case> {
    vec![
        case::<ProposerBlockCounts, GetEvonodesProposedEpochBlocksByIdsRequest>(
            "proposed-blocks-by-ids",
            get_evonodes_proposed_epoch_blocks_by_ids_request::GetEvonodesProposedEpochBlocksByIdsRequestV0 {
                epoch: Some(0),
                ids: vec![PROPOSER.to_vec(), ABSENT.to_vec()],
                prove: true,
            },
        ),
        case::<ProposerBlockCounts, GetEvonodesProposedEpochBlocksByRangeRequest>(
            "proposed-blocks-by-range",
            get_evonodes_proposed_epoch_blocks_by_range_request::GetEvonodesProposedEpochBlocksByRangeRequestV0 {
                epoch: Some(0),
                limit: Some(5),
                start: None,
                prove: true,
            },
        ),
        case::<ProtocolVersionUpgrades, GetProtocolVersionUpgradeStateRequest>(
            "protocol-version-upgrades",
            get_protocol_version_upgrade_state_request::GetProtocolVersionUpgradeStateRequestV0 {
                prove: true,
            },
        ),
        case::<MasternodeProtocolVotes, GetProtocolVersionUpgradeVoteStatusRequest>(
            "protocol-version-votes",
            get_protocol_version_upgrade_vote_status_request::GetProtocolVersionUpgradeVoteStatusRequestV0 {
                start_pro_tx_hash: vec![],
                count: 5,
                prove: true,
            },
        ),
        case::<ExtendedEpochInfos, GetEpochsInfoRequest>(
            "epochs-info",
            GetEpochsInfoRequest {
                version: Some(get_epochs_info_request::Version::V0(
                    get_epochs_info_request::GetEpochsInfoRequestV0 {
                        start_epoch: Some(0),
                        count: 3,
                        ascending: true,
                        prove: true,
                    },
                )),
            },
        ),
        case::<FinalizedEpochInfos, GetFinalizedEpochInfosRequest>(
            "finalized-epoch-infos",
            get_finalized_epoch_infos_request::GetFinalizedEpochInfosRequestV0 {
                start_epoch_index: 0,
                start_epoch_index_included: true,
                end_epoch_index: 3,
                end_epoch_index_included: true,
                prove: true,
            },
        ),
        case::<TotalCreditsInPlatform, GetTotalCreditsInPlatformRequest>(
            "total-credits",
            get_total_credits_in_platform_request::GetTotalCreditsInPlatformRequestV0 {
                prove: true,
            },
        ),
        case::<Elements, GetPathElementsRequest>(
            "path-elements",
            get_path_elements_request::GetPathElementsRequestV0 {
                path: vec![vec![drive::drive::RootTree::Balances as u8]],
                keys: vec![IDENTITIES[0].to_vec(), ABSENT.to_vec()],
                prove: true,
            },
        ),
        case::<StoredAssetLockInfo, GetAssetLockOutpointInfoRequest>(
            "asset-lock-outpoint",
            get_asset_lock_outpoint_info_request::GetAssetLockOutpointInfoRequestV0 {
                outpoint: OUTPOINT.to_vec(),
                prove: true,
            },
        ),
    ]
}

fn document_cases(contracts: &Contracts, platform_version: &PlatformVersion) -> Vec<Case> {
    let query = |contract: &str, document_type: &str| {
        DocumentQuery::new(Arc::clone(&contracts[contract]), document_type)
            .unwrap_or_else(|error| panic!("{contract} has no {document_type}: {error}"))
    };
    let count = SelectProjection::count_star;
    let feed_page = || {
        query(FEED, "post")
            .with_where(equal("hashtag", "dash"))
            .with_limit(10)
    };
    let likes_by_post = || query(LIKES, "like").with_select(count());
    let tips = || {
        query(RESTAURANTS, "tip")
            .with_select(SelectProjection::sum("amount"))
            .with_group_by("restaurantId")
    };
    let reviews = || query(RESTAURANTS, "review").with_select(SelectProjection::avg("grade"));
    let having = |function, field: &str, value| {
        vec![HavingClause {
            aggregate: HavingAggregate {
                function,
                field: field.to_string(),
            },
            operator: HavingOperator::GreaterThanOrEquals,
            right: HavingRightOperand::Value(value),
        }]
    };
    let visits = || {
        query(RESTAURANTS, "visit")
            .with_select(count())
            .with_group_by("restaurantId")
    };
    let grades = || query(GRADES, "grade");
    let later_semesters = || WhereClause {
        field: "semester".to_string(),
        operator: WhereOperator::GreaterThan,
        value: Value::U64(1),
    };
    let restaurant_range = || WhereClause {
        field: "restaurantId".to_string(),
        operator: WhereOperator::GreaterThan,
        value: Value::Text("a".to_string()),
    };
    vec![
        documents::<Documents, _>(
            "documents-by-id",
            query(FEED, "post")
                .with_document_id(&POST_A.into())
                .with_limit(1),
            platform_version,
        ),
        documents::<Documents, _>("documents-by-index", feed_page(), platform_version),
        documents::<Documents, _>(
            "documents-all",
            query(FEED, "post").with_limit(10),
            platform_version,
        ),
        documents::<Documents, _>(
            "documents-index-only",
            query(LIKES, "like")
                .with_where(equal("$ownerId", Value::Identifier(IDENTITIES[0])))
                .with_limit(10),
            platform_version,
        ),
        documents::<Documents, _>(
            "dpns-prefix",
            query(DPNS, "domain")
                .with_where(equal("normalizedParentDomainName", "dash"))
                .with_where(WhereClause {
                    field: "normalizedLabel".to_string(),
                    operator: WhereOperator::StartsWith,
                    value: Value::Text("ali".to_string()),
                })
                .with_order_by(ascending("normalizedLabel"))
                .with_limit(25),
            platform_version,
        ),
        documents::<CompositeDocuments, _>(
            "documents-composite",
            {
                let mut page = feed_page();
                page.sub_queries = vec![
                    CompositeSubQuery::documents(Arc::clone(&contracts[DASHPAY]), "profile")
                        .expect("dashpay has profiles")
                        .bound_to(CompositeBindingSource::Page, "$ownerId", "$ownerId"),
                    CompositeSubQuery::count(Arc::clone(&contracts[FEED]), "like")
                        .expect("the feed has likes")
                        .bound_to(CompositeBindingSource::Page, "$id", "postId"),
                ];
                page
            },
            platform_version,
        ),
        documents::<ChainedDocuments, _>(
            "documents-chained",
            ChainedDocumentQuery::new(
                query(LIKES, "like")
                    .with_where(equal("$ownerId", Value::Identifier(IDENTITIES[0])))
                    .with_limit(10),
                "postId",
                "post",
            ),
            platform_version,
        ),
        documents::<DocumentCount, _>(
            "count-of-one",
            likes_by_post().with_where(equal("postId", Value::Identifier(POST_A))),
            platform_version,
        ),
        documents::<DocumentCount, _>(
            "count-over-range",
            grades()
                .with_select(count())
                .with_where(equal("class", "math"))
                .with_where(later_semesters()),
            platform_version,
        ),
        documents::<DocumentSplitCounts, _>(
            "count-by-group",
            visits().with_where(restaurant_range()).with_limit(10),
            platform_version,
        ),
        documents::<DocumentSum, _>(
            "sum-of-type",
            query(TIP_JAR, "tip").with_select(SelectProjection::sum("amount")),
            platform_version,
        ),
        documents::<DocumentSum, _>(
            "sum-over-range",
            query(TIP_JAR, "tip")
                .with_select(SelectProjection::sum("amount"))
                .with_where(WhereClause {
                    field: "sentAt".to_string(),
                    operator: WhereOperator::GreaterThan,
                    value: Value::U64(1),
                }),
            platform_version,
        ),
        documents::<DocumentSplitSums, _>(
            "sum-by-group",
            tips().with_where(restaurant_range()).with_limit(10),
            platform_version,
        ),
        documents::<DocumentAverage, _>(
            "average-of-one",
            reviews().with_where(equal("restaurantId", "alpha")),
            platform_version,
        ),
        documents::<DocumentAverage, _>(
            "average-over-range",
            grades()
                .with_select(SelectProjection::avg("score"))
                .with_where(equal("class", "math"))
                .with_where(later_semesters()),
            platform_version,
        ),
        documents::<DocumentSplitAverages, _>(
            "average-by-group",
            reviews()
                .with_where(restaurant_range())
                .with_group_by("restaurantId")
                .with_limit(10),
            platform_version,
        ),
        documents::<DocumentRankedEntries, _>(
            "ranked-by-count",
            visits()
                .order_by_selected_aggregate(RankingDirection::Descending)
                .with_limit(2),
            platform_version,
        ),
        documents::<DocumentRankedEntries, _>(
            "ranked-by-sum",
            tips()
                .order_by_selected_aggregate(RankingDirection::Ascending)
                .with_offset(1)
                .with_limit(2),
            platform_version,
        ),
        documents::<DocumentRankedEntries, _>(
            "ranked-by-average",
            reviews()
                .with_group_by("restaurantId")
                .order_by_selected_aggregate(RankingDirection::Descending)
                .with_limit(2),
            platform_version,
        ),
        documents::<DocumentHavingEntries, _>(
            "having-count",
            visits()
                .with_having(having(HavingAggregateFunction::Count, "", Value::U64(2)))
                .with_limit(10),
            platform_version,
        ),
        documents::<DocumentHavingEntries, _>(
            "having-sum",
            tips()
                .with_having(having(
                    HavingAggregateFunction::Sum,
                    "amount",
                    Value::I64(10),
                ))
                .with_limit(10),
            platform_version,
        ),
    ]
}

/// What the node answers a client that waits for its broadcast state transition.
fn outcome_cases(contracts: &Contracts) -> Vec<Case> {
    let outcome = |name, transition: StateTransition| {
        case::<StateTransitionProofOutcome, BroadcastStateTransitionRequest>(
            name,
            BroadcastStateTransitionRequest {
                state_transition: transition
                    .serialize_to_bytes()
                    .expect("a transition encodes"),
                ..Default::default()
            },
        )
    };
    let transfer = IdentityCreditTransferTransitionV0 {
        identity_id: IDENTITIES[0].into(),
        recipient_id: IDENTITIES[1].into(),
        amount: 1_000,
        nonce: 1,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    };
    let create = DocumentCreateTransitionV0 {
        base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: VISIT.into(),
            identity_contract_nonce: 1,
            document_type_name: "visit".to_string(),
            data_contract_id: contracts[RESTAURANTS].id(),
        }),
        entropy: [0; 32],
        data: BTreeMap::from([
            ("restaurantId".to_string(), "alpha".into()),
            ("guests".to_string(), Value::I64(5)),
        ]),
        prefunded_voting_balance: None,
    };
    let batch = BatchTransitionV0 {
        owner_id: IDENTITIES[1].into(),
        transitions: vec![DocumentTransition::Create(DocumentCreateTransition::V0(
            create,
        ))],
        ..Default::default()
    };
    vec![
        outcome(
            "outcome-credit-transfer",
            StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(transfer)),
        ),
        outcome(
            "outcome-document-create",
            StateTransition::Batch(BatchTransition::V0(batch)),
        ),
    ]
}
