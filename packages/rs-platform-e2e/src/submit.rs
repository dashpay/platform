use crate::context::{CaseContext, HarnessError, RECEIPT_PROTOCOL_VERSION};
use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use dash_sdk::{
    platform::transition::broadcast::{BroadcastStateTransition, StateTransitionWaitResult},
    Error, Sdk,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::{
    consensus::{basic::BasicError, ConsensusError},
    state_transition::{proof_result::StateTransitionProofGuarantee, StateTransition},
};
use std::time::Duration;
use tokio::time::timeout;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum RefusalStage {
    Admission,
    PaidExecution,
    UnpaidExecution,
}

#[derive(Debug)]
pub struct Refusal {
    pub stage: RefusalStage,
    pub code: u32,
    pub cause: ConsensusError,
    pub proved: bool,
}

#[async_trait]
pub trait Submitter: Send + Sync {
    async fn broadcast(&self, transition: &StateTransition) -> Result<(), Error>;
    async fn wait(
        &self,
        transition: &StateTransition,
        require: StateTransitionProofGuarantee,
    ) -> Result<StateTransitionWaitResult, Error>;
}

#[async_trait]
impl Submitter for Sdk {
    async fn broadcast(&self, transition: &StateTransition) -> Result<(), Error> {
        transition.broadcast(self, None).await
    }

    async fn wait(
        &self,
        transition: &StateTransition,
        require: StateTransitionProofGuarantee,
    ) -> Result<StateTransitionWaitResult, Error> {
        transition.wait_for_outcome(self, require, None).await
    }
}

pub async fn submit_expecting_refusal(
    ctx: &CaseContext,
    transition: &StateTransition,
    stage: RefusalStage,
) -> Result<Refusal> {
    submit(ctx, &ctx.e2e().sdk, transition, stage).await
}

async fn submit(
    ctx: &CaseContext,
    client: &impl Submitter,
    transition: &StateTransition,
    stage: RefusalStage,
) -> Result<Refusal> {
    ctx.permit_broadcast()?;
    if let Err(error) = client.broadcast(transition).await {
        let Some(cause) = error.consensus_error() else {
            return Err(error.into());
        };
        // The SDK checks the serialized size before dispatching the transition.
        if matches!(
            cause,
            ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(_))
        ) {
            return Err(error.into());
        }
        let code = cause.code();
        ensure!(
            stage == RefusalStage::Admission,
            "refused at admission with code {code}, expected {stage:?}"
        );
        return Ok(Refusal {
            stage,
            code,
            cause: cause.clone(),
            proved: false,
        });
    }
    if stage == RefusalStage::Admission {
        let outcome = timeout(
            Duration::from_secs(30),
            client.wait(transition, StateTransitionProofGuarantee::AffectedState),
        )
        .await;
        bail!("admitted, expected a refusal at admission. Wait returned {outcome:?}")
    }
    let proved = stage == RefusalStage::PaidExecution
        && ctx.e2e().facts.protocol_version >= RECEIPT_PROTOCOL_VERSION;
    let require = if proved {
        StateTransitionProofGuarantee::ExecutionProved
    } else {
        StateTransitionProofGuarantee::AffectedState
    };
    let error = client
        .wait(transition, require)
        .await
        .err()
        .context("transition succeeded, expected a refusal")?;
    // Only the outer code is bound to the receipt. Node-reported fields are diagnostic.
    let (code, cause) = match error {
        Error::StateTransitionBroadcastError(e) => {
            let cause = e
                .cause
                .context(HarnessError("Refusal lacks node-reported detail".into()))?;
            if cause.code() != e.code {
                return Err(HarnessError(format!(
                    "Node-reported code {} disagrees with outer code {}",
                    cause.code(),
                    e.code
                ))
                .into());
            }
            (e.code, cause)
        }
        e if !proved && e.consensus_error().is_some() => {
            let cause = e.consensus_error().expect("checked above").clone();
            (cause.code(), cause)
        }
        e => return Err(e.into()),
    };
    if !proved {
        ctx.record_weak_refusal()
    }
    tracing::info!(code, proved, "Refusal details are node-reported");
    Ok(Refusal {
        stage,
        code,
        cause,
        proved,
    })
}

#[derive(Debug, thiserror::Error)]
#[error("Expected code {expected}, observed {actual}")]
pub(crate) struct ObservedCode {
    pub actual: u32,
    expected: u32,
}

impl Refusal {
    pub fn expect_code(&self, code: u32) -> Result<&Self> {
        if code != self.code {
            return Err(ObservedCode {
                actual: self.code,
                expected: code,
            }
            .into());
        }
        Ok(self)
    }

    pub fn expect_message_containing(&self, text: &str) -> Result<&Self> {
        ensure!(
            self.cause.to_string().contains(text),
            "Expected {text:?} in node-reported detail {}",
            self.cause
        );
        Ok(self)
    }
}

#[cfg(test)]
mod tests;
