//! Runs the state machine and Tenderdash's side by side, one input at a time, and compares
//! everything they ask for, everything they do and the state they are in.

mod driver;
mod environment;
mod generator;
mod render;

pub use driver::{Go, Recording, Reference, Start, StepInput, StepResult, Theirs};
pub use environment::Environment;
pub use generator::{Generator, Scenario};
pub use render::{render_outputs, render_state};

use std::collections::BTreeMap;
use std::sync::Arc;

use platform_consensus::machine::{Beginning, Input, Machine, Output};
use platform_consensus::{Bls, Message};
use prost::Message as _;

use crate::mutate::{damage, Random};

/// How one step of a run went.
#[derive(Debug)]
pub struct Difference {
    /// The step.
    pub step: usize,
    /// The input, as the driver reads it.
    pub input: String,
    /// The lines only one side has.
    pub lines: Vec<String>,
}

/// What a run was made of.
#[derive(Debug, Default)]
pub struct Tally {
    /// The steps.
    pub steps: usize,
    /// The heights that were decided.
    pub heights: i64,
    /// The highest round.
    pub round: i32,
    /// How often the machine did each kind of thing.
    pub outputs: BTreeMap<&'static str, usize>,
    /// The messages the run handled, encoded.
    pub messages: Vec<Vec<u8>>,
    /// Why each side stopped, when both did.
    pub halted: Option<[String; 2]>,
}

/// Runs a scenario on both sides until they differ, both halt, or it is over. With `edges` it is
/// one of those that [`Scenario::new`] makes up for the edges.
pub fn compare(
    tenderdash: &mut dyn Reference,
    seed: u64,
    steps: usize,
    edges: bool,
) -> Result<(Tally, Option<Difference>), Box<dyn std::error::Error>> {
    let mut scenario = Scenario::new(seed, edges)?;
    let mut machine = Machine::new(
        scenario.config.clone(),
        scenario.validator,
        Arc::new(Bls),
        scenario.chain.clone(),
        None,
        Beginning::fresh(scenario.now),
    )?;
    let first_height = machine.state().height;
    let theirs = tenderdash.start(&scenario.start())?;
    let mut tally = Tally::default();
    let ours = StepResult {
        state: render_state(&machine),
        ..Default::default()
    };
    if let Some(difference) = differ(0, "start", &ours, &theirs) {
        return Ok((tally, Some(difference)));
    }

    let mut generator = Generator::new(&scenario);
    for step in 1..=steps {
        let input = generator.next(&machine, &mut scenario);
        if let Input::Message { message, .. } = &input {
            tally.messages.push(message.to_proto().encode_to_vec());
        }
        let mut environment = Environment::new(&mut scenario, &machine);
        let result = machine.step(input.clone(), &mut environment);
        let (requests, answers) = environment.finish();
        let encoded = StepInput::new(&input, generator.now(), answers);
        let theirs = tenderdash.step(&encoded)?;
        let ours = match &result {
            Ok(outputs) => StepResult {
                requests,
                outputs: render_outputs(outputs),
                state: render_state(&machine),
                halt: String::new(),
            },
            Err(halt) => StepResult {
                requests,
                halt: halt.to_string(),
                ..Default::default()
            },
        };
        tally.steps = step;
        tally.round = tally.round.max(machine.state().round);
        tally.heights = machine.state().height - first_height;
        if let Some(difference) = differ(step, &encoded.describe(), &ours, &theirs) {
            return Ok((tally, Some(difference)));
        }
        match result {
            Ok(outputs) => {
                for output in &outputs {
                    *tally.outputs.entry(name(output)).or_default() += 1;
                }
                generator.follow(&outputs);
            }
            Err(halt) => {
                let theirs = match theirs {
                    Theirs::Result(theirs) => theirs.halt,
                    Theirs::Digest(digest) => digest,
                };
                tally.halted = Some([halt.to_string(), theirs]);
                break;
            }
        }
    }
    Ok((tally, None))
}

