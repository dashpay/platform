//! Pending operations kept in a host's own storage.
//!
//! A host (an app with its own database) keeps rows; it decides nothing
//! about them. [`HostOutboxStore`] is the [`OutboxStore`] over such a row
//! store: every change is read, changed by the rule on
//! [`PendingOperation`], and written back, so what a record may become is
//! still defined once.
//!
//! # What a host's row store must do
//!
//! - **Save before returning.** A call that answered success is on disk in
//!   the host's storage: the wallet sends the operation's bytes right after
//!   [`OperationRowStore::put`] records that a dispatch was claimed. What
//!   "on disk" survives is the host storage's own guarantee, and it bounds
//!   the wallet's: a row lost after a claimed dispatch leaves bytes that may
//!   execute with no record of them.
//! - **Insert atomically.** [`OperationRowStore::insert`] looks for an open
//!   row of the wallet with the same intent key or one of the gate keys, and
//!   inserts only when there is none, as one step.
//! - **Never call the wallet.** The calls come with the store's lock held.
//! - **Serve one wallet manager at a time.** A change is a read followed by
//!   a write under the adapter's lock; a second adapter over the same rows
//!   has its own lock. A process that stops between the read and the write
//!   has changed nothing.
//!
//! The host may read the plain fields of [`OperationRow`] (to list rows, to
//! delete a wallet's rows). [`OperationRow::body`] is the whole record in
//! this crate's encoding; a host stores it and returns it untouched.
//!
//! # A body this build cannot decode
//!
//! A body starts with the version of its layout, and a build keeps a
//! decoder for every version a build before it stored, so a row an earlier
//! build wrote reads as before.
//! A row a later build wrote in a layout this build has no decoder for (the
//! app was downgraded, or two builds share the storage), or one whose body
//! is damaged, does not decode. Such a row does not stop the wallet's other
//! operations:
//!
//! - It is not read, sent again or resolved by this build.
//! - While it is open, the host still refuses an insert with its intent key
//!   or one of its gate keys, by the row's plain fields, and names it.
//! - Its gates are in those plain fields only, so a question about a gate
//!   ([`OutboxStore::gate_holder`]) is refused as
//!   [`OutboxStoreError::Unreadable`] with that row's id, whatever the
//!   gate: a spend that asks first is refused until the row is gone.
//! - It is listed as open and unreadable, with no kind and no times, and
//!   abandoning it removes the row: there is no layout to write it back
//!   closed in. Its bytes may be on the network, as with any abandoned
//!   operation.
//! - A body too short to say which row it is cannot be listed or abandoned.
//!   While such a row is open, the wallet's list and a question about a
//!   gate fail instead of leaving it out; inserts are still taken, and
//!   removing the wallet removes it. A closed row whose body does not
//!   decode holds nothing and is left out.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use dpp::util::hash::hash_single;

use super::kind::OperationKind;
use super::now;
use super::record::{
    Attempt, DispatchState, Gate, IntentKey, NewOperation, NotAllowed, OperationId, OperationState,
    OperationSummary, PendingOperation, StoredState, STATE_RECORDED,
};
use super::store::{InsertOutcome, OutboxStore, OutboxStoreError, CLOSED_RETENTION};
use super::view::PendingOperationStoreStatus;
use crate::wallet::platform_wallet::WalletId;

/// One pending operation as a host keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationRow {
    /// The operation's id: the row's key.
    pub id: [u8; 16],
    /// The wallet the operation belongs to.
    pub wallet_id: WalletId,
    /// The intent the operation holds while it is open.
    pub intent_key: String,
    /// Whether the operation still holds its intent key and its gates.
    pub is_open: bool,
    /// When it was recorded, in seconds since the Unix epoch.
    pub created_at: u64,
    /// When it was closed.
    pub closed_at: Option<u64>,
    /// The keys of the resources it holds while open; empty once closed.
    pub gate_keys: Vec<Vec<u8>>,
    /// The whole record, in this crate's encoding.
    pub body: Vec<u8>,
}

/// What [`OperationRowStore::insert`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowInsert {
    /// The row is stored.
    Inserted,
    /// An open row of the wallet has the same intent key.
    IntentHeld {
        /// The id of that row.
        by: [u8; 16],
    },
    /// An open row of the wallet has one of the row's gate keys.
    GateHeld {
        /// The index, in [`OperationRow::gate_keys`], of the key.
        gate: usize,
        /// The id of the row that has it.
        by: [u8; 16],
    },
}

/// A host's storage of pending operation rows. See the module's
/// documentation for what an implementation must guarantee.
///
/// An error is the host storage's own failure, in words for a log; the
/// wallet refuses the operation it was serving and sends nothing of it. A
/// failure while the signed bytes are being stored comes after the signer
/// was asked.
pub trait OperationRowStore: Send + Sync + 'static {
    /// Store `row`, unless an open row of its wallet has its intent key or
    /// one of its gate keys. The lookup and the insert are one step.
    fn insert(&self, row: &OperationRow) -> Result<RowInsert, String>;

    /// Replace the row with `row.id`, plain fields, gate keys and body.
    /// `false` when the store holds no such row; nothing is stored then.
    fn put(&self, row: &OperationRow) -> Result<bool, String>;

    /// Remove the row. `false` when the store holds no such row.
    fn delete(&self, id: [u8; 16]) -> Result<bool, String>;

    /// The body of the row with this id.
    fn get(&self, id: [u8; 16]) -> Result<Option<Vec<u8>>, String>;

    /// The bodies of the rows of `wallet_id`, or of every wallet; only the
    /// open ones when `open_only`. In any order.
    fn list(&self, wallet_id: Option<WalletId>, open_only: bool) -> Result<Vec<Vec<u8>>, String>;

    /// Remove every row of the wallet, returning how many there were.
    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, String>;
}

