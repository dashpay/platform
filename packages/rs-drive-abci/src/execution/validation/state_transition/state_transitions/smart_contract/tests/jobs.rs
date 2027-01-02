//! Scheduled calls: when they run, who pays, and how they end.

use super::*;
use dpp::smart_contract::abi::context::Caller;
use dpp::smart_contract::abi::host::{AfterRetries, JobRequest, OnFailure};
use dpp::smart_contract::abi::value::Value;
use dpp::smart_contract::job::ContractJob;

pub(super) const JOB_FEE: Credits = 200_000_000;
const MINUTE_MS: u64 = 60 * SECOND_MS;
const CONTRACT_JOB_NOT_FOUND: u32 = 41610;
const CONTRACT_JOB_CANCEL_NOT_ALLOWED: u32 = 41611;

impl World {
    /// A script that runs as a job an hour from the last block.
    pub(super) fn job(&self, steps: &[Step]) -> JobRequest {
        JobRequest {
            contract_id: None,
            method: RUN.to_string(),
            arguments: script(steps).to_vec(),
            first_run_ms: self.now_ms.get() + HOUR_MS,
            period_ms: None,
            payer_bucket: MAIN.to_string(),
            max_fee: JOB_FEE,
            on_failure: OnFailure::Drop,
            cancel_authority: None,
        }
    }

    pub(super) async fn schedule(&self, job: JobRequest) -> Identifier {
        match self.ask(HostRequest::ScheduleJob(job)).await {
            HostResponse::Id(id) => Identifier::new(id),
            other => panic!("expected the id of a job, got {other:?}"),
        }
    }

    pub(super) fn stored_job(&self, job_id: Identifier) -> Option<ContractJob> {
        self.platform
            .drive
            .fetch_contract_job(
                self.id(),
                job_id,
                None,
                &mut vec![],
                PlatformVersion::latest(),
            )
            .expect("expected to fetch a job")
    }

    pub(super) fn job_receipt(
        &self,
        job_id: Identifier,
        run: u64,
        attempt: u8,
    ) -> Option<ContractReceipt> {
        self.receipt(
            ContractInvocation::Job {
                job_id,
                run,
                attempt,
            }
            .receipt_id(self.id()),
        )
    }

    /// Runs a block at a time.
    pub(super) fn block_at(&self, time_ms: u64) {
        self.now_ms.set(time_ms - SECOND_MS);
        self.block(vec![]);
    }

    pub(super) async fn fund(&self, amount: Credits) {
        let call = self
            .call(ContractMethodCall {
                deposits: vec![credits(amount)],
                ..run(&[])
            })
            .await;
        assert_success(&call.result);
    }
}

pub(super) fn note(text: &str) -> HostRequest {
    HostRequest::CreateDocument {
        document_type: NOTE.to_string(),
        properties: [("text".to_string(), Value::Text(text.to_string()))]
            .into_iter()
            .collect(),
        storage_payer: StoragePayer::Call,
    }
}

#[tokio::test]
async fn should_run_once_when_due_and_be_paid_by_its_bucket() {
    let world = World::new().await;
    world.fund(JOB_FEE).await;
    let job = world.job(&[Step::Ask(HostRequest::Context), Step::Return]);
    let due_at_ms = job.first_run_ms;
    let job_id = world.schedule(job).await;

    world.block_at(due_at_ms - 1);
    assert!(world.stored_job(job_id).is_some());
    assert_eq!(world.bucket(MAIN), JOB_FEE);
    world.block_at(due_at_ms);
    assert_eq!(world.stored_job(job_id), None);
    let left = world.bucket(MAIN);
    assert!(left > 0 && left < JOB_FEE, "{left}");

    let receipt = world.job_receipt(job_id, 0, 1).expect("expected a receipt");
    let ContractCallOutcome::Succeeded {
        returned: ReturnedValue::Bytes { bytes },
    } = &receipt.v0().outcome
    else {
        panic!("expected the job to succeed, got {receipt:?}");
    };
    let HostResponse::Context(context) = decode(bytes.as_slice()).expect("expected an answer")
    else {
        panic!("expected the context");
    };
    assert_eq!(context.signer, None);
    assert_eq!(
        context.caller,
        Caller::Job {
            contract_id: world.id().to_buffer(),
            job_id: job_id.to_buffer()
        }
    );
}

