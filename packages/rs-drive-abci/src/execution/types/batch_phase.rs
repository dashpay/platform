use crate::platform_types::block_proposal::BlockTransactions;

/// The block caller determines whether a split transaction needs authorization.
/// Witness slices follow the order of the block's transactions, including empty
/// entries for legacy transactions.
#[derive(Clone, Copy)]
pub enum BatchPhase<'a> {
    /// Build a proposal, authorizing every split witness.
    PrepareProposal(&'a [Vec<u8>]),
    /// Validate a proposal including witnesses.
    ProcessProposal(&'a [Vec<u8>]),
    /// Validate a proposal whose witnesses the protocol omitted.
    ProcessProposalWithoutWitnesses,
    /// Replay a decided block, even when witnesses are still available.
    FinalizeBlock(&'a [Vec<u8>]),
}

impl<'a> BatchPhase<'a> {
    pub(crate) fn from_block(block: BlockTransactions<'a>, proposing: bool) -> Self {
        match (proposing, block.witnesses) {
            (true, entries) => Self::PrepareProposal(entries.unwrap_or_default()),
            (false, Some(entries)) => Self::ProcessProposal(entries),
            (false, None) => Self::ProcessProposalWithoutWitnesses,
        }
    }

    #[cfg(test)]
    pub(crate) fn block(self, txs: &'a [Vec<u8>]) -> BlockTransactions<'a> {
        BlockTransactions {
            txs,
            witnesses: match self {
                Self::PrepareProposal(entries) | Self::ProcessProposal(entries) => Some(entries),
                Self::ProcessProposalWithoutWitnesses | Self::FinalizeBlock(_) => None,
            },
            budget: usize::MAX,
            header: None,
        }
    }

    pub(crate) fn proposing(self) -> bool {
        matches!(self, Self::PrepareProposal(_))
    }

    pub(crate) fn authorizes(self) -> bool {
        matches!(self, Self::PrepareProposal(_) | Self::ProcessProposal(_))
    }

    pub(crate) fn witness(self, index: usize) -> Option<Vec<u8>> {
        match self {
            Self::PrepareProposal(witnesses) | Self::ProcessProposal(witnesses) => witnesses
                .get(index)
                .filter(|bytes| !bytes.is_empty())
                .cloned(),
            Self::ProcessProposalWithoutWitnesses | Self::FinalizeBlock(_) => None,
        }
    }
}

/// A boolean selects a legacy proposal phase. Missing witnesses never
/// implicitly select a phase that can skip authorization.
impl From<bool> for BatchPhase<'_> {
    fn from(proposing: bool) -> Self {
        if proposing {
            Self::PrepareProposal(&[])
        } else {
            Self::ProcessProposal(&[])
        }
    }
}
