//! The witnesses of transactions: signatures and proofs that travel beside a block, so that nodes
//! can delete them later. A block commits to them through the header of their parts.

use prost::Message;

use crate::crypto::sha256;
use crate::proto::types as pb;
use crate::{Block, ConsensusError, ConsensusParams, PartSet, PartSetHeader, BLOCK_PART_SIZE};

/// The first byte of a transaction that has a witness.
const ENVELOPE_MARKER: u8 = 0xff;
/// The version of envelopes that hold the witness's hash after this byte.
const ENVELOPE_VERSION: u8 = 1;
const ENVELOPE_MIN_LEN: usize = 2 + 32;
/// The key of an entry in the encoded witnesses: field 1, with a length.
const ENTRY_KEY: u8 = 0x0a;
/// What the commitment to witnesses can take in a block, at most.
pub(crate) const MAX_COMMITMENT_SIZE: i64 = 42;

/// The witnesses to run a block with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Witnesses {
    /// The block has none.
    #[default]
    None,
    /// One for each transaction, some of which are empty.
    Held(Vec<Vec<u8>>),
    /// The block has some, and this node goes on without them.
    Omitted,
}

fn refused(reason: &'static str) -> ConsensusError {
    ConsensusError::Refused("witnesses", reason)
}

/// Whether a transaction needs a witness.
pub fn is_envelope(transaction: &[u8]) -> bool {
    transaction.first() == Some(&ENVELOPE_MARKER)
}

/// Checks that a transaction has the witness it commits to, or needs none and has none.
pub fn check_witness(transaction: &[u8], witness: &[u8]) -> Result<(), ConsensusError> {
    if !is_envelope(transaction) {
        return match witness.is_empty() {
            true => Ok(()),
            false => Err(refused("one beside a transaction that has none")),
        };
    }
    if transaction.get(1) != Some(&ENVELOPE_VERSION) {
        return Err(refused("an envelope of an unknown version"));
    }
    let Some(hash) = transaction.get(2..ENVELOPE_MIN_LEN) else {
        return Err(refused("an envelope that is too short"));
    };
    if witness.is_empty() {
        return Err(refused("one is missing"));
    }
    match sha256(witness) == hash {
        true => Ok(()),
        false => Err(refused("one is not its transaction's")),
    }
}

fn varint_len(mut value: u64) -> i64 {
    let mut length = 1;
    while value >= 0x80 {
        value >>= 7;
        length += 1;
    }
    length
}

/// What a witness takes among the encoded witnesses of a block.
pub fn witness_size(witness: &[u8]) -> i64 {
    1 + varint_len(witness.len() as u64) + witness.len() as i64
}

/// Encodes the witnesses of a block the only way a block may commit to.
fn encode(witnesses: &[Vec<u8>]) -> Vec<u8> {
    let size: i64 = witnesses.iter().map(|witness| witness_size(witness)).sum();
    let mut bytes = Vec::with_capacity(size as usize);
    for witness in witnesses {
        bytes.push(ENTRY_KEY);
        prost::encoding::encode_varint(witness.len() as u64, &mut bytes);
        bytes.extend_from_slice(witness);
    }
    bytes
}

fn decode(mut bytes: &[u8], count: usize) -> Result<Vec<Vec<u8>>, ConsensusError> {
    let malformed = || refused("their encoding");
    let mut witnesses = Vec::with_capacity(count.min(bytes.len() / 2));
    while let Some((key, rest)) = bytes.split_first() {
        if *key != ENTRY_KEY || witnesses.len() == count {
            return Err(malformed());
        }
        let mut after = rest;
        let length = prost::encoding::decode_varint(&mut after).map_err(|_| malformed())?;
        if (rest.len() - after.len()) as i64 != varint_len(length) {
            return Err(malformed());
        }
        let length = usize::try_from(length).map_err(|_| malformed())?;
        let witness = after.get(..length).ok_or_else(malformed)?;
        witnesses.push(witness.to_vec());
        bytes = &after[length..];
    }
    Ok(witnesses)
}

