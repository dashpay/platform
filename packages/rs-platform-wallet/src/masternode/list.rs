//! Typed access to the deterministic masternode list (DML) for lookups.
//!
//! The SML entry dash-spv holds for each masternode carries its proTxHash,
//! service address, operator BLS key, voting key id, validity and (for
//! evonodes) the platform node id and HTTP port — but **not** the owner key
//! hash, payout script, collateral or registration height; those live only
//! in the provider transactions and on Platform's masternode identities.
//! [`MasternodeListSummary`] is exactly what the list knows, typed
//! (`SocketAddr`, not `"ip:port"`), and [`MasternodeListQuery`] is every way
//! a host can ask the list for a masternode from a user-supplied locator.
//!
//! Lookups are pure over a snapshot (`Vec<MasternodeListSummary>`, ~4 k
//! entries on mainnet) so they are unit-testable without a live engine and
//! never hold the engine lock while a host iterates results.

use std::net::{IpAddr, SocketAddr, SocketAddrV4, SocketAddrV6};

use dashcore::sml::masternode_list::MasternodeList;
use dashcore::sml::masternode_list_entry::net_info::{Bip155Network, NetInfoEntry};
use dashcore::sml::masternode_list_entry::{
    EntryMasternodeType, MasternodeListEntry, MasternodeNetInfo,
};

use super::locator::MasternodeKeyReference;

/// What the deterministic masternode list knows about one masternode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodeListSummary {
    /// proTxHash in **wire order** — the same orientation as
    /// `MasternodeRecord::pro_tx_hash` and `MasternodeEntryFFI.pro_tx_hash`
    /// (a `Txid`'s bytes; explorers, Tenderdash and Platform identity ids
    /// show the reversal).
    pub pro_tx_hash: [u8; 32],
    /// Primary routable Core P2P endpoint. `None` for Tor / I2P / CJDNS /
    /// domain-only entries, which have no `SocketAddr` form.
    pub service_address: Option<SocketAddr>,
    /// EVERY advertised endpoint with a socket form — the primary plus, for
    /// a v3 extended entry, the rest of its endpoint map across all
    /// purposes. Core registers each of them as a unique property of the
    /// masternode (`bad-protx-dup-netinfo-entry`), so uniqueness preflights
    /// must compare against all of these, never just `service_address`.
    /// Defaults to the primary alone on pre-field snapshots.
    pub service_addresses: Vec<SocketAddr>,
    /// Platform HTTP (DAPI gRPC) port — evonodes only.
    pub platform_http_port: Option<u16>,
    /// Operator BLS public key (48 bytes, as serialized in the list — the
    /// basic scheme for v2+ entries, legacy for v1).
    pub operator_public_key: [u8; 48],
    /// Voting key id (hash160 of the voting public key).
    pub voting_key_id: [u8; 20],
    /// Tenderdash node id (`SHA256(ed25519 pk)[..20]`, canonical order) —
    /// evonodes only.
    pub platform_node_id: Option<[u8; 20]>,
    /// `false` when the entry is PoSe-banned.
    pub is_valid: bool,
    /// High-performance (evonode) entry.
    pub is_evonode: bool,
    /// The entry advertises v3 extended network info (an `ExtNetInfo`
    /// endpoint map) rather than a single legacy address —
    /// `service_address` is then only its primary endpoint, and the map
    /// itself is only on the raw list entry. Snapshots persisted before
    /// this field existed default to `false`.
    pub has_extended_net_info: bool,
    /// The entry is version 1 (pre-v19), so `operator_public_key` uses the
    /// LEGACY BLS serialization. A kept operator key re-entering a
    /// version-2 payload must then be reserialized to the basic scheme —
    /// the two serializations of one point differ only in flag bits, so
    /// this cannot be inferred from the bytes. Defaults to `false` on
    /// pre-field snapshots; the registrar path reads only live summaries.
    pub operator_key_is_legacy: bool,
}

impl MasternodeListSummary {
    /// Lift the list entry into the typed summary.
    pub fn from_entry(entry: &MasternodeListEntry) -> Self {
        let mut pro_tx_hash = [0u8; 32];
        // `pro_reg_tx_hash` on a consensus-decoded entry is the wire
        // orientation (the DML map keys by the reversed/display form, so
        // read it off the entry, never the map key).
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

    /// Every entry of `list` as a summary, in the list's (proTxHash map)
    /// order.
    pub fn all_from_list(list: &MasternodeList) -> Vec<Self> {
        list.masternodes
            .values()
            .map(|qualified| Self::from_entry(&qualified.masternode_list_entry))
            .collect()
    }

    /// proTxHash in display (explorer / Tenderdash / Platform identity id)
    /// orientation.
    pub fn pro_tx_hash_display(&self) -> [u8; 32] {
        let mut out = self.pro_tx_hash;
        out.reverse();
        out
    }
}

/// The first of `summaries` whose operator key is `key`, given in the basic
/// serialization and, when known, the legacy one. A version-1 entry holds
/// the legacy bytes of the same key, so a comparison against the basic bytes
/// alone would miss it.
///
/// The match is on the serialized bytes, whichever scheme the entry uses.
/// The registrar update refuses a key on this match, so the key picker
/// reports as taken exactly the keys that update would refuse.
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

/// The masternode list while it follows the chain: one snapshot's height
/// and entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentMasternodeList {
    /// Core block height the list describes.
    pub height: u32,
    /// Every entry of the list, as [`MasternodeListSummary::all_from_list`].
    pub summaries: Vec<MasternodeListSummary>,
}

