use crate::error::Error;
use serde_json::Value;

// Document-type name and property constants live in `crate::v1::document_types`;
// v4 is v3 with two changes: the Platform address a profile publishes is a
// post-quantum one, and `privateContactRequestV2` is a new private type.
//
// From protocol version 16 no state transition credits a `P2pkh` or a `P2sh`
// Platform address, the two types v3's `platformPaymentAddress` holds, so a v3
// profile can only publish a Platform address nobody can pay.
//
// - `postQuantumPlatformPaymentAddress` is a new property, last in position: 33
//   bytes, the storage form of a `P2pqkh` (type byte 0x02) or a `P2pqsh` (0x03)
//   address, the type byte then the 32-byte tagged hash. The
//   `postQuantumPlatformPaymentAddressType` rule holds its type byte to 2 or 3 when
//   the profile carries it; a byte left out reads as 0, which is neither, so the
//   rule tests for the property first.
// - `platformPaymentAddress` keeps its name, its position and its 21 bytes, so the
//   profiles stored under v2 and v3 read back as they were written, and a client
//   built with v4 reads and writes the profiles of a network still at v3 as before.
//   The `platformPaymentAddressKept` rule replaces v3's type byte rule: a replace
//   keeps the address the stored profile holds, byte for byte, or leaves it out. A
//   create, which has no stored profile, cannot carry one, and a replace cannot
//   add or change one. An address kept this way has the type byte v3 held it to.
//
// `privateContactRequestV2`: a contact request nobody else can see, keyed by a key
// exchange between the two identities (version 2 of the private document envelope),
// 784-byte entries in 256 buckets. Its plaintext carries the 16 script tree roots of
// Core post-quantum addresses the recipient pays the sender to, in place of
// `privateContactRequest`'s extended public key. 784 bytes is the largest valid
// request exactly, every optional field at its longest, plus the envelope's 51.
//
// `contactRequest` and `privateContactRequest` are as v3 has them, to the byte, and
// both still take new requests. They are the only contact requests that carry a key
// Core can pay while Core has no post-quantum addresses: a `privateContactRequestV2`
// carries only the 16 roots, which Core does not pay yet. Both exchange keys over
// secp256k1 alone, and a public `contactRequest` names both identities on chain, so
// a later version of this contract is expected to close them to new requests
// (`creationRestrictionMode` 2) once Core pays the roots.
//
// `corePaymentAddress` and `shieldedAddress` are as v3 has them, and so is every
// other document type.

pub fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!("../../schema/v4/dashpay.schema.json"))
        .map_err(Error::InvalidSchemaJson)
}
