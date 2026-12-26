//! Storing code, making it ready, and replacing it.

use super::*;
use crate::execution::validation::state_transition::state_transitions::contract_user_moderation::tests::assert_unpaid_with_code;
use dpp::smart_contract::abi::manifest::UpdatePolicy;
use dpp::smart_contract::action::{ContractCodeUpload, ContractDeposit};
use dpp::smart_contract::version::{ContractVersion, ContractVersionStatus};
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::platform_value::Value;
use dpp::smart_contract::abi::predicate::DocumentAction;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use drive_contracts::admission::{admit_version, precheck_code, precheck_version};
use drive_contracts::background::BackgroundCompiler;
use drive_contracts::code::ContractRuntime;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const PUBLIC_KEY_WITH_LIMITS_CANNOT_SIGN_DATA_CONTRACT_TRANSITION: u32 = 20018;
const INVALID_SMART_CONTRACT_MANIFEST: u32 = 11201;
const INVALID_SMART_CONTRACT_MODULE: u32 = 11202;
const DATA_CONTRACT_IS_READONLY: u32 = 40001;
const CONTRACT_HAS_NO_CODE: u32 = 41600;
const SMART_CONTRACT_STOPPED: u32 = 41601;
const CONTRACT_VERSION_NOT_CALLABLE: u32 = 41603;
const CONTRACT_MANAGEMENT_NOT_ALLOWED: u32 = 41606;
const CONTRACT_MODULE_NOT_STORED: u32 = 41607;
const CONTRACT_PENDING_VERSION_MISMATCH: u32 = 41608;
const CONTRACT_VERSION_STATUS_UNCHANGED: u32 = 41609;
const CONTRACT_POLL_NOT_FOUND: u32 = 41613;
const CONTRACT_POLL_VOTER_NOT_EVONODE: u32 = 41614;
const CONTRACT_VOTE_UNCHANGED: u32 = 41615;
const DOCUMENT_REFUSED_BY_CONTRACT: u32 = 41618;

impl World {
    fn version(&self, number: u32) -> Option<ContractVersion> {
        self.platform
            .drive
            .fetch_executable_version(
                self.id(),
                number,
                None,
                &mut vec![],
                PlatformVersion::latest(),
            )
            .expect("expected to fetch a version")
    }

    fn ready_poll_id(&self, version: u32) -> Identifier {
        let pending = self.state().pending.expect("expected a waiting version");
        ContractPollSubject::VersionReady {
            version,
            manifest_hash: pending.manifest_hash,
        }
        .poll_id(self.id())
        .expect("expected the id of the poll")
    }

    async fn deploy_unsuccessfully(&self, actor: &Actor, deployment: ContractDeployment) -> u32 {
        let before = self.balance(actor);
        let deploy = self
            .act(actor, SmartContractAction::Deploy(deployment))
            .await;
        let result = self.process(deploy);
        assert!(self.balance(actor) < before, "the attempt must be paid for");
        code_of(&result)
    }

    async fn set_status(
        &self,
        version: u32,
        status: ContractVersionStatus,
    ) -> StateTransitionExecutionResult {
        let action = SmartContractAction::SetVersionStatus { version, status };
        self.process(self.act(&self.owner, action).await)
    }

    async fn call_version(&self, version: Option<u32>) -> CallResult {
        self.call(ContractMethodCall {
            version,
            ..run(&[])
        })
        .await
    }

    /// Has the evonodes report on the version that waits, and lets it activate.
    pub(super) async fn activate(&mut self, version: u32) {
        self.get_ready(version).await;
        self.block(vec![]);
        self.pass(2 * HOUR_MS);
        self.block(vec![]);
        assert_eq!(self.state().active_version, Some(version));
    }

