use crate::execution::types::execution_operation::ValidationOperation;
use dpp::fee::Credits;

/// What check tx reserves, on top of a transition's estimated fee, for work a block bills where
/// check tx validated no state, in two parts. Fee validation holds the payer to both; check tx
/// counts only `billed` in the gas it reports the transition as wanting, which Tenderdash
/// fills a block's gas with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::execution) struct CheckTxReservation {
    /// Work a block bills whenever it accepts the transition. This includes guaranteed
    /// identity and key reads, lookup key hashes and deletes of consumed documents, a
    /// `chooseFirst` check's own hashes, erase refund work and the transfer recipient read.
    pub(in crate::execution) billed: Vec<ValidationOperation>,
    /// Allowances and estimates for work that depends on state. These cover a create's by-id
    /// read or index probes, document and token queries, contract fetches, identity reads,
    /// hashes and deletes an expression may skip, and the `chooseFirst` scan and its hashes.
    pub(in crate::execution) bounds: Vec<ValidationOperation>,
    /// For a batch a gas sponsor is asked to pay, a bound on the reads a block may bill that
    /// neither part covers. It is not reserved: only whether the signer could pay for a refusal
    /// is judged by it (`validate_state_unless_signer_covers_a_refusal`).
    pub(in crate::execution) unreserved_reads: Option<Credits>,
    /// The same bound for any batch, whoever pays for it. Only whoever orders blocks looks at it.
    pub(in crate::execution) state_reads: Credits,
}

impl CheckTxReservation {
    /// Adds `other`'s operations to this reservation's.
    pub(in crate::execution) fn extend(&mut self, other: CheckTxReservation) {
        self.billed.extend(other.billed);
        self.bounds.extend(other.bounds);
        self.unreserved_reads = match (self.unreserved_reads, other.unreserved_reads) {
            (Some(ours), Some(theirs)) => Some(ours.saturating_add(theirs)),
            (ours, theirs) => ours.or(theirs),
        };
        self.state_reads = self.state_reads.saturating_add(other.state_reads);
    }

    /// Every operation reserved, billed ones first.
    pub(in crate::execution) fn into_operations(self) -> Vec<ValidationOperation> {
        let mut operations = self.billed;
        operations.extend(self.bounds);
        operations
    }
}
