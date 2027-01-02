use super::derived_id;
use crate::fee::Credits;
use crate::prelude::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use dashvm_abi::host::{AfterRetries, OnFailure};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::{BinaryData, Identifier};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

const JOB_DOMAIN: &[u8] = b"dash platform contract job";

/// A call a contract scheduled.
#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    From,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(unversioned)]
pub enum ContractJob {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ContractJobV0),
}

#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractJobV0 {
    /// The contract it calls. The latest version is called when it runs.
    pub target_contract_id: Identifier,
    pub method: String,
    pub arguments: BinaryData,
    /// The block time the current run is planned for, in milliseconds. Runs are planned at the
    /// first one's time plus a multiple of the period.
    pub planned_for_ms: TimestampMillis,
    /// The block time it is next looked at: that of the current run, or of its next attempt.
    pub due_at_ms: TimestampMillis,
    /// None runs it once.
    pub period_ms: Option<u64>,
    /// The bucket of the scheduling contract that pays for each run.
    pub payer_bucket: String,
    /// The most one run may cost.
    pub max_fee: Credits,
    pub on_failure: OnFailure,
    /// The identity that may cancel it, beside the contract that scheduled it.
    pub cancel_authority: Option<Identifier>,
    /// How many runs came before the current one.
    pub run: u64,
    /// How many attempts the current run has had.
    pub attempts: u8,
}

/// What becomes of a job after an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobOutcome {
    /// It is due again at this time.
    DueAt(TimestampMillis),
    /// It is removed.
    Done,
}

impl ContractJob {
    pub fn v0(&self) -> &ContractJobV0 {
        match self {
            ContractJob::V0(v0) => v0,
        }
    }

    pub fn v0_mut(&mut self) -> &mut ContractJobV0 {
        match self {
            ContractJob::V0(v0) => v0,
        }
    }

    /// Moves the job past an attempt that ran at `now_ms`.
    pub fn after_attempt(&mut self, succeeded: bool, now_ms: TimestampMillis) -> JobOutcome {
        let job = self.v0_mut();
        if succeeded {
            return job.next_run(now_ms);
        }
        job.attempts = job.attempts.saturating_add(1);
        match job.on_failure {
            OnFailure::Drop => JobOutcome::Done,
            OnFailure::Skip => job.next_run(now_ms),
            OnFailure::Retry {
                attempts,
                interval_ms,
                then,
            } => match now_ms.checked_add(interval_ms.max(1)) {
                Some(due_at_ms) if job.attempts < attempts => {
                    job.due_at_ms = due_at_ms;
                    JobOutcome::DueAt(due_at_ms)
                }
                _ => match then {
                    AfterRetries::Drop => JobOutcome::Done,
                    AfterRetries::Skip => job.next_run(now_ms),
                },
            },
        }
    }

    /// Moves the job on without an attempt, while the contract that scheduled it or the one it calls
    /// may not run. The runs of a periodic job that were missed are not caught up on. A job that
    /// runs once is due again `pause_ms` later.
    pub fn pause(&mut self, now_ms: TimestampMillis, pause_ms: u64) -> JobOutcome {
        let job = self.v0_mut();
        if job.period_ms.is_some() {
            return job.next_run(now_ms);
        }
        match now_ms.checked_add(pause_ms.max(1)) {
            Some(due_at_ms) => {
                job.due_at_ms = due_at_ms;
                JobOutcome::DueAt(due_at_ms)
            }
            None => JobOutcome::Done,
        }
    }
}

