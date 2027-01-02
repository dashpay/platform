//! What a block has room for, and what calls do that ask for more than Drive or a block takes.

use super::jobs::note;
use super::*;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::pad_contract;
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::smart_contract::abi::host::{TokenAction, TokenConfigurationChange};

const DATA_CONTRACT_MAX_SERIALIZED_SIZE_EXCEEDED: u32 = 10285;
/// The most a contract takes from protocol version 16 on.
pub(super) const MAX_CONTRACT_BYTES: usize = 100_000;

fn set_max_supply(supply: u64) -> Step {
    Step::Ask(HostRequest::IssueToken {
        position: 0,
        action: TokenAction::Configure(TokenConfigurationChange::MaxSupply(Some(supply))),
    })
}

/// The contract with one more document type, whose comment makes it this long before its block
/// stamps the time, the height and the epoch of its creation.
pub(super) fn padded(contract: DataContract, bytes: usize) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
        &contract,
        platform_version,
    )
    .expect("expected the contract as it is stored");
    pad_contract(&mut format, bytes, platform_version);
    DataContract::try_from_platform_versioned(format, true, &mut vec![], platform_version)
        .expect("expected the padded contract")
}

fn that_keeps_history(mut contract: DataContract) -> DataContract {
    contract.config_mut().set_keeps_history(true);
    contract
}

/// A module that works for most of the units of a call, and then asks for something.
fn busy_module(request: &HostRequest) -> BinaryData {
    /// Six or seven units each.
    const ROUNDS: u32 = 3_000_000;
    let request = encode(request).expect("expected to encode a request");
    let data: String = request.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let text = format!(
        r#"(module
            (import "dash" "call" (func $call (param i32 i32) (result i32)))
            (memory (export "memory") 2)
            (data (i32.const 0x1000) "{data}")
            (func (export "run") (param i32)
                (local $left i32)
                (local.set $left (i32.const {ROUNDS}))
                (loop $again
                    (local.set $left (i32.sub (local.get $left) (i32.const 1)))
                    (br_if $again (local.get $left)))
                (drop (call $call (i32.const 0x1000) (i32.const {length})))))"#,
        length = request.len(),
    );
    BinaryData::new(without_names(
        &wat::parse_str(text).expect("expected the module to assemble"),
    ))
}

impl World {
    /// A world whose contract is `change` of the usual one, and runs the puppet.
    async fn with_contract(change: impl FnOnce(DataContract) -> DataContract) -> Self {
        let mut world = Self::without_code().await;
        world.register(change).await;
        world.start_running(|_| {}).await;
        world
    }

    /// A contract as nodes have it, which is not the form it was made in.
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
            .expect("expected the contract")
            .contract
            .clone()
    }

    pub(super) fn cost_to_build(&self, contract_id: Identifier) -> Credits {
        self.stored_contract(contract_id)
            .cost_to_build(PlatformVersion::latest())
            .expect("expected a price")
    }

    fn stored_contract_bytes(&self) -> usize {
        self.stored_contract(self.id())
            .serialize_to_storage_bytes_with_capped_sizes(PlatformVersion::latest())
            .expect("expected to serialize the contract")
            .carried_size
    }

    fn max_supply(&self) -> Option<u64> {
        self.stored_contract(self.id())
            .expected_token_configuration(0)
            .expect("expected the token")
            .max_supply()
    }
}

/// The code of a contract changes its token by the rules a signed change follows. Drive would
/// refuse to store a contract this long, and what Drive refuses nobody pays for.
#[tokio::test]
async fn should_refuse_a_token_change_that_makes_the_contract_too_long() {
    let world = World::with_contract(|contract| padded(contract, MAX_CONTRACT_BYTES - 15)).await;
    let bytes = world.stored_contract_bytes();
    assert!(
        (MAX_CONTRACT_BYTES - 8..=MAX_CONTRACT_BYTES).contains(&bytes),
        "the padding is off, the contract takes {bytes} bytes"
    );
    let call = world.call(run(&[set_max_supply(u64::MAX)])).await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Refused {
            code: DATA_CONTRACT_MAX_SERIALIZED_SIZE_EXCEEDED
        }
    );
    assert_eq!(world.stored_contract_bytes(), bytes);
}