/// The version of the layout [`RawRecord::encode`] writes: the newest one.
///
/// Every body starts with its [`BodyHeader`], whose first byte is the
/// version of the layout that follows. [`body_decoder`] has one decoder for
/// each version a build reads, so a body an earlier build wrote still reads
/// after the layout changes, and is written back in the newest one by the
/// next change to its record. A change of the layout is a new version here,
/// the encoder rewritten for it, and one more decoder; the decoders of the
/// earlier versions stay as they are. A new kind or state needs no new
/// version: it is a new tag in the same layout.
///
/// Versions 1 and 2 were layouts of this code before it was first merged.
/// No merged build stored them, so nothing reads them.
const BODY_VERSION: u8 = 3;

/// What every body starts with, in every version: the version byte, the
/// operation's id and its wallet's id. This much never changes, so a body
/// this build has no decoder for (a later build wrote it) still says which
/// row it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BodyHeader {
    version: u8,
    id: OperationId,
    wallet_id: WalletId,
}

impl BodyHeader {
    fn read(reader: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            version: reader.u8()?,
            id: OperationId(reader.array()?),
            wallet_id: reader.array()?,
        })
    }

    /// The header of a body, or `None` for bytes too short to hold one.
    fn of(body: &[u8]) -> Option<Self> {
        Self::read(&mut Reader(body))
    }
}

/// Reads what follows the header of a body of one version.
type BodyDecoder = fn(BodyHeader, Reader<'_>) -> Option<RawRecord>;

/// The decoder of the bodies of `version`, or `None` for a version this
/// build does not read.
fn body_decoder(version: u8) -> Option<BodyDecoder> {
    match version {
        3 => Some(RawRecord::decode_v3),
        #[cfg(test)]
        later_layout::VERSION => Some(later_layout::decode),
        _ => None,
    }
}

/// A record as its body holds it: every field in its stored form, so a
/// record whose kind or state this build does not know still reads.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RawRecord {
    id: OperationId,
    wallet_id: WalletId,
    intent_key: String,
    kind_tag: u16,
    kind_payload: Vec<u8>,
    state: StoredState,
    applied: bool,
    created_at: u64,
    last_attempt_at: Option<u64>,
    rebroadcasts: u32,
    closed_at: Option<u64>,
    gates: Vec<(u8, Vec<u8>)>,
    attempts: Vec<RawAttempt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawAttempt {
    bytes: Vec<u8>,
    witness: Option<Vec<u8>>,
    hash: [u8; 32],
    protocol_version: u32,
    dispatch: u8,
}

/// Reads a body front to back; `None` once it runs short.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        if self.0.len() < count {
            return None;
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N).and_then(|bytes| bytes.try_into().ok())
    }

    fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|[byte]| byte)
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn optional_u64(&mut self) -> Option<Option<u64>> {
        match self.u8()? {
            0 => Some(None),
            1 => self.u64().map(Some),
            _ => None,
        }
    }

    fn bytes(&mut self) -> Option<Vec<u8>> {
        let length = usize::try_from(self.u32()?).ok()?;
        self.take(length).map(<[u8]>::to_vec)
    }

    fn optional_bytes(&mut self) -> Option<Option<Vec<u8>>> {
        match self.u8()? {
            0 => Some(None),
            1 => self.bytes().map(Some),
            _ => None,
        }
    }
}

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    // A record is a signed transition and a few keys: far below 4 GiB.
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn write_optional_bytes(out: &mut Vec<u8>, bytes: Option<&[u8]>) {
    match bytes {
        Some(bytes) => {
            out.push(1);
            write_bytes(out, bytes);
        }
        None => out.push(0),
    }
}

fn write_optional_u64(out: &mut Vec<u8>, value: Option<u64>) {
    match value {
        Some(value) => {
            out.push(1);
            out.extend_from_slice(&value.to_le_bytes());
        }
        None => out.push(0),
    }
}

fn write_count(out: &mut Vec<u8>, count: usize) {
    out.extend_from_slice(&u32::try_from(count).unwrap_or(u32::MAX).to_le_bytes());
}

impl RawRecord {
    fn of(operation: &PendingOperation) -> Self {
        Self {
            id: operation.id,
            wallet_id: operation.wallet_id,
            intent_key: operation.intent_key.as_str().to_string(),
            kind_tag: operation.kind.tag(),
            kind_payload: operation.kind.payload(),
            state: operation.state.encode(),
            applied: operation.applied,
            created_at: operation.created_at,
            last_attempt_at: operation.last_attempt_at,
            rebroadcasts: operation.rebroadcasts,
            closed_at: operation.closed_at,
            gates: operation
                .gates
                .iter()
                .map(|gate| (gate.kind_tag(), gate.resource()))
                .collect(),
            attempts: operation
                .attempts
                .iter()
                .map(|attempt| RawAttempt {
                    bytes: attempt.bytes.clone(),
                    witness: attempt.witness.clone(),
                    hash: attempt.hash,
                    protocol_version: attempt.protocol_version,
                    dispatch: attempt.dispatch.tag(),
                })
                .collect(),
        }
    }

