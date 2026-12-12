//! Typed access to the deterministic masternode list (DML) for pure lookups.

use super::locator::MasternodeKeyReference;
use dashcore::sml::masternode_list::MasternodeList;
use dashcore::sml::masternode_list_entry::net_info::{Bip155Network, NetInfoEntry};
use dashcore::sml::masternode_list_entry::{
    EntryMasternodeType, MasternodeListEntry, MasternodeNetInfo,
};
use std::net::{IpAddr, SocketAddr, SocketAddrV4, SocketAddrV6};

/// Typed summary of one deterministic masternode list entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodeListSummary {
    /// proTxHash in wire order.
    pub pro_tx_hash: [u8; 32],
    /// Primary routable Core P2P endpoint, if IPv4/IPv6.
    pub service_address: Option<SocketAddr>,
    /// Every advertised endpoint with a socket form across all purposes.
    pub service_addresses: Vec<SocketAddr>,
    pub platform_http_port: Option<u16>,
    pub operator_public_key: [u8; 48],
    pub voting_key_id: [u8; 20],
    pub platform_node_id: Option<[u8; 20]>,
    pub is_valid: bool,
    pub is_evonode: bool,
    pub has_extended_net_info: bool,
    pub operator_key_is_legacy: bool,
}

impl MasternodeListSummary {
    pub fn from_entry(entry: &MasternodeListEntry) -> Self {
        let mut pro_tx_hash = [0u8; 32];
        pro_tx_hash.copy_from_slice(entry.pro_reg_tx_hash.as_ref());
        let mut operator_public_key = [0u8; 48];
        operator_public_key.copy_from_slice(entry.operator_public_key.as_ref());
        let mut voting_key_id = [0u8; 20];
        voting_key_id.copy_from_slice(entry.key_id_voting.as_ref());
        let (platform_http_port, platform_node_id, is_evonode) = match &entry.mn_type {
            EntryMasternodeType::Regular => (None, None, false),
            EntryMasternodeType::HighPerformance {
                platform_http_port,
                platform_node_id,
            } => (
                Some(*platform_http_port),
                Some(platform_node_id.to_byte_array()),
                true,
            ),
        };
        Self {
            pro_tx_hash,
            service_address: entry.service_address.primary_service_address(),
            service_addresses: all_socket_addresses(&entry.service_address),
            platform_http_port,
            operator_public_key,
            voting_key_id,
            platform_node_id,
            is_valid: entry.is_valid,
            is_evonode,
            has_extended_net_info: matches!(entry.service_address, MasternodeNetInfo::Extended(_)),
            operator_key_is_legacy: entry.use_legacy_bls_keys(),
        }
    }
    pub fn all_from_list(list: &MasternodeList) -> Vec<Self> {
        list.masternodes
            .values()
            .map(|q| Self::from_entry(&q.masternode_list_entry))
            .collect()
    }

    /// proTxHash in display (reversed) orientation.
    pub fn pro_tx_hash_display(&self) -> [u8; 32] {
        let mut out = self.pro_tx_hash;
        out.reverse();
        out
    }
}

/// First summary whose operator key matches `key` (basic) or `key_legacy`.
pub(crate) fn operator_key_holder<'a>(
    summaries: impl IntoIterator<Item = &'a MasternodeListSummary>,
    key: &[u8; 48],
    key_legacy: Option<&[u8; 48]>,
) -> Option<&'a MasternodeListSummary> {
    summaries.into_iter().find(|entry| {
        entry.operator_public_key == *key
            || key_legacy.is_some_and(|legacy| entry.operator_public_key == *legacy)
    })
}

/// Height and summaries of a current masternode list snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentMasternodeList {
    pub height: u32,
    pub summaries: Vec<MasternodeListSummary>,
}

impl CurrentMasternodeList {
    pub(crate) fn from_list(list: &MasternodeList) -> Self {
        Self {
            height: list.known_height,
            summaries: MasternodeListSummary::all_from_list(list),
        }
    }
    pub fn key_reference(&self, pro_tx_hash: &[u8; 32]) -> Option<MasternodeKeyReference> {
        self.summaries
            .iter()
            .find(|s| &s.pro_tx_hash == pro_tx_hash)
            .map(MasternodeKeyReference::from_summary)
    }
}

