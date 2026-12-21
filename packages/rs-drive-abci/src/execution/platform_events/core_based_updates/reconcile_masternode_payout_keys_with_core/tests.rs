use super::MasternodePayoutKeysReconciliation as Report;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::masternode::payout_address::stored_payout_address;
use crate::platform_types::platform_state::platform_state_for_saving::v2::serialize_masternode_entry;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::address::Payload;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{Address, Network, ProTxHash, ScriptBuf, ScriptHash, Txid};
use dpp::dashcore_rpc::json::{
    DMNPayout, DMNState, MasternodeListDiff, MasternodeListItem, MasternodeType,
};
use dpp::dashcore_rpc::Error as CoreRpcError;
use dpp::identifier::{Identifier, MasternodeIdentifiers};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::{KeyType, Purpose};
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use drive::grovedb::Transaction;
use drive::util::batch::{DriveOperation, IdentityOperationType};
use std::net::SocketAddr;

type TestPlatform = TempPlatform<MockCoreRPCLike>;
const HEIGHT: u32 = 1000;
const HASH: [u8; 20] = [0xa1; 20];
fn masternode(id: u8, operator_payout: Option<u8>) -> MasternodeListItem {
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
            pub_key_operator: vec![id; 48],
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

fn script_node(id: u8) -> MasternodeListItem {
    let mut mn = masternode(id, None);
    mn.state.payout_address = Some(Address::new(
        Network::Mainnet,
        Payload::ScriptHash(ScriptHash::from_byte_array(HASH)),
    ));
    mn.state.operator_payout_address = mn.state.payout_address.clone();
    mn
}

fn full(added_mns: Vec<MasternodeListItem>) -> MasternodeListDiff {
    MasternodeListDiff {
        base_height: 1,
        block_height: HEIGHT,
        added_mns,
        removed_mns: vec![],
        updated_mns: vec![],
    }
}

fn setup(
    listed: Vec<MasternodeListItem>,
    answer: Result<MasternodeListDiff, CoreRpcError>,
) -> (TestPlatform, PlatformState) {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(15)
        .build_with_mock_rpc()
        .set_genesis_state();
    platform
        .core_rpc
        .expect_get_protx_diff_with_masternodes()
        .once()
        .return_once(move |_, _| Ok(full(listed)));
    platform
        .core_rpc
        .expect_get_protx_diff_with_masternodes()
        .once()
        .return_once(move |base, block| {
            assert_eq!((base, block), (None, HEIGHT));
            answer
        });
    let tx = platform.drive.grove.start_transaction();
    let mut state = platform.state.load().as_ref().clone();
    platform
        .update_masternode_list(
            None,
            &mut state,
            HEIGHT,
            true,
            &BlockInfo {
                height: 1,
                core_height: HEIGHT,
                ..Default::default()
            },
            &tx,
            PlatformVersion::get(15).unwrap(),
        )
        .unwrap();
    state.mark_saved();
    platform
        .drive
        .grove
        .commit_transaction(tx)
        .unwrap()
        .unwrap();
    (platform, state)
}

fn listed(nodes: Vec<MasternodeListItem>) -> (TestPlatform, PlatformState) {
    setup(nodes.clone(), Ok(full(nodes)))
}

fn entries(state: &PlatformState) -> Vec<Vec<u8>> {
    state
        .full_masternode_list()
        .values()
        .map(|mn| serialize_masternode_entry(mn, PlatformVersion::latest()).unwrap())
        .collect()
}

fn reconcile(
    platform: &TestPlatform,
    state: &PlatformState,
    tx: &Transaction,
) -> Result<Report, Error> {
    let before = entries(state);
    let result = platform.reconcile_masternode_payout_keys_with_core(
        state,
        HEIGHT,
        &BlockInfo {
            height: 2,
            core_height: HEIGHT + 1,
            ..Default::default()
        },
        tx,
        PlatformVersion::latest(),
    );
    assert_eq!(entries(state), before);
    assert!(!state.heavy_fields_dirty);
    assert!(state.masternode_changes.upserted.is_empty());
    result
}

fn root(platform: &TestPlatform, tx: &Transaction) -> [u8; 32] {
    platform
        .drive
        .grove
        .root_hash(Some(tx), &PlatformVersion::latest().drive.grove_version)
        .unwrap()
        .unwrap()
}

fn operator(mn: &MasternodeListItem) -> [u8; 32] {
    Identifier::create_operator_identifier(&mn.pro_tx_hash.into(), &mn.state.pub_key_operator)
        .to_buffer()
}

fn keys(
    platform: &TestPlatform,
    tx: &Transaction,
    identity_id: [u8; 32],
) -> KeyIDIdentityPublicKeyPairBTreeMap {
    platform
        .drive
        .fetch_identity_keys(
            IdentityKeysRequest {
                identity_id,
                request_type: KeyRequestType::AllKeys,
                limit: None,
                offset: None,
            },
            Some(tx),
            PlatformVersion::latest(),
        )
        .unwrap()
}

fn check_fleet(count: u8) {
    let fleet: Vec<_> = (1..=count).map(script_node).collect();
    let (platform, state) = listed(fleet.clone());
    let tx = platform.drive.grove.start_transaction();
    let n = usize::from(count);
    assert_eq!(
        reconcile(&platform, &state, &tx).unwrap(),
        Report {
            masternodes: n,
            owner_identities_changed: n,
            operator_identities_changed: n,
            owner_script_payouts: n,
            operator_script_payouts: n,
            ..Default::default()
        }
    );
    for mn in fleet {
        for (id, old) in [(mn.pro_tx_hash.to_byte_array(), 0), (operator(&mn), 1)] {
            let keys = keys(&platform, &tx, id);
            assert_eq!(keys.len(), 3);
            assert!(keys[&old].is_disabled());
            assert_eq!(keys[&old].key_type(), KeyType::ECDSA_HASH160);
            assert_eq!(keys[&old].data().as_slice(), HASH);
            assert_eq!(keys[&2].purpose(), Purpose::TRANSFER);
            assert_eq!(keys[&2].key_type(), KeyType::BIP13_SCRIPT_HASH);
            assert_eq!(keys[&2].data().as_slice(), HASH);
            assert!(!keys[&2].is_disabled());
        }
    }
}

#[test]
fn should_give_script_hash_keys_to_owners_and_operators_core_pays_to_a_script() {
    check_fleet(1)
}

#[test]
fn should_reconcile_a_fleet_that_shares_one_script_payout_in_one_batch() {
    check_fleet(20)
}

fn list_node(id: u8, entries: usize) -> MasternodeListItem {
    let mut mn = masternode(id, None);
    mn.state.payout_address = None;
    mn.state.payouts = Some(
        (0..entries)
            .map(|i| DMNPayout {
                address: None,
                script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([0xa1 + i as u8; 20])),
                reward: if entries == 1 { 10000 } else { 5000 },
            })
            .collect(),
    );
    mn
}

