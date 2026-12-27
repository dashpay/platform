use wasm_bindgen::{JsError, JsValue};

use crate::errors::consensus::consensus_error::from_consensus_error;

pub fn from_protocol_error(protocol_error: dpp::ProtocolError) -> JsValue {
    match protocol_error {
        dpp::ProtocolError::ConsensusError(consensus_error) => {
            from_consensus_error(*consensus_error)
        }
        dpp::ProtocolError::Error(anyhow_error) => {
            format!("Non-protocol error: {}", anyhow_error).into()
        }
        // A contract a network would not register as it is held: an Error, so the caller
        // reads the way out (`rebuildAt`) from its message
        not_whole @ dpp::ProtocolError::DataContractNotWholeError(_) => {
            JsError::new(&not_whole.to_string()).into()
        }
        e => format!("ProtocolError conversion not implemented: {}", e).into(),
    }
}
