use super::super::list::test_support::{evonode, evonode_entry, masternode, masternode_entry};
use super::super::list::MasternodeListSummary;
use super::super::record::core_v24_vectors::{decode, EVO_PRO_UP_SERV_TX};
use super::*;
use crate::broadcaster::BroadcastError;
use crate::test_support::{
    funded_wallet_manager, funded_wallet_manager_with_outputs, WalletSigner,
};
use crate::wallet::core::core_fee_rate;
use dashcore::bls_sig_utils::BLSPublicKey;
use dashcore::hash_types::{MerkleRootAssetUnlocks, MerkleRootMasternodeList, MerkleRootQuorums};
use dashcore::sml::masternode_list_entry::net_info::{
    Bip155Network, ExtNetInfo, NetInfoEntry, NetInfoPurpose,
};
use dashcore::sml::masternode_list_entry::{EntryMasternodeType, MasternodeNetInfo};
use dashcore::ProTxHash;
use dpp::bls::{PublicKey as BlsPublicKey, Signature as BlsSignature};
use key_wallet::account::StandardAccountType;
use std::sync::{Arc, Mutex};

/// A fixed valid BLS12-381 secret scalar (big-endian, below the group
/// order) so the test keypair is deterministic.
const OPERATOR_SECRET: [u8; 32] = [7u8; 32];

fn operator_entry(seed: u8, evo: bool) -> MasternodeListEntry {
    let (basic, _) = bls_public_keys(&OPERATOR_SECRET).expect("valid test scalar");
    let mut entry = if evo {
        evonode_entry(seed)
    } else {
        masternode_entry(seed)
    };
    entry.operator_public_key = BLSPublicKey::from(basic);
    entry
}

#[derive(Default)]
struct RecordingBroadcaster {
    sent: Mutex<Vec<Transaction>>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for RecordingBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.sent
            .lock()
            .expect("broadcaster lock")
            .push(transaction.clone());
        Ok(transaction.txid())
    }
}

impl RecordingBroadcaster {
    fn sent_count(&self) -> usize {
        self.sent.lock().expect("broadcaster lock").len()
    }
}

/// A BIP44-funded core wallet holding one UTXO per value in `outputs`,
/// with a broadcaster that records what it is given.
async fn core_with_outputs(
    outputs: &[u64],
) -> (
    CoreWallet<RecordingBroadcaster>,
    Arc<RecordingBroadcaster>,
    WalletSigner,
) {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let core = CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        broadcaster.clone(),
        generation,
    );
    (core, broadcaster, signer)
}

fn regular_placeholder() -> ProviderUpdateServicePayload {
    let entry = operator_entry(0x44, false);
    prepare_update_service_placeholder(&entry, Network::Devnet, false, None, ScriptBuf::new())
        .expect("placeholder")
}

/// The version-3 ProUpServTx Dash Core v24 mined for evonode
/// `a9cbebcd…`: CoreP2P 68.67.122.237:20001, PlatformP2P port 26656,
/// PlatformHttps port 1443, no operator payout.
fn core_v3_update() -> ProviderUpdateServicePayload {
    let Some(TransactionPayload::ProviderUpdateServicePayloadType(payload)) =
        decode(EVO_PRO_UP_SERV_TX).special_transaction_payload
    else {
        panic!("the vector is a ProUpServTx");
    };
    payload
}

/// The version-3 list entry that update leaves behind, operated by the
/// test operator key.
fn core_v3_evonode_entry() -> MasternodeListEntry {
    let update = core_v3_update();
    MasternodeListEntry {
        version: 3,
        pro_reg_tx_hash: ProTxHash::from_byte_array(update.pro_tx_hash.to_byte_array()),
        service_address: update.service_address,
        mn_type: EntryMasternodeType::HighPerformance {
            platform_http_port: 1443,
            platform_node_id: update.platform_node_id.expect("an evonode update"),
        },
        ..operator_entry(0, true)
    }
}

/// The list is keyed by the wire-order proTxHash; the fixtures'
/// `[seed; 32]` hashes read the same reversed, so the vector's real one
/// pins the orientation. V24 comes from the whole list: a legacy target
/// next to a version-3 entry is past V24 too.
#[test]
fn should_find_the_entry_in_wire_order_and_read_v24_from_the_whole_list() {
    let display = hex::decode("a9cbebcd8f262c822146b9354ce994afe7d0974356d7223284ff510659b2a122")
        .expect("hex");
    let mut wire = [0u8; 32];
    wire.copy_from_slice(&display);
    wire.reverse();

    let v3 = core_v3_evonode_entry();
    let legacy = operator_entry(0x22, true);
    let legacy_hash = legacy.pro_reg_tx_hash.to_byte_array();
    let mixed = vec![legacy.clone(), v3.clone()];

    let (found, v24_active) = update_service_target(&mixed, &wire).expect("found by wire order");
    assert_eq!(found, &v3);
    assert!(v24_active);

    let (found, v24_active) =
        update_service_target(&mixed, &legacy_hash).expect("legacy entry found");
    assert_eq!(found, &legacy);
    assert!(
        v24_active,
        "a version-3 neighbour shows V24 for a legacy target"
    );

    let pre_v24 = vec![legacy.clone(), operator_entry(0x33, false)];
    let (_, v24_active) = update_service_target(&pre_v24, &legacy_hash).expect("found");
    assert!(
        !v24_active,
        "no version-3 entry: the list does not show V24"
    );

    let mut display_order = [0u8; 32];
    display_order.copy_from_slice(&display);
    let err = update_service_target(&mixed, &display_order)
        .expect_err("a display-order hash is not the wire-order key");
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains("not in the masternode list")),
        "got {err:?}"
    );
}

/// The vector's operator sign hash in wire order (`27fb283c…a21c72b6`
/// in display order): SHA256d of Core's base payload bytes, computed
/// outside dashcore.
const CORE_V3_SIGN_HASH: &str = "b6721ca2ba4de4face21a4db3eae09590049149307057456019ed2323c28fb27";

/// A legacy form of the vector's evonode, as before V24, at the address
/// the version-3 update keeps as its CoreP2P entry.
fn legacy_core_evonode_entry(service_address: &str) -> MasternodeListEntry {
    MasternodeListEntry {
        version: 2,
        service_address: MasternodeNetInfo::Legacy(
            service_address.parse().expect("socket address"),
        ),
        ..core_v3_evonode_entry()
    }
}

fn base_payload_bytes(payload: &ProviderUpdateServicePayload) -> Vec<u8> {
    let mut bytes = Vec::new();
    payload
        .base_payload_data_encode(&mut bytes)
        .expect("the payload version and address form agree");
    bytes
}

/// The placeholder, committed to the vector's inputs, is the payload
/// Core produced: the same bytes Core signed (the payload is the
/// transaction's last 220 bytes, ending in the 96-byte signature), the
/// same sign hash, and the same payload field by field, so a scalar
/// port the version-3 encoding skips cannot hide.
fn assert_matches_core_v3_vector(mut placeholder: ProviderUpdateServicePayload) {
    let core = core_v3_update();
    placeholder.inputs_hash = core.inputs_hash;

    let raw = hex::decode(EVO_PRO_UP_SERV_TX.0.trim()).expect("vector hex");
    assert_eq!(
        hex::encode(base_payload_bytes(&placeholder)),
        hex::encode(&raw[raw.len() - 220..raw.len() - 96]),
        "the base payload is Core's"
    );
    assert_eq!(
        hex::encode(placeholder.base_payload_hash().as_byte_array()),
        CORE_V3_SIGN_HASH
    );
    assert_eq!(
        placeholder,
        ProviderUpdateServicePayload {
            payload_sig: BLSSignature::from([0u8; 96]),
            ..core
        }
    );
}

/// The payload signature verifies under the basic scheme against the
/// operator public key, over base_payload_hash — the exact convention
/// `verify_message_digest` checks real mainnet signatures with.
fn assert_operator_signature(payload: &ProviderUpdateServicePayload) {
    let secret = BlsSecretKey::from_be_bytes(&OPERATOR_SECRET).expect("valid test scalar");
    let public_key = BlsPublicKey::from(&secret);
    let signature = BlsSignature::from_compressed(payload.payload_sig.as_bytes())
        .expect("compressed signature decodes");
    signature
        .verify(&public_key, payload.base_payload_hash().as_byte_array())
        .expect("operator BLS signature verifies over base_payload_hash");
}

/// A version-3 entry is re-asserted at version 3 with its address map
/// copied verbatim: from the list entry Core's update left behind, the
/// wallet rebuilds that update.
#[test]
fn should_reassert_a_v3_evonode_entry_as_core_encoded_it() {
    let placeholder = prepare_update_service_placeholder(
        &core_v3_evonode_entry(),
        Network::Devnet,
        true,
        None,
        ScriptBuf::new(),
    )
    .expect("a version-3 evonode is re-asserted");
    assert_matches_core_v3_vector(placeholder);
}