/// Every endpoint of `net_info` with an IPv4/IPv6 socket form, across all purposes.
pub(crate) fn all_socket_addresses(net_info: &MasternodeNetInfo) -> Vec<SocketAddr> {
    match net_info {
        MasternodeNetInfo::Legacy(addr) => vec![*addr],
        MasternodeNetInfo::Extended(info) => info
            .purposes
            .iter()
            .flat_map(|(_, entries)| entries.iter())
            .filter_map(socket_address)
            .collect(),
    }
}

/// Socket form of a well-formed IPv4/IPv6 `NetInfoEntry::Service`, else `None`.
pub(crate) fn socket_address(entry: &NetInfoEntry) -> Option<SocketAddr> {
    match entry {
        NetInfoEntry::Service {
            network: Bip155Network::Ipv4,
            addr,
            port,
        } => {
            let octets: [u8; 4] = addr.as_slice().try_into().ok()?;
            Some(SocketAddr::V4(SocketAddrV4::new(octets.into(), *port)))
        }
        NetInfoEntry::Service {
            network: Bip155Network::Ipv6,
            addr,
            port,
        } => {
            let octets: [u8; 16] = addr.as_slice().try_into().ok()?;
            Some(SocketAddr::V6(SocketAddrV6::new(
                octets.into(),
                *port,
                0,
                0,
            )))
        }
        _ => None,
    }
}

/// Query against DML summaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MasternodeListQuery {
    ProTxHash([u8; 32]),
    ServiceAddress { ip: IpAddr, port: Option<u16> },
    VotingKeyId([u8; 20]),
    OperatorPublicKey([u8; 48]),
    PlatformNodeId([u8; 20]),
}

impl MasternodeListQuery {
    pub fn matches(&self, summary: &MasternodeListSummary) -> bool {
        match self {
            Self::ProTxHash(hash) => &summary.pro_tx_hash == hash,
            Self::ServiceAddress { ip, port } => summary
                .service_address
                .is_some_and(|a| a.ip() == *ip && port.is_none_or(|p| p == a.port())),
            Self::VotingKeyId(id) => &summary.voting_key_id == id,
            Self::OperatorPublicKey(key) => &summary.operator_public_key == key,
            Self::PlatformNodeId(id) => summary.platform_node_id.as_ref() == Some(id),
        }
    }
}