    /// Has the owner add or change a document type.
    pub(super) async fn update_schema(
        &mut self,
        name: &str,
        schema: Value,
    ) -> StateTransitionExecutionResult {
        let platform_version = PlatformVersion::latest();
        let mut updated = self.contract.clone();
        updated.increment_version();
        updated
            .set_document_schema(name, schema, true, &mut vec![], platform_version)
            .expect("expected a valid document type");
        let updated = written_for_protocol_version(updated, platform_version)
            .expect("expected the contract to name its integer types");
        let update = DataContractUpdateTransition::new_from_data_contract(
            updated.clone(),
            &self.owner.identity.clone().into_partial_identity_info(),
            CRITICAL_KEY_ID,
            self.owner.contract_nonce(),
            0,
            &self.owner.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the update of a contract");
        let result = self.process(update);
        if matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        ) {
            self.contract = updated;
        }
        result
    }

    /// Starts a node that keeps its machine code in a directory, and returns the modules it
    /// compiles, in this order.
    fn compile_stored(&self, directory: &Path) -> Vec<Vec<u8>> {
        let compiled = RefCell::new(vec![]);
        let runtime = ContractRuntime::keeping_artifacts_in(directory).expect("expected an engine");
        let compiler = BackgroundCompiler {
            runtime: &runtime,
            drive: &self.platform.drive,
            last_block: &|| Some((self.now_ms.get(), PlatformVersion::latest())),
            compile: &|module| {
                compiled.borrow_mut().push(module.to_vec());
                Ok(())
            },
            is_stopping: &|| false,
        };
        assert!(compiler.compile_stored().is_empty());
        compiled.into_inner()
    }
}

fn code_of(result: &StateTransitionExecutionResult) -> u32 {
    use dpp::consensus::codes::ErrorWithCode;
    match result {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => error.code(),
        other => panic!("expected a paid error, got {other:?}"),
    }
}

#[tokio::test]
async fn should_activate_a_version_after_the_wait_that_follows_enough_reports() {
    let mut world = World::without_code().await;
    assert_eq!(world.try_state(), None);
    assert_paid_with_code(&world.call_version(None).await.result, CONTRACT_HAS_NO_CODE);

    world.deploy(0, |_| {}).await;
    let state = world.state();
    assert_eq!((state.last_version, state.active_version), (1, None));
    let poll_id = world.ready_poll_id(1);
    for index in 0..3 {
        let vote = world.vote(index, poll_id, true).await;
        world.succeed(vec![vote]);
    }
    world.block(vec![]);
    let pending = world.state().pending.expect("expected a waiting version");
    assert_eq!(pending.activates_at_ms, None);
    assert_paid_with_code(
        &world.call_version(None).await.result,
        SMART_CONTRACT_STOPPED,
    );

    // The fourth of five. The next block counts it.
    let deployed_at_ms = pending.deployed_at_ms;
    let vote = world.vote(3, poll_id, true).await;
    world.succeed(vec![vote]);
    assert_eq!(
        world.state().pending.expect("waiting").activates_at_ms,
        None
    );
    world.block(vec![]);
    let decided_at_ms = world.now_ms.get();
    let activates_at_ms = world
        .state()
        .pending
        .expect("expected a waiting version")
        .activates_at_ms
        .expect("expected the version to be ready");
    // As long as the evonodes took, and two minutes at least.
    assert!(decided_at_ms - deployed_at_ms < 120 * SECOND_MS);
    assert_eq!(activates_at_ms, decided_at_ms + 120 * SECOND_MS);

    world.now_ms.set(activates_at_ms - SECOND_MS - 1);
    world.block(vec![]);
    assert_eq!(world.state().active_version, None);
    world.now_ms.set(activates_at_ms - SECOND_MS);
    world.block(vec![]);
    let state = world.state();
    assert_eq!((state.active_version, state.pending), (Some(1), None));
    let version = world.version(1).expect("expected the version");
    assert_eq!(version.v0().activated_at_ms, Some(activates_at_ms));
    assert_success(&world.call_version(None).await.result);
}

