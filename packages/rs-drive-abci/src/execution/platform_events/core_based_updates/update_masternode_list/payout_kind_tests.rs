//! What Platform stores, and which identity keys it writes, for masternode payouts to a key hash
//! and to a script hash, replayed from `protx listdiff` JSON as Dash Core prints it.
//!
//! Core's JSON reaches Platform through the Core RPC client's decoding, which a rust-dashcore
//! update can change without any Platform generation changing. Each replay here is compared with
//! a snapshot of the app hash after every Core height, the stored masternode entries and the keys
//! of the masternode identities. The snapshots were recorded with the client that kept only the
//! 20 bytes of a payout address, before it kept the address itself (dashpay/rust-dashcore#1580),
//! so a replay that still matches shows that the protocol versions it covers write what they
//! wrote. Nothing in this file names the type a payout address decodes into: the inputs are JSON
//! and the outputs are bytes, so the file does not change with the client.
//!
//! Every replay also runs a second time with the platform state stored and read back after each
//! Core height, as a node that restarts does. A masternode read back from the stored list holds
//! only the 20 bytes of each payout, while one a running node has held since Core listed it came
//! from Core's own answer. Both must make the same decisions for every later diff.
//!
//! Regenerate a snapshot only for a deliberate change to what these protocol versions write:
//! `UPDATE_MASTERNODE_PAYOUT_SNAPSHOTS=1 cargo test -p drive-abci --lib payout_kind_tests`

use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::platform_state_for_saving::v2::serialize_masternode_entry;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::hashes::{sha256, Hash};
use dpp::dashcore::ProTxHash;
use dpp::dashcore_rpc::json::{DMNState, MasternodeListDiff};
use dpp::identifier::{Identifier, MasternodeIdentifiers};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;

/// Testnet and regtest addresses of the 20 bytes `a1…a1`, `a2…a2` and `a3…a3`: the same bytes
/// as a key hash (P2PKH) and as a script hash (P2SH).
const P2PKH_A1: &str = "yb45GS2r4K4wtMN8eER2PTToFRyUzsehET";
const P2SH_A1: &str = "8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm";
const P2PKH_A2: &str = "yb9P9Nsb7Rw6Gpz6qqY9joxkF7tmNrYAHh";
const P2SH_A2: &str = "8uFQ1EojCbs5KP7ct5Eb4e2Z65idRF1Gcw";
const P2SH_A3: &str = "8uLhtBeUFijDhrjb5gMiQzXW5mdunmEocv";
const HASH_A1: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const HASH_A2: &str = "a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2";

/// The mainnet masternode whose owner payout is a script hash address
/// (`7Uv8QZUrwNb9zLWnertvLqVVHbZyiXQETg`) in the recorded mainnet list, and that script hash.
const MAINNET_SCRIPT_PAYOUT_MASTERNODE: &str =
    "a51abf9a632ea2e7b954d36638774b3d5435a9feb916976860b263e39f47d9f7";
const MAINNET_SCRIPT_PAYOUT_HASH: &str = "1b8365b440ef42ae8bb5159c93f020828bcdf9de";
/// The two mainnet masternodes whose owner payout changes in the recorded mainnet diff.
const MAINNET_PAYOUT_CHANGES: [&str; 2] = [
    "043905d429eabc849fec92708a7337aed4b18f7fb5fba48cbb0a015d913fc893",
    "650220452554bb099afc6875e855a2d3a13c653d7f42ef61c15391059b4ee4b4",
];

/// A sequence of `protx listdiff` answers: the full list at the first Core height, then one diff
/// per later height.
struct Replay {
    /// Names the snapshot file.
    name: &'static str,
    /// (Core height, `protx listdiff` JSON), the full list first.
    steps: Vec<(u32, Value)>,
    /// `protx info` answers: the state of a masternode in Core's list at a Core height.
    core_states: BTreeMap<(String, u32), Value>,
    /// Whether the snapshot lists every stored entry and every identity. Otherwise it lists a
    /// digest of the stored list and the identities of `listed_masternodes`.
    in_full: bool,
    /// The masternodes whose stored entries and identities a snapshot that is not `in_full`
    /// lists.
    listed_masternodes: Vec<String>,
}

