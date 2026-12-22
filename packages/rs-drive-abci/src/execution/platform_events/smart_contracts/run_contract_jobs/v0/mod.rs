use crate::error::Error;
use crate::execution::platform_events::smart_contracts::native_transaction_rules::NativeTransactionRules;
use crate::execution::platform_events::smart_contracts::receipt::{ReceiptContent, ReceiptSubject};
use crate::execution::platform_events::smart_contracts::{
    apply_unpaid, missing, settle_refunds, undo_unless,
};
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::{Identifier, TimestampMillis};
use dpp::smart_contract::abi::context::Caller;
use dpp::smart_contract::abi::manifest::Method;
use dpp::smart_contract::job::{ContractJob, JobOutcome};
use dpp::smart_contract::receipt::ContractInvocation;
use dpp::smart_contract::state::{ContractExecutionState, ContractStop};
use dpp::smart_contract::version::ContractVersion;
use dpp::smart_contract::ComputationUnits;
use dpp::version::system_limits::smart_contracts::SmartContractLimits;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::drive::smart_contracts::DueContractJob;
use drive::drive::Drive;
use drive::fees::op::LowLevelDriveOperation;
use drive::grovedb::Transaction;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive::util::batch::DriveOperation;
use drive_contracts::code::ContractRuntime;
use drive_contracts::invocation::{
    call, takes_jobs_of, why_not_callable, Allowance, Call, Environment, Executable, Report,
};
use drive_contracts::profile::limits;
use std::sync::Arc;

/// The scheduled calls of one block.
struct JobRunner<'a, 'db: 'a, C> {
    platform: &'a PlatformRef<'a, C>,
    drive: &'a Drive,
    block_info: &'a BlockInfo,
    transaction: &'a Transaction<'db>,
    limits: &'a SmartContractLimits,
    platform_version: &'a PlatformVersion,
    /// The runs the block has left. A job that cannot run or cannot pay is not one.
    runs_left: u16,
    /// The computation units the block has left for scheduled calls.
    units_left: ComputationUnits,
    /// The price of the processing done so far, whether or not a bucket could pay for it.
    work: Credits,
    fees: FeeResult,
}

/// A scheduled call that can pay for a run.
struct DueRun {
    contract_id: Identifier,
    job_id: Identifier,
    job: ContractJob,
    target: Executable,
    method: Method,
    max_units: ComputationUnits,
}

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    pub(super) fn run_contract_jobs_v0(
        &self,
        block_platform_state: &PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        if block_platform_state
            .emergency_switch_blocks_at(EmergencySwitch::SmartContracts, block_info.time_ms)
        {
            return Ok(FeeResult::default());
        }
        let platform = PlatformRef {
            drive: &self.drive,
            state: block_platform_state,
            config: &self.config,
            core_rpc: &self.core_rpc,
        };
        let limits = limits(platform_version)?;
        // What a run schedules is not among them, however soon it is due.
        let due = self.drive.fetch_due_contract_jobs(
            block_info.time_ms,
            limits.jobs.max_examined_per_block,
            Some(transaction),
            platform_version,
        )?;
        let mut runner = JobRunner {
            platform: &platform,
            drive: &self.drive,
            block_info,
            transaction,
            limits,
            platform_version,
            runs_left: limits.jobs.max_per_block,
            units_left: limits.jobs.max_units_per_block,
            work: 0,
            fees: FeeResult::default(),
        };
        for job in due {
            // A run the rest of the block has no room for keeps its place at the head of the
            // queue.
            if !runner.look_at(job)? {
                break;
            }
        }
        Ok(runner.fees)
    }
}

