//! Feeds the engine's state machine what a real Tenderdash node logged, message by message, and
//! compares where both are after each.

use std::collections::{BTreeMap, VecDeque};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser;
use platform_consensus::machine::{
    Beginning, Config, Decided, Env, Halt, Input, Machine, Output, Peer, SignRequest, Signatures,
    Step, Timeout, Witnessed,
};
use platform_consensus::proto::abci::{
    response_verify_vote_extension::VerifyStatus, RequestExtendVote, RequestFinalizeBlock,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension,
};
use platform_consensus::proto::consensus::wal_message::Sum;
use platform_consensus::proto::consensus::TimedWalMessage;
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{decode, Block, Bls, ChainState, Commit, Message, PartSet, Time, SECOND};
use platform_consensus_sim::corpus::{self, Record};
use platform_consensus_sim::history;
use prost::Message as _;

/// Replays the log of a Tenderdash node that follows a chain.
#[derive(Parser)]
struct Arguments {
    /// The heights that the log is about, and at least two before them, as `oracle/main.go` wrote
    /// them.
    corpus: PathBuf,
    /// The node's `data/cs.wal`.
    log: PathBuf,
    /// The node's `create-empty-blocks-interval`, in seconds.
    #[arg(long, default_value_t = 180)]
    empty_block_interval: i64,
    /// Say more about the heights that differ.
    #[arg(long)]
    verbose: bool,
}

/// Reads the parts of the log in order. The one that is being written comes last.
fn read_log(directory: &Path) -> Result<Vec<TimedWalMessage>, Box<dyn Error>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    paths.sort_by_key(|path| (path.extension().is_none(), path.clone()));
    let mut bytes = Vec::new();
    for path in paths {
        bytes.extend(fs::read(path)?);
    }
    let mut messages = Vec::new();
    let mut rest = bytes.as_slice();
    // A checksum, a length and the message. The last one may be cut short.
    while let Some((head, tail)) = rest.split_at_checked(8) {
        let length = u32::from_be_bytes(head[4..].try_into()?) as usize;
        let Some((message, tail)) = tail.split_at_checked(length) else {
            break;
        };
        messages.push(TimedWalMessage::decode(message)?);
        rest = tail;
    }
    Ok(messages)
}

/// The application and the stores, as far as the records tell.
struct Recorded<'a> {
    records: &'a BTreeMap<i64, Record>,
    /// The heights by the hashes of their blocks.
    heights: &'a BTreeMap<Vec<u8>, i64>,
    now: Time,
    /// The blocks that the engine decided, with their rounds.
    decided: BTreeMap<i64, (Vec<u8>, i32)>,
}

const UNKNOWN: &str = "nobody knows what the application said to this proposal";

