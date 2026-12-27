//! Proofs of the state before and after the block that executed a state transition.
//!
//! A proof of a state transition's keys shows the state at the block the proof was made at.
//! Made when a client asks, it is of whatever block the node has reached by then. To show
//! what the transition's block changed, two proofs of the same keys are needed: one of the
//! state the previous block left, and one of the state the transition's own block left.
//!
//! The first can only be made before the transition's block is committed, so a node has to
//! know in advance which transitions to prove. A client registers a transition by its hash
//! for as long as it waits for the transition, and unregisters it when it stops waiting.
//! When a block that holds a registered transition is finalized, the node proves the
//! transition's keys before it commits the block and again after, and keeps the pair for the
//! client to fetch. It does so from protocol version 16 on, for the kinds a client can read
//! the state before (`is_captured`): before that version it proves none, and a registration
//! only holds its slot. Both sides are made by `Drive::prove_state_transition`, the prover a
//! wait's own proof comes from, so the side after the block is the proof a wait without a
//! pair returns for the same block, and the side before it the same query a block earlier.
//! That holds for a batch of several items too, which that prover hands to its merged prover
//! where the block's version has one that takes the batch.
//!
//! None of this is consensus. It reads committed state, writes nothing to it, and a failure
//! to prove never fails a block. The bounds below are this node's own limits: what it keeps in
//! memory, and how much proving it adds to finalizing a block.
//!
//! The bounds are the node's, not a client's. A registration names a hash and nothing ties it
//! to whoever sent the transition, so the registrations a node holds and the time and the
//! bytes it gives to proving a block are shared by everyone who asks, and a client can use
//! them up with transitions others sent, or with hashes of no transition at all. A client
//! whose transition is left out gets no pair, and its wait answers with a proof of current
//! state, as a wait that never asked does. The pair is an extra a node gives when it can, and
//! nothing may depend on getting it.

use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How many registrations can be held at once, one per waiting client. A registration past
/// this is refused.
///
/// It matches the number of waits one rs-dapi holds at once, so every wait of the rs-dapi in
/// front of this node can hold one.
pub const MAX_REGISTERED_STATE_TRANSITIONS: usize = 1024;

/// How many blocks a registration lives when nothing releases it, as when the client that took
/// it stopped without saying so. It lives longer when they come within [`SHORTEST_RETENTION`]. Each
/// registration expires on its own.
pub const REGISTRATION_LIFETIME_BLOCKS: u64 = 64;

/// How long a registration lives when nothing releases it, however few blocks came since. On a
/// quiet chain [`REGISTRATION_LIFETIME_BLOCKS`] blocks take hours, and registrations whose
/// release never arrived, as when the rs-dapi that took them restarted, would hold their slots
/// all that time. It is longer than rs-dapi lets any wait run, so a registration a client still
/// waits on does not run out of it. It is counted on this node's clock, which like the rest of
/// the registry is outside consensus: it only decides which registrations the node still holds.
pub const REGISTRATION_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// How many blocks a proof is kept for after the block it is of. It stays longer when they come
/// within [`SHORTEST_RETENTION`].
pub const PROOF_RETENTION_BLOCKS: u64 = 64;

/// How long a registration and a proof stay at least, however many blocks came since. When blocks
/// come several times a second, 64 of them take less time than a client may wait.
pub const SHORTEST_RETENTION: Duration = Duration::from_secs(10 * 60);

/// How long finding and proving the state before one block may take: hashing the block's
/// transactions, decoding the registered ones and proving their keys. Once it is spent, the
/// rest of the block is not proved, in block order. It is read between two transactions, so
/// the proof being made when it runs out is finished.
///
/// It and [`AFTER_BLOCK_PROVING_TIME_BUDGET`] bound what registrations add to finalizing a
/// block: at most the two together, and the proof each pass was making when its time ran out.
/// Finalizing holds up the node's next block, so a node that spends them all every block is
/// that much slower to start the next one.
///
/// It is counted on this node's clock, which like the rest of the registry is outside
/// consensus: it only decides which pairs the node makes. A transition counts whoever
/// registered it, and one of a kind that is not proved still costs a full decode before its
/// kind is known, so registered transitions earlier in a block can leave a later one without
/// its pair: see the module documentation.
///
/// One proof of a credit transfer took 35 microseconds on a fast machine with a warm state of
/// 20,000 identities, at protocol version 16. The budget is the time of several thousand such
/// proofs there, more than the [`MAX_REGISTERED_STATE_TRANSITIONS`] a node holds, so there it
/// is not what stops a block. It is for slower nodes: one ten times slower, or one that reads
/// from disk, still proves hundreds of transitions per block.
pub const BEFORE_BLOCK_PROVING_TIME_BUDGET: Duration = Duration::from_millis(200);

/// How long proving the state after one block may take, for the transitions the pass before
/// it admitted, counted from the start of this pass. A transition it does not reach gets no
/// pair, and the proof made of the state before it is dropped.
///
/// The pass has less to do than the one before it, with nothing to hash or decode, so it
/// normally ends well within [`BEFORE_BLOCK_PROVING_TIME_BUDGET`]. It is given more, so that a
/// node that reads more slowly after the commit than before it still finishes the pairs it
/// started, rather than throw away the proofs of the state before them.
pub const AFTER_BLOCK_PROVING_TIME_BUDGET: Duration = Duration::from_millis(500);

/// How many bytes of proofs the pairs of one block may hold, both sides together. It bounds
/// what one block's proving keeps, which the time does not: a proof of a large value is made
/// about as fast as one of a small value. A proof that does not fit in what is left is not
/// kept, and smaller ones after it in the block still are, while the time lasts.
///
/// It is not a bound on what proving allocates at one moment: a proof is made whole before
/// its size is known, so the one being made can be larger than what is left, until it is
/// dropped.
///
/// The state before the block is proved first, when the pair's size is not known, so each of
/// those proofs counts twice, as a pair of two sides alike. The pairs themselves are counted
/// when they are made, and one whose second side is far larger than its first may then not
/// fit: the state after a block can hold a value the state before it did not.
///
/// The pair of a credit transfer is about 2.5 kB, so the [`MAX_REGISTERED_STATE_TRANSITIONS`]
/// a node holds make about 2.5 MB at most, and the kinds proved today never fill this. It is
/// set for proofs that hold a large value: the proof of a data contract was measured at about
/// 2.4 times the contract it stores, a quarter of a megabyte for the largest contract Drive
/// stores, so a block can keep the pairs of about thirty of those.
///
/// A batch of several items is proved as one proof of every key its items name, at most
/// `max_batch_proof_keys` of them, and the prover makes none larger than
/// `max_batch_proof_bytes`. That limit is as large as this one, so one such side can be as
/// large as a block's whole allowance: its pair then does not fit and is not kept, as any
/// other that does not.
pub const MAX_PROVED_BYTES_PER_BLOCK: usize = 16 * 1024 * 1024;

/// How many bytes of proofs are kept at once. A pair that would go past this is not kept, and
/// its client gets a proof of current state instead. It is the most this node's memory holds
/// for them. It holds the pairs of 8 blocks that each fill [`MAX_PROVED_BYTES_PER_BLOCK`], out
/// of the [`PROOF_RETENTION_BLOCKS`] blocks pairs are kept for, and the pairs of about 50
/// blocks in which every registration a node holds is a credit transfer.
pub const MAX_RETAINED_PROOF_BYTES: usize = 128 * 1024 * 1024;