impl<C: CoreRPCLike> JobRunner<'_, '_, C> {
    /// Runs a job, pauses it or removes it. Returns false when the block has no room for it.
    fn look_at(&mut self, due: DueContractJob) -> Result<bool, Error> {
        if self.runs_left == 0 || self.work >= self.limits.jobs.max_processing_fee_per_block {
            return Ok(false);
        }
        let DueContractJob {
            due_at_ms,
            contract_id,
            job_id,
        } = due;
        let mut reads = vec![];
        let stored = self
            .fetch_job(contract_id, job_id, &mut reads)?
            .filter(|job| job.v0().due_at_ms == due_at_ms);
        let Some(job) = stored else {
            // An earlier run of this block cancelled it.
            return Ok(true);
        };
        let scheduler = self
            .fetch_state(contract_id, &mut reads)?
            .ok_or_else(|| missing("the state of a contract that scheduled a call"))?;
        if scheduler.v0().wiped {
            self.remove(contract_id, job_id, job)?;
            return Ok(true);
        }
        let max_fee = job.v0().max_fee;
        let held = self.drive.fetch_contract_bucket_credits(
            contract_id,
            &job.v0().payer_bucket,
            Some(self.transaction),
            &mut reads,
            self.platform_version,
        )?;
        // Nothing more is read for a bucket that cannot pay.
        let target = if held < max_fee {
            None
        } else {
            self.target(contract_id, &scheduler, &job, &mut reads)?
        };
        let reads = self.drive.calculate_fee(
            None,
            Some(reads),
            &self.block_info.epoch,
            self.platform_version,
        )?;
        let Some((target, method)) = target else {
            self.give_up(contract_id, job_id, job, held, reads)?;
            return Ok(true);
        };

        let price = self.platform_version.fee_version.smart_contract.unit_price;
        let max_units = self
            .limits
            .jobs
            .max_units
            .min(max_fee.checked_div(price).unwrap_or(u64::MAX));
        let run = DueRun {
            contract_id,
            job_id,
            job,
            target,
            method,
            max_units,
        };
        let fixed = self.fixed_cost(&run, &reads)?;
        if fixed > max_fee {
            self.give_up(contract_id, job_id, run.job, held, reads)?;
            return Ok(true);
        }

        // Neither runs while it is frozen, the contract that scheduled the call or the one it
        // calls. A method that ends the freeze of its own contract can be called.
        let scheduler_stop = if run.target.contract.contract.id() == contract_id {
            None
        } else {
            scheduler.stop()
        };
        let stop = scheduler_stop.or_else(|| why_not_callable(&run.target.state, &run.method));
        if stop.is_none() && max_units > self.units_left {
            return Ok(false);
        }
        self.runs_left = self.runs_left.saturating_sub(1);
        self.pay_for(run, stop, reads, fixed)?;
        Ok(true)
    }

    /// The contract a job calls and the method it names, if the version that is active now lets
    /// jobs call it.
    fn target(
        &self,
        contract_id: Identifier,
        scheduler: &ContractExecutionState,
        job: &ContractJob,
        reads: &mut Vec<LowLevelDriveOperation>,
    ) -> Result<Option<(Executable, Method)>, Error> {
        let target_id = job.v0().target_contract_id;
        let state = if target_id == contract_id {
            Some(scheduler.clone())
        } else {
            self.fetch_state(target_id, reads)?
        };
        let Some(state) = state.filter(|state| !state.v0().wiped) else {
            return Ok(None);
        };
        let Some(number) = state.v0().active_version else {
            return Ok(None);
        };
        let version = self
            .drive
            .fetch_executable_version(
                target_id,
                number,
                Some(self.transaction),
                reads,
                self.platform_version,
            )?
            .ok_or_else(|| missing("the active version of a contract"))?;
        if !version.is_callable_at(self.block_info.time_ms) {
            return Ok(None);
        }
        let Some(method) = version
            .manifest()
            .method(&job.v0().method)
            .filter(|method| takes_jobs_of(method, contract_id, target_id))
            .cloned()
        else {
            return Ok(None);
        };
        let contract = self
            .drive
            .get_contract_with_fetch_info_and_add_to_operations(
                target_id.to_buffer(),
                Some(&self.block_info.epoch),
                true,
                Some(self.transaction),
                reads,
                self.platform_version,
            )?
            .ok_or_else(|| missing("a contract with code"))?;
        let ContractVersion::V0(version) = version;
        Ok(Some((
            Executable {
                contract,
                state,
                version: number,
                manifest: Arc::new(version.manifest),
            },
            method,
        )))
    }

    /// The most a run costs beside what the contract itself uses.
    fn fixed_cost(&self, run: &DueRun, reads: &FeeResult) -> Result<Credits, Error> {
        let DueRun {
            contract_id,
            job_id,
            job,
            ..
        } = run;
        let mut fixed = reads.clone();
        // Taking the credits, giving the rest back, and putting the job in its next place.
        for _ in 0..2 {
            fixed.checked_add_assign(self.write(vec![take(*contract_id, job)], false)?)?;
        }
        // The later the next place is, the more it costs.
        let now_ms = self.block_info.time_ms;
        let next_places: [fn(&mut ContractJob, TimestampMillis, u64) -> JobOutcome; 3] = [
            |job, now_ms, _| job.after_attempt(true, now_ms),
            |job, now_ms, _| job.after_attempt(false, now_ms),
            ContractJob::pause,
        ];
        let mut latest = job.clone();
        for next_place in next_places {
            let mut next = job.clone();
            next_place(&mut next, now_ms, self.limits.jobs.min_period_ms);
            if next.v0().due_at_ms > latest.v0().due_at_ms {
                latest = next;
            }
        }
        fixed.checked_add_assign(self.write(
            vec![SmartContractOperationType::SetJob {
                contract_id: *contract_id,
                job_id: *job_id,
                previous_due_at_ms: Some(0),
                job: Box::new(latest),
                payer_id: *contract_id,
            }],
            false,
        )?)?;
        // Finding out whether who paid for the job as it is stored can be refunded.
        fixed.checked_add_assign(FeeResult::new_from_processing_fee(
            self.platform_version
                .fee_version
                .processing
                .fetch_identity_balance_processing_cost,
        ))?;
        fixed.checked_add_assign(self.receipt_subject(run).reserve(
            self.drive,
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )?)?;
        Ok(fixed.checked_total_fee()?)
    }