#[test]
fn should_create_a_shared_script_hash_tree_for_twenty_owners_in_one_batch() {
    let fleet: Vec<_> = (1..=20).map(|id| list_node(id, 1)).collect();
    let owners: Vec<_> = fleet
        .iter()
        .map(|mn| mn.pro_tx_hash.to_byte_array())
        .collect();
    let (platform, state) = listed(fleet);
    let tx = platform.drive.grove.start_transaction();

    // Unlike scalar payouts, sole script entries produced no TRANSFER key at version 15.
    for &owner in &owners {
        assert!(keys(&platform, &tx, owner)
            .values()
            .all(|key| key.purpose() != Purpose::TRANSFER));
    }
    assert!(!platform
        .drive
        .has_non_unique_public_key_hash(HASH, Some(&tx), &PlatformVersion::get(15).unwrap().drive)
        .unwrap());

    assert_eq!(
        reconcile(&platform, &state, &tx).unwrap(),
        Report {
            masternodes: owners.len(),
            owner_identities_changed: owners.len(),
            owner_script_payouts: owners.len(),
            ..Default::default()
        }
    );
    assert_eq!(
        platform
            .drive
            .fetch_identity_ids_by_non_unique_public_key_hash(
                HASH,
                None,
                None,
                Some(&tx),
                PlatformVersion::latest(),
            )
            .unwrap(),
        owners
    );
    for owner in owners {
        let keys = keys(&platform, &tx, owner);
        let payout = &keys[&2];
        assert_eq!(payout.purpose(), Purpose::TRANSFER);
        assert_eq!(payout.key_type(), KeyType::BIP13_SCRIPT_HASH);
        assert_eq!(payout.data().as_slice(), HASH);
        assert!(!payout.is_disabled());
    }
}