/// What proving the registered state transitions of one block may cost this node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BlockProvingBudget {
    /// How long finding and proving the state before the block may take.
    pub(crate) before: Duration,
    /// How long proving the state after the block may take.
    pub(crate) after: Duration,
    /// How many bytes the block's pairs may hold, both sides together.
    pub(crate) bytes: usize,
}

impl BlockProvingBudget {
    /// The budget a node proves with: [`BEFORE_BLOCK_PROVING_TIME_BUDGET`],
    /// [`AFTER_BLOCK_PROVING_TIME_BUDGET`] and [`MAX_PROVED_BYTES_PER_BLOCK`].
    pub(crate) const NODE: Self = Self {
        before: BEFORE_BLOCK_PROVING_TIME_BUDGET,
        after: AFTER_BLOCK_PROVING_TIME_BUDGET,
        bytes: MAX_PROVED_BYTES_PER_BLOCK,
    };
}

/// Takes `bytes` out of what is left of a block's byte budget, when they fit: `taken` are the
/// bytes taken so far.
fn fits_in_block(taken: &mut usize, bytes: usize, budget: usize) -> bool {
    match taken.checked_add(bytes) {
        Some(total) if total <= budget => {
            *taken = total;
            true
        }
        _ => false,
    }
}

/// How many releases that found no registration of their lease are remembered at once, so that
/// the registration is not taken if it arrives after. A release of a held registration needs no
/// memory. One that comes before its registration does, and so does one of a lease that was
/// released already or has expired: the node keeps nothing of a lease it no longer holds, so
/// it cannot tell the three apart. When the table is full, the
/// release with the lowest sequence number is forgotten and its issuer's low-water mark raised
/// to it, so it and every earlier lease of that issuer are still never taken, while the issuer's
/// later leases are.
pub const MAX_REMEMBERED_RELEASES: usize = MAX_REGISTERED_STATE_TRANSITIONS;

/// How many issuers' low-water marks are kept at once. Past this the oldest is forgotten, and a
/// late registration under it is taken and expires as one nothing releases does.
pub const MAX_RELEASE_ISSUERS: usize = 64;

/// The hash a state transition is registered and fetched by: the hash of its bytes, which is
/// also its transaction hash in a block.
pub type StateTransitionHash = [u8; 32];

/// What one waiting client's registration is known by: 8 bytes naming its issuer (one rs-dapi
/// process) and an 8-byte big-endian sequence number the issuer increases for every lease. Each
/// lease is registered once and released once. Taking a lease that is held changes nothing,
/// and a release only ever ends its own registration. A release of a lease that is not held is
/// not free: it is remembered as one that came before its registration, within
/// [`MAX_REMEMBERED_RELEASES`]. A caller does not register a lease again, even when it did not
/// learn whether the first attempt arrived: a lease registered again after its release is taken.
pub type RegistrationLease = [u8; 16];

/// The issuer of a lease, and its sequence number.
fn lease_parts(lease: &RegistrationLease) -> ([u8; 8], u64) {
    let mut issuer = [0; 8];
    issuer.copy_from_slice(&lease[..8]);
    let mut sequence = [0; 8];
    sequence.copy_from_slice(&lease[8..]);
    (issuer, u64::from_be_bytes(sequence))
}

/// A proof of a state transition's keys, with the block whose state it is of. The metadata
/// and the signature in the proof are that block's, as in any proved query response.
#[derive(Clone, Debug, PartialEq)]
pub struct ProofOfStateAtBlock {
    /// The GroveDB proof and the quorum signature of the block.
    pub proof: Proof,
    /// The block the proof is of.
    pub metadata: ResponseMetadata,
}

/// The state of a state transition's keys before and after the block that executed it.
#[derive(Clone, Debug, PartialEq)]
pub struct StateTransitionExecutionProof {
    /// The state the block before the transition's block left.
    pub before: ProofOfStateAtBlock,
    /// The state the transition's block left.
    pub after: ProofOfStateAtBlock,
}

impl ProofOfStateAtBlock {
    /// The bytes the side holds, as counted against [`MAX_PROVED_BYTES_PER_BLOCK`] and
    /// [`MAX_RETAINED_PROOF_BYTES`].
    fn retained_bytes(&self) -> usize {
        self.proof.grovedb_proof.len()
            + self.proof.quorum_hash.len()
            + self.proof.signature.len()
            + self.proof.block_id_hash.len()
            + self.metadata.chain_id.len()
    }
}

impl StateTransitionExecutionProof {
    /// The bytes the pair holds, as counted against [`MAX_PROVED_BYTES_PER_BLOCK`] and
    /// [`MAX_RETAINED_PROOF_BYTES`].
    fn retained_bytes(&self) -> usize {
        self.before
            .retained_bytes()
            .saturating_add(self.after.retained_bytes())
    }
}

/// The proof of the state before a block, made before the block is committed and waiting for
/// the proof of the state after it.
#[derive(Debug)]
pub struct PendingStateTransitionExecutionProof {
    hash: StateTransitionHash,
    state_transition: StateTransition,
    before: ProofOfStateAtBlock,
}

#[cfg(test)]
impl PendingStateTransitionExecutionProof {
    /// The hash of the state transition the proof is of.
    pub(crate) fn hash(&self) -> StateTransitionHash {
        self.hash
    }

    /// The bytes the proof of the state before the block holds.
    pub(crate) fn before_bytes(&self) -> usize {
        self.before.retained_bytes()
    }

    /// The GroveDB proof of the state before the block.
    pub(crate) fn before_grovedb_proof(&self) -> &[u8] {
        &self.before.proof.grovedb_proof
    }
}

/// Why a state transition could not be registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistrationRefused {
    /// [`MAX_REGISTERED_STATE_TRANSITIONS`] registrations are held already.
    TooManyRegistered,
    /// The lease's release arrived first, or the lease is no newer than a release the node has
    /// forgotten (its issuer's low-water mark), so the node holds nothing for it.
    LeaseReleased,
}

/// When a registration was taken, or a proof made.
#[derive(Clone, Copy, Debug)]
struct Taken {
    /// The height of the last committed block then, or of the block that the proof is of.
    height: u64,
    /// The time then, on this node's clock.
    at: Instant,
}

impl Taken {
    /// Whether the registration is within both of its lifetimes, with the last committed block
    /// at `height` and the time `now`.
    fn is_live(&self, height: u64, now: Instant) -> bool {
        self.is_recent(REGISTRATION_LIFETIME_BLOCKS, height, now)
            && now.saturating_duration_since(self.at) <= REGISTRATION_LIFETIME
    }

    /// Whether no more than `blocks` or [`SHORTEST_RETENTION`] went by since.
    fn is_recent(&self, blocks: u64, height: u64, now: Instant) -> bool {
        height.saturating_sub(self.height) <= blocks
            || now.saturating_duration_since(self.at) <= SHORTEST_RETENTION
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// The registered transitions: the registrations waiting for each, with when each was
    /// taken.
    registered: HashMap<StateTransitionHash, HashMap<RegistrationLease, Taken>>,
    /// How many registrations `registered` holds.
    registrations: usize,
    /// Releases that found no registration of their lease, with the height of the last
    /// committed block then.
    released: HashMap<RegistrationLease, u64>,
    /// For each issuer whose early releases did not all fit in `released`: the highest sequence
    /// number forgotten, at or below which none of its leases is taken, with the height of the
    /// last committed block when it was raised.
    release_low_water_marks: HashMap<[u8; 8], (u64, u64)>,
    /// The proofs made, with the height of the block each transition was executed in.
    proved: HashMap<StateTransitionHash, (Taken, Arc<StateTransitionExecutionProof>)>,
    /// The bytes `proved` holds.
    proved_bytes: usize,
    /// The height of the last block committed.
    last_committed_height: u64,
}

impl Inner {
    /// Keeps only the proofs made at such times.
    fn keep_proved(&mut self, is_kept: impl Fn(&Taken) -> bool) {
        let mut freed = 0;
        self.proved.retain(|_, (made, proof)| {
            let is_kept = is_kept(made);
            if !is_kept {
                freed += proof.retained_bytes();
            }
            is_kept
        });
        self.proved_bytes -= freed;
    }

