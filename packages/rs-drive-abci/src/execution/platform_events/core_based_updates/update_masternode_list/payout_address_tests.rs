//! Payout addresses as Dash Core's RPC client gives them since it keeps the address a payout was
//! printed as (dashpay/rust-dashcore#1580): what the platform state holds of one, and what
//! Platform does with the JSON shapes that client newly accepts or refuses.
//!
//! `payout_kind_tests` shows that the shapes Core prints write what they wrote before.

use crate::platform_types::masternode::payout_address::{payout_hash, stored_payout_address};
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::ProTxHash;
use dpp::dashcore_rpc::json::{DMNState, MasternodeListDiff};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyID, KeyType, Purpose};
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Testnet and regtest addresses of the 20 bytes `a1…a1` and `a2…a2`: the same bytes as a key
/// hash (P2PKH) and as a script hash (P2SH).
const P2PKH_A1: &str = "yb45GS2r4K4wtMN8eER2PTToFRyUzsehET";
const P2SH_A1: &str = "8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm";
const P2PKH_A2: &str = "yb9P9Nsb7Rw6Gpz6qqY9joxkF7tmNrYAHh";
const P2SH_A2: &str = "8uFQ1EojCbs5KP7ct5Eb4e2Z65idRF1Gcw";
const HASH_A1: [u8; 20] = [0xa1; 20];
const HASH_A2: [u8; 20] = [0xa2; 20];

/// A regular masternode of the Core 24 recording whose payout list has one key hash entry.
const SINGLE_PAYOUT_MASTERNODE: &str =
    "813a7c3f28817988a8e6ce66e07e43e261e78398373bfbaae94c898645111d6b";
/// The script of its payout, which pays the key hash `HASH_A1` in these tests.
const SCRIPT_A1: &str = "76a914a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a188ac";

fn fixture(path: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/supporting_files")
        .join(path);
    serde_json::from_str(&std::fs::read_to_string(path).expect("expected to read the fixture"))
        .expect("expected JSON")
}

fn pro_tx_hash(hex: &str) -> ProTxHash {
    serde_json::from_value(json!(hex)).expect("expected a ProTx hash")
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

/// Processes `steps`, a full `protx listdiff` answer and then one diff per Core height, through
/// the `update_masternode_list` dispatcher at `platform_version`, one block per Core height, and
/// stores the platform state after each block as block execution does. Calls `after_block` with
/// the state the block left and the state read back from storage, which a node that restarts
/// continues from; the next block continues from the state the block left.
fn after_each_block(
    platform_version: &PlatformVersion,
    steps: &[(u32, Value)],
    mut after_block: impl FnMut(
        &TempPlatform<MockCoreRPCLike>,
        &Transaction,
        u32,
        &PlatformState,
        &PlatformState,
    ),
) {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let responses: BTreeMap<u32, MasternodeListDiff> = steps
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

    let transaction = platform.drive.grove.start_transaction();
    let mut committed: Option<PlatformState> = None;
    let mut block_state = platform.state.load().as_ref().clone();
    for (height, (core_height, _)) in (1..).zip(steps) {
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
        let read_back = Platform::<MockCoreRPCLike>::fetch_platform_state(
            &platform.drive,
            Some(&transaction),
            platform_version,
        )
        .expect("expected to read the platform state")
        .expect("expected a stored platform state");
        after_block(
            &platform,
            &transaction,
            *core_height,
            &block_state,
            &read_back,
        );
        committed = Some(block_state.clone());
    }
}

/// Every protocol version with its own generation of the masternode list update, and the latest.
fn platform_versions() -> Vec<&'static PlatformVersion> {
    let mut versions: Vec<_> = [13, 14, 15]
        .into_iter()
        .map(|version| PlatformVersion::get(version).expect("a shipped protocol version"))
        .collect();
    versions.push(PlatformVersion::latest());
    versions
}

