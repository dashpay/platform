mod add_missing_non_unique_key_hash_references;
mod estimation_costs;
mod insert_non_unique_public_key_hash_reference_to_identity;
mod insert_reference_to_non_unique_key;
mod insert_reference_to_unique_key;
mod insert_unique_public_key_hash_reference_to_identity;

pub use add_missing_non_unique_key_hash_references::AddedKeyHashReferences;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation::FunctionOperation;
use crate::fees::op::{FunctionOp, HashFunction, LowLevelDriveOperation};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::IdentityPublicKey;

impl Drive {
    /// The operation that pays for hashing `identity_key` to the 20 bytes it is found by, by
    /// the bytes hashed, or `None` for a key whose data is that hash already
    /// (`KeyType::public_key_hash_is_computed`).
    ///
    /// The one rule of protocol version 16 for what a key pays for its hash, shared by the
    /// two methods that write a key's reference: `insert_reference_to_unique_key` 1 and
    /// `insert_reference_to_non_unique_key` 1. Both call it after their generation 0 took the
    /// key's hash, which refuses data that is not the size of its key type, so the length is
    /// that of a key and fits. A later protocol version that charges a key differently adds a
    /// generation to those methods with its own rule; it does not change this one, which
    /// protocol version 16 keeps.
    fn key_hash_fee_operation(
        identity_key: &IdentityPublicKey,
    ) -> Result<Option<LowLevelDriveOperation>, Error> {
        if !identity_key.key_type().public_key_hash_is_computed() {
            return Ok(None);
        }
        let hashed_bytes = u16::try_from(identity_key.data().len()).map_err(|_| {
            Error::Drive(DriveError::CorruptedCodeExecution(
                "key data hashed for its reference is longer than a key",
            ))
        })?;
        Ok(Some(FunctionOperation(FunctionOp::new_with_byte_count(
            HashFunction::Sha256RipeMD160,
            hashed_bytes,
        ))))
    }
}
