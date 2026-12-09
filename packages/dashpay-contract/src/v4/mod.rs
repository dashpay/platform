use crate::error::Error;
use serde_json::Value;

// Document-type name and property constants live in `crate::v1::document_types`;
// v4 is v3 with one change, to `profile`: the Platform address a profile publishes
// is a post-quantum one.
//
// From protocol version 16 no state transition credits a `P2pkh` or a `P2sh`
// Platform address, the two types v3's `platformPaymentAddress` holds, so a v3
// profile can only publish a Platform address nobody can pay.
//
// - `platformPaymentAddress` is 33 bytes, the storage form of a `P2pqkh` (type
//   byte 0x02) or a `P2pqsh` (0x03) address: the type byte, then the 32-byte
//   tagged hash. It is a new property, last in position. The
//   `platformPaymentAddressType` rule holds its type byte to 2 or 3 when the
//   profile carries it; a byte left out reads as 0, which is neither, so the rule
//   tests for the property first.
// - The property v2 and v3 name `platformPaymentAddress` keeps its position, 6,
//   and its 21 bytes, under the name `legacyPlatformPaymentAddress`. A document is
//   stored by position, and a byte array of one size without a length, so the
//   profiles stored under v2 and v3 read back as they were written, the address
//   under the new name. The `legacyPlatformPaymentAddressAbsent` rule refuses a
//   create or a replace that carries it: a stored one stays until its profile is
//   next replaced, and that replace has to leave it out.
//
// `corePaymentAddress` and `shieldedAddress` are as v3 has them, and so is every
// other document type.

pub fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!("../../schema/v4/dashpay.schema.json"))
        .map_err(Error::InvalidSchemaJson)
}
