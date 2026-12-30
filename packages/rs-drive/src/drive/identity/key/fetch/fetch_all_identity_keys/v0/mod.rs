use crate::drive::identity::key::fetch::IdentityKeysRequest;
use crate::drive::Drive;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::identifier::Identifier;
use dpp::identity::{IdentityPublicKey, KeyID, IDENTITY_MAX_KEYS};

use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::collections::BTreeMap;

impl Drive {
    /// Fetch all the keys of every kind for a specific Identity
    #[inline(always)]
    pub(super) fn fetch_all_identity_keys_v0(
        &self,
        identity_id: [u8; 32],
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<KeyID, IdentityPublicKey>, Error> {
        let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
        self.fetch_all_identity_keys_operations(
            identity_id,
            transaction,
            &mut drive_operations,
            platform_version,
        )
    }

    /// Operations for fetching all the keys of every kind for a specific Identity.
    ///
    /// An identity of more than `IDENTITY_MAX_KEYS` keys is refused, not cut: one key more than
    /// that is read, which tells the two apart. Query-only, never reached from block execution,
    /// so the refusal is the same at every protocol version.
    #[inline(always)]
    pub(super) fn fetch_all_identity_keys_operations_v0(
        &self,
        identity_id: [u8; 32],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<KeyID, IdentityPublicKey>, Error> {
        let key_request =
            IdentityKeysRequest::new_all_keys_query(&identity_id, Some(IDENTITY_MAX_KEYS + 1));
        let keys: BTreeMap<KeyID, IdentityPublicKey> = self.fetch_identity_keys_operations(
            key_request,
            transaction,
            drive_operations,
            platform_version,
        )?;
        if keys.len() > usize::from(IDENTITY_MAX_KEYS) {
            return Err(Error::Query(
                QuerySyntaxError::IdentityTooLargeForOneAnswer {
                    identity_id: Identifier::from(identity_id),
                    max_keys: IDENTITY_MAX_KEYS,
                },
            ));
        }
        Ok(keys)
    }
}
