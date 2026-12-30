use crate::drive::identity::key::fetch::{IdentityKeysRequest, KeyRequestType};
use crate::drive::Drive;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::identifier::Identifier;
use dpp::identity::IDENTITY_MAX_KEYS;
use dpp::version::drive_versions::DriveVersion;
use grovedb::query_result_type::QueryResultType::QueryKeyElementPairResultType;
use grovedb::TransactionArg;

impl Drive {
    /// Refuses to prove an identity whole when it holds more than `IDENTITY_MAX_KEYS` keys, as
    /// `fetch_all_identity_keys` refuses to read it. Nothing stores how many keys an identity
    /// holds, so this asks for the one key after that many: the walk to it stops there,
    /// whatever the identity holds beyond. An identity that does not exist holds no key, so its
    /// absence is still proved.
    ///
    /// Query-only, never reached from block execution, so the refusal is the same at every
    /// protocol version. The query service runs a query again when a block is committed during
    /// it, so the keys counted here are the keys proved after.
    pub(super) fn check_identity_fits_one_answer(
        &self,
        identity_id: [u8; 32],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        let key_after_the_most = IdentityKeysRequest {
            identity_id,
            request_type: KeyRequestType::AllKeys,
            limit: Some(1),
            offset: Some(IDENTITY_MAX_KEYS),
        }
        .into_path_query();
        match self.grove_get_raw_path_query(
            &key_after_the_most,
            transaction,
            QueryKeyElementPairResultType,
            drive_operations,
            drive_version,
        ) {
            Ok((found, _)) if found.is_empty() => Ok(()),
            Ok(_) => Err(Error::Query(
                QuerySyntaxError::IdentityTooLargeForOneAnswer {
                    identity_id: Identifier::from(identity_id),
                    max_keys: IDENTITY_MAX_KEYS,
                },
            )),
            Err(Error::GroveDB(error))
                if matches!(
                    error.as_ref(),
                    grovedb::Error::PathKeyNotFound(_)
                        | grovedb::Error::PathParentLayerNotFound(_)
                        | grovedb::Error::PathNotFound(_)
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}
