use super::{RefusalStage::*, *};
use crate::{
    case,
    context::offline,
    runner::{run, ExpectedFailure, Fingerprint, Outcome, Planned, RunOptions},
};
use dash_sdk::{
    error::StateTransitionBroadcastError,
    platform::transition::broadcast::StateBeforeBlockVerification, ProofVerifierError,
};
use dpp::{
    consensus::basic::state_transition::StateTransitionMaxSizeExceededError,
    consensus::state::document::duplicate_unique_index_error::DuplicateUniqueIndexError,
    prelude::Identifier,
    state_transition::{
        identity_credit_transfer_transition::{
            v0::IdentityCreditTransferTransitionV0, IdentityCreditTransferTransition,
        },
        proof_result::{
            StateTransitionProofGuarantee::*, StateTransitionProofOutcome,
            StateTransitionProofResult,
        },
    },
};
use rs_dapi_client::DapiClientError;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::time::{sleep, Instant};

fn duplicate() -> ConsensusError {
    DuplicateUniqueIndexError::new(Identifier::from([0; 32]), vec!["firstName".into()]).into()
}

fn refused(code: u32, cause: Option<ConsensusError>) -> Error {
    Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code,
        message: "refused".into(),
        cause,
        receipt: None,
        state_around_block: None,
    })
}

fn transfer() -> StateTransition {
    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::from([1; 32]),
            recipient_id: Identifier::from([2; 32]),
            amount: 1,
            nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        },
    ))
}

#[derive(Default)]
struct Fake {
    sends: AtomicUsize,
    admission: Mutex<Option<Error>>,
    wait_error: Mutex<Option<Error>>,
    requested: Mutex<Option<StateTransitionProofGuarantee>>,
}

impl Fake {
    fn waiting(error: Error) -> Self {
        Self {
            wait_error: Mutex::new(Some(error)),
            ..Default::default()
        }
    }
}

#[async_trait]
impl Submitter for Fake {
    async fn broadcast(&self, _: &StateTransition) -> Result<(), Error> {
        self.sends.fetch_add(1, SeqCst);
        self.admission.lock().unwrap().take().map_or(Ok(()), Err)
    }

    async fn wait(
        &self,
        _: &StateTransition,
        require: StateTransitionProofGuarantee,
    ) -> Result<StateTransitionWaitResult, Error> {
        *self.requested.lock().unwrap() = Some(require);
        if let Some(error) = self.wait_error.lock().unwrap().take() {
            return Err(error);
        }
        Ok(StateTransitionWaitResult {
            outcome: StateTransitionProofOutcome::execution_proved(
                StateTransitionProofResult::VerifiedDocuments(Default::default()),
            ),
            metadata: Default::default(),
            receipt: None,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        })
    }
}

fn context(pv: u32, opts: &RunOptions) -> CaseContext {
    CaseContext::new(
        offline(pv),
        case!("core::should_submit", Full, |_| async { Ok(()) }),
        opts,
    )
}

#[tokio::test]
async fn should_reject_client_and_transport_errors_during_broadcast() {
    let ctx = context(16, &RunOptions::default());
    for error in [
        Error::DapiClientError(DapiClientError::NoAvailableAddresses),
        StateTransitionMaxSizeExceededError::new(1025, 1024).into(),
    ] {
        let fake = Fake::default();
        *fake.admission.lock().unwrap() = Some(error);
        let err = submit(&ctx, &fake, &transfer(), Admission)
            .await
            .unwrap_err();
        assert!(err.is::<Error>());
        assert!(fake.requested.lock().unwrap().is_none());
    }
}

