//! ABCI state sync snapshot types.
//!
//! Snapshots are served directly from the rocksdb checkpoints Drive already creates
//! (`drive.checkpoints`, populated by `create_grovedb_checkpoint` after each qualifying
//! block is committed); there is no separate snapshot store.

mod fence;

pub use fence::{RestoreFence, RestoreFenceGuard};

use dpp::util::deserializer::ProtocolVersion;
use dpp::version::PlatformVersion;
use drive::drive::{Checkpoint, Drive};
use drive::grovedb::replication::MultiStateSyncSession;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tenderdash_abci::proto::abci;

/// Name of the marker file that records "a state sync restore is in progress".
///
/// ## Why a plain file, and not aux storage
///
/// The obvious home would be grovedb's aux column family, which is not part of the
/// provable tree. It cannot be used here: `GroveDb::wipe()` clears the aux column family
/// along with `default`, `roots` and `meta`
/// (`grovedb/storage/src/rocksdb_storage/storage.rs`, `wipe()` iterates all four). Since
/// wiping is exactly what both the offer path and the recovery path do, a sentinel living
/// in aux would be destroyed by the very operations it exists to survive, and its
/// lifetime would depend on subtle ordering between the write and the wipe.
///
/// A file next to the database has none of those problems: it is outside everything
/// grovedb touches, it survives any wipe, it costs one `stat` at startup, and an operator
/// can see it. It is deliberately NOT in the provable tree either — it is node-local
/// recovery bookkeeping and must never affect the app hash.
pub const RESTORE_IN_PROGRESS_FILE_NAME: &str = "state_sync_restore_in_progress";

/// Path of the restore sentinel for a given database directory.
pub fn restore_sentinel_path(db_path: &Path) -> PathBuf {
    db_path.join(RESTORE_IN_PROGRESS_FILE_NAME)
}

/// Records that a state sync restore has started and the database is therefore allowed to
/// be inconsistent until it finishes.
///
/// Written BEFORE the wipe, so the window in which the database has been destroyed but
/// nothing marks it as such is empty. The contents are for operators only; the code cares
/// solely about the file's presence.
pub fn write_restore_sentinel(
    db_path: &Path,
    app_hash: &[u8; 32],
    height: u64,
) -> std::io::Result<()> {
    std::fs::create_dir_all(db_path)?;
    use std::io::Write;
    let path = restore_sentinel_path(db_path);
    let mut file = std::fs::File::create(&path)?;
    file.write_all(
        format!(
            "state sync restore in progress\nheight: {}\napp_hash: {}\n",
            height,
            hex::encode(app_hash)
        )
        .as_bytes(),
    )?;
    file.sync_all()?;
    std::fs::File::open(db_path)?.sync_all()
}

/// Clears the restore sentinel at a point where the node is already self-consistent —
/// after a completed restore, or after a genesis initialization — WITHOUT being able to
/// fail the operation that got it there.
///
/// Propagating an I/O error from here would turn a fully successful restore (or a working
/// genesis) into a hard ABCI error over nothing but a `remove_file` hiccup. The cost of
/// failing to remove it is bounded and safe in the other direction: the next startup sees
/// a sentinel, wipes, and re-syncs. Loud, but never a wedge.
pub fn clear_restore_sentinel_best_effort(db_path: &Path) {
    if let Err(error) = clear_restore_sentinel(db_path) {
        tracing::error!(
            ?error,
            path = ?restore_sentinel_path(db_path),
            "[state_sync] could not clear the state sync restore sentinel; the node is \
             consistent, but the next restart will wipe and re-sync unnecessarily. Remove \
             the file by hand to avoid that.",
        );
    }
}

