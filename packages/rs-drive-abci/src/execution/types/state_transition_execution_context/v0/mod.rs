use crate::execution::types::contract_work::ContractWork;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::signing_key_bounds::SigningKeyBounds;
use crate::execution::types::signing_key_limits::SigningKeyLimits;

use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::Credits;

/// The V0 struct of the state transition execution context
#[derive(Debug, Clone, Default)]
pub struct StateTransitionExecutionContextV0 {
    // Are we executing the state transition in a dry run
    // Dry run is execution on check tx
    /// Are we in a dry run?
    pub dry_run: bool,
    /// Wire lengths used to price both successful and refused transitions.
    pub archive_bytes: ArchiveBytes,
    /// The execution operations
    pub operations: Vec<ValidationOperation>,
    /// The usage limits of the key that signed the state transition, when it has any. Set by
    /// identity signature validation from protocol version 14.
    pub signing_key_limits: Option<SigningKeyLimits>,
    /// What the transition has been charged so far for matching the texts of its documents
    /// against patterns, which one transition is held to a limit for. The context of an item
    /// of a batch starts at what the items before it were charged. The charge itself is
    /// among `operations`. Zero before protocol version 16.
    pub pattern_match_fee: Credits,
    /// The contract bounds of the key that signed the call of a contract, when it has any. Set by
    /// identity signature validation from protocol version 17.
    pub signing_key_bounds: Option<SigningKeyBounds>,
    /// What the block has had contracts do, which the code this state transition runs adds to
    /// (protocol version 17).
    pub contract_work: ContractWork,
    /// The most processing the operations may cost, when code does what the context is for and pays
    /// from what its call has left (protocol version 17).
    pub fee_limit: Option<Credits>,
}
