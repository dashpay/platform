//! Runs a node on a thread of its own: it feeds it inputs and lets its timers go off.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use platform_consensus::machine::{Announcement, Input, Output, Silence, SkipSignature, Timeout};
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{ProposerHeartbeat, RoundSkipVote, SignatureScheme, Time};
use platform_consensus_safety::{Quorum, QuorumSigner, SignerError};
use tokio::sync::mpsc::UnboundedSender;

use crate::evidence::Verdict;
use crate::gossip::View;
use crate::inbox::{Closed, Inbox, Item};
use crate::node::{Node, NodeError};
use crate::pair::{Aside, Next};
use crate::store::Store;

/// What a step of the state machine means for the peers.
pub(crate) struct StepDone {
    pub(crate) view: Arc<View>,
    pub(crate) outputs: Vec<Output>,
    /// The evidence that proved to be good in the step.
    pub(crate) evidence: Vec<DuplicateVoteEvidence>,
}

/// What the task that talks to the peers hears.
pub(crate) enum Progress {
    /// The state machine did something.
    Step(StepDone),
    /// Another chain begins, which this store belongs to.
    Begin(Store),
}

/// Something to sign that cannot conflict with anything else.
pub(crate) enum LivenessTask {
    /// Sign heartbeats until told otherwise.
    Announce(Announcement, Quorum),
    /// Sign no more heartbeats.
    Stop,
    /// Sign a vote to leave a round.
    Skip {
        silence: Silence,
        index: i32,
        timeout: i64,
        quorum: Quorum,
    },
}

/// How much of what came in goes before the timers and this node's own messages, so that neither
/// side waits for ever.
const MAX_OTHERS: u32 = 32;

fn after(nanos: i64) -> Instant {
    Instant::now() + Duration::from_nanos(nanos.max(0) as u64)
}

/// Feeds a node until it stops or is told to.
pub(crate) fn run_engine(
    mut node: Node,
    first: Vec<Output>,
    inbox: &Inbox,
    steps: &UnboundedSender<Progress>,
    liveness: Option<&Sender<LivenessTask>>,
    aside: &mut dyn Aside,
) -> Result<(), NodeError> {
    let mut timer: Option<(Instant, Timeout)> = None;
    let mut silence: Option<(Instant, Silence)> = None;
    let mut asking: Option<(Instant, (u32, i64))> = None;
    let mut outputs = first;
    // What came in since the last look at the timers and this node's own messages.
    let mut others = 0;
    loop {
        for output in &outputs {
            match output {
                Output::Schedule(timeout) => timer = Some((after(timeout.duration), *timeout)),
                Output::WatchProposer {
                    silence: watched,
                    duration,
                } => silence = Some((after(*duration), *watched)),
                Output::StopLiveness => silence = None,
                _ => {}
            }
            let task = liveness.and_then(|tasks| Some((tasks, liveness_task(&node, output)?)));
            if let Some((tasks, task)) = task {
                // Without its thread nobody signs heartbeats, and the others skip this node.
                let _ = tasks.send(task);
            }
        }
        let next = aside.follow(&mut node, &outputs)?;
        let evidence = node.evidence().take_validated();
        aside.pass_on(&evidence);
        // The other end goes away only when the node stops.
        let _ = steps.send(Progress::Step(StepDone {
            view: Arc::new(View::of(node.machine())),
            outputs,
            evidence,
        }));
        match next {
            Next::Input(input) => {
                outputs = node.handle(*input)?;
                continue;
            }
            Next::Wait => {}
            Next::End => return node.close(),
        }

        let pause = node.pause();
        if asking.map(|(_, pause)| pause) != pause {
            asking = pause.map(|pause| (after(pause.1), pause));
        }
        let now = node.has_own().then(Instant::now);
        let deadline = [
            now,
            timer.map(|(deadline, _)| deadline),
            silence.map(|(deadline, _)| deadline),
            asking.map(|(deadline, _)| deadline),
        ]
        .into_iter()
        .flatten()
        .min();
        let item = match others < MAX_OTHERS {
            true => inbox.next(deadline),
            false => Ok(None),
        };
        others += 1;
        let input = match item {
            Ok(Some(Item::Input(input))) => *input,
            Ok(Some(Item::Evidence(peer, evidence))) => {
                let verdict = node.judge_evidence(&evidence, true)?;
                outputs = match verdict {
                    Verdict::Bad(_) => vec![Output::PeerError(peer)],
                    _ => Vec::new(),
                };
                continue;
            }
            Ok(Some(Item::ClientEvidence(evidence, answer))) => {
                if !answer.is_closed() {
                    // The client can go meanwhile.
                    let _ = answer.send(node.judge_evidence(&evidence, false)?);
                }
                outputs = Vec::new();
                continue;
            }
            Ok(Some(Item::OwnEvidence(evidence))) => {
                node.judge_evidence(&evidence, false)?;
                outputs = Vec::new();
                continue;
            }
            Ok(Some(Item::Look)) => {
                outputs = Vec::new();
                continue;
            }
            Err(Closed) => return node.close(),
            Ok(None) => {
                others = 0;
                let now = Instant::now();
                let is_due = |(deadline, _): &(Instant, Timeout)| *deadline <= now;
                if let Some((_, timeout)) = timer.take_if(|timer| is_due(timer)) {
                    Input::Timeout(timeout)
                } else if let Some((_, silent)) = silence.take_if(|(end, _)| *end <= now) {
                    Input::ProposerSilent(silent)
                } else if node.has_own() {
                    outputs = node.go_on()?;
                    continue;
                } else if asking.take_if(|(end, _)| *end <= now).is_some() {
                    outputs = node.sign_again()?;
                    continue;
                } else {
                    outputs = Vec::new();
                    continue;
                }
            }
        };
        outputs = node.handle(input)?;
    }
}

