//! Serves a node's chain as Tenderdash's JSON-RPC does: calls over HTTP by POST or by URL, and
//! calls and event subscriptions over a WebSocket.
//!
//! Events of the rounds, the event log, the application's own queries and the methods that
//! Tenderdash calls unsafe are not there.

mod calls;
mod events;
mod index;
mod json;
mod params;
mod query;
mod server;

pub use calls::AppVersion;
pub use server::{serve, RpcParts};
