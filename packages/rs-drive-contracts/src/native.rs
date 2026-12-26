//! What a contract does natively goes through the rules every transaction goes by. The node
//! implements them, so this crate asks for them.

use crate::error::Error;
use dashvm::abi::host::StoragePayer;
use dpp::consensus::ConsensusError;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;

/// What the native rules let happen and what it cost, or why it did not. Finding out costs as much
/// either way.
pub struct Judged<T> {
    /// What happened.
    pub result: Result<T, Denied>,
    /// What it cost.
    pub fee: FeeResult,
}

/// Why something did not happen.
pub enum Denied {
    /// A rule refused it.
    Refused(Box<ConsensusError>),
    /// It costs more than the call has left.
    TooExpensive,
}

/// Tokens that change hands because a contract says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenMove {
    /// The token.
    pub token_id: Identifier,
    /// Who holds them: a contract's bucket, or the signer of the call.
    pub sender_id: Identifier,
    /// Who receives them.
    pub recipient_id: Identifier,
    /// How many.
    pub amount: u64,
}

/// The rules every transaction goes by, applied in the state the call has built so far.
pub trait NativeRules {
    /// Does one document or token action as `owner_id`, the contract. The storage of what it writes
    /// belongs to `storage_payer`, and its price is a part of the fee whoever that is. `entropy`
    /// names what the action leaves behind, and is never used twice. `left` is what the call has
    /// left for processing: an action may refer to many documents and contracts, and it reads no
    /// further once it costs more than that.
    fn act(
        &self,
        owner_id: Identifier,
        transition: BatchedTransition,
        storage_payer: StoragePayer,
        entropy: [u8; 32],
        left: Credits,
    ) -> Result<Judged<()>, Error>;

    /// Moves tokens the way a transfer does.
    fn move_tokens(&self, tokens: TokenMove, entropy: [u8; 32]) -> Result<Judged<()>, Error>;

    /// Whether an identity holds a role of a contract: `$contractOwner`, `@` and the name of a
    /// shared role, or `#` and the position of a group. `None` for a role it does not have. `left` is
    /// as for an action.
    fn holds_role(
        &self,
        contract: &DataContract,
        role: &str,
        identity_id: Identifier,
        left: Credits,
    ) -> Result<Judged<Option<bool>>, Error>;
}
