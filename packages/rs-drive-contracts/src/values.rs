//! Property values and documents, as guests and as Platform write them.

use dashvm::abi::value::{Document as GuestDocument, Properties, Value as GuestValue};
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::Value;
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::smart_contract::value::{from_contract_value, to_contract_value};
use std::collections::BTreeMap;

/// A value one side cannot hold.
const UNFIT: ContractRequestRefusal = ContractRequestRefusal::InvalidData;

/// A guest's value, as Platform holds it. Platform stores no infinite float and no NaN.
pub(crate) fn from_guest(value: GuestValue) -> Result<Value, ContractRequestRefusal> {
    if !is_finite(&value) {
        return Err(UNFIT);
    }
    Ok(from_contract_value(value))
}

fn is_finite(value: &GuestValue) -> bool {
    match value {
        GuestValue::F64(value) => value.is_finite(),
        GuestValue::Array(values) => values.iter().all(is_finite),
        GuestValue::Map(properties) => properties.values().all(is_finite),
        _ => true,
    }
}

/// A guest's properties, as Platform holds them.
pub(crate) fn properties_from_guest(
    properties: Properties,
) -> Result<BTreeMap<String, Value>, ContractRequestRefusal> {
    properties
        .0
        .into_iter()
        .map(|(key, value)| Ok((key, from_guest(value)?)))
        .collect()
}

/// A stored value, as a guest reads it.
pub(crate) fn to_guest(value: &Value) -> Result<GuestValue, ContractRequestRefusal> {
    to_contract_value(value).map_err(|_| UNFIT)
}

/// A document, as a guest reads it.
pub(crate) fn document_to_guest(
    document: &Document,
) -> Result<GuestDocument, ContractRequestRefusal> {
    Ok(GuestDocument {
        id: document.id().to_buffer(),
        owner_id: document.owner_id().to_buffer(),
        revision: document.revision(),
        created_at: document.created_at(),
        updated_at: document.updated_at(),
        properties: document
            .properties()
            .iter()
            .map(|(name, value)| Ok((name.clone(), to_guest(value)?)))
            .collect::<Result<_, _>>()?,
    })
}
