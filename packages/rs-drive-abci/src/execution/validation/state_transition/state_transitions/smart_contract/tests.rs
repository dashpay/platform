//! Smart contracts through the whole processing pipeline: check tx, the votes and events of a
//! block, its jobs, its transitions and its fees, whose sums are checked in every block.
//!
//! The contract of these tests runs one module, the puppet, that asks the host for whatever the
//! arguments of the call say. What the host answers is what the tests are about.

mod blocks;
mod bls12_381;
mod calls;
mod code;
mod documents;
mod jobs;
mod key_bounds;
mod messages;
mod predicates;
mod queries;
mod random;
mod references;
mod refunds;
mod storage_payer;
mod tokens;
mod unpaid_work;

use crate::execution::validation::state_transition::state_transitions::contract_user_moderation::tests::{
    assert_paid_with_code, assert_success, Actor, CRITICAL_KEY_ID,
};
use crate::execution::validation::state_transition::state_transitions::masternode_vote::emergency_switch_tests::{
    add_voters, change_masternode, Voter,
};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use crate::test::helpers::run_block::run_block;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use crate::test::helpers::state_mutation_guard::{check_tx_at_all_levels, committed_root_hash};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
use dpp::data_contract::associated_token::token_configuration::accessors::v0::{
    TokenConfigurationV0Getters, TokenConfigurationV0Setters,
};
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_configuration_convention::accessors::v0::TokenConfigurationConventionV0Getters;
use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use dpp::data_contract::change_control_rules::v0::ChangeControlRulesV0;
use dpp::data_contract::change_control_rules::ChangeControlRules;
use dpp::data_contract::factory::DataContractFactory;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID};
use dpp::platform_value::{platform_value, BinaryData, Bytes32, Value};
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::abi::codec::{decode, encode};
use dpp::smart_contract::abi::host::{HostRequest, HostResponse, StoragePayer};
use dpp::smart_contract::abi::manifest::{
    Callers, Capability, Deposits, Manifest, ManifestV0, Method, Module, Policy, Predicate,
    TokenDeposits,
};
use dpp::smart_contract::abi::predicate::PredicateOutput;
use dpp::smart_contract::abi::ABI_VERSION;
use dpp::smart_contract::action::{ContractDeployment, ContractMethodCall, SmartContractAction};
use dpp::smart_contract::asset::{ContractAmount, ContractAsset, ContractRight};
use dpp::smart_contract::holder::token_holder_id;
use dpp::smart_contract::poll::{ContractPoll, ContractPollSubject};
use dpp::smart_contract::receipt::{
    ContractCallFailure, ContractCallOutcome, ContractInvocation, ContractReceipt, ReturnedValue,
};
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::smart_contract::state::{ContractExecutionState, ContractExecutionStateV0};
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::masternode_vote_transition::methods::MasternodeVoteTransitionMethodsV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::smart_contract_transition::methods::SmartContractTransitionMethodsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::json_document::written_for_protocol_version;
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use dpp::voting::votes::contract_vote::ContractVote;
use dpp::voting::votes::Vote;
use drive::drive::{Drive, RootTree};
use drive::grovedb::operations::delete::DeleteOptions;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::cell::Cell;

/// The time of the block before the first one of a test.
const START_MS: u64 = 1_800_000_000_000;
const SECOND_MS: u64 = 1_000;
const HOUR_MS: u64 = 60 * 60 * SECOND_MS;
/// How many evonodes there are. Four make a version ready.
const EVONODES: u64 = 5;
const MAX_UNITS: u64 = 25_000_000;
const MAX_FEE: Credits = 2_000_000_000;

/// The method that runs a script, while the contract is not frozen.
const RUN: &str = "run";
/// The one that runs it while the contract has frozen itself, too.
const RUN_FROZEN: &str = "runFrozen";
const MAIN: &str = "main";
/// Documents only the contract creates, whose points are summed.
const SCORE: &str = "score";
/// Documents anybody creates.
const NOTE: &str = "note";
/// Documents that cost a token, for whose gas the owner of the contract pays.
const PASS: &str = "pass";
/// Documents whose price the owner of the contract sets, whoever holds them.
const WARE: &str = "ware";
/// Documents of an index that ranks, of one that keeps days apart, and of one of a list.
const REVIEW: &str = "review";
/// Documents that live for an hour.
const REMINDER: &str = "reminder";
/// Documents whose text has to match a pattern.
const LABEL: &str = "label";
/// Documents that can be larger than any transition.
const BULK: &str = "bulk";
const BULK_PAGES: usize = 14;
const PAGE_BYTES: usize = 5_000;
/// Documents whose text the platform copies in lowercase into many properties, which together can
/// take more than it writes into one document.
const ECHO: &str = "echo";
const ECHOES: usize = 14;