impl Env for Recorded<'_> {
    fn now(&mut self) -> Result<Time, Halt> {
        Ok(self.now)
    }

    fn log(&mut self, _: &Input) -> Result<(), Halt> {
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Halt> {
        Ok(())
    }

    fn sign(&mut self, _: SignRequest<'_>, _: i64) -> Result<Option<Signatures>, Halt> {
        Err(Halt("this node does not vote".to_string()))
    }

    fn pending_evidence(&mut self, _: i64) -> Result<(Vec<DuplicateVoteEvidence>, i64), Halt> {
        Ok((Vec::new(), 0))
    }

    fn check_evidence(&mut self, _: &[DuplicateVoteEvidence]) -> Result<bool, Halt> {
        Ok(true)
    }

    fn transactions(&mut self, _: i64, _: i64, _: i64) -> Result<Vec<Witnessed>, Halt> {
        Ok(Vec::new())
    }

    fn remove_transaction(&mut self, _: &[u8]) -> Result<(), Halt> {
        Ok(())
    }

    fn prepare_proposal(
        &mut self,
        _: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, Halt> {
        Err(Halt("this node does not propose".to_string()))
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, Halt> {
        let height = self.heights.get(&request.hash);
        let record = height.and_then(|height| self.records.get(height));
        let record = record.ok_or_else(|| Halt(UNKNOWN.to_string()))?;
        decode(&record.response).map_err(|error| Halt(error.to_string()))
    }

    fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, Halt> {
        Err(Halt("this node does not vote".to_string()))
    }

    fn verify_vote_extension(
        &mut self,
        _: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, Halt> {
        Ok(ResponseVerifyVoteExtension {
            status: VerifyStatus::Accept.into(),
        })
    }

    fn save_block(
        &mut self,
        block: &Block,
        _: &PartSet,
        commit: &Commit,
        _: Option<&PartSet>,
    ) -> Result<(), Halt> {
        let decision = (block.id.hash.to_vec(), commit.round);
        self.decided.insert(block.height(), decision);
        Ok(())
    }

    fn end_height(&mut self, _: i64, _: &ResponseProcessProposal) -> Result<(), Halt> {
        Ok(())
    }

    fn finalize_block(&mut self, _: RequestFinalizeBlock) -> Result<ResponseFinalizeBlock, Halt> {
        Ok(ResponseFinalizeBlock::default())
    }

    fn decided(&mut self, _: Decided<'_>) -> Result<(), Halt> {
        Ok(())
    }
}

fn step_of(name: &str) -> Option<Step> {
    Some(match name {
        "RoundStepNewHeight" => Step::NewHeight,
        "RoundStepNewRound" => Step::NewRound,
        "RoundStepPropose" => Step::Propose,
        "RoundStepPrevote" => Step::Prevote,
        "RoundStepPrevoteWait" => Step::PrevoteWait,
        "RoundStepPrecommit" => Step::Precommit,
        "RoundStepPrecommitWait" => Step::PrecommitWait,
        "RoundStepApplyCommit" => Step::ApplyCommit,
        _ => return None,
    })
}

/// A height, a round and a step.
type Place = (i64, i32, Step);

/// The steps that a state machine tells its peers of.
fn steps(outputs: &[Output]) -> impl Iterator<Item = Place> + '_ {
    outputs.iter().filter_map(|output| match output {
        Output::NewRoundStep {
            height,
            round,
            step,
            ..
        } => Some((*height, *round, *step)),
        _ => None,
    })
}

/// Reads the input that a logged message was.
fn input(sum: Sum, time: Time) -> Result<Option<Input>, Box<dyn Error>> {
    Ok(match sum {
        Sum::MsgInfo(info) => {
            let message = Message::from_proto(&info.msg.unwrap_or_default())?;
            message.map(|message| Input::Message {
                message,
                from: (!info.peer_id.is_empty()).then_some(Peer {
                    id: info.peer_id,
                    connection: 0,
                }),
                received: time,
            })
        }
        Sum::TimeoutInfo(timeout) => {
            let step = u8::try_from(timeout.step)?;
            let step = Step::try_from(step).map_err(|step| format!("there is no step {step}"))?;
            let duration = timeout.duration.unwrap_or_default();
            Some(Input::Timeout(Timeout {
                duration: duration.seconds * 1_000_000_000 + i64::from(duration.nanos),
                height: timeout.height,
                round: timeout.round,
                step,
            }))
        }
        Sum::EventDataRoundState(_) | Sum::EndHeight(_) => None,
    })
}

#[derive(Default)]
struct Tally {
    heights: u64,
    same: u64,
    /// The heights that Tenderdash fetched as whole blocks.
    fetched: u64,
    unknown: u64,
    messages: u64,
    steps: u64,
    rounds: BTreeMap<i32, u64>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments = Arguments::parse();
    let mut records: BTreeMap<i64, Record> = BTreeMap::new();
    let mut heights: BTreeMap<Vec<u8>, i64> = BTreeMap::new();
    let mut states: BTreeMap<i64, Arc<ChainState>> = BTreeMap::new();
    let mut state: Option<ChainState> = None;
    for path in corpus::files(&arguments.corpus)? {
        for record in corpus::read(&path)? {
            let next = match &state {
                Some(state) => history::follow(state, &record)?,
                None => history::resume(&record)?,
            };
            heights.insert(next.last_block_id.hash.to_vec(), next.last_height);
            records.insert(next.last_height, record);
            states.insert(next.last_height, Arc::new(next.clone()));
            state = Some(next);
        }
    }
    let log = read_log(&arguments.log)?;
    println!("{} records, {} messages", records.len(), log.len());

    let config = Config {
        create_empty_blocks: true,
        create_empty_blocks_interval: arguments.empty_block_interval * SECOND,
        proposed_app_version: 0,
    };
    let mut tally = Tally::default();
    let mut env = Recorded {
        records: &records,
        heights: &heights,
        now: Time::default(),
        decided: BTreeMap::new(),
    };
    let mut machine: Option<Machine> = None;
    let mut problem: Option<String> = None;
    // The steps that one of them took and the other did not yet.
    let mut ours: VecDeque<Place> = VecDeque::new();
    let mut theirs: VecDeque<Place> = VecDeque::new();
    let mut has_proposal = false;
    for (index, TimedWalMessage { time, msg }) in log.iter().enumerate() {
        let Some(sum) = msg.as_ref().and_then(|msg| msg.sum.clone()) else {
            continue;
        };
        env.now = Time::from(time.unwrap_or_default()).canonical();
        if let Sum::EventDataRoundState(at) = &sum {
            let step = step_of(&at.step);
            theirs.extend(step.map(|step| (at.height, at.round, step)));
            let waits = machine.as_mut().filter(|machine| {
                let state = machine.state();
                state.height == at.height && state.step == Step::NewRound && ours.is_empty()
            });
            // Tenderdash does not log that transactions ended the wait for them.
            if let (Some(machine), Some(Step::Propose), None) = (waits, step, &problem) {
                match machine.step(Input::TransactionsAvailable, &mut env) {
                    Ok(outputs) => ours.extend(steps(&outputs)),
                    Err(Halt(reason)) => problem = Some(reason),
                }
            }
            while let (Some(our), Some(their)) = (ours.front(), theirs.front()) {
                tally.steps += 1;
                if our != their && problem.is_none() {
                    problem = Some(format!(
                        "the engine goes to {our:?}, Tenderdash to {their:?}"
                    ));
                }
                ours.pop_front();
                theirs.pop_front();
            }
            continue;
        }
        if let Sum::EndHeight(end) = &sum {
            let height = end.height;
            if machine.is_some() {
                let expected = records.get(&height).zip(states.get(&height));
                let expected = expected.map(|(record, state)| {
                    let round = Commit::decode(&record.commit).map(|commit| commit.round);
                    (state.last_block_id.hash.to_vec(), round.unwrap_or(-1))
                });
                // Tenderdash logs the end before it moves on, and the engine has moved already or
                // does so with the message before.
                let decided = env.decided.get(&height).cloned();
                if !has_proposal {
                    tally.fetched += 1;
                } else if problem.as_ref().is_some_and(|problem| problem == UNKNOWN) {
                    tally.unknown += 1;
                } else {
                    tally.heights += 1;
                    if problem.is_none() && decided.is_some() && decided == expected {
                        tally.same += 1;
                        let round = decided.map_or(0, |(_, round)| round);
                        *tally.rounds.entry(round).or_default() += 1;
                    } else {
                        println!("height {height}: {decided:?} instead of {expected:?}");
                        if let Some(problem) = problem.as_ref().filter(|_| arguments.verbose) {
                            println!("  {problem}");
                        }
                        machine = None;
                    }
                }
            }
            has_proposal = false;
            let is_there = machine
                .as_ref()
                .is_some_and(|machine| machine.state().height == height + 1);
            if problem.take().is_some() || !is_there {
                ours.clear();
                theirs.clear();
                let first = first_input(&log[index + 1..]);
                machine = start(
                    &mut env, &config, &states, &records, height, first, &mut ours,
                )?;
            }
            continue;
        }
        let Some(input) = input(sum, env.now)? else {
            continue;
        };
        tally.messages += 1;
        has_proposal |= matches!(
            &input,
            Input::Message {
                message: Message::Proposal(_) | Message::BlockPart { .. } | Message::Commit(_),
                ..
            }
        );
        if let (Some(machine), None) = (&mut machine, &problem) {
            match machine.step(input, &mut env) {
                Ok(outputs) => ours.extend(steps(&outputs)),
                Err(Halt(reason)) => problem = Some(reason),
            }
        }
    }
    println!(
        "{} of {} heights decided alike, over {} messages and {} steps",
        tally.same, tally.heights, tally.messages, tally.steps
    );
    println!(
        "{} more were fetched as blocks, {} had a proposal nobody knows the answer to; rounds: {:?}",
        tally.fetched, tally.unknown, tally.rounds
    );
    if tally.same < tally.heights {
        std::process::exit(1);
    }
    Ok(())
}

/// How Tenderdash went on after a decision: at once, or after a wait, which depends on the message
/// that led to the decision.
fn first_input(log: &[TimedWalMessage]) -> Input {
    let sums = log
        .iter()
        .filter_map(|message| message.msg.as_ref()?.sum.as_ref());
    for sum in sums {
        match sum {
            Sum::EventDataRoundState(at) if step_of(&at.step) == Some(Step::NewHeight) => {}
            Sum::EventDataRoundState(at) if step_of(&at.step) != Some(Step::ApplyCommit) => {
                return Input::FirstRound;
            }
            Sum::MsgInfo(_) => {}
            _ => return Input::Start,
        }
    }
    Input::Start
}

/// A state machine after a height, if the records have it.
fn start(
    env: &mut Recorded<'_>,
    config: &Config,
    states: &BTreeMap<i64, Arc<ChainState>>,
    records: &BTreeMap<i64, Record>,
    height: i64,
    first: Input,
    taken: &mut VecDeque<Place>,
) -> Result<Option<Machine>, Box<dyn Error>> {
    let Some((state, record)) = states.get(&height).zip(records.get(&height)) else {
        return Ok(None);
    };
    let commit = Arc::new(Commit::decode(&record.commit)?);
    let beginning = Beginning::fresh(env.now);
    let mut machine = Machine::new(
        config.clone(),
        None,
        Arc::new(Bls),
        state.clone(),
        Some(commit),
        beginning,
    )
    .map_err(|Halt(reason)| reason)?;
    // Only a start tells where it is. Otherwise the last decision did.
    if first == Input::FirstRound {
        taken.push_back((height + 1, 0, Step::NewHeight));
    }
    let outputs = machine.step(first, env).map_err(|Halt(reason)| reason)?;
    taken.extend(steps(&outputs));
    Ok(Some(machine))
}
