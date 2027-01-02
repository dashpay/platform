use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeType;
use std::collections::BTreeSet;

/// The pro tx hashes of the evonodes that are not PoSe-banned. A decision that gives one evonode
/// one vote is measured against them, and counts the votes of nobody else.
pub(in crate::execution::platform_events) fn active_evonodes(
    state: &PlatformState,
) -> BTreeSet<[u8; 32]> {
    // Read from the full masternode list by node type, as a vote reads its voter, so who may
    // vote and who is counted are one question asked of one list.
    state
        .full_masternode_list()
        .iter()
        .filter(|(_, masternode)| {
            matches!(masternode.node_type, MasternodeType::Evo)
                && masternode.state.pose_ban_height.is_none()
        })
        .map(|(pro_tx_hash, _)| pro_tx_hash.to_byte_array())
        .collect()
}
