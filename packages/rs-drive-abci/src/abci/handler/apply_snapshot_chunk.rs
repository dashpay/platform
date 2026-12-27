use crate::abci::app::StateSyncApplication;
use crate::abci::AbciError;
use crate::error::Error;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::snapshot::{
    check_chunk_envelope, clear_restore_sentinel_best_effort, pack_nested_chunk_ids,
    unpack_nested_chunk_ids, wipe_drive_for_restore, ChunkEnvelopeFault,
    MAX_STATE_SYNC_CHUNK_ID_SIZE, MAX_STATE_SYNC_CHUNK_OPS, MAX_STATE_SYNC_CHUNK_SIZE,
    STATE_SYNC_CHUNK_IDS_PER_REQUEST,
};
use crate::rpc::core::CoreRPCLike;
use std::sync::atomic::Ordering;
use tenderdash_abci::proto::abci as proto;
use tenderdash_abci::proto::abci::response_apply_snapshot_chunk;

fn split_chunk_ids(chunk_ids: Vec<Vec<u8>>) -> Result<Vec<Vec<u8>>, Error> {
    let mut global_ids = Vec::new();
    for packed in chunk_ids {
        let ids = if packed.len() == 32 {
            vec![packed]
        } else {
            match unpack_nested_chunk_ids(&packed) {
                Ok(ids) if ids.iter().all(|id| id.len() == 32 || id.len() >= 35) => ids,
                _ => vec![packed],
            }
        };
        for global_id in ids {
            if global_id.len() == 32 {
                global_ids.push(global_id);
                continue;
            }
            if global_id.len() < 35 {
                return Err(AbciError::StateSyncInternalError(
                    "invalid global chunk id".to_string(),
                )
                .into());
            }
            let root_key_len = u16::from_be_bytes([global_id[32], global_id[33]]) as usize;
            let nested_offset = 35usize.checked_add(root_key_len).ok_or_else(|| {
                AbciError::StateSyncInternalError("invalid global chunk id".to_string())
            })?;
            if global_id.len() < nested_offset {
                return Err(AbciError::StateSyncInternalError(
                    "invalid global chunk id".to_string(),
                )
                .into());
            }
            let local_ids = unpack_nested_chunk_ids(&global_id[nested_offset..]).map_err(|e| {
                AbciError::StateSyncInternalError(format!("invalid local chunk ids: {e}"))
            })?;
            if local_ids.is_empty() {
                global_ids.push(global_id);
                continue;
            }
            for local_group in local_ids.chunks(STATE_SYNC_CHUNK_IDS_PER_REQUEST) {
                let mut split = global_id[..nested_offset].to_vec();
                split.extend(pack_nested_chunk_ids(local_group).map_err(|e| {
                    AbciError::StateSyncInternalError(format!(
                        "unable to pack local chunk ids: {e}"
                    ))
                })?);
                global_ids.push(split);
            }
        }
    }

    let mut result = Vec::new();
    for group in global_ids.chunks(STATE_SYNC_CHUNK_IDS_PER_REQUEST) {
        result.push(pack_nested_chunk_ids(group).map_err(|e| {
            AbciError::StateSyncInternalError(format!("unable to pack global chunk ids: {e}"))
        })?);
    }
    Ok(result)
}

