use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use std::fmt;
use thiserror::Error;

/// Why a document type's `permissions` refuse an action.
///
/// Encoded by position in consensus errors: a new reason goes at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub enum DocumentActionRefusal {
    /// Rules grant the action, but none of them covers every top-level property the create sets
    /// or the replace changes, so no rule could permit it, whoever acts.
    FieldsNotGranted,
    /// No rule grants the action at all, or none that covers the change names the actor as a
    /// subject it holds with a `when` that holds.
    NotPermitted,
}

impl fmt::Display for DocumentActionRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DocumentActionRefusal::FieldsNotGranted => {
                "no rule granting it covers every property it writes"
            }
            DocumentActionRefusal::NotPermitted => "no rule granting it permits the actor",
        })
    }
}

/// A document type's `permissions` refuse a document action (protocol version 16): the
/// actor holds no rule granting it, or no rule covers what it writes. The decision may read
/// state (role memberships and totals), so the refusal is a state error, paid.
#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Eq,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error(
    "The {action} of document {document_id} of type \"{document_type_name}\" by {actor_id} is \
     not permitted: {reason}"
)]
#[platform_serialize(unversioned)]
pub struct DocumentActionNotPermittedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    document_id: Identifier,
    document_type_name: String,
    /// The action, as a rule spells it (`create`, `replace`, `update_price`, ...).
    action: String,
    /// The identity that signed the transition.
    actor_id: Identifier,
    reason: DocumentActionRefusal,
}

impl DocumentActionNotPermittedError {
    pub fn new(
        document_id: Identifier,
        document_type_name: String,
        action: String,
        actor_id: Identifier,
        reason: DocumentActionRefusal,
    ) -> Self {
        Self {
            document_id,
            document_type_name,
            action,
            actor_id,
            reason,
        }
    }

    pub fn document_id(&self) -> &Identifier {
        &self.document_id
    }

    pub fn document_type_name(&self) -> &str {
        &self.document_type_name
    }

    pub fn action(&self) -> &str {
        &self.action
    }

    pub fn actor_id(&self) -> &Identifier {
        &self.actor_id
    }

    pub fn reason(&self) -> DocumentActionRefusal {
        self.reason
    }
}

impl From<DocumentActionNotPermittedError> for ConsensusError {
    fn from(err: DocumentActionNotPermittedError) -> Self {
        Self::StateError(StateError::DocumentActionNotPermittedError(err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::codes::ErrorWithCode;
    use crate::serialization::{
        PlatformDeserializableUntrusted, PlatformSerializableWithPlatformVersion,
    };
    use platform_version::version::PlatformVersion;

    fn refusal(reason: DocumentActionRefusal) -> DocumentActionNotPermittedError {
        DocumentActionNotPermittedError::new(
            Identifier::from([1; 32]),
            "page".to_string(),
            "replace".to_string(),
            Identifier::from([2; 32]),
            reason,
        )
    }

    /// The refusal is a state error with its own code, appended to the document band, and
    /// round-trips through the consensus encoding with every field.
    #[test]
    fn should_encode_a_refusal_with_its_code_and_every_field() {
        for reason in [
            DocumentActionRefusal::FieldsNotGranted,
            DocumentActionRefusal::NotPermitted,
        ] {
            let error = ConsensusError::from(refusal(reason));
            assert_eq!(error.code(), 40156);
            let bytes = error
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .expect("the error encodes");
            let decoded =
                ConsensusError::deserialize_from_bytes_untrusted(&bytes).expect("it decodes");
            assert_eq!(decoded, error);
        }
    }

    /// The reasons are encoded by position: a new one is appended.
    #[test]
    fn should_encode_the_reasons_by_position() {
        let position = |reason: DocumentActionRefusal| {
            bincode::encode_to_vec(reason, bincode::config::standard()).expect("encodes")
        };
        assert_eq!(position(DocumentActionRefusal::FieldsNotGranted), [0]);
        assert_eq!(position(DocumentActionRefusal::NotPermitted), [1]);
    }

    #[test]
    fn should_name_the_action_the_document_the_actor_and_why() {
        assert_eq!(
            refusal(DocumentActionRefusal::FieldsNotGranted).to_string(),
            format!(
                "The replace of document {} of type \"page\" by {} is not permitted: no rule \
                 granting it covers every property it writes",
                Identifier::from([1; 32]),
                Identifier::from([2; 32])
            )
        );
    }
}