#[test]
fn should_give_a_key_to_an_owner_whose_only_list_entry_pays_a_script() {
    let (platform, state) = listed(vec![list_node(2, 1)]);
    let tx = platform.drive.grove.start_transaction();
    assert_eq!(keys(&platform, &tx, [2; 32]).len(), 1);
    let report = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(report.owner_identities_changed, 1);
    assert_eq!(report.owner_script_payouts, 1);
    let keys = keys(&platform, &tx, [2; 32]);
    assert_eq!(keys[&2].key_type(), KeyType::BIP13_SCRIPT_HASH);
    assert_eq!(keys[&2].data().as_slice(), HASH);
    assert!(!keys[&2].is_disabled());
}

#[test]
fn should_change_nothing_for_key_hash_payouts_and_split_lists() {
    let (platform, state) = listed(vec![masternode(1, Some(8)), list_node(2, 2)]);
    let tx = platform.drive.grove.start_transaction();
    let before = root(&platform, &tx);
    assert_eq!(
        reconcile(&platform, &state, &tx).unwrap(),
        Report {
            masternodes: 2,
            owners_without_a_single_payout: 1,
            ..Default::default()
        }
    );
    assert_eq!(root(&platform, &tx), before);
}

fn disable_operator(platform: &TestPlatform, tx: &Transaction, id: [u8; 32]) {
    platform
        .drive
        .apply_drive_operations(
            vec![DriveOperation::IdentityOperation(
                IdentityOperationType::DisableIdentityKeys {
                    identity_id: id,
                    keys_ids: vec![0],
                },
            )],
            true,
            &BlockInfo::default(),
            Some(tx),
            PlatformVersion::latest(),
        )
        .unwrap();
}

#[test]
fn should_re_enable_the_operator_key_of_a_returned_to_identity_and_keep_its_transfer_keys() {
    let mn = script_node(1);
    let id = operator(&mn);
    let (platform, state) = listed(vec![mn]);
    let tx = platform.drive.grove.start_transaction();
    disable_operator(&platform, &tx, id);
    let mut expected = keys(&platform, &tx, id);
    assert!(expected[&0].is_disabled());
    expected.get_mut(&0).unwrap().remove_disabled_at();
    let report = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(report.returned_to_operator_identities, 1);
    assert_eq!(report.operator_keys_re_enabled, 1);
    assert_eq!(report.operator_identities_changed, 0);
    assert_eq!(keys(&platform, &tx, id), expected);
}

