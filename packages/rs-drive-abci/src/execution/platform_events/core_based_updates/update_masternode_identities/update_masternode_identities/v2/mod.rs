use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::masternode_key_changes::v0::MasternodeKeyChanges;
use crate::platform_types::masternode::payout_address::{
    operator_payout_change, owner_payout_change, MasternodePayout,
};
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;

use dpp::block::block_info::BlockInfo;
use dpp::dashcore::ProTxHash;
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeListDiff;
use dpp::dashcore_rpc::json::MasternodeListItem;

use dpp::version::PlatformVersion;

use drive::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use drive::util::batch::DriveOperation;
use drive::util::batch::DriveOperation::IdentityOperation;
use drive::util::batch::IdentityOperationType::AddNewIdentity;

use drive::grovedb::Transaction;
use std::collections::BTreeMap;
use tracing::Level;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Creates identities as in generation 1, preserving the payout kind. Both
    /// scalar and list updates reconcile the owner's TRANSFER keys by kind and hash.
    pub(super) fn update_masternode_identities_v2(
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

        // Core's response order must not influence the Drive batch.
        added_mns.sort_by_key(|mn| mn.pro_tx_hash);

        updated_mns.sort_by_key(|mn| mn.0);

        if updated_mns
            .iter()
            .any(|(_, diff)| diff.payout_address.is_some() && diff.payouts.is_some())
        {
            return Err(ExecutionError::DashCoreBadResponseError(
                "masternode diff contains both a payout address and a payout list".to_string(),
            )
            .into());
        }

        let mut drive_operations = vec![];

        for masternode in added_mns {
            let owner_identity = Self::create_owner_identity(&masternode, platform_version)?;

            tracing::trace!(
                identity = ?owner_identity,
                method = "update_masternode_identities_v2",
                "create owner identity"
            );

            let voter_identity = Self::create_voter_identity_from_masternode_list_item(
                &masternode,
                platform_version,
            )?;

            tracing::trace!(
                identity = ?voter_identity,
                method = "update_masternode_identities_v2",
                "create voter identity"
            );

            let operator_identity = Self::create_operator_identity(&masternode, platform_version)?;

            tracing::trace!(
                identity = ?operator_identity,
                method = "update_masternode_identities_v2",
                "create operator identity"
            );

            if let Some(owner_identity) = owner_identity {
                drive_operations.push(IdentityOperation(AddNewIdentity {
                    identity: owner_identity,
                    is_masternode_identity: true,
                }));
            }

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
                if let Some(payout) = owner_payout_change(state_diff) {
                    self.reconcile_owner_payout_keys_v2(
                        pro_tx_hash.to_byte_array(),
                        payout,
                        transaction,
                        &mut drive_operations,
                        platform_version,
                    )?;
                }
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
                        operator_payout_change(state_diff),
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

    /// Reconciles all TRANSFER keys on the current owner identity.
    fn reconcile_owner_payout_keys_v2(
        &self,
        owner_identifier: [u8; 32],
        payout: Option<MasternodePayout>,
        transaction: &Transaction,
        drive_operations: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let keys = self
            .drive
            .fetch_identity_keys::<KeyIDIdentityPublicKeyPairBTreeMap>(
                IdentityKeysRequest {
                    identity_id: owner_identifier,
                    request_type: KeyRequestType::AllKeys,
                    limit: None,
                    offset: None,
                },
                Some(transaction),
                platform_version,
            )?;
        let Some((&last_key_id, _)) = keys.last_key_value() else {
            return Err(ExecutionError::DriveMissingData(
                "expected masternode owner identity to be in state".to_string(),
            )
            .into());
        };

        let mut last_key_id = last_key_id;
        let mut changes = MasternodeKeyChanges::default();
        Self::reconcile_payout_keys(
            &keys,
            payout,
            &mut last_key_id,
            &mut changes,
            platform_version,
        )?;
        changes.queue(owner_identifier, drive_operations);
        Ok(())
    }
}

#[cfg(test)]
mod payout_tests;

#[cfg(test)]
mod tests {
    use crate::config::PlatformConfig;
    use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::dashcore::hashes::Hash;
    use dpp::dashcore::{Network, ProTxHash, Txid};
    use dpp::dashcore_rpc::dashcore_rpc_json::{
        DMNState, DMNStateDiff, MasternodeListDiff, MasternodeListItem, MasternodeType,
    };
    use dpp::identifier::MasternodeIdentifiers;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::Identity;
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;

    const PRO_TX_HASH: [u8; 32] = [0x61; 32];
    const VOTING_ADDRESS: [u8; 20] = [0x62; 20];
    const PUB_KEY_OPERATOR: [u8; 48] = [0x63; 48];

    /// A shared masternode as Core lists it: no owner, payout or collateral address.
    fn shared_masternode() -> MasternodeListItem {
        MasternodeListItem {
            node_type: MasternodeType::Regular,
            pro_tx_hash: ProTxHash::from_byte_array(PRO_TX_HASH),
            collateral_hash: Txid::from_byte_array([0x64; 32]),
            collateral_index: 0,
            collateral_address: None,
            operator_reward: 0.0,
            state: DMNState {
                service: "1.2.3.4:9999".parse().expect("socket address"),
                registered_height: 0,
                pose_revived_height: None,
                pose_ban_height: None,
                revocation_reason: 0,
                owner_address: None,
                voting_address: VOTING_ADDRESS,
                payout_address: None,
                payouts: None,
                pub_key_operator: PUB_KEY_OPERATOR.to_vec(),
                operator_payout_address: None,
                platform_node_id: None,
                #[allow(deprecated)]
                legacy_platform_p2p_port: None,
                #[allow(deprecated)]
                legacy_platform_http_port: None,
                addresses: None,
            },
        }
    }

    fn masternode_list_diff(
        added_mns: Vec<MasternodeListItem>,
        removed_mns: Vec<ProTxHash>,
        updated_mns: Vec<(ProTxHash, DMNStateDiff)>,
    ) -> MasternodeListDiff {
        MasternodeListDiff {
            base_height: 0,
            block_height: 1,
            added_mns,
            removed_mns,
            updated_mns,
        }
    }

    /// A shared masternode has no owner address, so `create_owner_identity` gives it no owner
    /// identity. Its voter and operator identities do not depend on the owner and are added as
    /// for any masternode.
    #[test]
    fn should_add_the_voter_and_operator_identities_but_no_owner_identity_for_a_shared_masternode()
    {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();
        platform
            .update_masternode_identities(
                masternode_list_diff(vec![shared_masternode()], vec![], vec![]),
                &BTreeMap::new(),
                &BlockInfo::default(),
                None,
                &transaction,
                platform_version,
            )
            .expect("expected to add the masternode identities");

        let identity_exists = |identity_id: Identifier| {
            platform
                .drive
                .fetch_full_identity(
                    identity_id.to_buffer(),
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to fetch an identity")
                .is_some()
        };
        assert!(
            !identity_exists(PRO_TX_HASH.into()),
            "a shared masternode has no owner identity"
        );
        assert!(
            identity_exists(Identifier::create_voter_identifier(
                &PRO_TX_HASH,
                &VOTING_ADDRESS
            )),
            "the voter identity must be added"
        );
        assert!(
            identity_exists(Identifier::create_operator_identifier(
                &PRO_TX_HASH,
                &PUB_KEY_OPERATOR
            )),
            "the operator identity must be added"
        );
    }

    /// Only a `payout_address` change reads the owner identity, and Core prints none for a
    /// shared masternode. A change of its voting address and operator key, and its removal,
    /// update its voter and operator identities as for any masternode and do not fail for want
    /// of an owner identity.
    #[test]
    fn should_update_and_remove_a_shared_masternode_without_an_owner_identity() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();
        let masternode = shared_masternode();
        let pro_tx_hash = masternode.pro_tx_hash;
        platform
            .update_masternode_identities(
                masternode_list_diff(vec![masternode.clone()], vec![], vec![]),
                &BTreeMap::new(),
                &BlockInfo::default(),
                None,
                &transaction,
                platform_version,
            )
            .expect("expected to add the masternode identities");

        let mut platform_state = PlatformState::default_with_protocol_versions(
            platform_version.protocol_version,
            platform_version.protocol_version,
            &PlatformConfig::default_for_network(Network::Testnet),
        )
        .expect("platform state");
        platform_state.insert_masternode(masternode.clone());

        let new_voting_address = [0x65; 20];
        let new_pub_key_operator = [0x66; 48];
        let state_diff = DMNStateDiff {
            service: None,
            registered_height: None,
            last_paid_height: None,
            consecutive_payments: None,
            pose_penalty: None,
            pose_revived_height: None,
            pose_ban_height: None,
            revocation_reason: None,
            owner_address: None,
            voting_address: Some(new_voting_address),
            payout_address: None,
            payouts: None,
            pub_key_operator: Some(new_pub_key_operator.to_vec()),
            operator_payout_address: None,
            platform_node_id: None,
            #[allow(deprecated)]
            legacy_platform_p2p_port: None,
            #[allow(deprecated)]
            legacy_platform_http_port: None,
            addresses: None,
        };
        platform
            .update_masternode_identities(
                masternode_list_diff(vec![], vec![], vec![(pro_tx_hash, state_diff.clone())]),
                &BTreeMap::new(),
                &BlockInfo::default(),
                Some(&platform_state),
                &transaction,
                platform_version,
            )
            .expect("expected to update the identities of the shared masternode");

        let mut updated_masternode = masternode;
        updated_masternode.state.apply_diff(state_diff);
        platform_state.insert_masternode(updated_masternode.clone());
        platform
            .update_masternode_identities(
                masternode_list_diff(vec![], vec![pro_tx_hash], vec![]),
                &BTreeMap::from([(pro_tx_hash, updated_masternode)]),
                &BlockInfo::default(),
                Some(&platform_state),
                &transaction,
                platform_version,
            )
            .expect("expected to remove the shared masternode");

        let fetch_identity = |identity_id: Identifier| -> Option<Identity> {
            platform
                .drive
                .fetch_full_identity(
                    identity_id.to_buffer(),
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to fetch an identity")
        };
        let has_an_enabled_key = |identity_id: Identifier| {
            fetch_identity(identity_id)
                .expect("expected the identity to exist")
                .public_keys()
                .values()
                .any(|key| !key.is_disabled())
        };
        assert_eq!(fetch_identity(PRO_TX_HASH.into()), None);
        assert!(
            !has_an_enabled_key(Identifier::create_voter_identifier(
                &PRO_TX_HASH,
                &new_voting_address
            )),
            "the removed masternode's voter identity keys must be disabled"
        );
        assert!(
            !has_an_enabled_key(Identifier::create_operator_identifier(
                &PRO_TX_HASH,
                &new_pub_key_operator
            )),
            "the removed masternode's operator identity keys must be disabled"
        );
    }
}