/// One thing the puppet does.
enum Step {
    /// Asks the host for something, and remembers the answer.
    Ask(HostRequest),
    /// Returns the last answer.
    Return,
    /// Ends the call with an error of the contract.
    Reject,
    /// Never ends.
    Spin,
    Trap,
}

const REJECTION: u32 = 7;

/// A script the puppet follows.
fn script(steps: &[Step]) -> BinaryData {
    let mut bytes = vec![];
    for step in steps {
        let (kind, argument) = match step {
            Step::Ask(request) => (0, encode(request).expect("expected to encode a request")),
            Step::Return => (1, vec![]),
            Step::Reject => (2, b"no".to_vec()),
            Step::Spin => (3, vec![]),
            Step::Trap => (4, vec![]),
        };
        bytes.push(kind);
        bytes.extend((argument.len() as u32).to_le_bytes());
        bytes.extend(argument);
    }
    BinaryData::new(bytes)
}

/// The puppet. It reads its script to the start of its memory and answers behind it. `mark`
/// makes one module differ from another.
fn puppet(mark: u8) -> BinaryData {
    let verdict = |verdict: &PredicateOutput| encode(verdict).expect("expected a verdict");
    let allow = verdict(&PredicateOutput::Allow);
    let deny = verdict(&PredicateOutput::Deny {
        code: REJECTION,
        message: "no".to_string(),
    });
    let freeze = encode(&HostRequest::SetFrozen { frozen: true }).expect("expected a request");
    let data =
        |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("\\{byte:02x}")).collect() };
    let text = format!(
        r#"(module
            (import "dash" "call" (func $call (param i32 i32) (result i32)))
            (import "dash" "read" (func $read (param i32)))
            (import "dash" "ret" (func $return (param i32 i32)))
            (import "dash" "reject" (func $reject (param i32 i32 i32)))
            (memory (export "memory") 5)
            (data (i32.const 0x40000) "{allow}")
            (data (i32.const 0x40100) "{deny}")
            (data (i32.const 0x40200) "{freeze}")
            (data (i32.const 0x40300) "\{mark:02x}")
            (func (export "allow") (param i32)
                (call $return (i32.const 0x40000) (i32.const {allow_length})))
            (func (export "deny") (param i32)
                (call $return (i32.const 0x40100) (i32.const {deny_length})))
            (func (export "write") (param i32)
                (drop (call $call (i32.const 0x40200) (i32.const {freeze_length})))
                (call $return (i32.const 0x40000) (i32.const {allow_length})))
            (func (export "spin") (param i32) (loop $again (br $again)))
            (func (export "run") (param $end i32)
                (local $at i32) (local $kind i32) (local $length i32) (local $answer i32)
                (call $read (i32.const 0))
                (block $done (loop $next
                    (br_if $done (i32.ge_u (local.get $at) (local.get $end)))
                    (local.set $kind (i32.load8_u (local.get $at)))
                    (local.set $length (i32.load offset=1 align=1 (local.get $at)))
                    (local.set $at (i32.add (local.get $at) (i32.const 5)))
                    (if (i32.eq (local.get $kind) (i32.const 0)) (then
                        (local.set $answer (call $call (local.get $at) (local.get $length)))))
                    (if (i32.eq (local.get $kind) (i32.const 1)) (then
                        (call $read (i32.const 0x20000))
                        (call $return (i32.const 0x20000) (local.get $answer))))
                    (if (i32.eq (local.get $kind) (i32.const 2)) (then
                        (call $reject (i32.const {REJECTION}) (local.get $at) (local.get $length))))
                    (if (i32.eq (local.get $kind) (i32.const 3)) (then
                        (loop $again (br $again))))
                    (if (i32.eq (local.get $kind) (i32.const 4)) (then unreachable))
                    (local.set $at (i32.add (local.get $at) (local.get $length)))
                    (br $next)))))"#,
        allow = data(&allow),
        allow_length = allow.len(),
        deny = data(&deny),
        deny_length = deny.len(),
        freeze = data(&freeze),
        freeze_length = freeze.len(),
    );
    let wasm = wat::parse_str(text).expect("expected the puppet to assemble");
    BinaryData::new(without_names(&wasm))
}

