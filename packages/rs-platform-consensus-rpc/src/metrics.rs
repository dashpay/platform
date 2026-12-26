//! Tells Prometheus how a node does, with the names that Tenderdash uses. Those of Tenderdash's
//! own parts, such as its queues, are not there.

use std::fmt::Write;
use std::future::Future;
use std::io;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use platform_consensus_node::NodeHandle;
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;

use crate::server::accept;

/// The connections at a time, of which a scraper takes one.
const MAX_CONNECTIONS: usize = 10;

#[derive(Clone)]
struct Metrics {
    node: NodeHandle,
    namespace: String,
}

struct Gauge {
    name: &'static str,
    help: &'static str,
    value: i64,
}

fn number(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Metrics {
    fn gauges(&self) -> io::Result<Vec<Gauge>> {
        let gauge = |name, help, value| Gauge { name, help, value };
        let store = self.node.store();
        let last = store.range()?.map_or(0, |(_, last)| last);
        let meta = store.meta(last)?.unwrap_or_default();
        let (waiting, _) = self.node.transactions().mempool().size();
        let view = self.node.view().borrow().clone();
        let mut gauges = vec![
            gauge("consensus_height", "Height of the chain.", last),
            gauge(
                "consensus_latest_block_height",
                "The latest block height.",
                last,
            ),
            gauge(
                "consensus_num_txs",
                "Number of transactions.",
                meta.transactions,
            ),
            gauge(
                "consensus_block_syncing",
                "Whether or not a node is block syncing. 1 if yes, 0 if no.",
                i64::from(view.is_none()),
            ),
            gauge(
                "p2p_peers_connected",
                "Number of peers connected.",
                number(self.node.router().connected().len()),
            ),
            gauge(
                "mempool_size",
                "Number of uncommitted transactions in the mempool.",
                number(waiting),
            ),
        ];
        if let Some(view) = view {
            let validators = &view.chain.validators;
            gauges.extend([
                gauge(
                    "consensus_rounds",
                    "Number of rounds.",
                    i64::from(view.state.round),
                ),
                gauge(
                    "consensus_validators",
                    "Number of validators.",
                    number(validators.validators.len()),
                ),
                gauge(
                    "consensus_validators_power",
                    "Total power of all validators.",
                    validators.total_power(),
                ),
            ]);
        }
        Ok(gauges)
    }

    fn text(&self) -> io::Result<String> {
        let chain = self.node.router().info().network;
        let mut text = String::new();
        for Gauge { name, help, value } in self.gauges()? {
            let name = format!("{}_{name}", self.namespace);
            let written = write!(
                text,
                "# HELP {name} {help}\n# TYPE {name} gauge\n{name}{{chain_id=\"{chain}\"}} {value}\n"
            );
            written.map_err(io::Error::other)?;
        }
        Ok(text)
    }
}

async fn answer(State(metrics): State<Metrics>) -> Response {
    let text = spawn_blocking(move || metrics.text()).await;
    match text.map_err(io::Error::other).flatten() {
        Ok(text) => ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], text).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

/// Answers Prometheus at `/metrics` until the future is dropped. The names begin with the
/// namespace.
pub fn serve_metrics(
    node: NodeHandle,
    namespace: String,
    listener: TcpListener,
) -> impl Future<Output = io::Result<()>> {
    let metrics = Metrics { node, namespace };
    let routes = Router::new()
        .route("/metrics", get(answer))
        .with_state(metrics);
    accept(listener, routes, MAX_CONNECTIONS)
}
