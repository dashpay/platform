use thiserror::Error;

/// Why a guest did not return.
#[derive(Debug, Error)]
pub enum Stop {
    /// The guest failed. Every node sees the same failure.
    #[error("the contract failed: {0}")]
    Failure(#[from] Failure),
    /// The host refused a request. The host knows why.
    #[error("the host refused a request")]
    Refused(#[from] Refused),
    /// This node could not run the guest.
    #[error(transparent)]
    Fault(#[from] NodeFault),
}

/// How a guest failed.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum Failure {
    /// The computation budget is spent.
    #[error("the computation budget is spent")]
    OutOfUnits,
    /// The logical stack or the frames are used up.
    #[error("the stack is used up")]
    StackOverflow,
    /// A module needs more memory than is left to it.
    #[error("the memory is used up")]
    OutOfMemory,
    /// An instruction trapped.
    #[error("the code trapped")]
    Trapped,
    /// The code handed the host a range outside its memory.
    #[error("a range is outside the memory")]
    BadRange,
    /// The request is not one the host knows.
    #[error("the request is malformed")]
    BadRequest,
    /// Something exchanged with the host is longer than allowed.
    #[error("{0} is too long")]
    TooLong(&'static str),
    /// The code called a function its version does not let it call.
    #[error("module {module} has no function {export} for this caller")]
    UnknownFunction {
        /// The module.
        module: String,
        /// The function.
        export: String,
    },
    /// The contract ended the call with an error of its own.
    #[error("the contract rejected the call with code {code}: {message}")]
    Rejected {
        /// The contract's code.
        code: u32,
        /// Why, for people.
        message: String,
    },
}

/// The host refused a request. It keeps the reason.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("the host refused a request")]
pub struct Refused;

/// This node could not run a guest. Another node may be able to, so this is never the result
/// of a call.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("this node could not run a contract: {0}")]
pub struct NodeFault(pub String);

impl NodeFault {
    pub(crate) fn new(what: &str, error: impl std::fmt::Display) -> Self {
        Self(format!("{what}: {error:#}"))
    }
}
