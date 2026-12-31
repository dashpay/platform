mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::masternode_key_changes::v0::MasternodeKeyChanges;
use crate::platform_types::masternode::payout_address::MasternodePayout;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::identity::KeyID;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::KeyIDIdentityPublicKeyPairBTreeMap;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Queues in `changes` what leaves `payout` the only enabled TRANSFER key among `keys`,
    /// or no TRANSFER key enabled when it is `None`.
    ///
    /// # Parameters
    /// * `keys` - every key of the identity, read in the block transaction.
    /// * `payout` - the payout Core reports, with its kind.
    /// * `last_key_id` - the highest key id the identity holds; advanced when a key is added.
    /// * `changes` - receives the operations.
    /// * `platform_version` - selects the generation.
    ///
    /// # Returns
    /// `Ok(())`, or an error when the key id space is exhausted or the method is not active.
    pub(in crate::execution::platform_events::core_based_updates) fn reconcile_payout_keys(
        keys: &KeyIDIdentityPublicKeyPairBTreeMap,
        payout: Option<MasternodePayout>,
        last_key_id: &mut KeyID,
        changes: &mut MasternodeKeyChanges,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive_abci
            .methods
            .core_based_updates
            .masternode_updates
            .reconcile_payout_keys
        {
            Some(0) => Self::reconcile_payout_keys_v0(keys, payout, last_key_id, changes),
            None => Err(ExecutionError::VersionNotActive {
                method: "reconcile_payout_keys".to_string(),
                known_versions: vec![0],
            }
            .into()),
            Some(version) => Err(ExecutionError::UnknownVersionMismatch {
                method: "reconcile_payout_keys".to_string(),
                known_versions: vec![0],
                received: version,
            }
            .into()),
        }
    }
}
