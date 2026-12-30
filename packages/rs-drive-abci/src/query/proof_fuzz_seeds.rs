//! Answers every proved request the proof-verifier fuzz target knows from one populated state,
//! so the target mutates proofs Drive really makes, at the latest protocol version.
//!
//! It lives here because making proofs needs drive's server feature, which the verifier and its
//! fuzz crate must not enable. The requests are shared: `cases.rs` belongs to the fuzz crate.

use crate::platform_types::platform_state::PlatformState;
use crate::query::contract_moderation_queries::tests::{
    ban, contract_with_settled_posts, propose_settled_deletion, suspend, warn,
};
use crate::query::tests::{
    quorum_secret_key, removal_of, setup_platform_with_token_state, signed_proof,
    store_data_contract, store_document,
};
use crate::query::QueryValidationResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::contract_groups::{join_group, register_group, single_owner_info};
use crate::test::helpers::setup::TempPlatform;
use cases::{Case, Contracts, Provider};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0, WaitForStateTransitionResultResponseV0,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, Proof, ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dapi_grpc::Message;
use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::CreditOperation;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::block::finalized_epoch_info::v0::FinalizedEpochInfoV0;
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::dashvm_abi::host::OnFailure;
use dpp::dashvm_abi::manifest::{
    Deposits, Manifest, ManifestV0, Policy, ReceiptPolicy, TokenDeposits, UpdatePolicy,
};
use dpp::dashvm_abi::{ABI_VERSION, MAIN_BUCKET};
use dpp::contract_group::ContractGroupMember;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_moment::RewardDistributionMoment;
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShareOffer, ContractFeeShares,
};
use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters, DocumentV0Setters};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::group::action_event::GroupActionEvent;
use dpp::group::group_action::v0::GroupActionV0;
use dpp::group::group_action::GroupAction;
use dpp::identifier::Identifier;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{platform_value, BinaryData, Bytes32, Value};
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::smart_contract::job::ContractJobV0;
use dpp::smart_contract::poll::ContractPollV0;
use dpp::smart_contract::receipt::{
    ContractCallOutcome, ContractInvocation, ContractReceiptV0, ReturnedValue,
};
use dpp::smart_contract::state::{ContractExecutionStateV0, PendingContractVersion};
use dpp::smart_contract::version::ContractVersionV0;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::tests::json_document::json_document_to_contract;
use dpp::tokens::calculate_token_id;
use dpp::tokens::token_event::TokenEvent;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
use dpp::voting::vote_info_storage::contested_document_vote_poll_stored_info::ContestedDocumentVotePollStoredInfo;
use dpp::voting::vote_polls::yes_no_vote_poll::{YesNoMinimumVotingPower, YesNoVotePoll};
use drive::drive::votes::resolved::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePollWithContractInfo;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::drive::votes::resolved::votes::resolved_contract_vote::ResolvedContractVote;
use drive::drive::votes::resolved::votes::resolved_emergency_switch_vote::ResolvedEmergencySwitchVote;
use drive::drive::votes::resolved::votes::resolved_yes_no_vote::ResolvedYesNoVote;
use drive::drive::votes::resolved::votes::ResolvedVote;
use drive::drive::{Checkpoint, CheckpointInfo};
use drive::drive::shielded::paths::{
    shielded_credit_pool_anchors_by_height_path_vec, shielded_credit_pool_anchors_path_vec,
};
use drive::grovedb::batch::QualifiedGroveDbOp;
use drive::grovedb::{Element, GroveDb};
use drive::util::batch::drive_op_batch::{
    AddressFundsOperationType, ContractFeePotOperationType, DriveOperation,
    PrivateDocumentOperationType, ShieldedPoolOperationType, SmartContractOperationType,
    SystemOperationType,
};
use drive::util::batch::{ContractModerationOperationType, GroveDbOpBatch};
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::object_size_info::DocumentInfo::DocumentRefInfo;
use drive::util::object_size_info::{
    DataContractOwnedResolvedInfo, DocumentAndContractInfo, OwnedDocumentInfo,
};
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

#[path = "../../../rs-drive-proof-verifier/fuzz/src/cases.rs"]
#[allow(dead_code)]
mod cases;

/// The requests of the Platform service without a case, or single versions of them, each with
/// the reason.
const REQUESTS_WITHOUT_A_CASE: [&str; 13] = [
    // Not what the SDKs send at the latest version, whose own requests have cases
    "GetDocumentsRequestV0",
    "GetDocumentHistoryRequestV0",
    "GetPrivateDocumentEntriesRequestV0",
    "GetIdentityByNonUniquePublicKeyHashRequestV0",
    // Answered without a proof
    "GetStatusRequest",
    "GetConsensusParamsRequest",
    "GetRecentStateTransitionStatusRequest",
    "GetCurrentQuorumsInfoRequest",
    // Its answers are verified for the request it waits for, `BroadcastStateTransitionRequest`
    "WaitForStateTransitionResultRequest",
    // Proved by block headers, not by GroveDB
    "GetBlocksRequest",
    "GetOwnerTransactionsInBlockRequest",
    "SubscribeToEventsRequest",
    // Read by the SDK's address sync, not by a `FromProof` implementation
    "GetAddressesBranchStateRequest",
];

const CONTRACT_FILES: &str = "../rs-drive/tests/supporting_files/contract";

struct SeedState {
    platform: TempPlatform<MockCoreRPCLike>,
    state: Arc<PlatformState>,
    version: &'static PlatformVersion,
    contracts: Contracts,
}

