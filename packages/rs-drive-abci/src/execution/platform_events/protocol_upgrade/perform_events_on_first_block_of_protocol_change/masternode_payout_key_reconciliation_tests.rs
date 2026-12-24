//! Payout keys immediately after the upgrade ladder, before the block's own Core diff.
use super::operator_payout_reconciliation_tests::{
    platform_with_config_after_history, CoreCalls, COMMITTED_AT, UPGRADE_AT,
};
use crate::config::PlatformConfig;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::masternode::payout_address::{
    owner_payout, payout_hash, typed_payout, MasternodePayout,
};
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::{CoreRPCLike, DefaultCoreRPC, MockCoreRPCLike};
use crate::test::helpers::masternode_history::{committed_block, masternode, operator_key_changes};
use crate::test::helpers::setup::TempPlatform;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::address::{NetworkUnchecked, Payload};
use dpp::dashcore::{Address, Network, ProTxHash, ScriptHash};
use dpp::dashcore_rpc::json::{DMNStateDiff, MasternodeListItem};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identifier::{Identifier, MasternodeIdentifiers};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::{KeyType, Purpose};
use dpp::serialization::PlatformSerializable;
use dpp::version::PlatformVersion;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use drive::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap as Keys, KeyRequestType,
};
use drive::grovedb::Transaction;
use drive::query::DriveDocumentQuery;
use drive::util::batch::{DriveOperation, IdentityOperationType};
use std::collections::BTreeMap;
use std::env;
use std::error::Error as StdError;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tracing::{subscriber, Level};
use url::Url;

type Node = TempPlatform<MockCoreRPCLike>;

fn script(byte: u8) -> Address<NetworkUnchecked> {
    Address::new(
        Network::Mainnet,
        Payload::ScriptHash(ScriptHash::from_byte_array([byte; 20])),
    )
}

fn node(id: u8) -> MasternodeListItem {
    let mut mn = masternode(id, id, None);
    mn.state.payout_address = Some(script(0xa1));
    mn.state.operator_payout_address = Some(script(0xa2));
    mn
}

fn operator(mn: &MasternodeListItem) -> [u8; 32] {
    Identifier::create_operator_identifier(&mn.pro_tx_hash.into(), &mn.state.pub_key_operator)
        .to_buffer()
}

fn keys<C: CoreRPCLike>(
    platform: &Platform<C>,
    identity_id: [u8; 32],
    tx: Option<&Transaction>,
    version: &PlatformVersion,
) -> Keys {
    platform
        .drive
        .fetch_identity_keys(
            IdentityKeysRequest {
                identity_id,
                request_type: KeyRequestType::AllKeys,
                limit: None,
                offset: None,
            },
            tx,
            version,
        )
        .unwrap()
}

fn enabled(keys: &Keys) -> Vec<(KeyType, Vec<u8>)> {
    keys.values()
        .filter(|key| key.purpose() == Purpose::TRANSFER && !key.is_disabled())
        .map(|key| (key.key_type(), key.data().to_vec()))
        .collect()
}

fn expected(payout: Option<MasternodePayout>) -> Vec<(KeyType, Vec<u8>)> {
    payout
        .into_iter()
        .map(|p| (p.key_type(), p.hash().to_vec()))
        .collect()
}

fn at_commit() -> Vec<MasternodeListItem> {
    let mut stale = node(2);
    stale.state.operator_payout_address = Some(script(0xb2));
    let mut returned = node(3);
    returned.state.operator_payout_address = None;
    vec![node(1), stale, returned]
}

