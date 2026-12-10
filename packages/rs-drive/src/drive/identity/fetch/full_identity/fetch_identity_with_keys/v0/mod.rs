use crate::drive::identity::key::selection::{
    IdentityKeySelection, IdentityLookup, IdentityWithKeys,
};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType::QueryPathKeyElementTrioResultType;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the identity a lookup names with its selected keys.
    pub(super) fn fetch_identity_with_keys_v0(
        &self,
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        with_balance: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<IdentityWithKeys>, Error> {
        let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
        let identity_id = match lookup {
            IdentityLookup::Id(identity_id) => Some(*identity_id),
            IdentityLookup::UniquePublicKeyHash(public_key_hash) => self
                .fetch_identity_id_by_unique_public_key_hash_operations(
                    *public_key_hash,
                    transaction,
                    &mut drive_operations,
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
                    &mut drive_operations,
                    platform_version,
                )?
                .first()
                .copied(),
        };
        let Some(identity_id) = identity_id else {
            return Ok(None);
        };
        let query = Self::identity_with_keys_query(
            &identity_id,
            selection,
            with_balance,
            platform_version,
        )?;
        // The key index and the contract bound keys hold references to the keys, which this
        // read follows, as a proof does.
        let (elements, _) = self.grove_get_path_query(
            &query,
            transaction,
            QueryPathKeyElementTrioResultType,
            &mut drive_operations,
            &platform_version.drive,
        )?;
        let rows = elements
            .to_path_key_elements()
            .into_iter()
            .map(|(path, key, element)| (path, key, Some(element)))
            .collect();
        Self::identity_with_keys_from_rows(
            &identity_id,
            selection,
            with_balance,
            rows,
            platform_version,
        )
    }
}