/// Leaves out the section with the names of the text, which admission refuses.
fn without_names(wasm: &[u8]) -> Vec<u8> {
    let (header, mut rest) = wasm.split_at(8);
    let mut module = header.to_vec();
    while let Some(kind) = rest.first() {
        let length_bytes = rest[1..].iter().take_while(|byte| **byte >= 0x80).count() + 1;
        let length = rest[1..=length_bytes]
            .iter()
            .rev()
            .fold(0, |length, byte| length << 7 | usize::from(byte & 0x7f));
        let (section, after) = rest.split_at(1 + length_bytes + length);
        if *kind != 0 {
            module.extend_from_slice(section);
        }
        rest = after;
    }
    module
}

fn any_deposits() -> Deposits {
    Deposits {
        credits: true,
        tokens: TokenDeposits::Any,
        bucket: MAIN.to_string(),
    }
}

/// The manifest of a contract that is nothing but a puppet.
fn puppet_manifest(module: &BinaryData) -> ManifestV0 {
    let method = |name: &str, while_frozen| Method {
        name: name.to_string(),
        module: MAIN.to_string(),
        export: "run".to_string(),
        callers: Callers::default(),
        deposits: any_deposits(),
        while_frozen,
    };
    ManifestV0 {
        abi_version: ABI_VERSION,
        modules: vec![Module {
            name: MAIN.to_string(),
            code_hash: hash_single(module.as_slice()),
            exports: ["allow", "deny", "run", "spin", "write"]
                .map(str::to_string)
                .to_vec(),
            dependencies: vec![],
        }],
        methods: vec![method(RUN, false), method(RUN_FROZEN, true)],
        predicates: vec![],
        capabilities: vec![
            Capability::ReadDocuments,
            Capability::WriteDocuments,
            Capability::Credits,
            Capability::Tokens,
            Capability::IssueTokens,
            Capability::CallContracts,
            Capability::Jobs,
            Capability::ReadPermissions,
            Capability::Freeze,
            Capability::PublishMessages,
        ],
        policy: Policy {
            deposits: any_deposits(),
            ..Policy::default()
        },
    }
}

/// A plain call of [`RUN`].
fn run(steps: &[Step]) -> ContractMethodCall {
    ContractMethodCall {
        method: RUN.to_string(),
        version: None,
        arguments: script(steps),
        deposits: vec![],
        rights: vec![],
        max_units: MAX_UNITS,
        max_fee: MAX_FEE,
    }
}

fn credits(amount: Credits) -> ContractAmount {
    ContractAmount {
        asset: ContractAsset::Credits,
        amount,
    }
}

fn pull(amount: ContractAmount) -> ContractRight {
    ContractRight::Pull { amount }
}