#[tokio::test]
async fn should_repeat_without_catching_up() {
    let world = World::new().await;
    world.fund(10 * JOB_FEE).await;
    let job = JobRequest {
        period_ms: Some(MINUTE_MS),
        ..world.job(&[Step::Ask(note("tick"))])
    };
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;

    world.block_at(first);
    let due_at_ms = |world: &World| world.stored_job(job_id).expect("stored").v0().due_at_ms;
    assert_eq!(due_at_ms(&world), first + MINUTE_MS);
    // Blocks that come late run it once, and the next run keeps the rhythm.
    world.block_at(first + 5 * MINUTE_MS + 1);
    assert!(world.job_receipt(job_id, 1, 1).is_some() || world.job_receipt(job_id, 5, 1).is_some());
    assert_eq!(due_at_ms(&world), first + 6 * MINUTE_MS);
    world.block(vec![]);
    assert_eq!(due_at_ms(&world), first + 6 * MINUTE_MS);
}

#[tokio::test]
async fn should_try_again_as_often_as_asked() {
    let world = World::new().await;
    world.fund(10 * JOB_FEE).await;
    let job = JobRequest {
        on_failure: OnFailure::Retry {
            attempts: 3,
            interval_ms: MINUTE_MS,
            then: AfterRetries::Drop,
        },
        ..world.job(&[Step::Ask(note("undone")), Step::Trap])
    };
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    for attempt in 0..3u8 {
        assert!(world.stored_job(job_id).is_some());
        world.block_at(first + u64::from(attempt) * MINUTE_MS);
        let receipt = world
            .job_receipt(job_id, 0, attempt + 1)
            .expect("expected a receipt");
        assert_eq!(
            receipt.v0().outcome,
            ContractCallOutcome::Failed {
                failure: ContractCallFailure::Trapped
            }
        );
    }
    assert_eq!(world.stored_job(job_id), None);
}

#[tokio::test]
async fn should_be_removed_the_first_time_it_can_not_be_paid() {
    let world = World::new().await;
    world.fund(JOB_FEE).await;
    let job = JobRequest {
        period_ms: Some(MINUTE_MS),
        on_failure: OnFailure::Skip,
        ..world.job(&[])
    };
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    world.block_at(first);
    let left = world.bucket(MAIN);
    assert!(left < JOB_FEE);
    assert!(world.stored_job(job_id).is_some());
    world.block_at(first + MINUTE_MS);
    assert_eq!(world.stored_job(job_id), None);
    let paid = left - world.bucket(MAIN);
    assert!(
        paid > 0 && paid < JOB_FEE / 10,
        "what was read is paid, and nothing ran: {paid}"
    );
}

/// The most a job may cost also bounds what its bucket pays for finding out that it cannot run.
#[tokio::test]
async fn should_not_pay_more_than_its_most_for_being_removed() {
    let world = World::new().await;
    world.fund(JOB_FEE).await;
    let job = JobRequest {
        max_fee: 1,
        ..world.job(&[])
    };
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    let held = world.bucket(MAIN);
    world.block_at(first);
    assert_eq!(world.stored_job(job_id), None);
    assert_eq!(held - world.bucket(MAIN), 1);
}

#[tokio::test]
async fn should_be_removed_with_an_empty_bucket_too() {
    let world = World::new().await;
    let job = world.job(&[]);
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    assert_eq!(world.bucket(MAIN), 0);
    let contracts = &world.platform.drive.cache.data_contracts;
    contracts.clear();
    world.block_at(first);
    assert_eq!(world.stored_job(job_id), None);
    assert_eq!(world.bucket(MAIN), 0);
    assert!(
        contracts.get(world.id().to_buffer(), false).is_none(),
        "nobody pays for reading the contract"
    );
}

#[tokio::test]
async fn should_be_removed_when_a_new_version_no_longer_lets_jobs_call_its_method() {
    let mut world = World::new().await;
    world.fund(JOB_FEE).await;
    let job = JobRequest {
        first_run_ms: world.now_ms.get() + 24 * HOUR_MS,
        period_ms: Some(MINUTE_MS),
        ..world.job(&[])
    };
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    world
        .deploy(1, |manifest| manifest.methods[0].callers.jobs = false)
        .await;
    world.get_ready(2).await;
    world.block(vec![]);
    world.pass(2 * HOUR_MS);
    world.block(vec![]);
    assert_eq!(world.state().active_version, Some(2));

    world.block_at(first);
    assert_eq!(world.stored_job(job_id), None);
    assert_eq!(world.job_receipt(job_id, 0, 1), None);
    let paid = JOB_FEE - world.bucket(MAIN);
    assert!(paid > 0 && paid < JOB_FEE / 10, "{paid}");
}