/// After V24 Core refuses an evonode update below version 3, so a
/// legacy evonode's address and platform ports become a version-3
/// address map, as `protx update_service_evo` builds one from bare
/// ports. The vector has exactly that shape, so the conversion must
/// reproduce Core's bytes, also from an IPv4-mapped address.
#[test]
fn should_convert_a_legacy_evonode_to_cores_v3_encoding_after_v24() {
    for address in ["68.67.122.237:20001", "[::ffff:68.67.122.237]:20001"] {
        let placeholder = prepare_update_service_placeholder(
            &legacy_core_evonode_entry(address),
            Network::Devnet,
            true,
            Some(26656),
            ScriptBuf::new(),
        )
        .expect("a legacy evonode is converted");
        assert_matches_core_v3_vector(placeholder);
    }

    let err = prepare_update_service_placeholder(
        &legacy_core_evonode_entry("68.67.122.237:20001"),
        Network::Devnet,
        true,
        None,
        ScriptBuf::new(),
    )
    .expect_err("the converted address map needs the caller's P2P port");
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains("requires the platform P2P port")),
        "got {err:?}"
    );
}

/// Before version 3 Core holds a mainnet evonode to Platform P2P port
/// 26656; the version-3 address map has no such rule. On mainnet the
/// conversion therefore takes only 26656, so a mistyped port cannot
/// reach the chain and stay there. Elsewhere, and on the version-2 path
/// Core still checks, the port is left to Core.
#[test]
fn should_hold_a_mainnet_legacy_evonode_conversion_to_port_26656() {
    let entry = legacy_core_evonode_entry("68.67.122.237:20001");
    let build = |network, v24_active, port| {
        prepare_update_service_placeholder(
            &entry,
            network,
            v24_active,
            Some(port),
            ScriptBuf::new(),
        )
    };

    let err = build(Network::Mainnet, true, 26657).expect_err("another port is refused on mainnet");
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains("26657") && message.contains("26656")),
        "got {err:?}"
    );

    let converted = build(Network::Mainnet, true, 26656).expect("26656 is converted");
    assert_eq!(converted.version, ProTxVersion::ExtAddr as u16);
    let off_mainnet = build(Network::Testnet, true, 36656).expect("left to Core");
    assert_eq!(off_mainnet.version, ProTxVersion::ExtAddr as u16);
    let before_v24 = build(Network::Mainnet, false, 26657).expect("left to Core");
    assert_eq!(before_v24.version, ProTxVersion::BasicBLS as u16);
}

/// The V24 conversion of the vector's evonode, legacy at the given Core
/// P2P and Platform HTTPS ports, with the caller's Platform P2P port.
fn convert(
    core_p2p_port: u16,
    platform_p2p_port: u16,
    platform_https_port: u16,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let mut entry = legacy_core_evonode_entry(&format!("68.67.122.237:{core_p2p_port}"));
    let EntryMasternodeType::HighPerformance {
        platform_http_port, ..
    } = &mut entry.mn_type
    else {
        panic!("an evonode entry");
    };
    *platform_http_port = platform_https_port;
    prepare_update_service_placeholder(
        &entry,
        Network::Devnet,
        true,
        Some(platform_p2p_port),
        ScriptBuf::new(),
    )
}

/// Dash Core v24 checks every port of a version-3 address map with
/// `IsBadPort` and refuses the transaction (`bad-protx-netinfo-port`),
/// a rule pre-v3 evonodes were never held to. Converting a legacy
/// evonode with such a port would build a transaction that never
/// confirms and keeps its inputs reserved, so the conversion refuses it
/// first, naming the port. Only Platform HTTPS may use 443.
#[test]
fn should_refuse_a_legacy_evonode_conversion_with_a_port_core_v24_refuses() {
    // The system ports and Dash Core's list of well-known ports.
    let core_refused = [
        1, 80, 1023, 1719, 1720, 1723, 2049, 3659, 4045, 5060, 5061, 6000, 6566, 6665, 6666, 6667,
        6668, 6669, 6697, 8332, 8333, 10080, 18332, 18333,
    ];
    let assert_refused = |result: Result<_, PlatformWalletError>, purpose: &str, port: u16| {
        let err = result.expect_err("Core refuses the port");
        assert!(
            matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains(&format!("{purpose} port {port},"))),
            "{purpose} port {port}: got {err:?}"
        );
    };

    for port in core_refused.into_iter().chain([443]) {
        assert_refused(convert(port, 26656, 1443), "CoreP2P", port);
        assert_refused(convert(20001, port, 1443), "PlatformP2P", port);
    }
    for port in core_refused.into_iter().chain([0]) {
        assert_refused(convert(20001, 26656, port), "PlatformHttps", port);
    }
    assert_refused(convert(20001, 0, 1443), "PlatformP2P", 0);

    // Mainnet evonodes serve Platform HTTPS on 443.
    let converted = convert(20001, 26656, 443).expect("Platform HTTPS may use 443");
    assert_eq!(converted.version, ProTxVersion::ExtAddr as u16);
    convert(1024, 1025, 1026).expect("ports above the system ports are accepted");
}

/// Dash Core v24 also refuses a version-3 address map that lists one
/// address twice (`bad-protx-dup-netinfo-entry`). The conversion gives
/// all three services the legacy IP, so a Platform P2P port equal to the
/// Core P2P or Platform HTTPS port repeats an address and the
/// transaction would never confirm; the conversion refuses it first,
/// naming the port. A pre-v3 entry cannot share its Core P2P and
/// Platform HTTPS ports, since Core refused that already.
#[test]
fn should_refuse_a_legacy_evonode_conversion_that_repeats_an_address() {
    for (port, other) in [(20001, "CoreP2P"), (1443, "PlatformHttps")] {
        let err = convert(20001, port, 1443).expect_err("Core refuses a repeated address");
        assert!(
            matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains(&format!("port {port},")) && message.contains("PlatformP2P") && message.contains(other)),
            "Platform P2P port {port}: got {err:?}"
        );
    }
    convert(20001, 26656, 1443).expect("distinct ports are accepted");
}

/// A version-3 regular masternode is re-asserted at version 3 with its
/// address map verbatim. Core also accepts a version-2 update for it,
/// but that replaces the whole map with one address.
#[test]
fn should_reassert_a_v3_regular_masternode_entry_verbatim() {
    let core_p2p = |network, addr: Vec<u8>| NetInfoEntry::Service {
        network,
        addr,
        port: 9999,
    };
    let entry = MasternodeListEntry {
        version: 3,
        service_address: MasternodeNetInfo::Extended(ExtNetInfo {
            version: 1,
            purposes: vec![(
                NetInfoPurpose::CoreP2P,
                vec![
                    core_p2p(Bip155Network::Ipv4, vec![10, 0, 0, 0x66]),
                    core_p2p(
                        Bip155Network::Ipv6,
                        "2001:db8::66"
                            .parse::<std::net::Ipv6Addr>()
                            .expect("ipv6")
                            .octets()
                            .to_vec(),
                    ),
                ],
            )],
        }),
        ..operator_entry(0x66, false)
    };

    let placeholder =
        prepare_update_service_placeholder(&entry, Network::Devnet, true, None, ScriptBuf::new())
            .expect("a version-3 regular masternode is re-asserted");
    assert_eq!(placeholder.version, ProTxVersion::ExtAddr as u16);
    assert_eq!(placeholder.service_address, entry.service_address);
    assert_eq!(
        placeholder.mn_type,
        Some(ProviderMasternodeType::Regular as u16)
    );
    assert_eq!(placeholder.platform_node_id, None);
    assert_eq!(placeholder.platform_p2p_port, None);
    assert_eq!(placeholder.platform_http_port, None);
    assert_eq!(
        base_payload_bytes(&placeholder).len() + 96,
        placeholder.size()
    );
}

/// The payload's payout script replaces the on-chain one, so both
/// version-3 paths carry the resolved script. The vector's is empty, so
/// the byte comparisons cannot catch a dropped one.
#[test]
fn should_keep_the_operator_payout_script_at_version_3() {
    let payout = DashAddress::dummy(Network::Devnet, 3).script_pubkey();
    let v3 = core_v3_evonode_entry();
    let legacy = legacy_core_evonode_entry("68.67.122.237:20001");
    for (entry, platform_p2p_port) in [(&v3, None), (&legacy, Some(26656))] {
        let placeholder = prepare_update_service_placeholder(
            entry,
            Network::Devnet,
            true,
            platform_p2p_port,
            payout.clone(),
        )
        .expect("version-3 placeholder");
        assert_eq!(placeholder.version, ProTxVersion::ExtAddr as u16);
        assert_eq!(placeholder.script_payout, payout);
    }
}

