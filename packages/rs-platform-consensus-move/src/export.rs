use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use platform_consensus::machine::{Input, Step, Timeout};
use platform_consensus::proto::abci::ValidatorSetUpdate;
use platform_consensus::proto::state::{State, ValidatorsInfo, Version};
use platform_consensus::proto::types as pb;
use platform_consensus::proto::version::Consensus;
use platform_consensus::{Bls, ChainState, Message as ConsensusMessage, Time, SECOND};
use platform_consensus_node::{read_log, Logged, RocksDatabase, Store};
use platform_consensus_safety::{Position, Record, RecordStep, RecordStore};
use prost::Message;
use sha2::{Digest, Sha256};
use tracing::info;

use crate::error::{at, MoveError};
use crate::import::{Node, NEWS};
use crate::keys::{self, key, text_key};
use crate::level::{Finished, Level};
use crate::place::{replace, Owner, Places};
use crate::signed::{self, Signed};
use crate::source::{
    self, read_meta, Locks, ParamsInfo, Responses, BLOCKS, CHECKPOINT, EVIDENCE, STATES,
    WITNESSES_OMITTED, WITNESSES_VALIDATED,
};
use crate::wal::{Entry, Wal};

/// The version that Tenderdash is told wrote its state, which nothing depends on.
const SOFTWARE: &str = "2.0.0";
const BLOCK_VERSION: u64 = 14;
/// The first field of a message, with nothing in it.
const NO_PARAMS: [u8; 2] = [0x0a, 0];
/// The first consensus version that Tenderdash 2 does not know.
const WITNESS_VERSION: i32 = 3;
/// The file that names the heights which Tenderdash's index of transactions lacks.
const MISSING_INDEX: &str = "missing-index";
/// Why the engine signs nothing any more.
pub(crate) const MOVED: &str = "this validator went back to Tenderdash";

/// What an export did, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exported {
    /// There was nothing to do.
    Nothing(String),
    /// Tenderdash can go on where the engine stopped.
    Done {
        /// The last height with a block.
        last: i64,
        /// How many blocks were added to Tenderdash's.
        added: i64,
        /// Whether Tenderdash 2 cannot run the chain.
        needs_version_3: bool,
    },
}

impl Display for Exported {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nothing(reason) => write!(formatter, "Nothing to export: {reason}."),
            Self::Done {
                last,
                added,
                needs_version_3,
            } => {
                writeln!(
                    formatter,
                    "Tenderdash has the blocks up to height {last}, {added} of them new."
                )?;
                if *needs_version_3 {
                    writeln!(
                        formatter,
                        "The chain has consensus version 3, which only Tenderdash 3 can run."
                    )?;
                }
                if *added > 0 {
                    writeln!(
                        formatter,
                        "Its index of transactions lacks the new blocks. `tenderdash \
                         reindex-event` adds them, with the `--start-height` and `--end-height` \
                         in the file `{MISSING_INDEX}`. Without an end it does nothing."
                    )?;
                }
                write!(
                    formatter,
                    "The engine does not start from this directory again before the next `import`."
                )
            }
        }
    }
}

/// The parameters as Tenderdash 2 stores them. Later ones have no version of the application
/// there, and pass over it.
#[derive(Clone, PartialEq, Message)]
struct StoredParams {
    #[prost(message, optional, tag = "1")]
    block: Option<pb::BlockParams>,
    #[prost(message, optional, tag = "2")]
    evidence: Option<pb::EvidenceParams>,
    #[prost(message, optional, tag = "3")]
    validator: Option<pb::ValidatorParams>,
    #[prost(message, optional, tag = "4")]
    version: Option<StoredVersion>,
    #[prost(message, optional, tag = "5")]
    synchrony: Option<pb::SynchronyParams>,
    #[prost(message, optional, tag = "6")]
    timeout: Option<pb::TimeoutParams>,
    #[prost(message, optional, tag = "7")]
    abci: Option<pb::AbciParams>,
}

#[derive(Clone, PartialEq, Message)]
struct StoredVersion {
    #[prost(uint64, tag = "1")]
    app: u64,
    #[prost(int32, tag = "2")]
    consensus: i32,
}

