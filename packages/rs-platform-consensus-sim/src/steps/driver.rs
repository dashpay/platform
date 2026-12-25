//! The Go side: `rce-oracle steps`, which reads and writes a line of JSON for each step.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use platform_consensus::machine::{Input, SkipSignature};
use platform_consensus::proto::types::SignedMsgType;
use platform_consensus::Time;
use prost::Message as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The chain and the node both sides start from.
#[derive(Debug, Clone, Serialize)]
pub struct Start {
    pub chain_id: String,
    pub initial_height: i64,
    pub genesis_time: i64,
    pub core_height: u32,
    pub app_hash: String,
    pub validators: String,
    pub params: String,
    pub pro_tx_hash: String,
    pub create_empty_blocks: bool,
    pub create_empty_blocks_interval: i64,
    pub proposed_app_version: u64,
    pub now: i64,
}

/// What the environment answered to one request.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Answer {
    pub kind: &'static str,
    pub none: bool,
    pub parts: Vec<String>,
}

/// One input, with the answers to the requests it led to.
#[derive(Debug, Clone, Default, Serialize)]
pub struct StepInput {
    kind: &'static str,
    now: i64,
    answers: Vec<Answer>,
    message: String,
    peer: String,
    conn: u64,
    received: i64,
    height: i64,
    round: i32,
    step: u8,
    duration: i64,
    arm: u64,
    vote_type: i32,
}

/// What a side did with an input.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct StepResult {
    pub requests: Vec<String>,
    pub outputs: BTreeMap<String, Vec<String>>,
    pub state: Vec<String>,
    pub halt: String,
}

impl StepResult {
    /// A digest of the result. Of a step that halted only the requests count: what else it did is
    /// lost, and each side has its own words for the halt.
    pub fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        let mut add = |line: &str| {
            hasher.update(line);
            hasher.update("\n");
        };
        self.requests.iter().for_each(|line| add(line));
        if self.halt.is_empty() {
            for (group, lines) in &self.outputs {
                add(group);
                lines.iter().for_each(|line| add(line));
            }
            self.state.iter().for_each(|line| add(line));
        } else {
            add("halt");
        }
        hex::encode(&hasher.finalize()[..6])
    }
}

impl StepInput {
    /// The input as the driver reads it.
    pub fn new(input: &Input, now: Time, answers: Vec<Answer>) -> Self {
        let step = Self {
            now: now.0 as i64,
            answers,
            ..Default::default()
        };
        match input {
            // The Go driver knows no chain that orders blocks ahead.
            Input::Ready { .. } => Self {
                kind: "ready",
                ..step
            },
            Input::Restarted => Self {
                kind: "restarted",
                ..step
            },
            Input::Ran { .. } => Self {
                kind: "ran",
                ..step
            },
            Input::Start => Self {
                kind: "start",
                ..step
            },
            Input::FirstRound => Self {
                kind: "first_round",
                ..step
            },
            Input::Message {
                message,
                from,
                received,
            } => Self {
                kind: "message",
                message: hex::encode(message.to_proto().encode_to_vec()),
                peer: from
                    .as_ref()
                    .map(|peer| peer.id.clone())
                    .unwrap_or_default(),
                conn: from.as_ref().map_or(0, |peer| peer.connection),
                received: received.0 as i64,
                ..step
            },
            Input::Timeout(timeout) => Self {
                kind: "timeout",
                height: timeout.height,
                round: timeout.round,
                step: timeout.step as u8,
                duration: timeout.duration,
                ..step
            },
            Input::TransactionsAvailable => Self {
                kind: "transactions",
                ..step
            },
            Input::ProposerSilent(silence) => Self {
                kind: "silent",
                height: silence.height,
                round: silence.round,
                arm: silence.arm,
                ..step
            },
            Input::RoundSkipSigned { silence, signature } => {
                let (code, message) = match signature {
                    SkipSignature::Signed(signature) => (0, hex::encode(signature)),
                    SkipSignature::Unsupported => (1, String::new()),
                    SkipSignature::Failed => (2, String::new()),
                };
                Self {
                    kind: "skip_signed",
                    height: silence.height,
                    round: silence.round,
                    arm: silence.arm,
                    step: code,
                    message,
                    ..step
                }
            }
            Input::HeartbeatSigned {
                generation,
                heartbeat,
            } => Self {
                kind: "heartbeat_signed",
                arm: *generation,
                message: hex::encode(heartbeat.to_proto().encode_to_vec()),
                ..step
            },
            Input::PeerMajority {
                peer,
                height,
                round,
                vote_type,
                block_id,
            } => Self {
                kind: "majority",
                peer: peer.clone(),
                height: *height,
                round: *round,
                vote_type: SignedMsgType::from(*vote_type).into(),
                message: hex::encode(block_id.to_proto().encode_to_vec()),
                ..step
            },
            Input::PeerConnected(peer) => Self {
                kind: "connected",
                peer: peer.clone(),
                ..step
            },
            Input::PeerDisconnected(peer) => Self {
                kind: "disconnected",
                peer: peer.clone(),
                ..step
            },
            Input::Signed { round, .. } => Self {
                kind: "signed",
                round: *round,
                ..step
            },
            Input::CatchUp { height } => Self {
                kind: "catch_up",
                height: *height,
                ..step
            },
        }
    }