/// Applies one chunk of a state sync snapshot to the grovedb sync session.
///
/// A chunk grovedb rejects does not kill the whole transfer: the sender is banned and
/// Tenderdash is asked to restart the snapshot (grovedb invalidates the session on a
/// failed chunk, so the restore starts over from a fresh session on the re-offer). When
/// the last chunk lands, the session is committed, grovedb is verified against the
/// target app hash, and the platform state is reconstructed from the reduced platform
/// state contained in the restored snapshot.
pub fn apply_snapshot_chunk<'a, 'db: 'a, A, C>(
    app: &'a A,
    request: proto::RequestApplySnapshotChunk,
) -> Result<proto::ResponseApplySnapshotChunk, Error>
where
    A: StateSyncApplication<'db, C> + 'db,
    C: CoreRPCLike + 'db,
{
    tracing::trace!(
        chunk_id = hex::encode(&request.chunk_id),
        chunk_len = request.chunk.len(),
        "[state_sync] api apply_snapshot_chunk",
    );

    let mut session_write_guard = app.snapshot_fetching_session().write().map_err(|_| {
        AbciError::StateSyncInternalError(
            "apply_snapshot_chunk unable to lock session (poisoned)".to_string(),
        )
    })?;

    // The version the SNAPSHOT was produced at, pinned when the offer was accepted. Using
    // `self.state`'s version here would be wrong: a state-syncing node has no saved state,
    // so it is still on the initial protocol version and would decode, verify and hash the
    // restored trees under a different (older) grovedb table than the one that generated
    // the chunks.
    let platform_version = session_write_guard
        .as_ref()
        .ok_or(AbciError::StateSyncBadRequest(
            "apply_snapshot_chunk no state sync session in progress".to_string(),
        ))?
        .platform_version;
    let grove_version = &platform_version.drive.grove_version;

    {
        let session = session_write_guard
            .as_mut()
            .expect("session presence was just checked");

        let reject_senders = if request.sender.is_empty() {
            vec![]
        } else {
            vec![request.sender.clone()]
        };

        // Cap peer-supplied sizes before anything decodes them (issue #3773).
        //
        // These are TRANSFER faults, not reasons to abort state sync: an application
        // error here would reach Tenderdash as an ABCI exception, killing the whole
        // restore and leaving the node on the wiped database the offer created (with the
        // restore sentinel still set). Both caps are therefore answered with a
        // recoverable response; they run before grovedb sees the chunk, so unlike a
        // chunk grovedb rejects (below) they leave the session usable.
        if request.chunk.len() > MAX_STATE_SYNC_CHUNK_SIZE {
            // Oversized chunk DATA: the chunk id itself is still fine, so ban the sender
            // and have Tenderdash refetch exactly this chunk from someone else.
            tracing::warn!(
                chunk_id = hex::encode(&request.chunk_id),
                sender = request.sender,
                chunk_len = request.chunk.len(),
                limit = MAX_STATE_SYNC_CHUNK_SIZE,
                "[state_sync] apply_snapshot_chunk oversized chunk, rejecting the sender and requesting refetch",
            );
            return Ok(proto::ResponseApplySnapshotChunk {
                result: response_apply_snapshot_chunk::Result::Retry.into(),
                refetch_chunks: vec![request.chunk_id],
                reject_senders,
                next_chunks: vec![],
            });
        }
        if request.chunk_id.len() > MAX_STATE_SYNC_CHUNK_ID_SIZE {
            // An oversized chunk id is intrinsically invalid — refetching it would ask for
            // the same impossible id again — so restart the snapshot instead.
            tracing::warn!(
                chunk_id_len = request.chunk_id.len(),
                sender = request.sender,
                limit = MAX_STATE_SYNC_CHUNK_ID_SIZE,
                "[state_sync] apply_snapshot_chunk oversized chunk id, requesting snapshot restart",
            );
            return Ok(proto::ResponseApplySnapshotChunk {
                result: response_apply_snapshot_chunk::Result::RetrySnapshot.into(),
                refetch_chunks: vec![],
                reject_senders,
                next_chunks: vec![],
            });
        }

        // The byte cap above bounds neither what grovedb allocates while it takes the
        // payload apart nor what it decodes: it collects every declared section, and every
        // proof operation of a local chunk, before it counts them. So the response is
        // checked against the chunk id it answers first, in place. Nothing has reached the
        // session yet, so it stays usable.
        match check_chunk_envelope(&request.chunk_id, &request.chunk, &session.app_hash) {
            Ok(()) => {}
            Err(ChunkEnvelopeFault::UnreadableChunkId) => {
                // No response to this id can be applied, so refetching it is pointless.
                tracing::warn!(
                    chunk_id = hex::encode(&request.chunk_id),
                    sender = request.sender,
                    "[state_sync] apply_snapshot_chunk unreadable chunk id, requesting snapshot restart",
                );
                return Ok(proto::ResponseApplySnapshotChunk {
                    result: response_apply_snapshot_chunk::Result::RetrySnapshot.into(),
                    refetch_chunks: vec![],
                    reject_senders,
                    next_chunks: vec![],
                });
            }
            Err(fault) => {
                // The sender's fault: ban it and refetch this chunk elsewhere.
                tracing::warn!(
                    chunk_id = hex::encode(&request.chunk_id),
                    sender = request.sender,
                    ?fault,
                    operation_limit = MAX_STATE_SYNC_CHUNK_OPS,
                    "[state_sync] apply_snapshot_chunk response does not fit its request, rejecting the sender and requesting refetch",
                );
                return Ok(proto::ResponseApplySnapshotChunk {
                    result: response_apply_snapshot_chunk::Result::Retry.into(),
                    refetch_chunks: vec![request.chunk_id],
                    reject_senders,
                    next_chunks: vec![],
                });
            }
        }

        let wire_version = session.wire_version;
        let next_chunk_ids = match session.state_sync_info.apply_chunk(
            &request.chunk_id,
            &request.chunk,
            wire_version,
            grove_version,
        ) {
            Ok(next_chunk_ids) => next_chunk_ids,
            Err(e) => {
                // A chunk grovedb cannot apply (corrupted or tampered data) permanently
                // invalidates the grovedb session: every later `apply_chunk` and the
                // final commit refuse, and grovedb does not expose whether a given error
                // poisoned the session or was caught before any write. The transfer is
                // still recoverable — ban the sender and ask Tenderdash to restart the
                // snapshot (a re-offer, which `offer_snapshot` answers by wiping and
                // opening a fresh session) rather than refetch a chunk this session can
                // no longer accept.
                tracing::warn!(
                    chunk_id = hex::encode(&request.chunk_id),
                    sender = request.sender,
                    error = ?e,
                    "[state_sync] apply_snapshot_chunk rejected a chunk, requesting snapshot restart",
                );
                return Ok(proto::ResponseApplySnapshotChunk {
                    result: response_apply_snapshot_chunk::Result::RetrySnapshot.into(),
                    refetch_chunks: vec![],
                    reject_senders,
                    next_chunks: vec![],
                });
            }
        };

        let next_chunk_ids = split_chunk_ids(next_chunk_ids)?;

        if !session.state_sync_info.is_sync_completed() {
            return Ok(proto::ResponseApplySnapshotChunk {
                result: response_apply_snapshot_chunk::Result::Accept.into(),
                refetch_chunks: vec![],
                reject_senders: vec![],
                next_chunks: next_chunk_ids,
            });
        }

        if !next_chunk_ids.is_empty() {
            return Err(AbciError::StateSyncInternalError(
                "apply_snapshot_chunk session is completed but next_chunk_ids is not empty"
                    .to_string(),
            )
            .into());
        }
    }

    // The transfer is complete: consume the session and commit it
    let session = session_write_guard
        .take()
        .expect("session presence was just checked");

    // grovedb only makes the session durable once its own root-hash check passes, so a
    // failure here leaves nothing committed — but the database is still WIPED from the
    // offer, so the node cannot be left as it is. Route it through the same recovery path
    // as every later failure, which also keeps Tenderdash's snapshot ladder moving instead
    // of aborting state sync with an exception.
    if let Err(e) = app
        .platform()
        .drive
        .grove
        .commit_session(session.state_sync_info, grove_version)
    {
        return reject_restored_snapshot(app, &format!("unable to commit the session: {}", e));
    }

    tracing::debug!("[state_sync] transfer complete, verifying grovedb");

    // From here on the session is COMMITTED: grovedb durably holds the restored state
    // while the platform state still describes the node from before the sync. Every
    // failure below must therefore go through `reject_restored_snapshot`, which puts the
    // node back to an empty, self-consistent slate and asks Tenderdash for another
    // snapshot. Returning an error instead would leave the node holding a database its
    // platform state knows nothing about, and the `info` handler panics on exactly that
    // mismatch — a crash loop that no restart can clear.
    let incorrect_hashes =
        match app
            .platform()
            .drive
            .grove
            .verify_grovedb(None, true, false, grove_version)
        {
            Ok(incorrect_hashes) => incorrect_hashes,
            Err(e) => {
                return reject_restored_snapshot(
                    app,
                    &format!("unable to verify the restored grovedb: {}", e),
                );
            }
        };
    if !incorrect_hashes.is_empty() {
        let paths: Vec<String> = incorrect_hashes
            .keys()
            .take(5)
            .map(|path| path.iter().map(hex::encode).collect::<Vec<_>>().join("/"))
            .collect();
        return reject_restored_snapshot(
            app,
            &format!(
                "grovedb verification failed with {} incorrect hashes, first paths: [{}]",
                incorrect_hashes.len(),
                paths.join(", ")
            ),
        );
    }

    let drive_app_hash = match app
        .platform()
        .drive
        .grove
        .root_hash(None, grove_version)
        .unwrap()
    {
        Ok(drive_app_hash) => drive_app_hash,
        Err(e) => {
            return reject_restored_snapshot(
                app,
                &format!("unable to get the restored app hash: {}", e),
            );
        }
    };

    if drive_app_hash != session.app_hash {
        tracing::error!(
            state_sync_app_hash = hex::encode(session.app_hash),
            drive_app_hash = hex::encode(drive_app_hash),
            "[state_sync] restored grovedb root hash does not match the snapshot app hash",
        );
        return reject_restored_snapshot(
            app,
            &format!(
                "grovedb verification failed with incorrect app hash: {}",
                hex::encode(drive_app_hash)
            ),
        );
    }

    // Rebuild the in-memory platform state from the reduced platform state contained in
    // the restored snapshot. The database root hash was verified immediately before this
    // step, so publishing the reconstructed state is the final fallible restore operation.
    //
    // This is also where a snapshot that holds no reduced platform state, or one whose
    // consensus parameter record is unusable, is refused. Refusing earlier would be better, but grovedb does not expose
    // the session's transaction, so the Misc tree cannot be probed before the commit —
    // see the note on `reject_restored_snapshot`.
    if let Err(e) = app
        .platform()
        .reconstruct_platform_state(&session.app_hash, platform_version)
    {
        return reject_restored_snapshot(
            app,
            &format!("unable to reconstruct the platform state: {}", e),
        );
    }

    // The query service only serves while `committed_block_height_guard` matches the
    // published state's height. A fresh node's guard is still 0 (nothing was ever
    // finalized through it), while `reconstruct_platform_state` just published the
    // state at the snapshot height — left alone, that mismatch keeps every query
    // unserviceable until the first post-restore block finalizes. Open the gate only
    // HERE, after grovedb reconstruction and aux persistence have succeeded: on any earlier failure the guard stays 0, exactly as it must
    // for a node whose restore was rejected. (A restart re-derives the guard from the
    // persisted state, so this store also matches what the next boot would compute.)
    app.platform().committed_block_height_guard.store(
        app.platform().state.load().last_committed_block_height(),
        Ordering::Relaxed,
    );

    // The database and the published state describe the same chain again, so readers may
    // come back. Every earlier return leaves the fence up: a rejected restore leaves the
    // node empty and waiting for another offer or for a genesis initialization.
    app.platform().restore_fence.lift();

    // The restore is complete and the node is self-consistent again, so the marker that
    // tells a restarting process to wipe can go. This is deliberately the LAST step, after
    // `reconstruct_platform_state` has committed the platform state to aux storage, and
    // deliberately best-effort: a successful restore must not be turned into an ABCI error
    // by a `remove_file` hiccup.
    app.platform().drive.grove.flush().map_err(|error| {
        AbciError::StateSyncInternalError(format!(
            "state sync completed but could not flush the restored database: {}",
            error
        ))
    })?;
    clear_restore_sentinel_best_effort(&app.platform().config.db_path);

    tracing::info!(
        height = session.snapshot.height,
        app_hash = hex::encode(session.app_hash),
        "state_sync completed",
    );

    Ok(proto::ResponseApplySnapshotChunk {
        result: response_apply_snapshot_chunk::Result::CompleteSnapshot.into(),
        refetch_chunks: vec![],
        reject_senders: vec![],
        next_chunks: vec![],
    })
}

