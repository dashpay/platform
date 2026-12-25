use crate::drive::Drive;
use crate::query::smart_contract_query::{
    OpenContractPoll, SmartContractDriveQuery, SmartContractQueryResult,
};
use crate::util::batch::drive_op_batch::SmartContractOperationType as Operation;
use crate::util::batch::DriveOperation;
use crate::util::test_helpers::setup::{
    setup_drive_with_initial_state_structure, setup_system_data_contract,
};
use dpp::block::block_info::BlockInfo;
use dpp::dashvm_abi::host::OnFailure;
use dpp::dashvm_abi::manifest::{
    Callers, Deposits, Manifest, ManifestV0, Method, Module, Policy, ReceiptPolicy, TokenDeposits,
    UpdatePolicy,
};
use dpp::dashvm_abi::{ABI_VERSION, MAIN_BUCKET};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::fee_result::refunds::FeeRefunds;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::SignedCredits;
use dpp::identifier::Identifier;
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::prelude::TimestampMillis;
use dpp::smart_contract::job::{ContractJob, ContractJobV0};
use dpp::smart_contract::module_hash;
use dpp::smart_contract::network_action::ContractNetworkAction;
use dpp::smart_contract::poll::{
    ContractPoll, ContractPollKind, ContractPollOutcome, ContractPollSubject, ContractPollV0,
    StoredContractVote,
};
use dpp::smart_contract::receipt::{
    ContractCallOutcome, ContractInvocation, ContractReceipt, ContractReceiptV0, ReturnedValue,
};
use dpp::smart_contract::state::{
    ContractExecutionState, ContractExecutionStateV0, PendingContractVersion,
};
use dpp::smart_contract::version::{ContractVersion, ContractVersionV0};
use dpp::tests::fixtures::get_dashpay_contract_fixture;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

const HOUR_MS: u64 = 3_600_000;

/// A Drive with one contract, which has no code yet.
fn drive_with_contract() -> (Drive, Identifier) {
    let drive = setup_drive_with_initial_state_structure(None);
    let contract =
        get_dashpay_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
            .data_contract_owned();
    setup_system_data_contract(&drive, &contract, None);
    (drive, contract.id())
}

/// A Drive with one contract that may have code.
fn drive_with_smart_contract() -> (Drive, Identifier) {
    let (drive, contract_id) = drive_with_contract();
    write(
        &drive,
        vec![
            Operation::AddExecutable { contract_id },
            Operation::SetState {
                contract_id,
                previous: None,
                state: Box::default(),
            },
        ],
    );
    (drive, contract_id)
}

fn apply(drive: &Drive, operations: Vec<Operation>, apply: bool) -> FeeResult {
    drive
        .apply_drive_operations(
            operations
                .into_iter()
                .map(DriveOperation::SmartContractOperation)
                .collect(),
            apply,
            &BlockInfo::default(),
            None,
            PlatformVersion::latest(),
        )
        .expect("should apply the operations")
}

fn write(drive: &Drive, operations: Vec<Operation>) -> FeeResult {
    apply(drive, operations, true)
}

/// Asks `query` with and without a proof, and checks that both give the same answer and that the
/// proof leads to the root hash of the state.
fn ask(drive: &Drive, query: SmartContractDriveQuery) -> SmartContractQueryResult {
    let platform_version = PlatformVersion::latest();
    let answer = query
        .execute_no_proof(drive, None, &mut vec![], platform_version)
        .expect("should answer");
    let proof = query
        .execute_with_proof(drive, None, &mut vec![], platform_version)
        .expect("should prove");
    let (root_hash, proved) = query
        .verify_proof(&proof, platform_version)
        .expect("should verify");
    let state_root_hash = drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .expect("should read the root hash");
    assert_eq!(root_hash, state_root_hash);
    assert_eq!(proved, answer, "{query:?}");
    answer
}

fn contract_credits(drive: &Drive) -> SignedCredits {
    drive
        .calculate_total_credits_balance(None, &PlatformVersion::latest().drive)
        .expect("should add up the credits")
        .total_in_smart_contracts
}

