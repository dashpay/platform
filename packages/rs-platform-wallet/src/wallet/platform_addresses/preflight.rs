//! What a refusal means to the preflight of a transfer or withdrawal from Platform addresses.

use dash_sdk::dapi_client::CanRetry;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;

use crate::PlatformWalletError;

impl PlatformWalletError {
    /// Whether this error, as the end of a preflight of a transfer or withdrawal from Platform
    /// addresses, is an answer about the spend as asked ("it cannot be made", "it cannot be
    /// confirmed now") and not a failure of the preflight.
    ///
    /// Answers:
    /// - the planner's own refusals: only dust, only the recipients funded, no room for the fee,
    ///   an amount out of range, nothing funded;
    /// - a pending operation that holds one of the inputs: the spend would be refused before it
    ///   is signed until that operation settles;
    /// - a plan the protocol's structure rules refuse for an amount below a minimum or for too
    ///   many addresses;
    /// - an SDK error a retry can clear ([`CanRetry::can_retry`]): the balances could not be read
    ///   now.
    ///
    /// Everything else is a failure, an address type the network does not credit included: the
    /// host needs its consensus code to say so.
    pub fn is_address_preflight_answer(&self) -> bool {
        match self {
            Self::OnlyDustInputs { .. }
            | Self::OnlyOutputAddressesFunded { .. }
            | Self::AddressOperation(_)
            | Self::WithdrawalAmountOutOfRange { .. }
            | Self::PendingOperationInProgress { .. } => true,
            Self::Sdk(error) => error.can_retry(),
            Self::RefusedBeforeDispatch { source } => matches!(
                source.consensus_error(),
                Some(ConsensusError::BasicError(
                    BasicError::InputBelowMinimumError(_)
                        | BasicError::OutputBelowMinimumError(_)
                        | BasicError::TransitionOverMaxInputsError(_)
                        | BasicError::TransitionOverMaxOutputsError(_)
                ))
            ),
            _ => false,
        }
    }
}
