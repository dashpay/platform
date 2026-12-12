use super::test_support::{evonode, ip, masternode};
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