fn state_with_pending(activates_at_ms: Option<TimestampMillis>) -> ContractExecutionState {
    ContractExecutionStateV0 {
        last_version: 1,
        pending: Some(PendingContractVersion {
            version: 1,
            manifest_hash: Bytes32::new([3; 32]),
            deployed_at_ms: 1_000,
            activates_at_ms,
        }),
        ..Default::default()
    }
    .into()
}

fn no_deposits() -> Deposits {
    Deposits {
        credits: false,
        tokens: TokenDeposits::None,
        bucket: MAIN_BUCKET.to_string(),
    }
}

fn version() -> ContractVersion {
    ContractVersionV0 {
        manifest: Manifest::V0(ManifestV0 {
            abi_version: ABI_VERSION,
            modules: vec![Module {
                name: "main".to_string(),
                code_hash: [7; 32],
                exports: vec![],
                dependencies: vec![],
            }],
            methods: vec![Method {
                name: "poke".to_string(),
                module: "main".to_string(),
                export: "poke".to_string(),
                callers: Callers {
                    identities: true,
                    contracts: true,
                    jobs: true,
                },
                deposits: no_deposits(),
                while_frozen: false,
            }],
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
        activated_at_ms: None,
        deprecated: false,
        unsupported_from_ms: None,
    }
    .into()
}

fn receipt(expires_at_ms: Option<TimestampMillis>) -> ContractReceipt {
    ContractReceiptV0 {
        invocation: ContractInvocation::Transaction {
            identity_id: Identifier::new([5; 32]),
            nonce: 1,
        },
        version: 1,
        method: "poke".to_string(),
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
        expires_at_ms,
    }
    .into()
}

fn job(contract_id: Identifier, due_at_ms: TimestampMillis) -> ContractJob {
    ContractJobV0 {
        target_contract_id: contract_id,
        method: "tick".to_string(),
        arguments: BinaryData::new(vec![]),
        planned_for_ms: due_at_ms,
        due_at_ms,
        period_ms: Some(HOUR_MS),
        payer_bucket: "main".to_string(),
        max_fee: 1_000,
        on_failure: OnFailure::Skip,
        cancel_authority: None,
        run: 0,
        attempts: 0,
    }
    .into()
}

/// A poll about freezing the contract, and its id.
fn freeze_poll(contract_id: Identifier, nonce: u64) -> (Identifier, ContractPoll) {
    let subject = ContractPollSubject::NetworkAction {
        proposer_id: Identifier::new([5; 32]),
        nonce,
        action: ContractNetworkAction::Freeze,
    };
    let poll_id = subject.poll_id(contract_id).expect("should hash");
    let poll = ContractPollV0 {
        contract_id,
        subject,
        opened_at_ms: 1_000,
        closes_at_ms: Some(1_000 + HOUR_MS),
        in_favour: 0,
        outcome: ContractPollOutcome::Open,
    };
    (poll_id, poll.into())
}

/// A poll about whether the evonodes can run version 1 of the contract, and its id.
fn readiness_poll(contract_id: Identifier) -> (Identifier, ContractPoll) {
    let subject = ContractPollSubject::VersionReady {
        version: 1,
        manifest_hash: Bytes32::new([3; 32]),
    };
    let poll_id = subject.poll_id(contract_id).expect("should hash");
    let poll = ContractPollV0 {
        contract_id,
        subject,
        opened_at_ms: 1_000,
        closes_at_ms: None,
        in_favour: 0,
        outcome: ContractPollOutcome::Open,
    };
    (poll_id, poll.into())
}

/// A Drive with one of everything that contracts with code store, and more of what there are
/// several of: the contract waits for a version.
pub(crate) fn drive_with_everything_of_smart_contracts() -> Drive {
    let (drive, contract_id) = drive_with_smart_contract();
    let mut operations = vec![Operation::SetState {
        contract_id,
        previous: Some(Box::default()),
        state: Box::new(state_with_pending(Some(5_000))),
    }];
    for index in 1..=3u8 {
        let id = Identifier::new([index; 32]);
        operations.push(Operation::AddModule {
            contract_id,
            module: vec![index; 100],
        });
        operations.push(Operation::SetVersion {
            contract_id,
            number: u32::from(index),
            version: Box::new(version()),
        });
        operations.push(Operation::AddReceipt {
            contract_id,
            receipt_id: id,
            receipt: Box::new(receipt((index > 1).then_some(u64::from(index)))),
            payer_id: contract_id,
        });
        operations.push(Operation::SetJob {
            contract_id,
            job_id: id,
            previous_due_at_ms: None,
            job: Box::new(job(contract_id, u64::from(index))),
            payer_id: contract_id,
        });
        operations.push(Operation::AddCredits {
            contract_id,
            bucket: format!("bucket{index}"),
            amount: 100,
        });
    }
    let polls = [
        freeze_poll(contract_id, 1),
        freeze_poll(contract_id, 2),
        readiness_poll(contract_id),
    ];
    for (poll_id, poll) in &polls {
        operations.push(Operation::OpenPoll {
            poll_id: *poll_id,
            poll: Box::new(poll.clone()),
        });
    }
    write(&drive, operations);
    for (poll_id, _) in &polls {
        for voter in 1..=3 {
            vote(&drive, *poll_id, voter, true);
        }
    }
    drive
}

fn vote(drive: &Drive, poll_id: Identifier, voter: u8, in_favour: bool) {
    use crate::drive::votes::resolved::votes::resolved_contract_vote::ResolvedContractVote;
    use crate::drive::votes::resolved::votes::ResolvedVote;

    let platform_version = PlatformVersion::latest();
    let pro_tx_hash = Identifier::new([voter; 32]);
    let vote = ResolvedContractVote {
        poll_id,
        poll: stored_poll(drive, poll_id).expect("should have the poll"),
        in_favour,
        previous: drive
            .fetch_contract_poll_vote(poll_id, pro_tx_hash, None, &mut vec![], platform_version)
            .expect("should read the vote"),
    };
    drive
        .register_identity_vote(
            pro_tx_hash.to_buffer(),
            4,
            ResolvedVote::ContractVote(vote),
            None,
            &BlockInfo::default(),
            None,
            platform_version,
        )
        .expect("should vote");
}

fn stored_poll(drive: &Drive, poll_id: Identifier) -> Option<ContractPoll> {
    drive
        .fetch_contract_poll(poll_id, None, &mut vec![], PlatformVersion::latest())
        .expect("should read the poll")
}

/// An estimate is what a transition is refused by before it runs, so it may not be below what the
/// same operations cost.
fn assert_estimate_covers(drive: &Drive, operations: Vec<Operation>) {
    let estimated = apply(drive, operations.clone(), false);
    let actual = write(drive, operations.clone());
    assert!(
        estimated.storage_fee >= actual.storage_fee
            && estimated.processing_fee >= actual.processing_fee,
        "estimated {estimated:?} for {actual:?} of {operations:?}"
    );
}

#[test]
fn should_answer_that_a_contract_without_code_has_none() {
    let (drive, contract_id) = drive_with_contract();
    let missing = Identifier::new([9; 32]);
    for contract_id in [contract_id, missing] {
        assert_eq!(
            ask(&drive, SmartContractDriveQuery::State { contract_id }),
            SmartContractQueryResult::State(None)
        );
        assert_eq!(
            ask(
                &drive,
                SmartContractDriveQuery::Versions {
                    contract_id,
                    start_after: None,
                    limit: 10,
                }
            ),
            SmartContractQueryResult::Versions(BTreeMap::new())
        );
        assert_eq!(
            ask(
                &drive,
                SmartContractDriveQuery::Credits {
                    contract_id,
                    buckets: vec!["main".to_string()],
                }
            ),
            SmartContractQueryResult::Credits([("main".to_string(), 0)].into())
        );
        assert_eq!(
            ask(
                &drive,
                SmartContractDriveQuery::Receipts {
                    contract_id,
                    receipt_ids: vec![missing],
                }
            ),
            SmartContractQueryResult::Receipts([(missing, None)].into())
        );
    }
}

#[test]
fn should_store_the_code_of_a_contract() {
    let (drive, contract_id) = drive_with_smart_contract();
    let module = vec![0xAB; 5_000];
    let hash = Bytes32::new(module_hash(&module));
    assert_estimate_covers(
        &drive,
        vec![
            Operation::AddModule {
                contract_id,
                module: module.clone(),
            },
            Operation::SetVersion {
                contract_id,
                number: 1,
                version: Box::new(version()),
            },
        ],
    );

    let absent = Bytes32::new([1; 32]);
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::Modules {
                contract_id,
                code_hashes: vec![hash, absent],
            }
        ),
        SmartContractQueryResult::Modules(
            [(hash, Some(BinaryData::new(module))), (absent, None)].into()
        )
    );
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::Versions {
                contract_id,
                start_after: None,
                limit: 10,
            }
        ),
        SmartContractQueryResult::Versions([(1, version())].into())
    );
}