fn fixture(path: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/supporting_files")
        .join(path);
    serde_json::from_str(
        &std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("expected to read {}: {error}", path.display())),
    )
    .unwrap_or_else(|error| panic!("expected JSON in {}: {error}", path.display()))
}

/// A block's diff as Core prints it, updating one masternode.
fn diff_updating(core_height: u32, pro_tx_hash: &str, state_diff: Value) -> (u32, Value) {
    (
        core_height,
        json!({
            "baseHeight": core_height - 1,
            "blockHeight": core_height,
            "addedMNs": [],
            "removedMNs": [],
            "updatedMNs": [{ pro_tx_hash: state_diff }],
        }),
    )
}

/// The state Core lists for `pro_tx_hash` in the full list `list`.
fn listed_state<'a>(list: &'a Value, pro_tx_hash: &str) -> &'a Value {
    list["addedMNs"]
        .as_array()
        .expect("expected added masternodes")
        .iter()
        .find(|masternode| masternode["proTxHash"] == pro_tx_hash)
        .map(|masternode| &masternode["state"])
        .unwrap_or_else(|| panic!("expected {pro_tx_hash} to be listed"))
}

/// The regtest recording of `core_operator_payout_protx_list_diffs` for one Core release: three
/// regular masternodes with a key hash owner payout; operator payouts set to a key hash, changed
/// to a script hash, emptied by an operator key change, set again by the new operator and emptied
/// by a revocation. Then the changes Core did not record, in the shape Core prints them.
fn operator_payout_recording(core_release: &'static str, name: &'static str) -> Replay {
    let directory = format!("core_operator_payout_protx_list_diffs/{core_release}");
    let recording = fixture(&format!("{directory}/recording.json"));
    let masternode = |name: &str| {
        recording["masternodes"][name]
            .as_str()
            .expect("expected a recorded masternode")
            .to_string()
    };
    let (mn1, mn3) = (masternode("MN1"), masternode("MN3"));

    let full_list = |height: u32| fixture(&format!("{directory}/listdiff_1_{height}.json"));
    let mut steps = vec![(302, full_list(302))];
    for height in 303..=310 {
        steps.push((
            height,
            fixture(&format!(
                "{directory}/listdiff_{}_{height}.json",
                height - 1
            )),
        ));
    }
    let mut core_states = BTreeMap::new();
    for height in 302..=310 {
        let list = full_list(height);
        for masternode in list["addedMNs"].as_array().expect("added masternodes") {
            core_states.insert(
                (
                    masternode["proTxHash"]
                        .as_str()
                        .expect("a ProTx hash")
                        .to_string(),
                    height,
                ),
                masternode["state"].clone(),
            );
        }
    }

    let mn3_payout = listed_state(&steps[0].1, &mn3)["payoutAddress"].clone();
    for (height, masternode, state_diff) in [
        // The owner payout moves to a script hash.
        (311, &mn3, json!({ "payoutAddress": P2SH_A1 })),
        // The same 20 bytes as a key hash.
        (312, &mn3, json!({ "payoutAddress": P2PKH_A1 })),
        // Back to the first payout, whose key is disabled by now.
        (313, &mn3, json!({ "payoutAddress": mn3_payout.clone() })),
        // The same payout sent again.
        (314, &mn3, json!({ "payoutAddress": mn3_payout })),
        // The operator payout changes to a key hash.
        (315, &mn1, json!({ "operatorPayoutAddress": P2PKH_A2 })),
        // The same 20 bytes as a script hash.
        (316, &mn1, json!({ "operatorPayoutAddress": P2SH_A2 })),
        // The operator payout is cleared.
        (317, &mn1, json!({ "operatorPayoutAddress": "" })),
        // Set again to the payout it had.
        (318, &mn1, json!({ "operatorPayoutAddress": P2SH_A2 })),
        // The same payout sent again.
        (319, &mn1, json!({ "operatorPayoutAddress": P2SH_A2 })),
        // Another script hash.
        (320, &mn1, json!({ "operatorPayoutAddress": P2SH_A3 })),
    ] {
        steps.push(diff_updating(height, masternode, state_diff));
    }

    Replay {
        name,
        steps,
        core_states,
        in_full: true,
        listed_masternodes: vec![],
    }
}