/// Checks the witnesses of a proposal this node makes, and cuts them into parts when there are
/// any.
pub(crate) fn make_parts(
    transactions: &[Vec<u8>],
    witnesses: &[Vec<u8>],
    params: &ConsensusParams,
) -> Result<Option<PartSet>, ConsensusError> {
    if !params.commits_to_all() {
        return match witnesses.iter().all(Vec::is_empty) {
            true => Ok(None),
            false => Err(refused("the chain has none yet")),
        };
    }
    if transactions.len() != witnesses.len() {
        return Err(refused("their number is not that of the transactions"));
    }
    for (transaction, witness) in transactions.iter().zip(witnesses) {
        check_witness(transaction, witness)?;
    }
    if witnesses.iter().all(Vec::is_empty) {
        return Ok(None);
    }
    let bytes = encode(witnesses);
    if bytes.len() as i64 > params.max_witness_bytes {
        return Err(refused("too many bytes"));
    }
    Ok(Some(PartSet::from_bytes(&bytes)))
}

impl PartSet {
    /// Whether the part at an index has the size that the only valid cut of witnesses gives it.
    pub(crate) fn is_cut_evenly(&self, index: usize) -> bool {
        let is_last = index + 1 >= self.header().total as usize;
        self.get(index).is_some_and(|part| {
            let size = part.to_proto().bytes.len();
            size == BLOCK_PART_SIZE || (is_last && size > 0)
        })
    }
}

/// Checks the size and form of a commitment to witnesses, before anything is set aside for them.
pub(crate) fn check_commitment(
    header: Option<&PartSetHeader>,
    params: &ConsensusParams,
) -> Result<(), ConsensusError> {
    let Some(header) = header else { return Ok(()) };
    let is_good = params.allows_witnesses()
        && header.hash.len() == 32
        && (1..=params.max_witness_parts()).contains(&i64::from(header.total));
    match is_good {
        true => Ok(()),
        false => Err(refused("the commitment to them")),
    }
}

#[derive(Clone, PartialEq, prost::Message)]
struct Commitment {
    #[prost(message, optional, tag = "6")]
    header: Option<pb::PartSetHeader>,
}

impl Block {
    /// What an encoded block says of its witnesses, before anything in it is checked.
    pub fn claimed_witnesses(bytes: &[u8]) -> Option<PartSetHeader> {
        let commitment = Commitment::decode(bytes).ok()?;
        commitment.header.as_ref().map(PartSetHeader::from_proto)
    }

    /// Checks that the block commits to witnesses exactly when a transaction needs one.
    pub fn check_witness_commitment(&self, params: &ConsensusParams) -> Result<(), ConsensusError> {
        if !params.commits_to_all() {
            return Ok(());
        }
        check_commitment(self.witnesses.as_ref(), params)?;
        let needs_witnesses = self
            .transactions
            .iter()
            .any(|transaction| is_envelope(transaction));
        match needs_witnesses == self.witnesses.is_some() {
            true => Ok(()),
            false => Err(refused("a block without the commitment it needs")),
        }
    }

    /// Reads the witnesses of the block from their complete parts, and checks that they are those
    /// the block commits to and those its transactions need.
    pub fn read_witnesses(
        &self,
        parts: &PartSet,
        params: &ConsensusParams,
    ) -> Result<Vec<Vec<u8>>, ConsensusError> {
        if self.witnesses.as_ref() != Some(parts.header()) {
            return Err(refused("they are another block's"));
        }
        if !(0..parts.header().total as usize).all(|index| parts.is_cut_evenly(index)) {
            return Err(refused("their cut"));
        }
        let bytes = parts.bytes().ok_or(refused("a part is missing"))?;
        if bytes.len() as i64 > params.max_witness_bytes {
            return Err(refused("too many bytes"));
        }
        let witnesses = decode(&bytes, self.transactions.len())?;
        if witnesses.len() != self.transactions.len() {
            return Err(refused("their number is not that of the transactions"));
        }
        for (transaction, witness) in self.transactions.iter().zip(&witnesses) {
            check_witness(transaction, witness)?;
        }
        match witnesses.iter().any(|witness| !witness.is_empty()) {
            true => Ok(witnesses),
            false => Err(refused("there are none")),
        }
    }
}