#[test]
fn should_list_a_version_as_due_only_while_it_waits_for_its_time() {
    let (drive, contract_id) = drive_with_smart_contract();
    let platform_version = PlatformVersion::latest();
    let due_at = |time_ms| {
        drive
            .fetch_due_contract_activations(time_ms, 10, None, platform_version)
            .expect("should read what is due")
    };
    let set = |previous: ContractExecutionState, state: ContractExecutionState| {
        write(
            &drive,
            vec![Operation::SetState {
                contract_id,
                previous: Some(Box::new(previous)),
                state: Box::new(state),
            }],
        );
    };

    set(ContractExecutionState::default(), state_with_pending(None));
    assert!(due_at(u64::MAX).is_empty());
    set(state_with_pending(None), state_with_pending(Some(5_000)));
    assert!(due_at(4_999).is_empty());
    assert_eq!(due_at(5_000), vec![contract_id]);
    set(
        state_with_pending(Some(5_000)),
        state_with_pending(Some(6_000)),
    );
    assert!(due_at(5_000).is_empty());
    set(
        state_with_pending(Some(6_000)),
        ContractExecutionState::default(),
    );
    assert!(due_at(u64::MAX).is_empty());
}

#[test]
fn should_count_the_credits_of_every_bucket() {
    let (drive, contract_id) = drive_with_smart_contract();
    let change = |bucket: &str, amount, add| {
        let bucket = bucket.to_string();
        if add {
            Operation::AddCredits {
                contract_id,
                bucket,
                amount,
            }
        } else {
            Operation::RemoveCredits {
                contract_id,
                bucket,
                amount,
            }
        }
    };
    assert_estimate_covers(
        &drive,
        vec![change("main", 700, true), change("fees", 300, true)],
    );
    assert_estimate_covers(
        &drive,
        vec![change("main", 200, false), change("fees", 200, true)],
    );

    assert_eq!(contract_credits(&drive), 1_000);
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::Credits {
                contract_id,
                buckets: vec!["main".into(), "fees".into(), "other".into()],
            }
        ),
        SmartContractQueryResult::Credits(
            [
                ("main".to_string(), 500),
                ("fees".to_string(), 500),
                ("other".to_string(), 0)
            ]
            .into()
        )
    );
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::Buckets {
                contract_id,
                start_after: None,
                limit: 10,
            }
        ),
        SmartContractQueryResult::Buckets(vec!["fees".to_string(), "main".to_string()])
    );
}

