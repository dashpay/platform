//! What subscribers hear of each decided block, and of the rounds that lead to it.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use platform_consensus::machine::{EventKind, Output, Step};
use platform_consensus::proto::abci::{Event, EventAttribute, ResponseProcessProposal};
use platform_consensus::{Block, SignatureScheme};
use platform_consensus_node::{News, Store};
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::runtime::Handle;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use tracing::{error, warn};

use crate::calls::Decided;
use crate::event_log::EventLog;
use crate::index::Index;
use crate::json;

/// Something that happened, and the events that queries pick it by.
pub(crate) struct Notice {
    pub(crate) name: &'static str,
    pub(crate) events: Vec<Event>,
    /// The events and the data as subscribers get them, written once for all.
    pub(crate) text: Box<RawValue>,
    pub(crate) data: Box<RawValue>,
    /// The event of a block's height, which only the event log knows.
    pub(crate) height: Option<Event>,
}

impl Notice {
    fn new(
        name: &'static str,
        kind: &str,
        value: &Value,
        of_app: &[Event],
        more: &[Event],
    ) -> io::Result<Self> {
        let events = [of_app, &[event("tm", "event", name)], more].concat();
        let data = json!({"type": format!("tendermint/event/{kind}"), "value": value});
        Ok(Self {
            name,
            height: None,
            text: to_raw_value(&json::events(&events))?,
            data: to_raw_value(&data)?,
            events,
        })
    }
}

