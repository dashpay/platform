mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::version::PlatformVersion;

impl Drive {
    /// Verifies a proof of the public keys stored for `addresses`.
    ///
    /// # Parameters
    /// - `proof`: The proof bytes, as `Drive::prove_address_public_keys` gives them.
    /// - `addresses`: The addresses the proof was asked for.
    /// - `verify_subset_of_proof`: Whether the proof may prove more than these addresses.
    /// - `platform_version`: The platform version.
    ///
    /// # Returns
    /// The root hash the proof commits to, and for each address its stored public key, or
    /// `None` when the proof shows that it has none. A stored key is held to its address: a
    /// proof whose key does not hash to the address it is stored under is refused.
    ///
    /// # Errors
    /// - `DriveError::VersionNotActive` before protocol version 16.
    /// - `DriveError::UnknownVersionMismatch` if the drive version does not match known versions.
    /// - `ProofError::CorruptedProof` when the proof does not hold what it should.
    pub fn verify_address_public_keys<
        'a,
        I: IntoIterator<Item = &'a PlatformAddress>,
        T: FromIterator<(PlatformAddress, Option<AddressPublicKey>)>,
    >(
        proof: &[u8],
        addresses: I,
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, T), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .address_funds
            .verify_address_public_keys
        {
            Some(0) => Self::verify_address_public_keys_v0(
                proof,
                addresses,
                verify_subset_of_proof,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_address_public_keys".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_address_public_keys".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
