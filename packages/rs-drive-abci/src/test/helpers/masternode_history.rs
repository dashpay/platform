//! Masternode histories driven through the Core update path.
use crate::platform_types::masternode::payout_address::stored_payout_address;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::block::block_info::BlockInfo;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::block::extended_block_info::ExtendedBlockInfo;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{ProTxHash, Txid};
use dpp::dashcore_rpc::dashcore_rpc_json::{
    DMNState, DMNStateDiff, ExtendedQuorumListResult, MasternodeListDiff, MasternodeListItem,
    MasternodeType,
};
use dpp::version::PlatformVersion;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::ops::RangeInclusive;

/// A Regular masternode named by `id` with an operator reward, operator key `[key; 48]` and
/// `operator_payout`.
pub(crate) fn masternode(id: u8, key: u8, operator_payout: Option<u8>) -> MasternodeListItem {
    MasternodeListItem {
        node_type: MasternodeType::Regular,
        pro_tx_hash: ProTxHash::from_byte_array([id; 32]),
        collateral_hash: Txid::from_byte_array([id ^ 0x40; 32]),
        collateral_index: 0,
        collateral_address: Some([id ^ 0x50; 20]),
        operator_reward: 10.0,
        state: DMNState {
            service: SocketAddr::from(([192, 0, 2, id], 9999)),
            registered_height: 900,
            pose_revived_height: None,
            pose_ban_height: None,
            revocation_reason: 0,
            owner_address: Some([id ^ 0x10; 20]),
            voting_address: [id ^ 0x20; 20],
            payout_address: Some(stored_payout_address([id ^ 0x30; 20])),
            payouts: None,
            pub_key_operator: vec![key; 48],
            operator_payout_address: operator_payout
                .map(|payout| stored_payout_address([payout; 20])),
            platform_node_id: None,
            #[allow(deprecated)]
            legacy_platform_p2p_port: None,
            #[allow(deprecated)]
            legacy_platform_http_port: None,
            addresses: None,
        },
    }
}

/// Decode a partial masternode state as supplied by Core.
pub(crate) fn diff_entry(fields: serde_json::Value) -> DMNStateDiff {
    serde_json::from_value(fields).expect("expected a Core state diff")
}

/// A diff whose entries each change a masternode's operator key, the masternode named by the
/// entry's first byte to `[key; 48]`, printed without a payout as Core prints a key change.
pub(crate) fn operator_key_changes(changes: &[(u8, u8)]) -> MasternodeListDiff {
    MasternodeListDiff {
        base_height: 0,
        block_height: 0,
        added_mns: vec![],
        removed_mns: vec![],
        updated_mns: changes
            .iter()
            .map(|(id, key)| {
                (
                    ProTxHash::from_byte_array([*id; 32]),
                    diff_entry(
                        serde_json::json!({ "pubKeyOperator": format!("{key:02x}").repeat(48) }),
                    ),
                )
            })
            .collect(),
    }
}

/// Apply the initial list and one diff per subsequent Core height, with empty quorums.
pub(crate) fn replay_masternode_history(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    heights: RangeInclusive<u32>,
    platform_version: &PlatformVersion,
) -> PlatformState {
    let quorum_types = [
        platform.config.validator_set.quorum_type,
        platform.config.chain_lock.quorum_type,
        platform.config.instant_lock.quorum_type,
    ];
    platform
        .core_rpc
        .expect_get_quorum_listextended()
        .returning(move |_| {
            Ok(ExtendedQuorumListResult {
                quorums_by_type: quorum_types
                    .iter()
                    .map(|quorum_type| (*quorum_type, Default::default()))
                    .collect::<HashMap<_, _>>(),
            })
        });

    let transaction = platform.drive.grove.start_transaction();
    let mut state = platform.state.load().as_ref().clone();
    let mut committed: Option<PlatformState> = None;
    for (height, core_height) in (1..).zip(heights) {
        platform
            .update_core_info(
                committed.as_ref(),
                &mut state,
                core_height,
                committed.is_none(),
                &BlockInfo {
                    height,
                    core_height,
                    ..Default::default()
                },
                &transaction,
                platform_version,
            )
            .expect("expected to process Core's masternode list");
        state.set_last_committed_block_info(Some(committed_block(height, core_height)));
        committed = Some(state.clone());
    }
    state.mark_saved();
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit");
    state
}

/// Block metadata for the last height processed by a history.
pub(crate) fn committed_block(height: u64, core_height: u32) -> ExtendedBlockInfo {
    ExtendedBlockInfoV0 {
        basic_info: BlockInfo {
            height,
            core_height,
            ..Default::default()
        },
        app_hash: [0; 32],
        quorum_hash: [0; 32],
        block_id_hash: [0; 32],
        proposer_pro_tx_hash: [0; 32],
        signature: [0; 96],
        round: 0,
    }
    .into()
}