#[tokio::test]
async fn should_take_gifts_and_new_code_while_a_contract_froze_itself() {
    let mut world = World::new().await;
    let set_frozen = |frozen| run(&[Step::Ask(HostRequest::SetFrozen { frozen })]);
    let while_frozen = |call| ContractMethodCall {
        method: RUN_FROZEN.to_string(),
        ..call
    };
    assert_success(&world.call(set_frozen(true)).await.result);
    assert_paid_with_code(
        &world.call(set_frozen(false)).await.result,
        SMART_CONTRACT_STOPPED,
    );

    let gift = SmartContractAction::Deposit(ContractDeposit {
        bucket: MAIN.to_string(),
        amounts: vec![credits(9_000)],
    });
    let give = world.act(&world.user, gift).await;
    world.succeed(vec![give]);
    world.deploy(1, |_| {}).await;
    world.get_ready(2).await;
    world.block(vec![]);
    world.pass(2 * HOUR_MS);
    world.block(vec![]);
    let state = world.state();
    assert_eq!(
        (state.active_version, state.frozen_by_contract),
        (Some(2), true)
    );
    assert_paid_with_code(&world.call(run(&[])).await.result, SMART_CONTRACT_STOPPED);

    assert_success(&world.call(while_frozen(set_frozen(false))).await.result);
    assert_success(&world.call(run(&[])).await.result);
}

#[tokio::test]
async fn should_count_only_the_votes_of_active_evonodes() {
    let mut world = World::without_code().await;
    world.deploy(0, |_| {}).await;
    let poll_id = world.ready_poll_id(1);

    let mut masternodes = add_voters(&mut world.platform, 1, false, 900);
    world.evonodes.append(&mut masternodes);
    let vote = world.vote(5, poll_id, true).await;
    assert_unpaid_with_code(&world.process(vote), CONTRACT_POLL_VOTER_NOT_EVONODE);
    let vote = world.vote(0, Identifier::new([9; 32]), true).await;
    assert_unpaid_with_code(&world.process(vote), CONTRACT_POLL_NOT_FOUND);
    world.evonodes[0].nonce -= 1;

    for index in 0..4 {
        let vote = world.vote(index, poll_id, true).await;
        world.succeed(vec![vote]);
        if index < 3 {
            continue;
        }
        // One of the four is banned before the next block counts them.
        change_masternode(
            &world.platform,
            world.evonodes[0].pro_tx_hash,
            |masternode| masternode.state.pose_ban_height = Some(40),
        );
    }
    let vote = world.vote(1, poll_id, true).await;
    assert_unpaid_with_code(&world.process(vote), CONTRACT_VOTE_UNCHANGED);
    let subject = ContractPollSubject::VersionReady {
        version: 1,
        manifest_hash: world.state().pending.expect("waiting").manifest_hash,
    };
    // Four active evonodes, all of whom are needed, and the vote of the banned one is gone.
    assert_eq!(world.poll(&subject).expect("open").v0().in_favour, 3);

    let vote = world.vote(4, poll_id, true).await;
    world.succeed(vec![vote]);
    world.block(vec![]);
    assert!(world
        .state()
        .pending
        .expect("expected a waiting version")
        .activates_at_ms
        .is_some());
    assert_eq!(world.poll(&subject), None);
}

#[tokio::test]
async fn should_deploy_modules_that_were_stored_before() {
    let mut world = World::without_code().await;
    let mut deployment = deployment(3, |_| {});
    let modules = std::mem::take(&mut deployment.modules);
    let module = modules[0].clone();
    assert_eq!(
        world
            .deploy_unsuccessfully(&world.owner, deployment.clone())
            .await,
        CONTRACT_MODULE_NOT_STORED
    );
    assert_eq!(world.try_state(), None);

    let upload = SmartContractAction::StoreCode(ContractCodeUpload { modules });
    let first = world.balance(&world.owner);
    let store = world.act(&world.owner, upload.clone()).await;
    world.succeed(vec![store]);
    let second = world.balance(&world.owner);
    assert_eq!(world.try_state(), None);
    // What is stored already costs the check, and no storage.
    let store = world.act(&world.owner, upload).await;
    world.succeed(vec![store]);
    assert!(second - world.balance(&world.owner) < (first - second) / 2);

    // Check tx leaves stored code to the block, and asks for the most that can cost.
    let platform_version = PlatformVersion::latest();
    let manifest = &deployment.manifest;
    let left_open = precheck_version(&world.contract, manifest, &[], false, platform_version)
        .expect("expected a price");
    let checked = admit_version(
        &world.contract,
        manifest,
        &[],
        |_| Ok(Some(module.to_vec())),
        platform_version,
    )
    .expect("expected a price");
    assert!(left_open.result.is_ok() && checked.result.is_ok());
    assert!(left_open.fee > checked.fee);
    // What it let in once it does not check again after every block, and asks the same for it.
    let garbage = [BinaryData::new(vec![0; 100])];
    let check = |checked_before| {
        precheck_code(&garbage, checked_before, platform_version).expect("expected a price")
    };
    let (first, again) = (check(false), check(true));
    assert!(first.result.is_err() && again.result.is_ok());
    assert_eq!(first.fee, again.fee);

    let deploy = world
        .act(&world.owner, SmartContractAction::Deploy(deployment))
        .await;
    world.succeed(vec![deploy]);
    world.get_ready(1).await;
    assert_eq!(world.state().last_version, 1);
}