    /// Takes the most the run may cost from its bucket, attempts it unless a contract is stopped,
    /// gives the job its next place, and returns what is left.
    fn pay_for(
        &mut self,
        run: DueRun,
        stop: Option<ContractStop>,
        reads: FeeResult,
        fixed: Credits,
    ) -> Result<(), Error> {
        let (contract_id, job_id) = (run.contract_id, run.job_id);
        let max_fee = run.job.v0().max_fee;
        let taking = self.write(vec![take(contract_id, &run.job)], true)?;
        let mut fee = reads;
        // Giving back what is left costs what taking it did.
        fee.checked_add_assign(taking.clone())?;
        fee.checked_add_assign(taking)?;

        let succeeded = match stop {
            Some(_) => None,
            None => Some(self.attempt(&run, max_fee.saturating_sub(fixed), &mut fee)?),
        };

        // The run may have cancelled the job.
        if let Some(mut job) = self.fetch_job(contract_id, job_id, &mut vec![])? {
            let now_ms = self.block_info.time_ms;
            let previous_due_at_ms = job.v0().due_at_ms;
            let next = match succeeded {
                Some(succeeded) => job.after_attempt(succeeded, now_ms),
                None => job.pause(now_ms, self.limits.jobs.min_period_ms),
            };
            match next {
                JobOutcome::DueAt(_) => fee.checked_add_assign(self.write(
                    vec![SmartContractOperationType::SetJob {
                        contract_id,
                        job_id,
                        previous_due_at_ms: Some(previous_due_at_ms),
                        job: Box::new(job),
                        payer_id: contract_id,
                    }],
                    true,
                )?)?,
                // Paid for when the job was scheduled.
                JobOutcome::Done => self.remove(contract_id, job_id, run.job.clone())?,
            }
        }

        self.count(fee.processing_fee);
        // The bucket never pays more than was taken from it. `fixed` left room for the storage.
        if fee.storage_fee > max_fee {
            fee.storage_fee = max_fee;
            fee.lifetime_storage_fees.clear();
        }
        let for_processing = max_fee.saturating_sub(fee.storage_fee);
        fee.processing_fee = fee.processing_fee.min(for_processing);
        let rest = for_processing.saturating_sub(fee.processing_fee);
        if rest > 0 {
            self.write(
                vec![SmartContractOperationType::AddCredits {
                    contract_id,
                    bucket: run.job.v0().payer_bucket.clone(),
                    amount: rest,
                }],
                true,
            )?;
        }
        self.drive.apply_fee_refunds(
            &fee.fee_refunds,
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )?;
        self.fees.checked_add_assign(fee)?;
        Ok(())
    }

    /// Runs the call once and stores its receipt. Returns whether it succeeded.
    fn attempt(
        &mut self,
        run: &DueRun,
        max_cost: Credits,
        fee: &mut FeeResult,
    ) -> Result<bool, Error> {
        let subject = self.receipt_subject(run);
        let mut report = self.call(run, subject.source, max_cost)?;
        // What it could not pay for kept the block busy all the same.
        self.count(report.work.saturating_sub(report.fee.processing_fee));
        settle_refunds(
            self.drive,
            &mut report.fee,
            self.transaction,
            self.platform_version,
        )?;
        self.units_left = self.units_left.saturating_sub(report.units);
        fee.checked_add_assign(report.fee)?;
        let succeeded = report.outcome.is_ok();
        let receipt_fee = subject.store(
            self.drive,
            ReceiptContent {
                outcome: report.outcome,
                units: report.units,
                fee: fee.checked_total_fee()?,
            },
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )?;
        fee.checked_add_assign(receipt_fee)?;
        Ok(succeeded)
    }