#[tokio::test]
async fn should_pin_admission_and_distinguish_message() {
    let ctx = context(16, &RunOptions::default());
    let fake = Fake::default();
    *fake.admission.lock().unwrap() = Some(duplicate().into());
    let r = submit(&ctx, &fake, &transfer(), Admission).await.unwrap();
    r.expect_code(40105)
        .unwrap()
        .expect_message_containing("firstName")
        .unwrap();
    assert!(r.expect_message_containing("not the same").is_err());
    let text = r.expect_code(40500).unwrap_err().to_string();
    assert!(text.contains("40105") && text.contains("40500"));
    *fake.admission.lock().unwrap() = Some(duplicate().into());
    assert!(submit(&ctx, &fake, &transfer(), PaidExecution)
        .await
        .unwrap_err()
        .to_string()
        .contains("refused at admission"));
    assert!(fake.requested.lock().unwrap().is_none());
}

#[tokio::test]
async fn should_check_receipt_and_count_weak_refusals() {
    for (pv, stage, guarantee, proved) in [
        (16, PaidExecution, ExecutionProved, true),
        (15, PaidExecution, AffectedState, false),
        (16, UnpaidExecution, AffectedState, false),
    ] {
        let ctx = context(pv, &RunOptions::default());
        let fake = Fake::waiting(refused(40105, Some(duplicate())));
        let result = submit(&ctx, &fake, &transfer(), stage).await.unwrap();
        assert_eq!(result.expect_code(40105).unwrap().proved, proved);
        assert_eq!(ctx.weak_refusals(), usize::from(!proved));
        assert_eq!(*fake.requested.lock().unwrap(), Some(guarantee));
    }
}

#[tokio::test]
async fn should_require_matching_outer_and_inner_codes_on_strict_wait() {
    let ctx = context(16, &RunOptions::default());
    for error in [
        refused(40500, Some(duplicate())),
        refused(40105, None),
        duplicate().into(),
        Error::ExecutionNotProved("snapshot".into()),
    ] {
        assert!(
            submit(&ctx, &Fake::waiting(error), &transfer(), PaidExecution)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn should_never_accept_success_transport_or_bad_proof_as_refusal() {
    let ctx = context(16, &RunOptions::default());
    for stage in [Admission, PaidExecution, UnpaidExecution] {
        for fake in [
            Fake::default(),
            Fake::waiting(Error::Proof(ProofVerifierError::NoProofInResult)),
            Fake::waiting(Error::DapiClientError(
                DapiClientError::NoAvailableAddresses,
            )),
        ] {
            assert!(submit(&ctx, &fake, &transfer(), stage).await.is_err());
            assert_eq!(fake.sends.load(SeqCst), 1);
            assert!(fake.requested.lock().unwrap().is_some());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn should_close_the_broadcast_gate_during_preparation() {
    for cancel in [false, true] {
        let opts = RunOptions {
            deadline: Some(Instant::now() + Duration::from_secs(2)),
            ..Default::default()
        };
        let ctx = context(16, &opts);
        let fake = Fake::default();
        ctx.permit_broadcast().unwrap();
        if cancel {
            opts.cancel.cancel()
        } else {
            sleep(Duration::from_secs(2)).await;
        }
        assert!(submit(&ctx, &fake, &transfer(), Admission).await.is_err());
        assert_eq!(fake.sends.load(SeqCst), 0);
    }
}

#[tokio::test]
async fn should_match_typed_code_only_and_count_weak_refusals_in_report() {
    let mut case = case!(
        "documents::should_refuse",
        Full,
        |ctx: Arc<CaseContext>| async move {
            ctx.step("attempt")?;
            let fake = Fake::waiting(refused(40105, Some(duplicate())));
            submit(&ctx, &fake, &transfer(), PaidExecution)
                .await?
                .expect_code(40500)?;
            Ok(())
        }
    );
    case.steps = &["attempt"];
    case.expected_failure = Some(ExpectedFailure {
        step: "attempt",
        fingerprint: Fingerprint::ConsensusCode(40105),
        issue: "example",
    });
    let r = run(
        vec![Planned::Run(case)],
        offline(15),
        &RunOptions::default(),
    )
    .await;
    assert_eq!(r.results[0].outcome, Outcome::Xfail("example"));
    assert!(r.summary().contains("weak refusals=1"));
}