impl StoredParams {
    /// The parameters of a height. Those that the engine stored itself lack the version of the
    /// application, which the header has too.
    fn at(store: &Store, height: i64) -> Result<Option<Self>, MoveError> {
        let Some(encoded) = store.encoded_params(height)? else {
            return Ok(None);
        };
        let mut params: Self = source::decode(height, "parameters", &encoded)?;
        let version = params.version.get_or_insert_default();
        if version.app == 0 && version.consensus < WITNESS_VERSION {
            version.app = app_version(store, height)?;
        }
        Ok(Some(params))
    }
}

/// The version of the application at a height, by its header or else the one before.
fn app_version(store: &Store, height: i64) -> Result<u64, MoveError> {
    let meta = match store.meta(height)? {
        Some(meta) => Some(meta),
        None => store.meta(height - 1)?,
    };
    let version = meta.and_then(|meta| meta.header?.version);
    Ok(version.map_or(0, |version| version.app))
}

/// What of an answer decides whether Tenderdash stores validators or parameters anew.
#[derive(Clone, PartialEq, Message)]
struct Updates {
    #[prost(message, optional, tag = "4")]
    params: Option<StoredParams>,
    #[prost(message, optional, tag = "5")]
    validators: Option<ValidatorSetUpdate>,
}

/// Writes the engine's blocks and state where a stopped Tenderdash finds them, so that it goes on
/// where the engine stopped. What Tenderdash has already stays. From then on the engine signs
/// nothing here, until the next import.
pub fn export(node: &Node<'_>) -> Result<Exported, MoveError> {
    let places = node.places;
    if !places.blocks().exists() {
        let place = places.engine.display();
        return Ok(Exported::Nothing(format!(
            "the engine has no blocks in {place}"
        )));
    }
    places.check_backend()?;
    if places.owner()? == Some(Owner::Tenderdash) {
        return Ok(Exported::Nothing(
            "Tenderdash has everything already".to_string(),
        ));
    }
    let _locks = Locks::take(&places.data)?;
    let mut record_store = places.stop_engine()?;
    let store = Store::new(Arc::new(RocksDatabase::open(&places.blocks())?));
    let state = store.state(&Bls)?;
    let range = store.range()?;
    let last = range.map_or(0, |(_, last)| last);

    let mut blocks = open(places, BLOCKS)?;
    let mut states = open(places, STATES)?;
    let theirs = last_block(&mut blocks)?;
    if theirs > last {
        if last > 0 && !agree(&store, &mut blocks, last)? {
            return Err(another_block(places, last));
        }
        places.set_owner(Owner::Tenderdash)?;
        return Ok(Exported::Nothing(format!(
            "Tenderdash has the blocks up to height {theirs}, and the engine's end at {last}"
        )));
    }
    check_blocks(places, &store, &mut blocks, theirs)?;

    let log = Log::read(node, &store, state.as_ref(), last)?;
    let record = record_store.load()?;
    // Without a record the engine signed nothing.
    let was_idle = record.is_none() && is_later_than_idle(places, &store, state.as_ref(), last)?;
    if node.voter.is_some() && !was_idle {
        check_signatures(record.as_ref(), &log, last > theirs)?;
    }

    let mut finished = Vec::new();
    if let Some((first, _)) = range.filter(|_| last > theirs) {
        let first = match theirs {
            0 => store.oldest()?.unwrap_or(first),
            theirs => theirs + 1,
        };
        info!(first, last, "writing blocks for Tenderdash");
        write_blocks(&store, &mut blocks, first, last)?;
        finished.push(blocks.finish()?);
    }
    let their_state = states.get(&key(&[keys::STATE]))?;
    let their_state = their_state
        .map(|bytes| source::decode::<State>(theirs, "state", &bytes))
        .transpose()?;
    let decided = state.as_ref().map_or(0, |state| state.last_height);
    let their_height = their_state
        .as_ref()
        .map_or(0, |state| state.last_block_height);
    if last > their_height {
        info!(height = decided, "writing the state for Tenderdash");
        let first = match their_height {
            0 => range.map_or(1, |(first, _)| first),
            height => height + 1,
        };
        write_responses(&store, &mut states, first, last)?;
        if let Some(state) = state.as_ref().filter(|_| decided > their_height) {
            write_state(&store, &mut states, state, their_state)?;
        }
        finished.push(states.finish()?);
    }
    finished.push(write_evidence(places, &store)?);
    drop(store);

    // From here on Tenderdash can sign, and the engine must not. Tenderdash's log goes first: it
    // must not start with the blocks and without what was signed after them.
    places.set_owner(Owner::Nobody)?;
    if let Some(record) = &record {
        // A node that is no validator now can be one again, and another process may still vote.
        let reason = record.stopped.clone();
        record_store.save(&Record {
            stopped: Some(reason.unwrap_or_else(|| MOVED.to_string())),
            ..record.clone()
        })?;
    }
    // A log that cannot tell what was signed has to stay like that, for the next import.
    if node.voter.is_none() || record.is_some() || was_idle {
        log.write(&Wal::new(&places.wal), last > theirs)?;
    }
    if let Some((path, record)) = places.sign_state.as_ref().zip(record.as_ref()) {
        write_sign_state(path, record)?;
    }
    if last > theirs {
        let first = theirs.max(range.map_or(0, |(first, _)| first - 1)) + 1;
        note_missing_index(places, first, last)?;
    }
    finished.into_iter().try_for_each(Finished::publish)?;
    if places.scratch().exists() {
        fs::remove_dir_all(places.scratch())?;
    }
    places.set_owner(Owner::Tenderdash)?;
    Ok(Exported::Done {
        last,
        added: (last - theirs.max(range.map_or(0, |(first, _)| first - 1))).max(0),
        needs_version_3: state
            .is_some_and(|state| state.params.consensus_version >= WITNESS_VERSION),
    })
}