/// Clears the restore sentinel. Only ever called once the node is in a self-consistent
/// state: after a restore has fully completed, after startup recovery has wiped, or after
/// a genesis initialization.
pub fn clear_restore_sentinel(db_path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(restore_sentinel_path(db_path)) {
        Ok(()) => std::fs::File::open(db_path)?.sync_all(),
        // Absent is the normal case on every path that clears defensively.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Whether a restore was in progress when this node last stopped.
pub fn restore_sentinel_exists(db_path: &Path) -> bool {
    restore_sentinel_path(db_path).exists()
}

/// Drops every Drive cache that was derived from grovedb.
///
/// A wipe destroys the state these caches were built from. Left in place they would be
/// silently merged into whatever replaces it: `ProtocolVersionsCache` in particular keeps
/// a `loaded` flag, so `load_if_needed` would never re-read the new version counters and
/// the next block would write vote counts derived from the wiped chain — an immediate app
/// hash fork. Resetting the counter wholesale (rather than `clear_global_cache`) is
/// deliberate: it clears that flag too, so the cache reloads on first use. The contract
/// cache is reset rather than cleared so a query thread that read a contract from the
/// wiped database cannot put it back afterwards.
///
/// `system_data_contracts` is deliberately NOT cleared — those are compiled-in,
/// version-keyed contracts that never come from grovedb.
///
/// The checkpoint registry goes too, and it is not merely a cache: `Drive::open` populates
/// `drive.checkpoints` before any wipe can run, and `list_snapshots` serves whatever is in
/// it to peers. Left alone, a node that wiped and re-synced would keep offering snapshots
/// of the chain it just discarded. The entries are marked for deletion first so their
/// directories are removed when the last `Arc` drops, rather than leaking on disk.
pub fn reset_drive_caches_after_wipe(drive: &Drive) {
    *drive.cache.protocol_versions_counter.write() = Default::default();
    drive.cache.data_contracts.reset_for_database_replacement();
    *drive.cache.genesis_time_ms.write() = None;

    let checkpoints = drive.checkpoints.load();
    for checkpoint_info in checkpoints.values() {
        checkpoint_info.checkpoint.mark_for_deletion();
    }
    drive.checkpoints.store(Arc::new(BTreeMap::new()));
}

/// Wipes the database at `db_path` before anything reads state from it, when an
/// unfinished restore left it marked.
///
/// `Drive::open` reads the stored protocol version from aux storage and, when there is
/// one, loads the protocol version vote counters with a GroveDB path query. grovedb's
/// wipe clears its column families one after another (data, roots, aux, meta), so a
/// process killed during the wipe `offer_snapshot` runs can leave aux holding a protocol
/// version over data that is gone. `Drive::open` would then fail on the counters query at
/// every start and never reach the recovery that follows it. Wiping through a bare
/// `GroveDb` first gives `Drive::open` an empty database. The sentinel is left in place:
/// the recovery after `Drive::open` still runs, drops the checkpoint registry the open
/// loaded, and clears it.
pub fn wipe_marked_database_before_open(db_path: &Path) -> Result<bool, drive::error::Error> {
    if !restore_sentinel_exists(db_path) {
        return Ok(false);
    }
    let grove = drive::grovedb::GroveDb::open(db_path)?;
    grove.wipe()?;
    grove.flush()?;
    Ok(true)
}

/// Wipes grovedb and drops the caches derived from it, leaving the node an empty but
/// entirely self-consistent slate.
///
/// This is the single place both the offer path and the crash-recovery path go through,
/// so the two can never drift apart.
pub fn wipe_drive_for_restore(drive: &Drive) -> Result<(), drive::error::Error> {
    drive.grove.wipe()?;
    reset_drive_caches_after_wipe(drive);
    Ok(())
}

/// The grovedb state sync protocol versions this node can serve and consume.
///
/// Exactly one protocol version exists: state sync never shipped, so grovedb updates
/// its replication protocol in place and stays at version 1. This single supported-set
/// constant and the offered-snapshot validation against it exist so that any future
/// incompatible protocol change fails fast on both the serving and consuming side
/// instead of producing a corrupt restore. (`drive_abci.state_sync.protocol_version`
/// is the version stamped on snapshots this node offers.)
pub const SUPPORTED_STATE_SYNC_PROTOCOL_VERSIONS: &[u16] = &[1];

/// Maximum accepted size (in bytes) of a single snapshot chunk, enforced before any
/// grovedb decode of peer-supplied data (issue #3773).
pub const MAX_STATE_SYNC_CHUNK_SIZE: usize = 16 * 1024 * 1024;

/// Maximum accepted size (in bytes) of a chunk id, enforced before any grovedb decode
/// of peer-supplied data (issue #3773). Chunk ids are packed vectors of 32-byte subtree
/// prefixes plus short traversal instructions, so well-formed ids stay far below this.
pub const MAX_STATE_SYNC_CHUNK_ID_SIZE: usize = 64 * 1024;

/// The most proof operations a single Merk chunk may decode to, mirroring
/// `grovedb_merk::proofs::tree::MAX_PROOF_OPS` at the pinned grovedb.
///
/// grovedb's restorer refuses a chunk with more operations than this (`execute` enforces
/// `MAX_PROOF_OPS` while verifying it), so no honest chunk exceeds it. But grovedb only
/// counts after `decode_vec_ops` has collected every operation into a `Vec<Op>` and
/// `verify_chunk` has cloned it: a 16 MiB chunk of one-byte `Parent` opcodes is about 16
/// million enum slots, gigabytes of memory, before anything is refused. See
/// [`check_chunk_envelope`], which applies this bound without allocating.
pub const MAX_STATE_SYNC_CHUNK_OPS: usize = 50_000;

/// How many proof operations `bytes` decodes to, stopping at the first decoding error
/// (where `decode_vec_ops` stops too) or once the count exceeds `limit`. Decodes one
/// operation at a time and keeps none of them.
fn count_proof_ops_up_to(bytes: &[u8], limit: usize) -> usize {
    let mut count = 0usize;
    for op in drive::grovedb_query::proofs::Decoder::new(bytes) {
        if op.is_err() {
            break;
        }
        count += 1;
        if count > limit {
            break;
        }
    }
    count
}

/// Whether `section` has the layout of grovedb's indexed-tree header:
/// `primary_root_hash(32) ‖ n(1) ‖ (tag(1) ‖ hash(32))*n` with `n` in `1..=3`.
fn looks_like_indexed_header(section: &[u8]) -> bool {
    section.len() >= 33
        && (1..=3).contains(&section[32])
        && section.len() == 33 + 33 * section[32] as usize
}

/// GroveDB's length-prefixed list (`count(4) ‖ (len(4) ‖ bytes)*count`, big endian), read
/// in place: the elements are slices of the input and nothing is allocated for them.
struct NestedSlices<'a> {
    rest: &'a [u8],
    remaining: usize,
}

impl<'a> NestedSlices<'a> {
    /// Reads the element count, which the input must be able to hold, as grovedb's
    /// `unpack_nested_bytes` requires.
    fn new(input: &'a [u8]) -> Option<Self> {
        let (count, rest) = input.split_first_chunk::<4>()?;
        let remaining = u32::from_be_bytes(*count) as usize;
        (remaining <= rest.len() / 4).then_some(Self { rest, remaining })
    }

    /// How many elements the list declares.
    fn declared(&self) -> usize {
        self.remaining
    }
}

impl<'a> Iterator for NestedSlices<'a> {
    type Item = Option<&'a [u8]>;

    /// `Some(None)` for an element the input does not hold; nothing follows it.
    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let element = self
            .rest
            .split_first_chunk::<4>()
            .and_then(|(len, rest)| rest.split_at_checked(u32::from_be_bytes(*len) as usize));
        match element {
            Some((element, rest)) => {
                self.rest = rest;
                Some(Some(element))
            }
            None => {
                self.remaining = 0;
                Some(None)
            }
        }
    }
}