impl SeedState {
    fn new() -> Self {
        let (platform, state, version, token_contract_id, ..) = setup_platform_with_token_state();
        let contracts = Contracts::new();
        let mut seeds = Self {
            platform,
            state,
            version,
            contracts,
        };
        let tokens = seeds
            .platform
            .drive
            .fetch_contract(token_contract_id, None, None, None, version)
            .value
            .expect("expected to read the token contract")
            .expect("expected the token contract")
            .contract
            .clone();
        seeds
            .contracts
            .insert(cases::TOKENS.to_string(), Arc::new(tokens));
        for (name, contract) in [
            (cases::DPNS, SystemDataContract::DPNS),
            (cases::DASHPAY, SystemDataContract::Dashpay),
        ] {
            let contract =
                load_system_data_contract(contract, version).expect("expected a system contract");
            seeds.contracts.insert(name.to_string(), Arc::new(contract));
        }
        for (name, file) in [
            (cases::FEED, "yappr-feed/yappr-feed-contract.json"),
            (cases::LIKES, "yappr-likes/yappr-likes-contract.json"),
            (cases::RESTAURANTS, "restaurants/restaurants-contract.json"),
            (cases::TIP_JAR, "tip-jar/tip-jar-contract.json"),
            (cases::GRADES, "grades/grades-contract.json"),
        ] {
            let contract =
                json_document_to_contract(format!("{CONTRACT_FILES}/{file}"), false, version)
                    .expect("expected to parse the contract");
            seeds.store_contract(name, contract);
        }
        seeds.add_identity_data();
        seeds.add_documents();
        seeds.add_other_rows();
        seeds.add_yes_no_votes();
        seeds.add_history();
        seeds.add_moderation();
        seeds.add_contract_code();
        seeds.add_group_action();
        seeds.add_contest();
        seeds.add_addresses_and_notes();
        seeds.add_epochs();
        seeds.add_checkpoint();
        seeds
    }

    fn store_contract(&mut self, name: &str, contract: DataContract) {
        store_data_contract(&self.platform, &contract, self.version);
        self.contracts.insert(name.to_string(), Arc::new(contract));
    }

    fn apply(&self, operations: Vec<DriveOperation>) {
        self.platform
            .drive
            .apply_drive_operations(operations, true, &BlockInfo::default(), None, self.version)
            .expect("expected to apply the operations");
    }

    fn store_new_document(
        &self,
        contract: &str,
        document_type: &str,
        id: [u8; 32],
        owner: [u8; 32],
        properties: Vec<(&str, Value)>,
    ) {
        let contract = &self.contracts[contract];
        let document = self.document(contract, document_type, id, owner, properties);
        let document_type = contract
            .document_type_for_name(document_type)
            .expect("expected the document type");
        store_document(
            &self.platform,
            contract,
            document_type,
            &document,
            self.version,
        );
    }

    fn document(
        &self,
        contract: &DataContract,
        document_type: &str,
        id: [u8; 32],
        owner: [u8; 32],
        properties: Vec<(&str, Value)>,
    ) -> Document {
        let mut document = contract
            .document_type_for_name(document_type)
            .expect("expected the document type")
            .random_document(Some(id[0] as u64), self.version)
            .expect("expected a document");
        document.set_id(id.into());
        document.set_owner_id(owner.into());
        // A random document is of the time it is made
        for (time, set_time) in [
            (
                document.created_at(),
                Document::set_created_at as fn(&mut _, _),
            ),
            (document.updated_at(), Document::set_updated_at),
            (document.transferred_at(), Document::set_transferred_at),
        ] {
            set_time(&mut document, time.map(|_| 1_000));
        }
        for (name, value) in properties {
            document.set(name, value);
        }
        document
    }

