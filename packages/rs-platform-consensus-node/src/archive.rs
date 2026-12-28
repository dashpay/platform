//! Gives peers what they need to start from a snapshot: snapshots, headers with their commits and
//! validators, and consensus parameters.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use platform_consensus::proto::abci::Snapshot;
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::proto::statesync::{
    ChunkRequest, ChunkResponse, LightBlockRequest, LightBlockResponse, ParamsRequest,
    ParamsResponse, SnapshotsRequest, SnapshotsResponse,
};
use platform_consensus::proto::types::{LightBlock, SignedHeader};
use platform_consensus_p2p::{Channel, Event, Letter, Peer};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::spawn_blocking;
use tracing::warn;

use crate::store::Store;

/// The channel of snapshots.
pub const SNAPSHOT_CHANNEL: u8 = 0x60;
/// The channel of the chunks of snapshots.
pub const CHUNK_CHANNEL: u8 = 0x61;
/// The channel of headers with their commits and validators.
pub const LIGHT_BLOCK_CHANNEL: u8 = 0x62;
/// The channel of consensus parameters.
pub const PARAMS_CHANNEL: u8 = 0x63;

/// How many snapshots to tell a peer about.
const MAX_SNAPSHOTS: usize = 10;
/// How many requests to work on at a time.
const MAX_REQUESTS: usize = 8;
/// How many requests of a peer to hold, with those worked on. Nodes ask for a few at a time.
const MAX_REQUESTS_OF_PEER: usize = 32;
const MAX_CHUNK_ID: usize = 1 << 16;

/// The application's snapshots, for peers.
pub trait SnapshotSource: Send + Sync {
    /// The snapshots there are.
    fn snapshots(&self) -> Result<Vec<Snapshot>, String>;
    /// A chunk of a snapshot, unless it is gone.
    fn chunk(&self, height: u64, version: u32, id: &[u8]) -> Result<Option<Vec<u8>>, String>;
}

/// An application without snapshots.
pub struct NoSnapshots;

impl SnapshotSource for NoSnapshots {
    fn snapshots(&self) -> Result<Vec<Snapshot>, String> {
        Ok(Vec::new())
    }

    fn chunk(&self, _: u64, _: u32, _: &[u8]) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
}

pub(crate) fn archive_channels() -> Vec<Channel> {
    [
        (SNAPSHOT_CHANNEL, 6, 10, 4_000_000),
        (CHUNK_CHANNEL, 4, 4, 16_000_000),
        (LIGHT_BLOCK_CHANNEL, 6, 10, 10_000_000),
        (PARAMS_CHANNEL, 3, 10, 100_000),
    ]
    .into_iter()
    .map(|(id, priority, send_capacity, max_message)| Channel {
        id,
        priority,
        send_capacity,
        max_message,
    })
    .collect()
}

/// What answers peers.
#[derive(Clone)]
pub(crate) struct Archive {
    pub(crate) store: Store,
    pub(crate) snapshots: Arc<dyn SnapshotSource>,
}

impl Archive {
    /// The header of a height with its commit and its validators, unless one of them is missing.
    pub(crate) fn light_block(&self, height: i64) -> io::Result<Option<LightBlock>> {
        let header = self.store.meta(height)?.and_then(|meta| meta.header);
        let (Some(header), Some(commit), Some(mut validators)) = (
            header,
            self.store.commit(height)?,
            self.store.stored_validators(height)?,
        ) else {
            return Ok(None);
        };
        // Tenderdash wants the proposer named, and never fills in the total.
        validators.total_voting_power = 0;
        validators.proposer = validators
            .validators
            .iter()
            .find(|validator| validator.pro_tx_hash == header.proposer_pro_tx_hash)
            .cloned();
        Ok(Some(LightBlock {
            signed_header: Some(SignedHeader {
                header: Some(header),
                commit: Some(commit.to_proto()),
            }),
            validator_set: Some(validators),
        }))
    }

    fn recent_snapshots(&self) -> Result<Vec<Snapshot>, String> {
        let (_, last) = self
            .store
            .range()
            .map_err(|error| error.to_string())?
            .unwrap_or((0, 0));
        let mut snapshots = self.snapshots.snapshots()?;
        // Whoever restores it needs the commit for the snapshot, which the next block holds, and
        // that of the next block.
        snapshots.retain(|snapshot| {
            i64::try_from(snapshot.height).is_ok_and(|height| height.saturating_add(1) < last)
        });
        snapshots.sort_unstable_by_key(|snapshot| Reverse((snapshot.height, snapshot.version)));
        snapshots.truncate(MAX_SNAPSHOTS);
        Ok(snapshots)
    }

