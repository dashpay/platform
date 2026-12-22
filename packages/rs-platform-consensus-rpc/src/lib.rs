//! Serves a node's chain as Tenderdash's JSON-RPC does: calls over HTTP by POST or by URL, and
//! calls and event subscriptions over a WebSocket.
//!
//! Events of the rounds, the event log and the methods that Tenderdash calls unsafe are not there.

mod calls;
mod events;
mod index;
mod json;
mod metrics;
mod params;
mod query;
mod server;
mod stream;

pub use calls::{AppVersion, Queries};
pub use metrics::serve_metrics;
pub use server::{serve, RpcParts, RpcSettings};