/// A contract of `owner_id` with both document types, and a token only its own code issues.
fn contract_of(owner_id: Identifier, identity_nonce: u64) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let documents = platform_value!({
        SCORE: {
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "creationRestrictionMode": 2,
            "documentsCountable": true,
            "documentsSummable": "points",
            "properties": {
                "player": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0
                },
                "points": { "type": "integer", "minimum": 0, "maximum": 1000000, "position": 1 }
            },
            "required": ["player", "points"],
            "indices": [{
                "name": "byPlayer",
                "properties": [{ "player": "asc" }],
                "countable": "countable",
                "summable": "points"
            }],
            "additionalProperties": false
        },
        NOTE: {
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "transferable": 1,
            "keepsTransferHistory": true,
            "properties": {
                "text": { "type": "string", "maxLength": 64, "position": 0 }
            },
            "required": ["text"],
            "additionalProperties": false
        },
        WARE: {
            "type": "object",
            "documentsMutable": true,
            "documentsKeepHistory": true,
            "tradeMode": 1,
            "permissions": {
                "anybodyMakes": {
                    "roles": "$authenticated",
                    "actions": ["create"],
                    "fields": ["*"]
                },
                "holderWrites": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                "shopPrices": { "roles": "$contractOwner", "actions": ["update_price"] },
                "anybodyBuys": { "roles": "$authenticated", "actions": ["purchase"] }
            },
            "properties": {
                "text": { "type": "string", "maxLength": 64, "position": 0 }
            },
            "required": ["text"],
            "additionalProperties": false
        },
        REVIEW: {
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "properties": {
                "place": { "type": "string", "minLength": 1, "maxLength": 16, "position": 0 },
                "grade": { "type": "integer", "minimum": 0, "maximum": 100, "position": 1 },
                "tags": {
                    "type": "array",
                    "maxItems": 4,
                    "items": { "type": "string", "minLength": 1, "maxLength": 16 },
                    "position": 2
                }
            },
            "required": ["$createdAt", "place", "grade", "tags"],
            "indices": [
                {
                    "name": "byPlace",
                    "properties": [{ "place": "asc" }],
                    "countable": "countable",
                    "summable": "grade",
                    "averageable": "grade",
                    "rangeCountable": true,
                    "rangeSummable": true,
                    "rangeAverageable": true,
                    "rankedAverageable": true
                },
                {
                    "name": "byTag",
                    "properties": [{ "tags": "asc" }],
                    "countable": "countable",
                    "rangeCountable": true,
                    "rankedCountable": true
                },
                {
                    "name": "today",
                    "properties": [{ "$createdAt": "asc" }, { "place": "asc" }],
                    "timeRange": { "on": "$createdAt", "range": 86400, "step": 86400 },
                    "countable": "countable",
                    "rangeCountable": true,
                    "rankedCountable": true
                }
            ],
            "additionalProperties": false
        },
        LABEL: {
            "type": "object",
            "properties": {
                "text": {
                    "type": "string",
                    "maxLength": 63,
                    "pattern": "^[a-z]{1,63}$",
                    "position": 0
                }
            },
            "required": ["text"],
            "indices": [{
                "name": "byOwnerAndText",
                "properties": [{ "$ownerId": "asc" }, { "text": "asc" }],
                "countable": "countable",
                "rangeCountable": true
            }],
            "additionalProperties": false
        },
        REMINDER: {
            "type": "object",
            "ttl": 3600,
            "properties": {
                "text": { "type": "string", "maxLength": 64, "position": 0 }
            },
            "required": ["$createdAt", "text"],
            "additionalProperties": false
        }
    });
    let mut contract = DataContractFactory::new(platform_version.protocol_version)
        .expect("expected a contract factory")
        .create_with_value_config(owner_id, identity_nonce, documents, None, None)
        .expect("expected a contract")
        .data_contract_owned();
    let by_the_contract = || {
        ChangeControlRules::V0(ChangeControlRulesV0 {
            authorized_to_make_change: AuthorizedActionTakers::Identity(contract.id()),
            admin_action_takers: AuthorizedActionTakers::Identity(contract.id()),
            changing_authorized_action_takers_to_no_one_allowed: true,
            changing_admin_action_takers_to_no_one_allowed: false,
            self_changing_admin_action_takers_allowed: false,
        })
    };
    let mut token = TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
    token.conventions_mut().localizations_mut().insert(
        "en".to_string(),
        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
            should_capitalize: false,
            singular_form: "ticket".to_string(),
            plural_form: "tickets".to_string(),
        }),
    );
    token.set_base_supply(0);
    token.set_manual_minting_rules(by_the_contract());
    token.set_manual_burning_rules(by_the_contract());
    token.set_freeze_rules(by_the_contract());
    token.set_unfreeze_rules(by_the_contract());
    token.set_destroy_frozen_funds_rules(by_the_contract());
    token.set_emergency_action_rules(by_the_contract());
    token.set_max_supply_change_rules(by_the_contract());
    token
        .distribution_rules_mut()
        .set_change_direct_purchase_pricing_rules(by_the_contract());
    contract.add_token(0, token);
    let pages: serde_json::Map<_, _> = (0..BULK_PAGES)
        .map(|page| {
            let page_schema =
                serde_json::json!({ "type": "string", "maxLength": PAGE_BYTES, "position": page });
            (format!("page{page}"), page_schema)
        })
        .collect();
    let bulk = platform_value!({
        "type": "object",
        "properties": Value::from(serde_json::Value::Object(pages)),
        "additionalProperties": false
    });
    let echoes = (0..ECHOES).map(|echo| {
        let echo_schema = serde_json::json!({
            "type": "string",
            "maxLength": PAGE_BYTES,
            "generatedFrom": {
                "function": "sys.stringTransformations.lowercase",
                "params": ["text"]
            },
            "position": echo + 1
        });
        (format!("echo{echo}"), echo_schema)
    });
    let text = serde_json::json!({ "type": "string", "maxLength": PAGE_BYTES, "position": 0 });
    let echoes: serde_json::Map<_, _> = echoes.chain([("text".to_string(), text)]).collect();
    let echo = platform_value!({
        "type": "object",
        "properties": Value::from(serde_json::Value::Object(echoes)),
        "required": ["text"],
        "additionalProperties": false
    });
    let pass = platform_value!({
        "type": "object",
        "canBeDeleted": true,
        "tokenCost": {
            "create": { "tokenPosition": 0, "amount": 1, "gasFeesPaidBy": 1 }
        },
        "properties": {
            "text": { "type": "string", "maxLength": 64, "position": 0 }
        },
        "required": ["text"],
        "additionalProperties": false
    });
    contract
        .set_document_schema(PASS, pass, true, &mut vec![], platform_version)
        .expect("expected a document type that costs a token");
    contract
        .set_document_schema(BULK, bulk, true, &mut vec![], platform_version)
        .expect("expected a document type with many texts");
    contract
        .set_document_schema(ECHO, echo, true, &mut vec![], platform_version)
        .expect("expected a document type with generated texts");
    written_for_protocol_version(contract, platform_version)
        .expect("expected the contract to name its integer types")
}