    /// The answers to a request, with their channel. A message that is no request gives nothing.
    fn answer(&self, request: Sum) -> Result<(u8, Vec<Sum>), String> {
        let failed = |error: io::Error| error.to_string();
        Ok(match request {
            Sum::SnapshotsRequest(SnapshotsRequest {}) => {
                let snapshots = self.recent_snapshots()?.into_iter().map(|snapshot| {
                    Sum::SnapshotsResponse(SnapshotsResponse {
                        height: snapshot.height,
                        version: snapshot.version,
                        hash: snapshot.hash,
                        metadata: snapshot.metadata,
                    })
                });
                (SNAPSHOT_CHANNEL, snapshots.collect())
            }
            Sum::ChunkRequest(ChunkRequest {
                height,
                version,
                chunk_id,
            }) => {
                if chunk_id.len() > MAX_CHUNK_ID {
                    return Ok((CHUNK_CHANNEL, Vec::new()));
                }
                let chunk = self.snapshots.chunk(height, version, &chunk_id)?;
                let response = ChunkResponse {
                    height,
                    version,
                    chunk_id,
                    missing: chunk.is_none(),
                    chunk: chunk.unwrap_or_default(),
                };
                (CHUNK_CHANNEL, vec![Sum::ChunkResponse(response)])
            }
            Sum::LightBlockRequest(LightBlockRequest { height }) => {
                let light_block = match i64::try_from(height) {
                    Ok(height) => self.light_block(height).map_err(failed)?,
                    Err(_) => None,
                };
                let response = LightBlockResponse { light_block };
                (LIGHT_BLOCK_CHANNEL, vec![Sum::LightBlockResponse(response)])
            }
            Sum::ParamsRequest(ParamsRequest { height }) => {
                let params = match i64::try_from(height) {
                    Ok(height) => self.store.params(height).map_err(failed)?,
                    Err(_) => None,
                };
                // Tenderdash says nothing when it does not know them.
                let response = params.map(|params| {
                    Sum::ParamsResponse(ParamsResponse {
                        height,
                        consensus_params: Some(params.to_proto()),
                    })
                });
                (PARAMS_CHANNEL, response.into_iter().collect())
            }
            _ => (SNAPSHOT_CHANNEL, Vec::new()),
        })
    }
}

fn is_request(message: &Sum) -> bool {
    matches!(
        message,
        Sum::SnapshotsRequest(_)
            | Sum::ChunkRequest(_)
            | Sum::LightBlockRequest(_)
            | Sum::ParamsRequest(_)
    )
}

fn channel_of(request: &Sum) -> u8 {
    match request {
        Sum::ChunkRequest(_) => CHUNK_CHANNEL,
        Sum::LightBlockRequest(_) => LIGHT_BLOCK_CHANNEL,
        Sum::ParamsRequest(_) => PARAMS_CHANNEL,
        _ => SNAPSHOT_CHANNEL,
    }
}

async fn respond(archive: Archive, from: Peer, letter: Letter) {
    // The peer is gone, or does not take the answers to what it asked before.
    if !from.has_room(channel_of(&letter.body)) {
        return;
    }
    let answered = spawn_blocking(move || archive.answer(letter.body)).await;
    let (channel, answers) = match answered {
        Ok(Ok(answers)) => answers,
        Ok(Err(error)) => {
            warn!(%error, "cannot answer a peer that wants to catch up");
            return;
        }
        Err(_) => return,
    };
    let request_id = letter.request_id.unwrap_or_default();
    for answer in answers {
        // A peer that asks for more than it takes asks again.
        from.try_send(channel, Letter::response(&request_id, answer));
    }
}

/// Answers peers that start from a snapshot. What else comes goes to this node's own start, for as
/// long as that listens.
pub(crate) async fn run_archive(
    archive: Archive,
    mut events: mpsc::Receiver<Event>,
    mut own: Option<mpsc::UnboundedSender<Event>>,
) -> io::Result<()> {
    let room = Arc::new(Semaphore::new(MAX_REQUESTS));
    let mut shares: HashMap<u64, Arc<Semaphore>> = HashMap::new();
    while let Some(event) = events.recv().await {
        if let Event::Down(peer) = &event {
            shares.remove(&peer.number());
        }
        let (from, message, place) = match event {
            Event::Message {
                from,
                message,
                place,
                ..
            } if is_request(&message.body) => (from, message, place),
            event => {
                if own.as_ref().is_some_and(|own| own.send(event).is_err()) {
                    own = None;
                }
                continue;
            }
        };
        let share = shares
            .entry(from.number())
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_REQUESTS_OF_PEER)));
        let Ok(share) = share.clone().try_acquire_owned() else {
            continue;
        };
        let (archive, room) = (archive.clone(), room.clone());
        tokio::spawn(async move {
            let _held = (room.acquire_owned().await, share, place);
            respond(archive, from, *message).await;
        });
    }
    Ok(())
}