#[test]
fn should_refuse_to_take_more_credits_than_a_bucket_holds() {
    let (drive, contract_id) = drive_with_smart_contract();
    let result = drive.apply_drive_operations(
        vec![DriveOperation::SmartContractOperation(
            Operation::RemoveCredits {
                contract_id,
                bucket: "main".to_string(),
                amount: 1,
            },
        )],
        true,
        &BlockInfo::default(),
        None,
        PlatformVersion::latest(),
    );
    assert!(result.is_err());
}

#[test]
fn should_delete_a_receipt_when_its_time_has_come() {
    let (drive, contract_id) = drive_with_smart_contract();
    let platform_version = PlatformVersion::latest();
    let payer_id = Identifier::new([5; 32]);
    let (kept, expiring) = (Identifier::new([1; 32]), Identifier::new([2; 32]));
    let add = |receipt_id, receipt| Operation::AddReceipt {
        contract_id,
        receipt_id,
        receipt: Box::new(receipt),
        payer_id,
    };
    assert_estimate_covers(
        &drive,
        vec![
            add(kept, receipt(None)),
            add(expiring, receipt(Some(5_000))),
        ],
    );

    let expired_at = |time_ms| {
        drive
            .fetch_expired_contract_receipts(time_ms, 10, None, platform_version)
            .expect("should read what expired")
    };
    assert!(expired_at(4_999).is_empty());
    assert_eq!(expired_at(5_000), vec![(contract_id, expiring)]);

    write(
        &drive,
        vec![Operation::RemoveReceipt {
            contract_id,
            receipt_id: expiring,
            receipt: Box::new(receipt(Some(5_000))),
        }],
    );
    assert!(expired_at(5_000).is_empty());
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::Receipts {
                contract_id,
                receipt_ids: vec![kept, expiring],
            }
        ),
        SmartContractQueryResult::Receipts([(kept, Some(receipt(None))), (expiring, None)].into())
    );
}

