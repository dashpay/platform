//! Typed consensus refusal fields shared by SDK and wallet errors.

use dash_sdk::dpp::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
use dash_sdk::dpp::consensus::state::state_error::StateError;
use dash_sdk::dpp::consensus::ConsensusError;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use serde_json::{json, Value};
use std::ffi::CString;

/// The typed fields of a refusal, when it has a representation for hosts.
pub fn consensus_error_detail(error: &ConsensusError) -> Option<Value> {
    match error {
        ConsensusError::StateError(StateError::DocumentActionNotPermittedError(refusal)) => {
            let reason = match refusal.reason() {
                DocumentActionRefusal::FieldsNotGranted => "FieldsNotGranted",
                DocumentActionRefusal::NotPermitted => "NotPermitted",
            };
            Some(json!({
                "type": "documentActionNotPermitted",
                "documentId": refusal.document_id().to_string(Encoding::Base58),
                "documentTypeName": refusal.document_type_name(),
                "action": refusal.action(),
                "actorId": refusal.actor_id().to_string(Encoding::Base58),
                "reason": reason,
            }))
        }
        _ => None,
    }
}

/// JSON escapes embedded NULs before the detail crosses the C boundary.
pub fn consensus_error_detail_c_string(error: &ConsensusError) -> Option<CString> {
    CString::new(consensus_error_detail(error)?.to_string()).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dash_sdk::dpp::consensus::state::document::document_action_not_permitted_error::{
        DocumentActionNotPermittedError, DocumentActionRefusal,
    };
    use dash_sdk::dpp::prelude::Identifier;

    pub(crate) fn refusal(seed: u8, name: &str, reason: DocumentActionRefusal) -> ConsensusError {
        DocumentActionNotPermittedError::new(
            Identifier::new([seed; 32]),
            name.into(),
            "replace".into(),
            Identifier::new([seed + 1; 32]),
            reason,
        )
        .into()
    }

    #[test]
    fn should_write_every_field_of_a_permissions_refusal() {
        for (reason, text) in [
            (DocumentActionRefusal::FieldsNotGranted, "FieldsNotGranted"),
            (DocumentActionRefusal::NotPermitted, "NotPermitted"),
        ] {
            let error = refusal(0, "page", reason);
            let expected = json!({"type":"documentActionNotPermitted","documentId":"1".repeat(32),
                "documentTypeName":"page","action":"replace","actorId":"4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi","reason":text});
            assert_eq!(consensus_error_detail(&error), Some(expected.clone()));
            let detail = consensus_error_detail_c_string(&error).unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(detail.as_bytes()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn should_give_no_detail_for_another_consensus_error() {
        assert!(consensus_error_detail(&ConsensusError::DefaultError).is_none());
        assert!(consensus_error_detail_c_string(&ConsensusError::DefaultError).is_none());
    }

    #[test]
    fn should_keep_a_nul_in_a_type_name_inside_the_json() {
        let error = refusal(0, "pa\0ge", DocumentActionRefusal::NotPermitted);
        let detail = consensus_error_detail_c_string(&error).unwrap();
        let value: Value = serde_json::from_slice(detail.as_c_str().to_bytes()).unwrap();
        assert_eq!(value["documentTypeName"], "pa\0ge");
    }
}