/// Hosts cannot tell a version-3 evonode from a legacy one and pass the
/// platform P2P port for every evonode. The on-chain port, or none, is
/// accepted; any other is refused rather than silently ignored, since
/// the re-asserted address map keeps the on-chain one.
#[test]
fn should_accept_a_v3_evonode_p2p_port_only_when_it_matches() {
    let entry = core_v3_evonode_entry();
    let with_port = prepare_update_service_placeholder(
        &entry,
        Network::Devnet,
        true,
        Some(26656),
        ScriptBuf::new(),
    )
    .expect("the on-chain port is accepted");
    let without_port =
        prepare_update_service_placeholder(&entry, Network::Devnet, true, None, ScriptBuf::new())
            .expect("no port is accepted");
    assert_eq!(with_port, without_port);
    assert_eq!(with_port.platform_p2p_port, None);

    let err = prepare_update_service_placeholder(
        &entry,
        Network::Devnet,
        true,
        Some(26657),
        ScriptBuf::new(),
    )
    .expect_err("another port is refused");
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains("26657") && message.contains("26656")),
        "the refusal names both ports, got {err:?}"
    );
    prepare_update_service_placeholder(&entry, Network::Devnet, true, Some(1443), ScriptBuf::new())
        .expect_err("the PlatformHttps port is not a Platform P2P port");
}

/// Before V24 Core rejects version 3, so a legacy evonode keeps the
/// version-2 payload with scalar platform ports: what mainnet and
/// testnet build until V24 activates there.
#[test]
fn should_keep_version_2_for_a_legacy_evonode_before_v24() {
    let entry = operator_entry(0x22, true);
    let placeholder = prepare_update_service_placeholder(
        &entry,
        Network::Devnet,
        false,
        Some(26656),
        ScriptBuf::new(),
    )
    .expect("version-2 evonode placeholder");
    assert_eq!(placeholder.version, ProTxVersion::BasicBLS as u16);
    assert_eq!(placeholder.service_address, entry.service_address);
    assert_eq!(placeholder.platform_p2p_port, Some(26656));
    assert_eq!(placeholder.platform_http_port, Some(443));
    assert_eq!(
        base_payload_bytes(&placeholder).len() + 96,
        placeholder.size()
    );
}

/// Core accepts a version-2 update for a regular masternode on either
/// side of V24, and it leaves a version-2 state at version 2.
#[test]
fn should_keep_version_2_for_a_legacy_regular_masternode_after_v24() {
    let entry = operator_entry(0x11, false);
    let placeholder =
        prepare_update_service_placeholder(&entry, Network::Devnet, true, None, ScriptBuf::new())
            .expect("version-2 regular placeholder");
    assert_eq!(placeholder.version, ProTxVersion::BasicBLS as u16);
    assert_eq!(placeholder.service_address, entry.service_address);
    assert_eq!(
        base_payload_bytes(&placeholder).len() + 96,
        placeholder.size()
    );
}

/// A coinbase payload of `version` as a masternode list diff carries it.
fn coinbase(version: u16) -> CoinbasePayload {
    CoinbasePayload {
        version,
        height: 1,
        merkle_root_masternode_list: MerkleRootMasternodeList::all_zeros(),
        merkle_root_quorums: MerkleRootQuorums::all_zeros(),
        best_cl_height: Some(0),
        best_cl_signature: Some(BLSSignature::from([0u8; 96])),
        asset_locked_amount: Some(0),
        merkle_root_asset_unlocks: (version >= V24_COINBASE_PAYLOAD_VERSION)
            .then(MerkleRootAssetUnlocks::all_zeros),
    }
}

/// A coinbase the build must not read: the payload does not depend on
/// V24.
async fn coinbase_not_read() -> Option<CoinbasePayload> {
    panic!("the coinbase must not be read for this payload")
}

/// The placeholder for `entry` as the wallet builds it for the list's
/// view of V24 and the SPV client's latest coinbase.
async fn placeholder_for(
    entry: &MasternodeListEntry,
    list_shows_v24: bool,
    platform_p2p_port: Option<u16>,
    latest_coinbase: impl Future<Output = Option<CoinbasePayload>>,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    update_service_placeholder(
        list_shows_v24,
        |v24_active| {
            prepare_update_service_placeholder(
                entry,
                Network::Devnet,
                v24_active,
                platform_p2p_port,
                ScriptBuf::new(),
            )
        },
        latest_coinbase,
    )
    .await
}

/// A list entry turns version 3 only when a version-3 ProRegTx or
/// ProUpServTx for it is mined, so right after V24 activates every entry
/// is still legacy, while Core already refuses an evonode service update
/// below version 3 (`bad-protx-version-disallowed`). The coinbase shows
/// V24 then, so reviving a banned legacy evonode must build the
/// version-3 payload Core accepts.
#[tokio::test]
async fn should_revive_a_legacy_evonode_at_version_3_after_v24_before_any_v3_entry_exists() {
    let target = legacy_core_evonode_entry("68.67.122.237:20001");
    let entries = vec![
        target.clone(),
        operator_entry(0x11, false),
        operator_entry(0x22, true),
    ];
    let (entry, list_shows_v24) =
        update_service_target(&entries, &target.pro_reg_tx_hash.to_byte_array()).expect("found");
    assert!(!list_shows_v24, "every entry is still legacy");

    let placeholder = placeholder_for(entry, list_shows_v24, Some(26656), async {
        Some(coinbase(V24_COINBASE_PAYLOAD_VERSION))
    })
    .await
    .expect("a legacy evonode is converted");
    assert_matches_core_v3_vector(placeholder);
}

/// Converting a legacy evonode to version 3 registers its Platform P2P
/// and HTTPS endpoints for the first time, and Core refuses the update
/// when another masternode advertises one (`bad-protx-dup-netinfo-entry`).
/// The version-2 payload registers the Core address only.
#[tokio::test]
async fn should_refuse_an_unban_conversion_onto_an_endpoint_another_masternode_advertises() {
    let target = legacy_core_evonode_entry("68.67.122.237:20001");
    let neighbour = MasternodeListEntry {
        service_address: MasternodeNetInfo::Legacy(
            "68.67.122.237:26656".parse().expect("socket address"),
        ),
        ..operator_entry(0x22, false)
    };
    let entries = vec![target.clone(), neighbour];
    let build = |coinbase_version| {
        entry_placeholder(
            &target,
            &entries,
            Network::Devnet,
            false,
            Some(26656),
            ScriptBuf::new(),
            async move { Some(coinbase(coinbase_version)) },
        )
    };

    let err = build(V24_COINBASE_PAYLOAD_VERSION)
        .await
        .expect_err("the platform endpoint is in use");
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(message)
            if message.contains("68.67.122.237:26656")
                && message.contains("bad-protx-dup-netinfo-entry")),
        "got {err:?}"
    );

    let before_v24 = build(V24_COINBASE_PAYLOAD_VERSION - 1)
        .await
        .expect("a platform port is not a registered address at version 2");
    assert_eq!(before_v24.version, ProTxVersion::BasicBLS as u16);
}

/// The version-3 payload is checked again once the coinbase shows V24:
/// a mainnet conversion takes only port 26656, and another port is
/// refused rather than sent at version 2, which Core would refuse too.
#[tokio::test]
async fn should_refuse_a_mainnet_conversion_off_port_26656_once_the_coinbase_shows_v24() {
    let entry = legacy_core_evonode_entry("68.67.122.237:20001");
    let err = update_service_placeholder(
        false,
        |v24_active| {
            prepare_update_service_placeholder(
                &entry,
                Network::Mainnet,
                v24_active,
                Some(26657),
                ScriptBuf::new(),
            )
        },
        async { Some(coinbase(V24_COINBASE_PAYLOAD_VERSION)) },
    )
    .await
    .expect_err("another port is refused on mainnet");
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains("26656")),
        "got {err:?}"
    );
}

/// Before V24 the coinbase payload is below version 4 and Core refuses
/// version 3, so a legacy evonode keeps its version-2 payload.
#[tokio::test]
async fn should_keep_version_2_for_a_legacy_evonode_while_the_coinbase_shows_no_v24() {
    let entry = legacy_core_evonode_entry("68.67.122.237:20001");
    let placeholder = placeholder_for(&entry, false, Some(26656), async {
        Some(coinbase(V24_COINBASE_PAYLOAD_VERSION - 1))
    })
    .await
    .expect("version-2 evonode placeholder");
    assert_eq!(placeholder.version, ProTxVersion::BasicBLS as u16);
    assert_eq!(placeholder.platform_p2p_port, Some(26656));
}