#[test]
fn should_charge_for_the_time_a_receipt_is_kept_or_refund_one_kept_for_good() {
    let (drive, contract_id) = drive_with_smart_contract();
    let payer_id = Identifier::new([5; 32]);
    let store = |receipt_id: u8, receipt: ContractReceipt| {
        let receipt_id = Identifier::new([receipt_id; 32]);
        let stored = write(
            &drive,
            vec![Operation::AddReceipt {
                contract_id,
                receipt_id,
                receipt: Box::new(receipt.clone()),
                payer_id,
            }],
        );
        let removed = write(
            &drive,
            vec![Operation::RemoveReceipt {
                contract_id,
                receipt_id,
                receipt: Box::new(receipt),
            }],
        );
        (stored, removed)
    };
    let (kept, removed) = store(1, receipt(None));
    assert!(kept.lifetime_storage_fees.is_empty());
    assert!(removed.fee_refunds.0.contains_key(&payer_id.to_buffer()));

    let prices = PlatformVersion::latest().fee_version.clone();
    let mut previous = 0;
    for hours in [1, 24, 30 * 24, 10 * 366 * 24] {
        let (expiring, removed) = store(2, receipt(Some(hours * HOUR_MS)));
        assert_eq!(
            expiring.lifetime_storage_fees.values().sum::<u64>(),
            expiring.storage_fee
        );
        assert!(expiring.storage_fee > previous);
        previous = expiring.storage_fee;
        assert_eq!(removed.fee_refunds, FeeRefunds::default());
        assert!(removed.processing_fee <= prices.smart_contract.receipt_removal_fee);
    }
    // Ten years cost less than for good, though the queue takes up space too.
    assert!(previous < 2 * kept.storage_fee);
}

