use super::is_basic_re_encoding_of_legacy_key;
use crate::error::Error;
use crate::execution::types::update_state_masternode_list_outcome;
use crate::platform_types::masternode::payout_address::with_stored_payout_addresses;
use crate::platform_types::masternode::v0::MasternodeStateV0;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;

use crate::platform_types::validator_set::v0::ValidatorSetV0Getters;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::{ProTxHash, QuorumHash};
use dpp::dashcore_rpc::dashcore_rpc_json::{
    DMNState, DMNStateDiff, MasternodeListDiff, MasternodeListItem,
};
use dpp::version::PlatformVersion;
use drive::drive::system::core_fork_activations::CoreFork;
use drive::grovedb::Transaction;
use std::collections::{BTreeMap, BTreeSet};

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// The quorum hashes of the validator sets the masternode is a member of.
    fn validator_sets_with_member_v3(
        state: &PlatformState,
        pro_tx_hash: &ProTxHash,
    ) -> Vec<QuorumHash> {
        state
            .validator_sets()
            .iter()
            .filter(|(_, validator_set)| validator_set.members().contains_key(pro_tx_hash))
            .map(|(quorum_hash, _)| *quorum_hash)
            .collect()
    }

    /// Remove a masternode from every validator set it is a member of.
    ///
    /// Only the validator sets that list the masternode are touched, so only
    /// their entries are rewritten by the per-entry store.
    fn remove_masternode_in_validator_sets_v3(pro_tx_hash: &ProTxHash, state: &mut PlatformState) {
        for quorum_hash in Self::validator_sets_with_member_v3(state, pro_tx_hash) {
            if let Some(validator_set) = state.validator_set_mut(&quorum_hash) {
                validator_set.members_mut().remove(pro_tx_hash);
            }
        }
    }

    /// Updates a masternode in the validator sets.
    ///
    /// This function updates the properties of the masternode that matches the given `pro_tx_hash`.
    /// The ban status and service address are updated based on the provided `dmn_state_diff`
    /// information, the platform P2P and HTTP ports from `new_platform_ports`.
    ///
    /// # Arguments
    ///
    /// * `pro_tx_hash` - The `ProTxHash` of the masternode to be updated
    /// * `dmn_state_diff` - The `DMNStateDiff` containing the updated masternode information
    /// * `new_platform_ports` - The platform ports that resolve to a new value in the updated
    ///   masternode state
    /// * `state` - The platform state whose validator sets are updated; only the
    ///   sets that list the masternode are touched
    fn update_masternode_in_validator_sets_v3(
        pro_tx_hash: &ProTxHash,
        dmn_state_diff: &DMNStateDiff,
        new_platform_ports: PlatformPorts,
        state: &mut PlatformState,
    ) {
        for quorum_hash in Self::validator_sets_with_member_v3(state, pro_tx_hash) {
            let Some(validator_set) = state.validator_set_mut(&quorum_hash) else {
                continue;
            };
            let Some(validator) = validator_set.members_mut().get_mut(pro_tx_hash) else {
                continue;
            };
            if let Some(maybe_ban_height) = dmn_state_diff.pose_ban_height {
                // the ban_height was changed
                validator.is_banned = maybe_ban_height.is_some();
            }
            if let Some(address) = dmn_state_diff.service {
                validator.node_ip = address.ip().to_string();
            }

            if let Some(p2p_port) = new_platform_ports.p2p {
                validator.platform_p2p_port = p2p_port;
            }

            if let Some(http_port) = new_platform_ports.http {
                validator.platform_http_port = http_port;
            }
        }
    }

    /// Whether applying `updated_mns` would change any item of `masternode_list`.
    ///
    /// Core reports a masternode as updated whenever any field of its state
    /// moved, including the payment and penalty fields — last paid height,
    /// consecutive payments, PoSe penalty — that change on nearly every Core
    /// block and that the stored item does not keep. Applying each diff to a
    /// copy tells the two apart.
    fn any_stored_masternode_changes_v3(
        masternode_list: &BTreeMap<ProTxHash, MasternodeListItem>,
        updated_mns: &[(ProTxHash, DMNStateDiff)],
    ) -> bool {
        updated_mns.iter().any(|(pro_tx_hash, state_diff)| {
            masternode_list.get(pro_tx_hash).is_some_and(|item| {
                apply_diff_in_stored_form(&item.state, state_diff)
                    != legacy_stored_form(item.state.clone())
            })
        })
    }

    /// Clears `pub_key_operator` in each entry of `updated_mns` whose reported key is the key
    /// `masternode_list` already holds for that masternode, once Dash Core's V24 is recorded as
    /// active: the same bytes, or the basic-scheme encoding of the key the stored bytes encode in
    /// the legacy scheme.
    ///
    /// Once V24 is active, Core re-serializes a legacy-scheme operator key in the basic scheme
    /// when it raises a masternode's state version, and reports the new bytes as a changed key.
    /// The key is the same, so the masternode keeps the operator identity derived from the
    /// stored bytes. Before V24 every entry stays as Core reports it.
    ///
    /// V24 is read from the Core fork record, at most once and only when an entry would be
    /// cleared. This runs inside `update_core_info`, after it recorded the forks active at
    /// `core_block_height` and only when that height moved, so the record answers for this very
    /// height, as Core would.
    fn drop_unchanged_operator_keys_v3(
        &self,
        masternode_list: &BTreeMap<ProTxHash, MasternodeListItem>,
        updated_mns: &mut [(ProTxHash, DMNStateDiff)],
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let mut v24_active = false;
        for (pro_tx_hash, state_diff) in updated_mns.iter_mut() {
            let (Some(masternode), Some(new_key)) = (
                masternode_list.get(pro_tx_hash),
                state_diff.pub_key_operator.as_deref(),
            ) else {
                continue;
            };
            let stored_key = masternode.state.pub_key_operator.as_slice();
            if new_key != stored_key && !is_basic_re_encoding_of_legacy_key(stored_key, new_key) {
                continue;
            }
            if !v24_active {
                if self
                    .drive
                    .fetch_core_fork_activation_height(
                        CoreFork::V24,
                        Some(transaction),
                        platform_version,
                    )?
                    .is_none()
                {
                    return Ok(());
                }
                v24_active = true;
            }
            state_diff.pub_key_operator = None;
        }
        Ok(())
    }

    /// Stores the same entries as generation 2 and returns typed payouts to the identity updates.
    ///
    /// A diff's operator payout reaches the stored list and the identity updates. Core empties
    /// the payout on every operator key change and prints no field for that, and it prints a
    /// payout only when it differs between the diff's two Core heights, so a key change printed
    /// without a payout does not tell whether the new operator set one again in between, maybe
    /// the very payout the masternode had. For such an entry the payout is Core's for that
    /// masternode at `core_block_height` (`get_masternode_state`, `protx info` at that chain
    /// locked height), `Some(None)` when it has none: the new operator never starts with the
    /// previous operator's payout, nor without its own. Core is asked about no other entry, and
    /// not about a masternode Platform does not list, whose entry applies nothing; a Core error
    /// fails the update. Nor is it asked about a masternode without a stored payout, whose payout
    /// is `Some(None)`: the stored payout is Core's at the diff's base height, and Core prints
    /// every change to a non-empty payout. A diff applies with `DMNState::apply_diff`, which
    /// keeps a stored revived height the diff does not print.
    ///
    /// An operator key Core only re-encoded is the stored key, and is dropped from its entry
    /// first, so a re-encode is never read as a key change.
    pub(super) fn update_state_masternode_list_v3(
        &self,
        state: &mut PlatformState,
        core_block_height: u32,
        start_from_scratch: bool,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<update_state_masternode_list_outcome::v0::UpdateStateMasternodeListOutcome, Error>
    {
        let previous_core_height = if start_from_scratch {
            // baseBlock must be a chain height and not 0
            None
        } else {
            let state_core_height = state.last_committed_core_height();
            if core_block_height == state_core_height {
                return Ok(update_state_masternode_list_outcome::v0::UpdateStateMasternodeListOutcome::default());
                // no need to do anything
            }
            Some(state_core_height)
        };

        // Identity updates need the payout kind, even if the stored hash is unchanged.
        let mut core_diff = self
            .core_rpc
            .get_protx_diff_with_masternodes(previous_core_height, core_block_height)?;
        if !start_from_scratch {
            self.drop_unchanged_operator_keys_v3(
                state.full_masternode_list(),
                &mut core_diff.updated_mns,
                transaction,
                platform_version,
            )?;
            for (pro_tx_hash, state_diff) in &mut core_diff.updated_mns {
                if state_diff.pub_key_operator.is_none()
                    || state_diff.operator_payout_address.is_some()
                {
                    continue;
                }
                let Some(masternode) = state.full_masternode_list().get(pro_tx_hash) else {
                    continue;
                };
                if masternode.state.operator_payout_address.is_none() {
                    state_diff.operator_payout_address = Some(None);
                    continue;
                }
                let core_state = self
                    .core_rpc
                    .get_masternode_state(pro_tx_hash, core_block_height)
                    .inspect_err(|error| {
                        tracing::error!(
                            %pro_tx_hash,
                            core_block_height,
                            ?error,
                            "could not read the operator payout of a masternode whose operator key changed"
                        )
                    })?;
                state_diff.operator_payout_address = Some(core_state.operator_payout_address);
            }
        }
        // Only the normalized copy may affect the platform state and its dirty flags.
        let stored_diff = with_stored_payout_addresses(core_diff.clone());
        let MasternodeListDiff {
            added_mns,
            removed_mns,
            updated_mns,
            ..
        } = &stored_diff;

        // Core advances a block without any stored masternode field changing far
        // more often than not: on mainnet almost every block's diff is only the
        // payment fields of the masternode paid in it. Returning before the
        // first mutable borrow keeps the platform state clean, which is what
        // lets the block skip rewriting the full saved state (over a megabyte
        // on mainnet) to disk.
        if !start_from_scratch
            && added_mns.is_empty()
            && removed_mns.is_empty()
            && !Self::any_stored_masternode_changes_v3(state.full_masternode_list(), updated_mns)
        {
            return Ok(
                update_state_masternode_list_outcome::v0::UpdateStateMasternodeListOutcome {
                    masternode_list_diff: core_diff,
                    removed_masternodes: BTreeMap::new(),
                },
            );
        }

        // Every change below goes through an accessor that records which
        // masternode or validator set it touched, so the store writes only
        // those entries.
        if start_from_scratch {
            state.clear_masternode_lists();
        }

        for masternode in added_mns {
            let mut masternode = masternode.clone();
            masternode.state = in_stored_form(masternode.state);
            state.insert_masternode(masternode);
        }

        for (pro_tx_hash, state_diff) in updated_mns {
            let Some(mut masternode) = state.full_masternode_list().get(pro_tx_hash).cloned()
            else {
                continue;
            };
            // Old in-memory addresses were not persisted before version 1. Start
            // from the stored state so a running node and a restarted node agree.
            let previous_state = legacy_stored_form(masternode.state.clone());
            let updated_state = apply_diff_in_stored_form(&previous_state, state_diff);
            let is_hpmn = state.hpmn_masternode_list().contains_key(pro_tx_hash);
            let platform_ports_before = is_hpmn.then(|| PlatformPorts::of(&previous_state));
            let platform_ports = is_hpmn.then(|| PlatformPorts::of(&updated_state));
            if updated_state != previous_state {
                masternode.state = updated_state;
                state.insert_masternode(masternode);
            }
            // Only evonodes are validators.
            let (Some(platform_ports_before), Some(platform_ports)) =
                (platform_ports_before, platform_ports)
            else {
                continue;
            };
            // The ports are read from the updated state, not from the diff: an
            // ExtAddr evonode's port move reaches us only in `addresses`, and a
            // legacy evonode's diff lists there just the entries that changed.
            let new_platform_ports = changed_platform_ports(platform_ports_before, platform_ports);
            // the ban status, the IP and the platform P2P port are the only fields that are useful for
            // validators. If they change we need to update validator sets
            if state_diff.pose_ban_height.is_some()
                || state_diff.service.is_some()
                || new_platform_ports.p2p.is_some()
            {
                // we updated the ban status the IP or the platform port, we need to update the validator in the validator list
                Self::update_masternode_in_validator_sets_v3(
                    pro_tx_hash,
                    state_diff,
                    new_platform_ports,
                    state,
                );
            }
        }

        for pro_tx_hash in removed_mns {
            Self::remove_masternode_in_validator_sets_v3(pro_tx_hash, state);
        }

        let deleted_masternodes = removed_mns.iter().copied().collect::<BTreeSet<ProTxHash>>();

        let mut removed_masternodes = BTreeMap::new();

        for key in deleted_masternodes {
            if let Some(value) = state.remove_masternode(&key) {
                removed_masternodes.insert(key, value);
            }
        }

        Ok(
            update_state_masternode_list_outcome::v0::UpdateStateMasternodeListOutcome {
                masternode_list_diff: core_diff,
                removed_masternodes,
            },
        )
    }
}