    /// The record as a body of the newest version, [`BODY_VERSION`].
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![BODY_VERSION];
        out.extend_from_slice(&self.id.0);
        out.extend_from_slice(&self.wallet_id);
        write_bytes(&mut out, self.intent_key.as_bytes());
        out.extend_from_slice(&self.kind_tag.to_le_bytes());
        write_bytes(&mut out, &self.kind_payload);
        out.push(self.state.tag);
        write_optional_u64(&mut out, self.state.height);
        write_optional_u64(&mut out, self.state.detail.map(u64::from));
        out.push(u8::from(self.applied));
        out.extend_from_slice(&self.created_at.to_le_bytes());
        write_optional_u64(&mut out, self.last_attempt_at);
        out.extend_from_slice(&self.rebroadcasts.to_le_bytes());
        write_optional_u64(&mut out, self.closed_at);
        write_count(&mut out, self.gates.len());
        for (kind, resource) in &self.gates {
            out.push(*kind);
            write_bytes(&mut out, resource);
        }
        write_count(&mut out, self.attempts.len());
        for attempt in &self.attempts {
            write_bytes(&mut out, &attempt.bytes);
            write_optional_bytes(&mut out, attempt.witness.as_deref());
            out.extend_from_slice(&attempt.hash);
            out.extend_from_slice(&attempt.protocol_version.to_le_bytes());
            out.push(attempt.dispatch);
        }
        out
    }

    /// The record a body holds, read by the decoder of the body's own
    /// version, or `None` for a body of a version this build does not read
    /// and for bytes that are not a body.
    fn decode(body: &[u8]) -> Option<Self> {
        let mut reader = Reader(body);
        let header = BodyHeader::read(&mut reader)?;
        body_decoder(header.version)?(header, reader)
    }

    /// What follows the header in a body of version 3. Frozen: a change of
    /// the layout is a new version with a decoder of its own.
    fn decode_v3(header: BodyHeader, mut reader: Reader<'_>) -> Option<Self> {
        let BodyHeader { id, wallet_id, .. } = header;
        let intent_key = String::from_utf8(reader.bytes()?).ok()?;
        let kind_tag = reader.u16()?;
        let kind_payload = reader.bytes()?;
        let state = StoredState {
            tag: reader.u8()?,
            height: reader.optional_u64()?,
            detail: match reader.optional_u64()? {
                Some(detail) => Some(u32::try_from(detail).ok()?),
                None => None,
            },
        };
        let applied = match reader.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let created_at = reader.u64()?;
        let last_attempt_at = reader.optional_u64()?;
        let rebroadcasts = reader.u32()?;
        let closed_at = reader.optional_u64()?;
        let mut gates = Vec::new();
        for _ in 0..reader.u32()? {
            gates.push((reader.u8()?, reader.bytes()?));
        }
        let mut attempts = Vec::new();
        for _ in 0..reader.u32()? {
            attempts.push(RawAttempt {
                bytes: reader.bytes()?,
                witness: reader.optional_bytes()?,
                hash: reader.array()?,
                protocol_version: reader.u32()?,
                dispatch: reader.u8()?,
            });
        }
        reader.0.is_empty().then_some(Self {
            id,
            wallet_id,
            intent_key,
            kind_tag,
            kind_payload,
            state,
            applied,
            created_at,
            last_attempt_at,
            rebroadcasts,
            closed_at,
            gates,
            attempts,
        })
    }

    fn is_open(&self) -> bool {
        self.closed_at.is_none()
    }

    /// The record as this build reads it, or `None` when it holds a kind, a
    /// state, a gate or a delivery this build does not know, or an attempt
    /// whose bytes do not hash to the hash stored with them.
    fn read(&self) -> Option<PendingOperation> {
        Some(PendingOperation {
            id: self.id,
            wallet_id: self.wallet_id,
            kind: OperationKind::decode(self.kind_tag, &self.kind_payload)?,
            intent_key: IntentKey::new(self.intent_key.clone()),
            gates: self
                .gates
                .iter()
                .map(|(kind, resource)| Gate::decode(*kind, resource))
                .collect::<Option<_>>()?,
            attempts: self
                .attempts
                .iter()
                .map(|attempt| {
                    if hash_single(&attempt.bytes) != attempt.hash {
                        return None;
                    }
                    Some(Attempt {
                        bytes: attempt.bytes.clone(),
                        witness: attempt.witness.clone(),
                        hash: attempt.hash,
                        protocol_version: attempt.protocol_version,
                        dispatch: DispatchState::from_tag(attempt.dispatch)?,
                    })
                })
                .collect::<Option<_>>()?,
            state: OperationState::decode(self.state)?,
            applied: self.applied,
            created_at: self.created_at,
            last_attempt_at: self.last_attempt_at,
            rebroadcasts: self.rebroadcasts,
            closed_at: self.closed_at,
        })
    }

    fn row(&self) -> OperationRow {
        OperationRow {
            id: self.id.0,
            wallet_id: self.wallet_id,
            intent_key: self.intent_key.clone(),
            is_open: self.is_open(),
            created_at: self.created_at,
            closed_at: self.closed_at,
            gate_keys: self
                .gates
                .iter()
                .map(|(kind, resource)| gate_key(*kind, resource))
                .collect(),
            body: self.encode(),
        }
    }

    fn summary(&self) -> OperationSummary {
        OperationSummary {
            id: self.id,
            wallet_id: self.wallet_id,
            kind_tag: self.kind_tag,
            kind: OperationKind::decode(self.kind_tag, &self.kind_payload),
            state: OperationState::decode(self.state),
            readable: self.read().is_some(),
            applied: self.applied,
            open: self.is_open(),
            created_at: self.created_at,
            last_attempt_at: self.last_attempt_at,
            rebroadcasts: self.rebroadcasts,
            closed_at: self.closed_at,
        }
    }
}

/// The key a host compares to find who holds a resource.
fn gate_key(kind: u8, resource: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + resource.len());
    key.push(kind);
    key.extend_from_slice(resource);
    key
}

fn host(error: String) -> OutboxStoreError {
    OutboxStoreError::Storage(error)
}

/// The answer to a question that an open row whose body does not even say
/// which row it is leaves without a true answer.
fn unnamed_open_row() -> OutboxStoreError {
    OutboxStoreError::Storage(
        "an open pending operation is stored in a form this build cannot read".to_string(),
    )
}

