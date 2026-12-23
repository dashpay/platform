use dpp::consensus::basic::decode::SerializedObjectParsingError;
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::consensus::ConsensusError;
use dpp::state_transition::errors::StateTransitionError;
use dpp::ProtocolError;

/// CheckTx and block execution must report the same refusal for a transaction
/// decoded with its witness. An inactive transition decoded successfully, so
/// report the missed boundary just as the legacy transaction decoder does.
pub(in crate::execution) fn pair_decode_error(error: ProtocolError) -> ConsensusError {
    match error {
        ProtocolError::ConsensusError(error) => *error,
        ProtocolError::StateTransitionError(
            StateTransitionError::StateTransitionIsNotActiveError {
                state_transition_type,
                current_protocol_version,
                active_version_range,
            },
        ) => {
            let boundary = if current_protocol_version > *active_version_range.end() {
                *active_version_range.end()
            } else {
                *active_version_range.start()
            };
            StateTransitionNotActiveError::new(
                state_transition_type,
                current_protocol_version,
                boundary,
            )
            .into()
        }
        error => SerializedObjectParsingError::new(error.to_string()).into(),
    }
}