/// The ports of `after` that resolve to a value other than in `before`.
///
/// A port that stops resolving is not reported, so the validator keeps its
/// last known port.
fn changed_platform_ports(before: PlatformPorts, after: PlatformPorts) -> PlatformPorts {
    PlatformPorts {
        p2p: after.p2p.filter(|_| after.p2p != before.p2p),
        http: after.http.filter(|_| after.http != before.http),
    }
}

/// The old persisted state, without transient address or payout lists.
fn legacy_stored_form(state: DMNState) -> DMNState {
    MasternodeStateV0::from(state).into()
}

/// Resolves nested ports into the unchanged persisted fields. The global
/// converters stay literal so earlier protocol generations keep their behavior.
fn in_stored_form(mut state: DMNState) -> DMNState {
    let p2p = state.platform_p2p_address().map(|(_, port)| port);
    let http = state.platform_http_address().map(|(_, port)| port);
    #[allow(deprecated)]
    {
        state.legacy_platform_p2p_port = p2p.or(state.legacy_platform_p2p_port);
        state.legacy_platform_http_port = http.or(state.legacy_platform_http_port);
    }
    legacy_stored_form(state)
}

fn apply_diff_in_stored_form(state: &DMNState, diff: &DMNStateDiff) -> DMNState {
    let mut updated = legacy_stored_form(state.clone());
    updated.apply_diff(diff.clone());
    in_stored_form(updated)
}