    /// Remembers a release that found no registration of its lease. When the table is full,
    /// the release with the lowest sequence number of all is forgotten instead, and its
    /// issuer's low-water mark raised to it.
    fn remember_early_release(&mut self, lease: RegistrationLease) {
        if self.released.contains_key(&lease) || self.below_low_water_mark(&lease) {
            return;
        }
        let at = self.last_committed_height;
        self.released.insert(lease, at);
        if self.released.len() <= MAX_REMEMBERED_RELEASES {
            return;
        }
        let Some(forgotten) = self
            .released
            .keys()
            .min_by_key(|lease| lease_parts(lease).1)
            .copied()
        else {
            return;
        };
        self.released.remove(&forgotten);
        let (issuer, sequence) = lease_parts(&forgotten);
        if !self.release_low_water_marks.contains_key(&issuer)
            && self.release_low_water_marks.len() >= MAX_RELEASE_ISSUERS
        {
            if let Some(oldest) = self
                .release_low_water_marks
                .iter()
                .min_by_key(|(_, (_, raised_at))| *raised_at)
                .map(|(issuer, _)| *issuer)
            {
                self.release_low_water_marks.remove(&oldest);
            }
        }
        let mark = self
            .release_low_water_marks
            .entry(issuer)
            .or_insert((sequence, at));
        *mark = (mark.0.max(sequence), at);
    }

    /// Whether this lease is at or below its issuer's low-water mark, so it was released or
    /// lies before a release that was.
    fn below_low_water_mark(&self, lease: &RegistrationLease) -> bool {
        let (issuer, sequence) = lease_parts(lease);
        self.release_low_water_marks
            .get(&issuer)
            .is_some_and(|(mark, _)| sequence <= *mark)
    }

    /// Whether the state transition with this hash waits for its block: it is registered and
    /// not proved yet.
    fn waits_for_block(&self, hash: &StateTransitionHash) -> bool {
        self.registered.contains_key(hash) && !self.proved.contains_key(hash)
    }