/// How many local chunks grovedb expects for one requested global chunk id, as its
/// `decode_global_chunk_id` reads the id: the root request, which is the app hash, and an
/// id without local ids stand for one chunk. `None` for an id grovedb cannot decode.
fn expected_local_chunks(global_chunk_id: &[u8], app_hash: &[u8; 32]) -> Option<usize> {
    if global_chunk_id == app_hash {
        return Some(1);
    }
    let (_prefix, rest) = global_chunk_id.split_first_chunk::<32>()?;
    let (root_key_len, rest) = rest.split_first_chunk::<2>()?;
    let (_root_key, rest) = rest.split_at_checked(u16::from_be_bytes(*root_key_len) as usize)?;
    let (_tree_type, packed_local_ids) = rest.split_first()?;
    Some(NestedSlices::new(packed_local_ids)?.declared().max(1))
}

/// Why a peer's response to a chunk request is refused before grovedb sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkEnvelopeFault {
    /// The requested chunk id cannot be read the way grovedb reads it, so no response to
    /// it can be applied.
    UnreadableChunkId,
    /// The response does not hold exactly the chunks the id asks for.
    CountMismatch,
    /// A local chunk decodes to more than [`MAX_STATE_SYNC_CHUNK_OPS`] proof operations.
    TooManyProofOperations,
}

/// Checks a peer's response against the chunk id it answers, before grovedb allocates
/// or decodes anything from it.
///
/// `MultiStateSyncSession::apply_chunk` takes the payload apart the same way for the
/// root chunk and every later one: the id is a packed list of global chunk ids (or the
/// app hash, for the root request), the payload a packed list of global chunks, and each
/// global chunk a packed list of local chunks, one per local id of its global id. The
/// counts are checked here on the declared counts alone, read in place, before any
/// element is looked at. A response with more or fewer chunks than requested is refused
/// without being scanned, so what is scanned below is bounded by what this node asked
/// for, not by what fits in a 16 MiB payload.
///
/// Then every local chunk is counted against [`MAX_STATE_SYNC_CHUNK_OPS`]. A Merk local
/// chunk is decoded as proof operations whole; an indexed tree's header page is a packed
/// `[header, root_chunk_ops]` pair, recognised by a declared count of exactly two and
/// the header's layout, whose second section is decoded.
///
/// No honest response is refused: grovedb refuses the same count mismatches and any
/// chunk over the operation bound. A non-Merk page starts with a packed section count
/// below 2^24, so its first byte is 0x00, which is not a proof opcode; a Merk chunk
/// cannot start with that byte either, so it never reads as a header pair.
pub fn check_chunk_envelope(
    chunk_id: &[u8],
    chunk: &[u8],
    app_hash: &[u8; 32],
) -> Result<(), ChunkEnvelopeFault> {
    scan_chunk_envelope(chunk_id, chunk, app_hash).map(|_| ())
}

/// [`check_chunk_envelope`], returning how many local chunks were scanned.
fn scan_chunk_envelope(
    chunk_id: &[u8],
    chunk: &[u8],
    app_hash: &[u8; 32],
) -> Result<usize, ChunkEnvelopeFault> {
    use ChunkEnvelopeFault::{CountMismatch, TooManyProofOperations, UnreadableChunkId};

    let global_chunks = NestedSlices::new(chunk).ok_or(CountMismatch)?;
    if chunk_id == app_hash {
        if global_chunks.declared() != 1 {
            return Err(CountMismatch);
        }
        return scan_global_chunks(std::iter::once(Some(chunk_id)), global_chunks, app_hash);
    }
    let global_chunk_ids = NestedSlices::new(chunk_id).ok_or(UnreadableChunkId)?;
    if global_chunk_ids.declared() != global_chunks.declared() {
        return Err(CountMismatch);
    }
    return scan_global_chunks(global_chunk_ids, global_chunks, app_hash);

    fn scan_global_chunks<'a>(
        global_chunk_ids: impl Iterator<Item = Option<&'a [u8]>>,
        global_chunks: NestedSlices<'_>,
        app_hash: &[u8; 32],
    ) -> Result<usize, ChunkEnvelopeFault> {
        let mut scanned = 0usize;
        for (global_chunk_id, global_chunk) in global_chunk_ids.zip(global_chunks) {
            let expected = global_chunk_id
                .and_then(|id| expected_local_chunks(id, app_hash))
                .ok_or(UnreadableChunkId)?;
            let local_chunks = global_chunk
                .and_then(NestedSlices::new)
                .ok_or(CountMismatch)?;
            if local_chunks.declared() != expected {
                return Err(CountMismatch);
            }
            for local_chunk in local_chunks {
                let local_chunk = local_chunk.ok_or(CountMismatch)?;
                scanned += 1;
                if count_proof_ops_up_to(local_chunk, MAX_STATE_SYNC_CHUNK_OPS)
                    > MAX_STATE_SYNC_CHUNK_OPS
                {
                    return Err(TooManyProofOperations);
                }
                // The header page of an indexed tree: exactly two sections.
                let Some(mut sections) =
                    NestedSlices::new(local_chunk).filter(|sections| sections.declared() == 2)
                else {
                    continue;
                };
                if let (Some(Some(header)), Some(Some(root_chunk_ops))) =
                    (sections.next(), sections.next())
                {
                    if looks_like_indexed_header(header)
                        && count_proof_ops_up_to(root_chunk_ops, MAX_STATE_SYNC_CHUNK_OPS)
                            > MAX_STATE_SYNC_CHUNK_OPS
                    {
                        return Err(TooManyProofOperations);
                    }
                }
            }
        }
        Ok(scanned)
    }
}