/// The rows of a wallet, as far as this build reads them.
#[derive(Default)]
struct Listing {
    /// The rows whose body decodes, oldest first.
    records: Vec<RawRecord>,
    /// The ids of the open rows whose body does not decode but still says
    /// which row it is ([`BodyHeader`]), in order.
    undecoded_open: Vec<OperationId>,
    /// Whether an open row's body does not even say which row it is.
    unnamed_open: bool,
}

/// How a row whose body this build cannot decode is listed: open, not
/// readable, and nothing else known of it. Its kind tag and its times are
/// zero because the body that holds them does not decode.
fn undecoded_summary(wallet_id: WalletId, id: OperationId) -> OperationSummary {
    OperationSummary {
        id,
        wallet_id,
        kind_tag: 0,
        kind: None,
        state: None,
        readable: false,
        applied: false,
        open: true,
        created_at: 0,
        last_attempt_at: None,
        rebroadcasts: 0,
        closed_at: None,
    }
}

struct Adapter {
    /// Whether the rows an earlier process recorded and never dispatched
    /// were dropped.
    swept: bool,
    minted: u64,
}

/// The [`OutboxStore`] over a host's rows.
///
/// One lock covers every call, so a change (read the row, apply the rule,
/// write the row) is one step for this process. A process that stops
/// between the read and the write leaves the row as it was.
pub(crate) struct HostOutboxStore {
    rows: Arc<dyn OperationRowStore>,
    adapter: Mutex<Adapter>,
}

/// A store of pending operations that keeps its records as rows in a host's
/// own storage, for
/// [`PlatformWalletManager::with_pending_operation_store`](crate::PlatformWalletManager::with_pending_operation_store).
///
/// The host stores and returns rows and decides nothing about them
/// ([`OperationRowStore`] states what it must guarantee). A call the host
/// fails refuses what needed it: a new request is not sent, and for an
/// operation sent earlier it decides nothing. Nothing is kept in memory in
/// the host's place.
pub fn host_outbox_store(rows: Arc<dyn OperationRowStore>) -> Arc<dyn OutboxStore> {
    Arc::new(HostOutboxStore::new(rows))
}

impl HostOutboxStore {
    /// The store over `rows`.
    pub(crate) fn new(rows: Arc<dyn OperationRowStore>) -> Self {
        Self {
            rows,
            adapter: Mutex::new(Adapter {
                swept: false,
                minted: 0,
            }),
        }
    }

    /// The store's lock, taken after the store is cleaned up as one that
    /// outlives the process is when it is opened. The rows an earlier
    /// process recorded and never dispatched are dropped: their bytes never
    /// left the wallet, and nothing of this process is recorded before its
    /// first call here. So are the closed rows older than
    /// [`CLOSED_RETENTION`]. Both go by a row's plain values, so a row this
    /// build cannot read is taken too, as long as its body decodes: the
    /// host lists bodies alone, so a row whose body does not decode tells
    /// the adapter neither its state nor when it closed, and stays until it
    /// is abandoned or its wallet is removed. A sweep the host fails is
    /// tried again by the next call.
    fn lock(&self) -> Result<MutexGuard<'_, Adapter>, OutboxStoreError> {
        let mut adapter = self.adapter.lock().unwrap_or_else(PoisonError::into_inner);
        if !adapter.swept {
            let horizon = now().saturating_sub(CLOSED_RETENTION.as_secs());
            for body in self.rows.list(None, false).map_err(host)? {
                let Some(record) = RawRecord::decode(&body) else {
                    continue;
                };
                let never_sent = record.state.tag == STATE_RECORDED;
                let expired = record.closed_at.is_some_and(|closed| closed < horizon);
                if never_sent || expired {
                    self.rows.delete(record.id.0).map_err(host)?;
                }
            }
            adapter.swept = true;
        }
        Ok(adapter)
    }

    fn raw(&self, id: OperationId) -> Result<Option<RawRecord>, OutboxStoreError> {
        match self.rows.get(id.0).map_err(host)? {
            Some(body) => RawRecord::decode(&body)
                .map(Some)
                .ok_or(OutboxStoreError::Unreadable(id)),
            None => Ok(None),
        }
    }

    fn readable(&self, id: OperationId) -> Result<PendingOperation, OutboxStoreError> {
        self.raw(id)?
            .ok_or(OutboxStoreError::NotFound(id))?
            .read()
            .ok_or(OutboxStoreError::Unreadable(id))
    }

    fn put(&self, record: &RawRecord) -> Result<(), OutboxStoreError> {
        if self.rows.put(&record.row()).map_err(host)? {
            Ok(())
        } else {
            Err(OutboxStoreError::NotFound(record.id))
        }
    }

    fn change(
        &self,
        id: OperationId,
        change: impl FnOnce(&mut PendingOperation) -> Result<(), NotAllowed>,
    ) -> Result<(), OutboxStoreError> {
        let _adapter = self.lock()?;
        let mut operation = self.readable(id)?;
        change(&mut operation).map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
        self.put(&RawRecord::of(&operation))
    }

    /// The wallet's rows.
    ///
    /// A row whose body this build cannot decode (a later build wrote it in
    /// a layout this one has no decoder for, or it is damaged) is not among
    /// the records. While it is open the host still refuses an insert that
    /// would take its intent key or one of its gates, by the row's plain
    /// fields; a closed one holds nothing and is left out.
    fn records(&self, wallet_id: WalletId, open_only: bool) -> Result<Listing, OutboxStoreError> {
        let bodies = self.rows.list(Some(wallet_id), open_only).map_err(host)?;
        let mut listing = Listing::default();
        let mut undecoded = Vec::new();
        for body in &bodies {
            match RawRecord::decode(body) {
                Some(record) => listing.records.push(record),
                None => undecoded.push(body),
            }
        }
        if !undecoded.is_empty() {
            // The body is all the host hands back, so whether such a row is
            // open is told by finding its body among the open ones.
            let open = if open_only {
                None
            } else {
                Some(self.rows.list(Some(wallet_id), true).map_err(host)?)
            };
            for body in undecoded {
                if open.as_ref().is_some_and(|open| !open.contains(body)) {
                    continue;
                }
                match self.named(wallet_id, body)? {
                    Some(id) => listing.undecoded_open.push(id),
                    None => listing.unnamed_open = true,
                }
            }
        }
        listing
            .records
            .sort_by_key(|record| (record.created_at, record.id));
        listing.undecoded_open.sort_unstable();
        Ok(listing)
    }

    /// The id of the wallet's row that holds `body`, which does not decode,
    /// or `None` when the body does not say it truthfully. The id in a
    /// body's header is taken only when the header names this wallet and
    /// the host's row under that id holds this same body: in a damaged body
    /// the header may name another row, which must not be listed or
    /// abandoned in its place.
    fn named(
        &self,
        wallet_id: WalletId,
        body: &[u8],
    ) -> Result<Option<OperationId>, OutboxStoreError> {
        let Some(header) = BodyHeader::of(body).filter(|header| header.wallet_id == wallet_id)
        else {
            return Ok(None);
        };
        let held = self.rows.get(header.id.0).map_err(host)?;
        Ok((held.as_deref() == Some(body)).then_some(header.id))
    }

    /// Remove the open row `id` of the wallet, whose `body` this build
    /// cannot decode: what [`OutboxStore::abandon`] does to it. There is no
    /// layout to write it back closed in, so the row goes. Its bytes may be
    /// on the network, as those of any abandoned operation; another build
    /// wrote it, so no send of this process holds it.
    fn remove_undecoded(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        body: &[u8],
    ) -> Result<(), OutboxStoreError> {
        let header = BodyHeader::of(body).ok_or(OutboxStoreError::Unreadable(id))?;
        if header.id != id || header.wallet_id != wallet_id {
            return Err(OutboxStoreError::NotFound(id));
        }
        let open = self.rows.list(Some(wallet_id), true).map_err(host)?;
        if !open.iter().any(|held| held == body) {
            return Err(OutboxStoreError::Unreadable(id));
        }
        if self.rows.delete(id.0).map_err(host)? {
            Ok(())
        } else {
            Err(OutboxStoreError::NotFound(id))
        }
    }

    fn mint(adapter: &mut Adapter, new: &NewOperation) -> OperationId {
        adapter.minted = adapter.minted.wrapping_add(1);
        let moment = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let mut seed = new.wallet_id.to_vec();
        seed.extend_from_slice(&adapter.minted.to_le_bytes());
        seed.extend_from_slice(&moment.to_le_bytes());
        seed.extend_from_slice(new.intent_key.as_str().as_bytes());
        let hash = hash_single(seed);
        let mut id = [0u8; 16];
        id.copy_from_slice(&hash[..16]);
        OperationId(id)
    }
}

