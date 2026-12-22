//! Calls a contract schedules.

use super::assets::check_amount;
use super::{Interrupt, Session};
use crate::invocation::takes_jobs_of;
use dashvm::abi::host::{HostResponse, JobRequest, OnFailure};
use dashvm::abi::Id;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::Identifier;
use dpp::smart_contract::job::{job_id, ContractJob, ContractJobV0};
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::version::system_limits::smart_contracts::SmartContractJobLimits;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive::util::batch::DriveOperation;

impl Session<'_, '_> {
    pub(super) fn schedule_job(&mut self, job: JobRequest) -> Result<HostResponse, Interrupt> {
        if job.arguments.len() > self.limits.jobs.max_argument_bytes as usize {
            return Err(Refusal::TooLong.into());
        }
        self.check_bucket(&job.payer_bucket)?;
        check_amount(job.max_fee)?;
        if !is_schedule(&job, self.env.block_info.time_ms, &self.limits.jobs) {
            return Err(Refusal::InvalidSchedule.into());
        }

        // The target may change until the job runs. This only keeps a job from being scheduled
        // that could not run today.
        let own_id = self.own_id()?;
        let target_id = job.contract_id.map_or(own_id, Identifier::new);
        let manifest = if target_id == own_id {
            self.frame()?.manifest.clone()
        } else {
            self.active_version(target_id)?.manifest
        };
        manifest
            .method(&job.method)
            .filter(|method| takes_jobs_of(method, own_id, target_id))
            .ok_or(Refusal::MethodNotCallable)?;

        let id = job_id(own_id, self.purpose.invocation_id, self.next_index());
        let record = ContractJob::V0(ContractJobV0 {
            target_contract_id: target_id,
            method: job.method,
            arguments: job.arguments.into(),
            planned_for_ms: job.first_run_ms,
            due_at_ms: job.first_run_ms,
            period_ms: job.period_ms,
            payer_bucket: job.payer_bucket,
            max_fee: job.max_fee,
            on_failure: job.on_failure,
            cancel_authority: job.cancel_authority.map(Identifier::new),
            run: 0,
            attempts: 0,
        });
        // Whoever ends the job, a block without a payer among them, finds its removal paid for.
        let removal_fee = self
            .env
            .platform_version
            .fee_version
            .smart_contract
            .job_removal_fee;
        self.meter
            .charge(FeeResult::default_with_fees(0, removal_fee))?;
        self.write(vec![DriveOperation::SmartContractOperation(
            SmartContractOperationType::SetJob {
                contract_id: own_id,
                job_id: id,
                previous_due_at_ms: None,
                job: Box::new(record),
                payer_id: self.purpose.payer_id,
            },
        )])?;
        Ok(HostResponse::Id(id.to_buffer()))
    }

    pub(super) fn cancel_job(&mut self, job_id: Id) -> Result<HostResponse, Interrupt> {
        let contract_id = self.own_id()?;
        let job_id = Identifier::new(job_id);
        let stored = self.read(|env, operations| {
            env.drive.fetch_contract_job(
                contract_id,
                job_id,
                Some(env.transaction),
                operations,
                env.platform_version,
            )
        })?;
        let Some(job) = stored else {
            return Ok(HostResponse::Flag(false));
        };
        self.write(vec![DriveOperation::SmartContractOperation(
            SmartContractOperationType::RemoveJob {
                contract_id,
                job_id,
                job: Box::new(job),
            },
        )])?;
        Ok(HostResponse::Flag(true))
    }
}

fn is_schedule(job: &JobRequest, now_ms: u64, limits: &SmartContractJobLimits) -> bool {
    let starts_in_time = job
        .first_run_ms
        .checked_sub(now_ms)
        .is_some_and(|delay_ms| delay_ms > 0 && delay_ms <= limits.max_delay_ms);
    let repeats_rarely_enough = job
        .period_ms
        .is_none_or(|period_ms| (limits.min_period_ms..=limits.max_delay_ms).contains(&period_ms));
    let retries_rarely_enough = match job.on_failure {
        OnFailure::Drop | OnFailure::Skip => true,
        OnFailure::Retry {
            attempts,
            interval_ms,
            ..
        } => {
            (1..=limits.max_attempts).contains(&attempts)
                && (limits.min_retry_interval_ms..=limits.max_delay_ms).contains(&interval_ms)
        }
    };
    starts_in_time && repeats_rarely_enough && retries_rarely_enough
}