#[tokio::test]
async fn should_stop_reading_stored_modules_at_the_most_code_a_version_can_hold() {
    let world = World::without_code().await;
    let platform_version = PlatformVersion::latest();
    let limits = platform_version
        .system_limits
        .smart_contracts
        .as_ref()
        .expect("expected smart contracts");
    let largest = limits.max_state_transition_size;
    let mut deployment = deployment(0, |manifest| {
        let more = 1..limits.version.max_modules;
        manifest.modules.extend(more.map(|index| Module {
            name: format!("z{index:02}"),
            code_hash: hash_single(index.to_be_bytes()),
            exports: vec![],
            dependencies: vec![],
        }));
    });
    deployment.modules.clear();

    let mut read = 0;
    let refused = admit_version(
        &world.contract,
        &deployment.manifest,
        &[],
        |_| {
            read += largest;
            Ok(Some(vec![0; largest as usize]))
        },
        platform_version,
    )
    .expect("expected a price");
    assert!(refused.result.is_err());
    let most = u64::from(limits.version.max_code_bytes);
    assert!(
        read > most && read <= most + largest,
        "it read {read} bytes"
    );

    let fees = &platform_version.fee_version.storage;
    let cost = refused.fee + read * fees.storage_load_credit_per_byte;
    let floor = SmartContractAction::Deploy(deployment)
        .minimum_fee(platform_version)
        .expect("expected the least fee");
    assert!(floor > cost, "a signer with {floor} cannot pay {cost}");
}

#[tokio::test]
async fn should_store_a_module_once_for_every_contract() {
    let mut world = World::without_code().await;
    let storage_fee = async |world: &World, deployment| {
        let action = SmartContractAction::Deploy(deployment);
        let result = world.process(world.act(&world.owner, action).await);
        let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = result else {
            panic!("expected a deployment, got {result:?}");
        };
        fee_result.storage_fee
    };
    let first = storage_fee(&world, deployment(1, |_| {})).await;

    world.register(|contract| contract).await;
    let mut shared = deployment(1, |_| {});
    let module = std::mem::take(&mut shared.modules).remove(0);
    let second = storage_fee(&world, shared).await;

    let fees = &PlatformVersion::latest().fee_version.storage;
    let bytes = module.len() as u64;
    assert!(first - second > bytes * fees.storage_disk_usage_credit_per_byte);
}