/// Core requires coinbase payload version 4 or later exactly while V24
/// is active, so a legacy evonode's payload follows the coinbase: the
/// version-3 coinbase of the last block before the fork keeps version 2,
/// and version 4, or any later version, builds version 3.
#[tokio::test]
async fn should_read_v24_from_the_coinbase_payload_version() {
    let entry = legacy_core_evonode_entry("68.67.122.237:20001");
    for (coinbase_version, payload_version) in [
        (V24_COINBASE_PAYLOAD_VERSION - 1, ProTxVersion::BasicBLS),
        (V24_COINBASE_PAYLOAD_VERSION, ProTxVersion::ExtAddr),
        (V24_COINBASE_PAYLOAD_VERSION + 1, ProTxVersion::ExtAddr),
    ] {
        let placeholder = placeholder_for(&entry, false, Some(26656), async {
            Some(coinbase(coinbase_version))
        })
        .await
        .expect("evonode placeholder");
        assert_eq!(
            placeholder.version, payload_version as u16,
            "coinbase payload version {coinbase_version}"
        );
    }
}

/// Without a coinbase, as after a restart before the session's first
/// masternode list diff, either payload may be refused by Core, so
/// nothing is built and the caller is told to retry.
#[tokio::test]
async fn should_refuse_retryably_while_the_spv_client_has_no_coinbase() {
    let entry = legacy_core_evonode_entry("68.67.122.237:20001");
    let err = placeholder_for(&entry, false, Some(26656), async { None })
        .await
        .expect_err("V24 is unknown without a coinbase");
    assert!(
        matches!(&err, PlatformWalletError::TransactionBuild(message)
            if message.contains("cannot tell whether Dash Core's V24 fork is active")
                && message.contains("try again")),
        "got {err:?}"
    );
}

/// Only an evonode payload below version 3 changes with V24, so only
/// then is the coinbase read: regular and version-3 unbans never depend
/// on it, a version-3 neighbour already proves V24, and a request the
/// wallet refuses anyway fails on its own error first.
#[tokio::test]
async fn should_read_the_coinbase_only_for_a_payload_core_refuses_after_v24() {
    let legacy_evonode = legacy_core_evonode_entry("68.67.122.237:20001");
    let legacy_regular = operator_entry(0x11, false);
    let v3_regular = MasternodeListEntry {
        version: 3,
        service_address: MasternodeNetInfo::Extended(ExtNetInfo {
            version: 1,
            purposes: vec![(
                NetInfoPurpose::CoreP2P,
                vec![NetInfoEntry::Service {
                    network: Bip155Network::Ipv4,
                    addr: vec![10, 0, 0, 0x11],
                    port: 9999,
                }],
            )],
        }),
        ..legacy_regular.clone()
    };

    let regular = placeholder_for(&legacy_regular, false, None, coinbase_not_read())
        .await
        .expect("a regular masternode needs no coinbase");
    assert_eq!(regular.version, ProTxVersion::BasicBLS as u16);
    let v3 = placeholder_for(&v3_regular, true, None, coinbase_not_read())
        .await
        .expect("a version-3 regular masternode needs no coinbase");
    assert_eq!(v3.version, ProTxVersion::ExtAddr as u16);
    let v3_evonode = placeholder_for(&core_v3_evonode_entry(), true, None, coinbase_not_read())
        .await
        .expect("a version-3 evonode needs no coinbase");
    assert_matches_core_v3_vector(v3_evonode);
    let shown_by_list = placeholder_for(&legacy_evonode, true, Some(26656), coinbase_not_read())
        .await
        .expect("a version-3 neighbour shows V24");
    assert_matches_core_v3_vector(shown_by_list);

    let err = placeholder_for(&legacy_evonode, false, None, coinbase_not_read())
        .await
        .expect_err("an evonode request without its P2P port is refused");
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains("requires the platform P2P port")),
        "got {err:?}"
    );
}

/// A masternode registered without addresses, or whose address map
/// this wallet cannot read, has nothing to re-assert. It is refused
/// before anything is funded.
#[test]
fn should_refuse_an_entry_with_nothing_to_reassert() {
    let mut empty_map = core_v3_evonode_entry();
    empty_map.service_address = MasternodeNetInfo::Extended(ExtNetInfo {
        version: 1,
        purposes: vec![],
    });
    // An address-less registration reads back as `[::]:0`.
    let legacy = |address: &str| MasternodeListEntry {
        service_address: MasternodeNetInfo::Legacy(address.parse().expect("socket address")),
        ..operator_entry(0x33, false)
    };

    for entry in [
        empty_map,
        legacy("[::]:0"),
        legacy("0.0.0.0:9999"),
        legacy("10.0.0.51:0"),
    ] {
        let err = prepare_update_service_placeholder(
            &entry,
            Network::Devnet,
            true,
            None,
            ScriptBuf::new(),
        )
        .expect_err("nothing to re-assert");
        assert!(
            matches!(&err, PlatformWalletError::InvalidParameter(message) if message.contains("no service address")),
            "got {err:?}"
        );
    }
}

/// A version-3 payload is funded and signed like a version-2 one: it
/// commits to the selected inputs, its operator signature verifies,
/// and its size, which prices the fee, is the 220 bytes of Core's own
/// version-3 payload.
#[tokio::test]
async fn should_size_and_sign_a_version_3_pro_up_serv_tx() {
    let (core, broadcaster, signer) = core_with_outputs(&[1_000_000]).await;
    let placeholder = ProviderUpdateServicePayload {
        inputs_hash: InputsHash::all_zeros(),
        payload_sig: BLSSignature::from([0u8; 96]),
        ..core_v3_update()
    };
    let placeholder_size =
        TransactionPayload::ProviderUpdateServicePayloadType(placeholder.clone()).max_signed_size();

    let prepared =
        build_sign_update_service(&core, placeholder, Zeroizing::new(OPERATOR_SECRET), &signer)
            .await
            .expect("a version-3 update service builds and signs");

    let tx = prepared.transaction();
    let Some(TransactionPayload::ProviderUpdateServicePayloadType(payload)) =
        &tx.special_transaction_payload
    else {
        panic!("the transaction must carry the ProUpServTx payload");
    };
    assert_eq!(payload.version, ProTxVersion::ExtAddr as u16);
    assert_eq!(payload.inputs_hash, tx.hash_inputs());
    assert_operator_signature(payload);
    assert!(
        !tx.output.is_empty(),
        "a ProUpServTx always carries an output"
    );
    assert_eq!(payload.size(), placeholder_size);
    assert_eq!(payload.size(), 220);
    let serialized_len = dashcore::consensus::encode::serialize(tx).len();
    assert!(
        prepared.fee() >= core_fee_rate().calculate_fee(serialized_len),
        "fee {} pays for {serialized_len} bytes",
        prepared.fee()
    );
    assert_eq!(broadcaster.sent_count(), 0, "preparing must not broadcast");
}

/// A payload whose version and address form disagree cannot be
/// encoded. The finalizer reports that as a build error, which releases
/// the reservation, instead of panicking: a panic would abort a host
/// app across the FFI.
#[test]
fn should_refuse_rather_than_panic_on_a_version_and_address_mismatch() {
    let version_3_legacy = ProviderUpdateServicePayload {
        version: ProTxVersion::ExtAddr as u16,
        ..regular_placeholder()
    };
    let version_2_extended = ProviderUpdateServicePayload {
        version: ProTxVersion::BasicBLS as u16,
        ..core_v3_update()
    };
    for mismatched in [version_3_legacy, version_2_extended] {
        let unsigned = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![dashcore::TxOut {
                value: 0,
                script_pubkey: ScriptBuf::new(),
            }],
            special_transaction_payload: Some(
                TransactionPayload::ProviderUpdateServicePayloadType(mismatched),
            ),
        };
        let err = finalize_update_service_payload(&unsigned, &OPERATOR_SECRET)
            .expect_err("a mismatched payload is refused");
        assert!(
            matches!(&err, BuilderError::InvalidData(message) if message.contains("cannot be encoded")),
            "got {err:?}"
        );
    }
}

/// The placeholder re-asserts the list entry's address as a pre-v3
/// (legacy) entry; its wire encoding is dashcore's.
#[test]
fn should_carry_the_entry_address_as_a_legacy_entry() {
    let entry = operator_entry(0x44, false);
    let payload =
        prepare_update_service_placeholder(&entry, Network::Devnet, false, None, ScriptBuf::new())
            .expect("placeholder");
    assert!(matches!(
        entry.service_address,
        MasternodeNetInfo::Legacy(_)
    ));
    assert_eq!(payload.service_address, entry.service_address);
}