/// Platform ports resolved for this generation's validator updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlatformPorts {
    p2p: Option<u16>,
    http: Option<u16>,
}

impl PlatformPorts {
    fn of(state: &DMNState) -> Self {
        Self {
            p2p: state
                .platform_p2p_address()
                .and_then(|(_, port)| u16::try_from(port).ok()),
            http: state
                .platform_http_address()
                .and_then(|(_, port)| u16::try_from(port).ok()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_types::platform_state::platform_state_for_saving::v2::serialize_masternode_entry;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::dashcore_rpc::Error as CoreRpcError;
    use serde_json::json;

    const SCRIPT: &str = "8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm";

    fn list() -> MasternodeListDiff {
        serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/supporting_files/core_operator_payout_protx_list_diffs/v23.1.8/listdiff_1_302.json"
        )))
        .unwrap()
    }

    #[test]
    fn should_hand_the_identity_updates_core_addresses_and_store_only_their_bytes() {
        let mut list = list();
        list.added_mns[0].state.payout_address = Some(SCRIPT.parse().unwrap());
        list.added_mns[0].state.operator_payout_address = Some(SCRIPT.parse().unwrap());
        list.added_mns[1].state.payout_address = None;
        list.added_mns[1].state.payouts = Some(
            serde_json::from_value(
                json!([{"script":format!("a914{}87","a1".repeat(20)),"reward":10000}]),
            )
            .unwrap(),
        );
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let answer = list.clone();
        platform
            .core_rpc
            .expect_get_protx_diff_with_masternodes()
            .returning(move |_, _| Ok(answer.clone()));
        let transaction = platform.drive.grove.start_transaction();
        let mut state = platform.state.load().as_ref().clone();
        let mut old = state.clone();
        let version = PlatformVersion::latest();
        let pv15 = PlatformVersion::get(15).unwrap();
        let outcome = platform
            .update_state_masternode_list_v3(&mut state, 302, true, &transaction, version)
            .unwrap();
        platform
            .update_state_masternode_list_v2(&mut old, 302, true, &transaction, pv15)
            .unwrap();
        assert_eq!(outcome.masternode_list_diff.added_mns, list.added_mns);
        for (id, item) in state.full_masternode_list() {
            assert_eq!(
                serialize_masternode_entry(item, version).unwrap(),
                serialize_masternode_entry(&old.full_masternode_list()[id], pv15).unwrap()
            );
        }
    }

