use std::collections::BTreeSet;
use std::fmt;

/// How the transactions of a block run that a quorum ordered before. Nothing here follows from
/// this node's settings: what is left out follows from the order, the state and `without` alone,
/// unless the run is told to end.
#[derive(Clone, Copy)]
pub struct OrderedRun<'a> {
    /// The transactions to leave out, by their places in the order.
    pub without: &'a BTreeSet<usize>,
    /// What to do before the transaction at a place. It is asked once more after the last one, with
    /// the number of all, unless all of them stay out.
    pub next: &'a (dyn Fn(usize) -> NextTransaction + 'a),
}

/// What an ordered run does before its next transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextTransaction {
    /// It runs the transaction.
    Run,
    /// It leaves out this one and all after it.
    Finish,
    /// It ends without a result.
    Stop,
}

/// Why an ordered run ended without a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderedRunEnd {
    /// It was told to.
    Stopped,
    /// Something around this node failed at the transaction at this place, such as Dash Core or
    /// the disk. Other nodes may get through.
    Failed(usize),
}

impl fmt::Display for OrderedRunEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => write!(f, "it was called off"),
            Self::Failed(place) => write!(f, "transaction {place} could not be run here"),
        }
    }
}