#[test]
fn payout_rule_reward_zero_requires_no_address() {
    let script = resolve_operator_payout_script(0, None, Network::Testnet)
        .expect("reward 0 with no address");
    assert!(script.is_empty(), "reward 0 always sends the empty script");

    let dummy = DashAddress::dummy(Network::Testnet, 3).to_string();
    let err = resolve_operator_payout_script(0, Some(&dummy), Network::Testnet)
        .expect_err("reward 0 with an address must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

#[test]
fn payout_rule_nonzero_reward_requires_an_explicit_address() {
    let err = resolve_operator_payout_script(500, None, Network::Testnet)
        .expect_err("a non-zero reward with no address must be refused, never cleared");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    let dummy = DashAddress::dummy(Network::Testnet, 3);
    let script = resolve_operator_payout_script(500, Some(&dummy.to_string()), Network::Testnet)
        .expect("explicit address accepted");
    assert_eq!(script, dummy.script_pubkey());
}

#[test]
fn payout_rule_rejects_an_address_for_another_network() {
    let mainnet = DashAddress::dummy(Network::Mainnet, 3).to_string();
    let err = resolve_operator_payout_script(500, Some(&mainnet), Network::Testnet)
        .expect_err("network mismatch must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

#[test]
fn operator_secret_matches_basic_or_legacy_serialization_only() {
    let (basic, legacy) = bls_public_keys(&OPERATOR_SECRET).expect("valid test scalar");

    verify_operator_secret(&basic, &OPERATOR_SECRET).expect("basic serialization matches");
    verify_operator_secret(&legacy, &OPERATOR_SECRET).expect("legacy serialization matches");

    let err = verify_operator_secret(&[0x42; 48], &OPERATOR_SECRET)
        .expect_err("a different operator key must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    // 0xFF.. exceeds the BLS12-381 scalar field order.
    let err = verify_operator_secret(&basic, &[0xFF; 32])
        .expect_err("an out-of-range scalar must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

#[test]
fn placeholder_for_a_regular_masternode_omits_the_platform_fields() {
    let entry = operator_entry(0x11, false);
    let payload =
        prepare_update_service_placeholder(&entry, Network::Devnet, false, None, ScriptBuf::new())
            .expect("regular placeholder");
    assert_eq!(
        payload.version,
        ProviderUpdateServicePayload::CURRENT_VERSION
    );
    assert_eq!(
        payload.mn_type,
        Some(ProviderMasternodeType::Regular as u16)
    );
    assert_eq!(
        payload.pro_tx_hash,
        Txid::from_byte_array(entry.pro_reg_tx_hash.to_byte_array())
    );
    assert_eq!(payload.platform_node_id, None);
    assert_eq!(payload.platform_p2p_port, None);
    assert_eq!(payload.platform_http_port, None);
    assert_eq!(payload.inputs_hash, InputsHash::all_zeros());
    assert_eq!(payload.payload_sig, BLSSignature::from([0u8; 96]));

    let err = prepare_update_service_placeholder(
        &entry,
        Network::Devnet,
        false,
        Some(26656),
        ScriptBuf::new(),
    )
    .expect_err("a platform P2P port on a regular masternode must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

#[test]
fn placeholder_for_an_evonode_requires_and_carries_the_platform_triplet() {
    let entry = operator_entry(0x22, true);
    let EntryMasternodeType::HighPerformance {
        platform_http_port,
        platform_node_id,
    } = entry.mn_type
    else {
        panic!("an evonode entry");
    };
    let payload = prepare_update_service_placeholder(
        &entry,
        Network::Devnet,
        false,
        Some(26656),
        ScriptBuf::new(),
    )
    .expect("evonode placeholder");
    assert_eq!(
        payload.mn_type,
        Some(ProviderMasternodeType::HighPerformance as u16)
    );
    assert_eq!(payload.platform_node_id, Some(platform_node_id));
    assert_eq!(payload.platform_p2p_port, Some(26656));
    assert_eq!(payload.platform_http_port, Some(platform_http_port));

    let err =
        prepare_update_service_placeholder(&entry, Network::Devnet, false, None, ScriptBuf::new())
            .expect_err("an evonode payload without the P2P port must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

fn registration_transaction(operator_reward: u16) -> Transaction {
    use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderRegistrationPayload;
    use dashcore::bls_sig_utils::BLSPublicKey;
    use dashcore::{OutPoint, PubkeyHash};

    Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: Some(TransactionPayload::ProviderRegistrationPayloadType(
            ProviderRegistrationPayload {
                version: ProviderRegistrationPayload::CURRENT_VERSION,
                masternode_type: ProviderMasternodeType::Regular,
                masternode_mode: 0,
                collateral_outpoint: OutPoint {
                    txid: Txid::all_zeros(),
                    vout: 0,
                },
                service_address: MasternodeNetInfo::Legacy(
                    "10.0.0.1:9999".parse().expect("socket address"),
                ),
                owner_key_hash: PubkeyHash::from_byte_array([1; 20]),
                operator_public_key: BLSPublicKey::from([2; 48]),
                voting_key_hash: PubkeyHash::from_byte_array([3; 20]),
                operator_reward,
                script_payout: ScriptBuf::new(),
                inputs_hash: InputsHash::all_zeros(),
                signature: vec![],
                platform_node_id: None,
                platform_p2p_port: None,
                platform_http_port: None,
                payouts: None,
                shared_collateral: None,
            },
        )),
    }
}

/// The DAPI get-transaction reply is unauthenticated: a transaction is
/// trusted only after it hashes to the txid that was requested.
#[test]
fn should_refuse_a_fetched_transaction_that_does_not_hash_to_the_request() {
    let transaction = registration_transaction(500);
    let matching = transaction.txid().to_byte_array();

    require_requested_transaction(&transaction, &matching, "registration transaction")
        .expect("the requested transaction is accepted");

    let err = require_requested_transaction(&transaction, &[0x99; 32], "registration transaction")
        .expect_err("a transaction that does not hash to the request must be refused");
    let PlatformWalletError::InvalidIdentityData(message) = err else {
        panic!("expected an invalid-data refusal, got {err:?}");
    };
    assert!(
        message.contains("for requested registration transaction"),
        "the refusal names the transaction: {message}"
    );
}

#[test]
fn should_read_the_payload_of_a_registration_transaction_only() {
    let transaction = registration_transaction(500);
    let registration =
        registration_payload(&transaction).expect("a registration transaction is accepted");
    assert_eq!(registration.operator_reward, 500);

    let mut not_registration = registration_transaction(0);
    not_registration.special_transaction_payload = None;
    let err = registration_payload(&not_registration)
        .expect_err("a non-registration transaction must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

/// One parser serves the operator payout here and the owner payout of a
/// registrar update, so both refuse the same addresses, each under its
/// own name.
#[test]
fn should_build_a_payout_script_only_from_an_address_of_the_network() {
    let testnet = DashAddress::dummy(Network::Testnet, 3);
    let script =
        payout_script_for_address(&testnet.to_string(), Network::Testnet, "payout address")
            .expect("an address of the network");
    assert_eq!(script, testnet.script_pubkey());

    let mainnet = DashAddress::dummy(Network::Mainnet, 3).to_string();
    for (address, expected) in [
        (
            "not an address",
            "payout address is not a valid Dash address",
        ),
        (mainnet.as_str(), "payout address is for another network"),
    ] {
        let err = payout_script_for_address(address, Network::Testnet, "payout address")
            .expect_err("refused");
        let PlatformWalletError::InvalidParameter(message) = err else {
            panic!("expected an invalid-parameter refusal, got {err:?}");
        };
        assert!(message.starts_with(expected), "{message}");
    }
}

/// Dash Core and explorers print a transaction hash byte-reversed.
#[test]
fn should_print_a_wire_order_hash_reversed() {
    let mut wire = [0u8; 32];
    wire[0] = 0xab;
    wire[31] = 0x01;
    let display = display_hex(&wire);
    assert!(
        display.starts_with("01") && display.ends_with("ab"),
        "{display}"
    );
    assert_eq!(display.len(), 64);
}

/// A legacy entry as a registrar update leaves it: Core resets the
/// address to `0.0.0.0:0`.
fn reset_legacy_entry(seed: u8, evo: bool) -> MasternodeListEntry {
    MasternodeListEntry {
        service_address: MasternodeNetInfo::Legacy("0.0.0.0:0".parse().expect("socket address")),
        ..operator_entry(seed, evo)
    }
}

/// A version-3 entry as a registrar update leaves it: an address map
/// with no addresses.
fn reset_v3_entry(seed: u8, evo: bool) -> MasternodeListEntry {
    MasternodeListEntry {
        version: 3,
        service_address: MasternodeNetInfo::Extended(ExtNetInfo {
            version: 1,
            purposes: vec![],
        }),
        ..operator_entry(seed, evo)
    }
}

fn evonode_values() -> UpdateServiceValues {
    UpdateServiceValues {
        service_address: "34.214.48.66:19999".to_string(),
        platform_node_id: Some([0x77; 20]),
        platform_p2p_port: Some(26656),
        platform_http_port: Some(1443),
    }
}

fn service(ip: [u8; 4], port: u16) -> NetInfoEntry {
    NetInfoEntry::Service {
        network: Bip155Network::Ipv4,
        addr: ip.to_vec(),
        port,
    }
}

/// Stage two of a rotation supplies values explicitly: the entry's own
/// service state was reset by the registrar update, so nothing is copied.
#[test]
fn should_build_a_version_2_evonode_payload_from_values_before_v24() {
    let entry = reset_legacy_entry(0x66, true);
    let payload = prepare_update_service_placeholder_from_values(
        &entry,
        false,
        &evonode_values(),
        ScriptBuf::new(),
    )
    .expect("values placeholder");
    assert_eq!(payload.version, ProTxVersion::BasicBLS as u16);
    assert_eq!(
        payload.service_address,
        MasternodeNetInfo::Legacy("34.214.48.66:19999".parse().expect("socket address"))
    );
    assert_eq!(
        payload.mn_type,
        Some(ProviderMasternodeType::HighPerformance as u16)
    );
    assert_eq!(
        payload.platform_node_id,
        Some(PlatformNodeId::from_byte_array([0x77; 20]))
    );
    assert_eq!(payload.platform_p2p_port, Some(26656));
    assert_eq!(payload.platform_http_port, Some(1443));
}

/// A masternode other than the target advertising `endpoint`.
fn neighbour_at(endpoint: &str) -> MasternodeListSummary {
    let endpoint: SocketAddr = endpoint.parse().expect("socket address");
    MasternodeListSummary {
        service_address: Some(endpoint),
        service_addresses: vec![endpoint],
        ..masternode(0x21)
    }
}

/// Right after V24 activates every entry is still legacy, so the list
/// shows nothing, while Core already refuses a version-2 evonode update.
/// The coinbase shows V24, so the reactivation after an operator
/// rotation is built at version 3; before V24 it stays version 2.
#[tokio::test]
async fn should_reactivate_at_the_version_the_coinbase_shows_when_every_entry_is_legacy() {
    let entry = reset_legacy_entry(0x66, true);
    let values = evonode_values();
    let build = |coinbase_version| {
        values_placeholder(&entry, false, &values, ScriptBuf::new(), &[], async move {
            Some(coinbase(coinbase_version))
        })
    };

    let after_v24 = build(4).await.expect("a V24 coinbase builds version 3");
    assert_eq!(after_v24.version, ProTxVersion::ExtAddr as u16);
    assert!(matches!(
        after_v24.service_address,
        MasternodeNetInfo::Extended(_)
    ));

    let before_v24 = build(3).await.expect("a pre-V24 coinbase keeps version 2");
    assert_eq!(before_v24.version, ProTxVersion::BasicBLS as u16);

    let err = values_placeholder(
        &entry,
        false,
        &evonode_values(),
        ScriptBuf::new(),
        &[],
        async { None },
    )
    .await
    .expect_err("V24 is unknown without a coinbase");
    assert!(
        matches!(&err, PlatformWalletError::TransactionBuild(message) if message.contains("try again")),
        "got {err:?}"
    );
}

/// A version-3 map registers the Platform P2P and HTTPS endpoints next
/// to the Core one, and Core refuses the update when another masternode
/// already advertises any of them. A version-2 payload registers only
/// the Core address, so the same neighbours do not block it.
#[tokio::test]
async fn should_refuse_a_version_3_map_listing_an_endpoint_another_masternode_advertises() {
    let entry = reset_legacy_entry(0x66, true);
    for taken in [
        "34.214.48.66:19999",
        "34.214.48.66:26656",
        "34.214.48.66:1443",
    ] {
        let err = values_placeholder(
            &entry,
            true,
            &evonode_values(),
            ScriptBuf::new(),
            &[neighbour_at(taken)],
            coinbase_not_read(),
        )
        .await
        .expect_err("an endpoint in use is refused");
        assert!(
            matches!(&err, PlatformWalletError::InvalidParameter(message)
                if message.contains(taken) && message.contains("bad-protx-dup-netinfo-entry")),
            "{taken}: got {err:?}"
        );
    }

    // The target's own endpoints and unrelated ones do not collide.
    let own = MasternodeListSummary {
        pro_tx_hash: entry.pro_reg_tx_hash.to_byte_array(),
        ..neighbour_at("34.214.48.66:26656")
    };
    values_placeholder(
        &entry,
        true,
        &evonode_values(),
        ScriptBuf::new(),
        &[own, neighbour_at("34.214.48.66:26657")],
        coinbase_not_read(),
    )
    .await
    .expect("no other masternode advertises these endpoints");

    // Version 2 registers the Core address only.
    values_placeholder(
        &entry,
        false,
        &evonode_values(),
        ScriptBuf::new(),
        &[neighbour_at("34.214.48.66:26656")],
        async { Some(coinbase(3)) },
    )
    .await
    .expect("a platform port is not a registered address at version 2");
}

/// Once V24 is active Core refuses an evonode update below version 3,
/// for a reset legacy entry and a reset version-3 entry alike.
#[test]
fn should_build_a_version_3_evonode_payload_from_values_after_v24() {
    let expected = MasternodeNetInfo::Extended(ExtNetInfo {
        version: 1,
        purposes: vec![
            (
                NetInfoPurpose::CoreP2P,
                vec![service([34, 214, 48, 66], 19999)],
            ),
            (
                NetInfoPurpose::PlatformP2P,
                vec![service([34, 214, 48, 66], 26656)],
            ),
            (
                NetInfoPurpose::PlatformHttps,
                vec![service([34, 214, 48, 66], 1443)],
            ),
        ],
    });
    for (entry, v24_active) in [
        (reset_legacy_entry(0x66, true), true),
        (reset_v3_entry(0x66, true), true),
        // A version-3 entry proves V24 whatever the caller's view says.
        (reset_v3_entry(0x66, true), false),
    ] {
        let payload = prepare_update_service_placeholder_from_values(
            &entry,
            v24_active,
            &evonode_values(),
            ScriptBuf::new(),
        )
        .expect("values placeholder");
        assert_eq!(payload.version, ProTxVersion::ExtAddr as u16);
        assert_eq!(payload.service_address, expected);
        assert_eq!(
            payload.platform_node_id,
            Some(PlatformNodeId::from_byte_array([0x77; 20]))
        );
        assert_eq!(payload.platform_p2p_port, None);
        assert_eq!(payload.platform_http_port, None);
        // The version and the address form agree, so it encodes.
        base_payload_bytes(&payload);
    }
}

#[test]
fn should_keep_a_regular_masternode_at_its_entry_version_when_built_from_values() {
    let values = plain_values("34.214.48.67:19999");
    for v24_active in [false, true] {
        let payload = prepare_update_service_placeholder_from_values(
            &reset_legacy_entry(0x67, false),
            v24_active,
            &values,
            ScriptBuf::new(),
        )
        .expect("regular values placeholder");
        assert_eq!(payload.version, ProTxVersion::BasicBLS as u16);
        assert_eq!(
            payload.service_address,
            MasternodeNetInfo::Legacy("34.214.48.67:19999".parse().expect("socket address"))
        );
        assert_eq!(
            payload.mn_type,
            Some(ProviderMasternodeType::Regular as u16)
        );
        assert_eq!(payload.platform_node_id, None);
    }

    let payload = prepare_update_service_placeholder_from_values(
        &reset_v3_entry(0x67, false),
        true,
        &values,
        ScriptBuf::new(),
    )
    .expect("regular version-3 values placeholder");
    assert_eq!(payload.version, ProTxVersion::ExtAddr as u16);
    assert_eq!(
        payload.service_address,
        MasternodeNetInfo::Extended(ExtNetInfo {
            version: 1,
            purposes: vec![(
                NetInfoPurpose::CoreP2P,
                vec![service([34, 214, 48, 67], 19999)],
            )],
        })
    );
    base_payload_bytes(&payload);
}

#[test]
fn should_refuse_values_that_do_not_fit_the_masternode_type() {
    let incomplete = UpdateServiceValues {
        platform_p2p_port: None,
        ..evonode_values()
    };
    let err = prepare_update_service_placeholder_from_values(
        &reset_legacy_entry(0x66, true),
        false,
        &incomplete,
        ScriptBuf::new(),
    )
    .expect_err("an evonode needs the full platform triplet");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    let err = prepare_update_service_placeholder_from_values(
        &reset_legacy_entry(0x67, false),
        false,
        &evonode_values(),
        ScriptBuf::new(),
    )
    .expect_err("platform values on a regular masternode are refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

/// The values name one address; an address map that still lists
/// addresses would lose the rest.
#[test]
fn should_refuse_values_for_an_entry_whose_address_map_lists_addresses() {
    let err = prepare_update_service_placeholder_from_values(
        &core_v3_evonode_entry(),
        true,
        &evonode_values(),
        ScriptBuf::new(),
    )
    .expect_err("a live version-3 entry is refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

/// A port Core v24 refuses in a version-3 address map is refused before
/// anything is built.
#[test]
fn should_refuse_values_core_v24_refuses_in_a_version_3_address_map() {
    let values = UpdateServiceValues {
        platform_http_port: Some(80),
        ..evonode_values()
    };
    let err = prepare_update_service_placeholder_from_values(
        &reset_legacy_entry(0x66, true),
        true,
        &values,
        ScriptBuf::new(),
    )
    .expect_err("port 80 is refused in a version-3 address map");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

fn plain_values(service: &str) -> UpdateServiceValues {
    UpdateServiceValues {
        service_address: service.to_string(),
        platform_node_id: None,
        platform_p2p_port: None,
        platform_http_port: None,
    }
}

/// Core's `MnNetInfo::ValidateService` rules on a caller-supplied
/// service: IPv4 only, a real port, routable off regtest, and the
/// mainnet-port rule in both directions.
#[test]
fn values_validation_enforces_core_service_rules() {
    let entry = MasternodeListSummary::from_entry(&operator_entry(0x66, false));
    let summaries = vec![entry.clone(), masternode(0x22)];
    let check = |network, service: &str| {
        validate_update_service_values(network, &entry, &plain_values(service), &summaries)
    };

    check(Network::Testnet, "34.214.48.68:19999").expect("a routable IPv4 service passes");

    for (label, service) in [
        ("IPv6", "[2001:db8::1]:19999"),
        ("port zero", "34.214.48.68:0"),
        ("private (RFC 1918)", "10.0.0.5:19999"),
        ("loopback", "127.0.0.1:19999"),
        ("documentation (RFC 5737)", "203.0.113.5:19999"),
        ("shared (RFC 6598)", "100.64.0.1:19999"),
        ("benchmarking (RFC 2544)", "198.18.0.1:19999"),
        ("mainnet port off mainnet", "34.214.48.68:9999"),
    ] {
        assert!(
            check(Network::Testnet, service).is_err(),
            "{label} must be refused"
        );
    }

    check(Network::Regtest, "10.0.0.5:19999").expect("regtest does not require routability");

    // `CNetAddr::IsValid` runs on every network, before the
    // routability gate: the unspecified and broadcast addresses are
    // refused even where routability is not required.
    for service in ["0.0.0.0:19999", "255.255.255.255:19999"] {
        for network in [Network::Regtest, Network::Testnet] {
            assert!(
                check(network, service).is_err(),
                "{service} must be refused on {network:?}"
            );
        }
    }

    check(Network::Mainnet, "34.214.48.68:9999")
        .expect("mainnet requires the default Core P2P port");
    check(Network::Mainnet, "34.214.48.68:19999")
        .expect_err("a non-default Core P2P port is refused on mainnet");
}

/// Core's `CheckProviderNetworkFields` rules on the platform triplet:
/// non-null node id, mainnet-default platform ports on mainnet, and no
/// port collisions with each other, the Core service port, or the
/// mainnet Core P2P port.
#[test]
fn values_validation_enforces_platform_field_rules() {
    let entry = MasternodeListSummary::from_entry(&operator_entry(0x66, true));
    let summaries = vec![entry.clone()];
    let values = |service: &str, node: [u8; 20], p2p: u16, http: u16| UpdateServiceValues {
        service_address: service.to_string(),
        platform_node_id: Some(node),
        platform_p2p_port: Some(p2p),
        platform_http_port: Some(http),
    };
    let check = |network, v: &UpdateServiceValues| {
        validate_update_service_values(network, &entry, v, &summaries)
    };

    check(
        Network::Testnet,
        &values("34.214.48.68:19999", [0x77; 20], 22000, 22001),
    )
    .expect("a valid testnet platform triplet passes");

    for (label, v) in [
        (
            "an all-zero platform node id",
            values("34.214.48.68:19999", [0u8; 20], 22000, 22001),
        ),
        (
            "equal platform ports",
            values("34.214.48.68:19999", [0x77; 20], 22000, 22000),
        ),
        (
            "the mainnet Core P2P port as platform P2P port",
            values("34.214.48.68:19999", [0x77; 20], 9999, 22001),
        ),
        (
            "the mainnet Core P2P port as platform HTTP port",
            values("34.214.48.68:19999", [0x77; 20], 22000, 9999),
        ),
        (
            "the Core service port as platform P2P port",
            values("34.214.48.68:19999", [0x77; 20], 19999, 22001),
        ),
        (
            "a zero platform P2P port",
            values("34.214.48.68:19999", [0x77; 20], 0, 22001),
        ),
        (
            "a zero platform HTTP port",
            values("34.214.48.68:19999", [0x77; 20], 22000, 0),
        ),
    ] {
        assert!(
            check(Network::Testnet, &v).is_err(),
            "{label} must be refused"
        );
    }

    check(
        Network::Mainnet,
        &values("34.214.48.68:9999", [0x77; 20], 26656, 443),
    )
    .expect("the mainnet platform defaults pass");
    assert!(
        check(
            Network::Mainnet,
            &values("34.214.48.68:9999", [0x77; 20], 22000, 443),
        )
        .is_err(),
        "a non-default platform P2P port is refused on mainnet"
    );
    assert!(
        check(
            Network::Mainnet,
            &values("34.214.48.68:9999", [0x77; 20], 26656, 8080),
        )
        .is_err(),
        "a non-default platform HTTP port is refused on mainnet"
    );
}

/// Core's uniqueness pass: the service endpoint and platform node id
/// must not be advertised by ANY other masternode — including a
/// secondary endpoint of an extended entry's map, which is exactly what
/// `service_addresses` carries beyond the primary. The target's own
/// values are excluded.
#[test]
fn values_validation_enforces_network_wide_uniqueness() {
    let mut entry = MasternodeListSummary::from_entry(&operator_entry(0x66, true));
    let own: SocketAddr = "34.214.48.70:19999".parse().expect("socket address");
    entry.service_address = Some(own);
    entry.service_addresses = vec![own];

    let mut other = evonode(0x22);
    let other_primary: SocketAddr = "34.214.48.71:19999".parse().expect("socket address");
    let other_secondary: SocketAddr = "34.214.48.72:19999".parse().expect("socket address");
    other.service_address = Some(other_primary);
    other.service_addresses = vec![other_primary, other_secondary];
    let other_node_id = other.platform_node_id.expect("evonode node id");
    let summaries = vec![entry.clone(), other.clone()];

    let with_node = |service: &str, node: [u8; 20]| UpdateServiceValues {
        service_address: service.to_string(),
        platform_node_id: Some(node),
        platform_p2p_port: Some(22000),
        platform_http_port: Some(22001),
    };

    validate_update_service_values(
        Network::Testnet,
        &entry,
        &with_node("34.214.48.70:19999", [0x99; 20]),
        &summaries,
    )
    .expect("re-asserting the target's own address passes — self is excluded");

    assert!(
        validate_update_service_values(
            Network::Testnet,
            &entry,
            &with_node("34.214.48.71:19999", [0x99; 20]),
            &summaries,
        )
        .is_err(),
        "another entry's primary endpoint is refused"
    );
    assert!(
        validate_update_service_values(
            Network::Testnet,
            &entry,
            &with_node("34.214.48.72:19999", [0x99; 20]),
            &summaries,
        )
        .is_err(),
        "another entry's SECONDARY endpoint is refused — the endpoint map counts"
    );
    assert!(
        validate_update_service_values(
            Network::Testnet,
            &entry,
            &with_node("34.214.48.73:19999", other_node_id),
            &summaries,
        )
        .is_err(),
        "another entry's platform node id is refused"
    );
    validate_update_service_values(
        Network::Testnet,
        &entry,
        &with_node(
            "34.214.48.73:19999",
            entry.platform_node_id.expect("own node id"),
        ),
        &summaries,
    )
    .expect("re-asserting the target's own node id passes");
}

/// Regression for the review's teardown race on the execute paths:
/// they sign, then broadcast, and the host can remove (or re-create)
/// the wallet in between. The guarded broadcast must take the
/// generation gate, see the dead generation, refuse the send, and
/// leave the broadcaster untouched.
#[tokio::test]
async fn removed_wallet_transaction_is_refused_not_broadcast() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let core = CoreWallet::new(
        sdk,
        wallet_manager.clone(),
        wallet_id,
        broadcaster.clone(),
        generation,
    );

    let entry = operator_entry(0x44, true);
    let placeholder = prepare_update_service_placeholder(
        &entry,
        Network::Testnet,
        false,
        Some(26656),
        ScriptBuf::new(),
    )
    .expect("placeholder");
    let prepared =
        build_sign_update_service(&core, placeholder, Zeroizing::new(OPERATOR_SECRET), &signer)
            .await
            .expect("signs");

    // The host removes the wallet between signing and the send.
    wallet_manager
        .write()
        .await
        .remove_wallet(&wallet_id)
        .expect("the test wallet is registered");

    let err = broadcast_special_transaction_guarded(&core, &prepared)
        .await
        .expect_err("a dead generation's transaction must be refused");
    assert!(matches!(err, PlatformWalletError::WalletNotFound(_)));
    assert!(
        broadcaster
            .sent
            .lock()
            .expect("broadcaster lock")
            .is_empty(),
        "nothing may reach the network for a removed wallet"
    );
}

#[tokio::test]
async fn builds_signs_and_broadcasts_a_pro_up_serv_tx() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let core = CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        broadcaster.clone(),
        generation,
    );

    let entry = operator_entry(0x44, true);
    let placeholder = prepare_update_service_placeholder(
        &entry,
        Network::Devnet,
        false,
        Some(26656),
        ScriptBuf::new(),
    )
    .expect("placeholder");

    let prepared =
        build_sign_update_service(&core, placeholder, Zeroizing::new(OPERATOR_SECRET), &signer)
            .await
            .expect("update service builds and signs");

    // Building signs but must not send: the preview flow shows this exact
    // transaction before the user decides.
    assert!(
        broadcaster
            .sent
            .lock()
            .expect("broadcaster lock")
            .is_empty(),
        "preparing must not broadcast"
    );

    let txid = core
        .broadcast_finalized_transaction(&prepared)
        .await
        .expect("prepared transaction broadcasts");

    let sent = broadcaster.sent.lock().expect("broadcaster lock");
    assert_eq!(sent.len(), 1, "exactly one transaction broadcast");
    let tx = &sent[0];
    assert_eq!(tx.txid(), txid);
    assert_eq!(tx.version, 3);
    assert!(
        !tx.output.is_empty(),
        "a ProUpServTx always carries an output"
    );
    assert!(
        tx.input.iter().all(|input| !input.script_sig.is_empty()),
        "every funding input is ECDSA-signed"
    );

    let Some(TransactionPayload::ProviderUpdateServicePayloadType(payload)) =
        &tx.special_transaction_payload
    else {
        panic!("the broadcast transaction must carry the ProUpServTx payload");
    };
    assert_eq!(
        payload.inputs_hash,
        tx.hash_inputs(),
        "inputs_hash commits to the selected inputs"
    );
    assert_eq!(
        payload.mn_type,
        Some(ProviderMasternodeType::HighPerformance as u16)
    );
    assert_eq!(payload.platform_p2p_port, Some(26656));
    assert_eq!(
        payload.platform_http_port,
        MasternodeListSummary::from_entry(&entry).platform_http_port
    );
    assert_ne!(payload.payload_sig, BLSSignature::from([0u8; 96]));

    assert_operator_signature(payload);
}

/// A lone 35,500-duff UTXO covers the fee but leaves less than the dust
/// limit over, so no change output is added. The zero-value data output
/// still gives the transaction an output.
#[tokio::test]
async fn should_carry_an_output_when_the_only_utxo_leaves_no_change() {
    let (core, broadcaster, signer) = core_with_outputs(&[35_500]).await;

    let prepared = build_sign_update_service(
        &core,
        regular_placeholder(),
        Zeroizing::new(OPERATOR_SECRET),
        &signer,
    )
    .await
    .expect("35,500 duffs pay the fee");

    let tx = prepared.transaction();
    assert_eq!(tx.input.len(), 1);
    assert_eq!(tx.output.len(), 1, "one output even with no change");
    assert!(tx.output[0].script_pubkey.is_op_return());
    assert_eq!(tx.output[0].value, 0, "the data output moves no value");
    assert_eq!(prepared.fee(), 35_500, "the sub-dust surplus is the fee");
    assert_eq!(broadcaster.sent_count(), 0, "preparing must not broadcast");
}

/// Branch-and-bound prefers the small UTXO, whose surplus is booked as
/// fee; the transaction still carries an output.
#[tokio::test]
async fn should_carry_an_output_when_selection_prefers_the_small_utxo() {
    let (core, _broadcaster, signer) = core_with_outputs(&[1_000_000_000, 35_500]).await;

    let prepared = build_sign_update_service(
        &core,
        regular_placeholder(),
        Zeroizing::new(OPERATOR_SECRET),
        &signer,
    )
    .await
    .expect("update service builds");

    let tx = prepared.transaction();
    assert!(
        !tx.output.is_empty(),
        "a ProUpServTx always carries an output"
    );
    let Some(TransactionPayload::ProviderUpdateServicePayloadType(payload)) =
        &tx.special_transaction_payload
    else {
        panic!("the transaction must carry the ProUpServTx payload");
    };
    assert_eq!(payload.inputs_hash, tx.hash_inputs());
    assert_eq!(tx.input.len(), 1);
    assert_eq!(
        prepared.fee(),
        35_500,
        "the small UTXO's surplus is the fee"
    );
    assert_eq!(tx.output.len(), 1, "no change output");
    assert!(tx.output[0].script_pubkey.is_op_return());
    assert_eq!(tx.output[0].value, 0);
}

/// A wallet that cannot cover the fee fails in coin selection, before
/// anything is reserved, signed or sent.
#[tokio::test]
async fn should_fail_before_broadcast_when_the_fee_cannot_be_covered() {
    let (core, broadcaster, signer) = core_with_outputs(&[200]).await;

    let err = build_sign_update_service(
        &core,
        regular_placeholder(),
        Zeroizing::new(OPERATOR_SECRET),
        &signer,
    )
    .await
    .expect_err("200 duffs cannot pay the fee");

    assert!(
        matches!(err, PlatformWalletError::CorePooledInsufficientFunds { .. }),
        "an insufficient-funds error, got {err:?}"
    );
    assert_eq!(broadcaster.sent_count(), 0, "nothing is broadcast");
}

/// Without the data output a lone 35,500-duff UTXO assembles into a
/// transaction with no outputs. The finalizer refuses it before signing,
/// and the refusal releases the reservation: the same UTXO funds the
/// next build.
#[tokio::test]
async fn should_release_the_reservation_when_the_transaction_has_no_outputs() {
    let (core, broadcaster, signer) = core_with_outputs(&[35_500]).await;

    let secret = Zeroizing::new(OPERATOR_SECRET);
    let without_output = core_transaction_builder()
        .set_special_payload(TransactionPayload::ProviderUpdateServicePayloadType(
            regular_placeholder(),
        ))
        .set_payload_finalizer(move |unsigned| finalize_update_service_payload(unsigned, &secret));
    let err = core
        .finalize_transaction(without_output, &SEND_FUNDING_SOURCES, 0, &signer)
        .await
        .expect_err("a transaction with no outputs is refused");
    assert!(
        matches!(&err, PlatformWalletError::TransactionBuild(message) if message.contains("no outputs")),
        "the refusal names the missing outputs, got {err:?}"
    );
    assert_eq!(broadcaster.sent_count(), 0, "nothing is broadcast");

    let rebuilt = build_sign_update_service(
        &core,
        regular_placeholder(),
        Zeroizing::new(OPERATOR_SECRET),
        &signer,
    )
    .await
    .expect("the released UTXO funds the next build");
    assert_eq!(rebuilt.transaction().input.len(), 1);
}

/// The fee of a ProUpServTx is funded like any send, so it never spends
/// the masternode's collateral: with a 5 DASH coin beside the 1,000 DASH
/// collateral the fee comes from the 5 DASH coin, and with that coin also
/// locked there is nothing left to pay it with.
#[tokio::test]
async fn should_fund_an_update_service_fee_without_the_masternode_collateral() {
    const DASH: u64 = 100_000_000;
    let (wallet_manager, wallet_id, generation, signer, _collateral, spare) =
        crate::test_support::wallet_manager_with_registered_collateral(
            StandardAccountType::BIP44Account,
            5 * DASH,
        )
        .await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        Arc::new(RecordingBroadcaster::default()),
        generation,
    );
    let entry = operator_entry(0x45, false);

    let placeholder =
        prepare_update_service_placeholder(&entry, Network::Devnet, false, None, ScriptBuf::new())
            .expect("placeholder");
    let prepared =
        build_sign_update_service(&core, placeholder, Zeroizing::new(OPERATOR_SECRET), &signer)
            .await
            .expect("the spare coin pays the fee");
    let inputs: Vec<_> = prepared
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(inputs, vec![spare], "only the spare coin may pay the fee");
    core.abandon_transaction(&prepared).await;

    {
        let mut wm = core.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&core.wallet_id())
            .expect("wallet present in manager");
        assert!(info.core_wallet.lock_outpoint(spare));
    }
    let placeholder =
        prepare_update_service_placeholder(&entry, Network::Devnet, false, None, ScriptBuf::new())
            .expect("placeholder");
    let err =
        build_sign_update_service(&core, placeholder, Zeroizing::new(OPERATOR_SECRET), &signer)
            .await
            .expect_err("only the collateral is left to pay the fee");
    assert!(
        matches!(err, PlatformWalletError::CorePooledInsufficientFunds { .. }),
        "expected a funding shortfall, got {err:?}"
    );
}