/// Keep each load request bounded to one global and one local chunk. GroveDB generates
/// the complete response before returning it, so a request containing several IDs can
/// exceed the ABCI receive limit before the caller has a chance to inspect the result.
pub const STATE_SYNC_CHUNK_IDS_PER_REQUEST: usize = 1;

/// Decode GroveDB's length-prefixed nested byte format without exposing the
/// dependency's private replication helpers to request handlers.
pub fn unpack_nested_chunk_ids(input: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    if input.len() < 4 {
        return Err("input is shorter than the element count".to_string());
    }
    let count = u32::from_be_bytes(input[..4].try_into().unwrap()) as usize;
    if count > (input.len() - 4) / 4 {
        return Err("declared element count exceeds input".to_string());
    }
    let mut offset = 4usize;
    let mut result = Vec::with_capacity(count);
    for _ in 0..count {
        let end_len = offset.checked_add(4).ok_or("length overflow")?;
        if end_len > input.len() {
            return Err("truncated element length".to_string());
        }
        let len = u32::from_be_bytes(input[offset..end_len].try_into().unwrap()) as usize;
        offset = end_len;
        let end = offset.checked_add(len).ok_or("element length overflow")?;
        if end > input.len() {
            return Err("truncated element".to_string());
        }
        result.push(input[offset..end].to_vec());
        offset = end;
    }
    if offset != input.len() {
        return Err("trailing bytes after nested elements".to_string());
    }
    Ok(result)
}

/// Encode chunk identifiers using GroveDB's length-prefixed nested byte format.
pub fn pack_nested_chunk_ids(items: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let count = u32::try_from(items.len()).map_err(|_| "too many elements".to_string())?;
    let mut result = Vec::new();
    result.extend_from_slice(&count.to_be_bytes());
    for item in items {
        let len = u32::try_from(item.len()).map_err(|_| "element is too large".to_string())?;
        result.extend_from_slice(&len.to_be_bytes());
        result.extend_from_slice(item);
    }
    Ok(result)
}

/// Maximum number of subtrees processed in a single batch of a grovedb state sync
/// session on the consuming side.
pub const STATE_SYNC_SUBTREES_BATCH_SIZE: usize = 64;

/// Encodes the Platform protocol version a snapshot was produced at into the ABCI
/// snapshot `metadata` field.
///
/// The consuming node cannot derive this: a node that state syncs has no saved state, so
/// its in-memory platform state is still at [`dpp::version::INITIAL_PROTOCOL_VERSION`]
/// and its Drive version table — including `grove_version` — is the wrong one for the
/// snapshot. grovedb's replication, tree opening and root-hash rules are version gated,
/// so serving and consuming MUST use the same table or the restore is decoded under
/// different rules than it was generated with.
///
/// The value is peer-supplied and therefore untrusted, which is safe: the restore is only
/// ever accepted against the light-client-verified app hash, so a lie produces a failed
/// verification and a `REJECT_SNAPSHOT`, never a silently wrong database.
pub fn encode_snapshot_metadata(protocol_version: ProtocolVersion) -> Vec<u8> {
    protocol_version.to_be_bytes().to_vec()
}

/// Decodes the Platform protocol version out of an ABCI snapshot's `metadata` field.
/// Returns `None` for anything that is not exactly the encoding above.
pub fn decode_snapshot_metadata(metadata: &[u8]) -> Option<ProtocolVersion> {
    <[u8; 4]>::try_from(metadata)
        .ok()
        .map(ProtocolVersion::from_be_bytes)
}

/// A state sync transfer in progress on the consuming side.
pub struct SnapshotFetchingSession<'db> {
    /// The snapshot being restored
    pub snapshot: abci::Snapshot,
    /// The light-client-verified app hash for the snapshot height, from Tenderdash
    pub app_hash: [u8; 32],
    /// The grovedb state sync wire protocol version this transfer speaks — taken from
    /// the offered snapshot's `version`, validated against
    /// [`SUPPORTED_STATE_SYNC_PROTOCOL_VERSIONS`], and used for every chunk of the
    /// transfer.
    pub wire_version: u16,
    /// The Platform version the snapshot was PRODUCED at, decoded from the offered
    /// snapshot's metadata (see [`encode_snapshot_metadata`]). Every grovedb call of this
    /// transfer — session start, chunk application, commit, verification and the final
    /// root hash — uses this version's table, not the fresh node's own.
    pub platform_version: &'static PlatformVersion,
    /// The grovedb state sync session
    pub state_sync_info: Pin<Box<MultiStateSyncSession<'db>>>,
}

