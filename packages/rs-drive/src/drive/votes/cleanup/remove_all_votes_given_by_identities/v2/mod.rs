use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Version 2 (protocol version 16) removes what version 1 removes, the contested resource
    /// votes and the yes/no votes of the removed masternodes, then their flips of the emergency
    /// switches, in a batch of its own. The flips are under a subtree neither earlier batch
    /// touches, so applying them one after the other leaves the same state as one batch would.
    pub(super) fn remove_all_votes_given_by_identities_v2(
        &self,
        identity_ids_as_byte_arrays: Vec<Vec<u8>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.remove_emergency_switch_flips_given_by_identities(
            &identity_ids_as_byte_arrays,
            transaction,
            platform_version,
        )?;
        self.remove_all_votes_given_by_identities_v1(
            identity_ids_as_byte_arrays,
            transaction,
            platform_version,
        )
    }
}
