use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeType;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use drive::grovedb::TransactionArg;
use std::collections::BTreeSet;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Version 0. The network a share is measured against is the block's evonodes that are not
    /// PoSe-banned, one evonode one flip. A stored flip counts while its evonode is one of
    /// them: the flip of a banned evonode, and one of a masternode that left the list and whose
    /// flips this block has not removed yet, count for nothing.
    ///
    /// Every switch that is not off is read in every block, so a share that changes without a
    /// vote (an evonode banned, revived or removed) is acted on in the block that changes it.
    /// That is one range read per switch, of at most one small entry per evonode.
    pub(super) fn evaluate_emergency_switches_v0(
        &self,
        block_platform_state: &mut PlatformState,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let switches = EmergencySwitch::existing(platform_version)?;
        if switches.is_empty() {
            return Ok(());
        }
        // Read from the full masternode list by node type, as a vote reads its voter, so who
        // may flip a switch and who is counted are one question asked of one list.
        let active_evonodes: BTreeSet<[u8; 32]> = block_platform_state
            .full_masternode_list()
            .iter()
            .filter(|(_, masternode)| {
                matches!(masternode.node_type, MasternodeType::Evo)
                    && masternode.state.pose_ban_height.is_none()
            })
            .map(|(pro_tx_hash, _)| pro_tx_hash.to_byte_array())
            .collect();
        let total_evonodes = u32::try_from(active_evonodes.len()).map_err(|_| {
            Error::Execution(ExecutionError::Overflow(
                "the number of evonodes overflows a u32",
            ))
        })?;

        for switch in switches {
            let status = block_platform_state.emergency_switch_status(*switch);
            // Off is latched: nothing a block reads changes it.
            if status.is_off() {
                continue;
            }
            let flips = self.drive.fetch_emergency_switch_flips(
                *switch,
                None,
                None,
                transaction,
                platform_version,
            )?;
            // A switch nobody ever voted on keeps no status at all.
            if flips.is_empty() && status == EmergencySwitchStatus::default() {
                continue;
            }
            let flipped_evonodes = flips
                .iter()
                .filter(|(pro_tx_hash, flip)| {
                    flip.flipped() && active_evonodes.contains(pro_tx_hash)
                })
                .count();
            // At most one flip per active evonode is counted, so this fits where the total did.
            let flipped_evonodes = u32::try_from(flipped_evonodes).map_err(|_| {
                Error::Execution(ExecutionError::Overflow(
                    "the number of flipped evonodes overflows a u32",
                ))
            })?;
            let advanced = status.advance(
                flipped_evonodes,
                total_evonodes,
                block_info.time_ms,
                platform_version,
            )?;
            if advanced == status {
                continue;
            }
            if advanced.is_off() {
                tracing::warn!(
                    switch = %switch,
                    flipped_evonodes,
                    total_evonodes,
                    height = block_info.height,
                    "emergency switch {} turned its feature off",
                    switch,
                );
            } else if advanced.pause_tiers_fired() != status.pause_tiers_fired() {
                tracing::warn!(
                    switch = %switch,
                    flipped_evonodes,
                    total_evonodes,
                    height = block_info.height,
                    paused_until_ms = ?advanced.paused_until_ms(),
                    "emergency switch {} paused its feature",
                    switch,
                );
            }
            self.drive.store_emergency_switch_status(
                *switch,
                &advanced,
                transaction,
                platform_version,
            )?;
            block_platform_state.set_emergency_switch_status(*switch, advanced);
        }
        Ok(())
    }
}
