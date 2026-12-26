mod common_fields;

pub mod contract_fee_claim_transition;
pub mod contract_user_moderation_transition;
pub mod data_contract_create_transition;
pub mod data_contract_update_transition;
pub mod smart_contract_transition;
mod stored_contract_format;

use crate::data_contract::document_type::definition::encodes_to;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::ProtocolError;
use bincode::Encode;

#[cfg(all(test, feature = "validation", feature = "json-conversion"))]
mod carried_format_tests;

/// Refuses `transition`, a contract create or update carrying `carried` (or a `StateTransition`
/// holding one), when `carried` is format version 3 and `read`, the bytes it was decoded from
/// and nothing after them, are not the bytes it encodes to: the platform bincode configuration
/// reads an integer from a longer form than the one it writes, which the definitions of format
/// version 3 are never read from, so such a transition has one form and one id. A transition
/// carrying any other format is passed as decoded, as it always was. Compared without encoding
/// the transition a second time into memory.
pub(crate) fn ensure_carried_definitions_in_one_form<T: Encode>(
    transition: &T,
    carried: Option<&DataContractInSerializationFormat>,
    read: &[u8],
) -> Result<(), ProtocolError> {
    if !matches!(carried, Some(DataContractInSerializationFormat::V3(_)))
        || encodes_to(transition, read)
    {
        return Ok(());
    }
    Err(ProtocolError::PlatformDeserializationError(
        "unable to deserialize StateTransition: a contract transition carrying typed \
         definitions is not in the one form it is written in"
            .to_string(),
    ))
}
