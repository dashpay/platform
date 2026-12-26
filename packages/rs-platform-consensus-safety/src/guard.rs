use std::io;
use std::time::{Duration, Instant};

use platform_consensus::machine::{SignRequest, Signatures};
use platform_consensus::{
    BlockId, BlockSeed, Commit, ConsensusError, Proposal, ProposerHeartbeat, RoundSkipVote,
    SignItem, SignatureScheme, Time, ValidatorSet, Vote, VoteType, SECOND,
};
use sha2::{Digest, Sha256};
use tracing::{debug, warn};

use crate::record::{Lock, Position, Record, RecordStep, RecordStore, SeedRecord, SignedSeed};

/// Clocks are not trusted to be closer than this, whatever the chain says. A node that starts from a
/// peer's state has only the peers' word for it.
const MIN_PRECISION: i64 = SECOND / 2;
/// The committed blocks in a row that must carry times after an earlier signer stopped.
const LATER_BLOCKS: u8 = 2;
/// How many seeds the guard remembers that it signed.
const SIGNED_SEEDS: usize = 4;

/// How long to wait for the signatures of a proposal or a vote, whatever time the round has for
/// them. Without enough votes a round has no end, so a late one is better than none. Tenderdash
/// sets no limit.
const PATIENCE: Duration = Duration::from_secs(30);

/// The quorum a validator signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quorum {
    /// The chain.
    pub chain_id: String,
    /// The quorum's type, a Dash Core `LLMQType`.
    pub quorum_type: u8,
    /// The quorum, as Dash Core prints its hash.
    pub quorum_hash: [u8; 32],
    /// This validator's share of the quorum's public key.
    pub public_key: Vec<u8>,
}

/// A request to Dash Core. Only this crate can make one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningRequest {
    quorum_type: u8,
    quorum_hash: [u8; 32],
    item: SignItem,
}

impl SigningRequest {
    /// The quorum's type.
    pub fn quorum_type(&self) -> u8 {
        self.quorum_type
    }

    /// The quorum, as Dash Core prints its hash.
    pub fn quorum_hash(&self) -> &[u8; 32] {
        &self.quorum_hash
    }

    /// The request ID and the message hash.
    pub fn item(&self) -> &SignItem {
        &self.item
    }

    /// The hash that is signed.
    pub fn sign_hash(&self) -> [u8; 32] {
        self.item.hash(self.quorum_type, &self.quorum_hash)
    }
}

/// Why a signer gave no signature.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignerError {
    /// The signer cannot be reached, is too slow, or answers with an error.
    #[error("no signature: {0}")]
    Failed(String),
    /// The signer does not know this kind of request.
    #[error("the signer cannot sign this")]
    Unsupported,
}

/// Holds the validator's key, as Dash Core does.
pub trait QuorumSigner {
    /// Signs a request within `timeout` nanoseconds.
    fn sign(&mut self, request: &SigningRequest, timeout: i64) -> Result<Vec<u8>, SignerError>;
}

impl<T: QuorumSigner + ?Sized> QuorumSigner for Box<T> {
    fn sign(&mut self, request: &SigningRequest, timeout: i64) -> Result<Vec<u8>, SignerError> {
        (**self).sign(request, timeout)
    }
}