/// How long a served checkpoint stays pinned after the last chunk request for it.
///
/// A state-syncing peer requests chunks continuously; if none arrived for this long the
/// transfer is considered abandoned and the pin is released, allowing a checkpoint that
/// pruning already marked for deletion to be removed from disk.
const SERVING_PIN_INACTIVITY_TTL: Duration = Duration::from_secs(600);

/// Absolute lifetime of a serving pin, regardless of activity.
///
/// The inactivity TTL alone is refreshable, so a peer that keeps touching a height keeps
/// its checkpoint alive forever; this deadline is deliberately NOT refreshable.
///
/// It is the backstop, not the primary bound — [`max_serving_pins`] is what actually
/// limits how many directories can be held back at once — so it is set well above any
/// plausible honest transfer rather than tight. A full mainnet-state restore measures in
/// seconds; six hours leaves enormous room for a slow or rate-limited peer whose
/// checkpoint gets pruned mid-transfer, while still bounding how long a pinned directory
/// can outlive its checkpoint.
const SERVING_PIN_MAX_LIFETIME: Duration = Duration::from_secs(6 * 3600);

/// How often the autonomous sweep task releases expired serving pins.
///
/// Expiry must not depend on peers making further requests (an abandoned transfer makes
/// none) nor on this process seeing blocks (the gRPC serving application does not).
/// The interval only bounds how long an expired pin lingers past its deadline, so it is
/// uncritical; once a minute is nothing next to the TTLs it enforces.
pub const SERVING_PIN_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// How many pins are allowed on top of the number of snapshots the node retains.
///
/// The interesting pins are the ones for checkpoints pruning has ALREADY dropped from the
/// registry — those are the directories a pin holds back from deletion. There can only
/// ever be a handful of them legitimately (a transfer that started before the checkpoint
/// aged out), so the retained count plus this slack is generous.
const SERVING_PIN_SLACK: usize = 4;

/// Cap on how many checkpoints may be pinned for serving at once, given how many snapshots
/// the node is configured to retain.
///
/// Without a cap, a peer could keep one transfer alive per height it ever touched: pruning
/// keeps advancing, the peer keeps refreshing, and the number of checkpoint directories
/// held back from deletion grows without bound regardless of `MAX_NUM_SNAPSHOTS`. The cap
/// only ever bites on abuse; when it does, the least recently served pin goes first, and a
/// peer whose pin is evicted can still resolve the checkpoint from the registry if it is
/// still there.
pub fn max_serving_pins(max_num_snapshots: usize) -> usize {
    max_num_snapshots.saturating_add(SERVING_PIN_SLACK)
}

/// A checkpoint held back from deletion for a transfer in flight.
struct ServingPin {
    checkpoint: Arc<Checkpoint>,
    /// When the pin was first taken — bounds its absolute lifetime
    pinned_at: Instant,
    /// When a chunk was last successfully served from it — bounds its idle lifetime
    last_served: Instant,
}

impl ServingPin {
    fn is_live(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_served) < SERVING_PIN_INACTIVITY_TTL
            && now.saturating_duration_since(self.pinned_at) < SERVING_PIN_MAX_LIFETIME
    }
}

/// Keeps checkpoints that are actively being served to state-syncing peers alive.
///
/// Checkpoint pruning marks old checkpoints for deletion and drops them from the
/// registry; the directory is removed when the last `Arc<Checkpoint>` drops. Holding an
/// `Arc` clone here for every checkpoint a peer is currently downloading extends that
/// refcount, so a checkpoint cannot be deleted mid-transfer.
///
/// A pin must not be something a remote peer can hold open indefinitely, so it is bounded
/// three ways: [`SERVING_PIN_INACTIVITY_TTL`] since the last chunk actually served,
/// [`SERVING_PIN_MAX_LIFETIME`] since it was taken (not refreshable), and
/// [`max_serving_pins`] in total. Expiry also must not depend on peers making further
/// requests, or an abandoned transfer would hold its directory forever:
/// [`SnapshotManager::release_expired_pins`] runs autonomously (every
/// [`SERVING_PIN_SWEEP_INTERVAL`] from the sweep task `server::start` spawns next to the
/// gRPC serving application, and once per block in the all-in-one test application) and
/// every read of a pin re-checks both deadlines.
#[derive(Default)]
pub struct SnapshotManager {
    /// Height -> the pin held for a transfer of that snapshot
    serving_pins: RwLock<BTreeMap<u64, ServingPin>>,
}

impl SnapshotManager {
    /// Creates a new snapshot manager with no active pins
    pub fn new() -> Self {
        Self::default()
    }

