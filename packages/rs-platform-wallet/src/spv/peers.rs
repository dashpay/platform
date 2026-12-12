//! Connected-peer tracking and masternode-list classification.
//!
//! [`PeerTracker`] mirrors `NetworkEvent::PeersUpdated` snapshots so
//! [`SpvRuntime`](super::SpvRuntime) can answer peer queries and classify each
//! peer against the masternode list.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use dash_spv::network::NetworkEvent;
use dash_spv::EventHandler;
use dashcore::sml::masternode_list::MasternodeList;
use dashcore::sml::masternode_list_entry::EntryMasternodeType;
use tokio::sync::Notify;

use crate::util::lock_unpoisoned;

/// Node type of a connected SPV peer, resolved against the masternode list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpvPeerNodeType {
    /// Masternode list not yet available (distinct from [`Self::Normal`]).
    Unknown,
    /// Not present in the masternode list.
    Normal,
    /// Regular masternode.
    Masternode,
    /// High-performance (evo) masternode.
    Evonode,
}

/// A connected peer and its classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpvPeerInfo {
    pub address: SocketAddr,
    pub node_type: SpvPeerNodeType,
}

/// [`EventHandler`] mirroring the most recent `PeersUpdated` snapshot.
#[derive(Debug, Default)]
pub(crate) struct PeerTracker {
    connected: Mutex<Vec<SocketAddr>>,
    /// Woken after every `PeersUpdated` snapshot is stored.
    updated: Arc<Notify>,
}