fn open(places: &Places, name: &str) -> Result<Level, MoveError> {
    Level::open(&places.data.join(name), &places.scratch().join(name))
}

/// Tenderdash's last height with a block.
fn last_block(blocks: &mut Level) -> Result<i64, MoveError> {
    // The commit of the last block names its height.
    let Some(commit) = blocks.get(&key(&[keys::SEEN_COMMIT]))? else {
        return Ok(0);
    };
    let commit: pb::Commit = source::decode(0, "last commit", &commit)?;
    let has_block = |height: i64, blocks: &mut Level| -> Result<bool, MoveError> {
        let meta = blocks.get(&key(&[keys::BLOCK_META, height]))?;
        let meta = meta.map(|bytes| read_meta(height, &bytes)).transpose()?;
        Ok(meta.is_some_and(|meta| !meta.is_header))
    };
    // After a start from a snapshot there is a commit before there is a block.
    match has_block(commit.height, blocks)? {
        true => Ok(commit.height),
        false => Ok(0),
    }
}

fn another_block(places: &Places, height: i64) -> MoveError {
    let place = places.data.display();
    MoveError::refused(format!(
        "Tenderdash has another block at height {height} in {place} than the engine"
    ))
}

/// Whether both have the same block at a height.
fn agree(store: &Store, blocks: &mut Level, height: i64) -> Result<bool, MoveError> {
    let theirs = match blocks.get(&key(&[keys::BLOCK_META, height]))? {
        Some(bytes) => read_meta(height, &bytes)?.block_id,
        None => None,
    };
    let ours = match store.meta(height)? {
        Some(meta) => meta.block_id,
        // The next block names it too.
        None => {
            let next = store.meta(height + 1)?.and_then(|meta| meta.header);
            next.and_then(|header| header.last_block_id)
        }
    };
    Ok(theirs.is_some() && theirs == ours)
}

/// Checks that the engine's blocks continue Tenderdash's.
fn check_blocks(
    places: &Places,
    store: &Store,
    blocks: &mut Level,
    theirs: i64,
) -> Result<(), MoveError> {
    if theirs == 0 {
        return Ok(());
    }
    let first = store.range()?.map_or(0, |(first, _)| first);
    if first > theirs + 1 {
        let place = places.data.display();
        return Err(MoveError::refused(format!(
            "Tenderdash's blocks in {place} end at height {theirs}, and the engine's begin at \
             {first}. Move {BLOCKS} and {STATES} away to have all of the engine's written"
        )));
    }
    match agree(store, blocks, theirs)? {
        true => Ok(()),
        false => Err(another_block(places, theirs)),
    }
}