impl OutboxStore for HostOutboxStore {
    fn status(&self) -> PendingOperationStoreStatus {
        PendingOperationStoreStatus::Host
    }

    fn insert(&self, mut new: NewOperation) -> Result<InsertOutcome, OutboxStoreError> {
        // Each gate once and in one order, also for a caller that is not
        // the engine: a row never holds a gate twice.
        new.gates.sort_unstable();
        new.gates.dedup();
        let mut adapter = self.lock()?;
        let horizon = new.created_at.saturating_sub(CLOSED_RETENTION.as_secs());
        for record in self.records(new.wallet_id, false)?.records {
            if record.closed_at.is_some_and(|at| at < horizon) {
                self.rows.delete(record.id.0).map_err(host)?;
            }
        }
        let id = Self::mint(&mut adapter, &new);
        let gates = new.gates.clone();
        let row = RawRecord::of(&PendingOperation::recorded(id, new)).row();
        Ok(match self.rows.insert(&row).map_err(host)? {
            RowInsert::Inserted => InsertOutcome::Inserted(id),
            RowInsert::IntentHeld { by } => InsertOutcome::IntentHeld {
                by: OperationId(by),
            },
            RowInsert::GateHeld { gate, by } => InsertOutcome::GateHeld {
                gate: *gates.get(gate).ok_or_else(|| {
                    OutboxStoreError::Storage(format!(
                        "the host named gate {gate} of an operation with {}",
                        gates.len()
                    ))
                })?,
                by: OperationId(by),
            },
        })
    }