/// Damages the messages of a run and compares which of them each side can read. Gives the number
/// of messages and of those that both refuse.
pub fn compare_decoding(
    go: &mut Go,
    seed: u64,
    messages: &[Vec<u8>],
) -> Result<(usize, Vec<Difference>), Box<dyn std::error::Error>> {
    let mut random = Random::new(seed);
    let mut differences = Vec::new();
    let mut refused = 0;
    for (step, message) in messages.iter().enumerate() {
        let mut bytes = message.clone();
        for _ in 0..=random.below(2) {
            damage(&mut bytes, &mut random);
        }
        let ours = match Message::decode(&bytes) {
            // The state machine reads no gossip, so what became of that is not compared here.
            Ok(None) => continue,
            Ok(Some(message)) => hex::encode(message.to_proto().encode_to_vec()),
            Err(_) => "refused".to_string(),
        };
        refused += usize::from(ours == "refused");
        let theirs = match go.step(&StepInput::decode(&bytes))? {
            Theirs::Result(result) => result.outputs.get("decode").cloned().unwrap_or_default(),
            Theirs::Digest(digest) => vec![digest],
        };
        if theirs != [ours.clone()] {
            differences.push(Difference {
                step,
                input: hex::encode(&bytes),
                lines: vec![format!("engine: {ours}"), format!("Tenderdash: {theirs:?}")],
            });
        }
    }
    Ok((refused, differences))
}

fn name(output: &Output) -> &'static str {
    match output {
        Output::Enqueue(_) => "own message",
        Output::Schedule(_) => "timeout",
        Output::NewRoundStep { .. } => "step",
        Output::NewValidBlock { is_event: true, .. } => "valid block",
        Output::NewValidBlock { .. } => "witnesses to collect",
        Output::HasVote(_) => "vote",
        Output::HasCommit(_) => "peer commit",
        Output::Broadcast(_) => "broadcast",
        Output::Relay(..) => "relay",
        Output::WatchProposer { .. } => "watch",
        Output::Announce(_) => "announce",
        Output::StopLiveness => "stop watching",
        Output::Run(_) => "run",
        Output::HurryRun { .. } => "hurry run",
        Output::StopRun => "stop run",
        Output::SignRoundSkip { .. } => "sign skip",
        Output::ConflictingVotes(..) => "evidence",
        Output::PeerError(_) => "peer error",
        Output::Useful(_) => "useful",
        Output::Event(event) => event.kind.name(),
    }
}

fn differ(step: usize, input: &str, ours: &StepResult, theirs: &Theirs) -> Option<Difference> {
    // The words of a halt are each side's own, and what came before it is lost either way.
    let difference = |lines| {
        Some(Difference {
            step,
            input: input.to_string(),
            lines,
        })
    };
    let theirs = match theirs {
        Theirs::Result(theirs) => theirs,
        Theirs::Digest(digest) if *digest == ours.digest() => return None,
        Theirs::Digest(_) => {
            return difference(vec![
                "another digest than recorded; run `steps` with the oracle for the details"
                    .to_string(),
            ])
        }
    };
    match (ours.halt.is_empty(), theirs.halt.is_empty()) {
        // What a halted step did is lost, but not what it asked for on the way.
        (false, false) if ours.requests == theirs.requests => return None,
        (false, false) | (true, true) => {}
        _ => {
            return difference(vec![
                format!("engine halts: {}", ours.halt),
                format!("Tenderdash halts: {}", theirs.halt),
            ])
        }
    }
    let mut lines = Vec::new();
    compare_lines("request", &ours.requests, &theirs.requests, &mut lines);
    if !lines.is_empty() && !ours.halt.is_empty() {
        lines.push(format!("engine halts: {}", ours.halt));
        lines.push(format!("Tenderdash halts: {}", theirs.halt));
    }
    for group in [
        "own",
        "schedule",
        "gossip",
        "liveness",
        "evidence",
        "peer_error",
        "useful",
        "events",
    ] {
        let empty = Vec::new();
        compare_lines(
            group,
            ours.outputs.get(group).unwrap_or(&empty),
            theirs.outputs.get(group).unwrap_or(&empty),
            &mut lines,
        );
    }
    compare_lines("state", &ours.state, &theirs.state, &mut lines);
    if lines.is_empty() {
        None
    } else {
        difference(lines)
    }
}

fn compare_lines(what: &str, ours: &[String], theirs: &[String], lines: &mut Vec<String>) {
    for index in 0..ours.len().max(theirs.len()) {
        let (our, their) = (ours.get(index), theirs.get(index));
        if our != their {
            let show = |line: Option<&String>| line.map_or("nothing", |line| line).to_string();
            lines.push(format!("{what} {index}\n    engine:     {}", show(our)));
            lines.push(format!("    Tenderdash: {}", show(their)));
        }
    }
}