/// A masternode held in memory since Core listed it and one read back from the stored list must
/// be the same masternode, or a node that restarted would decide a later diff on other values
/// than a node that kept running. The stored list keeps the 20 bytes of a payout, so the state
/// holds the address `stored_payout_address` builds from them and never the address Core
/// printed, whether that was a key hash or a script hash address.
#[test]
fn should_hold_the_same_payout_addresses_on_a_running_and_a_restarted_node() {
    let directory = "core_operator_payout_protx_list_diffs/v23.1.8";
    let recording = fixture(&format!("{directory}/recording.json"));
    let masternode = |name: &str| {
        recording["masternodes"][name]
            .as_str()
            .expect("expected a recorded masternode")
            .to_string()
    };
    let (mn1, mn2, mn3) = (masternode("MN1"), masternode("MN2"), masternode("MN3"));
    let mut steps = vec![(302, fixture(&format!("{directory}/listdiff_1_302.json")))];
    for (height, masternode, state_diff) in [
        (303, &mn1, json!({ "payoutAddress": P2SH_A1 })),
        (304, &mn2, json!({ "payoutAddress": P2PKH_A1 })),
        (305, &mn1, json!({ "payoutAddress": P2SH_A1 })),
        (306, &mn1, json!({ "operatorPayoutAddress": P2PKH_A2 })),
        (307, &mn3, json!({ "operatorPayoutAddress": P2SH_A2 })),
        (308, &mn3, json!({ "operatorPayoutAddress": P2SH_A2 })),
        (309, &mn1, json!({ "operatorPayoutAddress": "" })),
    ] {
        steps.push(diff_updating(height, masternode, state_diff));
    }

    for platform_version in platform_versions() {
        // Operator payouts follow Core's diffs from protocol version 15.
        let follows_operator_payouts = platform_version.protocol_version >= 15;
        let mut payouts_at_the_end = BTreeMap::new();
        after_each_block(
            platform_version,
            &steps,
            |_, _, core_height, running, restarted| {
                let context = format!(
                    "protocol version {}, Core height {core_height}",
                    platform_version.protocol_version
                );
                assert_eq!(
                    running.full_masternode_list().len(),
                    3,
                    "{context}: the recorded masternodes are listed"
                );
                for (pro_tx_hash, masternode) in running.full_masternode_list() {
                    let read_back = &restarted.full_masternode_list()[pro_tx_hash].state;
                    for (kind, held, read_back) in [
                        (
                            "owner",
                            &masternode.state.payout_address,
                            &read_back.payout_address,
                        ),
                        (
                            "operator",
                            &masternode.state.operator_payout_address,
                            &read_back.operator_payout_address,
                        ),
                    ] {
                        assert_eq!(held, read_back, "{context}: {kind} payout of {pro_tx_hash}");
                        assert_eq!(
                            held,
                            &payout_hash(held.as_ref()).map(stored_payout_address),
                            "{context}: {kind} payout of {pro_tx_hash} holds only its 20 bytes"
                        );
                    }
                    payouts_at_the_end.insert(
                        *pro_tx_hash,
                        (
                            payout_hash(masternode.state.payout_address.as_ref()),
                            payout_hash(masternode.state.operator_payout_address.as_ref()),
                        ),
                    );
                }
            },
        );

        assert_eq!(
            payouts_at_the_end[&pro_tx_hash(&mn1)],
            (Some(HASH_A1), None),
            "protocol version {}",
            platform_version.protocol_version
        );
        assert_eq!(
            payouts_at_the_end[&pro_tx_hash(&mn2)].0,
            Some(HASH_A1),
            "protocol version {}",
            platform_version.protocol_version
        );
        assert_eq!(
            payouts_at_the_end[&pro_tx_hash(&mn3)].1,
            follows_operator_payouts.then_some(HASH_A2),
            "protocol version {}",
            platform_version.protocol_version
        );
    }
}

/// The (purpose, key type, data, disabled) of every key of the owner identity of `masternode`.
fn owner_keys(
    platform: &TempPlatform<MockCoreRPCLike>,
    transaction: &Transaction,
    masternode: &str,
    platform_version: &PlatformVersion,
) -> BTreeMap<KeyID, (Purpose, KeyType, Vec<u8>, bool)> {
    platform
        .drive
        .fetch_full_identity(
            pro_tx_hash(masternode).to_byte_array(),
            Some(transaction),
            platform_version,
        )
        .expect("expected to fetch an identity")
        .expect("expected the owner identity")
        .public_keys()
        .iter()
        .map(|(key_id, key)| {
            (
                *key_id,
                (
                    key.purpose(),
                    key.key_type(),
                    key.data().to_vec(),
                    key.is_disabled(),
                ),
            )
        })
        .collect()
}

/// The entry of a payout list paying `SCRIPT_A1`, with `address` as its `address` field, or
/// without the field for `None`.
fn payout_entry(address: Option<Value>) -> Value {
    let mut entry = json!({ "script": SCRIPT_A1, "reward": 10000 });
    if let Some(address) = address {
        entry["address"] = address;
    }
    entry
}