    /// Pins a checkpoint that is being served (or refreshes the pin of one that already
    /// is), dropping expired pins and holding the total to `max_pins` (see
    /// [`max_serving_pins`]).
    ///
    /// Call this only AFTER a chunk was successfully served: a request that could not be
    /// answered must not be able to keep a checkpoint alive.
    pub fn pin_for_serving(&self, height: u64, checkpoint: Arc<Checkpoint>, max_pins: usize) {
        let now = Instant::now();
        let released = {
            let mut pins = self
                .serving_pins
                .write()
                .expect("serving pins lock poisoned");
            let mut released = remove_expired_pins(&mut pins, now);

            if let Some(pin) = pins.get_mut(&height) {
                // Refresh the idle deadline only — `pinned_at` is deliberately untouched so
                // the absolute lifetime cannot be extended by activity.
                pin.last_served = now;
                released
            } else {
                // Evict the least recently served pin to make room for a genuinely new one.
                while pins.len() >= max_pins.max(1) {
                    let Some(coldest) = pins
                        .iter()
                        .min_by_key(|(_, pin)| pin.last_served)
                        .map(|(pinned_height, _)| *pinned_height)
                    else {
                        break;
                    };
                    tracing::warn!(
                        evicted_height = coldest,
                        new_height = height,
                        "[state_sync] serving pin limit reached, releasing the least recently served pin",
                    );
                    if let Some(pin) = pins.remove(&coldest) {
                        released.push(pin);
                    }
                }

                pins.insert(
                    height,
                    ServingPin {
                        checkpoint,
                        pinned_at: now,
                        last_served: now,
                    },
                );
                released
            }
        };
        drop(released);
    }

    /// Returns a pinned checkpoint for the given height, if the pin is still held AND
    /// still live.
    ///
    /// Used to keep serving a snapshot whose checkpoint pruning has already dropped from
    /// the registry. An expired pin is dropped rather than returned: handing one out
    /// would let a peer resurrect (and then indefinitely refresh) a checkpoint whose
    /// transfer was abandoned long ago.
    pub fn pinned_checkpoint(&self, height: u64) -> Option<Arc<Checkpoint>> {
        let now = Instant::now();
        let (checkpoint, released) = {
            let mut pins = self
                .serving_pins
                .write()
                .expect("serving pins lock poisoned");
            let released = remove_expired_pins(&mut pins, now);
            (
                pins.get(&height).map(|pin| Arc::clone(&pin.checkpoint)),
                released,
            )
        };
        drop(released);
        checkpoint
    }

    /// Releases every pin that has passed either of its deadlines.
    ///
    /// Called once per block so an abandoned transfer cannot hold a pruned checkpoint
    /// directory on disk forever while waiting for a chunk request that never comes, and
    /// so an over-long one is cut off even while it keeps requesting.
    pub fn release_expired_pins(&self) {
        let now = Instant::now();
        let released = {
            let mut pins = self
                .serving_pins
                .write()
                .expect("serving pins lock poisoned");
            remove_expired_pins(&mut pins, now)
        };
        drop(released);
    }

    /// Number of checkpoints currently pinned for serving.
    #[cfg(test)]
    pub fn pinned_count(&self) -> usize {
        self.serving_pins
            .read()
            .expect("serving pins lock poisoned")
            .len()
    }

    /// Test-only: the two deadlines of a pin, as `(pinned_at, last_served)`.
    #[cfg(test)]
    fn pin_instants(&self, height: u64) -> Option<(Instant, Instant)> {
        self.serving_pins
            .read()
            .expect("serving pins lock poisoned")
            .get(&height)
            .map(|pin| (pin.pinned_at, pin.last_served))
    }

    /// Test-only: backdates a pin's deadlines so expiry can be exercised without waiting.
    #[cfg(test)]
    fn backdate_pin(&self, height: u64, pinned_at: Option<Instant>, last_served: Option<Instant>) {
        let mut pins = self
            .serving_pins
            .write()
            .expect("serving pins lock poisoned");
        if let Some(pin) = pins.get_mut(&height) {
            if let Some(pinned_at) = pinned_at {
                pin.pinned_at = pinned_at;
            }
            if let Some(last_served) = last_served {
                pin.last_served = last_served;
            }
        }
    }
}

fn remove_expired_pins(pins: &mut BTreeMap<u64, ServingPin>, now: Instant) -> Vec<ServingPin> {
    let expired_heights: Vec<u64> = pins
        .iter()
        .filter_map(|(height, pin)| (!pin.is_live(now)).then_some(*height))
        .collect();
    expired_heights
        .into_iter()
        .filter_map(|height| pins.remove(&height))
        .collect()
}

#[cfg(test)]
mod tests {
    const APP_HASH: [u8; 32] = [7u8; 32];

    fn pack(items: &[Vec<u8>]) -> Vec<u8> {
        pack_nested_chunk_ids(items).expect("pack")
    }

    /// A global chunk id of a subtree, asking for `local_ids` local chunks.
    fn global_chunk_id(local_ids: usize) -> Vec<u8> {
        let mut id = vec![1u8; 32];
        id.extend([0, 0, 0]);
        id.extend(pack(&vec![vec![1u8]; local_ids]));
        id
    }

    #[test]
    fn should_count_merk_chunks_and_indexed_header_pages_against_the_operation_bound() {
        let check =
            |local: Vec<u8>| check_chunk_envelope(&APP_HASH, &pack(&[pack(&[local])]), &APP_HASH);
        let header = {
            let mut header = vec![0u8; 32];
            header.push(1);
            header.extend([0u8; 33]);
            header
        };

        // At the bound: what grovedb itself still accepts
        assert_eq!(check(vec![0x10; MAX_STATE_SYNC_CHUNK_OPS]), Ok(()));
        // Over it, as a Merk chunk and as an indexed header page's root chunk
        assert_eq!(
            check(vec![0x10; MAX_STATE_SYNC_CHUNK_OPS + 1]),
            Err(ChunkEnvelopeFault::TooManyProofOperations)
        );
        assert_eq!(
            check(pack(&[
                header.clone(),
                vec![0x10; MAX_STATE_SYNC_CHUNK_OPS + 1]
            ])),
            Err(ChunkEnvelopeFault::TooManyProofOperations)
        );
        assert_eq!(
            check(pack(&[header, vec![0x10; MAX_STATE_SYNC_CHUNK_OPS]])),
            Ok(())
        );
        // Operations after a decoding error are never decoded, by grovedb either
        let mut stops_early = vec![0x10; 10];
        stops_early.push(0x00);
        stops_early.extend(vec![0x10; MAX_STATE_SYNC_CHUNK_OPS + 1]);
        assert_eq!(check(stops_early), Ok(()));
    }

