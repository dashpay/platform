use crate::error::Error;
use serde_json::Value;

// Document-type name and property constants live in `crate::v1::document_types`;
// v4 is v3 with two changes. In `profile`, the Platform address a profile publishes
// is a post-quantum one. `contactRequestV2` is a new document type, the hybrid
// contact request, whose encrypted properties are under a key from an ML-KEM-768
// and ECDH P-384 key encapsulation in place of the secp256k1 key exchange.
//
// `profile`:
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
// `corePaymentAddress` and `shieldedAddress` are as v3 has them.
//
// `contactRequestV2`:
//
// - It has every property of `contactRequest`, with the same name, position, size
//   and whether it is required, the same four indices and the same key bounds, and
//   two more required properties, the last two in position: `kemCiphertext`, of
//   exactly 1,137 bytes, and `senderRecovery`, of exactly 60.
// - `kemCiphertext` is the ciphertext of the key encapsulation to the recipient's
//   `ML_KEM_768_ECDH_P384` key (the ML-KEM-768 ciphertext, then the compressed
//   ephemeral P-384 point). `senderRecovery` is the encapsulated secret encrypted to
//   the sender (a 12-byte nonce, the 32-byte secret, a 16-byte tag), so a wallet
//   restored from its seed reads the requests it sent.
// - The three encrypted properties hold AES-256-CBC ciphertext as in
//   `contactRequest`, a 16-byte IV and whole blocks, under the request key. They
//   declare no `encryptedFor`: the keyword's one scheme is the secp256k1 exchange,
//   which is not how these bytes were made. Consensus therefore checks their sizes
//   and not that a size is an IV and whole blocks.
// - `senderKeyIndex` and `recipientKeyIndex` name `ML_KEM_768_ECDH_P384` keys. An
//   identity binds such a key to this document type, as it binds a secp256k1 key to
//   `contactRequest`.
// - Consensus checks the sizes and that both new properties are present, and
//   nothing else: like every ciphertext, whether the bytes are a ciphertext for the
//   key `recipientKeyIndex` names is not verifiable on chain.
// - The unique index is this type's own, so a request of this type to a contact
//   does not collide with a `contactRequest` to the same contact.
//
// `contactRequest` is closed to new documents (`creationRestrictionMode` 2): from
// the protocol version that selects v4, a contact request is a `contactRequestV2`.
// The type stays in the contract with everything else v3 gives it, so a request
// stored under any version reads back as it was written and stays queryable.
//
// Every other document type is as v3 has it.

pub fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!("../../schema/v4/dashpay.schema.json"))
        .map_err(Error::InvalidSchemaJson)
}