#[test]
fn should_charge_a_job_for_the_time_until_it_is_due() {
    let (drive, contract_id) = drive_with_smart_contract();
    let payer_id = Identifier::new([5; 32]);
    let job_id = Identifier::new([1; 32]);
    let set = |previous_due_at_ms, due_at_ms| {
        write(
            &drive,
            vec![Operation::SetJob {
                contract_id,
                job_id,
                previous_due_at_ms,
                job: Box::new(job(contract_id, due_at_ms)),
                payer_id,
            }],
        )
    };
    let queue_of = |fee: &FeeResult| fee.lifetime_storage_fees.values().sum::<u64>();
    let scheduled = set(None, HOUR_MS);
    assert!(queue_of(&scheduled) > 0);
    assert!(scheduled.storage_fee > queue_of(&scheduled));

    let soon = set(Some(HOUR_MS), HOUR_MS / 2);
    assert_eq!(soon.storage_fee, queue_of(&soon));
    let much_later = set(Some(HOUR_MS / 2), 300 * 24 * HOUR_MS);
    assert!(queue_of(&much_later) > 100 * queue_of(&soon));

    let removed = write(
        &drive,
        vec![Operation::RemoveJob {
            contract_id,
            job_id,
            job: Box::new(job(contract_id, 300 * 24 * HOUR_MS)),
        }],
    );
    assert!(removed.fee_refunds.0.contains_key(&payer_id.to_buffer()));
    let prices = PlatformVersion::latest().fee_version.clone();
    assert!(removed.processing_fee <= prices.smart_contract.job_removal_fee);
}

#[test]
fn should_give_the_due_jobs_in_the_order_they_run() {
    let (drive, contract_id) = drive_with_smart_contract();
    let platform_version = PlatformVersion::latest();
    let [first, second, third] = [3, 1, 2].map(|id| Identifier::new([id; 32]));
    let set = |job_id, previous_due_at_ms, due_at_ms| Operation::SetJob {
        contract_id,
        job_id,
        previous_due_at_ms,
        job: Box::new(job(contract_id, due_at_ms)),
        payer_id: contract_id,
    };
    assert_estimate_covers(
        &drive,
        vec![
            set(first, None, 1_000),
            set(second, None, 2_000),
            set(third, None, 2_000),
        ],
    );

    let due = |time_ms| {
        drive
            .fetch_due_contract_jobs(time_ms, 10, None, platform_version)
            .expect("should read what is due")
            .into_iter()
            .map(|due| due.job_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(due(1_999), vec![first]);
    assert_eq!(due(2_000), vec![first, second, third]);

    write(&drive, vec![set(first, Some(1_000), 3_000)]);
    assert_eq!(due(3_000), vec![second, third, first]);
    write(
        &drive,
        vec![Operation::RemoveJob {
            contract_id,
            job_id: second,
            job: Box::new(job(contract_id, 2_000)),
        }],
    );
    assert_eq!(due(3_000), vec![third, first]);
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::Jobs {
                contract_id,
                start_after: None,
                limit: 10,
            }
        ),
        SmartContractQueryResult::Jobs(
            [
                (third, job(contract_id, 2_000)),
                (first, job(contract_id, 3_000))
            ]
            .into()
        )
    );
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::Job {
                contract_id,
                job_id: second,
            }
        ),
        SmartContractQueryResult::Job(None)
    );
}

#[test]
fn should_order_open_polls_by_their_votes() {
    let (drive, contract_id) = drive_with_smart_contract();
    let platform_version = PlatformVersion::latest();
    let (first_id, first) = freeze_poll(contract_id, 1);
    let (second_id, second) = freeze_poll(contract_id, 2);
    let open = |poll_id, poll: &ContractPoll| Operation::OpenPoll {
        poll_id,
        poll: Box::new(poll.clone()),
    };
    assert_estimate_covers(&drive, vec![open(first_id, &first)]);
    assert_estimate_covers(&drive, vec![open(second_id, &second)]);

    vote(&drive, first_id, 1, true);
    vote(&drive, first_id, 2, true);
    vote(&drive, first_id, 3, true);
    vote(&drive, first_id, 3, false);
    vote(&drive, second_id, 1, true);
    vote(&drive, second_id, 1, true);

    let with_votes = |in_favour| {
        drive
            .fetch_contract_polls_with_votes(
                ContractPollKind::NetworkAction,
                in_favour,
                10,
                None,
                platform_version,
            )
            .expect("should read the polls")
    };
    assert_eq!(with_votes(1), vec![second_id, first_id]);
    assert_eq!(with_votes(2), vec![first_id]);
    assert!(with_votes(3).is_empty());
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::OpenPolls {
                kind: ContractPollKind::NetworkAction,
                start_after: Some(OpenContractPoll {
                    in_favour: 1,
                    poll_id: second_id,
                }),
                limit: 10,
            }
        ),
        SmartContractQueryResult::OpenPolls(vec![OpenContractPoll {
            in_favour: 2,
            poll_id: first_id,
        }])
    );
    assert_eq!(
        ask(
            &drive,
            SmartContractDriveQuery::PollVotes {
                poll_id: first_id,
                start_after: None,
                limit: 10,
            }
        ),
        SmartContractQueryResult::PollVotes(
            [
                (Identifier::new([1; 32]), StoredContractVote::new(true, 1)),
                (Identifier::new([2; 32]), StoredContractVote::new(true, 1)),
                (Identifier::new([3; 32]), StoredContractVote::new(false, 2)),
            ]
            .into()
        )
    );
}