/// A platform with evonodes, an identity that owns a contract, and one that uses it.
struct World {
    platform: TempPlatform<MockCoreRPCLike>,
    owner: Actor,
    user: Actor,
    evonodes: Vec<Voter>,
    /// The contract the methods below are about.
    contract: DataContract,
    /// The other contracts.
    contracts: Vec<DataContract>,
    /// The time of the last block.
    now_ms: Cell<u64>,
}

impl World {
    /// A world whose contract has no code yet.
    async fn without_code() -> Self {
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let owner = Actor::new(&mut platform, 31);
        let user = Actor::new(&mut platform, 32);
        platform
            .drive
            .add_to_system_credits(
                owner.identity.balance() + user.identity.balance(),
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to count the credits of the identities");
        let evonodes = add_voters(&mut platform, EVONODES, true, 400);
        fast_forward_to_block(&platform, START_MS, 10, 42, 0, true);
        let identity_nonce = owner.identity_nonce();
        let contract = contract_of(owner.id(), identity_nonce);
        let world = Self {
            platform,
            owner,
            user,
            evonodes,
            contract,
            contracts: vec![],
            now_ms: Cell::new(START_MS),
        };
        let create = create_contract(&world.owner, &world.contract, identity_nonce).await;
        world.succeed(vec![create]);
        world.owner.next_contract_nonce.set(identity_nonce + 1);
        world
    }

    /// A world whose contract runs the puppet.
    async fn new() -> Self {
        Self::with_manifest(|_| {}).await
    }

    /// A world whose contract runs the puppet under a manifest of its own.
    async fn with_manifest(change: impl FnOnce(&mut ManifestV0)) -> Self {
        let mut world = Self::without_code().await;
        world.start_running(change).await;
        world
    }

    /// Adds a second contract that runs the puppet, and returns its id.
    async fn add_contract(&mut self) -> Identifier {
        let first_id = self.id();
        let second_id = self.register(|contract| contract).await;
        self.start_running(|_| {}).await;
        self.turn_to(first_id);
        second_id
    }

    /// Registers a contract that is `change` of the usual one, and makes it the one the methods are
    /// about. It has no code yet.
    async fn register(&mut self, change: impl FnOnce(DataContract) -> DataContract) -> Identifier {
        let identity_nonce = self.owner.identity_nonce();
        let contract = change(contract_of(self.owner.id(), identity_nonce));
        let contract_id = contract.id();
        let create = create_contract(&self.owner, &contract, identity_nonce).await;
        self.succeed(vec![create]);
        self.contracts.push(contract);
        self.turn_to(contract_id);
        contract_id
    }

    /// Makes another contract the one the methods are about.
    fn turn_to(&mut self, contract_id: Identifier) {
        if self.id() == contract_id {
            return;
        }
        let index = self
            .contracts
            .iter()
            .position(|contract| contract.id() == contract_id)
            .expect("expected the contract");
        std::mem::swap(&mut self.contract, &mut self.contracts[index]);
    }

    async fn start_running(&mut self, change: impl FnOnce(&mut ManifestV0)) {
        self.deploy(0, change).await;
        self.get_ready(1).await;
        self.block(vec![]);
        self.pass(2 * HOUR_MS);
        self.block(vec![]);
        assert_eq!(self.state().active_version, Some(1));
    }

    fn id(&self) -> Identifier {
        self.contract.id()
    }

    fn token_id(&self) -> Identifier {
        self.contract.token_id(0).expect("expected the token")
    }

    /// Lets time pass before the next block.
    fn pass(&self, duration_ms: u64) {
        self.now_ms.set(self.now_ms.get() + duration_ms);
    }

    /// Runs the transitions through check tx and then through a block, one second after the
    /// last one, and commits it. The credits of the whole platform are counted at its end.
    ///
    /// What check tx admits may still fail in the block, because of what the code did. What it
    /// refuses, a block must not carry out.
    fn block(&self, transitions: Vec<StateTransition>) -> Vec<StateTransitionExecutionResult> {
        let platform = &self.platform;
        let serialized: Vec<_> = transitions
            .iter()
            .map(|transition| {
                transition
                    .serialize_to_bytes()
                    .expect("expected to serialize a transition")
            })
            .collect();
        let admitted: Vec<_> = serialized
            .iter()
            .map(|bytes| {
                check_tx_at_all_levels(platform, bytes)
                    .into_iter()
                    .all(|(_, result)| result.expect("expected check tx to answer").is_valid())
            })
            .collect();

        self.pass(SECOND_MS);
        let block_info = BlockInfo {
            time_ms: self.now_ms.get(),
            height: platform.state.load().last_committed_block_height() + 1,
            core_height: 42,
            epoch: Default::default(),
        };
        let results = run_block(platform, &serialized, &block_info);
        for ((result, admitted), transition) in results.iter().zip(admitted).zip(&transitions) {
            if matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            ) {
                assert!(admitted, "check tx refused what the block carried out");
                self.prove(transition, &block_info);
            }
        }
        results
    }