    fn add_identity_data(&self) {
        let drive = &self.platform.drive;
        let [identity, ..] = cases::IDENTITIES;
        let key = |id, key_type, data: Vec<u8>| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type,
                read_only: false,
                data: data.into(),
                disabled_at: None,
            })
        };
        let mut rng = StdRng::seed_from_u64(100);
        let mut random_key = |id, purpose, contract_bounds| {
            IdentityPublicKey::random_key_with_known_attributes(
                id,
                &mut rng,
                purpose,
                SecurityLevel::MEDIUM,
                KeyType::ECDSA_SECP256K1,
                contract_bounds,
                self.version,
            )
            .expect("expected a random key")
            .0
        };
        let contact_requests = Some(ContractBounds::SingleContractDocumentType {
            id: self.contracts[cases::DASHPAY].id(),
            document_type_name: "contactRequest".to_string(),
        });
        let keys = vec![
            key(20, KeyType::ECDSA_SECP256K1, cases::UNIQUE_KEY.to_vec()),
            random_key(cases::BUDGETED_KEY_ID, Purpose::AUTHENTICATION, None)
                .with_limits(Some(1_000_000), None),
            random_key(22, Purpose::ENCRYPTION, contact_requests.clone()),
            random_key(23, Purpose::DECRYPTION, contact_requests),
        ];
        drive
            .add_new_unique_keys_to_identity(
                identity,
                keys,
                &BlockInfo::default(),
                true,
                None,
                self.version,
            )
            .expect("expected to add the unique keys");
        for identity in cases::IDENTITIES {
            let shared_key = key(21, KeyType::ECDSA_HASH160, cases::SHARED_KEY_HASH.to_vec());
            drive
                .add_new_non_unique_keys_to_identity(
                    identity,
                    vec![shared_key],
                    &BlockInfo::default(),
                    true,
                    None,
                    self.version,
                )
                .expect("expected to add the shared key");
        }
        drive
            .merge_identity_nonce(identity, 1, &BlockInfo::default(), true, None, self.version)
            .expect("expected to set the nonce");
        drive
            .merge_identity_contract_nonce(
                identity,
                self.contracts[cases::DPNS].id().to_buffer(),
                1,
                &BlockInfo::default(),
                true,
                None,
                &mut vec![],
                self.version,
            )
            .expect("expected to set the contract nonce");
        drive
            .add_prefunded_specialized_balance(cases::BALANCE.into(), 5_000, None, self.version)
            .expect("expected to add the specialized balance");
        self.apply(vec![DriveOperation::SystemOperation(
            SystemOperationType::AddUsedAssetLock {
                asset_lock_outpoint: cases::OUTPOINT.into(),
                asset_lock_value: dpp::asset_lock::reduced_asset_lock_value::AssetLockValue::new(
                    1_000,
                    vec![],
                    500,
                    vec![],
                    self.version,
                )
                .expect("expected an asset lock value"),
            },
        )]);
    }

    fn add_documents(&self) {
        let [owner_1, owner_2, owner_3] = cases::IDENTITIES;
        for contract in [cases::FEED, cases::LIKES] {
            for (id, owner, message) in [
                (cases::POST_A, owner_1, "post a"),
                (cases::POST_B, owner_2, "post b"),
            ] {
                let mut properties = vec![("hashtag", "dash".into()), ("message", message.into())];
                if contract == cases::FEED && id == cases::POST_B {
                    properties.push(("quotedPostId", Value::Identifier(cases::POST_A)));
                }
                self.store_new_document(contract, "post", id, owner, properties);
            }
            for (seed, post, owner) in [
                (10, cases::POST_A, owner_1),
                (11, cases::POST_A, owner_2),
                (12, cases::POST_B, owner_1),
            ] {
                self.store_new_document(
                    contract,
                    "like",
                    [seed; 32],
                    owner,
                    vec![
                        ("hashtag", "dash".into()),
                        ("postId", Value::Identifier(post)),
                    ],
                );
            }
        }
        self.store_new_document(
            cases::DASHPAY,
            "profile",
            [13; 32],
            owner_1,
            vec![("displayName", "one".into())],
        );
        for (seed, label) in [(14, "alice"), (15, "alicia"), (16, "bob")] {
            self.store_new_document(
                cases::DPNS,
                "domain",
                [seed; 32],
                owner_1,
                vec![
                    ("normalizedParentDomainName", "dash".into()),
                    ("normalizedLabel", label.into()),
                    ("label", label.into()),
                    ("parentDomainName", "dash".into()),
                ],
            );
        }
        for (seed, restaurant, amount) in [
            (20, "alpha", 5i64),
            (21, "alpha", 9),
            (22, "beta", 7),
            (23, "gamma", 3),
            (24, "gamma", 40),
            (25, "gamma", 2),
        ] {
            for (document_type, property) in
                [("review", "grade"), ("visit", "guests"), ("tip", "amount")]
            {
                self.store_new_document(
                    cases::RESTAURANTS,
                    document_type,
                    [seed; 32],
                    owner_2,
                    vec![
                        ("restaurantId", restaurant.into()),
                        (property, Value::I64(amount)),
                    ],
                );
            }
            self.store_new_document(
                cases::TIP_JAR,
                "tip",
                [seed; 32],
                owner_3,
                vec![
                    ("recipient", Value::Identifier(owner_1)),
                    ("amount", Value::I64(amount)),
                    ("sentAt", Value::I64(seed as i64)),
                ],
            );
        }
    }

    /// What rows of their own kind hold: grades, a token claim and private document entries.
    fn add_other_rows(&self) {
        for (seed, semester, score) in [(30, 1i64, 60i64), (31, 2, 70), (32, 3, 90)] {
            self.store_new_document(
                cases::GRADES,
                "grade",
                [seed; 32],
                cases::IDENTITIES[2],
                vec![
                    ("student", Value::Identifier(cases::IDENTITIES[0])),
                    ("class", "math".into()),
                    ("semester", Value::I64(semester)),
                    ("score", Value::I64(score)),
                    ("instructor", Value::Identifier(cases::IDENTITIES[1])),
                ],
            );
        }
        let drive = &self.platform.drive;
        let token_id = calculate_token_id(self.contracts[cases::TOKENS].id().as_bytes(), 1);
        let claim = drive
            .mark_perpetual_release_as_distributed_operations(
                token_id,
                cases::IDENTITIES[1],
                RewardDistributionMoment::BlockBasedMoment(40),
                &mut None,
                self.version,
            )
            .expect("expected the operations of a claim");
        drive
            .apply_batch_low_level_drive_operations(
                None,
                None,
                claim,
                &mut vec![],
                &self.version.drive,
            )
            .expect("expected to record the claim");

        let contract = drive
            .get_contract_with_fetch_info(
                self.contracts[cases::DASHPAY].id().to_buffer(),
                false,
                None,
                self.version,
            )
            .expect("expected to read the DashPay contract")
            .expect("expected the DashPay contract");
        let entry_size = 589;
        self.apply(vec![DriveOperation::PrivateDocumentOperation(
            PrivateDocumentOperationType::AppendEntries {
                contract,
                document_type_name: cases::PRIVATE_DOCUMENT_TYPE.to_string(),
                bucket: 0,
                entries: vec![vec![1; entry_size], vec![2; entry_size]],
                chunk_power: 0,
            },
        )]);
    }

    fn add_history(&mut self) {
        let mut contract = self.fixture_contract(0x51);
        contract.config_mut().set_keeps_history(true);
        contract.config_mut().set_readonly(false);
        contract
            .set_document_schema(
                "entry",
                platform_value!({
                    "type": "object",
                    "documentsKeepHistory": true,
                    "documentsMutable": true,
                    "canBeDeleted": false,
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                    },
                    "required": ["$createdAt", "$updatedAt"],
                    "additionalProperties": false,
                }),
                true,
                &mut vec![],
                self.version,
            )
            .expect("expected to add the entry type");
        let at = |time_ms| BlockInfo {
            time_ms,
            height: time_ms / 100,
            ..Default::default()
        };
        self.platform
            .drive
            .apply_contract(&contract, at(1_000), true, None, None, self.version)
            .expect("expected to store the contract");
        contract.set_version(2);
        self.platform
            .drive
            .apply_contract(&contract, at(2_000), true, None, None, self.version)
            .expect("expected to update the contract");
        self.contracts
            .insert(cases::HISTORY.to_string(), Arc::new(contract));

        let contract = &self.contracts[cases::HISTORY];
        for (revision, time_ms) in [(1, 3_000), (2, 4_000)] {
            let mut document = self.document(
                contract,
                "entry",
                cases::POST_A,
                cases::IDENTITIES[0],
                vec![("text", format!("revision {revision}").into())],
            );
            document.set_revision(Some(revision));
            document.set_created_at(Some(3_000));
            document.set_updated_at(Some(time_ms));
            self.platform
                .drive
                .add_document_for_contract(
                    document_info(&document, contract, "entry"),
                    revision > 1,
                    at(time_ms),
                    true,
                    None,
                    self.version,
                )
                .expect("expected to store the revision");
        }
    }

    fn fixture_contract(&self, seed: u8) -> DataContract {
        let mut contract = get_data_contract_fixture(
            Some(cases::IDENTITIES[0].into()),
            0,
            self.version.protocol_version,
        )
        .data_contract_owned();
        contract.set_id([seed; 32].into());
        contract
    }

    fn add_moderation(&mut self) {
        let [target_1, target_2, target_3] = cases::IDENTITIES.map(Identifier::from);
        let mut moderated = self.fixture_contract(0x52);
        moderated.set_config(moderated.config().clone().with_moderation(Some(
            ContractModerationConfig {
                banlist: true,
                suspensions: true,
                warnings: true,
                moderators: ContractModerators::ContractOwner,
            },
        )));
        self.store_contract(cases::MODERATED, moderated);
        let moderated = &self.contracts[cases::MODERATED];
        ban(&self.platform, moderated, target_2, self.version);
        ban(&self.platform, moderated, target_3, self.version);
        suspend(&self.platform, moderated, target_2, 5_000, self.version);
        warn(&self.platform, moderated, target_2, 1_000, self.version);
        warn(&self.platform, moderated, target_2, 2_000, self.version);

        let mut team = contract_with_settled_posts();
        team.set_id([0x53; 32].into());
        // The fixture's owner is random
        team.set_owner_id(target_1);
        // A contract that declares fee shares, which the latest protocol version stores, proves
        // and verifies
        team.set_config(
            team.config()
                .clone()
                .with_fee_shares(Some(ContractFeeShares::V0(ContractFeeSharesV0 {
                    total: 100,
                    locked_until: None,
                    allocations: [(target_1, 50), (target_2, 30), (target_3, 20)]
                        .map(|(identity, shares)| ContractFeeShareAllocation {
                            identity,
                            shares,
                            release: None,
                        })
                        .to_vec(),
                }))),
        );
        self.store_contract(cases::TEAM, team);
        let team = &self.contracts[cases::TEAM];
        propose_settled_deletion(&self.platform.drive, team, 1, false);
        propose_settled_deletion(&self.platform.drive, team, 2, false);
        let contract_id = team.id();
        self.apply(vec![
            DriveOperation::ContractModerationOperation(
                ContractModerationOperationType::AddDocumentRemoval {
                    contract_id,
                    document_type_name: "post".to_string(),
                    document_id: cases::POST_A.into(),
                    removal: Box::new(removal_of(cases::POST_A, cases::IDENTITIES[0])),
                    replaced_record_size: None,
                    estimated_kept_fields_size: 0,
                    moderator_id: target_1,
                },
            ),
            DriveOperation::ContractModerationOperation(
                ContractModerationOperationType::SetActionCount {
                    contract_id,
                    identity_id: target_1,
                    count: 3,
                },
            ),
            DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::AddToPot {
                contract_id,
                pot: ContractFeePot::Owner,
                amount: 700,
            }),
        ]);
        // Two of the three holders offer shares for sale. One Drive batch writes one offer.
        for (seller_id, shares, price_per_share) in [(target_1, 10, 5_000), (target_3, 20, 4_000)] {
            self.apply(vec![DriveOperation::ContractFeePotOperation(
                ContractFeePotOperationType::SetFeeShareOffer {
                    contract_id,
                    seller_id,
                    offer: ContractFeeShareOffer {
                        shares,
                        price_per_share,
                    },
                },
            )]);
        }

        register_group(
            &self.platform,
            cases::CONTRACT_GROUP.into(),
            &single_owner_info(target_1, Some("alpha"), Some("first")),
            self.version,
        );
        for (contract, member) in [
            (cases::LIKES, ContractGroupMember::Contract),
            (
                cases::FEED,
                ContractGroupMember::DocumentType("post".to_string()),
            ),
            (cases::TOKENS, ContractGroupMember::Token(0)),
        ] {
            join_group(
                &self.platform,
                self.contracts[contract].id(),
                &[(cases::CONTRACT_GROUP.into(), member)],
                self.version,
            );
        }
    }

    fn add_group_action(&self) {
        let contract_id = self.contracts[cases::TOKENS].id();
        let [proposer, second, recipient] = cases::IDENTITIES.map(Identifier::from);
        let action = GroupAction::V0(GroupActionV0 {
            contract_id,
            proposer_id: proposer,
            token_contract_position: 0,
            event: GroupActionEvent::TokenEvent(TokenEvent::Mint(
                1_000,
                recipient,
                Some("a mint".to_string()),
            )),
        });
        for (signer, action) in [(proposer, Some(action)), (second, None)] {
            self.platform
                .drive
                .add_group_action(
                    contract_id,
                    1,
                    action,
                    false,
                    cases::GROUP_ACTION.into(),
                    signer,
                    1,
                    &BlockInfo::default(),
                    true,
                    None,
                    self.version,
                )
                .expect("expected to sign the group action");
        }
    }

    fn add_contest(&self) {
        let drive = &self.platform.drive;
        let contract = &self.contracts[cases::DPNS];
        let poll = ContestedDocumentResourceVotePollWithContractInfo {
            contract: DataContractOwnedResolvedInfo::OwnedDataContract(contract.as_ref().clone()),
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            index_values: vec!["dash".into(), "quantum".into()],
        };
        for (contender, stored_info) in cases::CONTENDERS.into_iter().zip([
            Some(
                ContestedDocumentVotePollStoredInfo::new(BlockInfo::default(), self.version)
                    .expect("expected the information of a new poll"),
            ),
            None,
        ]) {
            let document = self.document(
                contract,
                "domain",
                contender,
                contender,
                vec![
                    ("normalizedParentDomainName", "dash".into()),
                    ("normalizedLabel", "quantum".into()),
                ],
            );
            drive
                .add_contested_document_for_contract(
                    document_info(&document, contract, "domain"),
                    poll.clone(),
                    false,
                    BlockInfo::default(),
                    true,
                    stored_info,
                    None,
                    self.version,
                )
                .expect("expected to add the contender");
        }
        for (voter, choice) in [
            (
                cases::PROPOSER,
                ResourceVoteChoice::TowardsIdentity(cases::CONTENDERS[0].into()),
            ),
            ([0x61; 32], ResourceVoteChoice::Lock),
            ([0x62; 32], ResourceVoteChoice::Abstain),
        ] {
            drive
                .register_contested_resource_identity_vote(
                    voter,
                    1,
                    poll.clone(),
                    choice,
                    None,
                    &BlockInfo::default(),
                    None,
                    self.version,
                )
                .expect("expected to register the vote");
        }
    }

    fn add_yes_no_votes(&self) {
        let drive = &self.platform.drive;
        let poll = YesNoVotePoll {
            purpose: cases::PROPOSAL,
            supermajority_numerator: 2,
            supermajority_denominator: 3,
            minimum_voting_power: YesNoMinimumVotingPower::Absolute { voting_power: 10 },
        };
        drive
            .open_yes_no_vote_poll(
                &poll,
                700_000_000,
                &BlockInfo::default(),
                None,
                self.version,
            )
            .expect("expected to open the poll");
        let vote_poll_id = poll.unique_id(self.version).expect("expected a poll id");
        for (voter, vote_choice) in [
            (cases::PROPOSER, YesNoAbstainVoteChoice::Yes),
            ([0x61; 32], YesNoAbstainVoteChoice::No),
        ] {
            drive
                .register_yes_no_identity_vote(
                    voter,
                    1,
                    ResolvedYesNoVote {
                        vote_poll_id,
                        vote_choice,
                        previous_vote_choice_to_remove: None,
                    },
                    &BlockInfo::default(),
                    None,
                    self.version,
                )
                .expect("expected to register the vote");
        }
        let status = EmergencySwitchStatus::default()
            .advance(2, 4, 1_800_000_000_000, self.version)
            .expect("expected the next status");
        drive
            .store_emergency_switch_status(
                EmergencySwitch::PlatformAddressSpends,
                &status,
                None,
                self.version,
            )
            .expect("expected to store the switch");
        for voter in [cases::PROPOSER, [0x61; 32]] {
            drive
                .register_emergency_switch_flip(
                    voter,
                    ResolvedEmergencySwitchVote {
                        switch: EmergencySwitch::PlatformAddressSpends,
                        flipped: true,
                        previous_changes: 0,
                    },
                    &BlockInfo::default(),
                    None,
                    self.version,
                )
                .expect("expected to register the flip");
        }
    }

    /// One contract gets code: two versions of it, the second waiting for the evonodes, a module,
    /// credits, receipts, scheduled calls and polls with votes.
    fn add_contract_code(&self) {
        use SmartContractOperationType as Code;

        let contract_id = self.contracts[cases::TIP_JAR].id();
        let no_deposits = || Deposits {
            credits: false,
            tokens: TokenDeposits::None,
            bucket: MAIN_BUCKET.to_string(),
        };
        let mut operations = vec![
            Code::AddExecutable { contract_id },
            Code::SetState {
                contract_id,
                previous: None,
                state: Box::new(
                    ContractExecutionStateV0 {
                        last_version: 2,
                        active_version: Some(1),
                        pending: Some(PendingContractVersion {
                            version: 2,
                            manifest_hash: Bytes32::new(cases::MANIFEST_HASH),
                            deployed_at_ms: 1_000,
                            activates_at_ms: Some(5_000),
                        }),
                        ..Default::default()
                    }
                    .into(),
                ),
            },
            Code::AddModule {
                module: cases::MODULE.to_vec(),
            },
        ];
        for bucket in [cases::BUCKET, MAIN_BUCKET] {
            operations.push(Code::AddCredits {
                contract_id,
                bucket: bucket.to_string(),
                amount: 900,
            });
        }
        for number in 1..=2 {
            operations.push(Code::SetVersion {
                contract_id,
                number,
                version: Box::new(
                    ContractVersionV0 {
                        manifest: Manifest::V0(ManifestV0 {
                            abi_version: ABI_VERSION,
                            modules: vec![],
                            methods: vec![],
                            predicates: vec![],
                            capabilities: vec![],
                            policy: Policy {
                                update: UpdatePolicy::Owner,
                                notice_ms: 0,
                                receipts: ReceiptPolicy::Keep,
                                deposits: no_deposits(),
                            },
                        }),
                        deployed_at_ms: 1_000,
                        activated_at_ms: (number == 1).then_some(2_000),
                        deprecated: false,
                        unsupported_from_ms: None,
                    }
                    .into(),
                ),
            });
            operations.push(Code::OpenPoll {
                poll_id: cases::code_poll_id(&self.contracts, number),
                poll: Box::new(
                    ContractPollV0 {
                        contract_id,
                        subject: cases::version_is_ready(number),
                        opened_at_ms: 1_000,
                        closes_at_ms: None,
                        in_favour: 0,
                    }
                    .into(),
                ),
            });
        }
        for (nonce, receipt_id) in (1..).zip(cases::RECEIPTS) {
            operations.push(Code::AddReceipt {
                contract_id,
                receipt_id: receipt_id.into(),
                receipt: Box::new(
                    ContractReceiptV0 {
                        invocation: ContractInvocation::Transaction {
                            identity_id: cases::IDENTITIES[0].into(),
                            nonce,
                        },
                        version: 1,
                        method: "tip".to_string(),
                        outcome: ContractCallOutcome::Succeeded {
                            returned: ReturnedValue::Bytes {
                                bytes: BinaryData::new(vec![1, 2, 3]),
                            },
                        },
                        units: 10,
                        fee: 20,
                        block_height: 30,
                        block_time_ms: 40,
                        core_block_height: 50,
                        expires_at_ms: None,
                    }
                    .into(),
                ),
                payer_id: contract_id,
            });
        }
        for (due_at_ms, job_id) in (6_000..).zip(cases::JOBS) {
            operations.push(Code::SetJob {
                contract_id,
                job_id: job_id.into(),
                previous_due_at_ms: None,
                job: Box::new(
                    ContractJobV0 {
                        target_contract_id: contract_id,
                        method: "tick".to_string(),
                        arguments: BinaryData::new(vec![]),
                        planned_for_ms: due_at_ms,
                        due_at_ms,
                        period_ms: Some(3_600_000),
                        payer_bucket: MAIN_BUCKET.to_string(),
                        max_fee: 1_000,
                        on_failure: OnFailure::Skip,
                        cancel_authority: None,
                        run: 0,
                        attempts: 0,
                    }
                    .into(),
                ),
                payer_id: contract_id,
            });
        }
        self.apply(
            operations
                .into_iter()
                .map(DriveOperation::SmartContractOperation)
                .collect(),
        );

        let drive = &self.platform.drive;
        let poll_id = cases::code_poll_id(&self.contracts, 2);
        for (voter, in_favour) in [(cases::PROPOSER, true), ([0x61; 32], false)] {
            let poll = drive
                .fetch_contract_poll(poll_id, None, &mut vec![], self.version)
                .expect("expected to read the poll")
                .expect("expected the poll");
            drive
                .register_identity_vote(
                    voter,
                    4,
                    ResolvedVote::ContractVote(ResolvedContractVote {
                        poll_id,
                        poll,
                        in_favour,
                        previous: None,
                    }),
                    None,
                    &BlockInfo::default(),
                    None,
                    self.version,
                )
                .expect("expected to register the vote");
        }
    }

    fn add_addresses_and_notes(&self) {
        let addresses = cases::ADDRESS_HASHES.map(PlatformAddress::P2pkh);
        let mut operations: Vec<_> = addresses
            .into_iter()
            .map(|address| {
                DriveOperation::AddressFundsOperation(
                    AddressFundsOperationType::SetBalanceToAddress {
                        address,
                        nonce: 5,
                        balance: 1_000_000,
                    },
                )
            })
            .collect();
        let public_key = cases::address_key();
        operations.push(DriveOperation::AddressFundsOperation(
            AddressFundsOperationType::StoreAddressPublicKey {
                address: public_key.address(),
                public_key,
            },
        ));
        operations.extend((1..=3).map(|seed: u8| {
            DriveOperation::ShieldedPoolOperation(ShieldedPoolOperationType::InsertNote {
                nullifier: [seed; 32],
                cmx: [seed + 0x10; 32],
                cv_net: [seed + 0x20; 32],
                encrypted_note: vec![seed; 216],
            })
        }));
        operations.push(DriveOperation::ShieldedPoolOperation(
            ShieldedPoolOperationType::InsertNullifiers {
                nullifiers: vec![cases::NULLIFIER],
            },
        ));
        operations.push(DriveOperation::ShieldedPoolOperation(
            ShieldedPoolOperationType::UpdateTotalBalance {
                new_total_balance: 12_345,
            },
        ));
        self.apply(operations);
        let anchor = [0x36; 32].to_vec();
        let height = 10u64.to_be_bytes().to_vec();
        self.platform
            .drive
            .grove_apply_batch(
                GroveDbOpBatch::from_operations(vec![
                    QualifiedGroveDbOp::insert_only_known_to_not_already_exist_op(
                        shielded_credit_pool_anchors_path_vec(),
                        anchor.clone(),
                        Element::new_item(height.clone()),
                    ),
                    QualifiedGroveDbOp::insert_only_known_to_not_already_exist_op(
                        shielded_credit_pool_anchors_by_height_path_vec(),
                        height,
                        Element::new_item(anchor),
                    ),
                ]),
                false,
                None,
                &self.version.drive,
            )
            .expect("expected to record the anchor");
        // Enough blocks for Drive to compact the first ones into one row
        for height in 1..=70 {
            self.platform
                .drive
                .store_address_balances_for_block(
                    &BTreeMap::from([
                        (addresses[0], CreditOperation::SetCredits(500_000 + height)),
                        (addresses[1], CreditOperation::AddToCredits(height)),
                    ]),
                    height,
                    1_000 * height,
                    None,
                    self.version,
                )
                .expect("expected to store the balance changes");
        }
    }

    fn add_epochs(&self) {
        let drive = &self.platform.drive;
        let epoch = Epoch::new(0).expect("epoch 0");
        let mut batch = GroveDbOpBatch::new();
        epoch.add_init_current_operations(
            1_000,
            1,
            1,
            1,
            self.version.protocol_version,
            &mut batch,
        );
        for (proposer, count) in [(cases::PROPOSER, 4), ([0x63; 32], 2)] {
            batch.push(epoch.update_proposer_block_count_operation(&proposer, count));
        }
        batch.push(
            drive
                .add_epoch_final_info_operation(
                    &epoch,
                    FinalizedEpochInfo::V0(FinalizedEpochInfoV0 {
                        first_block_time: 1,
                        first_block_height: 2,
                        total_blocks_in_epoch: 6,
                        first_core_block_height: 4,
                        next_epoch_start_core_block_height: 5,
                        total_processing_fees: 6,
                        total_distributed_storage_fees: 7,
                        total_created_storage_fees: 8,
                        core_block_rewards: 9,
                        block_proposers: BTreeMap::from([(cases::PROPOSER.into(), 4)]),
                        fee_multiplier_permille: 1_000,
                        protocol_version: self.version.protocol_version,
                    }),
                    self.version,
                )
                .expect("expected the finalized epoch"),
        );
        drive
            .grove_apply_batch(batch, false, None, &self.version.drive)
            .expect("expected to store the epoch");

        drive
            .update_validator_proposed_app_version(
                cases::PROPOSER,
                self.version.protocol_version,
                None,
                &self.version.drive,
            )
            .expect("expected to record the proposed version");
    }

    /// The address trunk is proved from the latest checkpoint, here one of the finished state.
    fn add_checkpoint(&self) {
        let path = self.platform.config.db_path.join("checkpoints").join("1");
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a checkpoint directory");
        self.platform
            .drive
            .grove
            .create_checkpoint(&path)
            .expect("expected to create the checkpoint");
        let checkpoint = Checkpoint::new(GroveDb::open(&path).expect("expected to open it"), path);
        self.platform
            .drive
            .checkpoints
            .store(Arc::new(BTreeMap::from([(
                1,
                CheckpointInfo::new(1_000, Arc::new(checkpoint)),
            )])));
        self.platform
            .checkpoint_platform_states
            .store(Arc::new(BTreeMap::from([(1, self.state.clone())])));
    }

    /// The encoded, signed answer to `case`.
    fn answer(&self, case: &Case) -> Vec<u8> {
        macro_rules! answer {
            ($($request:literal => $query:ident,)*) => {
                match case.request_type {
                    "BroadcastStateTransitionRequest" => self.outcome(case),
                    $($request => encoded(case, self.platform.$query(
                        Message::decode(case.request.as_slice()).expect("a request decodes"),
                        &self.state,
                        self.version,
                    )),)*
                    other => panic!("no query answers {other}"),
                }
            };
        }
        let response = answer! {
            "GetIdentityRequest" => query_identity,
            "GetIdentityByPublicKeyHashRequest" => query_identity_by_public_key_hash,
            "GetIdentityByNonUniquePublicKeyHashRequest" => query_identity_by_non_unique_public_key_hash,
            "GetIdentityKeysRequest" => query_keys,
            "GetIdentityKeysRemainingBudgetsRequest" => query_identity_keys_remaining_budgets,
            "GetIdentityBalanceRequest" => query_balance,
            "GetIdentitiesBalancesRequest" => query_identities_balances,
            "GetIdentityBalanceAndRevisionRequest" => query_balance_and_revision,
            "GetIdentityNonceRequest" => query_identity_nonce,
            "GetIdentityContractNonceRequest" => query_identity_contract_nonce,
            "GetIdentitiesContractKeysRequest" => query_identities_contract_keys,
            "GetDataContractRequest" => query_data_contract,
            "GetDataContractsRequest" => query_data_contracts,
            "GetDataContractsLatestVersionsRequest" => query_data_contracts_latest_versions,
            "GetDataContractsByRangeRequest" => query_data_contracts_by_range,
            "GetDataContractHistoryRequest" => query_data_contract_history,
            "GetDocumentHistoryRequest" => query_document_history,
            "GetPrivateDocumentEntriesRequest" => query_private_document_entries,
            "GetContractGroupInfoRequest" => query_contract_group_info,
            "GetContractGroupMembersRequest" => query_contract_group_members,
            "GetContractGroupsForContractRequest" => query_contract_groups_for_contract,
            "GetContractModerationStatusRequest" => query_contract_moderation_status,
            "GetContractModerationEntriesRequest" => query_contract_moderation_entries,
            "GetContractDocumentRemovalsRequest" => query_contract_document_removals,
            "GetContractTeamActionsRequest" => query_contract_team_actions,
            "GetContractTeamActionSignersRequest" => query_contract_team_action_signers,
            "GetContractModerationActionCountsRequest" => query_contract_moderation_action_counts,
            "GetContractFeePotsRequest" => query_contract_fee_pots,
            "GetContractFeeShareHoldingRequest" => query_contract_fee_share_holding,
            "GetContractFeeShareHoldersRequest" => query_contract_fee_share_holders,
            "GetContractFeeShareOffersRequest" => query_contract_fee_share_offers,
            "GetContractExecutionRequest" => query_contract_execution,
            "GetIdentityTokenBalancesRequest" => query_identity_token_balances,
            "GetIdentitiesTokenBalancesRequest" => query_identities_token_balances,
            "GetIdentityTokenInfosRequest" => query_identity_token_infos,
            "GetIdentitiesTokenInfosRequest" => query_identities_token_infos,
            "GetTokenStatusesRequest" => query_token_statuses,
            "GetTokenDirectPurchasePricesRequest" => query_token_direct_purchase_prices,
            "GetTokenContractInfoRequest" => query_token_contract_info,
            "GetTokenPreProgrammedDistributionsRequest" => query_token_pre_programmed_distributions,
            "GetTokenPerpetualDistributionLastClaimRequest" => query_token_perpetual_distribution_last_claim,
            "GetTokenTotalSupplyRequest" => query_token_total_supply,
            "GetGroupInfoRequest" => query_group_info,
            "GetGroupInfosRequest" => query_group_infos,
            "GetGroupActionsRequest" => query_group_actions,
            "GetGroupActionSignersRequest" => query_group_action_signers,
            "GetContestedResourceVoteStateRequest" => query_contested_resource_vote_state,
            "GetContestedResourcesRequest" => query_contested_resources,
            "GetContestedResourceVotersForIdentityRequest" => query_contested_resource_voters_for_identity,
            "GetContestedResourceIdentityVotesRequest" => query_contested_resource_identity_votes,
            "GetVotePollsByEndDateRequest" => query_vote_polls_by_end_date_query,
            "GetYesNoVotePollStateRequest" => query_yes_no_vote_poll_state,
            "GetMasternodeYesNoVoteRequest" => query_masternode_yes_no_vote,
            "GetEmergencySwitchesRequest" => query_emergency_switches,
            "GetEmergencySwitchFlipsRequest" => query_emergency_switch_flips,
            "GetPrefundedSpecializedBalanceRequest" => query_prefunded_specialized_balance,
            "GetAddressInfoRequest" => query_address_info,
            "GetAddressesInfosRequest" => query_addresses_infos,
            "GetAddressesPublicKeysRequest" => query_addresses_public_keys,
            "GetAddressesTrunkStateRequest" => query_addresses_trunk_state,
            "GetRecentAddressBalanceChangesRequest" => query_recent_address_balance_changes,
            "GetRecentCompactedAddressBalanceChangesRequest" => query_recent_compacted_address_balance_changes,
            "GetShieldedEncryptedNotesRequest" => query_shielded_encrypted_notes,
            "GetShieldedAnchorsRequest" => query_shielded_anchors,
            "GetMostRecentShieldedAnchorRequest" => query_most_recent_shielded_anchor,
            "GetShieldedPoolStateRequest" => query_shielded_pool_state,
            "GetShieldedNotesCountRequest" => query_shielded_notes_count,
            "GetShieldedNullifiersRequest" => query_shielded_nullifiers,
            "GetEvonodesProposedEpochBlocksByIdsRequest" => query_proposed_block_counts_by_evonode_ids,
            "GetEvonodesProposedEpochBlocksByRangeRequest" => query_proposed_block_counts_by_range,
            "GetProtocolVersionUpgradeStateRequest" => query_version_upgrade_state,
            "GetProtocolVersionUpgradeVoteStatusRequest" => query_version_upgrade_vote_status,
            "GetEpochsInfoRequest" => query_epoch_infos,
            "GetFinalizedEpochInfosRequest" => query_finalized_epoch_infos,
            "GetTotalCreditsInPlatformRequest" => query_total_credits_in_platform,
            "GetPathElementsRequest" => query_path_elements,
            "GetAssetLockOutpointInfoRequest" => query_asset_lock_outpoint_info,
            "GetDocumentsRequest" => query_documents,
        };
        let (proof, _) = case.signed_parts(&response);
        let metadata = ResponseMetadata {
            height: 123_456,
            core_chain_locked_height: 2_000_000,
            epoch: 0,
            time_ms: 1_700_000_000_000,
            protocol_version: self.version.protocol_version,
            chain_id: "dash-fuzz".to_string(),
        };
        let signed = signed_proof(
            proof.grovedb_proof,
            &self.root_hash(),
            &metadata,
            &quorum_secret_key(),
            [8; 32],
        );
        case.with_signed_parts(&response, &signed, &metadata)
    }

    fn root_hash(&self) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(None, &self.version.drive.grove_version)
            .unwrap()
            .expect("expected the root hash")
    }

    fn provider(&self) -> Provider<'_> {
        Provider {
            contracts: &self.contracts,
            quorum_key: Some(quorum_secret_key().public_key().to_bytes()),
        }
    }

    /// The unsigned answer to the wait for the state transition `case` broadcasts.
    fn outcome(&self, case: &Case) -> Vec<u8> {
        let request = BroadcastStateTransitionRequest::decode(case.request.as_slice())
            .expect("a request decodes");
        let transition = StateTransition::deserialize_committed_for_proof(
            &request.state_transition,
            self.version,
        )
        .expect("a transition decodes");
        let proof = self
            .platform
            .drive
            .prove_state_transition(&transition, None, self.version)
            .expect("expected to prove the outcome");
        assert!(proof.errors.is_empty(), "{}: {:?}", case.name, proof.errors);
        let proof = Proof {
            grovedb_proof: proof.data.expect("expected a proof"),
            round: 1,
            ..Default::default()
        };
        let metadata = ResponseMetadata {
            height: 1,
            ..Default::default()
        };
        WaitForStateTransitionResultResponse::from(WaitForStateTransitionResultResponseV0 {
            result: Some(wait_for_state_transition_result_response_v0::Result::Proof(
                proof,
            )),
            metadata: Some(metadata),
            ..Default::default()
        })
        .encode_to_vec()
    }
}