impl PeerTracker {
    pub(crate) fn new(updated: Arc<Notify>) -> Self {
        Self {
            connected: Mutex::default(),
            updated,
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<SocketAddr> {
        lock_unpoisoned(&self.connected).clone()
    }

    pub(crate) fn clear(&self) {
        lock_unpoisoned(&self.connected).clear();
    }
}

impl EventHandler for PeerTracker {
    fn on_network_event(&self, event: &NetworkEvent) {
        if let NetworkEvent::PeersUpdated { addresses, .. } = event {
            *lock_unpoisoned(&self.connected) = addresses.clone();
            // Notify after releasing the lock so woken waiters see the new snapshot.
            self.updated.notify_waiters();
        }
    }
}

/// Classify peer addresses against a masternode list by exact `ip:port`
/// (avoiding bare-IP collisions on multi-service hosts). Returns `Unknown`
/// when `list` is `None`.
pub(crate) fn classify_peers(
    addresses: &[SocketAddr],
    list: Option<&MasternodeList>,
) -> Vec<SpvPeerInfo> {
    let Some(list) = list else {
        return addresses
            .iter()
            .map(|&address| SpvPeerInfo {
                address,
                node_type: SpvPeerNodeType::Unknown,
            })
            .collect();
    };

    let by_socket: HashMap<SocketAddr, SpvPeerNodeType> = list
        .masternodes
        .values()
        .filter_map(|qualified| {
            let entry = &qualified.masternode_list_entry;
            let service = entry.service_address.primary_service_address()?;
            let node_type = match entry.mn_type {
                EntryMasternodeType::Regular => SpvPeerNodeType::Masternode,
                EntryMasternodeType::HighPerformance { .. } => SpvPeerNodeType::Evonode,
            };
            Some((service, node_type))
        })
        .collect();

    addresses
        .iter()
        .map(|&address| SpvPeerInfo {
            address,
            node_type: by_socket
                .get(&address)
                .copied()
                .unwrap_or(SpvPeerNodeType::Normal),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::{Ipv4Addr, SocketAddrV4};

    use dashcore::bls_sig_utils::BLSPublicKey;
    use dashcore::sml::masternode_list::MasternodeMap;
    use dashcore::sml::masternode_list_entry::{MasternodeListEntry, MasternodeNetInfo};
    use dashcore::{BlockHash, PlatformNodeId, ProTxHash, PubkeyHash};

    use super::*;

    fn socket(ip: [u8; 4], port: u16) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(ip), port))
    }

    fn masternode_list(entries: Vec<(SocketAddr, EntryMasternodeType)>) -> MasternodeList {
        let masternodes: MasternodeMap = entries
            .into_iter()
            .enumerate()
            .map(|(i, (service, mn_type))| {
                let mut hash_bytes = [0u8; 32];
                hash_bytes[0] = i as u8 + 1;
                let pro_tx_hash = ProTxHash::from_byte_array(hash_bytes);
                let entry = MasternodeListEntry {
                    version: 1,
                    pro_reg_tx_hash: pro_tx_hash,
                    confirmed_hash: None,
                    service_address: MasternodeNetInfo::Legacy(service),
                    operator_public_key: BLSPublicKey::from([0u8; 48]),
                    key_id_voting: PubkeyHash::from_byte_array([0u8; 20]),
                    is_valid: true,
                    mn_type,
                };
                (pro_tx_hash, Arc::new(entry.into()))
            })
            .collect();
        MasternodeList::build(
            masternodes,
            BTreeMap::new(),
            BlockHash::from_byte_array([0u8; 32]),
            0,
        )
        .build()
    }

    #[test]
    fn no_masternode_list_classifies_unknown() {
        let peers = [socket([1, 2, 3, 4], 9999)];
        let infos = classify_peers(&peers, None);
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].node_type, SpvPeerNodeType::Unknown);
    }

    #[test]
    fn classifies_masternode_evonode_and_normal() {
        let regular = socket([10, 0, 0, 1], 9999);
        let evo = socket([10, 0, 0, 2], 9999);
        let normal = socket([10, 0, 0, 3], 9999);
        let list = masternode_list(vec![
            (regular, EntryMasternodeType::Regular),
            (
                evo,
                EntryMasternodeType::HighPerformance {
                    platform_http_port: 443,
                    platform_node_id: PlatformNodeId::from_byte_array([0u8; 20]),
                },
            ),
        ]);

        let infos = classify_peers(&[regular, evo, normal], Some(&list));
        assert_eq!(infos[0].node_type, SpvPeerNodeType::Masternode);
        assert_eq!(infos[1].node_type, SpvPeerNodeType::Evonode);
        assert_eq!(infos[2].node_type, SpvPeerNodeType::Normal);
    }

    #[test]
    fn same_ip_different_port_classifies_normal() {
        let listed = socket([127, 0, 0, 1], 19999);
        let unrelated = socket([127, 0, 0, 1], 20001);
        let list = masternode_list(vec![(listed, EntryMasternodeType::Regular)]);

        let infos = classify_peers(&[listed, unrelated], Some(&list));
        assert_eq!(infos[0].node_type, SpvPeerNodeType::Masternode);
        assert_eq!(infos[1].node_type, SpvPeerNodeType::Normal);
    }

    #[test]
    fn peers_updated_replaces_snapshot_and_clear_empties_it() {
        let tracker = PeerTracker::default();
        tracker.on_network_event(&NetworkEvent::PeersUpdated {
            addresses: vec![socket([1, 1, 1, 1], 9999)],
            best_height: 100,
        });
        assert_eq!(tracker.snapshot(), vec![socket([1, 1, 1, 1], 9999)]);

        tracker.on_network_event(&NetworkEvent::PeersUpdated {
            addresses: vec![socket([2, 2, 2, 2], 9999)],
            best_height: 100,
        });
        assert_eq!(tracker.snapshot(), vec![socket([2, 2, 2, 2], 9999)]);

        tracker.clear();
        assert!(tracker.snapshot().is_empty());
    }

    #[test]
    fn should_keep_tracking_peers_after_the_mutex_is_poisoned() {
        let tracker = Arc::new(PeerTracker::default());
        let poisoner = Arc::clone(&tracker);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.connected.lock().unwrap();
            panic!("mock panic while holding the peer tracker mutex");
        })
        .join();
        assert!(tracker.connected.is_poisoned());

        tracker.on_network_event(&NetworkEvent::PeersUpdated {
            addresses: vec![socket([1, 1, 1, 1], 9999)],
            best_height: 100,
        });
        assert_eq!(tracker.snapshot(), vec![socket([1, 1, 1, 1], 9999)]);

        tracker.clear();
        assert!(tracker.snapshot().is_empty());
    }
}
