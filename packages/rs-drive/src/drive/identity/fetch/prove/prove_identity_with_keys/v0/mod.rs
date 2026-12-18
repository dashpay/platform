use crate::drive::identity::key::selection::{IdentityKeySelection, IdentityLookup};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::version::PlatformVersion;
use grovedb::{PathQuery, TransactionArg};

/// How many times a lookup by key hash is proved again when the state changed between finding
/// the identity and proving it.
const MAX_ATTEMPTS: usize = 3;

impl Drive {
    /// Builds a read-only proof; no block-execution or stored-state behavior changes.
    pub(super) fn prove_identity_with_keys_v0(
        &self,
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        with_balance: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
        if let IdentityLookup::Id(identity_id) = lookup {
            let query = Self::identity_with_keys_query(
                identity_id,
                selection,
                with_balance,
                platform_version,
            )?;
            return self.grove_get_proved_path_query(
                &query,
                transaction,
                &mut drive_operations,
                &platform_version.drive,
            );
        }
        // The identity a key hash names is read first and proved second. Both must observe
        // one committed state, or the proof could select another identity than the one read.
        for _ in 0..MAX_ATTEMPTS {
            let root_before = self
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .value?;
            let result = self
                .identity_with_keys_by_public_key_hash_query_for_state(
                    lookup,
                    selection,
                    with_balance,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )
                .and_then(|query| {
                    self.grove_get_proved_path_query(
                        &query,
                        transaction,
                        &mut drive_operations,
                        &platform_version.drive,
                    )
                });
            let root_after = match self
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .value
            {
                Ok(root) => root,
                // A failed attempt has no proof to discard; keep its own fault.
                Err(error) => return result.and_then(|_| Err(error.into())),
            };
            if root_before != root_after && result.is_ok() {
                continue;
            }
            return result;
        }
        Err(Error::Drive(DriveError::ProofGenerationRetriesExhausted))
    }

    /// The query that answers a lookup by key hash in the current state: the identity the hash
    /// names with its selected keys, or the absence of an identity for the hash.
    fn identity_with_keys_by_public_key_hash_query_for_state(
        &self,
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        with_balance: bool,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<PathQuery, Error> {
        let identity_id = match lookup {
            IdentityLookup::Id(identity_id) => Some(*identity_id),
            IdentityLookup::UniquePublicKeyHash(public_key_hash) => self
                .fetch_identity_id_by_unique_public_key_hash_operations(
                    *public_key_hash,
                    transaction,
                    drive_operations,
                    platform_version,
                )?,
            IdentityLookup::NonUniquePublicKeyHash {
                public_key_hash,
                after,
            } => self
                .fetch_identity_ids_by_non_unique_public_key_hash_operations(
                    *public_key_hash,
                    Some(1),
                    *after,
                    transaction,
                    drive_operations,
                    platform_version,
                )?
                .first()
                .copied(),
        };
        match identity_id {
            Some(identity_id) => Self::identity_with_keys_by_public_key_hash_query(
                lookup,
                &identity_id,
                selection,
                with_balance,
                platform_version,
            ),
            None => Self::identity_lookup_index_query(lookup, selection).ok_or(Error::Drive(
                DriveError::CorruptedCodeExecution("a lookup by id always names its identity"),
            )),
        }
    }
}