/// What the engine was told at the height in progress.
struct Log {
    height: i64,
    /// The height before it, or 0.
    last: i64,
    /// Whether the engine was there at all.
    has_begun: bool,
    /// What it took over there.
    handed_over: Vec<Entry>,
    /// What it was told itself.
    entries: Vec<Entry>,
    /// What this validator signed there and everybody can know.
    signed: Vec<Position>,
    /// Why Tenderdash cannot go on from there, if it cannot.
    problem: Option<&'static str>,
}

impl Log {
    fn read(
        node: &Node<'_>,
        store: &Store,
        state: Option<&ChainState>,
        last: i64,
    ) -> Result<Self, MoveError> {
        let height = match last {
            0 => node.initial_height,
            last => last + 1,
        };
        let mut log = Self {
            height,
            last,
            has_begun: false,
            handed_over: Vec::new(),
            entries: Vec::new(),
            signed: Vec::new(),
            problem: None,
        };
        // A block without the state after it was decided, and nothing came after it.
        let decided = state.map_or(0, |state| state.last_height);
        if store.range()?.is_some() && decided < last {
            return Ok(log);
        }
        let handover = read(&node.places.handover(height))?.unwrap_or_default();
        let path = node.places.log().join(format!("{height:020}.log"));
        let own = read(&path)?;
        log.has_begun = own.is_some();
        log.handed_over = log.follow(&handover);
        log.entries = log.follow(&own.unwrap_or_default());
        Ok(log)
    }

    /// Reads what is in a log as Tenderdash has it in its own.
    fn follow(&mut self, bytes: &[u8]) -> Vec<Entry> {
        let mut entries = Vec::new();
        let mut round = 0;
        for logged in read_log(bytes) {
            match logged {
                Logged::NotSigned => {
                    self.problem = Some("asked for a signature that did not come");
                }
                Logged::Input(input) => {
                    if matches!(*input, Input::Signed { .. }) {
                        self.problem = Some("does not know what became of its last signature");
                    }
                    self.signed
                        .extend(Signed::of(&input).map(|signed| signed.position()));
                    entries.extend(entry(self.height, &mut round, *input));
                }
            }
        }
        entries
    }