#[test]
fn should_reconcile_the_same_identities_whether_or_not_operator_keys_are_re_enabled() {
    let fleet = vec![script_node(1), script_node(2), script_node(3)];
    let (platform, state) = listed(fleet.clone());
    let tx = platform.drive.grove.start_transaction();
    for mn in [&fleet[0], &fleet[2]] {
        disable_operator(&platform, &tx, operator(mn));
    }
    let report = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(
        report,
        Report {
            masternodes: 3,
            owner_identities_changed: 3,
            operator_identities_changed: 1,
            owner_script_payouts: 3,
            operator_script_payouts: 1,
            returned_to_operator_identities: 2,
            operator_keys_re_enabled: 2,
            ..Default::default()
        }
    );
    for mn in &fleet {
        let owner = keys(&platform, &tx, mn.pro_tx_hash.to_byte_array());
        assert!(owner[&0].is_disabled());
        assert_eq!(owner[&2].key_type(), KeyType::BIP13_SCRIPT_HASH);
        assert!(!owner[&2].is_disabled());
        let op = keys(&platform, &tx, operator(mn));
        assert!(!op[&0].is_disabled());
        if mn.pro_tx_hash == fleet[1].pro_tx_hash {
            assert!(op[&1].is_disabled());
            assert_eq!(op[&2].key_type(), KeyType::BIP13_SCRIPT_HASH);
            assert!(!op[&2].is_disabled());
        } else {
            assert_eq!(op.len(), 2);
            assert_eq!(op[&1].key_type(), KeyType::ECDSA_HASH160);
            assert!(!op[&1].is_disabled());
        }
    }
}

#[test]
fn should_derive_the_operator_identity_from_the_stored_operator_key() {
    let mut legacy = script_node(1);
    legacy.state.pub_key_operator = hex::decode(
        "06ebb5ebd9079d73577e0900c9c10139d7d7213247e32b9b\
         8823cd80e6a18e16a497ac57508e23b4a0e0510bfc880ad9",
    )
    .unwrap();
    let mut basic = legacy.clone();
    basic.state.pub_key_operator[0] = 0x86;
    let (platform, state) = setup(vec![legacy.clone()], Ok(full(vec![basic.clone()])));
    let tx = platform.drive.grove.start_transaction();
    assert_eq!(
        reconcile(&platform, &state, &tx)
            .unwrap()
            .operator_identities_changed,
        1
    );
    assert_eq!(
        keys(&platform, &tx, operator(&legacy))[&2].key_type(),
        KeyType::BIP13_SCRIPT_HASH
    );
    assert!(keys(&platform, &tx, operator(&basic)).is_empty());
}

fn missing(owner: bool) {
    let mn = script_node(1);
    let mut initial = mn.clone();
    if owner {
        initial.state.owner_address = None;
    } else {
        initial.state.pub_key_operator = vec![8; 48];
    }
    let (platform, mut state) = setup(
        vec![initial, script_node(2)],
        Ok(full(vec![mn.clone(), script_node(2)])),
    );
    state.insert_masternode(mn.clone());
    state.mark_saved();
    let tx = platform.drive.grove.start_transaction();
    let report = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(report.owners_without_identity, usize::from(owner));
    assert_eq!(report.operators_without_identity, usize::from(!owner));
    assert_eq!(report.owner_identities_changed, 2 - usize::from(owner));
    assert_eq!(report.operator_identities_changed, 2 - usize::from(!owner));
    assert!(keys(&platform, &tx, if owner { [1; 32] } else { operator(&mn) }).is_empty());
    assert_eq!(
        keys(&platform, &tx, [2; 32])[&2].key_type(),
        KeyType::BIP13_SCRIPT_HASH
    );
}
#[test]
fn should_skip_and_count_a_masternode_without_an_owner_identity() {
    missing(true)
}
#[test]
fn should_skip_and_count_a_masternode_without_an_operator_identity() {
    missing(false)
}