fn liveness_task(node: &Node, output: &Output) -> Option<LivenessTask> {
    match output {
        Output::Announce(announcement) => Some(LivenessTask::Announce(
            *announcement,
            node.signing_quorum()?,
        )),
        Output::StopLiveness | Output::WatchProposer { .. } => Some(LivenessTask::Stop),
        Output::SignRoundSkip {
            silence,
            index,
            timeout,
        } => Some(LivenessTask::Skip {
            silence: *silence,
            index: *index,
            timeout: *timeout,
            quorum: node.signing_quorum()?,
        }),
        _ => None,
    }
}

/// Signs heartbeats and votes to leave rounds, apart from the state machine: a slow signer must
/// not hold it up.
pub(crate) fn run_liveness(
    tasks: &Receiver<LivenessTask>,
    mut signer: Box<dyn QuorumSigner + Send>,
    bls: &dyn SignatureScheme,
    pro_tx_hash: [u8; 32],
    clock: impl Fn() -> Time,
    inbox: &Inbox,
) {
    let mut announced: Option<(Announcement, Quorum, Instant)> = None;
    let mut sequence = 0;
    loop {
        let task = match &announced {
            None => match tasks.recv() {
                Ok(task) => Some(task),
                Err(_) => return,
            },
            Some((_, _, next)) => {
                match tasks.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(task) => Some(task),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        };
        match task {
            Some(LivenessTask::Announce(announcement, quorum)) => {
                announced = Some((announcement, quorum, Instant::now()));
            }
            Some(LivenessTask::Stop) => announced = None,
            Some(LivenessTask::Skip {
                silence,
                index,
                timeout,
                quorum,
            }) => {
                let vote = RoundSkipVote {
                    height: silence.height,
                    round: silence.round,
                    pro_tx_hash,
                    index,
                    signature: Vec::new(),
                };
                let signed = quorum.sign_round_skip(signer.as_mut(), bls, &vote, timeout);
                let signature = match signed {
                    Ok(signature) => SkipSignature::Signed(signature),
                    Err(error) => {
                        tracing::warn!(%error, "cannot sign a vote to leave a round");
                        match error {
                            SignerError::Unsupported => SkipSignature::Unsupported,
                            SignerError::Failed(_) => SkipSignature::Failed,
                        }
                    }
                };
                inbox.push_own(Input::RoundSkipSigned { silence, signature });
            }
            None => {
                let Some((announcement, quorum, next)) = &mut announced else {
                    continue;
                };
                let timestamp = clock().canonical();
                sequence = (sequence + 1).max(u64::try_from(timestamp.millis()).unwrap_or(0));
                let mut heartbeat = ProposerHeartbeat {
                    height: announcement.height,
                    round: announcement.round,
                    sequence,
                    pro_tx_hash,
                    timestamp,
                    signature: Vec::new(),
                };
                let interval = announcement.interval;
                *next = after(interval);
                match quorum.sign_heartbeat(signer.as_mut(), bls, &heartbeat, interval) {
                    Ok(signature) => {
                        heartbeat.signature = signature;
                        inbox.push_own(Input::HeartbeatSigned {
                            generation: announcement.generation,
                            heartbeat,
                        });
                    }
                    Err(error) => tracing::warn!(%error, "cannot sign a heartbeat"),
                }
            }
        }
    }
}