fn encoded<R: Message + Clone>(
    case: &Case,
    result: Result<QueryValidationResult<R>, crate::error::Error>,
) -> Vec<u8> {
    let result = result.unwrap_or_else(|error| panic!("{} failed: {error}", case.name));
    assert!(
        result.errors.is_empty(),
        "{} was refused: {:?}",
        case.name,
        result.errors
    );
    result.data.expect("expected a response").encode_to_vec()
}

fn document_info<'a>(
    document: &'a Document,
    contract: &'a DataContract,
    document_type: &str,
) -> DocumentAndContractInfo<'a> {
    DocumentAndContractInfo {
        owned_document_info: OwnedDocumentInfo {
            document_info: DocumentRefInfo((document, None)),
            owner_id: Some(document.owner_id().to_buffer()),
        },
        contract,
        document_type: contract
            .document_type_for_name(document_type)
            .expect("expected the document type"),
    }
}

/// Every request message of the Platform service, or its versions if it has any.
fn request_types() -> BTreeSet<String> {
    let mut types = BTreeSet::new();
    let mut request = "";
    for line in include_str!("../../../dapi-grpc/protos/platform/v0/platform.proto").lines() {
        let Some(name) = line
            .trim_start()
            .strip_prefix("message ")
            .and_then(|rest| rest.split_whitespace().next())
        else {
            continue;
        };
        if !line.starts_with(' ') {
            request = name;
            if name.ends_with("Request") {
                types.insert(name.to_string());
            }
        } else if name
            .strip_prefix(request)
            .and_then(|version| version.strip_prefix('V'))
            .is_some_and(|number| request.ends_with("Request") && number.parse::<u8>().is_ok())
        {
            types.remove(request);
            types.insert(name.to_string());
        }
    }
    types
}

