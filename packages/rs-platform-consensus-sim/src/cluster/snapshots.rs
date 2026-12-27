//! The snapshots of the simulated application: one every few heights, in three chunks.

use std::sync::{Arc, Mutex};

use platform_consensus::proto::abci::{
    response_apply_snapshot_chunk::Result as ChunkResult,
    response_offer_snapshot::Result as OfferResult, RequestApplySnapshotChunk,
    RequestOfferSnapshot, ResponseApplySnapshotChunk, ResponseOfferSnapshot, Snapshot,
};
use platform_consensus::KnownQuorum;
use platform_consensus_node::{QuorumSource, SnapshotSource};
use sha2::{Digest, Sha256};

use super::parts::{lock, AppDisk};
use crate::world::World;

const EVERY: i64 = 3;
const VERSION: u32 = 1;
const FIRST_HALF: &[u8] = b"first half";
const SECOND_HALF: &[u8] = b"second half";

fn name(height: i64, app_hash: &[u8]) -> Vec<u8> {
    Sha256::digest([height.to_be_bytes().as_slice(), app_hash].concat()).to_vec()
}

/// Gives the snapshots of an application to others.
pub(super) struct Snapshots {
    pub(super) disk: Arc<Mutex<AppDisk>>,
    /// Whether what it gives is wrong.
    pub(super) lies: bool,
}

impl SnapshotSource for Snapshots {
    fn snapshots(&self) -> Result<Vec<Snapshot>, String> {
        let disk = lock(&self.disk);
        let some = disk.past.iter().filter(|(height, ..)| *height % EVERY == 0);
        Ok(some
            .map(|(height, app_hash, needs_seed)| Snapshot {
                height: height.unsigned_abs(),
                version: VERSION,
                hash: name(*height, app_hash),
                metadata: vec![u8::from(*needs_seed)],
            })
            .collect())
    }

    fn chunk(&self, height: u64, version: u32, id: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let disk = lock(&self.disk);
        let found = disk
            .past
            .iter()
            .find(|(past, ..)| past.unsigned_abs() == height && version == VERSION);
        let Some((height, app_hash, _)) = found else {
            return Ok(None);
        };
        let (first, second) = app_hash.split_at(app_hash.len() / 2);
        Ok(match id {
            FIRST_HALF if self.lies => Some(vec![0; first.len()]),
            FIRST_HALF => Some(first.to_vec()),
            SECOND_HALF => Some(second.to_vec()),
            id if id == name(*height, app_hash) => Some(b"in halves".to_vec()),
            _ => None,
        })
    }
}

/// A snapshot that is being restored.
#[derive(Debug, Clone, Default)]
pub struct Restoring {
    height: i64,
    app_hash: Vec<u8>,
    needs_seed: bool,
    has_first: bool,
    has_second: bool,
}

/// Looks at a snapshot that is offered.
pub(super) fn offer(disk: &mut AppDisk, request: &RequestOfferSnapshot) -> ResponseOfferSnapshot {
    let snapshot = request.snapshot.clone().unwrap_or_default();
    let height = i64::try_from(snapshot.height).unwrap_or_default();
    let result = if snapshot.version != VERSION {
        OfferResult::RejectFormat
    } else if snapshot.hash != name(height, &request.app_hash) {
        OfferResult::Reject
    } else {
        disk.restoring = Some(Restoring {
            height,
            app_hash: request.app_hash.clone(),
            needs_seed: snapshot.metadata == [1],
            ..Restoring::default()
        });
        OfferResult::Accept
    };
    ResponseOfferSnapshot {
        result: result.into(),
    }
}

/// Takes in a chunk.
pub(super) fn apply(
    disk: &mut AppDisk,
    request: &RequestApplySnapshotChunk,
) -> ResponseApplySnapshotChunk {
    let answer = |result: ChunkResult| ResponseApplySnapshotChunk {
        result: result.into(),
        ..ResponseApplySnapshotChunk::default()
    };
    let Some(restoring) = &mut disk.restoring else {
        return answer(ChunkResult::Abort);
    };
    let (first, second) = restoring.app_hash.split_at(restoring.app_hash.len() / 2);
    let expected = match request.chunk_id.as_slice() {
        FIRST_HALF => first,
        SECOND_HALF => second,
        _ => {
            return ResponseApplySnapshotChunk {
                next_chunks: vec![FIRST_HALF.to_vec(), SECOND_HALF.to_vec()],
                ..answer(ChunkResult::Accept)
            }
        }
    };
    if request.chunk != expected {
        return ResponseApplySnapshotChunk {
            refetch_chunks: vec![request.chunk_id.clone()],
            reject_senders: vec![request.sender.clone()],
            ..answer(ChunkResult::Accept)
        };
    }
    restoring.has_first |= request.chunk_id == FIRST_HALF;
    restoring.has_second |= request.chunk_id == SECOND_HALF;
    if !(restoring.has_first && restoring.has_second) {
        return answer(ChunkResult::Accept);
    }
    let Restoring {
        height,
        app_hash,
        needs_seed,
        ..
    } = std::mem::take(restoring);
    disk.restoring = None;
    disk.commit(height, app_hash, needs_seed);
    answer(ChunkResult::CompleteSnapshot)
}

/// Dash Core, as far as it knows quorums.
pub(super) struct Quorums(pub(super) Arc<Mutex<World>>);

impl QuorumSource for Quorums {
    fn quorum(
        &self,
        quorum_type: u8,
        quorum_hash: &[u8; 32],
    ) -> Result<Option<KnownQuorum>, String> {
        let world = lock(&self.0);
        let quorum = world
            .quorum_with(quorum_hash)
            .filter(|quorum| quorum.set.quorum_type == quorum_type);
        Ok(quorum.map(|quorum| KnownQuorum {
            quorum_type,
            quorum_hash: *quorum_hash,
            threshold_public_key: quorum.set.threshold_public_key.clone(),
            members: quorum
                .set
                .validators
                .iter()
                .map(|member| (member.pro_tx_hash, member.public_key.clone()))
                .collect(),
        }))
    }
}