fn history(previous: u32) -> (Node, PlatformState, CoreCalls) {
    let mut away = operator_key_changes(&[(3, 4)]);
    let mut back = operator_key_changes(&[(3, 3)]);
    // Explicit clearing avoids a second RPC to recover a payout omitted on a switch.
    away.updated_mns[0].1.operator_payout_address = Some(None);
    back.updated_mns[0].1.operator_payout_address = Some(None);
    let mut change = serde_json::from_str::<DMNStateDiff>("{}").unwrap();
    change.operator_payout_address = Some(Some(script(0xb2)));
    away.updated_mns.push((node(2).pro_tx_hash, change));
    let mut own = operator_key_changes(&[]);
    own.base_height = COMMITTED_AT;
    own.block_height = UPGRADE_AT;
    let mut change = serde_json::from_str::<DMNStateDiff>("{}").unwrap();
    change.payout_address = Some(script(0xaf));
    own.updated_mns.push((node(1).pro_tx_hash, change));
    platform_with_config_after_history(
        PlatformConfig::default(),
        previous,
        vec![node(1), node(2), node(3)],
        vec![away, back],
        at_commit(),
        own,
    )
}

fn upgrade(
    platform: &Node,
    state: &PlatformState,
    tx: &Transaction,
    target: &PlatformVersion,
) -> Result<PlatformState, Error> {
    let mut next = state.clone();
    next.set_current_protocol_version_in_consensus(target.protocol_version);
    platform.perform_events_on_first_block_of_protocol_change(
        state,
        &mut next,
        &BlockInfo {
            height: state.last_committed_block_height() + 1,
            core_height: UPGRADE_AT,
            time_ms: 1000 * state.last_committed_block_height(),
            ..Default::default()
        },
        tx,
        state.current_protocol_version_in_consensus(),
        target,
    )?;
    Ok(next)
}

fn assert_only_operator_key_re_enabled(before: &Keys, after: &Keys) {
    let mut expected = before.clone();
    assert_eq!(expected[&0].key_type(), KeyType::BLS12_381);
    assert!(expected[&0].is_disabled());
    expected.get_mut(&0).unwrap().remove_disabled_at();
    assert_eq!(serialized(after), serialized(&expected));
}

fn check_upgrade(previous: u32) {
    let (platform, state, calls) = history(previous);
    let tx = platform.drive.grove.start_transaction();
    let v = PlatformVersion::latest();
    let before = keys(&platform, operator(&node(3)), Some(&tx), v);
    assert!(before[&0].is_disabled());
    let after = upgrade(&platform, &state, &tx, v).unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        vec![(None, COMMITTED_AT); if previous == 14 { 2 } else { 1 }]
    );
    for mn in at_commit() {
        let owner = keys(&platform, mn.pro_tx_hash.to_byte_array(), Some(&tx), v);
        assert_eq!(enabled(&owner), expected(owner_payout(&mn.state)));
        let op = keys(&platform, operator(&mn), Some(&tx), v);
        if mn.pro_tx_hash == node(3).pro_tx_hash {
            assert_only_operator_key_re_enabled(&before, &op);
        } else {
            assert_eq!(
                enabled(&op),
                expected(typed_payout(mn.state.operator_payout_address.as_ref()))
            );
        }
        assert_eq!(
            payout_hash(
                after.full_masternode_list()[&mn.pro_tx_hash]
                    .state
                    .operator_payout_address
                    .as_ref()
            ),
            payout_hash(mn.state.operator_payout_address.as_ref())
        );
    }
}

#[test]
fn should_reconcile_payout_keys_in_the_first_block_of_protocol_version_16() {
    check_upgrade(15)
}

#[test]
fn should_reconcile_payout_keys_when_the_upgrade_skips_protocol_version_15() {
    check_upgrade(14)
}