#[test]
fn should_stop_counting_the_votes_of_evonodes_that_left() {
    let (drive, contract_id) = drive_with_smart_contract();
    let platform_version = PlatformVersion::latest();
    let (poll_id, poll) = freeze_poll(contract_id, 1);
    write(
        &drive,
        vec![Operation::OpenPoll {
            poll_id,
            poll: Box::new(poll),
        }],
    );
    vote(&drive, poll_id, 1, true);
    vote(&drive, poll_id, 2, true);

    let poll = stored_poll(&drive, poll_id).expect("should have the poll");
    let left = [(Identifier::new([2; 32]), StoredContractVote::new(true, 1))].into();
    let counted = drive
        .remove_contract_poll_votes(poll_id, &poll, &left, None, platform_version)
        .expect("should remove the vote");
    assert_eq!(counted.v0().in_favour, 1);
    assert_eq!(stored_poll(&drive, poll_id), Some(counted));
    assert_eq!(
        drive
            .fetch_contract_poll_votes(poll_id, None, platform_version)
            .expect("should read the votes")
            .len(),
        1
    );
}

#[test]
fn should_keep_the_outcome_of_a_closed_poll_and_none_of_its_votes() {
    let (drive, contract_id) = drive_with_smart_contract();
    let platform_version = PlatformVersion::latest();
    for closed_with in [Some(ContractPollOutcome::Expired), None] {
        let (poll_id, poll) = freeze_poll(contract_id, 1 + u64::from(closed_with.is_none()));
        write(
            &drive,
            vec![Operation::OpenPoll {
                poll_id,
                poll: Box::new(poll),
            }],
        );
        vote(&drive, poll_id, 1, true);
        let expired = drive
            .fetch_expired_contract_polls(1_000 + HOUR_MS, 10, None, platform_version)
            .expect("should read what expired");
        assert_eq!(expired, vec![poll_id]);

        let poll = stored_poll(&drive, poll_id).expect("should have the poll");
        let closed = closed_with.map(|outcome| {
            let mut closed = poll.clone();
            closed.v0_mut().outcome = outcome;
            closed
        });
        write(
            &drive,
            vec![Operation::ClosePoll {
                poll_id,
                poll: Box::new(poll),
                closed: closed.clone().map(Box::new),
            }],
        );
        assert_eq!(
            ask(
                &drive,
                SmartContractDriveQuery::Polls {
                    poll_ids: vec![poll_id],
                }
            ),
            SmartContractQueryResult::Polls([(poll_id, closed)].into())
        );
        assert_eq!(
            ask(
                &drive,
                SmartContractDriveQuery::PollVote {
                    poll_id,
                    pro_tx_hash: Identifier::new([1; 32]),
                }
            ),
            SmartContractQueryResult::PollVote(None)
        );
        assert!(drive
            .fetch_expired_contract_polls(u64::MAX, 10, None, platform_version)
            .expect("should read what expired")
            .is_empty());
    }
}
