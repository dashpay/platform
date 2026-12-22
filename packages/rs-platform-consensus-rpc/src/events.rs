//! What subscribers hear of each decided block.

use std::io;
use std::sync::Arc;

use platform_consensus::proto::abci::{Event, EventAttribute, ResponseProcessProposal};
use platform_consensus::{Block, SignatureScheme};
use platform_consensus_node::Store;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, watch};
use tracing::error;

use crate::index::Index;
use crate::json;

/// Something that happened, and the events that queries pick it by.
pub(crate) struct Notice {
    pub(crate) events: Vec<Event>,
    pub(crate) data: Value,
}

fn event(kind: &str, key: &str, value: &str) -> Event {
    Event {
        r#type: kind.to_string(),
        attributes: vec![EventAttribute {
            key: key.to_string(),
            value: value.to_string(),
            index: false,
        }],
    }
}

fn data(kind: &str, value: &Value) -> Value {
    json!({"type": format!("tendermint/event/{kind}"), "value": value})
}

/// What to tell of a block, in Tenderdash's order.
fn notices(
    block: &Block,
    response: &ResponseProcessProposal,
    validators: Option<&Value>,
) -> Vec<Notice> {
    let of_block = |name: &str| {
        let mut events = response.events.clone();
        events.push(event("tm", "event", name));
        events
    };
    let height = block.height().to_string();
    let mut notices = vec![
        Notice {
            events: of_block("NewBlock"),
            data: data(
                "NewBlock",
                &json!({
                    "block": json::block(block),
                    "block_id": json::block_id(&block.id),
                    "result_finalize_block": json::response(response),
                }),
            ),
        },
        Notice {
            events: of_block("NewBlockHeader"),
            data: data(
                "NewBlockHeader",
                &json!({
                    "header": json::header(&block.header),
                    "num_txs": block.transactions.len().to_string(),
                    "result_process_proposal": json::response(response),
                }),
            ),
        },
    ];
    notices.extend(block.evidence.iter().map(|evidence| Notice {
        events: vec![event("tm", "event", "NewEvidence")],
        data: data(
            "NewEvidence",
            &json!({"evidence": json::evidence(evidence), "height": height}),
        ),
    }));
    let results = block.transactions.iter().zip(&response.tx_results);
    notices.extend(results.enumerate().map(|(index, (transaction, result))| {
        let mut events = result.events.clone();
        events.extend([
            event("tm", "event", "Tx"),
            event("tx", "hash", &json::hex(&Sha256::digest(transaction))),
            event("tx", "height", &height),
        ]);
        let mut value = json!({
            "height": block.height(),
            "tx": json::base64(transaction),
            "result": json::result(result),
        });
        if index > 0 {
            value["index"] = index.into();
        }
        Notice {
            events,
            data: data("Tx", &value),
        }
    }));
    notices.extend(validators.map(|validators| Notice {
        events: vec![event("tm", "event", "ValidatorSetUpdates")],
        data: data("ValidatorSetUpdates", validators),
    }));
    notices
}

/// Adds each block to the index and tells the subscribers of it.
pub(crate) struct Announcer {
    pub(crate) store: Store,
    pub(crate) index: Index,
    pub(crate) bls: Arc<dyn SignatureScheme>,
    pub(crate) subscribers: broadcast::Sender<Arc<Notice>>,
    /// The last height when the server started. Subscribers hear only of later ones.
    pub(crate) start: i64,
}

impl Announcer {
    fn announce(&self, height: i64) -> io::Result<()> {
        let (Some((block, _)), Some(response)) =
            (self.store.block(height)?, self.store.response(height)?)
        else {
            return Ok(());
        };
        self.index.add(height, &block.transactions, &response)?;
        if height <= self.start || self.subscribers.receiver_count() == 0 {
            return Ok(());
        }
        let validators = self.store.validators(self.bls.as_ref(), height + 1)?;
        let validators = validators.as_ref().map(json::validator_update);
        for notice in notices(&block, &response, validators.as_ref()) {
            // Nobody may be left to hear it.
            let _ = self.subscribers.send(Arc::new(notice));
        }
        Ok(())
    }

    fn catch_up(&self, height: i64) -> io::Result<()> {
        let first = self.store.range()?.map_or(1, |(first, _)| first);
        let next = self.index.last()?.map_or(first, |last| last + 1).max(first);
        for height in next..=height {
            self.announce(height)?;
        }
        Ok(())
    }

    /// Follows the chain until the node is gone. This blocks.
    pub(crate) fn run(&self, runtime: &tokio::runtime::Handle, mut height: watch::Receiver<i64>) {
        loop {
            let last = *height.borrow_and_update();
            if let Err(error) = self.catch_up(last) {
                error!(%error, "cannot index a block");
                return;
            }
            if runtime.block_on(height.changed()).is_err() {
                return;
            }
        }
    }
}