#[test]
fn should_end_with_the_same_keys_and_ids_whether_or_not_the_upgrade_stops_at_15() {
    let run = |stop| {
        let (platform, mut state, _) = history(14);
        if stop {
            let tx = platform.drive.grove.start_transaction();
            state = upgrade(&platform, &state, &tx, PlatformVersion::get(15).unwrap()).unwrap();
            state.set_last_committed_block_info(Some(committed_block(4, COMMITTED_AT)));
            state.mark_saved();
            platform
                .drive
                .grove
                .commit_transaction(tx)
                .unwrap()
                .unwrap();
        }
        let tx = platform.drive.grove.start_transaction();
        let v = PlatformVersion::latest();
        upgrade(&platform, &state, &tx, v).unwrap();
        at_commit()
            .iter()
            .flat_map(|mn| [mn.pro_tx_hash.to_byte_array(), operator(mn)])
            .map(|id| {
                keys(&platform, id, Some(&tx), v)
                    .into_iter()
                    .map(|(id, key)| {
                        (
                            id,
                            key.purpose(),
                            key.key_type(),
                            key.data().to_vec(),
                            key.is_disabled(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(run(false), run(true));
}

#[test]
fn should_not_reconcile_payout_keys_in_the_first_block_of_protocol_version_15() {
    let (platform, state, calls) = history(14);
    let tx = platform.drive.grove.start_transaction();
    let v = PlatformVersion::get(15).unwrap();
    upgrade(&platform, &state, &tx, v).unwrap();
    assert_eq!(*calls.lock().unwrap(), [(None, COMMITTED_AT)]);
    for (id, hash) in [
        ([1; 32], 0xa1),
        (operator(&node(1)), 0xa2),
        (operator(&node(2)), 0xb2),
    ] {
        assert_eq!(
            enabled(&keys(&platform, id, Some(&tx), v)),
            [(KeyType::ECDSA_HASH160, vec![hash; 20])]
        );
    }
}

#[test]
fn should_apply_the_upgrade_blocks_own_diff_after_the_reconciliation() {
    let (platform, state, calls) = history(15);
    let tx = platform.drive.grove.start_transaction();
    let v = PlatformVersion::latest();
    let mut next = upgrade(&platform, &state, &tx, v).unwrap();
    platform
        .update_core_info(
            Some(&state),
            &mut next,
            UPGRADE_AT,
            false,
            &BlockInfo {
                height: 4,
                core_height: UPGRADE_AT,
                ..Default::default()
            },
            &tx,
            v,
        )
        .unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        [(None, COMMITTED_AT), (Some(COMMITTED_AT), UPGRADE_AT)]
    );
    let owner = keys(&platform, [1; 32], Some(&tx), v);
    assert_eq!(
        enabled(&owner),
        [(KeyType::BIP13_SCRIPT_HASH, vec![0xaf; 20])]
    );
    assert_eq!(owner[&2].key_type(), KeyType::BIP13_SCRIPT_HASH);
    assert_eq!(owner[&2].data().as_slice(), [0xa1; 20]);
    assert!(owner[&2].is_disabled());
}

fn root<C: CoreRPCLike>(platform: &Platform<C>, tx: Option<&Transaction>) -> [u8; 32] {
    platform
        .drive
        .grove
        .root_hash(tx, &PlatformVersion::latest().drive.grove_version)
        .unwrap()
        .unwrap()
}

#[test]
fn should_reconcile_the_same_way_when_a_round_of_the_upgrade_block_is_retried() {
    for previous in [14, 15] {
        let (platform, state, _) = history(previous);
        let committed = root(&platform, None);
        let round = || {
            let tx = platform.drive.grove.start_transaction();
            let v = PlatformVersion::latest();
            let id = operator(&node(3));
            let before = keys(&platform, id, Some(&tx), v);
            upgrade(&platform, &state, &tx, v).unwrap();
            assert_only_operator_key_re_enabled(&before, &keys(&platform, id, Some(&tx), v));
            root(&platform, Some(&tx))
        };
        let first = round();
        assert_ne!(first, committed);
        assert_eq!(root(&platform, None), committed);
        assert_eq!(first, round());
    }
}

#[derive(Clone, Default)]
struct WarningLog(Arc<Mutex<Vec<u8>>>);

impl Write for WarningLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn missing(previous: u32, owner: bool, target: &PlatformVersion) {
    let mn = node(2);
    let (platform, mut state, calls) = platform_with_config_after_history(
        PlatformConfig::default(),
        previous,
        vec![node(1)],
        vec![operator_key_changes(&[])],
        vec![node(1), mn.clone()],
        operator_key_changes(&[]),
    );
    state.insert_masternode(mn.clone());
    state.mark_saved();
    let old = PlatformVersion::get(previous).unwrap();
    // The version 15 step requires a current operator even when the owner is absent.
    let identity = if owner {
        Platform::<MockCoreRPCLike>::create_operator_identity(&mn, old).unwrap()
    } else {
        Platform::<MockCoreRPCLike>::create_owner_identity(&mn, old)
            .unwrap()
            .unwrap()
    };
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .apply_drive_operations(
            vec![DriveOperation::IdentityOperation(
                IdentityOperationType::AddNewIdentity {
                    identity,
                    is_masternode_identity: true,
                },
            )],
            true,
            &BlockInfo::default(),
            Some(&tx),
            old,
        )
        .unwrap();
    platform
        .drive
        .grove
        .commit_transaction(tx)
        .unwrap()
        .unwrap();
    let before = root(&platform, None);
    let tx = platform.drive.grove.start_transaction();
    let result = upgrade(&platform, &state, &tx, target);
    if previous == 14 && !owner {
        let Err(Error::Execution(ExecutionError::DriveMissingData(message))) = result else {
            panic!("expected the version 15 operator lookup to fail")
        };
        assert!(message.contains("expected the operator identity of masternode"));
        assert_eq!(*calls.lock().unwrap(), [(None, COMMITTED_AT)]);
    } else {
        result.unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(None, COMMITTED_AT); if previous == 14 { 2 } else { 1 }]
        );
        assert!(keys(
            &platform,
            if owner { [2; 32] } else { operator(&mn) },
            Some(&tx),
            target
        )
        .is_empty());
        for (id, byte) in [
            ([1; 32], 0xa1),
            (operator(&node(1)), 0xa2),
            if owner {
                (operator(&mn), 0xa2)
            } else {
                ([2; 32], 0xa1)
            },
        ] {
            assert_eq!(
                enabled(&keys(&platform, id, Some(&tx), target)),
                [(KeyType::BIP13_SCRIPT_HASH, vec![byte; 20])]
            );
        }
        let probe = platform.drive.grove.start_transaction();
        let warnings = WarningLog::default();
        let writer = warnings.clone();
        let logger = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(Level::WARN)
            .with_writer(move || writer.clone())
            .finish();
        let fingerprint = state.fingerprint().unwrap();
        let report = subscriber::with_default(logger, || {
            platform
                .reconcile_masternode_payout_keys_with_core(
                    &state,
                    COMMITTED_AT,
                    &BlockInfo::default(),
                    &probe,
                    target,
                )
                .unwrap()
        });
        assert_eq!(state.fingerprint().unwrap(), fingerprint);
        assert!(!state.heavy_fields_dirty);
        let log = String::from_utf8(warnings.0.lock().unwrap().clone()).unwrap();
        let role = if owner {
            "owner identity"
        } else {
            "operator identity"
        };
        assert_eq!(
            log.lines()
                .filter(|line| line.contains("WARN")
                    && line.contains(role)
                    && line.contains(&mn.pro_tx_hash.to_string()))
                .count(),
            1,
            "{log}"
        );
        assert_eq!(
            (
                report.owners_without_identity,
                report.operators_without_identity
            ),
            (usize::from(owner), usize::from(!owner))
        );
    }
    drop(tx);
    assert_eq!(root(&platform, None), before);
}

#[test]
fn should_skip_a_missing_owner_identity_on_the_upgrade_from_15() {
    missing(15, true, PlatformVersion::latest())
}

#[test]
fn should_skip_a_missing_owner_identity_on_the_upgrade_from_14() {
    missing(14, true, PlatformVersion::latest())
}

#[test]
fn should_skip_a_missing_operator_identity_on_the_upgrade_from_15() {
    missing(15, false, PlatformVersion::latest())
}

#[test]
fn should_fail_in_the_version_15_step_on_a_missing_operator_identity_on_the_upgrade_from_14() {
    missing(14, false, PlatformVersion::latest())
}

#[test]
fn should_fail_the_same_way_on_the_upgrade_from_14_to_15() {
    missing(14, false, PlatformVersion::get(15).unwrap())
}

#[test]
fn should_hold_for_every_masternode_the_keys_a_chain_born_at_16_holds() {
    let v = PlatformVersion::latest();
    let (genesis, _, _) = platform_with_config_after_history(
        PlatformConfig::default(),
        v.protocol_version,
        at_commit(),
        vec![],
        at_commit(),
        operator_key_changes(&[]),
    );
    for previous in [14, 15] {
        let (platform, state, _) = history(previous);
        let tx = platform.drive.grove.start_transaction();
        upgrade(&platform, &state, &tx, v).unwrap();
        for mn in at_commit() {
            for id in [mn.pro_tx_hash.to_byte_array(), operator(&mn)] {
                if id != operator(&node(3)) {
                    assert_eq!(
                        enabled(&keys(&platform, id, Some(&tx), v)),
                        enabled(&keys(&genesis, id, None, v))
                    );
                }
            }
        }
    }
}

struct Snapshot {
    pro_tx_hash: ProTxHash,
    role: &'static str,
    id: [u8; 32],
    before: Keys,
    payout: Option<MasternodePayout>,
    returned_operator_keys: Vec<u32>,
}

fn serialized(keys: &Keys) -> Vec<(u32, Vec<u8>)> {
    keys.iter()
        .map(|(&id, key)| (id, key.serialize_to_bytes().unwrap()))
        .collect()
}

impl Snapshot {
    fn verify(&self, after: &Keys) -> Option<String> {
        let name = format!(
            "{} {} {}",
            self.pro_tx_hash,
            self.role,
            hex::encode(self.id)
        );
        let wanted = expected(self.payout);
        if !self.returned_operator_keys.is_empty() {
            let mut expected = self.before.clone();
            for id in &self.returned_operator_keys {
                expected.get_mut(id).unwrap().remove_disabled_at();
            }
            assert_eq!(serialized(&expected), serialized(after), "{name}");
            return Some(format!("{name} before={:?} after={after:?}", self.before));
        }
        if !self.before.is_empty() {
            assert_eq!(enabled(after), wanted, "{name}");
        }
        if self.before.is_empty() || enabled(&self.before) == wanted {
            assert_eq!(serialized(&self.before), serialized(after), "{name}");
            return None;
        }
        for (&id, old) in &self.before {
            let new = after
                .get(&id)
                .unwrap_or_else(|| panic!("{name} lost key {id}"));
            let mut allowed = old.clone();
            if old.purpose() == Purpose::TRANSFER && old.is_disabled() != new.is_disabled() {
                if let Some(time) = new.disabled_at() {
                    allowed.set_disabled_at(time);
                } else {
                    allowed.remove_disabled_at();
                }
            }
            assert_eq!(
                allowed.serialize_to_bytes().unwrap(),
                new.serialize_to_bytes().unwrap(),
                "{name} key {id}"
            );
        }
        let mut highest = *self.before.keys().next_back().unwrap();
        for (&id, key) in after.iter().filter(|(id, _)| !self.before.contains_key(id)) {
            highest += 1;
            assert_eq!(id, highest, "{name}");
            assert_eq!(key.purpose(), Purpose::TRANSFER, "{name}");
        }
        Some(format!("{name} before={:?} after={after:?}", self.before))
    }
}

/// The supplied database must be a private checkpoint. Opening it takes a write lock.
/// No candidate transaction is committed.
#[test]
#[ignore = "requires a private copy of a stopped node's Drive database and its Core RPC"]
fn rehearse_the_masternode_payout_key_reconciliation_on_a_copy_of_real_state(
) -> Result<(), Box<dyn StdError>> {
    let Some(path) = env::var_os("REHEARSAL_DRIVE_DB").map(PathBuf::from) else {
        return Ok(());
    };
    assert!(
        path.is_dir(),
        "REHEARSAL_DRIVE_DB must be an existing private database copy: {}",
        path.display()
    );
    let network = env::var("REHEARSAL_NETWORK")?.parse::<Network>()?;
    let mut config = PlatformConfig::default_for_network(network);
    config.db_path = path.clone();
    let url = Url::parse(&env::var("REHEARSAL_CORE_RPC_URL")?)?;
    let rpc = &mut config.core.consensus_rpc;
    rpc.host = format!(
        "{}://{}",
        url.scheme(),
        url.host().ok_or("missing Core host")?
    );
    rpc.port = url.port_or_known_default().ok_or("missing Core RPC port")?;
    rpc.username = env::var("REHEARSAL_CORE_RPC_USER")?;
    rpc.password = env::var("REHEARSAL_CORE_RPC_PASSWORD")?;
    let client = DefaultCoreRPC::open(url.as_str(), rpc.username.clone(), rpc.password.clone())?;
    let platform = Platform::open_with_client(path, Some(config), client, None)?;
    rehearse(&platform)?;
    Ok(())
}

fn rehearse<C: CoreRPCLike>(platform: &Platform<C>) -> Result<(), Error> {
    let state = platform.state.load();
    let previous = state.current_platform_version()?;
    let target = PlatformVersion::latest();
    let height = state.last_committed_core_height();
    let committed = root(platform, None);
    assert!(
        state.last_committed_block_height() > 0 && matches!(previous.protocol_version, 14 | 15),
        "expected committed state before activation"
    );
    println!(
        "network={:?} protocol={} height={} core_height={height} app_hash={}",
        platform.config.network,
        previous.protocol_version,
        state.last_committed_block_height(),
        hex::encode(committed)
    );
    let list = platform
        .core_rpc
        .get_protx_diff_with_masternodes(None, height)?;
    assert!(list.updated_mns.is_empty() && list.removed_mns.is_empty());
    let count = list.added_mns.len();
    let core: BTreeMap<_, _> = list
        .added_mns
        .into_iter()
        .map(|mn| (mn.pro_tx_hash, mn))
        .collect();
    assert_eq!(count, core.len(), "duplicate Core entries");
    let stored = state.full_masternode_list();
    assert!(
        stored.keys().eq(core.keys()),
        "stored and Core membership differ"
    );
    let mut snapshots = Vec::new();
    // The payout lookup limits its result to one share per owner. The manifest
    // needs every document, including those of owners no longer in the list.
    let contract = platform
        .drive
        .cache
        .system_data_contracts
        .load_masternode_reward_shares(previous)?;
    let document_type = contract.document_type_for_name("rewardShare")?;
    let rewards = platform.drive.query_documents(
        DriveDocumentQuery::all_items_query(&contract, document_type, None),
        None,
        false,
        None,
        Some(previous.protocol_version),
    )?;
    let shares = rewards.documents().len();
    for reward in rewards.documents() {
        println!("rewardShare={reward:?}");
    }
    let mut balances = 0;
    let (mut max_count, mut max_bytes) = (0, 0);
    for (hash, mn) in core {
        let saved = &stored[&hash];
        if previous.protocol_version == 15 {
            assert_eq!(
                payout_hash(saved.state.operator_payout_address.as_ref()),
                payout_hash(mn.state.operator_payout_address.as_ref()),
                "{hash}"
            );
        }
        let owner_id = hash.to_byte_array();
        let operator_id = operator(saved);
        let balance = platform
            .drive
            .fetch_identity_balance(operator_id, None, previous)?
            .unwrap_or_default();
        if balance > 0 {
            balances += 1;
            println!("{hash} operator balance={balance}");
        }
        for (role, id, payout) in [
            ("owner", owner_id, owner_payout(&mn.state)),
            (
                "operator",
                operator_id,
                typed_payout(mn.state.operator_payout_address.as_ref()),
            ),
        ] {
            let before = keys(platform, id, None, previous);
            if before.is_empty() && (role == "operator" || mn.state.owner_address.is_some()) {
                println!("{hash} missing {role}");
            }
            if let Some(MasternodePayout::P2sh(data)) = payout {
                let form = if role == "owner" && mn.state.payout_address.is_none() {
                    "sole list entry"
                } else {
                    "scalar"
                };
                println!("{hash} {role} {form} P2SH={}", hex::encode(data));
            }
            let returned_operator_keys: Vec<_> = before
                .iter()
                .filter(|(_, k)| {
                    role == "operator"
                        && k.key_type() == KeyType::BLS12_381
                        && k.data().as_slice() == saved.state.pub_key_operator
                        && k.is_disabled()
                })
                .map(|(&id, _)| id)
                .collect();
            if !returned_operator_keys.is_empty() {
                println!("{hash} returned operator");
            }
            let transfer = before.values().filter(|k| k.purpose() == Purpose::TRANSFER);
            max_count = max_count.max(transfer.clone().count());
            max_bytes = max_bytes.max(
                transfer
                    .map(|k| k.data().as_slice().len())
                    .max()
                    .unwrap_or_default(),
            );
            snapshots.push(Snapshot {
                pro_tx_hash: hash,
                role,
                id,
                before,
                payout,
                returned_operator_keys,
            });
        }
    }
    println!(
        "membership={count} nonzero_operators={balances} reward_shares={shares} \
         max_transfer_keys={max_count} max_transfer_bytes={max_bytes}"
    );
    let block = BlockInfo {
        height: state.last_committed_block_height() + 1,
        time_ms: state.last_committed_block_time_ms().unwrap() + 1,
        core_height: height,
        epoch: state.last_committed_block_epoch(),
    };
    let round = || -> Result<_, Error> {
        let tx = platform.drive.grove.start_transaction();
        let mut candidate = state.as_ref().clone();
        candidate.set_current_protocol_version_in_consensus(target.protocol_version);
        if previous.protocol_version < 15 {
            let start = Instant::now();
            platform
                .reconcile_operator_payouts_with_core(&mut candidate, height, &block, &tx, target)
                .inspect_err(|err| {
                    if matches!(err, Error::Execution(ExecutionError::DriveMissingData(_))) {
                        eprintln!(
                            "PV14→PV16 preflight failed: a current operator identity is missing"
                        );
                    }
                })?;
            println!(
                "operator payout reconciliation elapsed={:?}",
                start.elapsed()
            );
        }
        let start = Instant::now();
        let report = platform
            .reconcile_masternode_payout_keys_with_core(&candidate, height, &block, &tx, target)?;
        println!("{report:?} elapsed={:?}", start.elapsed());
        let mut changes = Vec::new();
        for snapshot in &snapshots {
            let after = keys(platform, snapshot.id, Some(&tx), target);
            if let Some(row) = snapshot.verify(&after) {
                println!("{row}");
                changes.push(row);
            }
        }
        let hash = root(platform, Some(&tx));
        drop(tx);
        assert_eq!(root(platform, None), committed);
        println!(
            "candidate={} rollback={}",
            hex::encode(hash),
            hex::encode(committed)
        );
        Ok((report, changes, hash))
    };
    assert_eq!(
        round()?,
        round()?,
        "retry must produce identical changes and app hash"
    );
    Ok(())
}

#[test]
fn should_rehearse_twice_on_reopened_committed_state() {
    for previous in [14, 15] {
        let (mut platform, mut state, _) = history(previous);
        platform.config.testing_configs.store_platform_state = true;
        state.mark_all_unsaved();
        platform
            .store_platform_state(&state, None, PlatformVersion::get(previous).unwrap())
            .unwrap();
        let TempPlatform {
            platform: mut stopped,
            tempdir,
        } = platform;
        let mut rpc = std::mem::take(&mut stopped.core_rpc);
        let config = stopped.config.clone();
        drop(stopped);
        for _ in 0..2 {
            let mut opened =
                Platform::open_with_client(tempdir.path(), Some(config.clone()), rpc, None)
                    .unwrap();
            assert_eq!(
                opened.state.load().last_committed_core_height(),
                COMMITTED_AT
            );
            rehearse(&opened).unwrap();
            rpc = std::mem::take(&mut opened.core_rpc);
        }
    }
}