    /// Proves what a transition about a contract left, as a client that waits for it does.
    fn prove(&self, transition: &StateTransition, block_info: &BlockInfo) {
        if !matches!(
            transition,
            StateTransition::SmartContract(_) | StateTransition::MasternodeVote(_)
        ) {
            return;
        }
        let root_hash = self
            .proven_root_hash(transition, block_info)
            .expect("expected the proof of a transition to verify");
        assert_eq!(
            root_hash,
            committed_root_hash(&self.platform.drive, PlatformVersion::latest())
        );
    }

    /// The root hash a proof that the transition executed leads to, if the client accepts it.
    fn proven_root_hash(
        &self,
        transition: &StateTransition,
        block_info: &BlockInfo,
    ) -> Result<[u8; 32], drive::error::Error> {
        let platform_version = PlatformVersion::latest();
        let proof = self
            .platform
            .drive
            .prove_state_transition(transition, None, platform_version)
            .expect("expected to prove a transition")
            .into_data()
            .expect("expected a proof");
        Drive::verify_state_transition_was_executed_with_proof(
            transition,
            block_info,
            &proof,
            &|_| Ok(None),
            platform_version,
        )
        .map(|(root_hash, _)| root_hash)
    }

    /// Runs the step at a block's end that deletes the documents whose time is up.
    fn expire_documents(&self) {
        let grove = &self.platform.drive.grove;
        let transaction = grove.start_transaction();
        let block_info = BlockInfo {
            time_ms: self.now_ms.get(),
            height: self.platform.state.load().last_committed_block_height() + 1,
            core_height: 42,
            epoch: Default::default(),
        };
        self.platform
            .platform
            .expire_documents(&block_info, &transaction, PlatformVersion::latest())
            .expect("expected to delete documents");
        grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");
    }

    /// Loses the tree of the notes, so that Drive fails on every write of one.
    fn lose_the_notes(&self) {
        let contract_id = self.id();
        let document_types: [&[u8]; 3] = [
            &[RootTree::DataContractDocuments as u8],
            contract_id.as_slice(),
            &[1],
        ];
        self.platform
            .drive
            .grove
            .delete(
                document_types.as_slice(),
                NOTE.as_bytes(),
                Some(DeleteOptions {
                    allow_deleting_non_empty_trees: true,
                    deleting_non_empty_trees_returns_error: false,
                    ..Default::default()
                }),
                None,
                &PlatformVersion::latest().drive.grove_version,
            )
            .unwrap()
            .expect("expected to delete a document type");
    }

    /// Runs a block of transitions that all succeed.
    fn succeed(&self, transitions: Vec<StateTransition>) {
        self.block(transitions).iter().for_each(assert_success);
    }

    /// Runs one transition in a block of its own.
    fn process(&self, transition: StateTransition) -> StateTransitionExecutionResult {
        self.block(vec![transition]).remove(0)
    }

    /// A transition about the contract.
    async fn act(&self, actor: &Actor, action: SmartContractAction) -> StateTransition {
        act_on(actor, self.id(), action, actor.contract_nonce()).await
    }

    /// Calls the contract as its user, in a block of its own.
    async fn call(&self, call: ContractMethodCall) -> CallResult {
        self.call_as(&self.user, call).await
    }

