use super::OrderedRun;
use dpp::state_transition::split_form::ENVELOPE_MARKER;
use prost::length_delimiter_len;
use tenderdash_abci::proto::types::PartSetHeader;

/// Tenderdash cuts the canonical WitnessData encoding into fixed-size parts.
pub(crate) const WITNESS_PART_BYTES: usize = 65_536;

/// Transactions in block order, with the authorization data supplied by Tenderdash.
/// An absent witness list is reserved for committed replay. An empty slice
/// represents a live proposal without a sidecar.
#[derive(Clone, Copy)]
pub struct BlockTransactions<'a> {
    pub(crate) txs: &'a [Vec<u8>],
    pub(crate) witnesses: Option<&'a [Vec<u8>]>,
    pub(crate) header: Option<&'a PartSetHeader>,
    pub(crate) budget: usize,
    /// How to run them, when a quorum ordered them before.
    pub(crate) ordered: Option<OrderedRun<'a>>,
}

impl<'a, T: AsRef<[Vec<u8>]> + ?Sized> From<&'a T> for BlockTransactions<'a> {
    fn from(txs: &'a T) -> Self {
        Self {
            txs: txs.as_ref(),
            witnesses: Some(&[]),
            header: None,
            budget: 0,
            ordered: None,
        }
    }
}

/// One occurrence of the length-delimited field 1, including an empty entry.
pub(crate) fn witness_entry_size(witness: &[u8]) -> usize {
    1 + length_delimiter_len(witness.len()) + witness.len()
}

impl BlockTransactions<'_> {
    pub(crate) fn has_envelope(&self) -> bool {
        self.txs
            .iter()
            .any(|tx| tx.first() == Some(&ENVELOPE_MARKER))
    }

    /// Tenderdash verifies the part proofs and their root. Check the shape
    /// Drive sees, including the committed part count on a pruned block.
    pub(crate) fn valid_sidecar(&self, limit: usize) -> bool {
        if !self.has_envelope() {
            return self.header.is_none()
                && self.witnesses.is_none_or(|entries| {
                    entries.is_empty()
                        || (entries.len() == self.txs.len() && entries.iter().all(Vec::is_empty))
                });
        }
        let Some(header) = self.header else {
            return false;
        };
        let parts = header.total as usize;
        if header.hash.len() != 32 || parts == 0 || parts > limit.div_ceil(WITNESS_PART_BYTES) {
            return false;
        }
        let Some(entries) = self.witnesses else {
            return true;
        };
        if entries.len() != self.txs.len() {
            return false;
        }
        let mut size = 0usize;
        for (tx, witness) in self.txs.iter().zip(entries) {
            if (tx.first() == Some(&ENVELOPE_MARKER)) == witness.is_empty() {
                return false;
            }
            size = size.saturating_add(witness_entry_size(witness));
            if size > limit {
                return false;
            }
        }
        parts == size.div_ceil(WITNESS_PART_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;
    use tenderdash_abci::proto::types::WitnessData;

    #[test]
    fn should_run_block_proposal_with_the_exact_protobuf_budget_and_part_count() {
        for len in [
            1,
            127,
            128,
            16_383,
            16_384,
            WITNESS_PART_BYTES - 6,
            WITNESS_PART_BYTES - 5,
        ] {
            let data = WitnessData {
                witnesses: vec![vec![], vec![1; len]],
            };
            let size = data.encoded_len();
            assert_eq!(
                size,
                data.witnesses
                    .iter()
                    .map(|w| witness_entry_size(w))
                    .sum::<usize>()
            );
            let header = PartSetHeader {
                total: size.div_ceil(WITNESS_PART_BYTES) as u32,
                hash: vec![1; 32],
            };
            let block = BlockTransactions {
                txs: &[vec![1], vec![ENVELOPE_MARKER]],
                witnesses: Some(&data.witnesses),
                header: Some(&header),
                budget: size,
                ordered: None,
            };
            assert!(block.valid_sidecar(size));
            assert!(!block.valid_sidecar(size - 1));
            let wrong = PartSetHeader {
                total: header.total + 1,
                ..header.clone()
            };
            assert!(!BlockTransactions {
                header: Some(&wrong),
                ..block
            }
            .valid_sidecar(size + WITNESS_PART_BYTES));
        }
    }
}
