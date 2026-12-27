use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::masternode::payout_address::payout_hash;
use crate::platform_types::masternode::payout_address::MasternodePayout;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;

use dpp::block::block_info::BlockInfo;
use dpp::dashcore::ProTxHash;
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeListDiff;
use dpp::dashcore_rpc::json::MasternodeListItem;

use dpp::version::PlatformVersion;

use drive::util::batch::DriveOperation::IdentityOperation;
use drive::util::batch::IdentityOperationType::AddNewIdentity;

use drive::grovedb::Transaction;
use std::collections::BTreeMap;
use tracing::Level;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Update of the masternode identities
    pub(super) fn update_masternode_identities_v0(
        &self,
        masternode_diff: MasternodeListDiff,
        removed_masternodes: &BTreeMap<ProTxHash, MasternodeListItem>,
        block_info: &BlockInfo,
        platform_state: Option<&PlatformState>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let MasternodeListDiff {
            mut added_mns,
            mut updated_mns,
            ..
        } = masternode_diff;

        let span = tracing::span!(Level::TRACE, "update_masternode_identities");
        let _enter = span.enter();

        // We should don't trust the order of added mns or updated mns

        // Sort added_mns based on pro_tx_hash
        added_mns.sort_by_key(|mn| mn.pro_tx_hash);

        // Sort updated_mns based on pro_tx_hash (the first element of the tuple)
        updated_mns.sort_by_key(|mn| mn.0);

        let mut drive_operations = vec![];

        for masternode in added_mns {
            // Protocol versions 1 to 13, the ones that select this generation, select
            // create_owner_identity 0 or 1, which create an identity or fail, and never return
            // `None`.
            let owner_identity = Self::create_owner_identity(&masternode, platform_version)?
                .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "create_owner_identity 0 and 1 always create an owner identity",
                )))?;

            tracing::trace!(
                identity = ?owner_identity,
                method = "update_masternode_identities_v0",
                "create owner identity"
            );

            let voter_identity = Self::create_voter_identity_from_masternode_list_item(
                &masternode,
                platform_version,
            )?;

            tracing::trace!(
                identity = ?voter_identity,
                method = "update_masternode_identities_v0",
                "create voter identity"
            );

            let operator_identity = Self::create_operator_identity(&masternode, platform_version)?;

            tracing::trace!(
                identity = ?operator_identity,
                method = "update_masternode_identities_v0",
                "create operator identity"
            );

            drive_operations.push(IdentityOperation(AddNewIdentity {
                identity: owner_identity,
                is_masternode_identity: true,
            }));

            drive_operations.push(IdentityOperation(AddNewIdentity {
                identity: voter_identity,
                is_masternode_identity: true,
            }));

            drive_operations.push(IdentityOperation(AddNewIdentity {
                identity: operator_identity,
                is_masternode_identity: true,
            }));
        }

        if let Some(platform_state) = platform_state {
            // On initialization there is no platform state, but we also don't need to update
            // masternode identities.
            for update in updated_mns.iter() {
                let (pro_tx_hash, state_diff) = update;
                // Inert for every protocol version selecting this generation: the 20 bytes of
                // a payout address are what Core's RPC client gave here before it gave the
                // address.
                if let Some(new_withdrawal_address) =
                    payout_hash(state_diff.payout_address.as_ref())
                {
                    let owner_identifier: [u8; 32] = pro_tx_hash.to_byte_array();
                    self.update_owner_withdrawal_address(
                        owner_identifier,
                        new_withdrawal_address,
                        block_info,
                        transaction,
                        &mut drive_operations,
                        platform_version,
                    )?;
                };

                self.update_voter_identity(
                    update,
                    block_info,
                    platform_state,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                if state_diff.platform_node_id.is_some()
                    || state_diff.operator_payout_address.is_some()
                    || state_diff.pub_key_operator.is_some()
                {
                    self.update_operator_identity(
                        pro_tx_hash,
                        state_diff.pub_key_operator.as_ref(),
                        state_diff
                            .operator_payout_address
                            .as_ref()
                            // Inert for every protocol version selecting this generation: arm 0 of
                            // the update_operator_identity dispatcher takes the 20 bytes back out.
                            .map(|payout| {
                                payout_hash(payout.as_ref()).map(MasternodePayout::P2pkh)
                            }),
                        state_diff.platform_node_id,
                        platform_state,
                        transaction,
                        &mut drive_operations,
                        platform_version,
                    )?;
                }
            }

            for masternode in removed_masternodes.values() {
                self.disable_identity_keys(
                    masternode,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
            }
        }

        self.drive.apply_drive_operations(
            drive_operations,
            true,
            block_info,
            Some(transaction),
            platform_version,
        )?;

        let height = block_info.height;
        tracing::debug!(height, "Updated masternode identities");

        Ok(())
    }
}