    fn check_operator_change(key_change: bool, fail: bool) {
        let mut list = list();
        let id = list.added_mns[0].pro_tx_hash;
        list.added_mns[0].state.operator_payout_address =
            Some("yb45GS2r4K4wtMN8eER2PTToFRyUzsehET".parse().unwrap());
        let mut reported = list.added_mns[0].state.clone();
        reported.operator_payout_address = Some(SCRIPT.parse().unwrap());
        let change = if key_change {
            json!({"pubKeyOperator":"45".repeat(48)})
        } else {
            json!({"operatorPayoutAddress":SCRIPT})
        };
        let diff = MasternodeListDiff {
            added_mns: vec![],
            removed_mns: vec![],
            updated_mns: vec![(id, serde_json::from_value(change).unwrap())],
            base_height: 302,
            block_height: 303,
        };
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        platform
            .core_rpc
            .expect_get_protx_diff_with_masternodes()
            .returning(move |_, height| {
                Ok(if height == 302 {
                    list.clone()
                } else {
                    diff.clone()
                })
            });
        platform
            .core_rpc
            .expect_get_masternode_state()
            .times(usize::from(key_change))
            .returning(move |hash, height| {
                assert_eq!((*hash, height), (id, 303));
                if fail {
                    Err(CoreRpcError::UnexpectedStructure("refused".into()))
                } else {
                    Ok(reported.clone())
                }
            });
        let transaction = platform.drive.grove.start_transaction();
        let mut state = platform.state.load().as_ref().clone();
        let version = PlatformVersion::latest();
        platform
            .update_state_masternode_list_v3(&mut state, 302, true, &transaction, version)
            .unwrap();
        state.mark_saved();
        let result =
            platform.update_state_masternode_list_v3(&mut state, 303, false, &transaction, version);
        if fail {
            assert!(result.is_err());
            return;
        }
        assert_eq!(
            result.unwrap().masternode_list_diff.updated_mns[0]
                .1
                .operator_payout_address,
            Some(Some(SCRIPT.parse().unwrap()))
        );
        if !key_change {
            assert!(!state.heavy_fields_dirty);
            assert!(state.masternode_changes.is_empty());
        }
    }

    #[test]
    fn should_leave_the_state_clean_and_still_report_a_same_hash_kind_change() {
        check_operator_change(false, false)
    }

    #[test]
    fn should_read_from_core_the_typed_payout_of_an_operator_key_change_printed_without_one() {
        check_operator_change(true, false);
        check_operator_change(true, true)
    }
}