#[tokio::test]
async fn should_charge_for_code_that_is_not_admitted() {
    let world = World::without_code().await;
    let garbage = |change: fn(&mut ContractDeployment)| {
        let mut deployment = deployment(0, |_| {});
        change(&mut deployment);
        deployment
    };
    let start = garbage(|deployment| {
        let module = wat::parse_str(
            r#"(module (memory (export "memory") 1) (func $go) (start $go)
                (func (export "run") (param i32)))"#,
        )
        .expect("expected a module");
        let Manifest::V0(manifest) = &mut deployment.manifest;
        manifest.modules[0].code_hash = hash_single(&module);
        deployment.modules = vec![BinaryData::new(module)];
    });
    assert_eq!(
        world.deploy_unsuccessfully(&world.owner, start).await,
        INVALID_SMART_CONTRACT_MODULE
    );
    let absent = garbage(|deployment| {
        let Manifest::V0(manifest) = &mut deployment.manifest;
        manifest.methods[0].export = "walk".to_string();
    });
    assert_eq!(
        world.deploy_unsuccessfully(&world.owner, absent).await,
        INVALID_SMART_CONTRACT_MANIFEST
    );
    let undeclared = garbage(|deployment| {
        let Manifest::V0(manifest) = &mut deployment.manifest;
        manifest.capabilities.push(Capability::Randomness);
        manifest.capabilities.sort();
    });
    assert_eq!(
        world.deploy_unsuccessfully(&world.owner, undeclared).await,
        INVALID_SMART_CONTRACT_MANIFEST,
        "the network has no randomness to offer yet"
    );
    assert_eq!(world.try_state(), None);
}

#[tokio::test]
async fn should_let_only_the_owner_manage_the_code() {
    let world = World::new().await;
    for action in [
        SmartContractAction::Deploy(deployment(1, |_| {})),
        SmartContractAction::StoreCode(ContractCodeUpload {
            modules: vec![puppet(1)],
        }),
        SmartContractAction::CancelPendingVersion { version: 2 },
        SmartContractAction::SetVersionStatus {
            version: 1,
            status: ContractVersionStatus::Deprecated,
        },
    ] {
        let transition = world.act(&world.user, action).await;
        assert_paid_with_code(&world.process(transition), CONTRACT_MANAGEMENT_NOT_ALLOWED);
    }
}

/// Whoever holds a key that may only spend so much could otherwise put code in place that takes
/// everything.
#[tokio::test]
async fn should_not_let_a_key_with_limits_change_the_code() {
    let mut world = World::new().await;
    world.deploy(2, |_| {}).await;
    let key_id = world.add_key_with_a_budget();
    let act = async |action| {
        let nonce = world.owner.contract_nonce();
        world.process(act_with_key(&world.owner, key_id, world.id(), action, nonce).await)
    };
    let upload = ContractCodeUpload {
        modules: vec![puppet(3)],
    };
    for action in [
        SmartContractAction::StoreCode(upload),
        SmartContractAction::Deploy(deployment(3, |_| {})),
        SmartContractAction::CancelPendingVersion { version: 2 },
        SmartContractAction::SetVersionStatus {
            version: 1,
            status: ContractVersionStatus::Deprecated,
        },
    ] {
        assert_unpaid_with_code(
            &act(action).await,
            PUBLIC_KEY_WITH_LIMITS_CANNOT_SIGN_DATA_CONTRACT_TRANSITION,
        );
    }
    assert_success(&act(SmartContractAction::Call(run(&[]))).await);
}

/// A node could otherwise prove any state of a contract, and say that the transaction led to it.
#[tokio::test]
async fn should_not_accept_a_proof_of_a_change_that_did_not_happen() {
    let world = World::new().await;
    world.deploy(2, |_| {}).await;
    let block_info = BlockInfo {
        time_ms: world.now_ms.get(),
        ..Default::default()
    };
    for action in [
        SmartContractAction::Deploy(deployment(3, |_| {})),
        SmartContractAction::CancelPendingVersion { version: 1 },
        SmartContractAction::CancelPendingVersion { version: 2 },
        SmartContractAction::CancelPendingVersion { version: 3 },
        SmartContractAction::SetVersionStatus {
            version: 1,
            status: ContractVersionStatus::Deprecated,
        },
    ] {
        let claimed = world.act(&world.owner, action.clone()).await;
        let proven = world.proven_root_hash(&claimed, &block_info);
        assert!(proven.is_err(), "{action:?}");
    }
    let deployed = SmartContractAction::Deploy(deployment(2, |_| {}));
    let deployed = world.act(&world.owner, deployed).await;
    world
        .proven_root_hash(&deployed, &block_info)
        .expect("expected a proof of what did happen");
}

