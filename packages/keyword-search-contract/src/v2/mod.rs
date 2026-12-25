use crate::Error;
use serde_json::Value;

// Document type names live in `crate::v1::document_types`; v2 is v1 with one change to each of
// the three types: `canBeDeleted` is `"onlyWhenConsumed"`, where v1 says `false`.
//
// The documents of this contract are search entries of other contracts. An update of a contract
// deletes the entries of what the contract no longer lists, through Drive and whatever the type
// says about deletes. v1's `false` promises that a document never leaves state, so contracts
// could refer to an entry as a `permanentDocument`, which must never point at nothing.
//
// `"onlyWhenConsumed"` is the value that says what holds here: the owner of a document can not
// delete it, and it may leave state. A reference to an entry is then a `deletableDocument` one.
// No document type of this contract declares a `consume`, and one can only be declared inside
// the contract, so nobody but the platform deletes an entry. `true` would let owners do it.
//
// Properties, positions, indices and everything else are as v1 has them, so the documents
// written under v1 read back unchanged, and both versions write the same bytes.

pub fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!(
        "../../schema/v2/keyword-search-contract-documents.json"
    ))
    .map_err(Error::InvalidSchemaJson)
}