/// Why the guard asks for no signature. The round goes on without one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// An earlier signer for this validator may have signed for this height.
    #[error("height {height} may already have been signed for")]
    NotYet { height: i64 },
    /// Another process signs for this validator.
    #[error("another process signs for this validator: {0}")]
    Stopped(String),
    /// The guard signed for a later position.
    #[error("{asked:?} comes before {signed:?}, which is signed")]
    Past { asked: Position, signed: Position },
    /// The guard signed something else at this position.
    #[error("something else is signed at {0:?}")]
    Conflict(Position),
    /// The guard signed for the seeds of later heights, and does not know whether for this one.
    #[error("the seed of height {0} comes before those that are signed")]
    PastSeed(i64),
    /// The guard signed something else for the seed of this height.
    #[error("something else is signed for the seed of height {0}")]
    SeedConflict(i64),
    /// The vote breaks the validator's lock.
    #[error("the vote breaks the lock: {0}")]
    Lock(&'static str),
    /// The request is not one a validator should make.
    #[error("{0}")]
    Invalid(String),
    /// The signer gave no signature, or one that does not verify.
    #[error(transparent)]
    Signer(#[from] SignerError),
}

impl From<ConsensusError> for Refusal {
    fn from(error: ConsensusError) -> Self {
        Self::Invalid(error.to_string())
    }
}

/// The guard cannot keep its record, so the process must stop.
#[derive(Debug, thiserror::Error)]
pub enum GuardError {
    /// The record cannot be read or written.
    #[error("the signing record: {0}")]
    Io(#[from] io::Error),
    /// The record belongs to another chain or validator.
    #[error("the signing record belongs to another chain or validator")]
    WrongRecord,
    /// A record is only made for the first height of a chain that has none.
    #[error("a new signing record needs a new chain")]
    NotNew,
}

/// How the guard knows that nobody else signs for the heights to come.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Permission {
    /// It has a record of its own.
    Recorded(Box<Record>),
    /// It has none, and waits for blocks from after the time any earlier signer stopped.
    Waiting {
        /// No other signer ran after this time.
        since: Time,
        /// The last committed height that was seen, and how many blocks up to it are later.
        seen: Option<(i64, u8)>,
        /// The last height with a vote of this validator that came from the network.
        voted: i64,
    },
}

/// Decides what a validator signs, and records it before it does.
pub struct Guard<R, S> {
    store: R,
    signer: S,
    chain_id: String,
    pro_tx_hash: [u8; 32],
    permission: Permission,
    opened: Time,
    /// Whether the record only stands on the word of an operator that the chain is new.
    is_new_chain: bool,
}

impl<R: RecordStore, S: QuorumSigner> Guard<R, S> {
    /// A guard for a validator that signs from `now` on. Any other signer for the same validator
    /// must have stopped, and a record is only good when no other signer ran since it was
    /// written: delete it before coming back from Tenderdash.
    pub fn open(
        mut store: R,
        signer: S,
        chain_id: &str,
        pro_tx_hash: [u8; 32],
        now: Time,
    ) -> Result<Self, GuardError> {
        let permission = match store.load()? {
            Some(record) if record.chain_id != chain_id || record.pro_tx_hash != pro_tx_hash => {
                return Err(GuardError::WrongRecord)
            }
            Some(record) => Permission::Recorded(Box::new(record)),
            None => Permission::Waiting {
                since: now,
                seen: None,
                voted: 0,
            },
        };
        Ok(Self {
            opened: now,
            is_new_chain: false,
            store,
            signer,
            chain_id: chain_id.to_string(),
            pro_tx_hash,
            permission,
        })
    }

    /// Makes the record of a validator that signs for a new chain from its first height. An
    /// operator has to ask for this. When blocks from before the start of this program show that
    /// the chain is not new after all, the record goes, and the guard waits as without one.
    pub fn start_new_chain(
        &mut self,
        initial_height: i64,
        last_height: i64,
    ) -> Result<(), GuardError> {
        let record = Record::beginning(&self.chain_id, self.pro_tx_hash, initial_height);
        if last_height != 0 || self.record().is_some_and(|held| *held != record) {
            return Err(GuardError::NotNew);
        }
        self.keep(record)?;
        self.is_new_chain = true;
        Ok(())
    }

    /// The record, once there is one.
    pub fn record(&self) -> Option<&Record> {
        match &self.permission {
            Permission::Recorded(record) => Some(record),
            Permission::Waiting { .. } => None,
        }
    }

    fn keep(&mut self, record: Record) -> Result<(), GuardError> {
        self.store.save(&record)?;
        self.permission = Permission::Recorded(Box::new(record));
        Ok(())
    }

    /// Tells the guard of a committed block, with the time in its header and the precision in
    /// force at its height. Without a record this is what lets it sign one day.
    ///
    /// A block's time is taken from its proposer's clock, which others check. Two blocks in a row
    /// with times clearly after `since` show that the heights after them began when no other
    /// signer ran.
    pub fn follow_commit(
        &mut self,
        height: i64,
        time: Time,
        precision: i64,
        now: Time,
    ) -> Result<(), GuardError> {
        let precision = precision.max(MIN_PRECISION);
        self.doubt_new_chain(height, time.plus(precision).plus(precision))?;
        let Permission::Waiting { since, seen, voted } = &mut self.permission else {
            return Ok(());
        };
        if seen.is_some_and(|(last, _)| height <= last) {
            return Ok(());
        }
        if time > now.plus(precision) {
            // This node's clock is behind, and so may `since` be.
            *since = (*since).max(time);
            *seen = Some((height, 0));
            return Ok(());
        }
        let margin = precision;
        let is_later = time > since.plus(precision).plus(margin);
        let in_row = match *seen {
            Some((last, count)) if last.checked_add(1) == Some(height) => count,
            _ => 0,
        };
        let count = if is_later {
            in_row.saturating_add(1)
        } else {
            0
        };
        *seen = Some((height, count));
        // The record outlives a restart, so that a network whose nodes all stop at once goes on.
        // All of the later blocks have to be above what is known to be signed.
        let is_free = height.saturating_sub(LATER_BLOCKS.into()) >= *voted;
        match height
            .checked_add(1)
            .filter(|_| is_free && count >= LATER_BLOCKS)
        {
            Some(next) => self.keep(Record::beginning(&self.chain_id, self.pro_tx_hash, next)),
            None => Ok(()),
        }
    }

    /// Drops the record of a new chain when a block other than the first, whose time is that of
    /// the genesis, is from before `latest` and that is before the start.
    fn doubt_new_chain(&mut self, height: i64, latest: Time) -> Result<(), GuardError> {
        let Some(record) = self.record().filter(|_| self.is_new_chain) else {
            return Ok(());
        };
        let has_signed = record.position.step != RecordStep::Start;
        if has_signed || height <= record.position.height || latest >= self.opened {
            return Ok(());
        }
        warn!(
            height,
            "this chain is not new, and this validator may have voted on it"
        );
        self.is_new_chain = false;
        self.store.clear()?;
        self.permission = Permission::Waiting {
            since: self.opened,
            seen: None,
            voted: 0,
        };
        Ok(())
    }

    /// Whether the guard signs for a height at all. What needs no record of its own asks this.
    pub fn may_sign_for(&self, height: i64) -> bool {
        match &self.permission {
            Permission::Recorded(record) => {
                record.stopped.is_none() && height >= record.position.height
            }
            Permission::Waiting { .. } => false,
        }
    }

    /// Tells the guard of a vote of this validator that came from the network. One the
    /// guard did not ask for shows that another process signs for the validator. The guard
    /// signs nothing after that, or without a record waits all over again.
    pub fn follow_own_vote(
        &mut self,
        bls: &dyn SignatureScheme,
        quorum: &Quorum,
        vote: &Vote,
        now: Time,
    ) -> Result<(), GuardError> {
        if vote.pro_tx_hash != self.pro_tx_hash || quorum.chain_id != self.chain_id {
            return Ok(());
        }
        let position = position_of(vote);
        let foreign = match &self.permission {
            Permission::Recorded(record) => {
                // Without a digest the record says itself that somebody signed there.
                let is_known = record.digest != [0; 32];
                position > record.position
                    || (position == record.position
                        && is_known
                        && !is_recorded(record, quorum, vote))
            }
            Permission::Waiting { seen, voted, .. } => {
                vote.height > *voted && seen.is_none_or(|(last, _)| vote.height > last)
            }
        };
        let lock = self.forgotten_lock(vote).filter(|_| !foreign);
        let sign_hash = quorum.request(vote.sign_item(&quorum.chain_id)).sign_hash();
        // Anybody can make up a vote, but not its signature.
        if !(foreign || lock.is_some())
            || !bls.verify(&quorum.public_key, &sign_hash, &vote.signature)
        {
            return Ok(());
        }
        match &mut self.permission {
            Permission::Recorded(record) if lock.is_some() => {
                warn!(
                    ?position,
                    "a vote from before tells what this validator is locked on"
                );
                let record = Record {
                    lock,
                    ..Record::clone(record)
                };
                self.keep(record)
            }
            Permission::Recorded(record) => {
                let reason = format!("a vote at {position:?} is not from here");
                let record = Record {
                    stopped: Some(record.stopped.clone().unwrap_or(reason)),
                    ..Record::clone(record)
                };
                self.keep(record)
            }
            Permission::Waiting { since, seen, voted } => {
                *voted = vote.height;
                // The heights after the first later block began when no other signer was to run.
                if seen.is_some_and(|(_, later)| later > 0) {
                    warn!(?position, "another process signs for this validator");
                    (*since, *seen) = ((*since).max(now), None);
                }
                Ok(())
            }
        }
    }

    /// The lock that a precommit of this validator shows, when the record has none as new. That is
    /// so after the record was lost, and an operator vouched for a later round.
    fn forgotten_lock(&self, vote: &Vote) -> Option<Lock> {
        let record = self.record()?;
        let is_older = position_of(vote) <= record.position;
        let is_lock = vote.vote_type == VoteType::Precommit && !vote.block_id.is_nil();
        let held = record.lock.as_ref().map(|lock| lock.round);
        (is_lock
            && is_older
            && vote.height == record.position.height
            && held.is_none_or(|held| held < vote.round))
        .then(|| Lock::new(vote.round, &vote.block_id))
    }

    /// Signs what the state machine asks for, or says why not.
    pub fn sign(
        &mut self,
        bls: &dyn SignatureScheme,
        quorum: &Quorum,
        request: SignRequest<'_>,
        timeout: i64,
    ) -> Result<Result<Signatures, Refusal>, GuardError> {
        let plan = match request {
            SignRequest::Proposal(proposal) => self.plan_proposal(quorum, proposal),
            SignRequest::Vote {
                vote,
                lock,
                pol_round,
            } => self.plan_vote(quorum, vote, lock, pol_round),
            SignRequest::SeedShare { commit, validators } => {
                return self.sign_seed(bls, quorum, commit, validators, timeout)
            }
        };
        let (record, requests) = match plan {
            Ok(plan) => plan,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let (position, digest) = (record.position, record.digest);
        // The record goes first. A signature that then fails can be asked for again, as the same
        // request gives the same signature.
        if self.record() != Some(&record) {
            self.keep(record)?;
        }
        debug!(?position, digest = hex::encode(digest), "signing");
        let timeout = PATIENCE.max(Duration::from_nanos(timeout.max(0) as u64));
        Ok(self.ask(bls, quorum, &requests, timeout))
    }

    /// Asks once more for the signatures of the last vote that was recorded, and of no other.
    pub fn sign_again(
        &mut self,
        bls: &dyn SignatureScheme,
        quorum: &Quorum,
        vote: &Vote,
        lock: Option<(i32, &BlockId)>,
        pol_round: i32,
        timeout: i64,
    ) -> Result<Signatures, Refusal> {
        let (record, requests) = self.plan_vote(quorum, vote, lock, pol_round)?;
        if self.record() != Some(&record) {
            return Err(Refusal::Invalid("a vote that was never asked for".into()));
        }
        let timeout = Duration::from_nanos(timeout.max(0) as u64);
        self.ask(bls, quorum, &requests, timeout)
    }

    /// Signs this validator's share of the seed of a decided block. It needs no record of votes: the
    /// request names no round and holds only what the commit proves, and a block that is decided is
    /// the only one at its height.
    fn sign_seed(
        &mut self,
        bls: &dyn SignatureScheme,
        quorum: &Quorum,
        commit: &Commit,
        validators: &ValidatorSet,
        timeout: i64,
    ) -> Result<Result<Signatures, Refusal>, GuardError> {
        let height = commit.height;
        if quorum.chain_id != self.chain_id || quorum.quorum_hash != validators.quorum_hash {
            let reason = "another chain or quorum".to_string();
            return Ok(Err(Refusal::Invalid(reason)));
        }
        let is_decided =
            validators.verify_commit(bls, &self.chain_id, &commit.block_id, height, commit);
        if let Err(error) = is_decided {
            return Ok(Err(error.into()));
        }
        let item = BlockSeed::sign_item(&self.chain_id, height, &commit.block_id);
        let requests = [quorum.request(item)];
        let digest = digest(&requests);
        let mut record = match self.store.load_seeds()? {
            Some(record) => record,
            None => SeedRecord {
                chain_id: self.chain_id.clone(),
                pro_tx_hash: self.pro_tx_hash,
                signed: Vec::new(),
            },
        };
        if record.chain_id != self.chain_id || record.pro_tx_hash != self.pro_tx_hash {
            return Err(GuardError::WrongRecord);
        }
        let signed = &mut record.signed;
        match signed.iter().find(|signed| signed.height == height) {
            Some(known) if known.digest != digest => {
                return Ok(Err(Refusal::SeedConflict(height)));
            }
            // The same request gives the same signature.
            Some(_) => {}
            None if signed.first().is_some_and(|lowest| height < lowest.height) => {
                return Ok(Err(Refusal::PastSeed(height)));
            }
            None => {
                signed.push(SignedSeed { height, digest });
                signed.sort_by_key(|signed| signed.height);
                if signed.len() > SIGNED_SEEDS {
                    signed.remove(0);
                }
                self.store.save_seeds(&record)?;
            }
        }
        debug!(height, digest = hex::encode(digest), "signing a seed");
        let timeout = Duration::from_nanos(timeout.max(0) as u64);
        Ok(self.ask(bls, quorum, &requests, timeout))
    }

    fn ask(
        &mut self,
        bls: &dyn SignatureScheme,
        quorum: &Quorum,
        requests: &[SigningRequest],
        timeout: Duration,
    ) -> Result<Signatures, Refusal> {
        let mut signatures = Vec::with_capacity(requests.len());
        let deadline = Instant::now() + timeout;
        for request in requests {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = i64::try_from(left.as_nanos()).unwrap_or(i64::MAX);
            signatures.push(sign(&mut self.signer, bls, quorum, request, timeout)?);
        }
        let signature = signatures.remove(0);
        Ok(Signatures {
            signature,
            extensions: signatures,
        })
    }

    fn plan_proposal(
        &self,
        quorum: &Quorum,
        proposal: &Proposal,
    ) -> Result<(Record, Vec<SigningRequest>), Refusal> {
        if !proposal.block_id.is_complete() {
            return Err(Refusal::Invalid("a proposal without a block".to_string()));
        }
        let position = Position {
            height: proposal.height,
            round: proposal.round,
            step: RecordStep::Proposal,
        };
        let requests = vec![quorum.request(proposal.sign_item(&quorum.chain_id))];
        self.check(quorum, position, digest(&requests), requests)
    }

    fn plan_vote(
        &self,
        quorum: &Quorum,
        vote: &Vote,
        lock: Option<(i32, &BlockId)>,
        pol_round: i32,
    ) -> Result<(Record, Vec<SigningRequest>), Refusal> {
        if vote.pro_tx_hash != self.pro_tx_hash {
            return Err(Refusal::Invalid("another validator's vote".to_string()));
        }
        if !vote.block_id.is_nil() && !vote.block_id.is_complete() {
            return Err(Refusal::Invalid("half a block ID".to_string()));
        }
        let may_extend = vote.vote_type == VoteType::Precommit && !vote.block_id.is_nil();
        if !may_extend && !vote.extensions.is_empty() {
            return Err(Refusal::Invalid(
                "extensions on a vote for nothing".to_string(),
            ));
        }
        let requests = vote_requests(quorum, vote)?;
        let (mut record, requests) =
            self.check(quorum, position_of(vote), digest(&requests), requests)?;
        if vote.block_id.is_nil() {
            return Ok((record, requests));
        }
        let voted = Lock::new(vote.round, &vote.block_id);
        match vote.vote_type {
            VoteType::Prevote => {
                if let Some(held) = &record.lock {
                    let is_same = held.block_id() == vote.block_id;
                    if !is_same && !(held.round..vote.round).contains(&pol_round) {
                        return Err(Refusal::Lock("a prevote for another block"));
                    }
                }
            }
            VoteType::Precommit => {
                if lock != Some((vote.round, &vote.block_id)) {
                    return Err(Refusal::Lock("a precommit without a lock on its block"));
                }
                record.lock = Some(voted);
            }
        }
        Ok((record, requests))
    }

    /// Checks a request against the record, and gives the record it would leave.
    fn check(
        &self,
        quorum: &Quorum,
        position: Position,
        digest: [u8; 32],
        requests: Vec<SigningRequest>,
    ) -> Result<(Record, Vec<SigningRequest>), Refusal> {
        if quorum.chain_id != self.chain_id {
            return Err(Refusal::Invalid("another chain".to_string()));
        }
        let height = position.height;
        if height <= 0 || position.round < 0 {
            return Err(Refusal::Invalid("no such height or round".to_string()));
        }
        let lock = match &self.permission {
            Permission::Waiting { .. } => return Err(Refusal::NotYet { height }),
            Permission::Recorded(record) => {
                if let Some(reason) = &record.stopped {
                    return Err(Refusal::Stopped(reason.clone()));
                }
                if position < record.position {
                    return Err(Refusal::Past {
                        asked: position,
                        signed: record.position,
                    });
                }
                if position == record.position && digest != record.digest {
                    return Err(Refusal::Conflict(position));
                }
                record
                    .lock
                    .clone()
                    .filter(|_| record.position.height == height)
            }
        };
        let record = Record {
            chain_id: self.chain_id.clone(),
            pro_tx_hash: self.pro_tx_hash,
            position,
            digest,
            lock,
            stopped: None,
        };
        Ok((record, requests))
    }
}

impl Quorum {
    fn request(&self, item: SignItem) -> SigningRequest {
        SigningRequest {
            quorum_type: self.quorum_type,
            quorum_hash: self.quorum_hash,
            item,
        }
    }

    /// What a [`Record`] has as the digest of a proposal.
    pub fn proposal_digest(&self, proposal: &Proposal) -> [u8; 32] {
        digest(&[self.request(proposal.sign_item(&self.chain_id))])
    }

    /// What a [`Record`] has as the digest of a vote.
    pub fn vote_digest(&self, vote: &Vote) -> Result<[u8; 32], ConsensusError> {
        Ok(digest(&vote_requests(self, vote)?))
    }

    /// Signs a heartbeat. It needs no record: heartbeats say nothing that can conflict, and
    /// nobody can take one for a vote.
    pub fn sign_heartbeat(
        &self,
        signer: &mut dyn QuorumSigner,
        bls: &dyn SignatureScheme,
        heartbeat: &ProposerHeartbeat,
        timeout: i64,
    ) -> Result<Vec<u8>, SignerError> {
        let request = self.request(heartbeat.sign_item(&self.chain_id));
        sign(signer, bls, self, &request, timeout)
    }

    /// Signs a vote to skip a round. It needs no record: there is only one such vote a round.
    pub fn sign_round_skip(
        &self,
        signer: &mut dyn QuorumSigner,
        bls: &dyn SignatureScheme,
        vote: &RoundSkipVote,
        timeout: i64,
    ) -> Result<Vec<u8>, SignerError> {
        let request = self.request(vote.sign_item(&self.chain_id));
        sign(signer, bls, self, &request, timeout)
    }
}

fn sign<S: QuorumSigner + ?Sized>(
    signer: &mut S,
    bls: &dyn SignatureScheme,
    quorum: &Quorum,
    request: &SigningRequest,
    timeout: i64,
) -> Result<Vec<u8>, SignerError> {
    let signature = signer.sign(request, timeout)?;
    if bls.verify(&quorum.public_key, &request.sign_hash(), &signature) {
        Ok(signature)
    } else {
        Err(SignerError::Failed(
            "the signature does not verify".to_string(),
        ))
    }
}

fn position_of(vote: &Vote) -> Position {
    Position {
        height: vote.height,
        round: vote.round,
        step: match vote.vote_type {
            VoteType::Prevote => RecordStep::Prevote,
            VoteType::Precommit => RecordStep::Precommit,
        },
    }
}

/// Whether a vote at the place of a record is for what was signed there. Its signature covers the
/// block and not the extensions, which anybody can change.
fn is_recorded(record: &Record, quorum: &Quorum, vote: &Vote) -> bool {
    match &record.lock {
        Some(lock) if vote.vote_type == VoteType::Precommit && lock.round == vote.round => {
            lock.block_id() == vote.block_id
        }
        _ => {
            let request = quorum.request(vote.sign_item(&quorum.chain_id));
            digest(&[request]) == record.digest
        }
    }
}

fn vote_requests(quorum: &Quorum, vote: &Vote) -> Result<Vec<SigningRequest>, ConsensusError> {
    let mut requests = vec![quorum.request(vote.sign_item(&quorum.chain_id))];
    let items = vote.extension_sign_items(&quorum.chain_id)?;
    requests.extend(items.into_iter().map(|item| quorum.request(item)));
    Ok(requests)
}

/// What tells apart everything signed at one position.
fn digest(requests: &[SigningRequest]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for request in requests {
        hasher.update(request.sign_hash());
    }
    hasher.finalize().into()
}