    /// Bytes to read as a message, without handling it.
    pub fn decode(message: &[u8]) -> Self {
        Self {
            kind: "decode",
            message: hex::encode(message),
            ..Default::default()
        }
    }

    /// A short account of the input.
    pub fn describe(&self) -> String {
        format!(
            "{} at {} peer {:?} {}/{}/{} message {}",
            self.kind, self.now, self.peer, self.height, self.round, self.step, self.message
        )
    }
}

/// What Tenderdash did with an input, or only the digest of it.
#[derive(Debug)]
pub enum Theirs {
    /// Everything.
    Result(StepResult),
    /// What [`StepResult::digest`] made of it.
    Digest(String),
}

/// Where Tenderdash's side of a comparison comes from.
pub trait Reference {
    /// Starts over with another chain.
    fn start(&mut self, start: &Start) -> std::io::Result<Theirs>;
    /// Runs one step.
    fn step(&mut self, input: &StepInput) -> std::io::Result<Theirs>;
}

/// The digests of a run's results, in order, as `steps --record` wrote them.
pub struct Recording<'a>(pub std::str::SplitWhitespace<'a>);

impl Recording<'_> {
    fn next(&mut self) -> std::io::Result<Theirs> {
        let digest = self.0.next();
        let digest = digest.ok_or_else(|| std::io::Error::other("the recording is over"))?;
        Ok(Theirs::Digest(digest.to_string()))
    }
}

impl Reference for Recording<'_> {
    fn start(&mut self, _: &Start) -> std::io::Result<Theirs> {
        self.next()
    }

    fn step(&mut self, _: &StepInput) -> std::io::Result<Theirs> {
        self.next()
    }
}

/// A running driver, and the digests of what it answered since the last start.
pub struct Go {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// The digests of the current run's results.
    pub digests: Vec<String>,
}

impl Go {
    /// Starts the driver.
    pub fn run(oracle: &Path) -> std::io::Result<Self> {
        let mut child = Command::new(oracle)
            .arg("steps")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let missing = || std::io::Error::other("the driver has no pipes");
        Ok(Self {
            input: child.stdin.take().ok_or_else(missing)?,
            output: BufReader::new(child.stdout.take().ok_or_else(missing)?),
            child,
            digests: Vec::new(),
        })
    }

    fn exchange(&mut self, line: &impl Serialize) -> std::io::Result<Theirs> {
        serde_json::to_writer(&mut self.input, line)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        let mut answer = String::new();
        self.output.read_line(&mut answer)?;
        let result: StepResult = serde_json::from_str(&answer)?;
        self.digests.push(result.digest());
        Ok(Theirs::Result(result))
    }
}

impl Reference for Go {
    fn start(&mut self, start: &Start) -> std::io::Result<Theirs> {
        self.digests.clear();
        self.exchange(start)
    }

    fn step(&mut self, input: &StepInput) -> std::io::Result<Theirs> {
        self.exchange(input)
    }
}

impl Drop for Go {
    fn drop(&mut self) {
        // Nothing depends on how the driver ends.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