/// The regtest recording of `core_v24_protx_list_diffs`, whose masternodes have payout lists,
/// one of them with a script hash entry. Then payout list changes of the masternode that starts
/// with a single key hash entry, in the shape Core prints them.
fn payout_list_recording() -> Replay {
    const SINGLE_PAYOUT_MASTERNODE: &str =
        "813a7c3f28817988a8e6ce66e07e43e261e78398373bfbaae94c898645111d6b";
    let mut steps = vec![
        (1250, fixture("core_v24_protx_list_diffs/1-1250.json")),
        (1260, fixture("core_v24_protx_list_diffs/1250-1260.json")),
        (1270, fixture("core_v24_protx_list_diffs/1260-1270.json")),
    ];
    let key_hash_entry = |address: &str, hash: &str, reward: u32| json!({ "address": address, "script": format!("76a914{hash}88ac"), "reward": reward });
    for (height, payouts) in [
        // A single script hash entry.
        (
            1271,
            json!([{ "address": P2SH_A1, "script": format!("a914{HASH_A1}87"), "reward": 10000 }]),
        ),
        // The same 20 bytes as a key hash.
        (1272, json!([key_hash_entry(P2PKH_A1, HASH_A1, 10000)])),
        // A reward split.
        (
            1273,
            json!([
                key_hash_entry(P2PKH_A1, HASH_A1, 5000),
                key_hash_entry(P2PKH_A2, HASH_A2, 5000)
            ]),
        ),
        // Back to the single key hash entry, whose key is disabled by now.
        (1274, json!([key_hash_entry(P2PKH_A1, HASH_A1, 10000)])),
        // The same payout list sent again.
        (1275, json!([key_hash_entry(P2PKH_A1, HASH_A1, 10000)])),
    ] {
        steps.push(diff_updating(
            height,
            SINGLE_PAYOUT_MASTERNODE,
            json!({ "payouts": payouts }),
        ));
    }
    Replay {
        name: "core_v24_payout_lists",
        steps,
        core_states: BTreeMap::new(),
        in_full: true,
        listed_masternodes: vec![],
    }
}

/// The recorded mainnet list at Core height 2128896, which has one masternode with a script
/// hash owner payout, and the diff to 2129440, which changes two owner payouts.
fn mainnet_recording() -> Replay {
    Replay {
        name: "mainnet",
        steps: vec![
            (2128896, fixture("mainnet_protx_list_diffs/1-2128896.json")),
            (
                2129440,
                fixture("mainnet_protx_list_diffs/2128896-2129440.json"),
            ),
        ],
        core_states: BTreeMap::new(),
        in_full: false,
        listed_masternodes: std::iter::once(MAINNET_SCRIPT_PAYOUT_MASTERNODE)
            .chain(MAINNET_PAYOUT_CHANGES)
            .map(str::to_string)
            .collect(),
    }
}

fn pro_tx_hash(hex: &str) -> ProTxHash {
    serde_json::from_value(json!(hex)).expect("expected a ProTx hash")
}

/// Every masternode a replay lists, with every operator key Core prints for it.
fn operator_keys_by_masternode(replay: &Replay) -> BTreeMap<String, BTreeSet<Vec<u8>>> {
    let mut keys: BTreeMap<String, BTreeSet<Vec<u8>>> = BTreeMap::new();
    let mut add = |pro_tx_hash: &str, state: &Value| {
        let keys = keys.entry(pro_tx_hash.to_string()).or_default();
        if let Some(key) = state["pubKeyOperator"].as_str() {
            keys.insert(hex::decode(key).expect("expected a hex operator key"));
        }
    };
    for (_, list_diff) in &replay.steps {
        for masternode in list_diff["addedMNs"].as_array().expect("added masternodes") {
            add(
                masternode["proTxHash"].as_str().expect("a ProTx hash"),
                &masternode["state"],
            );
        }
        for update in list_diff["updatedMNs"]
            .as_array()
            .expect("updated masternodes")
        {
            for (pro_tx_hash, state_diff) in update.as_object().expect("a state diff") {
                add(pro_tx_hash, state_diff);
            }
        }
    }
    keys
}