fn failure(answer: Result<MasternodeListDiff, CoreRpcError>) -> Error {
    let (platform, state) = setup(vec![script_node(1)], answer);
    let tx = platform.drive.grove.start_transaction();
    let before = root(&platform, &tx);
    let error = reconcile(&platform, &state, &tx).unwrap_err();
    assert_eq!(root(&platform, &tx), before);
    error
}
#[test]
fn should_fail_when_core_cannot_answer() {
    assert!(matches!(
        failure(Err(CoreRpcError::UnexpectedStructure("refused".into()))),
        Error::CoreRpc(_)
    ));
}
#[test]
fn should_fail_when_core_removes_or_updates_masternodes() {
    let mn = script_node(1);
    let mut removes = full(vec![mn.clone()]);
    removes.removed_mns.push(mn.pro_tx_hash);
    let mut updates = full(vec![mn.clone()]);
    updates
        .updated_mns
        .push((mn.pro_tx_hash, serde_json::from_str("{}").unwrap()));
    for answer in [removes, updates] {
        assert!(matches!(
            failure(Ok(answer)),
            Error::Execution(ExecutionError::DashCoreBadResponseError(_))
        ));
    }
}
#[test]
fn should_fail_when_core_lists_a_masternode_twice() {
    assert!(matches!(
        failure(Ok(full(vec![script_node(1); 2]))),
        Error::Execution(ExecutionError::DashCoreBadResponseError(_))
    ));
}
#[test]
fn should_fail_when_core_lists_other_masternodes() {
    for list in [
        vec![],
        vec![script_node(2)],
        vec![script_node(1), script_node(2)],
    ] {
        assert!(matches!(
            failure(Ok(full(list))),
            Error::Execution(ExecutionError::CorruptedCachedState(_))
        ));
    }
}

#[test]
fn should_write_nothing_the_second_time() {
    let (mut platform, state) = listed(vec![script_node(1)]);
    platform
        .core_rpc
        .expect_get_protx_diff_with_masternodes()
        .once()
        .return_once(|_, _| Ok(full(vec![script_node(1)])));
    let tx = platform.drive.grove.start_transaction();
    let first = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(first.returned_to_operator_identities, 0);
    let once = root(&platform, &tx);
    let report = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(
        (
            report.owner_identities_changed,
            report.operator_identities_changed
        ),
        (0, 0)
    );
    assert_eq!(report.operator_keys_re_enabled, 0);
    assert_eq!(root(&platform, &tx), once);
}

#[test]
fn should_treat_a_returned_to_identity_as_current_once_its_operator_key_is_enabled() {
    let id = operator(&script_node(1));
    let (mut platform, state) = listed(vec![script_node(1)]);
    platform
        .core_rpc
        .expect_get_protx_diff_with_masternodes()
        .once()
        .return_once(|_, _| Ok(full(vec![script_node(1)])));
    let tx = platform.drive.grove.start_transaction();
    disable_operator(&platform, &tx, id);
    let first = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(first.operator_keys_re_enabled, 1);
    assert!(!keys(&platform, &tx, id)[&1].is_disabled());

    // A second call in this transaction sees the enabled key. A retried round starts fresh.
    let second = reconcile(&platform, &state, &tx).unwrap();
    assert_eq!(second.returned_to_operator_identities, 0);
    assert_eq!(second.operator_keys_re_enabled, 0);
    assert_eq!(second.operator_identities_changed, 1);
    let after = keys(&platform, &tx, id);
    assert!(after[&1].is_disabled());
    assert_eq!(after[&2].key_type(), KeyType::BIP13_SCRIPT_HASH);
    assert!(!after[&2].is_disabled());
}

#[test]
fn should_ask_core_once_about_the_last_committed_core_height() {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(15)
        .build_with_mock_rpc()
        .set_genesis_state();
    let mut state = platform.state.load().as_ref().clone();
    state.set_genesis_block_info(Some(BlockInfo {
        core_height: HEIGHT,
        ..Default::default()
    }));
    state.mark_saved();
    let committed_height = state.last_committed_core_height();
    platform
        .core_rpc
        .expect_get_protx_diff_with_masternodes()
        .withf(move |base, block| base.is_none() && *block == committed_height)
        .once()
        .return_once(|_, _| Ok(full(vec![])));
    let tx = platform.drive.grove.start_transaction();
    assert_eq!(
        reconcile(&platform, &state, &tx).unwrap(),
        Report::default()
    );
}

#[test]
fn should_not_change_the_platform_state() {
    let (platform, state) = listed(vec![script_node(1), list_node(2, 1)]);
    let tx = platform.drive.grove.start_transaction();
    assert_eq!(
        reconcile(&platform, &state, &tx)
            .unwrap()
            .owner_identities_changed,
        2
    );
}