    fn record_attempt(&self, id: OperationId, attempt: Attempt) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.record_attempt(attempt))
    }

    fn claim_dispatch(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.claim_dispatch(at))
    }

    fn note_delivery(
        &self,
        id: OperationId,
        dispatch: DispatchState,
    ) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.note_delivery(dispatch))
    }

    fn withdraw(&self, id: OperationId) -> Result<(), OutboxStoreError> {
        let _adapter = self.lock()?;
        self.readable(id)?
            .check_withdraw()
            .map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
        if self.rows.delete(id.0).map_err(host)? {
            Ok(())
        } else {
            Err(OutboxStoreError::NotFound(id))
        }
    }

    fn set_outcome(
        &self,
        id: OperationId,
        outcome: OperationState,
    ) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.set_outcome(outcome))
    }

    fn mark_applied(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.mark_applied(at))
    }

    fn note_rebroadcast(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.note_rebroadcast(at))
    }

    fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        at: u64,
    ) -> Result<(), OutboxStoreError> {
        let _adapter = self.lock()?;
        let body = self
            .rows
            .get(id.0)
            .map_err(host)?
            .ok_or(OutboxStoreError::NotFound(id))?;
        let Some(mut record) = RawRecord::decode(&body) else {
            return self.remove_undecoded(wallet_id, id, &body);
        };
        if record.wallet_id != wallet_id {
            return Err(OutboxStoreError::NotFound(id));
        }
        match record.read() {
            Some(mut operation) => {
                operation
                    .abandon(at)
                    .map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
                self.put(&RawRecord::of(&operation))
            }
            // A record this build cannot read is closed on its stored
            // fields: another build wrote it, so no send of this process
            // holds it, and this build can never resolve it.
            None => {
                if !record.is_open() {
                    return Err(OutboxStoreError::Unreadable(id));
                }
                record.state = OperationState::Abandoned.encode();
                record.closed_at = Some(at);
                record.gates.clear();
                self.put(&record)
            }
        }
    }

    fn summaries(&self, wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        let _adapter = self.lock()?;
        let listing = self.records(wallet_id, false)?;
        // A list that left out an open row would read as a wallet with
        // nothing pending.
        if listing.unnamed_open {
            return Err(unnamed_open_row());
        }
        // Their times are not known, so they are listed first, by id.
        Ok(listing
            .undecoded_open
            .iter()
            .map(|id| undecoded_summary(wallet_id, *id))
            .chain(listing.records.iter().map(RawRecord::summary))
            .collect())
    }

    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError> {
        let _adapter = self.lock()?;
        match self.raw(id)? {
            Some(record) => record
                .read()
                .map(Some)
                .ok_or(OutboxStoreError::Unreadable(id)),
            None => Ok(None),
        }
    }

    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        let _adapter = self.lock()?;
        // One this build cannot read keeps its intent key and its gates; a
        // build that reads it resolves it.
        Ok(self
            .records(wallet_id, true)?
            .records
            .iter()
            .filter_map(RawRecord::read)
            .collect())
    }

    fn gate_holder(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError> {
        let _adapter = self.lock()?;
        let open = self.records(wallet_id, true)?;
        let holder = gates.iter().find_map(|gate| {
            let held = (gate.kind_tag(), gate.resource());
            open.records
                .iter()
                .find(|record| record.gates.contains(&held))
                .map(|holder| (*gate, holder.id))
        });
        if holder.is_some() {
            return Ok(holder);
        }
        // The gates of an open row whose body does not decode are in the
        // host's plain fields, which it compares on an insert and does not
        // hand back. A gate shown free here could be one such a row holds,
        // and naming the row as its holder would claim what is not known,
        // so the question is refused, with the row's id where it has one.
        if gates.is_empty() {
            return Ok(None);
        }
        match open.undecoded_open.first() {
            Some(id) => Err(OutboxStoreError::Unreadable(*id)),
            None if open.unnamed_open => Err(unnamed_open_row()),
            None => Ok(None),
        }
    }

    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        let _adapter = self.lock()?;
        self.rows.purge_wallet(wallet_id).map_err(host)
    }
}

/// Rows kept in memory, behaving as a host's row store must: what the
/// adapter is tested against, and what a test copies to stand for the rows
/// a stopped process left.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct MemoryRows {
    rows: Mutex<Vec<OperationRow>>,
    /// The error every call answers, while set.
    failing: Mutex<Option<String>>,
}

#[cfg(test)]
impl MemoryRows {
    fn rows(&self) -> MutexGuard<'_, Vec<OperationRow>> {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn check(&self) -> Result<(), String> {
        match &*self.failing.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    /// Make every call fail with `error`, or work again with `None`.
    pub(crate) fn fail_with(&self, error: Option<&str>) {
        *self.failing.lock().unwrap_or_else(PoisonError::into_inner) = error.map(str::to_string);
    }

    /// A store holding a copy of the rows as they are now: what a process
    /// that stopped here would find after a restart.
    pub(crate) fn snapshot(&self) -> Self {
        Self {
            rows: Mutex::new(self.rows().clone()),
            failing: Mutex::new(None),
        }
    }

    /// The rows as they are now.
    pub(crate) fn snapshot_rows(&self) -> Vec<OperationRow> {
        self.rows().clone()
    }

    /// Replace the body of the row `id` with one whose kind no build knows.
    pub(crate) fn make_unreadable(&self, id: [u8; 16]) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        let mut record = RawRecord::decode(&row.body).expect("a body");
        record.kind_tag = u16::MAX;
        row.body = record.encode();
    }

    /// Make every gate of the stored row `id` one of a kind no build knows,
    /// in its body and in its gate keys: as a later build would have
    /// written a row that holds a resource this build has no name for.
    pub(crate) fn set_unknown_gate_kind(&self, id: [u8; 16]) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        let mut record = RawRecord::decode(&row.body).expect("a body");
        for (kind, _) in &mut record.gates {
            *kind = 200;
        }
        *row = record.row();
    }

    /// Store the row `id` in the state tagged `tag`, with a height and a
    /// detail, as a build that has a state under that tag would.
    pub(crate) fn set_state_tag(&self, id: [u8; 16], tag: u8) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        let mut record = RawRecord::decode(&row.body).expect("a body");
        record.state = StoredState {
            tag,
            height: Some(30),
            detail: Some(1_005),
        };
        row.body = record.encode();
    }

    /// Change a byte of the first attempt's bytes in the stored row `id`,
    /// leaving the hash stored with them: as a damaged row reads.
    pub(crate) fn damage_attempt(&self, id: [u8; 16]) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        let mut record = RawRecord::decode(&row.body).expect("a body");
        record.attempts[0].bytes[0] ^= 1;
        row.body = record.encode();
    }

    /// Make the attempts of the stored row `id` ones of a protocol version
    /// this build does not know: as a later build would have signed them. The
    /// record is read, and its transitions are not.
    pub(crate) fn set_unknown_protocol_version(&self, id: [u8; 16]) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        let mut record = RawRecord::decode(&row.body).expect("a body");
        for attempt in &mut record.attempts {
            attempt.protocol_version = u32::MAX;
        }
        row.body = record.encode();
    }

    /// Change the stored body of the row `id` as damage would, leaving the
    /// row's plain fields as they are.
    pub(crate) fn damage_body(&self, id: [u8; 16], damage: impl FnOnce(&mut Vec<u8>)) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        damage(&mut row.body);
    }

    /// Make the body of the stored row `id` one of a version no build
    /// reads, as a row a later build wrote reads to this one.
    pub(crate) fn set_unknown_version(&self, id: [u8; 16]) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        row.body[0] = 200;
    }

    /// Cut the body of the stored row `id` short, so that it does not even
    /// say which row it is.
    pub(crate) fn truncate_body(&self, id: [u8; 16]) {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .expect("the row is stored");
        row.body.truncate(3);
    }
}