/// Puts the node back to an empty, self-consistent slate after a restore that was already
/// committed to grovedb turned out to be unusable, and asks Tenderdash to try a different
/// snapshot.
///
/// Ideally an unusable snapshot would be detected BEFORE `commit_session`, by probing the
/// Misc tree through the session's still-open transaction. grovedb keeps that transaction
/// private (`MultiStateSyncSession::transaction`, no accessor), so there is no way to read
/// the restored state before it lands. Until grovedb exposes it, this is the containment:
/// undo the commit by wiping, and let Tenderdash pick another snapshot.
///
/// The restore sentinel is deliberately LEFT IN PLACE. The database is empty, but the
/// in-memory platform state may still describe the chain the offer wiped, so the node is
/// not yet provably consistent. Everything that can happen next resolves it: another
/// `offer_snapshot` re-wipes and re-marks, a successful restore clears it, an `init_chain`
/// clears it, and a restart before any of those wipes and comes up empty.
///
/// `REJECT_SNAPSHOT` rather than an error is what keeps Tenderdash walking its ladder: it
/// discards this snapshot, tries the next, and falls back to block sync when it runs out.
/// An ABCI exception here would abort state sync altogether.
fn reject_restored_snapshot<'a, 'db: 'a, A, C>(
    app: &'a A,
    reason: &str,
) -> Result<proto::ResponseApplySnapshotChunk, Error>
where
    A: StateSyncApplication<'db, C> + 'db,
    C: CoreRPCLike + 'db,
{
    tracing::error!(
        reason,
        "[state_sync] restored snapshot is unusable, wiping and asking for another one",
    );

    wipe_drive_for_restore(&app.platform().drive).map_err(|e| {
        AbciError::StateSyncInternalError(format!(
            "apply_snapshot_chunk unable to wipe after rejecting a snapshot ({}): {}",
            reason, e
        ))
    })?;
    app.platform().reset_state_after_wipe()?;

    Ok(proto::ResponseApplySnapshotChunk {
        result: response_apply_snapshot_chunk::Result::RejectSnapshot.into(),
        refetch_chunks: vec![],
        reject_senders: vec![],
        next_chunks: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abci::app::FullAbciApplication;
    use crate::abci::handler::offer_snapshot;
    use crate::platform_types::snapshot::{
        encode_snapshot_metadata, pack_nested_chunk_ids, unpack_nested_chunk_ids,
    };
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::version::v17::PROTOCOL_VERSION_17;
    use tenderdash_abci::proto::abci::response_offer_snapshot;

    #[test]
    fn split_chunk_ids_accepts_raw_follow_up_global_ids() {
        let mut global = vec![0u8; 35];
        global.extend(pack_nested_chunk_ids(&[vec![1]]).expect("pack local id"));
        let split = split_chunk_ids(vec![global]).expect("split raw global id");
        assert_eq!(split.len(), 1);
        let ids = unpack_nested_chunk_ids(&split[0]).expect("unpack global batch");
        assert_eq!(ids.len(), 1);
    }

    #[test]
    fn apply_snapshot_chunk_without_session_is_rejected() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let app = FullAbciApplication::new(&platform);

        assert!(apply_snapshot_chunk(
            &app,
            proto::RequestApplySnapshotChunk {
                chunk_id: vec![1u8; 32],
                chunk: vec![],
                sender: String::new(),
            },
        )
        .is_err());
    }

    fn offer_a_snapshot(app: &FullAbciApplication<crate::rpc::core::MockCoreRPCLike>) -> Vec<u8> {
        let target_app_hash = vec![7u8; 32];
        offer_snapshot(
            app,
            proto::RequestOfferSnapshot {
                snapshot: Some(proto::Snapshot {
                    height: 100,
                    version: 1,
                    hash: target_app_hash.clone(),
                    metadata: encode_snapshot_metadata(PROTOCOL_VERSION_17),
                }),
                app_hash: target_app_hash.clone(),
            },
        )
        .expect("should accept offer");
        target_app_hash
    }

    /// An oversized chunk or chunk id is a recoverable transfer fault, not a reason to
    /// abort state sync with an ABCI exception: the session must survive and Tenderdash
    /// must be given a way forward.
    #[test]
    fn apply_snapshot_chunk_caps_sizes_without_aborting_the_transfer() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let app = FullAbciApplication::new(&platform);
        let target_app_hash = offer_a_snapshot(&app);

        // Oversized chunk data: ban the sender and refetch exactly this chunk
        let response = apply_snapshot_chunk(
            &app,
            proto::RequestApplySnapshotChunk {
                chunk_id: target_app_hash.clone(),
                chunk: vec![0u8; MAX_STATE_SYNC_CHUNK_SIZE + 1],
                sender: "fat-peer".to_string(),
            },
        )
        .expect("an oversized chunk must not abort the ABCI request");
        assert_eq!(
            response.result,
            i32::from(response_apply_snapshot_chunk::Result::Retry)
        );
        assert_eq!(response.refetch_chunks, vec![target_app_hash]);
        assert_eq!(response.reject_senders, vec!["fat-peer".to_string()]);
        assert!(
            app.snapshot_fetching_session.read().unwrap().is_some(),
            "the session must survive an oversized chunk"
        );

        // Oversized chunk id: intrinsically invalid, so restart the snapshot
        let response = apply_snapshot_chunk(
            &app,
            proto::RequestApplySnapshotChunk {
                chunk_id: vec![0u8; MAX_STATE_SYNC_CHUNK_ID_SIZE + 1],
                chunk: vec![],
                sender: "fat-peer".to_string(),
            },
        )
        .expect("an oversized chunk id must not abort the ABCI request");
        assert_eq!(
            response.result,
            i32::from(response_apply_snapshot_chunk::Result::RetrySnapshot)
        );
        assert!(response.refetch_chunks.is_empty());
        assert_eq!(response.reject_senders, vec!["fat-peer".to_string()]);
    }

    /// A chunk inside the byte cap can still decode to millions of one-byte proof
    /// operations, which grovedb would collect into memory before refusing. It must be
    /// refused before grovedb sees it, without killing the session.
    #[test]
    fn apply_snapshot_chunk_refuses_a_chunk_of_too_many_proof_operations() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let app = FullAbciApplication::new(&platform);
        let target_app_hash = offer_a_snapshot(&app);

        // One global chunk holding one local chunk of `Parent` opcodes (0x10), just over
        // the bound and far inside the byte cap.
        let ops = vec![0x10u8; MAX_STATE_SYNC_CHUNK_OPS + 1];
        let global_chunk = pack_nested_chunk_ids(&[ops]).expect("pack local chunk");
        let chunk = pack_nested_chunk_ids(&[global_chunk]).expect("pack global chunk");
        assert!(chunk.len() < MAX_STATE_SYNC_CHUNK_SIZE);

        let response = apply_snapshot_chunk(
            &app,
            proto::RequestApplySnapshotChunk {
                chunk_id: target_app_hash.clone(),
                chunk,
                sender: "op-flooder".to_string(),
            },
        )
        .expect("an op-flooding chunk must not abort the ABCI request");
        assert_eq!(
            response.result,
            i32::from(response_apply_snapshot_chunk::Result::Retry)
        );
        assert_eq!(response.refetch_chunks, vec![target_app_hash]);
        assert_eq!(response.reject_senders, vec!["op-flooder".to_string()]);
        assert!(
            app.snapshot_fetching_session.read().unwrap().is_some(),
            "the session must survive a refused chunk"
        );
    }

    /// A response that does not hold exactly the chunks the request asks for is refused
    /// before grovedb takes it apart, whatever it declares, and the session survives.
    #[test]
    fn should_refuse_a_response_that_does_not_fit_its_request_and_keep_the_session() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let app = FullAbciApplication::new(&platform);
        let target_app_hash = offer_a_snapshot(&app);

        let short_kv = vec![0x03u8, 0x00, 0xff, 0xff];
        let flood_of_short_kv_sections =
            pack_nested_chunk_ids(&[pack_nested_chunk_ids(&vec![short_kv; 100_000]).unwrap()])
                .unwrap();
        let flood_of_empty_global_chunks = pack_nested_chunk_ids(&vec![vec![]; 100_000]).unwrap();
        let not_a_packed_list = vec![0xde, 0xad, 0xbe, 0xef];

        for chunk in [
            flood_of_short_kv_sections,
            flood_of_empty_global_chunks,
            not_a_packed_list,
        ] {
            let response = apply_snapshot_chunk(
                &app,
                proto::RequestApplySnapshotChunk {
                    chunk_id: target_app_hash.clone(),
                    chunk,
                    sender: "flooder".to_string(),
                },
            )
            .expect("a response that does not fit must not abort the ABCI request");
            assert_eq!(
                response.result,
                i32::from(response_apply_snapshot_chunk::Result::Retry)
            );
            assert_eq!(response.refetch_chunks, vec![target_app_hash.clone()]);
            assert_eq!(response.reject_senders, vec!["flooder".to_string()]);
            assert!(
                app.snapshot_fetching_session.read().unwrap().is_some(),
                "the session must survive a refused response"
            );
        }
    }

    #[test]
    fn apply_snapshot_chunk_asks_for_a_snapshot_restart_on_a_bad_chunk() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let app = FullAbciApplication::new(&platform);

        let target_app_hash = offer_a_snapshot(&app);

        // Garbage bytes for the root chunk, framed as the one local chunk the request asks
        // for: grovedb rejects them and invalidates its session, so the answer is a
        // snapshot restart that bans the sender — not an ABCI exception, and not a refetch
        // this session could no longer apply.
        let garbage = pack_nested_chunk_ids(&[vec![0xde, 0xad, 0xbe, 0xef]]).expect("pack");
        let response = apply_snapshot_chunk(
            &app,
            proto::RequestApplySnapshotChunk {
                chunk_id: target_app_hash.clone(),
                chunk: pack_nested_chunk_ids(&[garbage]).expect("pack"),
                sender: "peer-1".to_string(),
            },
        )
        .expect("bad chunk should not error the session");

        assert_eq!(
            response.result,
            i32::from(response_apply_snapshot_chunk::Result::RetrySnapshot)
        );
        assert!(response.refetch_chunks.is_empty());
        assert_eq!(response.reject_senders, vec!["peer-1".to_string()]);
        assert!(
            app.snapshot_fetching_session.read().unwrap().is_some(),
            "the session stays in place until the re-offer replaces it"
        );
        assert_eq!(
            app.platform().state.load().last_committed_block_height(),
            0,
            "rejecting a restore must reset the in-memory state immediately"
        );
        assert_eq!(
            app.platform()
                .committed_block_height_guard
                .load(Ordering::Relaxed),
            0
        );

        // The re-offer Tenderdash answers with must be accepted and start over
        let response = offer_snapshot(
            &app,
            proto::RequestOfferSnapshot {
                snapshot: Some(proto::Snapshot {
                    height: 100,
                    version: 1,
                    hash: target_app_hash.clone(),
                    metadata: encode_snapshot_metadata(PROTOCOL_VERSION_17),
                }),
                app_hash: target_app_hash,
            },
        )
        .expect("re-offer after a bad chunk must not error");
        assert_eq!(
            response.result,
            i32::from(response_offer_snapshot::Result::Accept)
        );
    }
}