    /// Forgets the registrations that have outlived either of their lifetimes at the time
    /// `now`: [`REGISTRATION_LIFETIME_BLOCKS`] and [`REGISTRATION_LIFETIME`].
    fn expire_registrations(&mut self, now: Instant) {
        let height = self.last_committed_height;
        let mut expired = 0;
        self.registered.retain(|_, leases| {
            let held = leases.len();
            leases.retain(|_, taken| taken.is_live(height, now));
            expired += held - leases.len();
            !leases.is_empty()
        });
        self.registrations -= expired;
    }
}

/// The state transitions a node was asked to prove, and the proofs it has made of them.
#[derive(Debug, Default)]
pub struct StateTransitionExecutionProofs {
    inner: Mutex<Inner>,
}

impl StateTransitionExecutionProofs {
    /// The registry of a node whose last committed block is at `last_committed_height`, so that
    /// registrations taken before the next block count their lifetime from there.
    pub fn new(last_committed_height: u64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                last_committed_height,
                ..Default::default()
            }),
        }
    }

    /// A panic while the lock is held leaves the maps as they were between two operations, each
    /// of which leaves them consistent, so a poisoned lock is still safe to use.
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the node to prove the state before and after the block that executes the state
    /// transition with this hash, for as long as the registration `lease` is held. Several
    /// clients can wait for the same transition, each with its own lease.
    ///
    /// Each lease is sent in one registration only. A caller that does not learn whether its
    /// registration arrived releases the lease and takes a new one for any further attempt: an
    /// ordinary release forgets the lease, so registering it again would take it again. Taking
    /// a lease that is held already changes nothing. A lease whose release arrived first, or
    /// that is no newer than its issuer's low-water mark, is refused with
    /// [`RegistrationRefused::LeaseReleased`], so a caller still waiting learns that the node
    /// holds nothing for it. A remembered release refuses its registration once and is then
    /// forgotten: no other registration of that lease follows. Releases are remembered within
    /// [`MAX_REMEMBERED_RELEASES`], [`MAX_RELEASE_ISSUERS`] and [`REGISTRATION_LIFETIME_BLOCKS`]:
    /// a registration that arrives after its release is forgotten is taken, and held until it
    /// expires. A lease is held until it is released or expires, also once its transition is
    /// proved, so that its release finds it. It expires after [`REGISTRATION_LIFETIME_BLOCKS`]
    /// blocks, but not within [`SHORTEST_RETENTION`], or after [`REGISTRATION_LIFETIME`],
    /// whichever comes first.
    pub fn register(
        &self,
        hash: StateTransitionHash,
        lease: RegistrationLease,
    ) -> Result<(), RegistrationRefused> {
        self.register_at(hash, lease, Instant::now())
    }

    /// [`register`](Self::register) at the time `now`.
    fn register_at(
        &self,
        hash: StateTransitionHash,
        lease: RegistrationLease,
        now: Instant,
    ) -> Result<(), RegistrationRefused> {
        let mut inner = self.inner();
        if inner.released.remove(&lease).is_some() || inner.below_low_water_mark(&lease) {
            return Err(RegistrationRefused::LeaseReleased);
        }
        if inner
            .registered
            .get(&hash)
            .is_some_and(|leases| leases.contains_key(&lease))
        {
            return Ok(());
        }
        if inner.registrations >= MAX_REGISTERED_STATE_TRANSITIONS {
            // Blocks can be minutes apart, so the registrations that ran out of time since the
            // last one are forgotten here too, when their slots are needed
            inner.expire_registrations(now);
        }
        if inner.registrations >= MAX_REGISTERED_STATE_TRANSITIONS {
            return Err(RegistrationRefused::TooManyRegistered);
        }
        let taken = Taken {
            height: inner.last_committed_height,
            at: now,
        };
        inner
            .registered
            .entry(hash)
            .or_default()
            .insert(lease, taken);
        inner.registrations += 1;
        Ok(())
    }

    /// Releases the registration `lease` of the state transition with this hash, when the
    /// client that took it stops waiting. The transition stays registered while another
    /// registration of it is held, and a proof already made is kept.
    ///
    /// A release that finds no registration of the lease ends nothing. It is remembered within
    /// [`MAX_REMEMBERED_RELEASES`], so that a registration of the lease arriving after it is
    /// refused. That is meant for a release that overtook its registration, and it is also what
    /// happens to a second release of a lease and to the release of one that has expired, which
    /// look the same from here: each takes a place in that table until it is forgotten. A
    /// caller therefore releases a lease once.
    pub fn unregister(&self, hash: &StateTransitionHash, lease: &RegistrationLease) {
        let mut inner = self.inner();
        let removed = match inner.registered.get_mut(hash) {
            Some(leases) => {
                let removed = leases.remove(lease).is_some();
                if leases.is_empty() {
                    inner.registered.remove(hash);
                }
                removed
            }
            None => false,
        };
        if removed {
            inner.registrations -= 1;
        } else {
            // The release came first, or the lease was released or expired already. Only in
            // the first case is a registration still on its way, but nothing here tells them
            // apart, and it must not be taken when it arrives
            inner.remember_early_release(*lease);
        }
    }

    /// The hashes of the registered state transitions waiting for their block.
    pub fn waiting_hashes(&self) -> HashSet<StateTransitionHash> {
        self.waiting_hashes_at(Instant::now())
    }

    /// [`waiting_hashes`](Self::waiting_hashes) at the time `now`.
    fn waiting_hashes_at(&self, now: Instant) -> HashSet<StateTransitionHash> {
        let mut inner = self.inner();
        // A block can come long after the last one, so the registrations that ran out of time
        // since are forgotten first: a transition nobody waits for any more takes none of the
        // block's proving budget
        inner.expire_registrations(now);
        inner
            .registered
            .keys()
            .filter(|hash| inner.waits_for_block(hash))
            .copied()
            .collect()
    }

    /// Whether the state transition with this hash is waiting for its block.
    #[cfg(test)]
    pub fn is_registered(&self, hash: &StateTransitionHash) -> bool {
        self.inner().waits_for_block(hash)
    }

    /// Whether any state transition is waiting for its block.
    #[cfg(test)]
    pub fn has_registered(&self) -> bool {
        let inner = self.inner();
        inner
            .registered
            .keys()
            .any(|hash| inner.waits_for_block(hash))
    }

    /// The proof of the state transition with this hash, if the node made one and still keeps
    /// it.
    pub fn get(&self, hash: &StateTransitionHash) -> Option<Arc<StateTransitionExecutionProof>> {
        self.inner()
            .proved
            .get(hash)
            .map(|(_, proof)| Arc::clone(proof))
    }

    /// Keeps the proof of a state transition executed in the block at `height`, unless keeping
    /// it would go past [`MAX_RETAINED_PROOF_BYTES`]. The registrations of the transition stay
    /// held until their clients release them.
    pub(crate) fn store(
        &self,
        hash: StateTransitionHash,
        height: u64,
        proof: StateTransitionExecutionProof,
    ) {
        self.store_at(hash, height, proof, Instant::now());
    }

    /// [`store`](Self::store) at the time `now`.
    fn store_at(
        &self,
        hash: StateTransitionHash,
        height: u64,
        proof: StateTransitionExecutionProof,
        now: Instant,
    ) {
        let mut inner = self.inner();
        let bytes = proof.retained_bytes();
        if inner.proved_bytes.saturating_add(bytes) > MAX_RETAINED_PROOF_BYTES {
            // What only its time keeps makes way first
            inner.keep_proved(|made| height.saturating_sub(made.height) <= PROOF_RETENTION_BLOCKS);
        }
        if inner.proved_bytes.saturating_add(bytes) > MAX_RETAINED_PROOF_BYTES {
            tracing::warn!(
                state_transition_hash = hex::encode(hash),
                bytes,
                retained = inner.proved_bytes,
                "the proofs kept already fill their budget; this pair is not kept"
            );
            return;
        }
        inner.proved_bytes += bytes;
        let made = Taken { height, at: now };
        if let Some((_, replaced)) = inner.proved.insert(hash, (made, Arc::new(proof))) {
            inner.proved_bytes -= replaced.retained_bytes();
        }
    }

    /// Records that the block at `height` is committed and keeps the pairs `proved` of the
    /// transitions it executed. What has outlived its bounds is forgotten first, so the bytes
    /// of pairs that expire at this block make room for this block's own.
    pub(crate) fn commit_block(
        &self,
        height: u64,
        proved: Vec<(StateTransitionHash, StateTransitionExecutionProof)>,
    ) {
        self.block_committed(height);
        for (hash, proof) in proved {
            self.store(hash, height, proof);
        }
    }

    /// Records that the block at `height` is committed, and forgets the registrations, the
    /// releases and the proofs that have outlived their bounds.
    fn block_committed(&self, height: u64) {
        self.block_committed_at(height, Instant::now());
    }

    /// [`block_committed`](Self::block_committed) at the time `now`.
    fn block_committed_at(&self, height: u64, now: Instant) {
        let mut inner = self.inner();
        inner.last_committed_height = height;
        let live = |at: &u64| height.saturating_sub(*at) <= REGISTRATION_LIFETIME_BLOCKS;

        inner.expire_registrations(now);
        inner.released.retain(|_, released_at| live(released_at));
        // A mark is kept as long as a remembered release would be
        inner
            .release_low_water_marks
            .retain(|_, (_, raised_at)| live(raised_at));

        inner.keep_proved(|made| made.is_recent(PROOF_RETENTION_BLOCKS, height, now));
    }
}

impl<C> Platform<C> {
    /// Proves the keys of the registered state transitions among `raw_state_transitions`, the
    /// transactions of a block that is about to be committed.
    ///
    /// It must be called before anything of the block is committed and before the platform
    /// state takes the block in: the committed state and the platform state are then both the
    /// previous block's, so each proof is of the state the previous block left and carries that
    /// block's signature.
    ///
    /// Only the kinds [`is_captured`] admits are proved, in block order, for as long as
    /// [`BEFORE_BLOCK_PROVING_TIME_BUDGET`] lasts and within [`MAX_PROVED_BYTES_PER_BLOCK`]. A
    /// transition skipped for any of these reasons, or one that cannot be proved, stays
    /// registered until its client releases it.
    pub(crate) fn prove_registered_state_transitions_before_block(
        &self,
        raw_state_transitions: &[Vec<u8>],
    ) -> Vec<PendingStateTransitionExecutionProof> {
        self.prove_registered_state_transitions_before_block_within(
            raw_state_transitions,
            BlockProvingBudget::NODE,
            Instant::now,
        )
    }

