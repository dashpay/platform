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

/// The version byte every body starts with. A later build adds kinds and
/// states under new tags; the layout around them does not change.
const BODY_VERSION: u8 = 3;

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

    /// The record a body holds, or `None` for bytes that are not a body.
    fn decode(body: &[u8]) -> Option<Self> {
        let mut reader = Reader(body);
        if reader.u8()? != BODY_VERSION {
            return None;
        }
        let id = OperationId(reader.array()?);
        let wallet_id = reader.array()?;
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
    /// build cannot read is taken too, as long as its body can be framed:
    /// the host lists bodies alone, so a row whose body cannot be framed
    /// tells the adapter neither its id nor when it closed, and stays until
    /// its wallet is removed. A sweep the host fails is tried again by the
    /// next call.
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

    /// The wallet's rows, oldest first.
    ///
    /// A closed row whose body this build cannot frame is left out: it holds
    /// nothing. An open one is in the way and cannot be told from its body,
    /// neither its id nor what it holds, so the listing fails instead of
    /// showing the wallet's resources as free
    /// ([`OutboxStore`]: a record this build cannot read stays in the way).
    /// Removing the wallet removes the row.
    fn records(
        &self,
        wallet_id: WalletId,
        open_only: bool,
    ) -> Result<Vec<RawRecord>, OutboxStoreError> {
        let bodies = self.rows.list(Some(wallet_id), open_only).map_err(host)?;
        let mut records: Vec<RawRecord> = bodies
            .iter()
            .filter_map(|body| RawRecord::decode(body))
            .collect();
        if records.len() != bodies.len() {
            let open = if open_only {
                bodies
            } else {
                self.rows.list(Some(wallet_id), true).map_err(host)?
            };
            if open.iter().any(|body| RawRecord::decode(body).is_none()) {
                return Err(OutboxStoreError::Storage(
                    "an open pending operation is stored in a form this build cannot read"
                        .to_string(),
                ));
            }
        }
        records.sort_by_key(|record| (record.created_at, record.id));
        Ok(records)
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
        for record in self.records(new.wallet_id, false)? {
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
        let mut record = self
            .raw(id)?
            .filter(|record| record.wallet_id == wallet_id)
            .ok_or(OutboxStoreError::NotFound(id))?;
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
        Ok(self
            .records(wallet_id, false)?
            .iter()
            .map(RawRecord::summary)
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
        Ok(gates.iter().find_map(|gate| {
            let held = (gate.kind_tag(), gate.resource());
            open.iter()
                .find(|record| record.gates.contains(&held))
                .map(|holder| (*gate, holder.id))
        }))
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

    /// Cut the body of the stored row `id` short, so it cannot be framed.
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