#[cfg(test)]
impl OperationRowStore for MemoryRows {
    fn insert(&self, row: &OperationRow) -> Result<RowInsert, String> {
        self.check()?;
        let mut rows = self.rows();
        let open = || {
            rows.iter()
                .filter(|held| held.is_open && held.wallet_id == row.wallet_id)
        };
        if let Some(holder) = open().find(|held| held.intent_key == row.intent_key) {
            return Ok(RowInsert::IntentHeld { by: holder.id });
        }
        for (gate, key) in row.gate_keys.iter().enumerate() {
            if let Some(holder) = open().find(|held| held.gate_keys.contains(key)) {
                return Ok(RowInsert::GateHeld {
                    gate,
                    by: holder.id,
                });
            }
        }
        if rows.iter().any(|held| held.id == row.id) {
            return Err("a row with this id is already stored".to_string());
        }
        rows.push(row.clone());
        Ok(RowInsert::Inserted)
    }

    fn put(&self, row: &OperationRow) -> Result<bool, String> {
        self.check()?;
        let mut rows = self.rows();
        match rows.iter_mut().find(|held| held.id == row.id) {
            Some(held) => {
                *held = row.clone();
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn delete(&self, id: [u8; 16]) -> Result<bool, String> {
        self.check()?;
        let mut rows = self.rows();
        let before = rows.len();
        rows.retain(|held| held.id != id);
        Ok(rows.len() < before)
    }

    fn get(&self, id: [u8; 16]) -> Result<Option<Vec<u8>>, String> {
        self.check()?;
        Ok(self
            .rows()
            .iter()
            .find(|held| held.id == id)
            .map(|held| held.body.clone()))
    }

    fn list(&self, wallet_id: Option<WalletId>, open_only: bool) -> Result<Vec<Vec<u8>>, String> {
        self.check()?;
        Ok(self
            .rows()
            .iter()
            .filter(|held| wallet_id.is_none_or(|wallet| held.wallet_id == wallet))
            .filter(|held| held.is_open || !open_only)
            .map(|held| held.body.clone())
            .collect())
    }

    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, String> {
        self.check()?;
        let mut rows = self.rows();
        let before = rows.len();
        rows.retain(|held| held.wallet_id != wallet_id);
        Ok(before - rows.len())
    }
}

/// A layout of a build after this one, for the tests of reading a body by
/// its version: version 3's, with one more byte after the header.
#[cfg(test)]
mod later_layout {
    use super::{BodyHeader, RawRecord, Reader};

    pub(super) const VERSION: u8 = 250;
    const ADDED: u8 = 0xA5;
    /// The length of a [`BodyHeader`]: the version, the id, the wallet id.
    const HEADER: usize = 1 + 16 + 32;

    pub(super) fn decode(header: BodyHeader, mut reader: Reader<'_>) -> Option<RawRecord> {
        if reader.u8()? != ADDED {
            return None;
        }
        RawRecord::decode_v3(header, reader)
    }

    /// `record` as a build that writes this layout would store it.
    pub(super) fn encode(record: &RawRecord) -> Vec<u8> {
        let newest = record.encode();
        let mut out = vec![VERSION];
        out.extend_from_slice(&newest[1..HEADER]);
        out.push(ADDED);
        out.extend_from_slice(&newest[HEADER..]);
        out
    }
}

#[cfg(test)]
mod body_tests {
    use super::*;

    /// A version 3 body, byte for byte as a build with `BODY_VERSION` 3
    /// stored it. Fixed here and never produced by the encoder: a decoder
    /// of version 3 that stops reading these bytes fails the tests below.
    fn version_3_body() -> Vec<u8> {
        [
            &[3][..],                                 // version
            &[0x11; 16],                              // id
            &[0x22; 32],                              // wallet id
            &[6, 0, 0, 0],                            // intent key: length,
            b"top-up",                                // and text
            &[0, 0],                                  // kind tag
            &[11, 0, 0, 0],                           // kind payload: length,
            &[1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0],       // and bytes
            &[1],                                     // state tag: dispatched
            &[0],                                     // no state height
            &[0],                                     // no state detail
            &[0],                                     // not applied
            &[0x00, 0xD2, 0x49, 0x6B, 0, 0, 0, 0],    // created at 1 800 000 000
            &[1, 0x3C, 0xD2, 0x49, 0x6B, 0, 0, 0, 0], // last attempt at, 60 s later
            &[2, 0, 0, 0],                            // rebroadcasts
            &[0],                                     // not closed
            &[1, 0, 0, 0],                            // one gate:
            &[1],                                     // its kind,
            &[21, 0, 0, 0],                           // its resource: length,
            &[0],                                     // a P2PKH Platform address,
            &[7; 20],                                 // its hash
            &[1, 0, 0, 0],                            // one attempt:
            &[3, 0, 0, 0],                            // its bytes: length,
            &[0xAA, 0xBB, 0xCC],                      // and bytes
            &[1, 1, 0, 0, 0, 9],                      // a witness of one byte
            &VERSION_3_ATTEMPT_HASH,                  // the hash of its bytes
            &[12, 0, 0, 0],                           // protocol version
            &[1],                                     // delivery: maybe sent
        ]
        .concat()
    }

    const VERSION_3_ATTEMPT_HASH: [u8; 32] = [
        0xFA, 0x22, 0xDF, 0xE1, 0xDA, 0x90, 0x13, 0xB3, 0xC1, 0x14, 0x50, 0x40, 0xAC, 0xAE, 0x90,
        0x89, 0xE0, 0xC0, 0x8B, 0xC1, 0xC1, 0xA0, 0x71, 0x96, 0x14, 0xF4, 0xB7, 0x3A, 0xDD, 0x6F,
        0x6E, 0xF5,
    ];

    /// What [`version_3_body`] holds.
    fn version_3_record() -> RawRecord {
        RawRecord {
            id: OperationId([0x11; 16]),
            wallet_id: [0x22; 32],
            intent_key: "top-up".to_string(),
            kind_tag: 0,
            kind_payload: vec![1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            state: StoredState {
                tag: 1,
                height: None,
                detail: None,
            },
            applied: false,
            created_at: 1_800_000_000,
            last_attempt_at: Some(1_800_000_060),
            rebroadcasts: 2,
            closed_at: None,
            gates: vec![(1, [&[0][..], &[7; 20]].concat())],
            attempts: vec![RawAttempt {
                bytes: vec![0xAA, 0xBB, 0xCC],
                witness: Some(vec![9]),
                hash: VERSION_3_ATTEMPT_HASH,
                protocol_version: 12,
                dispatch: 1,
            }],
        }
    }

    #[test]
    fn should_read_a_version_3_body_as_it_was_stored() {
        let record = RawRecord::decode(&version_3_body()).expect("a version 3 body");

        assert_eq!(record, version_3_record());
        let operation = record.read().expect("a record this build reads");
        assert_eq!(operation.state, OperationState::Dispatched);
        assert_eq!(operation.intent_key, IntentKey::new("top-up"));
        assert_eq!(operation.attempts[0].dispatch, DispatchState::MaybeSent);
    }

    /// The last byte of the body is the delivery of its attempt. A build that does not know the
    /// value there holds the record as one it cannot read, still open.
    #[test]
    fn should_read_every_delivery_a_version_3_body_can_hold() {
        let read = |tag: u8| {
            let mut body = version_3_body();
            *body.last_mut().expect("a byte") = tag;
            let record = RawRecord::decode(&body).expect("a version 3 body");
            assert!(record.is_open());
            assert_eq!(record.encode(), body);
            record
                .read()
                .map(|operation| operation.attempts[0].dispatch)
        };

        for (tag, delivery) in [
            (0, DispatchState::NotYet),
            (1, DispatchState::MaybeSent),
            (2, DispatchState::Admitted),
            (3, DispatchState::Refused),
        ] {
            assert_eq!(read(tag), Some(delivery));
            assert_eq!(delivery.tag(), tag);
        }
        assert_eq!(read(4), None);
    }

    /// The body's own version picks its decoder, not the version this build
    /// writes: with a decoder of another layout beside it, a version 3 body
    /// reads as before, and so does a body of that layout.
    #[test]
    fn should_read_each_body_with_the_decoder_of_its_own_version() {
        let later = later_layout::encode(&version_3_record());

        assert_eq!(later[0], later_layout::VERSION);
        assert_ne!(later[1..], version_3_body()[1..]);
        assert_eq!(RawRecord::decode(&later), Some(version_3_record()));
        assert_eq!(
            RawRecord::decode(&version_3_body()),
            Some(version_3_record())
        );
        // The same bytes under the other version's byte are not a body.
        let mut mislabelled = version_3_body();
        mislabelled[0] = later_layout::VERSION;
        assert_eq!(RawRecord::decode(&mislabelled), None);
    }

    /// A record read from a body of another version is written back in the
    /// version this build writes.
    #[test]
    fn should_write_the_newest_version_whatever_version_was_read() {
        let later = later_layout::encode(&version_3_record());
        let read = RawRecord::decode(&later).expect("a body of the later layout");

        let written = read.encode();

        assert_eq!(written[0], BODY_VERSION);
        assert_eq!(written, read.row().body);
        assert_eq!(RawRecord::decode(&written), Some(read));
        // Version 3 is the newest today, so this is also the frozen body.
        assert_eq!(written, version_3_body());
    }

    /// The store writes a row back in the newest version when it changes a
    /// record it read from a body of another version.
    #[test]
    fn should_store_a_changed_row_in_the_newest_version() {
        let rows = Arc::new(MemoryRows::default());
        let stored = version_3_record();
        rows.rows().push(OperationRow {
            body: later_layout::encode(&stored),
            ..stored.row()
        });
        let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);

        store
            .note_rebroadcast(stored.id, 1_800_000_120)
            .expect("counted");

        let body = rows.snapshot_rows().remove(0).body;
        assert_eq!(body[0], BODY_VERSION);
        let record = RawRecord::decode(&body).expect("a body");
        assert_eq!(record.rebroadcasts, stored.rebroadcasts + 1);
        assert_eq!(record.attempts, stored.attempts);
    }

    #[test]
    fn should_not_decode_a_body_of_a_version_it_has_no_decoder_for() {
        let mut body = version_3_body();
        body[0] = BODY_VERSION + 1;

        assert_eq!(RawRecord::decode(&body), None);
        assert_eq!(
            BodyHeader::of(&body),
            Some(BodyHeader {
                version: BODY_VERSION + 1,
                id: OperationId([0x11; 16]),
                wallet_id: [0x22; 32],
            })
        );
        assert_eq!(BodyHeader::of(&body[..48]), None);
    }
}