/// Until protocol version 16 a sole payout entry needs an address. From 16 its script suffices.
#[test]
fn should_use_a_sole_payout_script_without_an_address_from_protocol_version_16() {
    let full_list = fixture("core_v24_protx_list_diffs/1-1250.json");
    for platform_version in [
        PlatformVersion::get(14).expect("expected protocol version 14"),
        PlatformVersion::get(15).expect("expected protocol version 15"),
        PlatformVersion::latest(),
    ] {
        for without_address in [None, Some(Value::Null), Some(json!(""))] {
            let context = format!(
                "protocol version {}, address {without_address:?}",
                platform_version.protocol_version
            );
            let steps = [
                (1250, full_list.clone()),
                // The masternode's payout moves to the key hash `HASH_A1`.
                diff_updating(
                    1251,
                    SINGLE_PAYOUT_MASTERNODE,
                    json!({ "payouts": [payout_entry(Some(json!(P2PKH_A1)))] }),
                ),
                // The same payout, printed without its address.
                diff_updating(
                    1252,
                    SINGLE_PAYOUT_MASTERNODE,
                    json!({ "payouts": [payout_entry(without_address.clone())] }),
                ),
            ];
            after_each_block(
                platform_version,
                &steps,
                |platform, transaction, core_height, _, _| {
                    let keys = owner_keys(
                        platform,
                        transaction,
                        SINGLE_PAYOUT_MASTERNODE,
                        platform_version,
                    );
                    let enabled_transfer_keys: Vec<_> = keys
                        .values()
                        .filter(|(purpose, _, _, disabled)| {
                            *purpose == Purpose::TRANSFER && !disabled
                        })
                        .map(|(_, key_type, data, _)| (*key_type, data.clone()))
                        .collect();
                    let expected = match core_height {
                        1251 => vec![(KeyType::ECDSA_HASH160, HASH_A1.to_vec())],
                        1252 if platform_version.protocol_version >= 16 => {
                            vec![(KeyType::ECDSA_HASH160, HASH_A1.to_vec())]
                        }
                        1252 => vec![],
                        _ => return,
                    };
                    assert_eq!(
                        enabled_transfer_keys, expected,
                        "{context}, Core height {core_height}"
                    );
                    assert!(
                        keys.values().any(|(purpose, _, _, disabled)| {
                            *purpose == Purpose::OWNER && !disabled
                        }),
                        "{context}, Core height {core_height}: the OWNER key stays enabled"
                    );
                },
            );
        }

        // The same rule applies at registration.
        let mut listed_without_address = full_list.clone();
        let entry = listed_without_address["addedMNs"]
            .as_array_mut()
            .expect("expected added masternodes")
            .iter_mut()
            .find(|masternode| masternode["proTxHash"] == SINGLE_PAYOUT_MASTERNODE)
            .expect("expected the masternode to be listed");
        entry["state"]["payouts"][0]
            .as_object_mut()
            .expect("expected a payout entry")
            .remove("address");
        after_each_block(
            platform_version,
            &[(1250, listed_without_address)],
            |platform, transaction, _, _, _| {
                let purposes: Vec<_> = owner_keys(
                    platform,
                    transaction,
                    SINGLE_PAYOUT_MASTERNODE,
                    platform_version,
                )
                .into_iter()
                .map(|(key_id, (purpose, ..))| (key_id, purpose))
                .collect();
                assert_eq!(
                    purposes,
                    if platform_version.protocol_version >= 16 {
                        vec![(0, Purpose::TRANSFER), (1, Purpose::OWNER)]
                    } else {
                        vec![(1, Purpose::OWNER)]
                    },
                    "protocol version {}",
                    platform_version.protocol_version
                );
            },
        );
    }
}

/// The client now refuses a payout list entry whose address is not the one its script pays.
/// The previous client kept only the 20 bytes of the address, so Platform read an address of
/// the other kind with the script's own bytes (`P2SH_A1` here) as the script's address and gave
/// it the TRANSFER key, and gave an address of other bytes (`P2PKH_A2`) none. Core derives the
/// address it prints from the script, so it prints neither; if it did, the list would not
/// decode and the block would fail.
#[test]
fn should_not_decode_a_payout_list_entry_whose_address_is_not_its_scripts() {
    for address in [P2SH_A1, P2PKH_A2] {
        let (_, list_diff) = diff_updating(
            1251,
            SINGLE_PAYOUT_MASTERNODE,
            json!({ "payouts": [payout_entry(Some(json!(address)))] }),
        );
        assert!(
            serde_json::from_value::<MasternodeListDiff>(list_diff).is_err(),
            "{address} is not the address of {SCRIPT_A1}"
        );
    }
}

/// The client reads three more shapes of a masternode state than it did, none of which Core
/// prints: an owner or voting address given as its 20 bytes, and a null platform node id. Each
/// decodes to a state the client already gave for a shape Core does print, so none of them
/// brings Platform a masternode it could not be given before.
#[test]
fn should_decode_the_newly_read_state_shapes_as_states_core_already_prints() {
    let full_list = fixture("core_v24_protx_list_diffs/1-1250.json");
    let listed = full_list["addedMNs"]
        .as_array()
        .expect("expected added masternodes");
    let evonode = listed
        .iter()
        .find(|masternode| masternode["type"] == "Evo")
        .expect("expected an evonode")["state"]
        .clone();
    let as_printed: DMNState =
        serde_json::from_value(evonode.clone()).expect("expected Core's state to decode");

    let mut addresses_as_bytes = evonode.clone();
    addresses_as_bytes["ownerAddress"] =
        json!(as_printed.owner_address.expect("expected an owner address"));
    addresses_as_bytes["votingAddress"] = json!(as_printed.voting_address);
    assert_eq!(
        serde_json::from_value::<DMNState>(addresses_as_bytes).expect("expected to decode"),
        as_printed
    );

    // Core prints no platform node id for a regular masternode.
    let regular = listed
        .iter()
        .find(|masternode| masternode["type"] == "Regular")
        .expect("expected a regular masternode")["state"]
        .clone();
    assert!(regular.get("platformNodeID").is_none());
    let mut null_node_id = regular.clone();
    null_node_id["platformNodeID"] = Value::Null;
    assert_eq!(
        serde_json::from_value::<DMNState>(null_node_id).expect("expected to decode"),
        serde_json::from_value::<DMNState>(regular).expect("expected Core's state to decode")
    );
}
