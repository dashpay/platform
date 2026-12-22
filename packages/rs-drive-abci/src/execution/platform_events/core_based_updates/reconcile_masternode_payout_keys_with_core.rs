use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::masternode_key_changes::v0::MasternodeKeyChanges;
use crate::platform_types::masternode::payout_address::{
    owner_payout, typed_payout, MasternodePayout,
};
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::KeyType;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use drive::grovedb::Transaction;
use std::collections::BTreeMap;

const MISMATCHES_REPORTED: usize = 10;

/// What the upgrade to protocol version 16 did to the masternode identities.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::execution::platform_events) struct MasternodePayoutKeysReconciliation {
    /// Masternodes in the full list.
    pub masternodes: usize,
    /// Owner identities with a key change.
    pub owner_identities_changed: usize,
    /// Operator identities whose TRANSFER keys changed.
    pub operator_identities_changed: usize,
    /// Reconciled owners paid to a script.
    pub owner_script_payouts: usize,
    /// Reconciled operators paid to a script.
    pub operator_script_payouts: usize,
    /// Existing owner identities without one supported payout.
    pub owners_without_a_single_payout: usize,
    /// Current operator identities with a disabled operator key.
    pub returned_to_operator_identities: usize,
    /// Disabled BLS keys restored on returned-to operator identities.
    pub operator_keys_re_enabled: usize,
    /// Masternodes with an owner address but no owner keys.
    pub owners_without_identity: usize,
    /// Masternodes without current operator keys.
    pub operators_without_identity: usize,
}

