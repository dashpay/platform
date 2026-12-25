use dpp::consensus::basic::decode::SerializedObjectParsingError;
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::consensus::ConsensusError;
use dpp::state_transition::errors::StateTransitionError;
use dpp::ProtocolError;

/// Pair decoding treats every remaining failure as malformed input.
pub(in crate::execution) fn pair_decode_error(error: ProtocolError) -> ConsensusError {
    decode_consensus_error(error)
        .unwrap_or_else(|error| SerializedObjectParsingError::new(error.to_string()).into())
}

/// Map recognized refusals identically for legacy bytes and witness pairs.
/// The legacy decoder must still propagate unrecognized protocol errors.
pub(super) fn decode_consensus_error(
    error: ProtocolError,
) -> Result<ConsensusError, ProtocolError> {
    match error {
        ProtocolError::ConsensusError(error) => Ok(*error),
        ProtocolError::PlatformDeserializationError(message) => {
            Ok(SerializedObjectParsingError::new(message).into())
        }
        ProtocolError::MaxEncodedBytesReachedError { .. } => {
            Ok(SerializedObjectParsingError::new(error.to_string()).into())
        }
        ProtocolError::StateTransitionError(
            StateTransitionError::InvalidStateTransitionError { mut errors, .. },
        ) if !errors.is_empty() => Ok(errors.swap_remove(0)),
        ProtocolError::StateTransitionError(
            StateTransitionError::StateTransitionIsNotActiveError {
                state_transition_type,
                current_protocol_version,
                active_version_range,
            },
        ) => {
            // Report the first version that accepts a premature transition, or the
            // last version that accepted one that is no longer active.
            let boundary = if current_protocol_version > *active_version_range.end() {
                *active_version_range.end()
            } else {
                *active_version_range.start()
            };
            Ok(StateTransitionNotActiveError::new(
                state_transition_type,
                current_protocol_version,
                boundary,
            )
            .into())
        }
        other => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::platform_value::Value;

    #[test]
    fn should_report_the_missed_end_of_the_active_range() {
        for (current, boundary) in [(11, 12), (16, 15)] {
            let error = StateTransitionError::StateTransitionIsNotActiveError {
                state_transition_type: "transfer".into(),
                current_protocol_version: current,
                active_version_range: 12..=15,
            };
            assert_eq!(
                pair_decode_error(error.into()),
                StateTransitionNotActiveError::new("transfer", current, boundary).into()
            );
        }
    }

    #[test]
    fn should_use_the_legacy_parsing_message_without_a_protocol_prefix() {
        let message = "trailing bytes".to_string();
        assert_eq!(
            pair_decode_error(ProtocolError::PlatformDeserializationError(message.clone())),
            SerializedObjectParsingError::new(message).into()
        );
    }

    #[test]
    fn should_preserve_a_direct_or_first_nested_consensus_error() {
        let first: ConsensusError = StateTransitionNotActiveError::new("transfer", 11, 12).into();
        assert_eq!(
            pair_decode_error(ProtocolError::ConsensusError(Box::new(first.clone()))),
            first
        );
        let error = StateTransitionError::InvalidStateTransitionError {
            errors: vec![
                first.clone(),
                SerializedObjectParsingError::new("other".into()).into(),
            ],
            raw_state_transition: Value::Null,
        };
        assert_eq!(pair_decode_error(error.into()), first);
    }
}