#[test]
fn should_verify_the_answer_to_every_proved_request() {
    let seeds = SeedState::new();
    let cases = cases::cases(&seeds.contracts, seeds.version);
    for case in &cases {
        let proven = case
            .verify(seeds.version, &seeds.answer(case), &seeds.provider())
            .unwrap_or_else(|error| panic!("the answer to {} fails: {error}", case.name));
        let is_empty = proven.iter().all(|fact| {
            fact == "None"
                || fact.ends_with("({}))")
                || fact.ends_with("([]))")
                || fact == "Some({})"
                || fact == "Some(State(None))"
        });
        assert_eq!(
            is_empty,
            case.name.ends_with("-absent"),
            "{} proves {proven:?}",
            case.name
        );
    }

    let covered: BTreeSet<_> = cases
        .iter()
        .map(|case| case.versioned_request_type())
        .collect();
    let missing: Vec<_> = request_types()
        .into_iter()
        .filter(|name| {
            !covered.contains(name)
                && !REQUESTS_WITHOUT_A_CASE.iter().any(|request| {
                    name == request
                        || name.trim_end_matches(char::is_numeric) == format!("{request}V")
                })
        })
        .collect();
    assert!(
        missing.is_empty(),
        "add a case to the fuzz crate's cases.rs, or a reason not to, for {missing:?}"
    );
}

