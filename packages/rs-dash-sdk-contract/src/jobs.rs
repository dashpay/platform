//! Calls that run later, on their own.

use crate::calls::argument;
use crate::error::{Error, Result};
use crate::identifier::{ContractId, IdentityId};
use crate::value::ContractType;
use alloc::string::String;
use alloc::vec::Vec;
use dashvm_abi::codec::encode;
use dashvm_abi::host::JobRequest;
pub use dashvm_abi::host::{AfterRetries, OnFailure};
use dashvm_abi::value::Value;
use dashvm_abi::MAIN_BUCKET;

/// An empty list of values, encoded.
const NO_ARGUMENTS: &[u8] = &[0];

/// A call to schedule with [`Context::schedule`](crate::context::Context::schedule).
///
/// Each run is paid from a bucket of this contract when it is due. A job whose run cannot be
/// paid is removed for good, so the bucket has to be filled in time.
#[derive(Clone, Debug, PartialEq)]
pub struct Job(pub(crate) JobRequest);

impl Job {
    /// Calls a method of this contract at a block time, in milliseconds. A run may cost up to
    /// `max_fee` credits.
    pub fn new(method: &str, first_run_ms: u64, max_fee: u64) -> Self {
        Self(JobRequest {
            contract_id: None,
            method: method.into(),
            arguments: NO_ARGUMENTS.into(),
            first_run_ms,
            period_ms: None,
            payer_bucket: MAIN_BUCKET.into(),
            max_fee,
            on_failure: OnFailure::Drop,
            cancel_authority: None,
        })
    }

    /// Calls a method of another contract instead.
    pub fn of_contract(mut self, contract: ContractId) -> Self {
        self.0.contract_id = Some(contract.0);
        self
    }

    /// The arguments of the call, as a list of values.
    pub fn arguments(mut self, arguments: Vec<Value>) -> Result<Self> {
        self.0.arguments = encode(&arguments).map_err(|_| Error::UNEXPECTED_VALUE)?;
        Ok(self)
    }

    /// The only argument of the call.
    pub fn argument(self, value: impl ContractType) -> Result<Self> {
        self.arguments([argument(value)].into())
    }

    /// Runs it again this long after each due time.
    pub fn every(mut self, period_ms: u64) -> Self {
        self.0.period_ms = Some(period_ms);
        self
    }

    /// Pays for the runs from another bucket than the main one.
    pub fn paid_from(mut self, bucket: impl Into<String>) -> Self {
        self.0.payer_bucket = bucket.into();
        self
    }

    /// What happens when a run fails. Without this, the job is removed.
    pub fn on_failure(mut self, on_failure: OnFailure) -> Self {
        self.0.on_failure = on_failure;
        self
    }

    /// Lets an identity cancel the job too.
    pub fn cancellable_by(mut self, identity: IdentityId) -> Self {
        self.0.cancel_authority = Some(identity.0);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashvm_abi::codec::decode;

    /// The entry of a method decodes its arguments as a list, also when it takes none.
    #[test]
    fn should_schedule_a_method_without_arguments_with_an_empty_list() {
        let job = Job::new("tick", 1, 1);
        let arguments: Vec<Value> =
            decode(&job.0.arguments).expect("expected the arguments to decode as a list");
        assert!(arguments.is_empty());
        let explicit = job.clone().arguments(vec![]).expect("expected a job");
        assert_eq!(explicit, job);
    }
}