/// The keys of an identity, one line each, or nothing when it does not exist.
fn identity_keys(
    platform: &TempPlatform<MockCoreRPCLike>,
    transaction: &Transaction,
    label: &str,
    identity_id: Identifier,
    platform_version: &PlatformVersion,
) -> String {
    let Some(identity) = platform
        .drive
        .fetch_full_identity(identity_id.to_buffer(), Some(transaction), platform_version)
        .expect("expected to fetch an identity")
    else {
        return String::new();
    };
    let mut lines = format!("  {label}\n");
    for (key_id, key) in identity.public_keys() {
        let disabled = match key.disabled_at() {
            Some(time) => format!("disabled at {time}"),
            None => "enabled".to_string(),
        };
        writeln!(
            lines,
            "    key {key_id} {:?} {:?} {:?} {} {disabled}",
            key.purpose(),
            key.security_level(),
            key.key_type(),
            hex::encode(key.data().as_slice()),
        )
        .expect("expected to write a line");
    }
    lines
}

/// Replays `replay` through the `update_masternode_list` dispatcher at `platform_version`, one
/// block per Core height, storing the platform state after each block as block execution does.
/// With `restart_after_each_block` the next block starts from the state read back from storage,
/// as on a node that restarted. Returns what the platform then holds, as the snapshot describes
/// it: the app hash and the SHA-256 of each stored masternode entry after every Core height, and
/// the keys of the masternode identities at the end.
fn replayed(
    replay: &Replay,
    platform_version: &PlatformVersion,
    restart_after_each_block: bool,
    saved_entries: &mut Vec<Vec<u8>>,
) -> String {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let responses: BTreeMap<u32, MasternodeListDiff> = replay
        .steps
        .iter()
        .map(|(core_height, list_diff)| {
            (
                *core_height,
                serde_json::from_value(list_diff.clone())
                    .unwrap_or_else(|error| panic!("list diff to {core_height}: {error}")),
            )
        })
        .collect();
    platform
        .core_rpc
        .expect_get_protx_diff_with_masternodes()
        .returning(move |_base_block, block| Ok(responses[&block].clone()));
    let core_states: BTreeMap<(ProTxHash, u32), DMNState> = replay
        .core_states
        .iter()
        .map(|((masternode, core_height), state)| {
            (
                (pro_tx_hash(masternode), *core_height),
                serde_json::from_value(state.clone())
                    .unwrap_or_else(|error| panic!("state of {masternode}: {error}")),
            )
        })
        .collect();
    platform
        .core_rpc
        .expect_get_masternode_state()
        .returning(move |pro_tx_hash, core_height| {
            Ok(core_states
                .get(&(*pro_tx_hash, core_height))
                .unwrap_or_else(|| {
                    panic!("no recorded state of {pro_tx_hash} at Core height {core_height}")
                })
                .clone())
        });

    let listed_masternodes: BTreeSet<ProTxHash> = replay
        .listed_masternodes
        .iter()
        .map(|masternode| pro_tx_hash(masternode))
        .collect();
    let mut snapshot = String::new();
    let transaction = platform.drive.grove.start_transaction();
    let mut committed: Option<PlatformState> = None;
    let mut block_state = platform.state.load().as_ref().clone();
    for (height, (core_height, _)) in (1..).zip(&replay.steps) {
        platform
            .update_masternode_list(
                committed.as_ref(),
                &mut block_state,
                *core_height,
                committed.is_none(),
                &BlockInfo {
                    height,
                    core_height: *core_height,
                    time_ms: height,
                    ..Default::default()
                },
                &transaction,
                platform_version,
            )
            .unwrap_or_else(|error| {
                panic!(
                    "protocol version {}, Core height {core_height}: {error}",
                    platform_version.protocol_version
                )
            });
        platform
            .store_platform_state(&block_state, Some(&transaction), platform_version)
            .expect("expected to store the platform state");
        block_state.mark_saved();
        if restart_after_each_block {
            block_state = Platform::<MockCoreRPCLike>::fetch_platform_state(
                &platform.drive,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to read the platform state")
            .expect("expected a stored platform state");
        }
        committed = Some(block_state.clone());

        let app_hash = platform
            .drive
            .grove
            .root_hash(Some(&transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("expected the app hash");
        writeln!(
            snapshot,
            "core height {core_height}: app hash {}",
            hex::encode(app_hash)
        )
        .expect("expected to write a line");
        let full_list = block_state.full_masternode_list();
        assert!(
            block_state
                .hpmn_masternode_list()
                .iter()
                .eq(full_list.iter().filter(|(_, masternode)| block_state
                    .hpmn_masternode_list()
                    .contains_key(&masternode.pro_tx_hash))),
            "the evonode list holds its masternodes as the full list does"
        );
        let mut stored_list = Vec::new();
        for (pro_tx_hash, masternode) in full_list {
            let entry = serialize_masternode_entry(masternode, platform_version)
                .expect("expected to serialize the masternode entry");
            stored_list.extend_from_slice(&entry);

            if replay.in_full || listed_masternodes.contains(pro_tx_hash) {
                writeln!(
                    snapshot,
                    "  {pro_tx_hash} stored entry {}",
                    sha256::Hash::hash(&entry)
                )
                .expect("expected to write a line");
            }
            saved_entries.push(entry);
        }
        if !replay.in_full {
            writeln!(
                snapshot,
                "  {} masternodes, stored list digest {}",
                full_list.len(),
                sha256::Hash::hash(&stored_list)
            )
            .expect("expected to write a line");
        }
    }

    snapshot.push_str("identities\n");
    for (masternode, operator_keys) in operator_keys_by_masternode(replay) {
        let pro_tx_hash = pro_tx_hash(&masternode);
        if !replay.in_full && !listed_masternodes.contains(&pro_tx_hash) {
            continue;
        }
        snapshot.push_str(&identity_keys(
            &platform,
            &transaction,
            &format!("owner of {masternode}"),
            pro_tx_hash.to_byte_array().into(),
            platform_version,
        ));
        for operator_key in operator_keys {
            snapshot.push_str(&identity_keys(
                &platform,
                &transaction,
                &format!(
                    "operator {} of {masternode}",
                    hex::encode(&operator_key[..8])
                ),
                Identifier::create_operator_identifier(pro_tx_hash.as_byte_array(), &operator_key),
                platform_version,
            ));
        }
    }
    snapshot
}

/// Replays `replay` at each of `protocol_versions`, and at the latest one, with and without a
/// restart after each block, and compares the result with the committed snapshot.
fn assert_writes_what_the_snapshot_holds(replay: &Replay, protocol_versions: &[u32]) -> String {
    let mut snapshot = String::new();
    let platform_versions = protocol_versions
        .iter()
        .map(|protocol_version| {
            (
                format!("protocol version {protocol_version}"),
                PlatformVersion::get(*protocol_version).expect("a shipped protocol version"),
            )
        })
        .chain([(
            "latest protocol version".to_string(),
            PlatformVersion::latest(),
        )]);
    let mut pv15_entries = Vec::new();
    for (label, platform_version) in platform_versions {
        let mut entries = Vec::new();
        let running = replayed(replay, platform_version, false, &mut entries);
        let restarted = replayed(replay, platform_version, true, &mut Vec::new());
        if label == "protocol version 15" {
            pv15_entries = entries;
        } else if label == "latest protocol version" {
            assert!(
                entries == pv15_entries,
                "{}: serialized masternode entries differ from PV15",
                replay.name
            );
        }
        assert!(
            running == restarted,
            "{}, {label}: a node that restarts after each block must write what a running node \
             writes; first differing lines, running then restarted: {:?}",
            replay.name,
            first_differing_lines(&running, &restarted)
        );
        writeln!(snapshot, "{label}\n{running}").expect("expected to write a line");
    }

    let (shipped, latest) = snapshot.split_once("latest protocol version").unwrap();
    let (_, pv15) = shipped.split_once("protocol version 15").unwrap();
    let (pv15, _) = pv15.split_once("protocol version 16").unwrap();
    assert!(!stored_list_lines(pv15).is_empty());
    assert_eq!(
        stored_list_lines(pv15),
        stored_list_lines(latest),
        "{}",
        replay.name
    );
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/supporting_files/masternode_payout_snapshots")
        .join(format!("{}.txt", replay.name));
    if std::env::var_os("UPDATE_MASTERNODE_PAYOUT_SNAPSHOTS").is_some() {
        std::fs::write(&path, &snapshot).expect("expected to write the snapshot");
        return snapshot;
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("expected to read {}: {error}", path.display()));
    assert!(
        committed == snapshot,
        "replaying {} no longer writes what {} holds ({} lines committed, {} replayed); first \
         differing lines, committed then replayed: {:?}",
        replay.name,
        path.display(),
        committed.lines().count(),
        snapshot.lines().count(),
        first_differing_lines(&committed, &snapshot)
    );
    snapshot
}

fn first_differing_lines<'a>(left: &'a str, right: &'a str) -> Vec<(&'a str, &'a str)> {
    left.lines()
        .zip(right.lines())
        .filter(|(left, right)| left != right)
        .take(5)
        .collect()
}

/// Operator payouts to a key hash and to a script hash, as Core 23 prints them: protocol
/// versions 9, 13 and 14 take an operator payout only from a full masternode state, and from 15
/// they follow Core's diffs.
#[test]
fn should_write_what_shipped_protocol_versions_wrote_for_core_23_operator_payouts() {
    assert_writes_what_the_snapshot_holds(
        &operator_payout_recording("v23.1.8", "core_23_operator_payouts"),
        &[9, 13, 14, 15, 16],
    );
}

/// The same changes as Core 24 prints them for masternodes that predate extended addresses.
#[test]
fn should_write_what_shipped_protocol_versions_wrote_for_core_24_operator_payouts() {
    assert_writes_what_the_snapshot_holds(
        &operator_payout_recording("v24.0.0-rc.3", "core_24_operator_payouts"),
        &[13, 14, 15, 16],
    );
}

/// Payout lists, which Core prints from v24 on and Platform reads from protocol version 14 on.
#[test]
fn should_write_what_shipped_protocol_versions_wrote_for_payout_lists() {
    assert_writes_what_the_snapshot_holds(&payout_list_recording(), &[14, 15, 16]);
}

/// The mainnet list, at the first and the last shipped protocol version.
/// `should_store_the_mainnet_masternode_lists_as_shipped_protocol_versions_do` replays it at
/// protocol versions 13 and 14 against the app hashes of a release.
#[test]
fn should_write_what_shipped_protocol_versions_wrote_for_the_mainnet_list() {
    let snapshot = assert_writes_what_the_snapshot_holds(&mainnet_recording(), &[13, 15, 16]);

    let owner = format!("  owner of {MAINNET_SCRIPT_PAYOUT_MASTERNODE}");
    let mut lines = snapshot.lines().filter(|line| {
        line.starts_with("    key 0 TRANSFER") && line.contains(MAINNET_SCRIPT_PAYOUT_HASH)
    });
    for kind in [
        "ECDSA_HASH160",
        "ECDSA_HASH160",
        "BIP13_SCRIPT_HASH",
        "BIP13_SCRIPT_HASH",
    ] {
        let key =
            format!("    key 0 TRANSFER CRITICAL {kind} {MAINNET_SCRIPT_PAYOUT_HASH} enabled");
        assert!(snapshot.contains(&format!("{owner}\n{key}")));
        assert_eq!(lines.next(), Some(key.as_str()));
    }
    assert_eq!(lines.next(), None);
}

fn stored_list_lines(section: &str) -> Vec<&str> {
    section
        .lines()
        .filter(|line| line.contains(" stored entry ") || line.contains(" stored list digest "))
        .collect()
}

#[test]
fn should_write_typed_payout_keys_from_protocol_version_16_and_key_hash_keys_at_15() {
    let mut list = fixture("core_operator_payout_protx_list_diffs/v23.1.8/listdiff_1_302.json");
    let evo = fixture("core_v24_protx_list_diffs/before_v24/1-1000.json");
    let nodes = list["addedMNs"].as_array_mut().unwrap();
    nodes.push(evo["addedMNs"][0].clone());
    let [a, b, c, d] = std::array::from_fn(|i| nodes[i]["proTxHash"].as_str().unwrap().to_owned());
    nodes[0]["state"]["payoutAddress"] = json!(P2PKH_A1);
    nodes[1]["state"]["operatorPayoutAddress"] = json!(P2PKH_A1);
    let first_key = nodes[1]["state"]["pubKeyOperator"].clone();
    let rotation = fixture("core_operator_payout_protx_list_diffs/v23.1.8/listdiff_304_305.json");
    let second_key = rotation["updatedMNs"][0]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()["pubKeyOperator"]
        .clone();
    nodes[2]["state"]
        .as_object_mut()
        .unwrap()
        .remove("payoutAddress");
    let single_script = |address: &str, hash: &str| json!([{ "address": address, "script": format!("a914{hash}87"), "reward": 10000 }]);
    let key_entry = |address: &str, hash: &str, reward: u32| json!({ "address": address, "script": format!("76a914{hash}88ac"), "reward": reward });
    nodes[2]["state"]["payouts"] = single_script(P2SH_A3, &"a3".repeat(20));
    let mut changed = nodes[1]["state"].clone();
    changed["pubKeyOperator"] = second_key.clone();
    changed["operatorPayoutAddress"] = json!(P2SH_A2);
    let step = |height: u32, updated: Value| {
        (
            height,
            json!({
                "baseHeight": height - 1, "blockHeight": height,
                "addedMNs": [], "removedMNs": [], "updatedMNs": updated,
            }),
        )
    };
    let replay = Replay {
        name: "payout_kinds",
        steps: vec![
            (302, list),
            step(
                303,
                json!([
                    { &a: { "payoutAddress": P2SH_A1 } },
                    { &b: { "operatorPayoutAddress": P2SH_A1 } },
                    { &c: { "payouts": [
                        key_entry(P2PKH_A1, HASH_A1, 5000),
                        key_entry(P2PKH_A2, HASH_A2, 5000)
                    ] } },
                    { &d: { "payoutAddress": P2SH_A1, "operatorPayoutAddress": P2SH_A1 } }
                ]),
            ),
            step(
                304,
                json!([
                    { &a: { "payoutAddress": P2PKH_A1 } },
                    { &b: { "pubKeyOperator": second_key } },
                    { &c: { "payouts": [key_entry(P2PKH_A1, HASH_A1, 10000)] } }
                ]),
            ),
            step(
                305,
                json!([
                    { &a: { "payoutAddress": P2SH_A2 } },
                    { &b: { "pubKeyOperator": first_key, "operatorPayoutAddress": P2SH_A1 } },
                    { &c: { "payouts": single_script(P2SH_A1, HASH_A1) } }
                ]),
            ),
        ],
        core_states: BTreeMap::from([((b, 304), changed)]),
        in_full: true,
        listed_masternodes: vec![],
    };
    let snapshot = assert_writes_what_the_snapshot_holds(&replay, &[15, 16]);
    let (before, after) = snapshot.split_once("protocol version 16").unwrap();
    assert!(!before.contains("BIP13_SCRIPT_HASH"));
    assert!(after.contains(&format!(
        "TRANSFER CRITICAL BIP13_SCRIPT_HASH {HASH_A1} enabled"
    )));
    assert!(after.contains(&format!(
        "TRANSFER CRITICAL BIP13_SCRIPT_HASH {HASH_A2} enabled"
    )));
}
