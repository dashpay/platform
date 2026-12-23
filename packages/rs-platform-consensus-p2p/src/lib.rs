//! Speaks Tenderdash's peer-to-peer protocol, so that an exploratory consensus engine can join a
//! network of Tenderdash nodes.
//!
//! A [`Router`] keeps encrypted connections to peers. Each carries messages on a few channels,
//! and whoever opened a channel gets what comes on it.

mod address;
mod assembly;
mod connection;
mod identity;
mod info;
mod peers;
mod router;
mod secret;

pub use address::{NodeAddress, NotAnAddress};
pub use connection::{Channel, ConnectionSettings, Sent};
pub use identity::{NodeId, NodeKey, NotANodeId};
pub use info::{NodeInfo, P2P_VERSION};
pub use peers::{Direction, PeerSettings, Refusal};
pub use router::{Event, Letter, Peer, Place, Router, RouterBuilder, RouterSettings};
pub use secret::ConnectionError;