#[tokio::test]
async fn should_give_a_replacement_a_round_of_its_own() {
    let mut world = World::new().await;
    world.deploy(1, |_| {}).await;
    let replaced = world.ready_poll_id(2);
    let vote = world.vote(0, replaced, true).await;
    world.succeed(vec![vote]);

    world.deploy(2, |_| {}).await;
    let state = world.state();
    assert_eq!(state.pending.expect("waiting").version, 3);
    world.block(vec![]);
    let vote = world.vote(1, replaced, true).await;
    assert_unpaid_with_code(&world.process(vote), CONTRACT_POLL_NOT_FOUND);
    world.evonodes[1].nonce -= 1;

    let cancel = |version| SmartContractAction::CancelPendingVersion { version };
    let wrong = world.act(&world.owner, cancel(2)).await;
    assert_paid_with_code(&world.process(wrong), CONTRACT_PENDING_VERSION_MISMATCH);
    // A poll whose version is gone takes no vote, even in the block that ended it.
    let ended = world.ready_poll_id(3);
    let right = world.act(&world.owner, cancel(3)).await;
    let vote = world.vote(1, ended, true).await;
    let results = world.block(vec![right, vote]);
    assert_success(&results[0]);
    assert_unpaid_with_code(&results[1], CONTRACT_POLL_NOT_FOUND);
    world.evonodes[1].nonce -= 1;
    let state = world.state();
    assert_eq!((state.active_version, state.pending), (Some(1), None));
    // The number of a version is never given again.
    world.deploy(2, |_| {}).await;
    assert_eq!(world.state().pending.expect("waiting").version, 4);
}

#[tokio::test]
async fn should_keep_an_older_version_callable_until_its_support_ends() {
    const NOTICE_MS: u64 = 24 * HOUR_MS;
    let mut world = World::with_manifest(|manifest| manifest.policy.notice_ms = NOTICE_MS).await;
    world.deploy(1, |_| {}).await;
    world.get_ready(2).await;
    world.block(vec![]);
    // The first version promised to announce its replacement a day before.
    world.pass(2 * HOUR_MS);
    world.block(vec![]);
    assert_eq!(world.state().active_version, Some(1));
    world.pass(NOTICE_MS);
    world.block(vec![]);
    assert_eq!(world.state().active_version, Some(2));

    assert_success(&world.call_version(None).await.result);
    let old = world.call_version(Some(1)).await;
    assert_success(&old.result);
    assert_eq!(old.receipt.expect("expected a receipt").v0().version, 1);

    assert_success(&world.set_status(1, ContractVersionStatus::Deprecated).await);
    assert_paid_with_code(
        &world.set_status(1, ContractVersionStatus::Deprecated).await,
        CONTRACT_VERSION_STATUS_UNCHANGED,
    );
    assert_success(&world.call_version(Some(1)).await.result);
    assert_success(
        &world
            .set_status(1, ContractVersionStatus::Unsupported)
            .await,
    );
    assert_success(&world.call_version(Some(1)).await.result);
    world.pass(NOTICE_MS);
    assert_paid_with_code(
        &world.call_version(Some(1)).await.result,
        CONTRACT_VERSION_NOT_CALLABLE,
    );
    assert_success(&world.call_version(Some(2)).await.result);
}

#[tokio::test]
async fn should_keep_the_machine_code_of_the_versions_that_can_be_called() {
    let mut world = World::new().await;
    world.deploy(1, |_| {}).await;
    let directory = tempfile::tempdir().expect("expected a directory");
    let kept = || -> BTreeSet<_> {
        fs::read_dir(directory.path())
            .expect("expected to read the directory")
            .map(|entry| entry.expect("expected an entry").file_name())
            .collect()
    };
    fs::write(directory.path().join("another"), b"of an earlier build")
        .expect("expected to write a file");
    assert_eq!(world.compile_stored(directory.path()).len(), 2);
    let both = kept();
    assert_eq!(both.len(), 2, "the active version and the one that waits");
    assert!(world.compile_stored(directory.path()).is_empty());
    assert_eq!(kept(), both);

    world.activate(2).await;
    assert_success(
        &world
            .set_status(1, ContractVersionStatus::Unsupported)
            .await,
    );
    world.block(vec![]);
    world.compile_stored(directory.path());
    let second = kept();
    assert_eq!(second.len(), 1);
    assert!(second.is_subset(&both));

    // The predicates of the active version judge writes when nobody can call it any more.
    assert_success(
        &world
            .set_status(2, ContractVersionStatus::Unsupported)
            .await,
    );
    world.block(vec![]);
    world.compile_stored(directory.path());
    assert_eq!(kept(), second);
}