    async fn call_as(&self, actor: &Actor, call: ContractMethodCall) -> CallResult {
        let nonce = actor.contract_nonce();
        let transition = act_on(actor, self.id(), SmartContractAction::Call(call), nonce).await;
        let result = self.process(transition);
        let receipt_id = ContractInvocation::Transaction {
            identity_id: actor.id(),
            nonce,
        }
        .receipt_id(self.id());
        CallResult {
            result,
            receipt_id,
            receipt: self.receipt(receipt_id),
        }
    }

    /// Asks the host for one thing, in a call that succeeds, and returns the answer.
    async fn ask(&self, request: HostRequest) -> HostResponse {
        self.call(run(&[Step::Ask(request), Step::Return]))
            .await
            .returned()
    }

    /// Asks the host for something it refuses, and returns why.
    async fn refused(&self, request: HostRequest) -> ContractRequestRefusal {
        match self.call(run(&[Step::Ask(request)])).await.failure() {
            ContractCallFailure::Request { refusal } => refusal,
            other => panic!("expected a refused request, got {other:?}"),
        }
    }

    /// Deploys the puppet with a mark, under a manifest `change` adapts.
    async fn deploy(&self, mark: u8, change: impl FnOnce(&mut ManifestV0)) {
        let deployment = deployment(mark, change);
        let deploy = self
            .act(&self.owner, SmartContractAction::Deploy(deployment))
            .await;
        self.succeed(vec![deploy]);
    }

    /// Gives the owner a key that may only spend so much, and returns its id.
    fn add_key_with_a_budget(&mut self) -> KeyID {
        self.add_restricted_key(|key| key.with_limits(Some(10 * MAX_FEE), None))
    }