    fn call(
        &self,
        run: &DueRun,
        source: ContractInvocation,
        max_cost: Credits,
    ) -> Result<Report, Error> {
        let native = NativeTransactionRules {
            platform: self.platform,
            block_info: self.block_info,
            transaction: self.transaction,
            payer_id: run.contract_id,
            platform_version: self.platform_version,
        };
        let env = Environment {
            drive: self.drive,
            transaction: self.transaction,
            block_info: *self.block_info,
            runtime: ContractRuntime::shared()?,
            native: &native,
            platform_version: self.platform_version,
        };
        let target_id = run.target.contract.contract.id();
        undo_unless(
            self.drive,
            self.transaction,
            || {
                Ok(call(
                    &env,
                    Call {
                        executable: run.target.clone(),
                        method: &run.method,
                        caller: Caller::Job {
                            contract_id: run.contract_id.to_buffer(),
                            job_id: run.job_id.to_buffer(),
                        },
                        signer: None,
                        payer_id: run.contract_id,
                        invocation_id: source.receipt_id(target_id),
                        arguments: run.job.v0().arguments.to_vec(),
                        deposits: vec![],
                        rights: vec![],
                        allowance: Allowance {
                            max_units: run.max_units,
                            max_cost,
                            user_fee_increase: 0,
                        },
                    },
                )?)
            },
            |report| report.outcome.is_ok(),
        )
    }

    fn receipt_subject<'r>(&self, run: &'r DueRun) -> ReceiptSubject<'r> {
        let job = run.job.v0();
        ReceiptSubject {
            contract_id: run.target.contract.contract.id(),
            source: ContractInvocation::Job {
                job_id: run.job_id,
                run: job.run,
                attempt: job.attempts.saturating_add(1),
            },
            version: run.target.version,
            manifest: &run.target.manifest,
            method: &run.method.name,
            payer_id: run.contract_id,
        }
    }

    /// Removes a job that cannot run or cannot pay. Its bucket pays for what was read to find that
    /// out, as far as it can.
    fn give_up(
        &mut self,
        contract_id: Identifier,
        job_id: Identifier,
        job: ContractJob,
        held: Credits,
        reads: FeeResult,
    ) -> Result<(), Error> {
        self.count(reads.processing_fee);
        let paid = reads.processing_fee.min(held).min(job.v0().max_fee);
        if paid > 0 {
            self.write(
                vec![SmartContractOperationType::RemoveCredits {
                    contract_id,
                    bucket: job.v0().payer_bucket.clone(),
                    amount: paid,
                }],
                true,
            )?;
            self.fees
                .checked_add_assign(FeeResult::new_from_processing_fee(paid))?;
        }
        self.remove(contract_id, job_id, job)
    }

    fn count(&mut self, processing_fee: Credits) {
        self.work = self.work.saturating_add(processing_fee);
    }

    /// Removes a job for good, and refunds its storage. Whoever scheduled it paid for that.
    fn remove(
        &mut self,
        contract_id: Identifier,
        job_id: Identifier,
        job: ContractJob,
    ) -> Result<(), Error> {
        apply_unpaid(
            self.drive,
            vec![SmartContractOperationType::RemoveJob {
                contract_id,
                job_id,
                job: Box::new(job),
            }],
            &mut self.fees,
            self.block_info,
            self.transaction,
            self.platform_version,
        )
    }

    fn write(
        &self,
        operations: Vec<SmartContractOperationType>,
        apply: bool,
    ) -> Result<FeeResult, Error> {
        let mut fee = self.drive.apply_drive_operations(
            operations
                .into_iter()
                .map(DriveOperation::SmartContractOperation)
                .collect(),
            apply,
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )?;
        settle_refunds(
            self.drive,
            &mut fee,
            self.transaction,
            self.platform_version,
        )?;
        Ok(fee)
    }

    fn fetch_job(
        &self,
        contract_id: Identifier,
        job_id: Identifier,
        reads: &mut Vec<LowLevelDriveOperation>,
    ) -> Result<Option<ContractJob>, Error> {
        Ok(self.drive.fetch_contract_job(
            contract_id,
            job_id,
            Some(self.transaction),
            reads,
            self.platform_version,
        )?)
    }

    fn fetch_state(
        &self,
        contract_id: Identifier,
        reads: &mut Vec<LowLevelDriveOperation>,
    ) -> Result<Option<ContractExecutionState>, Error> {
        Ok(self.drive.fetch_contract_execution_state(
            contract_id,
            Some(self.transaction),
            reads,
            self.platform_version,
        )?)
    }
}

fn take(contract_id: Identifier, job: &ContractJob) -> SmartContractOperationType {
    SmartContractOperationType::RemoveCredits {
        contract_id,
        bucket: job.v0().payer_bucket.clone(),
        amount: job.v0().max_fee,
    }
}