#[tokio::test]
async fn should_ask_the_active_version_about_a_write_after_its_support_ended() {
    let world = World::with_manifest(|manifest| {
        manifest.predicates = vec![Predicate {
            document_type: NOTE.to_string(),
            action: DocumentAction::Create,
            module: MAIN.to_string(),
            export: "deny".to_string(),
            max_units: 500_000,
        }];
    })
    .await;
    assert_success(
        &world
            .set_status(1, ContractVersionStatus::Unsupported)
            .await,
    );
    world.block(vec![]);
    let (_, create) = world.create_note("first").await;
    assert_paid_with_code(&world.process(create), DOCUMENT_REFUSED_BY_CONTRACT);
}

#[tokio::test]
async fn should_compile_first_what_blocks_run_first() {
    let mut world = World::new().await;
    world.deploy(1, |_| {}).await;
    let other_id = world.add_contract().await;
    world.turn_to(other_id);
    world.deploy(2, |_| {}).await;
    world.get_ready(2).await;
    world.block(vec![]);
    assert!(world
        .state()
        .pending
        .expect("expected a waiting version")
        .activates_at_ms
        .is_some());

    let directory = tempfile::tempdir().expect("expected a directory");
    // The versions that run, the one whose time is set, and the one that was deployed before it.
    let marks: Vec<_> = world
        .compile_stored(directory.path())
        .iter()
        .map(|module| *module.last().expect("expected the mark of a puppet"))
        .collect();
    assert_eq!(marks, [0, 2, 1]);
}

#[tokio::test]
async fn should_never_replace_a_contract_that_promised_so() {
    let world = World::with_manifest(|manifest| manifest.policy.update = UpdatePolicy::Never).await;
    assert_eq!(
        world
            .deploy_unsuccessfully(&world.owner, deployment(1, |_| {}))
            .await,
        CONTRACT_MANAGEMENT_NOT_ALLOWED
    );
    assert_paid_with_code(
        &world
            .set_status(1, ContractVersionStatus::Unsupported)
            .await,
        CONTRACT_MANAGEMENT_NOT_ALLOWED,
    );
    assert_success(&world.set_status(1, ContractVersionStatus::Deprecated).await);
}

#[tokio::test]
async fn should_not_give_code_to_a_read_only_contract() {
    let mut world = World::without_code().await;
    let identity_nonce = world.owner.identity_nonce();
    let mut contract = contract_of(world.owner.id(), identity_nonce);
    contract.config_mut().set_readonly(true);
    let create = create_contract(&world.owner, &contract, identity_nonce).await;
    world.succeed(vec![create]);
    world.contract = contract;
    assert_eq!(
        world
            .deploy_unsuccessfully(&world.owner, deployment(0, |_| {}))
            .await,
        DATA_CONTRACT_IS_READONLY
    );
}

/// One more required property is enough to stop code that does not know it.
#[tokio::test]
async fn should_keep_the_document_types_of_a_contract_that_promised_its_code() {
    let stricter = platform_value!({
        "type": "object",
        "canBeDeleted": true,
        "tokenCost": {
            "create": { "tokenPosition": 0, "amount": 1, "gasFeesPaidBy": 1 }
        },
        "properties": {
            "text": { "type": "string", "maxLength": 64, "position": 0 },
            "ransom": {
                "type": "string", "maxLength": 8, "requiredSince": 3, "position": 1
            }
        },
        "required": ["text", "ransom"],
        "additionalProperties": false
    });
    let new_type = platform_value!({
        "type": "object",
        "properties": { "text": { "type": "string", "maxLength": 64, "position": 0 } },
        "additionalProperties": false
    });
    type Change = fn(&mut Policy);
    let promises: [(Change, bool); 4] = [
        (|_| {}, false),
        (|policy| policy.update = UpdatePolicy::Never, true),
        (
            |policy| policy.update = UpdatePolicy::OwnerWithContractApproval,
            true,
        ),
        (|policy| policy.notice_ms = HOUR_MS, true),
    ];
    for (promise, holds) in promises {
        let mut world = World::with_manifest(|manifest| promise(&mut manifest.policy)).await;
        assert_success(&world.update_schema("extra", new_type.clone()).await);
        let result = world.update_schema(PASS, stricter.clone()).await;
        if holds {
            assert_paid_with_code(&result, CONTRACT_MANAGEMENT_NOT_ALLOWED);
        } else {
            assert_success(&result);
        }
    }
}

