mod v0;

use crate::drive::identity::key::selection::{
    IdentityKeySelection, IdentityLookup, IdentityWithKeys,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::version::PlatformVersion;

impl Drive {
    /// Verifies a proof of an identity's revision with the keys a request selected, and of its
    /// balance when the request asked for it.
    ///
    /// The proof is verified against exactly the query the request describes, so it holds
    /// every key the selection names that the identity has, and no other. For a page of all
    /// keys that is full, the answer names the key to ask for the next page after; a shorter
    /// page proves that no key follows. An answer is the whole identity only when it is the
    /// first page of all keys and names no key to continue after.
    ///
    /// # Parameters
    ///
    /// - `proof`: the GroveDB proof.
    /// - `lookup`: how the request named the identity.
    /// - `selection`: the keys the request asked for.
    /// - `with_balance`: whether the request asked for the balance.
    /// - `platform_version`: the platform version, which selects the method version, builds
    ///   the query the proof answers and sets the size of a page of all keys.
    ///
    /// # Returns
    ///
    /// The root hash the proof commits to, and the identity with its selected keys, or `None`
    /// when the proof shows that no identity answers the lookup.
    pub fn verify_identity_with_keys(
        proof: &[u8],
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        with_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<IdentityWithKeys>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .identity
            .verify_identity_with_keys
        {
            Some(0) => Self::verify_identity_with_keys_v0(
                proof,
                lookup,
                selection,
                with_balance,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_identity_with_keys".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_identity_with_keys".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
