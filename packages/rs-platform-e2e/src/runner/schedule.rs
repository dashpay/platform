use super::{CaseResult, Fingerprint, Outcome, Planned, Report};
use crate::{
    context::{CaseContext, E2eContext, HarnessError},
    submit::ObservedCode,
};
use std::{collections::HashMap, future::pending, sync::Arc, time::Duration};
use tokio::{
    sync::Semaphore,
    task::JoinSet,
    time::{sleep_until, timeout, Instant},
};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

#[derive(Clone)]
pub struct RunOptions {
    pub jobs: usize,
    pub timeout_scale: f64,
    pub deadline: Option<Instant>,
    pub cancel: CancellationToken,
    pub strict: bool,
    pub require_all: bool,
    pub bail: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            jobs: 4,
            timeout_scale: 1.,
            deadline: None,
            cancel: CancellationToken::new(),
            strict: false,
            require_all: false,
            bail: false,
        }
    }
}

impl RunOptions {
    pub fn stopped(&self) -> bool {
        if self.deadline.is_some_and(|end| Instant::now() >= end) {
            self.cancel.cancel();
        }
        self.cancel.is_cancelled()
    }

    pub fn permit_broadcast(&self) -> anyhow::Result<()> {
        if self.stopped() {
            return Err(HarnessError("Run cancelled before broadcast".into()).into());
        }
        Ok(())
    }

    pub async fn cancelled(&self) {
        let deadline = async {
            match self.deadline {
                Some(end) => sleep_until(end).await,
                None => pending().await,
            }
        };
        tokio::select! {
            _ = self.cancel.cancelled() => {},
            _ = deadline => self.cancel.cancel(),
        }
    }
}

fn classify(ctx: &CaseContext, result: anyhow::Result<()>) -> Outcome {
    if let Some(msg) = ctx.step_error() {
        return Outcome::Fail(msg);
    }
    let reached = ctx.reached();
    let expected = ctx.case.expected_failure;
    match result {
        Ok(()) if reached.len() < ctx.case.steps.len() => Outcome::Fail(format!(
            "steps not reached: {}",
            ctx.case.steps[reached.len()..].join(", ")
        )),
        Ok(()) => match expected {
            Some(x) => Outcome::Fail(format!("XPASS {}", x.issue)),
            None => Outcome::Pass,
        },
        Err(error) => {
            if let Some(x) = expected {
                if reached.last() == Some(&x.step)
                    && !error.is::<HarnessError>()
                    && match x.fingerprint {
                        Fingerprint::ConsensusCode(code) => error
                            .downcast_ref::<ObservedCode>()
                            .is_some_and(|e| e.actual == code),
                        Fingerprint::ErrorContains(text) => {
                            error.chain().any(|e| e.to_string().contains(text))
                        }
                    }
                {
                    return Outcome::Xfail(x.issue);
                }
            }
            Outcome::Fail(format!("{error:#}"))
        }
    }
}

pub async fn run(planned: Vec<Planned>, ctx: Arc<E2eContext>, opts: &RunOptions) -> Report {
    let mut report = Report::default();
    if opts.jobs == 0
        || opts.jobs > Semaphore::MAX_PERMITS
        || !opts.timeout_scale.is_finite()
        || opts.timeout_scale <= 0.
    {
        report.setup_error = Some("Invalid jobs or timeout scale".into());
        return report;
    }
    let permits = Arc::new(Semaphore::new(opts.jobs));
    let mut tasks = JoinSet::new();
    let mut running = HashMap::new();
    let mut queue = planned.into_iter();
    let mut bail = false;
    loop {
        while !bail && !opts.stopped() && tasks.len() < opts.jobs {
            let Some(plan) = queue.next() else { break };
            let case = match plan {
                Planned::Run(case) => case,
                Planned::Skip(case, reason) => {
                    let result = CaseResult::idle(case, Outcome::Skip(reason));
                    bail = opts.bail && result.outcome.failed(opts);
                    report.record(result);
                    continue;
                }
            };
            let permit = permits
                .clone()
                .try_acquire_owned()
                .expect("at most one permit per task");
            let context = Arc::new(CaseContext::new(ctx.clone(), case, opts));
            let blocks = u64::from(case.core_blocks) * u64::from(ctx.facts.core_block_seconds) * 3;
            let seconds = (case.timeout.as_secs_f64() + blocks as f64) * opts.timeout_scale;
            let Ok(budget) = Duration::try_from_secs_f64(seconds) else {
                report.setup_error = Some("Invalid scaled case timeout".into());
                bail = true;
                report.record(CaseResult::idle(case, Outcome::NotRun));
                break;
            };
            let span = context.logs.span(case.name);
            let task = context.clone();
            let start = Instant::now();
            let handle = tasks.spawn(
                async move {
                    let _permit = permit;
                    match timeout(budget, (case.run)(task.clone())).await {
                        Ok(result) => classify(&task, result),
                        Err(_) => Outcome::Timeout,
                    }
                }
                .instrument(span),
            );
            running.insert(handle.id(), (context, start));
        }
        let join = if opts.stopped() {
            report.cancelled = true;
            // Preserve any result that was already ready when cancellation won.
            let Some(result) = tasks.try_join_next_with_id() else {
                break;
            };
            result
        } else if tasks.is_empty() {
            break;
        } else {
            tokio::select! {
                biased;
                _ = opts.cancelled() => continue,
                result = tasks.join_next_with_id() => result.expect("the set is nonempty"),
            }
        };
        let (id, outcome) = match join {
            Ok(pair) => pair,
            Err(e) => (e.id(), Outcome::Fail(e.to_string())),
        };
        let (context, start) = running
            .remove(&id)
            .expect("each task was recorded at spawn");
        bail |= opts.bail && outcome.failed(opts);
        report.record(CaseResult::finished(&context, start.elapsed(), outcome));
    }
    // Drain cooperative tasks, but a worker inside a synchronous SDK call
    // cannot observe its abort until the call returns.
    let _ = timeout(Duration::from_secs(5), tasks.shutdown()).await;
    for (_, (context, start)) in running {
        report.record(CaseResult::finished(
            &context,
            start.elapsed(),
            Outcome::Timeout,
        ));
    }
    for plan in queue {
        let case = match plan {
            Planned::Run(c) | Planned::Skip(c, _) => c,
        };
        report.record(CaseResult::idle(case, Outcome::NotRun));
    }
    report
}
