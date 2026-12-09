use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::ProTxHash;
use dpp::dashcore_rpc::json::MasternodeListItem;
use std::collections::BTreeMap;

/// How many masternodes of each side a membership mismatch names.
const MISMATCHES_REPORTED: usize = 10;

impl<C: CoreRPCLike> Platform<C> {
    /// Reads Core's complete list at a committed height and checks it against
    /// the stored membership, including PoSe-banned masternodes.
    pub(super) fn masternode_list_at_height(
        &self,
        block_platform_state: &PlatformState,
        core_height: u32,
    ) -> Result<BTreeMap<ProTxHash, MasternodeListItem>, Error> {
        // From the first block, so every masternode at `core_height` is in `added_mns`.
        let core_list = self
            .core_rpc
            .get_protx_diff_with_masternodes(None, core_height)
            .inspect_err(|error| {
                tracing::error!(
                    core_height,
                    ?error,
                    "could not read Dash Core's complete masternode list"
                )
            })?;
        if !core_list.removed_mns.is_empty() || !core_list.updated_mns.is_empty() {
            return Err(ExecutionError::DashCoreBadResponseError(format!(
                "the masternode list from the first block to core height {core_height} removes or updates masternodes"
            ))
            .into());
        }
        let listed_by_core = core_list.added_mns.len();
        let core_masternodes = core_list
            .added_mns
            .into_iter()
            .map(|masternode| (masternode.pro_tx_hash, masternode))
            .collect::<BTreeMap<_, _>>();
        if core_masternodes.len() != listed_by_core {
            return Err(ExecutionError::DashCoreBadResponseError(format!(
                "the masternode list at core height {core_height} lists a masternode more than once"
            ))
            .into());
        }

        let stored_list = block_platform_state.full_masternode_list();
        if !stored_list.keys().eq(core_masternodes.keys()) {
            // The first few of each side are enough to find what diverged and why.
            let not_in_core = stored_list
                .keys()
                .filter(|pro_tx_hash| !core_masternodes.contains_key(*pro_tx_hash))
                .collect::<Vec<_>>();
            let not_listed = core_masternodes
                .keys()
                .filter(|pro_tx_hash| !stored_list.contains_key(*pro_tx_hash))
                .collect::<Vec<_>>();
            let message = format!(
                "Platform's masternode list at core height {core_height} is not Dash Core's: \
                 {} listed masternodes are not in Core's list (first: {:?}) and {} of Core's \
                 are not listed (first: {:?})",
                not_in_core.len(),
                &not_in_core[..not_in_core.len().min(MISMATCHES_REPORTED)],
                not_listed.len(),
                &not_listed[..not_listed.len().min(MISMATCHES_REPORTED)],
            );
            tracing::error!(core_height, "{message}");
            return Err(ExecutionError::CorruptedCachedState(message).into());
        }

        Ok(core_masternodes)
    }
}
