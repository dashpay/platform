mod v0;

use crate::drive::identity::key::selection::{IdentityKeySelection, IdentityLookup};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Proves an identity's revision with the keys a request selects, and its balance when
    /// asked, in one proof. A lookup by key hash also proves the index entry that names the
    /// identity; when no identity answers the lookup, the proof is of that absence.
    ///
    /// # Parameters
    ///
    /// - `lookup`: how the request names the identity.
    /// - `selection`: the keys the request asks for.
    /// - `with_balance`: whether the proof holds the identity's balance.
    /// - `transaction`: the transaction to read in.
    /// - `platform_version`: the platform version, which selects the method version and the
    ///   size of a page of all keys.
    ///
    /// # Returns
    ///
    /// The GroveDB proof, which [`Drive::verify_identity_with_keys`] verifies.
    pub fn prove_identity_with_keys(
        &self,
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        with_balance: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .identity
            .prove
            .prove_identity_with_keys
        {
            Some(0) => self.prove_identity_with_keys_v0(
                lookup,
                selection,
                with_balance,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_identity_with_keys".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "prove_identity_with_keys".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