    /// [`prove_registered_state_transitions_before_block`](Self::prove_registered_state_transitions_before_block)
    /// within `budget`, with the time read from `now`.
    pub(crate) fn prove_registered_state_transitions_before_block_within(
        &self,
        raw_state_transitions: &[Vec<u8>],
        budget: BlockProvingBudget,
        mut now: impl FnMut() -> Instant,
    ) -> Vec<PendingStateTransitionExecutionProof> {
        let started = now();

        // The registered transitions still waiting for their block, read under one lock, so
        // the scan below does not contend with registrations
        let waiting = self.state_transition_execution_proofs.waiting_hashes();
        if waiting.is_empty() {
            return Vec::new();
        }

        let platform_state = self.state.load();
        // Without a committed block there is no signed state to prove against
        if platform_state.last_committed_block_info().is_none() {
            return Vec::new();
        }

        let platform_version = match platform_state.current_platform_version() {
            Ok(platform_version) => platform_version,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "no platform version to prove the registered state transitions with"
                );
                return Vec::new();
            }
        };

        // One pass over the block, which ends when the time is spent: the hashing, the decoding
        // of a registered transition of any kind and the proving all count against it. A proof
        // that does not fit in what is left of the block's bytes is passed over, and the pass
        // goes on to the smaller ones after it.
        let mut bytes = 0;
        let mut pending = Vec::new();
        for raw_state_transition in raw_state_transitions {
            if now().saturating_duration_since(started) >= budget.before {
                tracing::debug!(
                    proved = pending.len(),
                    bytes,
                    "the block's time for registered state transitions is spent; \
                     the rest of the block is not proved"
                );
                break;
            }
            let hash = hash_single(raw_state_transition);
            if !waiting.contains(&hash) {
                continue;
            }
            let state_transition = match StateTransition::deserialize_committed_for_proof(
                raw_state_transition,
                platform_version,
            ) {
                Ok(state_transition) => state_transition,
                Err(error) => {
                    tracing::warn!(
                        state_transition_hash = hex::encode(hash),
                        ?error,
                        "cannot decode a registered state transition to prove it"
                    );
                    continue;
                }
            };
            if !is_captured(&state_transition, platform_version) {
                tracing::debug!(
                    state_transition_hash = hex::encode(hash),
                    "a registered state transition of a kind that is not proved"
                );
                continue;
            }
            let Some(before) =
                self.prove_state_at_last_committed_block(&state_transition, &hash, &platform_state)
            else {
                continue;
            };
            // The pair is not known before the block is committed, so this side counts twice,
            // as the size of a pair whose two sides are alike. The pair itself is counted
            // once it is made
            let before_bytes = before.retained_bytes();
            if !fits_in_block(&mut bytes, before_bytes.saturating_mul(2), budget.bytes) {
                tracing::debug!(
                    state_transition_hash = hex::encode(hash),
                    before_bytes,
                    bytes,
                    "the proof of a registered state transition does not fit in what is left \
                     of the block's bytes; it is not kept"
                );
                continue;
            }
            pending.push(PendingStateTransitionExecutionProof {
                hash,
                state_transition,
                before,
            });
        }

        pending
    }

    /// Proves the keys of the state transitions in `pending` again, now that the block at
    /// `height`, which executed them, is committed and the platform state has taken it in, and
    /// keeps each pair of proofs for its client.
    ///
    /// It must be called before the next block is committed, so that each proof is of the
    /// state the block at `height` left.
    ///
    /// The transitions in `pending` are proved again in their order, for as long as
    /// [`AFTER_BLOCK_PROVING_TIME_BUDGET`] lasts, counted from the start of this call. One that
    /// is not reached gets no pair, and stays registered until its client releases it. A pair
    /// that does not fit in what is left of [`MAX_PROVED_BYTES_PER_BLOCK`] is not kept: the
    /// state after a block can hold a value the state before it did not, so a pair can be far
    /// larger than its first side.
    pub(crate) fn prove_registered_state_transitions_after_block(
        &self,
        pending: Vec<PendingStateTransitionExecutionProof>,
        height: u64,
    ) {
        self.prove_registered_state_transitions_after_block_within(
            pending,
            height,
            BlockProvingBudget::NODE,
            Instant::now,
        )
    }

    /// [`prove_registered_state_transitions_after_block`](Self::prove_registered_state_transitions_after_block)
    /// within `budget`, with the time read from `now`.
    pub(crate) fn prove_registered_state_transitions_after_block_within(
        &self,
        pending: Vec<PendingStateTransitionExecutionProof>,
        height: u64,
        budget: BlockProvingBudget,
        mut now: impl FnMut() -> Instant,
    ) {
        let started = now();
        let platform_state = self.state.load();
        let mut proved = Vec::new();
        if platform_state.last_committed_block_height() == height {
            let mut bytes = 0;
            let mut not_reached = pending.len();
            for PendingStateTransitionExecutionProof {
                hash,
                state_transition,
                before,
            } in pending
            {
                if now().saturating_duration_since(started) >= budget.after {
                    tracing::debug!(
                        height,
                        proved = proved.len(),
                        not_reached,
                        "the block's time for the state after it is spent; the registered \
                         state transitions not reached get no pair"
                    );
                    break;
                }
                not_reached -= 1;
                let Some(after) = self.prove_state_at_last_committed_block(
                    &state_transition,
                    &hash,
                    &platform_state,
                ) else {
                    continue;
                };
                let pair = StateTransitionExecutionProof { before, after };
                let pair_bytes = pair.retained_bytes();
                if !fits_in_block(&mut bytes, pair_bytes, budget.bytes) {
                    tracing::debug!(
                        state_transition_hash = hex::encode(hash),
                        pair_bytes,
                        bytes,
                        "the pair of a registered state transition does not fit in what is \
                         left of the block's bytes; it is not kept"
                    );
                    continue;
                }
                proved.push((hash, pair));
            }
        } else if !pending.is_empty() {
            tracing::warn!(
                height,
                last_committed_block_height = platform_state.last_committed_block_height(),
                "the platform state is not at the block just committed; \
                 the state transitions registered for a proof are not proved"
            );
        }

        self.state_transition_execution_proofs
            .commit_block(height, proved);
    }

    /// A proof of the transition's keys in committed state, with the signature and the
    /// metadata of the last committed block in `platform_state`. The caller makes sure the
    /// committed state is that block's.
    fn prove_state_at_last_committed_block(
        &self,
        state_transition: &StateTransition,
        hash: &StateTransitionHash,
        platform_state: &PlatformState,
    ) -> Option<ProofOfStateAtBlock> {
        let platform_version = match platform_state.current_platform_version() {
            Ok(platform_version) => platform_version,
            Err(error) => {
                tracing::warn!(
                    state_transition_hash = hex::encode(hash),
                    ?error,
                    "no platform version to prove a registered state transition with"
                );
                return None;
            }
        };

        // The kind is admitted again with this side's own version: across an upgrade the block
        // after may prove it differently
        if !is_captured(state_transition, platform_version) {
            tracing::debug!(
                state_transition_hash = hex::encode(hash),
                "a registered state transition of a kind that is not proved at this block's version"
            );
            return None;
        }

        let grovedb_proof =
            match self
                .drive
                .prove_state_transition(state_transition, None, platform_version)
            {
                Ok(result) if result.is_valid() => result.into_data().ok()?,
                Ok(result) => {
                    tracing::debug!(
                        state_transition_hash = hex::encode(hash),
                        errors = ?result.errors,
                        "a registered state transition cannot be proved"
                    );
                    return None;
                }
                Err(error) => {
                    tracing::warn!(
                        state_transition_hash = hex::encode(hash),
                        ?error,
                        "failed to prove a registered state transition"
                    );
                    return None;
                }
            };

        // A client refuses a GroveDB proof envelope below its verifier's floor, and with it the
        // whole response, so a side below the floor is not made, and without it no pair is kept.
        // Each side is checked on its own: two sides of different envelope versions both above
        // the floor make a pair. A block at protocol version 11 or earlier (GroveDB version 2,
        // envelope V0) is below it, so the first block after the upgrade to 12 keeps no pair
        // and its wait answers with a proof of the current state.
        if let Err(error) =
            require_supported_grovedb_proof_envelope(&grovedb_proof, "execution proof")
        {
            tracing::debug!(
                state_transition_hash = hex::encode(hash),
                ?error,
                "a registered state transition's proof has an envelope clients refuse"
            );
            return None;
        }

        // Signed off and described by the generation of the block whose state it is
        let (proof, metadata) = self
            .committed_block_proof_and_metadata(platform_state, grovedb_proof, platform_version)
            .inspect_err(|error| {
                tracing::warn!(
                    state_transition_hash = hex::encode(hash),
                    ?error,
                    "failed to sign off the proof of a registered state transition"
                )
            })
            .ok()?;

        Some(ProofOfStateAtBlock { proof, metadata })
    }
}