#[tokio::test]
async fn should_keep_its_place_when_the_jobs_before_it_did_enough_for_a_block() {
    let world = World::new().await;
    world.fund(10 * JOB_FEE).await;
    let mut due_at_ms = 0;
    for _ in 0..3 {
        let job = world.job(&[]);
        due_at_ms = job.first_run_ms;
        world.schedule(job).await;
    }
    let block_info = BlockInfo {
        time_ms: due_at_ms,
        height: world.platform.state.load().last_committed_block_height() + 1,
        core_height: 42,
        epoch: Default::default(),
    };
    let jobs_left = |max_processing_fee_per_block| {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .system_limits
            .smart_contracts
            .as_mut()
            .expect("expected limits")
            .jobs
            .max_processing_fee_per_block = max_processing_fee_per_block;
        let drive = &world.platform.drive;
        let transaction = drive.grove.start_transaction();
        world
            .platform
            .run_contract_jobs(
                &world.platform.state.load(),
                &block_info,
                &transaction,
                &platform_version,
            )
            .expect("expected to run the jobs");
        drive
            .fetch_due_contract_jobs(due_at_ms, 10, Some(&transaction), PlatformVersion::latest())
            .expect("expected to fetch jobs")
            .len()
    };
    assert_eq!(jobs_left(JOB_FEE * 10), 0);
    assert_eq!(jobs_left(1), 2);
}

#[tokio::test]
async fn should_be_cancelled_by_the_contract_or_whom_it_named() {
    let world = World::new().await;
    let mut job_ids = vec![];
    for _ in 0..2 {
        let job = JobRequest {
            cancel_authority: Some(world.owner.id().to_buffer()),
            ..world.job(&[])
        };
        job_ids.push(world.schedule(job).await);
    }
    let cancel = |job_id| SmartContractAction::CancelJob { job_id };
    let by_a_stranger = world.act(&world.user, cancel(job_ids[0])).await;
    assert_paid_with_code(
        &world.process(by_a_stranger),
        CONTRACT_JOB_CANCEL_NOT_ALLOWED,
    );
    let by_the_owner = world.act(&world.owner, cancel(job_ids[0])).await;
    world.succeed(vec![by_the_owner]);
    let again = world.act(&world.owner, cancel(job_ids[0])).await;
    assert_paid_with_code(&world.process(again), CONTRACT_JOB_NOT_FOUND);

    let cancel = || HostRequest::CancelJob {
        job_id: job_ids[1].to_buffer(),
    };
    assert_eq!(world.ask(cancel()).await, HostResponse::Flag(true));
    assert_eq!(world.ask(cancel()).await, HostResponse::Flag(false));
}

#[tokio::test]
async fn should_wait_while_the_contract_is_frozen() {
    let world = World::new().await;
    world.fund(10 * JOB_FEE).await;
    let job = world.job(&[Step::Ask(note("late"))]);
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    let freeze = |frozen| ContractMethodCall {
        method: RUN_FROZEN.to_string(),
        ..run(&[Step::Ask(HostRequest::SetFrozen { frozen })])
    };
    assert_success(&world.call(freeze(true)).await.result);
    world.block_at(first);
    assert!(world.job_receipt(job_id, 0, 1).is_none());
    let due_at_ms = world.stored_job(job_id).expect("stored").v0().due_at_ms;
    assert!(due_at_ms > first);
    assert_success(&world.call(freeze(false)).await.result);
    world.block_at(due_at_ms);
    assert_eq!(world.stored_job(job_id), None);
    assert!(world.job_receipt(job_id, 0, 1).is_some());
}

#[tokio::test]
async fn should_wait_while_the_contract_it_calls_is_frozen() {
    let mut world = World::new().await;
    let scheduler_id = world.id();
    let target_id = world.add_contract().await;
    world.fund(10 * JOB_FEE).await;
    let job = JobRequest {
        contract_id: Some(target_id.to_buffer()),
        ..world.job(&[])
    };
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    world.turn_to(target_id);
    let freeze = ContractMethodCall {
        method: RUN_FROZEN.to_string(),
        ..run(&[Step::Ask(HostRequest::SetFrozen { frozen: true })])
    };
    assert_success(&world.call(freeze).await.result);
    world.turn_to(scheduler_id);
    world.block_at(first);
    assert!(world.job_receipt(job_id, 0, 1).is_none());
    assert!(world.stored_job(job_id).expect("stored").v0().due_at_ms > first);
}

