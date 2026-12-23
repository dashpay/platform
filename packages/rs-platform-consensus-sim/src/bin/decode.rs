//! Encodes recorded messages in odd ways, and prints what the engine reads from them for
//! `rce-oracle decode`, which compares that with what Tenderdash reads.

use std::io::{self, BufWriter, Write};
use std::path::PathBuf;

use clap::Parser;
use platform_consensus::decode;
use platform_consensus::proto::consensus as pbc;
use platform_consensus::proto::libs::bits::BitArray;
use platform_consensus::proto::types as pb;
use platform_consensus_sim::corpus;
use platform_consensus_sim::mutate::Random;
use prost::encoding::encode_varint;
use prost::{Message, Name};
use prost_types::Duration;

/// How many kinds of messages it makes in turn. The last two are messages of consensus.
const KINDS: usize = 7;

#[derive(Parser)]
struct Arguments {
    /// A directory `oracle/main.go` wrote.
    corpus: PathBuf,
    /// How many messages to make.
    #[arg(long, default_value_t = 100_000)]
    count: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

/// A field as it is on the wire.
#[derive(Clone)]
struct Field {
    number: u64,
    wire_type: u64,
    /// The content without its length, or the number.
    content: Vec<u8>,
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if *byte < 0x80 {
            return Some(value);
        }
    }
    None
}