    /// Writes Tenderdash's log of the height in progress.
    fn write(&self, wal: &Wal, has_new_blocks: bool) -> Result<(), MoveError> {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = Time(since.map_or(0, |since| since.as_nanos() as i128)).canonical();
        if has_new_blocks || !wal.has_end(self.last)? {
            let entries = [&self.handed_over[..], &self.entries[..]].concat();
            wal.begin(self.last, &entries, now)?;
        } else if self.has_begun {
            // What the engine took over is there already.
            wal.append(&self.entries, now)?;
        }
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// An input as Tenderdash logs it. What only matters to the engine gives nothing.
fn entry(height: i64, round: &mut i32, input: Input) -> Option<Entry> {
    match &input {
        Input::Timeout(timeout) if timeout.step == Step::PrecommitWait => {
            *round = (*round).max(timeout.round.saturating_add(1));
        }
        Input::Message {
            message: ConsensusMessage::RoundSkipCertificate(certificate),
            ..
        } => *round = (*round).max(certificate.round.saturating_add(1)),
        Input::FirstRound => {
            return Some(Entry::Input(Input::Timeout(Timeout {
                duration: 0,
                height,
                round: 0,
                step: Step::NewHeight,
            })));
        }
        // Tenderdash logs only where these lead.
        Input::TransactionsAvailable => {
            return Some(Entry::Step {
                height,
                round: *round,
                step: Step::Propose.name().to_string(),
            });
        }
        _ => {}
    }
    matches!(input, Input::Timeout(_) | Input::Message { .. }).then_some(Entry::Input(input))
}

/// Whether the engine took over for a node that was no validator, and the last two blocks are from
/// clearly after that. Nothing that signed for the validator before reached the height after them.
fn is_later_than_idle(
    places: &Places,
    store: &Store,
    state: Option<&ChainState>,
    last: i64,
) -> Result<bool, MoveError> {
    let Some((since, state)) = places.idle_since()?.zip(state) else {
        return Ok(false);
    };
    let precision = state.params.precision.max(SECOND);
    let limit = since.plus(precision).plus(precision);
    for height in [last - 1, last] {
        let header = store.meta(height)?.and_then(|meta| meta.header);
        let time = header.and_then(|header| header.time).map(Time::from);
        if time.is_none_or(|time| time <= limit) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Notes the first and the last height that Tenderdash's index of transactions lacks. Whoever adds
/// them deletes the note.
fn note_missing_index(places: &Places, first: i64, last: i64) -> Result<(), MoveError> {
    let note = places.data.join(MISSING_INDEX);
    let earlier = match fs::read_to_string(&note) {
        Ok(earlier) => earlier.split(' ').next().and_then(|from| from.parse().ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let first = earlier.map_or(first, |earlier: i64| earlier.min(first));
    Ok(replace(&note, format!("{first} {last}\n").as_bytes())?)
}

/// Fails unless Tenderdash's log will tell everything that this validator can have signed.
fn check_signatures(
    record: Option<&Record>,
    log: &Log,
    has_new_blocks: bool,
) -> Result<(), MoveError> {
    let next = "Start the engine again, and stop it after the next block";
    let Some(record) = record else {
        // Without a new block Tenderdash's own log still tells what it signed.
        return match has_new_blocks {
            true => Err(MoveError::refused(
                "the engine does not know yet what this validator signed, and Tenderdash would \
                 not wait. Start the engine again, and stop it when it signed something",
            )),
            false => Ok(()),
        };
    };
    if let Some(reason) = record.stopped.as_ref().filter(|reason| *reason != MOVED) {
        return Err(MoveError::refused(format!(
            "the engine signs nothing, as another process does: {reason}. Stop that process, and \
             then run `resume` without a block and a round"
        )));
    }
    if let Some(problem) = log.problem {
        return Err(MoveError::refused(format!(
            "at the height in progress the engine {problem}, which Tenderdash's log cannot tell. \
             {next}"
        )));
    }
    let position = record.position;
    // An import puts a record without a digest where Tenderdash can have signed. As long as the
    // engine did nothing after it, Tenderdash's own log is still the one to go on from.
    let is_untouched = !log.has_begun && !has_new_blocks && record.digest == [0; 32];
    let is_logged =
        position.step == RecordStep::Start || log.signed.contains(&position) || is_untouched;
    if position.height >= log.height && !is_logged {
        return Err(MoveError::refused(format!(
            "the engine can have signed at height {}, round {}, and its log does not tell what. \
             {next}",
            position.height, position.round
        )));
    }
    Ok(())
}

/// Tenderdash's signer refuses to sign up to here. It must not repeat a signature of its own for a
/// place where the engine signed instead.
fn write_sign_state(path: &Path, record: &Record) -> Result<(), MoveError> {
    let theirs = read(path)?.map(|state| signed::signer_position(&state));
    let theirs = theirs.transpose().map_err(MoveError::Refused)?;
    if theirs.is_none_or(|theirs| record.position >= theirs) {
        replace(path, signed::sign_state(record.position).as_bytes())?;
    }
    Ok(())
}

/// Tells from time to time how far it is.
struct News {
    what: &'static str,
    told: Instant,
}

impl News {
    fn new(what: &'static str) -> Self {
        Self {
            what,
            told: Instant::now(),
        }
    }

    fn tell(&mut self, height: i64, last: i64) {
        if self.told.elapsed() >= NEWS {
            self.told = Instant::now();
            info!(height, last, "writing {}", self.what);
        }
    }
}

/// Writes the blocks of heights in a row. Everything of a kind goes together, in the order of
/// its keys, as LevelDB has little to move then.
fn write_blocks(store: &Store, level: &mut Level, first: i64, last: i64) -> Result<(), MoveError> {
    let missing = |height| at(height)("the engine lacks something of the block");
    let mut hashes = Vec::new();
    let mut witnesses = Vec::new();
    let mut news = News::new("headers");
    let mut first_block = None;
    for height in first..=last {
        let meta = store.meta(height)?.ok_or_else(|| missing(height))?;
        let id = meta.block_id.ok_or_else(|| missing(height))?;
        if !meta.is_header {
            first_block.get_or_insert(height);
            hashes.push((id.hash.clone(), height));
        }
        if let Some(header) = &meta.witnesses {
            witnesses.push((height, header.total, meta.omits_witnesses));
        }
        let (size, transactions) = match meta.is_header {
            true => (-1, -1),
            false => (meta.size, meta.transactions),
        };
        let stored = pb::BlockMeta {
            block_id: Some(id),
            block_size: size,
            header: meta.header,
            num_txs: transactions,
            round: meta.round,
            has_core_chain_lock: meta.has_core_chain_lock,
        };
        level.put(&key(&[keys::BLOCK_META, height]), &stored.encode_to_vec())?;
        news.tell(height, last);
    }
    let Some(first_block) = first_block else {
        return Err(missing(last));
    };
    let mut news = News::new("blocks");
    for height in first_block..=last {
        let id = store.meta(height)?.and_then(|meta| meta.block_id);
        let total = id.and_then(|id| id.part_set_header);
        for index in 0..total.map_or(0, |header| header.total) {
            let part = store.part(height, index)?.ok_or_else(|| missing(height))?;
            level.put(
                &key(&[keys::BLOCK_PART, height, index.into()]),
                &part.to_proto().encode_to_vec(),
            )?;
        }
        news.tell(height, last);
    }
    // A block holds the commit of the height before it.
    for height in first.min(first_block - 1)..last {
        if let Some(commit) = store.commit(height)? {
            level.put(
                &key(&[keys::COMMIT, height]),
                &commit.to_proto().encode_to_vec(),
            )?;
        }
    }
    let commit = store.seen_commit(last)?.ok_or_else(|| missing(last))?;
    level.put(
        &key(&[keys::SEEN_COMMIT]),
        &commit.to_proto().encode_to_vec(),
    )?;
    hashes.sort_unstable();
    for (hash, height) in hashes {
        level.put(
            &text_key(keys::BLOCK_HASH, None, &hash),
            height.to_string().as_bytes(),
        )?;
    }
    for height in first_block..=last {
        let commit = store.seen_commit(height)?.ok_or_else(|| missing(height))?;
        level.put(
            &key(&[keys::SEEN_COMMIT_AT, height]),
            &commit.to_proto().encode_to_vec(),
        )?;
    }
    for (height, total, omits) in witnesses {
        write_witnesses(store, level, (height, total), omits)?;
    }
    Ok(())
}

fn write_witnesses(
    store: &Store,
    level: &mut Level,
    (height, total): (i64, u32),
    omits: bool,
) -> Result<(), MoveError> {
    let mut is_held = true;
    for index in 0..total {
        match store.witness_part(height, index)? {
            Some(part) => level.put(
                &key(&[keys::WITNESS_PART, height, index.into()]),
                &part.to_proto().encode_to_vec(),
            )?,
            None => is_held = false,
        }
    }
    let status = match omits {
        true => WITNESSES_OMITTED,
        false => WITNESSES_VALIDATED,
    };
    level.put(&key(&[keys::WITNESS_STATUS, height]), &[status])?;
    if !is_held {
        level.put(&key(&[keys::WITNESS_NOT_HELD, height]), &[1])?;
    }
    if omits {
        level.put(&key(&[keys::WITNESS_NOT_VALIDATED, height]), &[1])?;
    }
    Ok(())
}

/// The set as Tenderdash stores it. The proposer in it counts for nothing, as it is worked out
/// from the last block, but has to be there.
fn validators(mut set: pb::ValidatorSet, last_proposer: Option<&[u8]>) -> pb::ValidatorSet {
    let mut members = set.validators.iter();
    let proposer = members.find(|member| Some(member.pro_tx_hash.as_slice()) == last_proposer);
    set.proposer = proposer.or(set.validators.first()).cloned();
    set.total_voting_power = 0;
    set
}

/// Writes what the application answered to blocks. The state can be from before the last of them,
/// and Tenderdash needs the answer to it then if the application has the block already.
fn write_responses(
    store: &Store,
    level: &mut Level,
    first: i64,
    last: i64,
) -> Result<(), MoveError> {
    let mut news = News::new("answers of the application");
    for height in first..=last {
        if let Some(response) = store.encoded_response(height)? {
            let responses = Responses {
                process_proposal: response,
            };
            level.put(&key(&[keys::RESPONSE, height]), &responses.encode_to_vec())?;
        }
        news.tell(height, last);
    }
    Ok(())
}

/// Writes the state after the engine's last height, with the validators and parameters of the
/// heights that Tenderdash's state does not cover.
fn write_state(
    store: &Store,
    level: &mut Level,
    state: &ChainState,
    theirs: Option<State>,
) -> Result<(), MoveError> {
    let missing = |height| at(height)("the engine lacks the validators or parameters");
    let next = state.last_height + 1;
    let covered = theirs
        .as_ref()
        .filter(|theirs| theirs.last_block_height > 0)
        .map(|theirs| theirs.last_block_height + 1);
    // The heights since which the current validators and parameters hold.
    let (mut set_since, mut params_since) = (0, 0);
    let first = match covered {
        Some(covered) => {
            let info = level.get(&key(&[keys::VALIDATORS, covered]))?;
            let info = info.ok_or_else(|| missing(covered))?;
            let info: ValidatorsInfo = source::decode(covered, "validators", &info)?;
            set_since = info.last_height_changed;
            let info = level.get(&key(&[keys::PARAMS, covered]))?;
            let info = info.ok_or_else(|| missing(covered))?;
            let info: ParamsInfo = source::decode(covered, "parameters", &info)?;
            params_since = info.last_height_changed;
            covered + 1
        }
        None => store.oldest()?.unwrap_or(next),
    };
    let mut news = News::new("validators and parameters");
    // Where Tenderdash was told of new parameters, even if they are the same.
    let mut updated = BTreeSet::new();
    let mut last_digest = None;
    if covered.is_some() {
        last_digest = store.digests(first - 1)?.validators;
    }
    // All validators come before all parameters in LevelDB too.
    for height in first..=next {
        let updates = store.encoded_response(height - 1)?.unwrap_or_default();
        let updates: Updates = source::decode(height - 1, "application's answer", &updates)?;
        if updates
            .params
            .is_some_and(|params| params != StoredParams::default())
        {
            updated.insert(height);
        }
        let digest = store.digests(height)?.validators;
        let is_other = last_digest != digest;
        last_digest = digest;
        let names_them = updates
            .validators
            .is_some_and(|update| !update.validator_updates.is_empty());
        if is_other || names_them || set_since == 0 {
            set_since = height;
        }
        let stored = match set_since == height || height % CHECKPOINT == 0 {
            true => {
                let stored = store.stored_validators(height)?;
                let stored = stored.ok_or_else(|| missing(height))?;
                let header = match is_other {
                    true => None,
                    false => store.meta(height - 1)?.and_then(|meta| meta.header),
                };
                let proposer = header.as_ref().map(|header| &*header.proposer_pro_tx_hash);
                Some(validators(stored, proposer))
            }
            false => None,
        };
        let info = ValidatorsInfo {
            validator_set: stored,
            last_height_changed: set_since,
        };
        level.put(&key(&[keys::VALIDATORS, height]), &info.encode_to_vec())?;
        news.tell(height, next);
    }
    let version = |params: &Option<StoredParams>| {
        let version = params.as_ref().and_then(|params| params.version.as_ref());
        version.map_or(0, |version| version.consensus)
    };
    let mut version_changes = BTreeMap::new();
    let mut last_version = None;
    let (mut last_digest, mut last_params) = (None, None);
    if covered.is_some() {
        last_digest = store.digests(first - 1)?.params;
        last_params = StoredParams::at(store, first - 1)?;
        last_version = Some(version(&last_params));
    }
    for height in first..=next {
        // The headers from before the first block have none.
        let digest = store.digests(height)?.params;
        if digest.is_none() {
            continue;
        }
        let is_new = updated.contains(&height) || params_since == 0;
        let mut encoded = Vec::new();
        if is_new || digest != last_digest {
            let params = StoredParams::at(store, height)?;
            if is_new || params != last_params {
                params_since = height;
                encoded = params
                    .as_ref()
                    .map(Message::encode_to_vec)
                    .unwrap_or_default();
                let version = version(&params);
                if last_version != Some(version) {
                    last_version = Some(version);
                    // The first time counts.
                    version_changes.entry(version).or_insert(height);
                }
            }
            (last_digest, last_params) = (digest, params);
        }
        let info = ParamsInfo {
            params: encoded,
            last_height_changed: params_since,
        };
        let mut encoded = info.encode_to_vec();
        if info.params.is_empty() {
            // Tenderdash writes a message with nothing in it then.
            encoded.splice(0..0, NO_PARAMS);
        }
        level.put(&key(&[keys::PARAMS, height]), &encoded)?;
        news.tell(height, next);
    }
    if state.params.consensus_version >= WITNESS_VERSION {
        for (version, height) in version_changes {
            let place = key(&[keys::VERSION_ACTIVATION, version.into()]);
            if level.get(&place)?.is_none() {
                level.put(&place, &key(&[height]))?;
            }
        }
    }

    let proposer = state
        .previous
        .as_ref()
        .map(|previous| &previous.proposer[..]);
    let app = state.last_app_version;
    let software = theirs
        .and_then(|theirs| theirs.version)
        .map_or(SOFTWARE.to_string(), |version| version.software);
    let stored = StoredState {
        version: Some(Version {
            consensus: Some(Consensus {
                block: BLOCK_VERSION,
                app,
            }),
            software,
        }),
        chain_id: state.chain_id.clone(),
        initial_height: state.initial_height,
        last_block_height: state.last_height,
        last_block_id: Some(state.last_block_id.to_proto()),
        last_block_time: Some(state.last_block_time),
        validators: Some(validators(state.validators.to_proto(), proposer)),
        last_validators: Some(validators(state.last_validators.to_proto(), proposer)),
        last_height_validators_changed: set_since,
        consensus_params: StoredParams::at(store, next)?,
        last_height_consensus_params_changed: params_since,
        last_results_hash: state.last_results_hash.clone(),
        app_hash: state.last_app_hash.clone(),
        last_core_chain_locked_block_height: state.last_core_chain_locked_height,
        last_block_round: state.previous.as_ref().map_or(0, |previous| previous.round),
        last_block_seed_required: state.is_seed_due,
    };
    level.put(&key(&[keys::STATE]), &stored.encode_to_vec())
}

/// Tenderdash's state, with the parameters as Tenderdash 2 has them.
#[derive(Clone, PartialEq, Message)]
struct StoredState {
    #[prost(message, optional, tag = "1")]
    version: Option<Version>,
    #[prost(string, tag = "2")]
    chain_id: String,
    #[prost(int64, tag = "3")]
    initial_height: i64,
    #[prost(int64, tag = "4")]
    last_block_height: i64,
    #[prost(message, optional, tag = "5")]
    last_block_id: Option<pb::BlockId>,
    #[prost(message, optional, tag = "6")]
    last_block_time: Option<prost_types::Timestamp>,
    #[prost(message, optional, tag = "7")]
    validators: Option<pb::ValidatorSet>,
    #[prost(message, optional, tag = "8")]
    last_validators: Option<pb::ValidatorSet>,
    #[prost(int64, tag = "9")]
    last_height_validators_changed: i64,
    #[prost(message, optional, tag = "10")]
    consensus_params: Option<StoredParams>,
    #[prost(int64, tag = "11")]
    last_height_consensus_params_changed: i64,
    #[prost(bytes = "vec", tag = "12")]
    last_results_hash: Vec<u8>,
    #[prost(bytes = "vec", tag = "13")]
    app_hash: Vec<u8>,
    #[prost(uint32, tag = "14")]
    last_core_chain_locked_block_height: u32,
    #[prost(int32, tag = "16")]
    last_block_round: i32,
    #[prost(bool, tag = "17")]
    last_block_seed_required: bool,
}

/// Writes the evidence, in place of what Tenderdash had waiting.
fn write_evidence(places: &Places, store: &Store) -> Result<Finished, MoveError> {
    let mut level = open(places, EVIDENCE)?;
    let waiting: Vec<_> = level.entries(keys::PENDING_EVIDENCE, 0)?.collect();
    for (key, _) in waiting {
        level.delete(&key);
    }
    for piece in store.committed_evidence()? {
        // Tenderdash notes the height of the block, and never reads it.
        let note = match piece.note.is_empty() {
            true => piece.height.encode_to_vec(),
            false => piece.note,
        };
        let key = text_key(keys::COMMITTED_EVIDENCE, Some(piece.height), &piece.hash);
        level.put(&key, &note)?;
    }
    for piece in store.pending_evidence()? {
        let height = piece.vote_a.as_ref().map_or(0, |vote| vote.height);
        let hash = Sha256::digest(piece.encode_to_vec());
        let evidence = pb::Evidence {
            sum: Some(pb::evidence::Sum::DuplicateVoteEvidence(piece)),
        };
        let key = text_key(keys::PENDING_EVIDENCE, Some(height), &hash);
        level.put(&key, &evidence.encode_to_vec())?;
    }
    level.finish()
}
