use crate::proto::libs::bits as pb;
use crate::ConsensusError;

/// Which of a fixed number of votes or block parts are there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BitArray {
    size: usize,
    words: Vec<u64>,
}

impl BitArray {
    /// An array of `size` cleared bits.
    pub fn new(size: usize) -> Self {
        Self {
            size,
            words: vec![0; size.div_ceil(64)],
        }
    }

    /// The number of bits.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Whether a bit is set. One beyond the end is not.
    pub fn get(&self, index: usize) -> bool {
        index < self.size && self.words[index / 64] >> (index % 64) & 1 == 1
    }

    /// Sets or clears a bit. One beyond the end is left alone.
    pub fn set(&mut self, index: usize, value: bool) {
        if index >= self.size {
            return;
        }
        let bit = 1 << (index % 64);
        if value {
            self.words[index / 64] |= bit;
        } else {
            self.words[index / 64] &= !bit;
        }
    }

    /// Whether no bit is set.
    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|word| *word == 0)
    }

    /// The positions of the set bits.
    pub fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.size).filter(|index| self.get(*index))
    }

    /// The array as messages hold it.
    pub fn to_proto(&self) -> pb::BitArray {
        pb::BitArray {
            bits: self.size as i64,
            elems: self.words.clone(),
        }
    }

    /// Reads an array, refusing one whose length does not match its words.
    pub fn from_proto(bits: &pb::BitArray) -> Result<Self, ConsensusError> {
        let size = usize::try_from(bits.bits)
            .map_err(|_| ConsensusError::malformed("bit array", "a negative size"))?;
        if bits.elems.len() != size.div_ceil(64) {
            return Err(ConsensusError::malformed(
                "bit array",
                "the size does not match the content",
            ));
        }
        Ok(Self {
            size,
            words: bits.elems.clone(),
        })
    }
}