    #[test]
    fn should_accept_a_response_holding_exactly_the_requested_chunks() {
        // The root request stands for one global chunk of one local chunk.
        assert_eq!(
            scan_chunk_envelope(&APP_HASH, &pack(&[pack(&[vec![0x10]])]), &APP_HASH),
            Ok(1)
        );
        // Two global ids, of three and of no local ids: three local chunks and one.
        let ids = pack(&[global_chunk_id(3), global_chunk_id(0)]);
        let chunks = pack(&[pack(&vec![vec![0x10]; 3]), pack(&[vec![0x10]])]);
        assert_eq!(scan_chunk_envelope(&ids, &chunks, &APP_HASH), Ok(4));
        // The app hash as one id of a packed list is the root chunk too.
        let ids = pack(&[APP_HASH.to_vec()]);
        assert_eq!(
            scan_chunk_envelope(&ids, &pack(&[pack(&[vec![0x10]])]), &APP_HASH),
            Ok(1)
        );
    }

    /// A response may declare far more chunks than were asked for and still fit the byte
    /// cap. None of them may be looked at.
    #[test]
    fn should_refuse_a_response_with_other_counts_than_requested_without_scanning_it() {
        let mismatch = Err(ChunkEnvelopeFault::CountMismatch);

        // Two million short KV sections, each of which would make the proof decoder
        // allocate a 65,535 byte value buffer before it fails.
        let tiny = vec![0x03, 0x00, 0xff, 0xff];
        let flood = pack(&[pack(&vec![tiny; 2_000_000])]);
        assert!(flood.len() <= MAX_STATE_SYNC_CHUNK_SIZE);
        assert_eq!(scan_chunk_envelope(&APP_HASH, &flood, &APP_HASH), mismatch);
        let ids = pack(&[global_chunk_id(1)]);
        assert_eq!(scan_chunk_envelope(&ids, &flood, &APP_HASH), mismatch);

        // Four million empty sections, as global chunks and as local chunks.
        let empty_globals = pack(&vec![vec![]; 4_000_000]);
        assert!(empty_globals.len() <= MAX_STATE_SYNC_CHUNK_SIZE);
        assert_eq!(
            scan_chunk_envelope(&APP_HASH, &empty_globals, &APP_HASH),
            mismatch
        );
        assert_eq!(
            scan_chunk_envelope(&ids, &empty_globals, &APP_HASH),
            mismatch
        );
        let empty_locals = pack(&[pack(&vec![vec![]; 4_000_000 - 2])]);
        assert!(empty_locals.len() <= MAX_STATE_SYNC_CHUNK_SIZE);
        assert_eq!(
            scan_chunk_envelope(&APP_HASH, &empty_locals, &APP_HASH),
            mismatch
        );

        // A declared count the payload cannot hold, and fewer chunks than asked for.
        let mut oversized = pack(&[pack(&[vec![0x10]])]);
        oversized[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(
            scan_chunk_envelope(&APP_HASH, &oversized, &APP_HASH),
            mismatch
        );
        let ids = pack(&[global_chunk_id(3)]);
        assert_eq!(
            scan_chunk_envelope(&ids, &pack(&[pack(&[vec![0x10]])]), &APP_HASH),
            mismatch
        );
        assert_eq!(scan_chunk_envelope(&ids, &pack(&[]), &APP_HASH), mismatch);
        // A payload that is not a packed list at all.
        assert_eq!(
            scan_chunk_envelope(&APP_HASH, &[0x10; 64], &APP_HASH),
            mismatch
        );
        assert_eq!(scan_chunk_envelope(&APP_HASH, &[], &APP_HASH), mismatch);
    }

    /// A malformed short section among the requested ones is scanned once and costs one
    /// decoder attempt; it cannot be repeated beyond the requested count.
    #[test]
    fn should_scan_no_more_local_chunks_than_were_requested() {
        let tiny = vec![0x03, 0x00, 0xff, 0xff];
        let ids = pack(&[global_chunk_id(2)]);
        assert_eq!(
            scan_chunk_envelope(&ids, &pack(&[pack(&[tiny.clone(), tiny])]), &APP_HASH),
            Ok(2)
        );
    }

    #[test]
    fn should_refuse_a_chunk_id_grovedb_cannot_decode() {
        let unreadable = Err(ChunkEnvelopeFault::UnreadableChunkId);
        let chunk = pack(&[pack(&[vec![0x10]])]);
        // Not a packed list, a global id shorter than a prefix, and one cut before its
        // tree type.
        assert_eq!(
            scan_chunk_envelope(&[1u8; 3], &chunk, &APP_HASH),
            unreadable
        );
        assert_eq!(
            scan_chunk_envelope(&pack(&[vec![1u8; 31]]), &chunk, &APP_HASH),
            unreadable
        );
        assert_eq!(
            scan_chunk_envelope(&pack(&[vec![1u8; 34]]), &chunk, &APP_HASH),
            unreadable
        );
    }

    use super::*;
    use drive::grovedb::GroveDb;

    /// Each checkpoint needs its own directory: rocksdb takes an exclusive lock on the
    /// one it opens.
    fn checkpoint_in(dir: &tempfile::TempDir, height: u64) -> Arc<Checkpoint> {
        let path = dir.path().join(height.to_string());
        let grove_db = GroveDb::open(&path).expect("should open grovedb");
        Arc::new(Checkpoint::new(grove_db, path))
    }

    /// An abandoned transfer stops making chunk requests, so the pin must expire on its
    /// own — both when swept from the block path and when a later request tries to read
    /// it (otherwise a peer could resurrect and then indefinitely refresh a checkpoint
    /// pruning already dropped).
    #[test]
    fn expired_pins_are_released_without_any_further_chunk_request() {
        let dir = tempfile::tempdir().expect("should create temp dir");
        let manager = SnapshotManager::new();
        manager.pin_for_serving(10, checkpoint_in(&dir, 10), max_serving_pins(3));
        assert!(manager.pinned_checkpoint(10).is_some());

        let Some(long_ago) = Instant::now().checked_sub(SERVING_PIN_INACTIVITY_TTL * 2) else {
            // Monotonic clock too young to backdate; nothing to assert on this platform.
            return;
        };
        manager.backdate_pin(10, None, Some(long_ago));

        assert!(
            manager.pinned_checkpoint(10).is_none(),
            "an expired pin must not be handed out",
        );

        manager.pin_for_serving(11, checkpoint_in(&dir, 11), max_serving_pins(3));
        manager.backdate_pin(11, None, Some(long_ago));
        manager.release_expired_pins();
        assert_eq!(
            manager.pinned_count(),
            0,
            "the block-driven sweep must release expired pins with no peer activity",
        );
    }

    /// The inactivity TTL is refreshable, so on its own it lets a peer hold a checkpoint
    /// forever by touching it periodically. The absolute lifetime is not refreshable and
    /// must cut such a pin off even while requests keep arriving.
    #[test]
    fn constant_touching_cannot_extend_a_pin_past_its_absolute_lifetime() {
        let dir = tempfile::tempdir().expect("should create temp dir");
        let manager = SnapshotManager::new();
        let checkpoint = checkpoint_in(&dir, 10);
        manager.pin_for_serving(10, Arc::clone(&checkpoint), max_serving_pins(3));
        let (pinned_at, _) = manager.pin_instants(10).expect("pin must exist");

        // Continued activity refreshes the idle deadline but must NOT reset `pinned_at`,
        // or the absolute deadline could be pushed out forever.
        manager.pin_for_serving(10, Arc::clone(&checkpoint), max_serving_pins(3));
        let (pinned_at_after_touch, last_served) =
            manager.pin_instants(10).expect("pin must exist");
        assert_eq!(
            pinned_at, pinned_at_after_touch,
            "serving another chunk must not extend the absolute lifetime",
        );
        assert!(last_served >= pinned_at);

        // Once that deadline passes the pin goes, even though it was just touched. The
        // peer can only get it back while the checkpoint is still in the registry — a
        // pruned one is gone for good, which is the retention this bounds.
        let Some(long_ago) = Instant::now().checked_sub(SERVING_PIN_MAX_LIFETIME * 2) else {
            return;
        };
        manager.backdate_pin(10, Some(long_ago), None);
        assert!(
            manager.pinned_checkpoint(10).is_none(),
            "an over-long pin must expire despite continued activity",
        );
    }

    /// A peer that keeps touching new heights as pruning advances must not be able to
    /// hold an unbounded number of checkpoint directories back from deletion.
    #[test]
    fn serving_pins_are_capped() {
        let dir = tempfile::tempdir().expect("should create temp dir");
        let manager = SnapshotManager::new();

        // The cap tracks how many snapshots the node retains, plus slack for transfers
        // that started before their checkpoint aged out.
        let max_pins = max_serving_pins(3);
        assert_eq!(max_pins, 3 + SERVING_PIN_SLACK);

        for height in 0..(max_pins as u64 + 4) {
            manager.pin_for_serving(height, checkpoint_in(&dir, height), max_pins);
        }

        assert_eq!(manager.pinned_count(), max_pins);
        assert!(
            manager.pinned_checkpoint(0).is_none(),
            "the least recently served pin must be evicted first",
        );
        assert!(manager.pinned_checkpoint(max_pins as u64 + 3).is_some());
    }

    #[test]
    fn supported_wire_versions_include_the_version_platform_versions_stamp() {
        use dpp::version::PlatformVersion;
        // Every platform version stamps its state_sync.protocol_version on the
        // snapshots it offers; the supported set must accept what we serve.
        for platform_version in dpp::version::ALL_VERSIONS
            .map(PlatformVersion::get)
            .filter_map(Result::ok)
        {
            assert!(
                SUPPORTED_STATE_SYNC_PROTOCOL_VERSIONS
                    .contains(&platform_version.drive_abci.state_sync.protocol_version),
                "platform version {} stamps unsupported state sync wire version {}",
                platform_version.protocol_version,
                platform_version.drive_abci.state_sync.protocol_version
            );
        }
    }
}
