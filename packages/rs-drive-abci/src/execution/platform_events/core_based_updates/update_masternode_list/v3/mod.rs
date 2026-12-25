use crate::error::Error;
use crate::execution::types::update_state_masternode_list_outcome;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0Getters;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Updates the masternode list in the platform state based on changes in the masternode list
    /// from Dash Core between two block heights.
    ///
    /// Version 2's steps, selected together with `update_state_masternode_list` 3, which keeps a
    /// diff's operator payouts, reads from Core the payout of an operator key change printed
    /// without one, keeps revived heights a diff does not print, and reads whether Dash Core's
    /// V24 is active from the Core fork record.
    ///
    /// # Arguments
    ///
    /// * `platform_state` - The optional committed platform state used for identity updates.
    /// * `block_platform_state` - The mutable platform state for the block being executed.
    /// * `core_block_height` - The current block height in the Dash Core.
    /// * `is_init_chain` - Whether the update is initializing the chain.
    /// * `block_info` - The block information used for identity updates.
    /// * `transaction` - The current groveDB transaction.
    /// * `platform_version` - The protocol version governing the update.
    ///
    /// # Returns
    ///
    /// * `Result<(), Error>` - Returns `Ok(())` if the update is successful. Returns an error if
    ///   there is a problem fetching the masternode list difference or updating the state.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_masternode_list_v3(
        &self,
        platform_state: Option<&PlatformState>,
        block_platform_state: &mut PlatformState,
        core_block_height: u32,
        is_init_chain: bool,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if let Some(last_committed_block_info) =
            block_platform_state.last_committed_block_info().as_ref()
        {
            if core_block_height == last_committed_block_info.basic_info().core_height {
                tracing::debug!(
                    method = "update_masternode_list_v3",
                    "no update mnl at height {}",
                    core_block_height,
                );
                return Ok(()); // no need to do anything
            }
        }
        tracing::debug!(
            method = "update_masternode_list_v3",
            "update mnl to height {} at block {}",
            core_block_height,
            block_platform_state.last_committed_core_height()
        );

        // In place: the version table selects the generation that was called here by name, 3 for
        // every protocol version that selects this generation, so nothing changes.
        let update_state_masternode_list_outcome::v0::UpdateStateMasternodeListOutcome {
            masternode_list_diff,
            removed_masternodes,
        } = self.update_state_masternode_list(
            block_platform_state,
            core_block_height,
            is_init_chain,
            transaction,
            platform_version,
        )?;

        self.update_masternode_identities(
            masternode_list_diff,
            &removed_masternodes,
            block_info,
            platform_state,
            transaction,
            platform_version,
        )?;

        if !removed_masternodes.is_empty() {
            self.drive.remove_validators_proposed_app_versions(
                removed_masternodes
                    .into_keys()
                    .map(|pro_tx_hash| pro_tx_hash.into()),
                Some(transaction),
                &platform_version.drive,
            )?;
        }

        Ok(())
    }
}