#[tokio::test]
async fn should_let_the_owner_retire_old_versions_of_a_contract_that_never_changes() {
    let mut world = World::new().await;
    // The last version of a contract that closes: it offers nothing any more.
    world
        .deploy(1, |manifest| {
            manifest.methods.clear();
            manifest.policy.update = UpdatePolicy::Never;
        })
        .await;
    world.activate(2).await;
    assert_success(&world.call_version(Some(1)).await.result);
    assert_success(
        &world
            .set_status(1, ContractVersionStatus::Unsupported)
            .await,
    );
    world.block(vec![]);
    assert_paid_with_code(
        &world.call_version(Some(1)).await.result,
        CONTRACT_VERSION_NOT_CALLABLE,
    );
}

#[tokio::test]
async fn should_take_an_approval_only_from_the_active_version() {
    let approval = UpdatePolicy::OwnerWithContractApproval;
    let mut world = World::with_manifest(|manifest| manifest.policy.update = approval).await;
    let approve = |deployment: &ContractDeployment| HostRequest::ApproveUpdate {
        manifest_hash: Some(hash_single(
            encode(&deployment.manifest).expect("expected the manifest"),
        )),
    };
    // The second version approves nothing, ever.
    let second = deployment(1, |manifest| {
        manifest.methods.clear();
        manifest.policy.update = approval;
    });
    let third = deployment(2, |_| {});
    assert_eq!(world.ask(approve(&second)).await, HostResponse::Done);
    let deploy = world
        .act(&world.owner, SmartContractAction::Deploy(second))
        .await;
    world.succeed(vec![deploy]);
    // What the first version approves while the second one waits ends with it.
    assert_eq!(world.ask(approve(&third)).await, HostResponse::Done);
    world.activate(2).await;
    assert_eq!(world.state().approved_manifest, None);

    let call = world
        .call(ContractMethodCall {
            version: Some(1),
            ..run(&[Step::Ask(approve(&third))])
        })
        .await;
    assert!(matches!(
        call.failure(),
        ContractCallFailure::Request { .. }
    ));
    assert_eq!(
        world.deploy_unsuccessfully(&world.owner, third).await,
        CONTRACT_MANAGEMENT_NOT_ALLOWED
    );
}

#[tokio::test]
async fn should_replace_a_contract_only_with_what_its_code_approved() {
    let world = World::with_manifest(|manifest| {
        manifest.policy.update = UpdatePolicy::OwnerWithContractApproval
    })
    .await;
    let next = deployment(1, |_| {});
    let manifest_hash = hash_single(encode(&next.manifest).expect("expected the manifest"));
    assert_eq!(
        world
            .deploy_unsuccessfully(&world.owner, next.clone())
            .await,
        CONTRACT_MANAGEMENT_NOT_ALLOWED
    );
    let approve = |manifest_hash| HostRequest::ApproveUpdate { manifest_hash };
    assert_eq!(
        world.ask(approve(Some(manifest_hash))).await,
        HostResponse::Done
    );
    assert_eq!(
        world
            .deploy_unsuccessfully(&world.owner, deployment(2, |_| {}))
            .await,
        CONTRACT_MANAGEMENT_NOT_ALLOWED
    );
    let deploy = world
        .act(&world.owner, SmartContractAction::Deploy(next))
        .await;
    world.succeed(vec![deploy]);
    assert_eq!(world.state().approved_manifest, None);
}
