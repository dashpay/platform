use dpp::{BlsModule, ProtocolError, PublicKeyValidationError};

/// The BLS module of the WASM bindings, which do not implement BLS: every call returns an
/// error, so a BLS key handed to a signing or checking export is refused with an error the
/// caller can read instead of a trap.
pub struct MockBLS {}

const BLS_NOT_IMPLEMENTED: &str = "BLS signatures are not implemented in wasm-dpp2";

impl BlsModule for MockBLS {
    fn validate_public_key(&self, _pk: &[u8]) -> Result<(), PublicKeyValidationError> {
        Err(PublicKeyValidationError::new(BLS_NOT_IMPLEMENTED))
    }

    fn verify_signature(
        &self,
        _signature: &[u8],
        _data: &[u8],
        _public_key: &[u8],
    ) -> Result<bool, ProtocolError> {
        Err(ProtocolError::NotSupported(BLS_NOT_IMPLEMENTED.to_string()))
    }

    fn private_key_to_public_key(&self, _private_key: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        Err(ProtocolError::NotSupported(BLS_NOT_IMPLEMENTED.to_string()))
    }

    fn sign(&self, _data: &[u8], _private_key: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        Err(ProtocolError::NotSupported(BLS_NOT_IMPLEMENTED.to_string()))
    }
}
