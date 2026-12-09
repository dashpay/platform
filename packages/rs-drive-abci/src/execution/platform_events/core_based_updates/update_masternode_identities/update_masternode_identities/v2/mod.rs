use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::platform_events::core_based_updates::owner_payout_policy::{
    owner_payout_policy, transfer_key_hash,
};
use crate::platform_types::masternode::payout_address::legacy_payout_hash;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;

use dpp::block::block_info::BlockInfo;
use dpp::dashcore::ProTxHash;
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeListDiff;
use dpp::dashcore_rpc::json::MasternodeListItem;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyType, Purpose};
use dpp::prelude::Identifier;
use dpp::withdrawal::payout_policy::PayoutPolicy;

use dpp::version::PlatformVersion;

use drive::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use drive::util::batch::DriveOperation;
use drive::util::batch::DriveOperation::IdentityOperation;
use drive::util::batch::IdentityOperationType::{
    AddNewIdentity, AddNewKeysToMasternodeIdentity, DisableIdentityKeys, ReEnableIdentityKeys,
};

use drive::grovedb::Transaction;
use std::collections::BTreeMap;
use tracing::Level;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Enrolls new single-owner masternodes and reconciles changes to their
    /// registered payouts. The auxiliary list retains its hash-only format.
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

        added_mns.sort_by_key(|mn| mn.pro_tx_hash);
        updated_mns.sort_by_key(|(pro_tx_hash, _)| *pro_tx_hash);

        let mut drive_operations = vec![];
        let mut policies = vec![];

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

            if let Some((owner_identity, policy)) = owner_identity {
                let policy = policy.ok_or(ExecutionError::CorruptedCodeExecution(
                    "registered masternode owner must have a payout policy",
                ))?;
                policies.push((owner_identity.id(), policy));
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
                // Operator-only updates also run before this policy store exists
                // when the upgrade ladder crosses two protocol versions at once.
                if state_diff.payout_address.is_some() || state_diff.payouts.is_some() {
                    let masternode = platform_state
                        .full_masternode_list()
                        .get(pro_tx_hash)
                        .ok_or_else(|| {
                            ExecutionError::CorruptedCachedState(format!(
                                "expected masternode {pro_tx_hash} to be in state"
                            ))
                        })?;
                    if masternode.state.owner_address.is_some() {
                        let policy = owner_payout_policy(
                            pro_tx_hash,
                            state_diff.payout_address.as_ref(),
                            state_diff.payouts.as_deref(),
                        )?;
                        let owner_id = Identifier::from(pro_tx_hash.to_byte_array());
                        self.reconcile_owner_payout_keys_v2(
                            &owner_id,
                            &policy,
                            transaction,
                            &mut drive_operations,
                            platform_version,
                        )?;
                        policies.push((owner_id, policy));
                    } else {
                        tracing::warn!(%pro_tx_hash, "skipping payouts of a masternode without an owner address");
                    }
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
                        state_diff
                            .operator_payout_address
                            .as_ref()
                            .map(|address| address.as_ref().and_then(legacy_payout_hash)),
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

        for (owner_id, policy) in policies {
            self.drive.store_masternode_payout_policy(
                &owner_id,
                &policy,
                transaction,
                platform_version,
            )?;
        }

        let height = block_info.height;
        tracing::debug!(height, "Updated masternode identities");

        Ok(())
    }

    /// A sole P2PKH recipient can spend the owner's balance. Other payout shapes must
    /// retire that authority without changing the OWNER key or the accumulated credits.
    pub(in crate::execution::platform_events::core_based_updates) fn reconcile_owner_payout_keys_v2(
        &self,
        owner_id: &Identifier,
        policy: &PayoutPolicy,
        transaction: &Transaction,
        drive_operations: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let owner_identifier = owner_id.to_buffer();
        let authorized_address = transfer_key_hash(policy);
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
        if keys.is_empty()
            && self
                .drive
                .fetch_identity_balance(owner_identifier, Some(transaction), platform_version)?
                .is_none()
        {
            return Err(ExecutionError::DriveMissingData(format!(
                "masternode owner identity {owner_id} is missing"
            ))
            .into());
        }
        // Prefer an enabled matching key, then a disabled one; numeric IDs break ties.
        let reusable_key = authorized_address.and_then(|address| {
            keys.iter()
                .filter(|(_, key)| {
                    key.purpose() == Purpose::TRANSFER
                        && key.key_type() == KeyType::ECDSA_HASH160
                        && key.data().as_slice() == address
                })
                .min_by_key(|(key_id, key)| (key.is_disabled(), **key_id))
        });
        let new_key = match (authorized_address, reusable_key) {
            (Some(address), None) => {
                let key_id = match keys.last_key_value() {
                    None => 0,
                    Some((&last_key_id, _)) => last_key_id.checked_add(1).ok_or(
                        ExecutionError::Overflow("masternode owner identity key id exhausted"),
                    )?,
                };
                Some(Self::get_owner_identity_withdrawal_key(
                    address,
                    key_id,
                    platform_version,
                )?)
            }
            _ => None,
        };
        let keys_ids = keys
            .iter()
            .filter_map(|(key_id, key)| {
                (key.purpose() == Purpose::TRANSFER
                    && !key.is_disabled()
                    && reusable_key.map(|(reused_id, _)| reused_id) != Some(key_id))
                .then_some(*key_id)
            })
            .collect::<Vec<_>>();
        if !keys_ids.is_empty() {
            drive_operations.push(IdentityOperation(DisableIdentityKeys {
                identity_id: owner_identifier,
                keys_ids,
            }));
        }
        if let Some((key_id, key)) = reusable_key {
            if key.is_disabled() {
                drive_operations.push(IdentityOperation(ReEnableIdentityKeys {
                    identity_id: owner_identifier,
                    keys_ids: vec![*key_id],
                }));
            }
        }
        if let Some(key) = new_key {
            drive_operations.push(IdentityOperation(AddNewKeysToMasternodeIdentity {
                identity_id: owner_identifier,
                non_unique_keys_to_add: vec![key],
            }));
        }
        Ok(())
    }
}
