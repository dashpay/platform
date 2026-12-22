//! Serves a node's chain as Tenderdash's JSON-RPC does: calls over HTTP by POST or by URL, and
//! calls and event subscriptions over a WebSocket.

mod calls;
mod dump;
mod event_log;
mod events;
mod index;
mod json;
mod metrics;
mod params;
mod query;
mod server;
mod stream;

pub use calls::{AppVersion, Queries};
pub use event_log::EventLogSettings;
pub use metrics::serve_metrics;
pub use server::{serve, RpcParts, RpcSettings};