impl<C: CoreRPCLike> Platform<C> {
    /// Reconciles payout keys against the committed Core list on activation of protocol version 16.
    pub(in crate::execution::platform_events) fn reconcile_masternode_payout_keys_with_core(
        &self,
        block_platform_state: &PlatformState,
        core_height: u32,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<MasternodePayoutKeysReconciliation, Error> {
        // From the first block, so every masternode at `core_height` is in `added_mns`.
        let core_list = self
            .core_rpc
            .get_protx_diff_with_masternodes(None, core_height)
            .inspect_err(|error| {
                tracing::error!(
                    core_height,
                    ?error,
                    "could not read Dash Core's masternode list to reconcile masternode payout keys"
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
            .map(|mn| (mn.pro_tx_hash, mn))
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
                not_in_core
                    .iter()
                    .take(MISMATCHES_REPORTED)
                    .collect::<Vec<_>>(),
                not_listed.len(),
                not_listed
                    .iter()
                    .take(MISMATCHES_REPORTED)
                    .collect::<Vec<_>>(),
            );
            tracing::error!(core_height, "{message}");
            return Err(ExecutionError::CorruptedCachedState(message).into());
        }

        // Missing identities are part of the agreed Drive state. Unlike a disagreement
        // about membership, their absence cannot make nodes reconcile different keys.
        let read_keys = |identity_id| {
            self.drive
                .fetch_identity_keys::<KeyIDIdentityPublicKeyPairBTreeMap>(
                    IdentityKeysRequest {
                        identity_id,
                        request_type: KeyRequestType::AllKeys,
                        limit: None,
                        offset: None,
                    },
                    Some(transaction),
                    platform_version,
                )
        };
        let mut pending = Vec::new();
        let reconcile =
            |id,
             keys: &KeyIDIdentityPublicKeyPairBTreeMap,
             payout,
             pending: &mut Vec<_>|
             -> Result<usize, Error> {
                let mut last_key_id = keys.keys().next_back().copied().ok_or(
                    ExecutionError::CorruptedCodeExecution(
                        "expected keys for a masternode payout reconciliation",
                    ),
                )?;
                let mut changes = MasternodeKeyChanges::default();
                Self::reconcile_payout_keys(
                    keys,
                    payout,
                    &mut last_key_id,
                    &mut changes,
                    platform_version,
                )?;
                if changes == MasternodeKeyChanges::default() {
                    return Ok(0);
                }
                pending.push((id, changes));
                Ok(1)
            };
        let mut report = MasternodePayoutKeysReconciliation {
            masternodes: listed_by_core,
            ..Default::default()
        };
        for (pro_tx_hash, core) in core_masternodes {
            let stored =
                stored_list
                    .get(&pro_tx_hash)
                    .ok_or(ExecutionError::CorruptedCodeExecution(
                        "missing stored masternode after matching Core membership",
                    ))?;
            let owner_id = pro_tx_hash.to_byte_array();
            let owner_keys = read_keys(owner_id)?;
            if owner_keys.is_empty() {
                if core.state.owner_address.is_some() {
                    tracing::warn!(
                        %pro_tx_hash,
                        "masternode has an owner address and no owner identity; \
                         its payout key is not reconciled"
                    );
                    report.owners_without_identity += 1;
                }
            } else {
                let payout = owner_payout(&core.state);
                report.owner_identities_changed +=
                    reconcile(owner_id, &owner_keys, payout, &mut pending)?;
                match payout {
                    Some(MasternodePayout::P2sh(_)) => report.owner_script_payouts += 1,
                    None => report.owners_without_a_single_payout += 1,
                    Some(MasternodePayout::P2pkh(_)) => {}
                }
            }

            // Core can print the basic encoding of an operator key whose legacy bytes
            // still name the identity. Only the stored key identifies that operator.
            let operator_id =
                Self::get_operator_identifier_from_masternode_list_item(stored, platform_version)?
                    .to_buffer();
            let operator_keys = read_keys(operator_id)?;
            if operator_keys.is_empty() {
                tracing::warn!(
                    %pro_tx_hash,
                    "masternode has no operator identity; its payout key is not reconciled"
                );
                report.operators_without_identity += 1;
                continue;
            }
            // A disabled current operator key marks a return under an earlier protocol.
            // Keep the operator's own TRANSFER keys and defer clearing the marker until
            // every identity has been read.
            let mut changes = MasternodeKeyChanges::default();
            changes.to_re_enable.extend(
                operator_keys
                    .iter()
                    .filter(|(_, key)| {
                        key.key_type() == KeyType::BLS12_381
                            && key.data().as_slice() == stored.state.pub_key_operator
                            && key.is_disabled()
                    })
                    .map(|(id, _)| *id),
            );
            if !changes.to_re_enable.is_empty() {
                report.returned_to_operator_identities += 1;
                report.operator_keys_re_enabled += changes.to_re_enable.len();
                pending.push((operator_id, changes));
                continue;
            }
            let payout = typed_payout(core.state.operator_payout_address.as_ref());
            report.operator_identities_changed +=
                reconcile(operator_id, &operator_keys, payout, &mut pending)?;
            if matches!(payout, Some(MasternodePayout::P2sh(_))) {
                report.operator_script_payouts += 1;
            }
        }

        // Read every departure marker before applying any changes. Preserve ProTx hash
        // order and, within each masternode, owner before operator.
        let mut operations = Vec::new();
        for (id, changes) in pending {
            changes.queue(id, &mut operations);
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
            masternodes = report.masternodes,
            owner_identities_changed = report.owner_identities_changed,
            operator_identities_changed = report.operator_identities_changed,
            owner_script_payouts = report.owner_script_payouts,
            operator_script_payouts = report.operator_script_payouts,
            owners_without_a_single_payout = report.owners_without_a_single_payout,
            returned_to_operator_identities = report.returned_to_operator_identities,
            operator_keys_re_enabled = report.operator_keys_re_enabled,
            owners_without_identity = report.owners_without_identity,
            operators_without_identity = report.operators_without_identity,
            "reconciled the payout keys of the masternode identities with Dash Core"
        );
        Ok(report)
    }
}

#[cfg(test)]
mod tests;