    /// Gives the owner a key the state holds as `restrict` makes it, and returns its id. The owner
    /// itself signs as if the key were not restricted.
    fn add_restricted_key(
        &mut self,
        restrict: impl FnOnce(IdentityPublicKey) -> IdentityPublicKey,
    ) -> KeyID {
        let platform_version = PlatformVersion::latest();
        let key_id = self.owner.identity.get_public_key_max_id() + 1;
        let (key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng(
                key_id,
                &mut StdRng::seed_from_u64(77 + u64::from(key_id)),
                platform_version,
            )
            .expect("expected a key");
        self.platform
            .drive
            .add_new_unique_keys_to_identity(
                self.owner.id().to_buffer(),
                vec![restrict(key.clone())],
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a key");
        self.owner
            .signer
            .add_identity_public_key(key.clone(), private_key);
        self.owner.identity.add_public_key(key);
        key_id
    }

    /// Has enough evonodes report that they are ready to run the version that waits.
    async fn get_ready(&mut self, version: u32) {
        let pending = self
            .state()
            .pending
            .filter(|pending| pending.version == version)
            .expect("expected the version to wait");
        let subject = ContractPollSubject::VersionReady {
            version,
            manifest_hash: pending.manifest_hash,
        };
        self.approve(subject).await;
    }

    /// Has four of the five evonodes vote in favour. The next block counts them.
    async fn approve(&mut self, subject: ContractPollSubject) {
        let poll_id = subject
            .poll_id(self.id())
            .expect("expected the id of the poll");
        for index in 0..4 {
            let vote = self.vote(index, poll_id, true).await;
            self.succeed(vec![vote]);
        }
    }

    async fn vote(
        &mut self,
        index: usize,
        poll_id: Identifier,
        in_favour: bool,
    ) -> StateTransition {
        let voter = &mut self.evonodes[index];
        let nonce = voter.nonce;
        voter.nonce += 1;
        MasternodeVoteTransition::try_from_vote_with_signer(
            Vote::ContractVote(ContractVote::new(poll_id, in_favour)),
            &voter.signer,
            voter.pro_tx_hash,
            &voter.voting_key,
            nonce,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("expected to make the vote")
    }

    fn try_state(&self) -> Option<ContractExecutionState> {
        self.platform
            .drive
            .fetch_contract_execution_state(self.id(), None, &mut vec![], PlatformVersion::latest())
            .expect("expected to fetch the state of the contract")
    }

    fn state(&self) -> ContractExecutionStateV0 {
        self.try_state()
            .expect("expected the contract to have code")
            .v0()
            .clone()
    }

    fn receipt(&self, receipt_id: Identifier) -> Option<ContractReceipt> {
        self.platform
            .drive
            .fetch_contract_receipt(
                self.id(),
                receipt_id,
                None,
                &mut vec![],
                PlatformVersion::latest(),
            )
            .expect("expected to fetch a receipt")
    }

    fn poll(&self, subject: &ContractPollSubject) -> Option<ContractPoll> {
        let poll_id = subject
            .poll_id(self.id())
            .expect("expected the id of the poll");
        self.platform
            .drive
            .fetch_contract_poll(poll_id, None, &mut vec![], PlatformVersion::latest())
            .expect("expected to fetch a poll")
    }

    /// The credits of a bucket of the contract.
    fn bucket(&self, bucket: &str) -> Credits {
        self.platform
            .drive
            .fetch_contract_bucket_credits(
                self.id(),
                bucket,
                None,
                &mut vec![],
                PlatformVersion::latest(),
            )
            .expect("expected to fetch the credits of a bucket")
    }

    fn balance(&self, actor: &Actor) -> Credits {
        self.platform
            .drive
            .fetch_identity_balance(actor.id().to_buffer(), None, PlatformVersion::latest())
            .expect("expected to fetch a balance")
            .expect("expected the identity")
    }

    /// The tokens an identity holds.
    fn tokens(&self, holder_id: Identifier) -> Option<u64> {
        self.platform
            .drive
            .fetch_identity_token_balance(
                self.token_id().to_buffer(),
                holder_id.to_buffer(),
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to fetch a token balance")
    }

    /// The tokens in a bucket of the contract.
    fn bucket_tokens(&self, bucket: &str) -> Option<u64> {
        self.tokens(token_holder_id(self.id(), bucket))
    }
}

/// How a call went.
struct CallResult {
    result: StateTransitionExecutionResult,
    receipt_id: Identifier,
    receipt: Option<ContractReceipt>,
}

impl CallResult {
    /// What a call that succeeded paid for work.
    fn processing_fee(&self) -> Credits {
        self.fees().processing_fee
    }

    /// What a call that succeeded paid.
    fn fees(&self) -> &FeeResult {
        let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = &self.result
        else {
            panic!("expected a call that succeeded, got {:?}", self.result);
        };
        fee_result
    }

    /// The answer of the host the puppet returned.
    fn returned(&self) -> HostResponse {
        assert_success(&self.result);
        let receipt = self.receipt.as_ref().expect("expected a receipt");
        match &receipt.v0().outcome {
            ContractCallOutcome::Succeeded {
                returned: ReturnedValue::Bytes { bytes },
            } => decode(bytes.as_slice()).expect("expected the answer of the host"),
            other => panic!("expected the answer of the host, got {other:?}"),
        }
    }

    /// Why the call failed, which it was charged for.
    fn failure(&self) -> ContractCallFailure {
        let StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::ContractCallFailedError(error)),
            actual_fees,
            ..
        } = &self.result
        else {
            panic!("expected a failed call, got {:?}", self.result);
        };
        assert!(actual_fees.processing_fee > 0);
        let receipt = self.receipt.as_ref().expect("expected a receipt");
        assert_eq!(
            receipt.v0().outcome,
            ContractCallOutcome::Failed {
                failure: error.failure().clone()
            }
        );
        error.failure().clone()
    }
}

fn deployment(mark: u8, change: impl FnOnce(&mut ManifestV0)) -> ContractDeployment {
    let module = puppet(mark);
    let mut manifest = puppet_manifest(&module);
    change(&mut manifest);
    ContractDeployment {
        manifest: Manifest::V0(manifest),
        modules: vec![module],
    }
}

async fn create_contract(
    owner: &Actor,
    contract: &DataContract,
    identity_nonce: u64,
) -> StateTransition {
    DataContractCreateTransition::new_from_data_contract(
        contract.clone(),
        identity_nonce,
        &owner.identity.clone().into_partial_identity_info(),
        CRITICAL_KEY_ID,
        &owner.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to build the contract create")
}

async fn act_on(
    actor: &Actor,
    contract_id: Identifier,
    action: SmartContractAction,
    nonce: u64,
) -> StateTransition {
    act_with_key(actor, CRITICAL_KEY_ID, contract_id, action, nonce).await
}

async fn act_with_key(
    actor: &Actor,
    key_id: KeyID,
    contract_id: Identifier,
    action: SmartContractAction,
    nonce: u64,
) -> StateTransition {
    SmartContractTransition::try_from_identity_with_signer(
        &actor.identity,
        &key_id,
        contract_id,
        action,
        nonce,
        0,
        &actor.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to build a transition about a contract")
}
