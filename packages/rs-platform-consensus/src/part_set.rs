use std::sync::Arc;

use crate::bits::BitArray;
use crate::merkle;
use crate::proto::types as pb;
use crate::{ConsensusError, PartSetHeader, BLOCK_PART_SIZE};

/// One part of a block's bytes, with the proof that it belongs to the block.
#[derive(Debug, Clone, PartialEq)]
pub struct Part(pb::Part);

impl Part {
    /// Checks the form of a part.
    pub fn from_proto(part: pb::Part) -> Result<Self, ConsensusError> {
        let malformed = |reason| ConsensusError::malformed("block part", reason);
        if part.bytes.len() > BLOCK_PART_SIZE {
            return Err(malformed("too many bytes"));
        }
        let proof = part.proof.as_ref().ok_or_else(|| malformed("no proof"))?;
        merkle::check_proof(proof)?;
        if i64::from(part.index) != proof.index {
            return Err(malformed("the proof is for another part"));
        }
        Ok(Self(part))
    }

    /// The part as messages hold it.
    pub fn to_proto(&self) -> &pb::Part {
        &self.0
    }

    /// The position of the part in the block.
    pub fn index(&self) -> u32 {
        self.0.index
    }
}

/// The parts of a block's bytes, as they arrive.
#[derive(Debug, Clone, PartialEq)]
pub struct PartSet {
    header: PartSetHeader,
    parts: Vec<Option<Arc<Part>>>,
    present: BitArray,
    count: u32,
    byte_size: i64,
}

impl PartSet {
    /// An empty set that collects the parts of one block.
    pub fn from_header(header: PartSetHeader) -> Self {
        let total = header.total as usize;
        Self {
            header,
            parts: vec![None; total],
            present: BitArray::new(total),
            count: 0,
            byte_size: 0,
        }
    }

    /// The complete set for a block's bytes.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let chunks: Vec<&[u8]> = bytes.chunks(BLOCK_PART_SIZE).collect();
        let (root, proofs) = merkle::proofs(&chunks);
        let mut set = Self::from_header(PartSetHeader {
            total: chunks.len() as u32,
            hash: root.to_vec(),
        });
        for (index, (chunk, proof)) in chunks.iter().zip(proofs).enumerate() {
            set.insert(Arc::new(Part(pb::Part {
                index: index as u32,
                bytes: chunk.to_vec(),
                proof: Some(proof),
            })));
        }
        set
    }

    fn insert(&mut self, part: Arc<Part>) {
        let index = part.0.index as usize;
        self.byte_size += part.0.bytes.len() as i64;
        self.count += 1;
        self.present.set(index, true);
        self.parts[index] = Some(part);
    }

    /// Whether a part is one of the set that is still missing.
    pub fn lacks(&self, part: &Part) -> Result<bool, ConsensusError> {
        let refused = |reason| ConsensusError::Refused("block part", reason);
        let Some(slot) = self.parts.get(part.0.index as usize) else {
            return Err(refused("an index beyond the last part"));
        };
        let Some(proof) = &part.0.proof else {
            return Err(refused("no proof"));
        };
        if i64::from(part.0.index) != proof.index {
            return Err(refused("the proof is for another part"));
        }
        if slot.is_some() {
            return Ok(false);
        }
        if !merkle::verify_proof(proof, &self.header.hash, &part.0.bytes) {
            return Err(refused("the proof does not verify"));
        }
        Ok(true)
    }

    /// Adds a part, and says whether it was missing.
    pub fn add(&mut self, part: Arc<Part>) -> Result<bool, ConsensusError> {
        let is_missing = self.lacks(&part)?;
        if is_missing {
            self.insert(part);
        }
        Ok(is_missing)
    }

    /// What the parts are proven against.
    pub fn header(&self) -> &PartSetHeader {
        &self.header
    }

    /// Whether every part is there.
    pub fn is_complete(&self) -> bool {
        self.count == self.header.total
    }

    /// The number of parts that are there.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// The bytes in the parts that are there.
    pub fn byte_size(&self) -> i64 {
        self.byte_size
    }

    /// Which parts are there.
    pub fn present(&self) -> &BitArray {
        &self.present
    }

    /// One part, when it is there.
    pub fn get(&self, index: usize) -> Option<&Arc<Part>> {
        self.parts.get(index)?.as_ref()
    }

    /// The block's bytes, when every part is there.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        self.is_complete().then(|| {
            let parts = self.parts.iter().flatten();
            let parts: Vec<_> = parts.map(|part| part.0.bytes.as_slice()).collect();
            parts.concat()
        })
    }
}