impl CurrentMasternodeList {
    /// Height and summaries of `list`. Crate-private: only a gated read
    /// knows the list is current.
    pub(crate) fn from_list(list: &MasternodeList) -> Self {
        Self {
            height: list.known_height,
            summaries: MasternodeListSummary::all_from_list(list),
        }
    }

    /// The keys the list knows for `pro_tx_hash` (wire order): voting,
    /// operator, platform node. `None` when the node is not on this list.
    pub fn key_reference(&self, pro_tx_hash: &[u8; 32]) -> Option<MasternodeKeyReference> {
        self.summaries
            .iter()
            .find(|summary| &summary.pro_tx_hash == pro_tx_hash)
            .map(MasternodeKeyReference::from_summary)
    }
}

/// Every endpoint of `net_info` with a socket form, across all purposes —
/// the shape Core's unique-property index holds them in (each entry of an
/// extended map is registered individually). Tor / I2P / CJDNS / domain
/// entries have no `SocketAddr` form and are skipped; a caller-supplied
/// `ip:port` value can never collide with them anyway.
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

/// The socket form of one address-map entry: an IPv4 or IPv6 service entry
/// whose address has its network's length. Tor / I2P / CJDNS, domain and
/// invalid entries have none.
///
/// The one place this crate reads an entry's IP; rust-dashcore decodes the
/// same two arms privately inside `primary_service_address`.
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

/// One way of asking the list for a masternode. Every variant is matched
/// against the list's own fields — nothing here needs the wallet or the
/// network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MasternodeListQuery {
    /// proTxHash in wire order.
    ProTxHash([u8; 32]),
    /// Service IP, optionally pinned to a port. Without a port any port
    /// matches (a host that pastes a bare IP rarely knows the P2P port).
    ServiceAddress { ip: IpAddr, port: Option<u16> },
    /// hash160 of a voting public key.
    VotingKeyId([u8; 20]),
    /// Operator BLS public key, in whichever serialization the caller
    /// has — callers that derive from a secret should query both the basic
    /// and the legacy form.
    OperatorPublicKey([u8; 48]),
    /// Tenderdash node id (`SHA256(ed25519 pk)[..20]`).
    PlatformNodeId([u8; 20]),
}

impl MasternodeListQuery {
    /// Whether `summary` satisfies this query.
    pub fn matches(&self, summary: &MasternodeListSummary) -> bool {
        match self {
            Self::ProTxHash(hash) => &summary.pro_tx_hash == hash,
            Self::ServiceAddress { ip, port } => match summary.service_address {
                Some(addr) => addr.ip() == *ip && port.map(|p| p == addr.port()).unwrap_or(true),
                None => false,
            },
            Self::VotingKeyId(id) => &summary.voting_key_id == id,
            Self::OperatorPublicKey(key) => &summary.operator_public_key == key,
            Self::PlatformNodeId(id) => summary.platform_node_id.as_ref() == Some(id),
        }
    }
}

/// Every summary in `summaries` matching `query`, in input order.
pub fn find_in_summaries<'a>(
    summaries: &'a [MasternodeListSummary],
    query: &MasternodeListQuery,
) -> Vec<&'a MasternodeListSummary> {
    summaries.iter().filter(|s| query.matches(s)).collect()
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Synthetic list summaries for locator tests, and the raw list entries
    //! behind them for the paths that read entries. Kept `pub(crate)` so the
    //! locator and update-service tests build lists the same way.
    use super::{EntryMasternodeType, MasternodeListEntry, MasternodeListSummary};
    use dashcore::bls_sig_utils::BLSPublicKey;
    use dashcore::sml::masternode_list_entry::MasternodeNetInfo;
    use dashcore::{PlatformNodeId, ProTxHash, PubkeyHash};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};

    /// A regular masternode at `10.0.0.<seed>:9999` whose proTxHash,
    /// operator key and voting key id are all derived from `seed` so every
    /// entry is distinct and recognizable.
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

    /// An evonode variant of [`masternode`] with a platform node id and
    /// HTTP port.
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

    /// The raw list entry [`masternode`] summarizes: a version-2 regular
    /// masternode with a legacy address.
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

    /// The raw list entry [`evonode`] summarizes.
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
mod tests;
