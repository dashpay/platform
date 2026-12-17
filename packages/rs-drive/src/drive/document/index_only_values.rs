use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::document::property_names::CREATED_AT;
use dpp::document::{Document, DocumentV0};
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use std::collections::BTreeMap;

// Shared with proof verification so both paths hash exactly the stored values.
impl Drive {
    /// Reconstruct the document an indexOnly delete's entries were written
    /// from: the carried values plus the owner, with `$createdAt` moved
    /// from its system key in `data` back to the document's own field
    /// (where `get_raw_for_document_type` reads it).
    pub fn index_only_document_from_values(
        document_id: Identifier,
        owner_id: Identifier,
        mut data: BTreeMap<String, Value>,
    ) -> Result<Document, Error> {
        let created_at = data
            .remove(CREATED_AT)
            .map(|value| value.to_integer::<u64>())
            .transpose()
            .map_err(|_| {
                Error::Drive(DriveError::CorruptedCodeExecution(
                    "indexOnly values carried a non-integer $createdAt",
                ))
            })?;
        Ok(DocumentV0 {
            id: document_id,
            owner_id,
            properties: data,
            created_at,
            ..Default::default()
        }
        .into())
    }
}