/// A method that is open to jobs alone runs for those of its own contract. Another contract is a
/// caller of the kind its manifest names separately.
#[tokio::test]
async fn should_only_run_a_method_for_jobs_when_its_own_contract_scheduled_it() {
    let mut world = World::with_manifest(|manifest| {
        manifest.methods[0].callers = Callers {
            identities: false,
            contracts: false,
            jobs: true,
        };
    })
    .await;
    let target_id = world.id();
    let stranger_id = world.add_contract().await;
    let job = world.job(&[Step::Ask(note("forged"))]);
    world.turn_to(stranger_id);
    world.fund(JOB_FEE).await;
    assert_eq!(
        world
            .refused(HostRequest::ScheduleJob(JobRequest {
                contract_id: Some(target_id.to_buffer()),
                ..job.clone()
            }))
            .await,
        ContractRequestRefusal::MethodNotCallable
    );

    world.turn_to(target_id);
    let scheduled = world
        .call(ContractMethodCall {
            method: RUN_FROZEN.to_string(),
            ..run(&[Step::Ask(HostRequest::ScheduleJob(job)), Step::Return])
        })
        .await;
    assert!(matches!(scheduled.returned(), HostResponse::Id(_)));
}

/// Every node would refuse to go on at the same block, again and again, if this were an error of
/// the block.
#[tokio::test]
async fn should_fail_when_the_state_does_not_take_what_it_writes() {
    let world = World::new().await;
    world.fund(10 * JOB_FEE).await;
    let job = JobRequest {
        period_ms: Some(MINUTE_MS),
        ..world.job(&[Step::Ask(note("lost"))])
    };
    let first = job.first_run_ms;
    let job_id = world.schedule(job).await;
    world.lose_the_notes();

    world.block_at(first);
    let receipt = world.job_receipt(job_id, 0, 1).expect("expected a receipt");
    assert_eq!(
        receipt.v0().outcome,
        ContractCallOutcome::Failed {
            failure: ContractCallFailure::Internal
        }
    );
    assert!(world.stored_job(job_id).is_none(), "it asked to be dropped");
}

#[tokio::test]
async fn should_run_on_time_whatever_another_contract_scheduled_and_cannot_pay() {
    let mut world = World::new().await;
    let first_id = world.id();
    let other_id = world.add_contract().await;
    world.fund(JOB_FEE).await;
    let job = world.job(&[]);
    let due_at_ms = job.first_run_ms;
    let job_id = world.schedule(job).await;

    // As many as a block runs, all due before it, of a contract with nothing in its bucket.
    let per_block = PlatformVersion::latest()
        .system_limits
        .smart_contracts
        .as_ref()
        .expect("expected limits")
        .jobs
        .max_per_block;
    world.turn_to(other_id);
    for _ in 0..per_block / 16 {
        let steps: Vec<_> = (0..16)
            .map(|_| {
                Step::Ask(HostRequest::ScheduleJob(JobRequest {
                    first_run_ms: due_at_ms - 1,
                    ..world.job(&[])
                }))
            })
            .collect();
        assert_success(&world.call(run(&steps)).await.result);
    }
    world.turn_to(first_id);
    world.block_at(due_at_ms);
    assert!(world.job_receipt(job_id, 0, 1).is_some());
}

#[tokio::test]
async fn should_refuse_longer_arguments_than_a_job_keeps() {
    let world = World::new().await;
    let limits = PlatformVersion::latest()
        .system_limits
        .smart_contracts
        .as_ref()
        .expect("expected limits");
    let job = JobRequest {
        arguments: vec![1; limits.jobs.max_argument_bytes as usize + 1],
        ..world.job(&[])
    };
    assert_eq!(
        world.refused(HostRequest::ScheduleJob(job)).await,
        ContractRequestRefusal::TooLong
    );
}

#[tokio::test]
async fn should_refuse_schedules_no_job_may_have() {
    let world = World::new().await;
    let job = || world.job(&[]);
    let now_ms = world.now_ms.get();
    for bad in [
        JobRequest {
            first_run_ms: now_ms,
            ..job()
        },
        JobRequest {
            period_ms: Some(MINUTE_MS - 1),
            ..job()
        },
        JobRequest {
            on_failure: OnFailure::Retry {
                attempts: 11,
                interval_ms: MINUTE_MS,
                then: AfterRetries::Drop,
            },
            ..job()
        },
    ] {
        assert_eq!(
            world.refused(HostRequest::ScheduleJob(bad)).await,
            ContractRequestRefusal::InvalidSchedule
        );
    }
}
