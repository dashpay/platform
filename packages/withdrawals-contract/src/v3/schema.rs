use crate::error::Error;
use serde_json::Value;

pub(crate) fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!("../../schema/v3/withdrawals-documents.json"))
        .map_err(Error::InvalidSchemaJson)
}