impl ContractJobV0 {
    /// The first run planned after `now_ms`.
    fn next_run(&mut self, now_ms: TimestampMillis) -> JobOutcome {
        let Some(period_ms) = self.period_ms.filter(|period_ms| *period_ms > 0) else {
            return JobOutcome::Done;
        };
        let periods = now_ms.saturating_sub(self.planned_for_ms) / period_ms + 1;
        let next = periods
            .checked_mul(period_ms)
            .and_then(|later_ms| self.planned_for_ms.checked_add(later_ms));
        match next {
            Some(planned_for_ms) => {
                self.run = self.run.saturating_add(1);
                self.attempts = 0;
                self.planned_for_ms = planned_for_ms;
                self.due_at_ms = planned_for_ms;
                JobOutcome::DueAt(planned_for_ms)
            }
            None => JobOutcome::Done,
        }
    }
}

/// The id of a job: the `index`th a contract scheduled within one invocation.
pub fn job_id(contract_id: Identifier, receipt_id: Identifier, index: u32) -> Identifier {
    derived_id(
        JOB_DOMAIN,
        &[
            contract_id.as_slice(),
            receipt_id.as_slice(),
            &index.to_be_bytes(),
        ],
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(period_ms: Option<u64>, on_failure: OnFailure) -> ContractJob {
        ContractJob::V0(ContractJobV0 {
            target_contract_id: Identifier::default(),
            method: "tick".to_string(),
            arguments: BinaryData::default(),
            planned_for_ms: 1_000,
            due_at_ms: 1_000,
            period_ms,
            payer_bucket: "main".to_string(),
            max_fee: 1,
            on_failure,
            cancel_authority: None,
            run: 0,
            attempts: 0,
        })
    }

    #[test]
    fn should_remove_a_job_that_runs_once() {
        assert_eq!(
            job(None, OnFailure::Drop).after_attempt(true, 1_500),
            JobOutcome::Done
        );
    }

    #[test]
    fn should_keep_the_rhythm_of_the_first_run_and_skip_missed_ones() {
        let mut job = job(Some(100), OnFailure::Skip);
        assert_eq!(job.after_attempt(true, 1_000), JobOutcome::DueAt(1_100));
        assert_eq!(job.after_attempt(false, 1_350), JobOutcome::DueAt(1_400));
        assert_eq!(job.pause(9_999, 1), JobOutcome::DueAt(10_000));
        assert_eq!(job.v0().run, 3);
    }

    #[test]
    fn should_look_again_later_at_a_paused_job_that_runs_once() {
        let mut job = job(None, OnFailure::Drop);
        let planned_for_ms = job.v0().planned_for_ms;
        assert_eq!(job.pause(2_000, 60), JobOutcome::DueAt(2_060));
        assert_eq!(job.v0().due_at_ms, 2_060);
        assert_eq!(job.v0().planned_for_ms, planned_for_ms);
        assert_eq!((job.v0().run, job.v0().attempts), (0, 0));
    }

    #[test]
    fn should_retry_a_failed_run_as_often_as_it_was_told_to() {
        let retry = |then| OnFailure::Retry {
            attempts: 3,
            interval_ms: 10,
            then,
        };
        let mut skipping = job(Some(100), retry(AfterRetries::Skip));
        assert_eq!(
            skipping.after_attempt(false, 1_000),
            JobOutcome::DueAt(1_010)
        );
        assert_eq!(
            skipping.after_attempt(false, 1_010),
            JobOutcome::DueAt(1_020)
        );
        assert_eq!(skipping.v0().run, 0);
        assert_eq!(
            skipping.after_attempt(false, 1_020),
            JobOutcome::DueAt(1_100)
        );
        assert_eq!((skipping.v0().run, skipping.v0().attempts), (1, 0));

        let mut dropping = job(Some(100), retry(AfterRetries::Drop));
        dropping.after_attempt(false, 1_000);
        dropping.after_attempt(false, 1_010);
        assert_eq!(dropping.after_attempt(false, 1_020), JobOutcome::Done);
    }

    #[test]
    fn should_remove_a_job_whose_next_run_overflows() {
        let mut job = job(Some(u64::MAX), OnFailure::Skip);
        assert_eq!(job.after_attempt(true, 1_000), JobOutcome::Done);
    }
}