/// Whether a state transition's state before and after its block is proved at this platform
/// version: a client can read the state before it, and the prover declares its proof to be of
/// a fixed set of keys, so that making it while a block is finalized costs a bounded amount of
/// work. Each side is checked with the version of the block it is of.
///
/// A batch of several items is among them where the version's merged prover takes it: its
/// keys follow from its items and their contracts and are bounded before a contract is looked
/// up. At a version that takes one item per batch no proof of such a batch can be made, and
/// it is not captured.
fn is_captured(state_transition: &StateTransition, platform_version: &PlatformVersion) -> bool {
    Drive::state_transition_prior_state_is_readable(state_transition, platform_version)
        .unwrap_or(false)
        && Drive::state_transition_proof_has_fixed_keys(state_transition, platform_version)
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::prelude::Identifier;
    use dpp::state_transition::batch_transition::batched_transition::{
        BatchedTransition, DocumentTransition,
    };
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::document_create_transition::{
        DocumentCreateTransition, DocumentCreateTransitionV0,
    };
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};

    const A: RegistrationLease = [1; 16];
    const B: RegistrationLease = [2; 16];

    fn proof_at(height: u64) -> StateTransitionExecutionProof {
        proof_of_size(height, 0)
    }

    fn proof_of_size(height: u64, grovedb_proof_bytes: usize) -> StateTransitionExecutionProof {
        let side = |height| ProofOfStateAtBlock {
            proof: Proof {
                grovedb_proof: vec![0; grovedb_proof_bytes],
                ..Default::default()
            },
            metadata: ResponseMetadata {
                height,
                ..Default::default()
            },
        };
        StateTransitionExecutionProof {
            before: side(height - 1),
            after: side(height),
        }
    }

    fn hash_of(index: usize) -> StateTransitionHash {
        let mut hash = [0; 32];
        hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
        hash
    }

    fn lease_of(index: usize) -> RegistrationLease {
        let mut lease = [0; 16];
        lease[..8].copy_from_slice(&(index as u64).to_be_bytes());
        lease
    }

    /// A batch of `items` creates of documents, in the wire form that carries several.
    fn batch_of(items: u8) -> StateTransition {
        let transitions = (1..=items)
            .map(|n| {
                BatchedTransition::Document(DocumentTransition::Create(
                    DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                        base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                            id: Identifier::from([n; 32]),
                            identity_contract_nonce: u64::from(n),
                            document_type_name: "note".to_string(),
                            data_contract_id: Identifier::from([9; 32]),
                        }),
                        entropy: [n; 32],
                        data: Default::default(),
                        prefunded_voting_balance: None,
                    }),
                ))
            })
            .collect();
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([7; 32]),
            transitions,
            ..Default::default()
        }))
    }

    #[test]
    fn should_capture_a_batch_of_several_items_where_the_version_proves_one() {
        let network = PlatformVersion::latest();
        // The version a node runs once a batch takes several items
        let mut several = network.clone();
        several.system_limits.max_transitions_in_documents_batch = 10;

        // One item is proved at either
        assert!(is_captured(&batch_of(1), network));
        assert!(is_captured(&batch_of(1), &several));

        // Several are proved where the merged prover takes them: their keys follow from the
        // items and their contracts, and are bounded before a contract is looked up
        assert!(is_captured(&batch_of(2), &several));
        assert!(is_captured(&batch_of(10), &several));
        // Not past the items a batch takes, where the prover refuses the batch
        assert!(!is_captured(&batch_of(11), &several));
        // Nor while a batch takes one item, as on the network today
        assert_eq!(network.system_limits.max_transitions_in_documents_batch, 1);
        assert!(!is_captured(&batch_of(2), network));
        // Nor without the merged prover
        let mut without_merged_prover = several.clone();
        without_merged_prover
            .drive
            .methods
            .prove
            .prove_batch_state_transition = None;
        assert!(!is_captured(&batch_of(2), &without_merged_prover));
        // A merged prover this build does not know proves nothing here
        let mut unknown_merged_prover = several.clone();
        unknown_merged_prover
            .drive
            .methods
            .prove
            .prove_batch_state_transition = Some(255);
        assert!(!is_captured(&batch_of(2), &unknown_merged_prover));

        // Before protocol version 16 no state before a block is proved, of any batch
        let before = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(!is_captured(&batch_of(1), before));
        assert!(!is_captured(&batch_of(2), before));
    }

    #[test]
    fn should_keep_a_registered_transition_until_it_is_proved() {
        let proofs = StateTransitionExecutionProofs::default();
        assert!(!proofs.has_registered());

        proofs.register([1; 32], A).expect("expected to register");
        assert!(proofs.is_registered(&[1; 32]));
        assert_eq!(proofs.get(&[1; 32]), None);

        proofs.store([1; 32], 5, proof_at(5));
        proofs.block_committed(5);

        assert!(!proofs.has_registered());
        assert_eq!(proofs.get(&[1; 32]).as_deref(), Some(&proof_at(5)));

        // The lease is held until its client releases it, and its release needs no memory
        assert_eq!(proofs.inner().registrations, 1);
        proofs.unregister(&[1; 32], &A);
        assert_eq!(proofs.inner().registrations, 0);
        assert!(proofs.inner().released.is_empty());
    }

    #[test]
    fn should_keep_a_transition_registered_while_another_lease_holds_it() {
        let proofs = StateTransitionExecutionProofs::default();

        proofs.register([1; 32], A).expect("expected to register");
        proofs.register([1; 32], B).expect("expected to register");
        assert_eq!(proofs.inner().registrations, 2);

        proofs.unregister(&[1; 32], &A);
        assert!(proofs.is_registered(&[1; 32]));

        proofs.unregister(&[1; 32], &B);
        assert!(!proofs.is_registered(&[1; 32]));
        assert_eq!(proofs.inner().registrations, 0);
    }

    #[test]
    fn should_take_and_release_a_lease_once() {
        let proofs = StateTransitionExecutionProofs::default();

        proofs.register([1; 32], A).expect("expected to register");
        proofs.register([1; 32], A).expect("expected to register");
        assert_eq!(proofs.inner().registrations, 1);

        proofs.unregister(&[1; 32], &A);
        proofs.unregister(&[1; 32], &A);
        assert_eq!(proofs.inner().registrations, 0);
    }

    #[test]
    fn should_not_take_a_registration_that_arrives_after_its_release() {
        let proofs = StateTransitionExecutionProofs::default();

        // The wait was cancelled while its registration was on its way
        proofs.unregister(&[1; 32], &A);
        assert_eq!(
            proofs.register([1; 32], A),
            Err(RegistrationRefused::LeaseReleased)
        );

        assert!(!proofs.is_registered(&[1; 32]));
        assert_eq!(proofs.inner().registrations, 0);
    }

    /// The lease of an issuer's lease with this sequence number.
    fn issued(issuer: u8, sequence: u64) -> RegistrationLease {
        let mut lease = [issuer; 16];
        lease[8..].copy_from_slice(&sequence.to_be_bytes());
        lease
    }

    #[test]
    fn should_keep_refusing_forgotten_late_registrations_and_take_fresh_ones() {
        let proofs = StateTransitionExecutionProofs::new(10);

        // Releases of completed waits need no memory, so they never fill the table
        for sequence in 0..2 * MAX_REMEMBERED_RELEASES as u64 {
            proofs
                .register([1; 32], issued(1, sequence))
                .expect("expected to register");
            proofs.unregister(&[1; 32], &issued(1, sequence));
        }
        assert!(proofs.inner().released.is_empty());

        // Cancelled waits whose registrations never arrived fill it, and one more overflows it
        let first = 10_000;
        for sequence in first..=first + MAX_REMEMBERED_RELEASES as u64 {
            proofs.unregister(&[1; 32], &issued(2, sequence));
        }
        assert_eq!(proofs.inner().released.len(), MAX_REMEMBERED_RELEASES);
        assert_eq!(proofs.inner().registrations, 0);

        // The forgotten release's late registration is still not taken, nor is a remembered one's
        assert_eq!(
            proofs.register([1; 32], issued(2, first)),
            Err(RegistrationRefused::LeaseReleased)
        );
        assert_eq!(
            proofs.register([1; 32], issued(2, first + 5)),
            Err(RegistrationRefused::LeaseReleased)
        );
        assert!(!proofs.has_registered());

        // A fresh lease of the same issuer, and one of another issuer, are taken
        assert_eq!(
            proofs.register(
                [1; 32],
                issued(2, first + 2 * MAX_REMEMBERED_RELEASES as u64)
            ),
            Ok(())
        );
        assert_eq!(proofs.register([2; 32], issued(3, 0)), Ok(()));
        assert_eq!(proofs.inner().registrations, 2);
    }

    #[test]
    fn should_tell_a_registration_below_its_issuers_low_water_mark_that_it_was_not_taken() {
        let proofs = StateTransitionExecutionProofs::new(10);

        // A wait's registration is still on its way while later waits of the same issuer are
        // cancelled before theirs arrive, until a release is forgotten and raises the mark
        let in_flight = issued(2, 5);
        for sequence in 10..=10 + MAX_REMEMBERED_RELEASES as u64 {
            proofs.unregister(&[1; 32], &issued(2, sequence));
        }

        // Its registration is refused rather than acknowledged, so the wait knows it holds
        // nothing and goes on without a pair
        assert_eq!(
            proofs.register([1; 32], in_flight),
            Err(RegistrationRefused::LeaseReleased)
        );
        assert!(!proofs.has_registered());
    }

    #[test]
    fn should_forget_an_early_release_once_it_has_refused_its_registration() {
        let proofs = StateTransitionExecutionProofs::new(10);

        // A wait's registration is still on its way while more later waits than the table
        // holds are cancelled, each release followed by its late registration
        let in_flight = issued(2, 5);
        for sequence in 10..10 + 2 * MAX_REMEMBERED_RELEASES as u64 {
            proofs.unregister(&[1; 32], &issued(2, sequence));
            assert_eq!(
                proofs.register([1; 32], issued(2, sequence)),
                Err(RegistrationRefused::LeaseReleased)
            );
        }
        // They never fill the table nor raise the issuer's mark
        assert!(proofs.inner().released.is_empty());
        assert!(proofs.inner().release_low_water_marks.is_empty());

        // So the registration still on its way is taken when it arrives
        assert_eq!(proofs.register([1; 32], in_flight), Ok(()));
    }

    #[test]
    fn should_take_a_late_registration_once_its_issuers_mark_is_forgotten() {
        let proofs = StateTransitionExecutionProofs::new(10);
        // One issuer's releases fill the table
        for sequence in 1_000..1_000 + MAX_REMEMBERED_RELEASES as u64 {
            proofs.unregister(&[1; 32], &issued(200, sequence));
        }

        // Each early release of another issuer is the lowest, so it is forgotten at once and
        // raises its issuer's mark: issuer 0's at block 10, the next ones' at block 11
        proofs.unregister(&[1; 32], &issued(0, 0));
        proofs.block_committed(11);
        for issuer in 1..=MAX_RELEASE_ISSUERS as u8 {
            proofs.unregister(&[1; 32], &issued(issuer, u64::from(issuer)));
        }
        assert_eq!(
            proofs.inner().release_low_water_marks.len(),
            MAX_RELEASE_ISSUERS
        );

        // Issuer 0's mark was the oldest when one more issuer needed one, so its late
        // registration is taken, while a kept mark still refuses its own
        assert_eq!(proofs.register([1; 32], issued(0, 0)), Ok(()));
        assert_eq!(
            proofs.register([1; 32], issued(1, 1)),
            Err(RegistrationRefused::LeaseReleased)
        );
    }

    #[test]
    fn should_forget_a_low_water_mark_after_a_lifetime() {
        let proofs = StateTransitionExecutionProofs::new(10);
        for sequence in 0..=MAX_REMEMBERED_RELEASES as u64 {
            proofs.unregister(&[1; 32], &issued(2, sequence));
        }
        assert!(!proofs.inner().release_low_water_marks.is_empty());

        proofs.block_committed(10 + REGISTRATION_LIFETIME_BLOCKS + 1);

        assert!(proofs.inner().release_low_water_marks.is_empty());
        assert!(proofs.inner().released.is_empty());
    }

    #[test]
    fn should_end_only_its_own_registration_on_a_stale_release() {
        let proofs = StateTransitionExecutionProofs::default();

        proofs.register([1; 32], A).expect("expected to register");
        proofs.unregister(&[1; 32], &A);
        // Another wait for the same transition registers after the first one ended
        proofs.register([1; 32], B).expect("expected to register");

        // The first wait's release arrives again
        proofs.unregister(&[1; 32], &A);

        assert!(proofs.is_registered(&[1; 32]));
    }

    #[test]
    fn should_remember_a_repeated_release_as_one_that_came_before_its_registration() {
        let proofs = StateTransitionExecutionProofs::default();

        proofs.register([1; 32], A).expect("expected to register");
        proofs.unregister(&[1; 32], &A);
        assert!(proofs.inner().released.is_empty());

        // The lease is no longer held, so its second release looks like one that came first
        proofs.unregister(&[1; 32], &A);

        assert!(proofs.inner().released.contains_key(&A));
        assert_eq!(
            proofs.register([1; 32], A),
            Err(RegistrationRefused::LeaseReleased)
        );
    }

    #[test]
    fn should_not_wait_for_a_proved_transition_and_keep_its_proof_when_released() {
        let proofs = StateTransitionExecutionProofs::default();

        proofs.register([1; 32], A).expect("expected to register");
        proofs.store([1; 32], 5, proof_at(5));

        // A wait that starts after the proof takes a lease, which its release then finds
        proofs.register([1; 32], B).expect("expected to register");
        assert!(!proofs.is_registered(&[1; 32]));

        proofs.unregister(&[1; 32], &A);
        proofs.unregister(&[1; 32], &B);
        assert_eq!(proofs.get(&[1; 32]).as_deref(), Some(&proof_at(5)));
        assert!(proofs.inner().released.is_empty());
    }

    #[test]
    fn should_refuse_a_registration_past_the_limit_until_one_is_released() {
        let proofs = StateTransitionExecutionProofs::default();

        for index in 0..MAX_REGISTERED_STATE_TRANSITIONS {
            proofs
                .register(hash_of(index), lease_of(index))
                .expect("expected to register");
        }
        assert_eq!(
            proofs.register([255; 32], [255; 16]),
            Err(RegistrationRefused::TooManyRegistered)
        );
        // A second lease on a registered transition is a registration too
        assert_eq!(
            proofs.register(hash_of(0), [255; 16]),
            Err(RegistrationRefused::TooManyRegistered)
        );

        proofs.unregister(&hash_of(0), &lease_of(0));

        assert_eq!(proofs.register([255; 32], [255; 16]), Ok(()));
    }

    #[test]
    fn should_expire_each_registration_on_its_own() {
        let proofs = StateTransitionExecutionProofs::new(10);
        proofs.register([1; 32], A).expect("expected to register");
        proofs.block_committed(20);
        proofs.register([1; 32], B).expect("expected to register");

        // Blocks that come fast do not cut a registration short
        proofs.block_committed(20 + REGISTRATION_LIFETIME_BLOCKS + 1);
        assert_eq!(proofs.inner().registrations, 2);

        let later = Instant::now() + SHORTEST_RETENTION;
        proofs.block_committed_at(10 + REGISTRATION_LIFETIME_BLOCKS + 1, later);
        assert!(proofs.is_registered(&[1; 32]));
        assert_eq!(proofs.inner().registrations, 1);

        proofs.block_committed_at(20 + REGISTRATION_LIFETIME_BLOCKS + 1, later);
        assert!(!proofs.is_registered(&[1; 32]));
        assert_eq!(proofs.inner().registrations, 0);
    }

    #[test]
    fn should_expire_a_registration_by_time_when_blocks_are_slow_to_come() {
        let proofs = StateTransitionExecutionProofs::new(10);
        let taken_at = Instant::now();
        proofs
            .register_at([1; 32], A, taken_at)
            .expect("expected to register");

        // Far fewer blocks than a lifetime in blocks, each minutes after the last
        proofs.block_committed_at(11, taken_at + REGISTRATION_LIFETIME);
        assert!(proofs.is_registered(&[1; 32]));

        proofs.block_committed_at(
            12,
            taken_at + REGISTRATION_LIFETIME + Duration::from_secs(1),
        );
        assert!(!proofs.is_registered(&[1; 32]));
        assert_eq!(proofs.inner().registrations, 0);
    }

    #[test]
    fn should_give_the_slots_of_timed_out_registrations_to_new_ones_between_blocks() {
        let proofs = StateTransitionExecutionProofs::new(10);
        let taken_at = Instant::now();
        // Registrations whose release never arrives, as of an rs-dapi that restarted
        for index in 0..MAX_REGISTERED_STATE_TRANSITIONS {
            proofs
                .register_at(hash_of(index), lease_of(index), taken_at)
                .expect("expected to register");
        }

        // Within their lifetime they hold every slot
        assert_eq!(
            proofs.register_at([255; 32], [255; 16], taken_at + REGISTRATION_LIFETIME),
            Err(RegistrationRefused::TooManyRegistered)
        );

        // Past it a new registration takes a slot, with no block committed in between
        let later = taken_at + REGISTRATION_LIFETIME + Duration::from_secs(1);
        assert_eq!(proofs.register_at([255; 32], [255; 16], later), Ok(()));
        assert_eq!(proofs.inner().registrations, 1);
        assert!(!proofs.is_registered(&hash_of(0)));
    }

    #[test]
    fn should_not_wait_for_a_transition_whose_registrations_ran_out_of_time_since_the_last_block() {
        let proofs = StateTransitionExecutionProofs::new(10);
        let taken_at = Instant::now();
        proofs
            .register_at([1; 32], A, taken_at)
            .expect("expected to register");
        proofs
            .register_at([2; 32], B, taken_at)
            .expect("expected to register");
        // A wait that started later still waits for the second transition
        let later = taken_at + REGISTRATION_LIFETIME;
        proofs
            .register_at([2; 32], lease_of(3), later)
            .expect("expected to register");

        // The next block comes once the first two registrations ran out of time, with no block
        // committed and no full registry to forget them before
        let waiting = proofs.waiting_hashes_at(later + Duration::from_secs(1));

        assert_eq!(waiting, HashSet::from([[2; 32]]));
        assert_eq!(proofs.inner().registrations, 1);
    }

    #[test]
    fn should_count_a_registration_lifetime_from_the_height_the_node_restarted_at() {
        // A node reopened at height 100 takes a registration before block 101
        let proofs = StateTransitionExecutionProofs::new(100);
        proofs.register([1; 32], A).expect("expected to register");

        // Block 101 does not hold the transition; it is still waiting for block 102
        proofs.block_committed(101);

        assert!(proofs.is_registered(&[1; 32]));
    }

    #[test]
    fn should_forget_a_proof_past_its_retention() {
        let proofs = StateTransitionExecutionProofs::default();
        proofs.store([1; 32], 10, proof_of_size(10, 100));
        assert_eq!(proofs.inner().proved_bytes, 200);

        let later = Instant::now() + SHORTEST_RETENTION;
        proofs.block_committed_at(10 + PROOF_RETENTION_BLOCKS, later);
        assert!(proofs.get(&[1; 32]).is_some());
        // Blocks that come fast do not cut it short
        proofs.block_committed(10 + 10 * PROOF_RETENTION_BLOCKS);
        assert!(proofs.get(&[1; 32]).is_some());

        proofs.block_committed_at(10 + PROOF_RETENTION_BLOCKS + 1, later);
        assert_eq!(proofs.get(&[1; 32]), None);
        assert_eq!(proofs.inner().proved_bytes, 0);
    }

    #[test]
    fn should_keep_a_pair_of_the_block_that_frees_the_bytes_it_needs() {
        let proofs = StateTransitionExecutionProofs::default();
        let quarter = MAX_RETAINED_PROOF_BYTES / 4;
        proofs.store([1; 32], 10, proof_of_size(10, quarter));
        proofs.store([2; 32], 10, proof_of_size(10, quarter));

        // The pairs of block 10 have had their blocks at the one whose own pair needs their bytes
        let height = 10 + PROOF_RETENTION_BLOCKS + 1;
        proofs.commit_block(height, vec![([3; 32], proof_of_size(height, quarter))]);

        assert_eq!(proofs.get(&[1; 32]), None);
        assert_eq!(proofs.get(&[2; 32]), None);
        assert!(proofs.get(&[3; 32]).is_some());
    }

    #[test]
    fn should_take_bytes_out_of_a_block_only_while_they_fit() {
        let mut taken = 0;

        assert!(fits_in_block(&mut taken, 60, 100));
        // What does not fit takes nothing, so that something smaller after it still can
        assert!(!fits_in_block(&mut taken, 41, 100));
        assert!(fits_in_block(&mut taken, 40, 100));
        assert_eq!(taken, 100);
        assert!(!fits_in_block(&mut taken, 1, 100));

        // A size past what a count can hold does not fit, and does not wrap into fitting
        let mut taken = 1;
        assert!(!fits_in_block(&mut taken, usize::MAX, usize::MAX));
        assert_eq!(taken, 1);
    }

    #[test]
    fn should_not_keep_a_pair_past_the_byte_budget() {
        let proofs = StateTransitionExecutionProofs::default();
        let half = MAX_RETAINED_PROOF_BYTES / 4;

        // Two pairs of two sides of a quarter each fill the budget
        proofs.store([1; 32], 10, proof_of_size(10, half));
        proofs.store([2; 32], 10, proof_of_size(10, half));
        proofs.register([3; 32], A).expect("expected to register");
        proofs.store([3; 32], 10, proof_of_size(10, 1));

        assert!(proofs.get(&[1; 32]).is_some());
        assert!(proofs.get(&[2; 32]).is_some());
        assert_eq!(proofs.get(&[3; 32]), None);
    }
}
