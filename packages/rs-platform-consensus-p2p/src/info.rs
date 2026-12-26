use platform_consensus::proto::p2p as pb;

use crate::address::split_host;
use crate::identity::NodeId;
use crate::secret::ConnectionError;

/// The version of the peer-to-peer protocol, as Tenderdash v3.0.0 counts.
pub const P2P_VERSION: u64 = 12;

const MAX_CHANNELS: usize = 16;

/// What nodes tell each other when they connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    /// The node.
    pub id: NodeId,
    /// The version of the peer-to-peer protocol.
    pub p2p_version: u64,
    /// The version of the block protocol, which must be the same for both.
    pub block_version: u64,
    /// The version of the application.
    pub app_version: u64,
    /// Where the node listens, as `tcp://<host>:<port>`.
    pub listen_address: String,
    /// The chain.
    pub network: String,
    /// The version of the software.
    pub version: String,
    /// The channels the node speaks on.
    pub channels: Vec<u8>,
    /// A name for people to read.
    pub moniker: String,
    /// The masternode, for a node that is one.
    pub pro_tx_hash: Vec<u8>,
    /// Where the node answers RPC requests.
    pub rpc_address: String,
}

/// Whether text is ASCII without control characters, and not only spaces.
fn is_plain(text: &str) -> bool {
    text.bytes().all(|byte| (32..127).contains(&byte)) && !text.trim().is_empty()
}

impl NodeInfo {
    pub(crate) fn to_proto(&self) -> pb::NodeInfo {
        pb::NodeInfo {
            protocol_version: Some(pb::ProtocolVersion {
                p2p: self.p2p_version,
                block: self.block_version,
                app: self.app_version,
            }),
            node_id: self.id.to_string(),
            listen_addr: self.listen_address.clone(),
            network: self.network.clone(),
            version: self.version.clone(),
            channels: self.channels.iter().map(|id| u32::from(*id)).collect(),
            moniker: self.moniker.clone(),
            other: Some(pb::NodeInfoOther {
                tx_index: "off".to_string(),
                rpc_address: self.rpc_address.clone(),
            }),
            pro_tx_hash: self.pro_tx_hash.clone(),
        }
    }

    /// Reads and checks what a peer says about itself.
    pub(crate) fn from_proto(info: pb::NodeInfo) -> Result<Self, ConnectionError> {
        let unfit = |reason: &str| ConnectionError::Unfit(reason.to_string());
        let version = info.protocol_version.unwrap_or_default();
        let other = info.other.unwrap_or_default();
        if split_host(&info.listen_addr).is_none() {
            return Err(unfit("it listens at no address"));
        }
        if !info.version.is_empty() && !is_plain(&info.version) {
            return Err(unfit("its version is not plain text"));
        }
        if !is_plain(&info.moniker) {
            return Err(unfit("its name is not plain text"));
        }
        if !other.rpc_address.is_empty() && !is_plain(&other.rpc_address) {
            return Err(unfit("its RPC address is not plain text"));
        }
        if !["", "on", "off"].contains(&other.tx_index.as_str()) {
            return Err(unfit("its transaction index is neither on nor off"));
        }
        let mut channels = info.channels.clone();
        channels.sort_unstable();
        channels.dedup();
        if channels.len() != info.channels.len() || channels.len() > MAX_CHANNELS {
            return Err(unfit("it has too many channels, or one twice"));
        }
        Ok(Self {
            id: info.node_id.parse().map_err(|_| unfit("it has no ID"))?,
            p2p_version: version.p2p,
            block_version: version.block,
            app_version: version.app,
            listen_address: info.listen_addr,
            network: info.network,
            version: info.version,
            // Those beyond a byte cannot be spoken on.
            channels: info
                .channels
                .iter()
                .filter_map(|id| u8::try_from(*id).ok())
                .collect(),
            moniker: info.moniker,
            pro_tx_hash: info.pro_tx_hash,
            rpc_address: other.rpc_address,
        })
    }

    /// Checks that this node can work with a peer.
    pub(crate) fn check_fits(&self, peer: &Self) -> Result<(), ConnectionError> {
        let reason = if self.block_version != peer.block_version {
            format!("its block version is {}", peer.block_version)
        } else if self.network != peer.network {
            format!("it is on another chain, {:?}", peer.network)
        } else if !self.channels.iter().any(|id| peer.channels.contains(id)) {
            "it has no channel in common".to_string()
        } else {
            return Ok(());
        };
        Err(ConnectionError::Unfit(reason))
    }
}
