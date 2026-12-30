//! The ceiling on the requests that are answered with every key of an identity.

use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use dapi_grpc::WHOLE_IDENTITY_TOO_LARGE;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::{IdentityKeysRequest, KeyIDVec, KeyRequestType};
use drive::drive::identity::key::selection::IdentityLookup;

impl<C> Platform<C> {
    /// Refuses a request that is answered with every key of the identity `lookup` names, when
    /// that identity holds more than `max_whole_identity_keys` keys. The protocol versions that
    /// set the number serve the requests the refusal points to; the earlier ones set none, and
    /// refuse nothing here.
    ///
    /// Nothing stores how many keys an identity holds, so this asks for the one key after that
    /// many, before any key is read for the answer or proved. An identity that does not exist
    /// holds no key: the request goes on to answer that.
    ///
    /// Query-only, never reached from block execution. The query service runs a query again
    /// when a block is committed during it, so the answer is of the identity checked here.
    pub(super) fn check_whole_identity_fits_one_answer(
        &self,
        lookup: &IdentityLookup,
        platform_version: &PlatformVersion,
    ) -> Result<Result<(), QueryError>, Error> {
        let Some(max_keys) = platform_version.drive_abci.query.max_whole_identity_keys else {
            return Ok(Ok(()));
        };
        let identity_id = match lookup {
            IdentityLookup::Id(identity_id) => Some(*identity_id),
            IdentityLookup::UniquePublicKeyHash(public_key_hash) => {
                self.drive.fetch_identity_id_by_unique_public_key_hash(
                    *public_key_hash,
                    None,
                    platform_version,
                )?
            }
            IdentityLookup::NonUniquePublicKeyHash {
                public_key_hash,
                after,
            } => self
                .drive
                .fetch_identity_ids_by_non_unique_public_key_hash(
                    *public_key_hash,
                    Some(1),
                    *after,
                    None,
                    platform_version,
                )?
                .first()
                .copied(),
        };
        let Some(identity_id) = identity_id else {
            return Ok(Ok(()));
        };
        let key_after_the_most: KeyIDVec = self.drive.fetch_identity_keys(
            IdentityKeysRequest {
                identity_id,
                request_type: KeyRequestType::AllKeys,
                limit: Some(1),
                offset: Some(max_keys),
            },
            None,
            platform_version,
        )?;
        if key_after_the_most.is_empty() {
            return Ok(Ok(()));
        }
        Ok(Err(QueryError::TooManyElements(format!(
            "{WHOLE_IDENTITY_TOO_LARGE}identity {} holds more than {max_keys} keys. Ask for the \
             keys that are needed, or for all keys page by page, with a request version that \
             selects keys: getIdentity V1, getIdentityByPublicKeyHash V1 or \
             getIdentityByNonUniquePublicKeyHash V2, and getIdentityKeys V1 for the pages after \
             the first",
            Identifier::from(identity_id)
        ))))
    }
}
