//! What subscribers hear of each decided block.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use platform_consensus::proto::abci::{Event, EventAttribute, ResponseProcessProposal};
use platform_consensus::{Block, SignatureScheme};
use platform_consensus_node::Store;
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::runtime::Handle;
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use tracing::error;

use crate::index::Index;
use crate::json;

/// The names of what this node does not tell of, unlike Tenderdash.
pub(crate) const UNTOLD: [&str; 14] = [
    "EvidenceValidated",
    "Commit",
    "CompleteProposal",
    "Lock",
    "NewRound",
    "NewRoundStep",
    "Polka",
    "Relock",
    "TimeoutPropose",
    "TimeoutWait",
    "ValidBlock",
    "Vote",
    "BlockSyncStatus",
    "StateSyncStatus",
];

/// Something that happened, and the events that queries pick it by.
pub(crate) struct Notice {
    pub(crate) events: Vec<Event>,
    /// The events and the data as subscribers get them, written once for all.
    pub(crate) text: Box<RawValue>,
    pub(crate) data: Box<RawValue>,
}

impl Notice {
    fn new(events: Vec<Event>, data: &Value) -> io::Result<Self> {
        Ok(Self {
            text: to_raw_value(&json::events(&events))?,
            data: to_raw_value(data)?,
            events,
        })
    }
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
) -> io::Result<Vec<Notice>> {
    let of_block = |name: &str| {
        let mut events = response.events.clone();
        events.push(event("tm", "event", name));
        events
    };
    let height = block.height().to_string();
    let mut notices = vec![
        Notice::new(
            of_block("NewBlock"),
            &data(
                "NewBlock",
                &json!({
                    "block": json::block(block),
                    "block_id": json::block_id(&block.id),
                    "result_finalize_block": json::response(response),
                }),
            ),
        )?,
        Notice::new(
            of_block("NewBlockHeader"),
            &data(
                "NewBlockHeader",
                &json!({
                    "header": json::header(&block.header),
                    "num_txs": block.transactions.len().to_string(),
                    "result_process_proposal": json::response(response),
                }),
            ),
        )?,
    ];
    for evidence in &block.evidence {
        notices.push(Notice::new(
            vec![event("tm", "event", "NewEvidence")],
            &data(
                "NewEvidence",
                &json!({"evidence": json::evidence(evidence), "height": height}),
            ),
        )?);
    }
    let results = block.transactions.iter().zip(&response.tx_results);
    for (index, (transaction, result)) in results.enumerate() {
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
        notices.push(Notice::new(events, &data("Tx", &value))?);
    }
    if let Some(validators) = validators {
        notices.push(Notice::new(
            vec![event("tm", "event", "ValidatorSetUpdate")],
            &data("ValidatorSetUpdates", validators),
        )?);
    }
    Ok(notices)
}

/// Adds each block to the index and tells the subscribers of it.
#[derive(Clone)]
pub(crate) struct Announcer {
    pub(crate) store: Store,
    pub(crate) index: Index,
    pub(crate) bls: Arc<dyn SignatureScheme>,
    pub(crate) subscribers: broadcast::Sender<Arc<Notice>>,
    /// The last height when the server started. Subscribers hear only of later ones.
    pub(crate) start: i64,
}

/// How long to wait before trying again after a failure.
const PAUSE: Duration = Duration::from_secs(5);

/// Waits before another try. Gives `false` when the node is gone.
async fn rest(height: &mut watch::Receiver<i64>) -> bool {
    let is_gone = async { while height.changed().await.is_ok() {} };
    timeout(PAUSE, is_gone).await.is_err()
}

type Decided = (Arc<Block>, ResponseProcessProposal);

impl Announcer {
    fn block(&self, height: i64) -> io::Result<Option<Decided>> {
        let block = self.store.block(height)?;
        Ok(block
            .map(|(block, _)| block)
            .zip(self.store.response(height)?))
    }

    fn announce(&self, height: i64) -> io::Result<()> {
        let Some((block, response)) = self.block(height)? else {
            return Ok(());
        };
        self.index
            .add_next(height, &block.transactions, &response)?;
        if height <= self.start || self.subscribers.receiver_count() == 0 {
            return Ok(());
        }
        let validators = self.store.validators(self.bls.as_ref(), height + 1)?;
        let validators = validators.as_ref().map(json::validator_update);
        for notice in notices(&block, &response, validators.as_ref())? {
            // Nobody may be left to hear it.
            let _ = self.subscribers.send(Arc::new(notice));
        }
        Ok(())
    }

    fn catch_up(&self, height: i64) -> io::Result<()> {
        let Some((first, _)) = self.store.range()? else {
            return Ok(());
        };
        let last = match self.index.last()? {
            Some(last) => last,
            None => {
                // The blocks there are already come later, so that new ones need not wait.
                let last = self.start.max(first - 1);
                self.index.begin(first, last)?;
                last
            }
        };
        for height in (last + 1).max(first)..=height {
            self.announce(height)?;
        }
        Ok(())
    }

    /// Follows the chain until the node is gone. This blocks.
    pub(crate) fn run(&self, runtime: &Handle, mut height: watch::Receiver<i64>) {
        loop {
            let last = *height.borrow_and_update();
            if let Err(error) = self.catch_up(last) {
                error!(%error, "cannot index a block, trying again");
                if !runtime.block_on(rest(&mut height)) {
                    return;
                }
                continue;
            }
            if runtime.block_on(height.changed()).is_err() {
                return;
            }
        }
    }

    /// Adds the first block that is missing behind the last one. Gives `false` when there is none.
    fn fill(&self) -> io::Result<bool> {
        let Some((height, last)) = self.index.gap()? else {
            return Ok(false);
        };
        match self.block(height)? {
            Some((block, response)) => {
                self.index
                    .add_older(height, last, &block.transactions, &response)?;
            }
            None => self.index.skip_older(height, last)?,
        }
        Ok(true)
    }

    /// Adds the blocks from before the index. This blocks until all are there or the node is gone.
    pub(crate) fn run_older(&self, runtime: &Handle, mut height: watch::Receiver<i64>) {
        while height.has_changed().is_ok() {
            // The index begins with the first block that comes, and its gap with it.
            let has_begun = self.index.last().map(|last| last.is_some());
            match (has_begun, self.fill()) {
                (Ok(_), Ok(true)) => continue,
                (Ok(true), Ok(false)) => return,
                (Ok(false), Ok(false)) => {}
                (Err(error), _) | (_, Err(error)) => {
                    error!(%error, "cannot index an older block, trying again");
                }
            }
            if !runtime.block_on(rest(&mut height)) {
                return;
            }
        }
    }
}
