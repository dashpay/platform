//! Asks Tenderdash to decide cases, through `rce-oracle judge`.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use platform_consensus::proto::state;
use platform_consensus::proto::version::Consensus;
use platform_consensus::ChainState;
use prost::Message;

use crate::mutate::Encoded;

/// Tenderdash's decision.
pub enum Verdict {
    /// Accepted, with the hashes of the next validators and parameters.
    Accepted(Vec<u8>),
    /// Refused, with the reason.
    Refused(String),
}

/// A running `rce-oracle judge`.
pub struct Judge {
    process: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Judge {
    /// Starts the oracle.
    pub fn start(oracle: &Path) -> io::Result<Self> {
        let mut process = Command::new(oracle)
            .arg("judge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let missing = || io::Error::other("the oracle has no pipe");
        let input = BufWriter::new(process.stdin.take().ok_or_else(missing)?);
        let output = BufReader::new(process.stdout.take().ok_or_else(missing)?);
        Ok(Self {
            process,
            input,
            output,
        })
    }

    /// Decides one case.
    pub fn decide(&mut self, case: &Encoded) -> io::Result<Verdict> {
        let mut record = Vec::new();
        for (tag, value) in [
            (2u8, &case.block),
            (3, &case.commit),
            (4, &case.response),
            (7, &state(&case.state).encode_to_vec()),
        ] {
            record.push(tag);
            record.extend((value.len() as u32).to_le_bytes());
            record.extend(value);
        }
        self.input.write_all(&(record.len() as u32).to_le_bytes())?;
        self.input.write_all(&record)?;
        self.input.flush()?;

        let mut head = [0; 5];
        self.output.read_exact(&mut head)?;
        let [verdict, length @ ..] = head;
        let mut answer = vec![0; u32::from_le_bytes(length) as usize];
        self.output.read_exact(&mut answer)?;
        Ok(match verdict {
            1 => Verdict::Accepted(answer),
            _ => Verdict::Refused(String::from_utf8_lossy(&answer).into_owned()),
        })
    }
}

impl Drop for Judge {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// The state as Tenderdash stores it.
fn state(state: &ChainState) -> state::State {
    let id = &state.last_block_id;
    state::State {
        version: Some(state::Version {
            consensus: Some(Consensus {
                block: 14,
                app: state.params.app_version,
            }),
            software: String::new(),
        }),
        chain_id: state.chain_id.clone(),
        initial_height: state.initial_height,
        last_block_height: state.last_height,
        last_block_id: Some(id.to_proto()),
        last_block_time: Some(state.last_block_time),
        validators: Some(state.validators.to_proto()),
        last_validators: Some(state.last_validators.to_proto()),
        last_height_validators_changed: state.last_height.max(1),
        consensus_params: Some(state.params.to_proto()),
        last_height_consensus_params_changed: state.last_height.max(1),
        app_hash: state.last_app_hash.clone(),
        last_core_chain_locked_block_height: state.last_core_chain_locked_height,
        ..Default::default()
    }
}
