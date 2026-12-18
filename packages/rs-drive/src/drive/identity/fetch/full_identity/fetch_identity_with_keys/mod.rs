mod v0;

use crate::drive::identity::key::selection::{
    IdentityKeySelection, IdentityLookup, IdentityWithKeys,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads an identity's revision with the keys a request selects, and its balance when
    /// asked, without a proof. It reads what [`Drive::prove_identity_with_keys`] proves.
    ///
    /// # Parameters
    ///
    /// - `lookup`: how the request names the identity.
    /// - `selection`: the keys the request asks for.
    /// - `with_balance`: whether to read the identity's balance.
    /// - `transaction`: the transaction to read in.
    /// - `platform_version`: the platform version, which selects the method version and the
    ///   size of a page of all keys.
    ///
    /// # Returns
    ///
    /// The identity with its selected keys, or `None` when no identity answers the lookup.
    pub fn fetch_identity_with_keys(
        &self,
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        with_balance: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<IdentityWithKeys>, Error> {
        match platform_version
            .drive
            .methods
            .identity
            .fetch
            .full_identity
            .fetch_identity_with_keys
        {
            Some(0) => self.fetch_identity_with_keys_v0(
                lookup,
                selection,
                with_balance,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_identity_with_keys".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_identity_with_keys".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