/// Something with only a name and data.
#[cfg(test)]
pub(crate) fn named_notice(name: &'static str, value: &Value) -> Notice {
    Notice::new(name, name, value, &[], &[]).expect("it can be written")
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

/// What to tell of a block, in Tenderdash's order.
fn notices(
    block: &Block,
    response: &ResponseProcessProposal,
    validators: Option<&Value>,
) -> io::Result<Vec<Notice>> {
    let height = block.height().to_string();
    let mut notices = vec![
        Notice::new(
            "NewBlock",
            "NewBlock",
            &json!({
                "block": json::block(block),
                "block_id": json::block_id(&block.id),
                "result_finalize_block": json::response(response),
            }),
            &response.events,
            &[],
        )?,
        Notice::new(
            "NewBlockHeader",
            "NewBlockHeader",
            &json!({
                "header": json::header(&block.header),
                "num_txs": block.transactions.len().to_string(),
                "result_process_proposal": json::response(response),
            }),
            &response.events,
            &[],
        )?,
    ];
    for notice in &mut notices {
        notice.height = Some(event("block", "height", &height));
    }
    for evidence in &block.evidence {
        notices.push(Notice::new(
            "NewEvidence",
            "NewEvidence",
            &json!({"evidence": json::evidence(evidence), "height": height}),
            &[],
            &[],
        )?);
    }
    let results = block.transactions.iter().zip(&response.tx_results);
    for (index, (transaction, result)) in results.enumerate() {
        let mut value = json!({
            "height": block.height(),
            "tx": json::base64(transaction),
            "result": json::result(result),
        });
        if index > 0 {
            value["index"] = index.into();
        }
        let own = [
            event("tx", "hash", &json::hex(&Sha256::digest(transaction))),
            event("tx", "height", &height),
        ];
        notices.push(Notice::new("Tx", "Tx", &value, &result.events, &own)?);
    }
    if let Some(validators) = validators {
        notices.push(Notice::new(
            "ValidatorSetUpdate",
            "ValidatorSetUpdates",
            validators,
            &[],
            &[],
        )?);
    }
    Ok(notices)
}

/// What to tell of a step of the state machine, or of something else in the node.
fn news_notices(news: &News) -> io::Result<Vec<Notice>> {
    let notice = |name, kind: &str, value: &Value| Notice::new(name, kind, value, &[], &[]);
    let sync = |is_complete: bool, height: i64| json!({"complete": is_complete, "height": height.to_string()});
    let notice = match news {
        News::Step(outputs) => {
            return outputs
                .iter()
                .filter_map(|output| {
                    let (name, kind, value) = output_event(output)?;
                    Some(notice(name, kind, &value))
                })
                .collect();
        }
        News::Evidence(evidence) => {
            let height = evidence.vote_a.as_ref().map_or(0, |vote| vote.height);
            let value = json!({"evidence": json::evidence(evidence), "height": height.to_string()});
            notice("EvidenceValidated", "EvidenceValidated", &value)?
        }
        News::BlockSeed { seed, .. } => {
            let seed = json!({
                "height": seed.height.to_string(),
                "signature": hex::encode_upper(seed.signature),
            });
            notice("BlockSeed", "BlockSeed", &json!({ "seed": seed }))?
        }
        News::BlockSync {
            is_complete,
            height,
        } => notice(
            "BlockSyncStatus",
            "FastSyncStatus",
            &sync(*is_complete, *height),
        )?,
        News::StateSync {
            is_complete,
            height,
        } => notice(
            "StateSyncStatus",
            "StateSyncStatus",
            &sync(*is_complete, *height),
        )?,
    };
    Ok(vec![notice])
}

/// The name, the type and the data of the event that an output is, for those that are one.
fn output_event(output: &Output) -> Option<(&'static str, &'static str, Value)> {
    let place = |height: &i64, round: &i32, step: &Step| json!({"height": height.to_string(), "round": round, "step": step.name()});
    Some(match output {
        Output::NewRoundStep {
            height,
            round,
            step,
            ..
        } => ("NewRoundStep", "RoundState", place(height, round, step)),
        Output::NewValidBlock {
            height,
            round,
            step,
            is_event: true,
            ..
        } => ("ValidBlock", "RoundState", place(height, round, step)),
        Output::HasVote(vote) => {
            let vote = json::vote(Some(&vote.to_proto()));
            ("Vote", "Vote", json!({"Vote": vote}))
        }
        Output::HasCommit(commit) => ("Commit", "Commit", json!({"Commit": json::commit(commit)})),
        Output::Event(event) => {
            let name = event.kind.name();
            let mut value = place(&event.height, &event.round, &event.step);
            let kind = match &event.kind {
                EventKind::NewRound { pro_tx_hash, index } => {
                    value["proposer"] = json::proposer(pro_tx_hash, *index);
                    name
                }
                EventKind::CompleteProposal(block_id) => {
                    value["block_id"] = json::block_id(block_id);
                    name
                }
                _ => "RoundState",
            };
            (name, kind, value)
        }
        _ => return None,
    })
}

/// Those who hear of what happens: the subscribers, and the event log if there is one.
#[derive(Clone)]
pub(crate) struct Listeners {
    pub(crate) subscribers: broadcast::Sender<Arc<Notice>>,
    pub(crate) log: Option<Arc<EventLog>>,
}

impl Listeners {
    fn are_there(&self) -> bool {
        self.log.is_some() || self.subscribers.receiver_count() > 0
    }

    fn tell(&self, notice: Notice) {
        let notice = Arc::new(notice);
        if let Some(log) = &self.log {
            log.add(notice.clone());
        }
        // Nobody may be left to hear it.
        let _ = self.subscribers.send(notice);
    }

    /// Passes on what the node tells until it is gone.
    pub(crate) async fn follow(self, mut news: broadcast::Receiver<News>) {
        loop {
            let news = match news.recv().await {
                Ok(news) if self.are_there() => news,
                Ok(_) => continue,
                Err(RecvError::Lagged(count)) => {
                    warn!(count, "subscribers miss some events of the rounds");
                    continue;
                }
                Err(RecvError::Closed) => return,
            };
            match news_notices(&news) {
                Ok(notices) => notices.into_iter().for_each(|notice| self.tell(notice)),
                Err(error) => warn!(%error, "cannot tell of what happened"),
            }
        }
    }
}

/// Adds each block to the index and tells the subscribers of it.
#[derive(Clone)]
pub(crate) struct Announcer {
    pub(crate) store: Store,
    pub(crate) index: Index,
    pub(crate) bls: Arc<dyn SignatureScheme>,
    pub(crate) listeners: Listeners,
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

impl Announcer {
    fn announce(&self, height: i64) -> io::Result<()> {
        let Some(decided) = Decided::read(&self.store, height)? else {
            return Ok(());
        };
        self.index
            .add_next(height, decided.transactions(), &decided.response)?;
        let Some(block) = decided
            .block
            .filter(|_| height > self.start && self.listeners.are_there())
        else {
            return Ok(());
        };
        let validators = self.store.validators(self.bls.as_ref(), height + 1)?;
        let validators = validators.as_ref().map(json::validator_update);
        for notice in notices(&block, &decided.response, validators.as_ref())? {
            self.listeners.tell(notice);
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
        match Decided::read(&self.store, height)? {
            Some(decided) => {
                self.index
                    .add_older(height, last, decided.transactions(), &decided.response)?;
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