/// A block keeps one revision of a contract that keeps its history, and code can write more.
#[tokio::test]
async fn should_change_a_contract_that_keeps_its_history_more_than_once_in_a_block() {
    let world = World::with_contract(that_keeps_history).await;
    let twice = run(&[set_max_supply(100), set_max_supply(150)]);
    assert_success(&world.call(twice).await.result);
    assert_eq!(world.max_supply(), Some(150));

    let calls = [
        world.act(
            &world.user,
            SmartContractAction::Call(run(&[set_max_supply(200)])),
        ),
        world.act(
            &world.owner,
            SmartContractAction::Call(run(&[set_max_supply(250)])),
        ),
    ];
    let mut transitions = vec![];
    for call in calls {
        transitions.push(call.await);
    }
    world.succeed(transitions);
    assert_eq!(world.max_supply(), Some(250));
}

/// A call Drive fails on is left out by its proposer. The work it took still counts, or a
/// proposer would run any number of them.
#[tokio::test]
async fn should_count_the_work_of_calls_a_proposer_leaves_out() {
    const CALLS: usize = 12;
    let platform_version = PlatformVersion::latest();
    let mut world = World::without_code().await;
    let module = busy_module(&note("lost"));
    let mut manifest = puppet_manifest(&module);
    manifest.modules[0].exports = vec!["run".to_string()];
    let deployment = ContractDeployment {
        manifest: Manifest::V0(manifest),
        modules: vec![module],
    };
    let deploy = world
        .act(&world.owner, SmartContractAction::Deploy(deployment))
        .await;
    world.succeed(vec![deploy]);
    world.activate(1).await;
    world.lose_the_notes();

    let mut calls = vec![];
    for _ in 0..CALLS {
        let call = SmartContractAction::Call(run(&[]));
        let call = world.act(&world.user, call).await;
        calls.push(call.serialize_to_bytes().expect("expected to serialize"));
    }
    let state = world.platform.state.load();
    let block_info = BlockInfo {
        time_ms: world.now_ms.get() + SECOND_MS,
        height: state.last_committed_block_height() + 1,
        core_height: 42,
        epoch: Default::default(),
    };
    let transaction = world.platform.drive.grove.start_transaction();
    let results = world
        .platform
        .process_raw_state_transitions(
            calls.as_slice(),
            &state,
            &block_info,
            &transaction,
            platform_version,
            true,
            None,
        )
        .expect("expected to propose a block")
        .into_execution_results();
    let (ran, delayed): (Vec<_>, Vec<_>) = results
        .iter()
        .partition(|result| matches!(result, StateTransitionExecutionResult::InternalError(_)));
    assert!(
        delayed
            .iter()
            .all(|result| matches!(result, StateTransitionExecutionResult::NotExecuted(_))),
        "{results:?}"
    );
    // A block has units for four calls that use all of theirs, and these use two thirds.
    assert!((1..=6).contains(&ran.len()), "{} calls ran", ran.len());
}

/// What the host does for a call is bounded as well, whatever its signer would pay.
#[tokio::test]
async fn should_not_do_more_in_one_call_than_a_block_may() {
    const CHANGES: u64 = 300;
    let world = World::with_contract(|contract| padded(contract, MAX_CONTRACT_BYTES - 100)).await;
    let limits = &PlatformVersion::latest().system_limits.smart_contracts;
    let limits = &limits.as_ref().expect("expected the limits").call;
    let changes: Vec<Step> = (0..CHANGES)
        .map(|index| set_max_supply(1 + index % 2))
        .collect();
    let call = world
        .call(ContractMethodCall {
            max_fee: 100_000_000_000,
            ..run(&changes)
        })
        .await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Request {
            refusal: ContractRequestRefusal::TooMuchWork
        }
    );
    let StateTransitionExecutionResult::PaidConsensusError { actual_fees, .. } = &call.result
    else {
        panic!("expected a call that is paid for, got {:?}", call.result);
    };
    // The request that goes past the limit is known only once it is done.
    assert!(
        actual_fees.processing_fee < 2 * limits.max_processing_fee_per_block,
        "one call did work for {} credits",
        actual_fees.processing_fee
    );
}
