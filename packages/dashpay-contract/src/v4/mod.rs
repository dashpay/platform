use crate::error::Error;
use serde_json::Value;

// Document-type name and property constants live in `crate::v1::document_types`;
// v4 is v3 with two changes. In `profile`, the Platform address a profile publishes
// is a post-quantum one. In `contactRequest`, a request may be a hybrid one, whose
// encrypted properties are under a key from an ML-KEM-768 and ECDH P-384 key
// encapsulation in place of the secp256k1 key exchange.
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
// `contactRequest`:
//
// - `kemCiphertext` and `senderRecovery` are two new optional properties, the last
//   two in position, of exactly 1,137 and 60 bytes. `dependentRequired` holds them
//   together: a request carries both, a hybrid request, or neither, a classical one.
//   `kemCiphertext` is the ciphertext of the key encapsulation to the recipient's
//   `ML_KEM_768_ECDH_P384` key (the ML-KEM-768 ciphertext, then the compressed
//   ephemeral P-384 point). `senderRecovery` is the encapsulated secret encrypted to
//   the sender (a 12-byte nonce, the 32-byte secret, a 16-byte tag), so a wallet
//   restored from its seed reads the requests it sent.
// - Every property v3 has keeps its name, its position, its size and whether it is
//   required, so a request stored under v1, v2 or v3 reads back as it was written,
//   and a classical request is written as before.
// - The three encrypted properties keep their `encryptedFor` declaration. In a
//   hybrid request they hold AES-256-CBC ciphertext of the same shape, a 16-byte IV
//   and whole blocks, which is all the declaration has consensus check; their key is
//   the request key, not the secp256k1 exchange the declaration's scheme names, and
//   `senderKeyIndex` and `recipientKeyIndex` name `ML_KEM_768_ECDH_P384` keys.
//   `kemCiphertext` is what tells a reader which kind it holds.
// - Consensus checks the two sizes and that the two come together, and nothing
//   else: like every ciphertext, whether the bytes are a ciphertext for the key
//   `recipientKeyIndex` names is not verifiable on chain.
//
// Every other document type is as v3 has it.

pub fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!("../../schema/v4/dashpay.schema.json"))
        .map_err(Error::InvalidSchemaJson)
}