/// Every summary in `summaries` matching `query`, preserving input order.
pub fn find_in_summaries<'a>(
    summaries: &'a [MasternodeListSummary],
    query: &MasternodeListQuery,
) -> Vec<&'a MasternodeListSummary> {
    summaries.iter().filter(|s| query.matches(s)).collect()
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Synthetic list summaries and raw `MasternodeListEntry` fixtures.
    use super::{EntryMasternodeType, MasternodeListEntry, MasternodeListSummary};
    use dashcore::bls_sig_utils::BLSPublicKey;
    use dashcore::sml::masternode_list_entry::MasternodeNetInfo;
    use dashcore::{PlatformNodeId, ProTxHash, PubkeyHash};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};

    pub(crate) fn masternode(seed: u8) -> MasternodeListSummary {
        let primary = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, seed), 9999));
        MasternodeListSummary {
            pro_tx_hash: [seed; 32],
            service_address: Some(primary),
            service_addresses: vec![primary],
            platform_http_port: None,
            operator_public_key: [seed; 48],
            voting_key_id: [seed; 20],
            platform_node_id: None,
            is_valid: true,
            is_evonode: false,
            has_extended_net_info: false,
            operator_key_is_legacy: false,
        }
    }
    pub(crate) fn evonode(seed: u8) -> MasternodeListSummary {
        MasternodeListSummary {
            platform_http_port: Some(443),
            platform_node_id: Some([seed ^ 0xFF; 20]),
            is_evonode: true,
            ..masternode(seed)
        }
    }
    pub(crate) fn ip(seed: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, seed))
    }
    pub(crate) fn masternode_entry(seed: u8) -> MasternodeListEntry {
        MasternodeListEntry {
            version: 2,
            pro_reg_tx_hash: ProTxHash::from_byte_array([seed; 32]),
            confirmed_hash: None,
            service_address: MasternodeNetInfo::Legacy(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::new(10, 0, 0, seed),
                9999,
            ))),
            operator_public_key: BLSPublicKey::from([seed; 48]),
            key_id_voting: PubkeyHash::from_byte_array([seed; 20]),
            is_valid: true,
            mn_type: EntryMasternodeType::Regular,
        }
    }
    pub(crate) fn evonode_entry(seed: u8) -> MasternodeListEntry {
        MasternodeListEntry {
            mn_type: EntryMasternodeType::HighPerformance {
                platform_http_port: 443,
                platform_node_id: PlatformNodeId::from_byte_array([seed ^ 0xFF; 20]),
            },
            ..masternode_entry(seed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::update_service::{validate_update_service_values, UpdateServiceValues};
    use super::test_support::{evonode, evonode_entry, ip, masternode, masternode_entry};
    use super::{MasternodeListQuery as Q, *};
    use dashcore::bls_sig_utils::BLSPublicKey;
    use dashcore::sml::masternode_list::MasternodeMap;
    use dashcore::sml::masternode_list_entry::net_info::{
        Bip155Network as Net, ExtNetInfo, NetInfoEntry, NetInfoPurpose,
    };
    use dashcore::sml::masternode_list_entry::MasternodeNetInfo;
    use dashcore::{BlockHash, Network, PlatformNodeId, ProTxHash, PubkeyHash};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }
    fn q_sa(seed: u8, port: Option<u16>) -> Q {
        Q::ServiceAddress { ip: ip(seed), port }
    }
    fn build_list(entries: Vec<(ProTxHash, MasternodeListEntry)>, height: u32) -> MasternodeList {
        let map: MasternodeMap = entries
            .into_iter()
            .map(|(k, e)| (k, Arc::new(e.into())))
            .collect();
        MasternodeList::build(
            map,
            BTreeMap::new(),
            BlockHash::from_byte_array([1; 32]),
            height,
        )
        .build()
    }

    #[test]
    fn should_lift_entries_extended_endpoints_and_socket_addresses() {
        let pro_tx = ProTxHash::from_byte_array([7u8; 32]);
        let entry = MasternodeListEntry {
            version: 2,
            pro_reg_tx_hash: pro_tx,
            confirmed_hash: None,
            service_address: MasternodeNetInfo::Legacy("1.2.3.4:19999".parse().unwrap()),
            operator_public_key: BLSPublicKey::from([9u8; 48]),
            key_id_voting: PubkeyHash::from_byte_array([5u8; 20]),
            is_valid: false,
            mn_type: EntryMasternodeType::HighPerformance {
                platform_http_port: 1443,
                platform_node_id: PlatformNodeId::from_byte_array([3u8; 20]),
            },
        };
        let list = build_list(vec![(pro_tx, entry)], 0);
        let s = &MasternodeListSummary::all_from_list(&list)[0];
        let exp_addr: SocketAddr = "1.2.3.4:19999".parse().unwrap();
        assert_eq!(
            (s.pro_tx_hash, s.service_address, s.platform_http_port),
            ([7; 32], Some(exp_addr), Some(1443))
        );
        assert_eq!(
            (s.operator_public_key, s.voting_key_id, s.platform_node_id),
            ([9; 48], [5; 20], Some([3; 20]))
        );
        assert_eq!(
            (s.service_addresses.as_slice(), s.is_valid, s.is_evonode),
            (&[exp_addr][..], false, true)
        );
        assert_eq!(s.pro_tx_hash_display(), [7u8; 32]);
        let mut ipv6 = [0u8; 16];
        (ipv6[0], ipv6[1], ipv6[15]) = (0x20, 0x01, 0x01);
        let svc = |network, addr: Vec<u8>, port| NetInfoEntry::Service {
            network,
            addr,
            port,
        };
        let dom = NetInfoEntry::Domain {
            host: "node.example".into(),
            port: 19999,
        };
        let ext = MasternodeListEntry {
            pro_reg_tx_hash: ProTxHash::from_byte_array([8u8; 32]),
            service_address: MasternodeNetInfo::Extended(ExtNetInfo {
                version: 1,
                purposes: vec![
                    (
                        NetInfoPurpose::CoreP2P,
                        vec![
                            svc(Net::Ipv4, vec![34, 214, 48, 68], 19999),
                            svc(Net::Ipv4, vec![34, 214, 48, 69], 29999),
                            dom.clone(),
                        ],
                    ),
                    (
                        NetInfoPurpose::PlatformHttps,
                        vec![svc(Net::Ipv6, ipv6.to_vec(), 443), NetInfoEntry::Invalid],
                    ),
                ],
            }),
            ..masternode_entry(8)
        };
        let summary = MasternodeListSummary::from_entry(&ext);
        assert!(summary.has_extended_net_info);
        assert_eq!(
            summary.service_addresses,
            ["34.214.48.68:19999", "34.214.48.69:29999", "[2001::1]:443"].map(sa)
        );
        let target = masternode(0x60);
        let vals = UpdateServiceValues {
            service_address: "34.214.48.69:29999".into(),
            platform_node_id: None,
            platform_p2p_port: None,
            platform_http_port: None,
        };
        let list2 = [target.clone(), summary];
        assert!(validate_update_service_values(Network::Testnet, &target, &vals, &list2).is_err());
        assert_eq!(
            socket_address(&svc(Net::Ipv4, vec![34, 214, 48, 68], 19999)),
            Some(sa("34.214.48.68:19999"))
        );
        assert_eq!(
            socket_address(&svc(Net::Ipv6, ipv6.to_vec(), 19999)),
            Some(sa("[2001::1]:19999"))
        );
        for bad in [
            svc(Net::Ipv4, vec![34, 214, 48], 19999),
            svc(Net::Ipv6, vec![34, 214, 48, 68], 19999),
            svc(Net::TorV3, vec![7; 32], 19999),
            svc(Net::Cjdns, vec![0xfc; 16], 19999),
            dom,
            NetInfoEntry::Invalid,
        ] {
            assert_eq!(socket_address(&bad), None);
        }
    }

    #[test]
    fn should_query_summaries_and_operator_key_holders() {
        let (mut m1, mut m2, mut tor) = (masternode(1), masternode(2), masternode(4));
        (m1.voting_key_id, m1.operator_public_key) = ([0xAA; 20], [0xAA; 48]);
        (m2.voting_key_id, m2.operator_public_key) = ([0xAA; 20], [0xBB; 48]);
        tor.service_address = None;
        let list = vec![m1, m2, evonode(3), tor];
        for (q, expected) in [
            (Q::ProTxHash([2; 32]), 1),
            (Q::ProTxHash([9; 32]), 0),
            (q_sa(2, None), 1),
            (q_sa(2, Some(9999)), 1),
            (q_sa(2, Some(19999)), 0),
            (q_sa(4, None), 0),
            (Q::VotingKeyId([0xAA; 20]), 2),
            (Q::OperatorPublicKey([3; 48]), 1),
            (Q::PlatformNodeId([3 ^ 0xFF; 20]), 1),
            (Q::PlatformNodeId([1; 20]), 0),
        ] {
            assert_eq!(find_in_summaries(&list, &q).len(), expected);
        }
        let holder = |k: [u8; 48], leg: Option<[u8; 48]>| {
            operator_key_holder(&list, &k, leg.as_ref()).map(|e| e.pro_tx_hash)
        };
        assert_eq!(holder([0xAA; 48], None), Some([1; 32]));
        assert_eq!(holder([0xCC; 48], Some([0xBB; 48])), Some([2; 32]));
        assert_eq!(holder([0xCC; 48], Some([0xDD; 48])), None);
        assert_eq!(
            operator_key_holder(list.iter().skip(1), &[0xAA; 48], None),
            None
        );
    }

    #[test]
    fn should_build_current_list_and_lookup_key_reference_in_wire_order() {
        let empty = MasternodeList::empty(BlockHash::from_byte_array([1; 32]), 2_345_678);
        assert_eq!(
            CurrentMasternodeList::from_list(&empty),
            CurrentMasternodeList {
                height: 2_345_678,
                summaries: vec![]
            }
        );
        let (e1, e2) = (masternode_entry(1), evonode_entry(2));
        let list = build_list(
            vec![(e1.pro_reg_tx_hash, e1), (e2.pro_reg_tx_hash, e2)],
            1_000,
        );
        let current = CurrentMasternodeList::from_list(&list);
        assert_eq!(
            (current.height, current.summaries.as_slice()),
            (1_000, &[masternode(1), evonode(2)][..])
        );
        assert_eq!(
            current.key_reference(&[2; 32]),
            Some(MasternodeKeyReference {
                voting_key_id: Some([2; 20]),
                operator_public_key: Some([2; 48]),
                platform_node_id: Some([2 ^ 0xFF; 20]),
                ..Default::default()
            })
        );
        assert_eq!(current.key_reference(&[3; 32]), None);
        let wire: [u8; 32] = std::array::from_fn(|i| (i + 1) as u8);
        let mut display = wire;
        display.reverse();
        let entry = MasternodeListEntry {
            pro_reg_tx_hash: ProTxHash::from_byte_array(wire),
            ..masternode_entry(9)
        };
        let rev_cur = CurrentMasternodeList::from_list(&build_list(
            vec![(ProTxHash::from_byte_array(display), entry)],
            7,
        ));
        assert!(rev_cur.key_reference(&wire).is_some());
        assert_eq!(rev_cur.key_reference(&display), None);
    }
}
