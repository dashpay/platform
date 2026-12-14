use super::test_support::{evonode, evonode_entry, ip, masternode, masternode_entry};
use super::*;
use dashcore::bls_sig_utils::BLSPublicKey;
use dashcore::sml::masternode_list_entry::MasternodeNetInfo;
use dashcore::{BlockHash, PlatformNodeId, ProTxHash, PubkeyHash};
use std::net::{Ipv4Addr, SocketAddrV4};

#[test]
fn summary_lifts_every_field_from_a_list_entry() {
    let pro_tx = ProTxHash::from_byte_array([7u8; 32]);
    let entry = MasternodeListEntry {
        version: 2,
        pro_reg_tx_hash: pro_tx,
        confirmed_hash: None,
        service_address: MasternodeNetInfo::Legacy(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::new(1, 2, 3, 4),
            19999,
        ))),
        operator_public_key: BLSPublicKey::from([9u8; 48]),
        key_id_voting: PubkeyHash::from_byte_array([5u8; 20]),
        is_valid: false,
        mn_type: EntryMasternodeType::HighPerformance {
            platform_http_port: 1443,
            platform_node_id: PlatformNodeId::from_byte_array([3u8; 20]),
        },
    };
    let list = MasternodeList::build(
        [(pro_tx, std::sync::Arc::new(entry.into()))]
            .into_iter()
            .collect::<dashcore::sml::masternode_list::MasternodeMap>(),
        std::collections::BTreeMap::new(),
        BlockHash::from_byte_array([0u8; 32]),
        0,
    )
    .build();

    let summaries = MasternodeListSummary::all_from_list(&list);
    assert_eq!(summaries.len(), 1);
    let s = &summaries[0];
    assert_eq!(s.pro_tx_hash, [7u8; 32]);
    assert_eq!(
        s.service_address,
        Some("1.2.3.4:19999".parse::<SocketAddr>().unwrap())
    );
    assert_eq!(
        s.service_addresses,
        vec!["1.2.3.4:19999".parse::<SocketAddr>().unwrap()],
        "a legacy entry's endpoint list is its single address"
    );
    assert_eq!(s.platform_http_port, Some(1443));
    assert_eq!(s.operator_public_key, [9u8; 48]);
    assert_eq!(s.voting_key_id, [5u8; 20]);
    assert_eq!(s.platform_node_id, Some([3u8; 20]));
    assert!(!s.is_valid, "PoSe-banned entry stays invalid");
    assert!(s.is_evonode);
    let mut display = [7u8; 32];
    display.reverse();
    assert_eq!(s.pro_tx_hash_display(), display);
}

#[test]
fn regular_entry_has_no_platform_fields() {
    let s = masternode(1);
    assert!(!s.is_evonode);
    assert_eq!(s.platform_node_id, None);
    assert_eq!(s.platform_http_port, None);
}

#[test]
fn finds_by_pro_tx_hash() {
    let list = vec![masternode(1), masternode(2), evonode(3)];
    let hits = find_in_summaries(&list, &MasternodeListQuery::ProTxHash([2u8; 32]));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].pro_tx_hash, [2u8; 32]);
    assert!(find_in_summaries(&list, &MasternodeListQuery::ProTxHash([9u8; 32])).is_empty());
}

/// The extended-map conversion is what feeds the service-uniqueness
/// preflight its secondary endpoints: every socket entry under every
/// purpose must be lifted (Core's unique-property index registers each
/// one individually), while domain / invalid entries — which have no
/// socket form — are skipped. The lifted secondary endpoint must then
/// actually collide in the values validator.
#[test]
fn summary_lifts_every_extended_endpoint() {
    use super::super::update_service::validate_update_service_values;
    use dashcore::sml::masternode_list_entry::net_info::{
        Bip155Network, ExtNetInfo, NetInfoEntry, NetInfoPurpose,
    };
    use dashcore::Network;

    let mut ipv6 = [0u8; 16];
    ipv6[0] = 0x20;
    ipv6[1] = 0x01;
    ipv6[15] = 0x01;
    let entry = MasternodeListEntry {
        version: 2,
        pro_reg_tx_hash: ProTxHash::from_byte_array([8u8; 32]),
        confirmed_hash: None,
        service_address: MasternodeNetInfo::Extended(ExtNetInfo {
            version: 1,
            purposes: vec![
                (
                    NetInfoPurpose::CoreP2P,
                    vec![
                        NetInfoEntry::Service {
                            network: Bip155Network::Ipv4,
                            addr: vec![34, 214, 48, 68],
                            port: 19999,
                        },
                        NetInfoEntry::Service {
                            network: Bip155Network::Ipv4,
                            addr: vec![34, 214, 48, 69],
                            port: 29999,
                        },
                        NetInfoEntry::Domain {
                            host: "node.example".to_string(),
                            port: 19999,
                        },
                    ],
                ),
                (
                    NetInfoPurpose::PlatformHttps,
                    vec![
                        NetInfoEntry::Service {
                            network: Bip155Network::Ipv6,
                            addr: ipv6.to_vec(),
                            port: 443,
                        },
                        NetInfoEntry::Invalid,
                    ],
                ),
            ],
        }),
        operator_public_key: BLSPublicKey::from([9u8; 48]),
        key_id_voting: PubkeyHash::from_byte_array([5u8; 20]),
        is_valid: true,
        mn_type: EntryMasternodeType::Regular,
    };

    let summary = MasternodeListSummary::from_entry(&entry);
    assert!(summary.has_extended_net_info);
    assert_eq!(
        summary.service_addresses,
        vec![
            "34.214.48.68:19999".parse::<SocketAddr>().unwrap(),
            "34.214.48.69:29999".parse::<SocketAddr>().unwrap(),
            "[2001::1]:443".parse::<SocketAddr>().unwrap(),
        ],
        "every socket endpoint under every purpose is lifted; \
             domain and invalid entries are skipped"
    );

    // A caller-supplied value equal to the extended entry's SECONDARY
    // endpoint is refused by the uniqueness preflight — the join this
    // converter exists to feed.
    let target = masternode(0x60);
    let summaries = vec![target.clone(), summary];
    let values = super::super::update_service::UpdateServiceValues {
        service_address: "34.214.48.69:29999".to_string(),
        platform_node_id: None,
        platform_p2p_port: None,
        platform_http_port: None,
    };
    validate_update_service_values(Network::Testnet, &target, &values, &summaries)
        .expect_err("another entry's secondary extended endpoint must collide");
}