/// Seeds made again from the same commit must reproduce a forgery CI found.
#[test]
fn should_make_the_same_seed_state_every_time() {
    let [first, second] = [SeedState::new(), SeedState::new()].map(|seeds| seeds.root_hash());
    assert_eq!(first, second);
}

/// Records what the fuzz target reads: the signed answers and the contracts under
/// `fuzz/seeds`, and the first corpus.
#[test]
#[ignore = "writes the fuzz seeds, see rs-drive-proof-verifier/fuzz/README.md"]
fn should_export_proof_fuzz_seeds() {
    let fuzz = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rs-drive-proof-verifier/fuzz");
    let seeds = SeedState::new();
    let write = |path: String, bytes: &[u8]| {
        let path = fuzz.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a seed directory");
        std::fs::write(path, bytes).expect("expected to write a seed");
    };
    write(
        "seeds/quorum-key".to_string(),
        &quorum_secret_key().public_key().to_bytes(),
    );
    for (name, contract) in &seeds.contracts {
        let bytes = contract
            .serialize_to_bytes_with_platform_version(seeds.version)
            .expect("expected to encode the contract");
        write(format!("seeds/contracts/{name}"), &bytes);
    }
    for case in &cases::cases(&seeds.contracts, seeds.version) {
        let response = seeds.answer(case);
        let (proof, _) = case.signed_parts(&response);
        write(format!("seeds/answers/{}", case.name), &response);
        let input = cases::input(case.name, &proof.grovedb_proof);
        write(format!("corpus/from_proof/{}", case.name), &input);
    }
}