fn fields(mut bytes: &[u8]) -> Option<Vec<Field>> {
    let mut fields = Vec::new();
    while !bytes.is_empty() {
        let tag = varint(&mut bytes)?;
        let (number, wire_type) = (tag >> 3, tag & 7);
        if number == 0 {
            return None;
        }
        let before = bytes;
        let length = match wire_type {
            0 => {
                varint(&mut bytes)?;
                before.len() - bytes.len()
            }
            1 => 8,
            2 => usize::try_from(varint(&mut bytes)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let start = if wire_type == 0 { before } else { bytes };
        let (content, rest) = start.split_at_checked(length)?;
        bytes = rest;
        fields.push(Field {
            number,
            wire_type,
            content: content.to_vec(),
        });
    }
    Some(fields)
}

/// A varint with more bytes than it needs, and at times with bits beyond the last.
fn long_varint(value: u64, random: &mut Random) -> Vec<u8> {
    let mut bytes = Vec::new();
    encode_varint(value, &mut bytes);
    let more = random.below(12 - bytes.len().min(11));
    for _ in 0..more {
        if let Some(last) = bytes.last_mut() {
            *last |= 0x80;
        }
        bytes.push(if random.below(4) == 0 { 0x7e } else { 0 });
    }
    bytes
}

fn write(fields: &[Field], random: &mut Random) -> Vec<u8> {
    let mut bytes = Vec::new();
    for field in fields {
        let number = |value, random: &mut Random| match random.below(200) {
            0 => long_varint(value, random),
            _ => {
                let mut bytes = Vec::new();
                encode_varint(value, &mut bytes);
                bytes
            }
        };
        bytes.extend(number(field.number << 3 | field.wire_type, random));
        if field.wire_type == 2 {
            bytes.extend(number(field.content.len() as u64, random));
        }
        bytes.extend(&field.content);
    }
    bytes
}

/// Changes something in a message or in one of those in it.
fn mutate(bytes: &[u8], random: &mut Random) -> Vec<u8> {
    let Some(mut list) = fields(bytes).filter(|list| !list.is_empty()) else {
        let mut bytes = bytes.to_vec();
        let place = random.below(bytes.len());
        if let Some(byte) = bytes.get_mut(place) {
            *byte = random.draw() as u8;
        }
        return bytes;
    };
    let place = random.below(list.len());
    let other = random.below(list.len() + 1);
    let chosen = list[place].clone();
    match random.below(12) {
        0 => list.insert(other, chosen),
        // Two copies that differ.
        1 | 2 => list.insert(
            other,
            Field {
                content: mutate(&chosen.content, random),
                ..chosen
            },
        ),
        // One message in two parts.
        3 | 4 => {
            if let Some(mut inner) = fields(&chosen.content).filter(|_| chosen.wire_type == 2) {
                let rest = inner.split_off(random.below(inner.len() + 1));
                list[place].content = write(&inner, random);
                list.insert(
                    place + 1,
                    Field {
                        content: write(&rest, random),
                        ..chosen
                    },
                );
            }
        }
        5 => drop(list.remove(place)),
        6 => {
            let end = other.min(list.len() - 1);
            list.swap(place, end);
        }
        7 => {
            let wire_type = [0, 1, 2, 5][random.below(4)];
            let length = [1, 8, random.below(5), 4][[0, 1, 2, 5]
                .iter()
                .position(|known| *known == wire_type)
                .unwrap_or(0)];
            let content = (0..length).map(|_| random.draw() as u8 & 0x7f).collect();
            list.insert(
                other,
                Field {
                    number: random.below(40) as u64 + 1,
                    wire_type,
                    content,
                },
            );
        }
        8 if chosen.wire_type == 0 => {
            let mut value = Vec::new();
            encode_varint(random.draw() >> random.below(64), &mut value);
            list[place].content = value;
        }
        _ => list[place].content = mutate(&chosen.content, random),
    }
    write(&list, random)
}

fn print<M: Message + Name + Default>(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let read = match decode::<M>(bytes) {
        Ok(message) => format!("={}", hex::encode(message.encode_to_vec())),
        Err(_) => "-".to_string(),
    };
    writeln!(out, "{} {} {read}", M::NAME, hex::encode(bytes))
}

fn with_evidence(block: pb::Block, vote: pb::Vote, header: pb::Header) -> pb::Block {
    let evidence = pb::DuplicateVoteEvidence {
        vote_a: Some(vote.clone()),
        vote_b: Some(vote),
        total_voting_power: 100,
        validator_power: 1,
        timestamp: header.time,
    };
    let evidence = pb::Evidence {
        sum: Some(pb::evidence::Sum::DuplicateVoteEvidence(evidence)),
    };
    pb::Block {
        evidence: Some(pb::EvidenceList {
            evidence: vec![evidence; 2],
        }),
        ..block
    }
}

fn params(random: &mut Random) -> pb::ConsensusParams {
    let mut duration = || {
        Some(Duration {
            seconds: random.below(100) as i64,
            nanos: random.below(1_000_000_000) as i32,
        })
    };
    pb::ConsensusParams {
        synchrony: Some(pb::SynchronyParams {
            message_delay: duration(),
            precision: duration(),
        }),
        timeout: Some(pb::TimeoutParams {
            propose: duration(),
            propose_delta: duration(),
            vote: duration(),
            vote_delta: duration(),
            ..Default::default()
        }),
        evidence: Some(pb::EvidenceParams {
            max_age_num_blocks: 5,
            max_age_duration: duration(),
            max_bytes: 9,
        }),
        ..Default::default()
    }
}

/// One of the messages of consensus, with a time or a list of numbers in most.
fn gossiped(vote: pb::Vote, header: pb::Header, random: &mut Random) -> pbc::message::Sum {
    let bits = BitArray {
        bits: 150,
        elems: vec![random.draw(), random.draw(), 7],
    };
    let parts = vote.block_id.clone().unwrap_or_default().part_set_header;
    match random.below(5) {
        0 => pbc::message::Sum::Vote(pbc::Vote { vote: Some(vote) }),
        1 => pbc::message::Sum::Proposal(pbc::Proposal {
            proposal: Some(pb::Proposal {
                r#type: 32,
                height: vote.height,
                round: 2,
                pol_round: -1,
                block_id: vote.block_id,
                timestamp: header.time,
                signature: vote.block_signature,
                ..Default::default()
            }),
        }),
        2 => pbc::message::Sum::NewValidBlock(pbc::NewValidBlock {
            height: vote.height,
            round: 1,
            block_part_set_header: parts,
            block_parts: Some(bits),
            is_commit: true,
            ..Default::default()
        }),
        3 => pbc::message::Sum::ProposalPol(pbc::ProposalPol {
            height: vote.height,
            proposal_pol_round: 1,
            proposal_pol: Some(bits),
        }),
        _ => pbc::message::Sum::VoteSetBits(pbc::VoteSetBits {
            height: vote.height,
            round: 1,
            r#type: 1,
            block_id: vote.block_id,
            votes: Some(bits),
        }),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments = Arguments::parse();
    let mut random = Random::new(arguments.seed);
    let mut records = Vec::new();
    for file in corpus::files(&arguments.corpus)? {
        records.extend(corpus::read(&file)?.into_iter().take(500));
        if records.len() >= 5_000 {
            break;
        }
    }
    let mut out = BufWriter::new(io::stdout().lock());
    for number in 0..arguments.count {
        let record = &records[random.below(records.len())];
        let commit = pb::Commit::decode(record.commit.as_slice())?;
        let vote = pb::Vote {
            r#type: 2,
            height: commit.height,
            round: commit.round,
            block_id: commit.block_id.clone(),
            validator_pro_tx_hash: vec![7; 32],
            validator_index: 3,
            block_signature: commit.threshold_block_signature.clone(),
            vote_extensions: commit.threshold_vote_extensions.clone(),
        };
        let block = pb::Block::decode(record.block.as_slice())?;
        let header = block.header.clone().unwrap_or_default();
        let mut bytes = match number % KINDS {
            0 => record.block.clone(),
            1 => record.commit.clone(),
            2 => vote.encode_to_vec(),
            3 => with_evidence(block, vote, header).encode_to_vec(),
            4 => params(&mut random).encode_to_vec(),
            _ => pbc::Message {
                sum: Some(gossiped(vote, header, &mut random)),
            }
            .encode_to_vec(),
        };
        for _ in 0..=random.below(3) {
            bytes = mutate(&bytes, &mut random);
        }
        if bytes.is_empty() {
            continue;
        }
        match number % KINDS {
            0 | 3 => print::<pb::Block>(&mut out, &bytes)?,
            1 => print::<pb::Commit>(&mut out, &bytes)?,
            2 => print::<pb::Vote>(&mut out, &bytes)?,
            4 => print::<pb::ConsensusParams>(&mut out, &bytes)?,
            _ => print::<pbc::Message>(&mut out, &bytes)?,
        }
    }
    Ok(out.flush()?)
}
