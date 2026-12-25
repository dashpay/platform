mod v0;
mod v1;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::masternode::payout_address::MasternodePayout;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;

use dpp::identity::IdentityPublicKey;

use dpp::version::PlatformVersion;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Retrieves the operator identity public keys using provided operator parameters.
    ///
    /// This function derives the operator identity public keys and delegates to a version-specific method depending on the platform version.
    ///
    /// # Arguments
    ///
    /// * pub_key_operator - The public key operator.
    /// * operator_payout - Optional operator payout with its kind (`P2pkh` or `P2sh`).
    /// * platform_node_id - Optional platform node ID.
    /// * platform_version - The version of the platform to determine which method to delegate to.
    ///
    /// # Returns
    ///
    /// * Result<Vec<IdentityPublicKey>, Error> - Returns the derived operator identity public keys if successful. Otherwise, returns an error.
    pub(crate) fn get_operator_identity_keys(
        pub_key_operator: Vec<u8>,
        operator_payout: Option<MasternodePayout>,
        platform_node_id: Option<[u8; 20]>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<IdentityPublicKey>, Error> {
        match platform_version
            .drive_abci
            .methods
            .core_based_updates
            .masternode_updates
            .get_operator_identity_keys
        {
            0 => Self::get_operator_identity_keys_v0(
                pub_key_operator,
                operator_payout.map(|payout| payout.hash()),
                platform_node_id,
            ),
            1 => Self::get_operator_identity_keys_v1(
                pub_key_operator,
                operator_payout,
                platform_node_id,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "get_operator_identity_keys".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