/// An entry has a socket form only as an IPv4 or IPv6 service whose
/// address has that network's length; rust-dashcore's decoder holds wire
/// entries to it, but an entry built in code is not checked.
#[test]
fn should_read_a_socket_address_only_from_a_well_formed_ip_service_entry() {
    use dashcore::sml::masternode_list_entry::net_info::{Bip155Network, NetInfoEntry};

    let service = |network, addr: Vec<u8>| NetInfoEntry::Service {
        network,
        addr,
        port: 19999,
    };
    assert_eq!(
        socket_address(&service(Bip155Network::Ipv4, vec![34, 214, 48, 68])),
        Some("34.214.48.68:19999".parse().unwrap())
    );
    let mut ipv6 = vec![0u8; 16];
    ipv6[0] = 0x20;
    ipv6[1] = 0x01;
    ipv6[15] = 0x01;
    assert_eq!(
        socket_address(&service(Bip155Network::Ipv6, ipv6)),
        Some("[2001::1]:19999".parse().unwrap())
    );

    for entry in [
        service(Bip155Network::Ipv4, vec![34, 214, 48]),
        service(Bip155Network::Ipv6, vec![34, 214, 48, 68]),
        service(Bip155Network::TorV3, vec![7; 32]),
        service(Bip155Network::Cjdns, vec![0xfc; 16]),
        NetInfoEntry::Domain {
            host: "node.example".to_string(),
            port: 19999,
        },
        NetInfoEntry::Invalid,
    ] {
        assert_eq!(socket_address(&entry), None, "{entry:?}");
    }
}

/// A list entry holds one serialization of its operator key, so a wallet
/// key is looked up under both.
#[test]
fn should_find_the_holder_of_an_operator_key_under_either_serialization() {
    let mut basic = masternode(1);
    basic.operator_public_key = [0xAA; 48];
    let mut legacy = masternode(2);
    legacy.operator_public_key = [0xBB; 48];
    let list = vec![basic, legacy];

    let holder = |key: [u8; 48], key_legacy: Option<[u8; 48]>| {
        operator_key_holder(&list, &key, key_legacy.as_ref()).map(|entry| entry.pro_tx_hash)
    };
    assert_eq!(holder([0xAA; 48], None), Some([1; 32]));
    assert_eq!(holder([0xCC; 48], Some([0xBB; 48])), Some([2; 32]));
    assert_eq!(holder([0xBB; 48], None), Some([2; 32]));
    assert_eq!(holder([0xCC; 48], Some([0xDD; 48])), None);
    assert_eq!(
        operator_key_holder(list.iter().skip(1), &[0xAA; 48], None),
        None,
        "only the entries given are searched"
    );
}

#[test]
fn finds_by_ip_with_or_without_port() {
    let list = vec![masternode(1), masternode(2)];
    let any_port = MasternodeListQuery::ServiceAddress {
        ip: ip(2),
        port: None,
    };
    assert_eq!(find_in_summaries(&list, &any_port).len(), 1);
    let right_port = MasternodeListQuery::ServiceAddress {
        ip: ip(2),
        port: Some(9999),
    };
    assert_eq!(find_in_summaries(&list, &right_port).len(), 1);
    let wrong_port = MasternodeListQuery::ServiceAddress {
        ip: ip(2),
        port: Some(19999),
    };
    assert!(
        find_in_summaries(&list, &wrong_port).is_empty(),
        "a pinned port must match exactly"
    );
    let unknown_ip = MasternodeListQuery::ServiceAddress {
        ip: ip(200),
        port: None,
    };
    assert!(find_in_summaries(&list, &unknown_ip).is_empty());
}

