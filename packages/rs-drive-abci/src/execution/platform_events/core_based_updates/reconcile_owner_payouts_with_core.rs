use super::owner_payout_policy::owner_payout_policy;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C: CoreRPCLike> Platform<C> {
    /// Enrolls the owners at the last committed Core height before the activation
    /// block applies its own Core diff.
    pub(in crate::execution::platform_events) fn reconcile_owner_payouts_with_core(
        &self,
        block_platform_state: &PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let core_height = block_platform_state.last_committed_core_height();
        let masternodes = self.masternode_list_at_height(block_platform_state, core_height)?;
        let mut policies = Vec::new();
        let mut operations = Vec::new();
        for (pro_tx_hash, masternode) in masternodes {
            let state = masternode.state;
            if state.owner_address.is_none() {
                if state.payout_address.is_some() || state.payouts.is_some() {
                    tracing::warn!(%pro_tx_hash, "skipping payouts of a masternode without an owner address");
                }
                continue;
            }
            let policy = owner_payout_policy(
                &pro_tx_hash,
                state.payout_address.as_ref(),
                state.payouts.as_deref(),
            )?;
            let owner_id = Identifier::from(pro_tx_hash.to_byte_array());
            self.reconcile_owner_payout_keys_v2(
                &owner_id,
                &policy,
                transaction,
                &mut operations,
                platform_version,
            )?;
            policies.push((owner_id, policy));
        }
        self.drive.apply_drive_operations(
            operations,
            true,
            block_info,
            Some(transaction),
            platform_version,
        )?;
        tracing::info!(
            core_height,
            enrolled = policies.len(),
            "enrolling masternode owner payout policies"
        );
        for (owner_id, policy) in policies {
            self.drive.store_masternode_payout_policy(
                &owner_id,
                &policy,
                transaction,
                platform_version,
            )?;
        }
        Ok(())
    }
}