#[test]
fn ip_query_skips_entries_without_a_socket_address() {
    let mut tor_only = masternode(4);
    tor_only.service_address = None;
    let list = vec![tor_only];
    let q = MasternodeListQuery::ServiceAddress {
        ip: ip(4),
        port: None,
    };
    assert!(find_in_summaries(&list, &q).is_empty());
}

#[test]
fn finds_every_masternode_sharing_a_voting_key() {
    let mut shared_a = masternode(1);
    shared_a.voting_key_id = [0xAA; 20];
    let mut shared_b = masternode(2);
    shared_b.voting_key_id = [0xAA; 20];
    let list = vec![shared_a, shared_b, masternode(3)];
    let hits = find_in_summaries(&list, &MasternodeListQuery::VotingKeyId([0xAA; 20]));
    assert_eq!(hits.len(), 2, "shared voting keys return every node");
}

#[test]
fn finds_by_operator_key_and_platform_node_id() {
    let list = vec![masternode(1), evonode(2), evonode(3)];
    let by_op = find_in_summaries(&list, &MasternodeListQuery::OperatorPublicKey([2u8; 48]));
    assert_eq!(by_op.len(), 1);
    assert!(by_op[0].is_evonode);
    let by_node = find_in_summaries(
        &list,
        &MasternodeListQuery::PlatformNodeId([3u8 ^ 0xFF; 20]),
    );
    assert_eq!(by_node.len(), 1);
    assert_eq!(by_node[0].pro_tx_hash, [3u8; 32]);
    // A regular masternode never matches a node-id query.
    assert!(find_in_summaries(&list, &MasternodeListQuery::PlatformNodeId([1u8; 20])).is_empty());
}

/// Height and entries come from the same list.
#[test]
fn should_carry_the_list_height_with_its_summaries() {
    let empty = MasternodeList::empty(BlockHash::from_byte_array([1u8; 32]), 2_345_678);
    assert_eq!(
        CurrentMasternodeList::from_list(&empty),
        CurrentMasternodeList {
            height: 2_345_678,
            summaries: Vec::new(),
        }
    );

    let list = MasternodeList::build(
        [masternode_entry(1), evonode_entry(2)]
            .into_iter()
            .map(|entry| (entry.pro_reg_tx_hash, std::sync::Arc::new(entry.into())))
            .collect::<dashcore::sml::masternode_list::MasternodeMap>(),
        std::collections::BTreeMap::new(),
        BlockHash::from_byte_array([2u8; 32]),
        1_000,
    )
    .build();
    assert_eq!(
        CurrentMasternodeList::from_list(&list),
        CurrentMasternodeList {
            height: 1_000,
            summaries: vec![masternode(1), evonode(2)],
        }
    );
}

/// A listed node gets the keys the list knows; any other node, nothing.
#[test]
fn should_give_a_key_reference_only_for_a_listed_node() {
    let current = CurrentMasternodeList {
        height: 1,
        summaries: vec![masternode(1), evonode(2)],
    };

    assert_eq!(
        current.key_reference(&[2u8; 32]),
        Some(MasternodeKeyReference {
            voting_key_id: Some([2u8; 20]),
            operator_public_key: Some([2u8; 48]),
            platform_node_id: Some([2u8 ^ 0xFF; 20]),
            ..Default::default()
        })
    );
    assert_eq!(current.key_reference(&[3u8; 32]), None);
}

/// The list keys entries by the reversed proTxHash; `key_reference`
/// takes the wire order the entry carries, never the display order.
#[test]
fn should_find_a_key_reference_by_the_wire_order_pro_tx_hash() {
    let mut wire = [0u8; 32];
    for (byte, value) in wire.iter_mut().zip(1u8..) {
        *byte = value;
    }
    let mut display = wire;
    display.reverse();
    let entry = MasternodeListEntry {
        pro_reg_tx_hash: ProTxHash::from_byte_array(wire),
        ..masternode_entry(9)
    };
    let list = MasternodeList::build(
        [entry]
            .into_iter()
            .map(|entry| {
                (
                    ProTxHash::from_byte_array(display),
                    std::sync::Arc::new(entry.into()),
                )
            })
            .collect::<dashcore::sml::masternode_list::MasternodeMap>(),
        std::collections::BTreeMap::new(),
        BlockHash::from_byte_array([3u8; 32]),
        7,
    )
    .build();
    let current = CurrentMasternodeList::from_list(&list);

    assert_eq!(
        current.key_reference(&wire),
        Some(MasternodeKeyReference {
            voting_key_id: Some([9u8; 20]),
            operator_public_key: Some([9u8; 48]),
            ..Default::default()
        })
    );
    assert_eq!(current.key_reference(&display), None);
}
