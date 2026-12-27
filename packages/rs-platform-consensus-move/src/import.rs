use std::cmp::Ordering;
use std::fmt::{self, Display};
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use platform_consensus::{Bls, ChainState, Time};
use platform_consensus_node::{write_log, Past, PastBlock, RocksDatabase, Store};
use platform_consensus_safety::{Record, RecordStore};
use tracing::{info, warn};

use crate::error::{at, MoveError};
use crate::export::{export, MOVED};
use crate::place::{replace, Owner, Places};
use crate::signed;
use crate::source::{self, Kept, Locks, Tenderdash};
use crate::wal::{Entry, Wal};

/// How often to tell how far it is.
pub(crate) const NEWS: Duration = Duration::from_secs(5);
/// The blocks whose commits are checked at a time, and by how many threads at most.
const CHECKED: usize = 128;
const THREADS: usize = 8;

/// The node whose data is moved.
pub struct Node<'a> {
    /// Where its data is.
    pub places: &'a Places,
    /// Its chain.
    pub chain_id: &'a str,
    /// The height of the chain's first block.
    pub initial_height: i64,
    /// Finds out which masternode it votes for, when it is a validator. Gives nothing for one that
    /// is not registered yet.
    pub voter: Option<&'a dyn Fn() -> Result<Option<[u8; 32]>, String>>,
}

/// What an import did, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Imported {
    /// There was nothing to do.
    Nothing(String),
    /// The engine can go on where Tenderdash stopped.
    Done {
        /// The first and the last height with a block, if there are blocks.
        blocks: Option<(i64, i64)>,
        /// How many of them are new.
        added: i64,
        /// What the engine knows of this validator's signatures.
        signing: Signing,
    },
}

/// What the engine knows of what this validator signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signing {
    /// The node is no validator.
    NoValidator,
    /// It goes on after what was signed last, given in words.
    Known(String),
    /// Nobody can tell, so it signs nothing until it saw two blocks from after its start.
    Unknown(String),
    /// Another process was seen to sign for it, so it signs nothing until somebody runs `resume`.
    Stopped(String),
}

impl Display for Signing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoValidator => write!(formatter, "The node is no validator."),
            Self::Known(last) => write!(formatter, "The validator goes on after {last}."),
            Self::Unknown(reason) => write!(
                formatter,
                "No signing record is written, so the validator stays silent until it saw two \
                 new blocks: {reason}."
            ),
            Self::Stopped(reason) => write!(
                formatter,
                "The validator stays silent until somebody runs `resume`: {reason}."
            ),
        }
    }
}

impl Display for Imported {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nothing(reason) => write!(formatter, "Nothing to import: {reason}."),
            Self::Done {
                blocks,
                added,
                signing,
            } => {
                match blocks {
                    Some((first, last)) => writeln!(
                        formatter,
                        "The engine has the blocks from height {first} to {last}, {added} of them \
                         new."
                    )?,
                    None => writeln!(formatter, "The chain has no blocks yet.")?,
                }
                writeln!(formatter, "{signing}")?;
                write!(
                    formatter,
                    "Run `export` before Tenderdash starts from this directory again."
                )
            }
        }
    }
}

/// Checks the commits of blocks in a row, on many threads. The next block holds the last one's
/// commit and was decided by the same quorum, so the signature on that quorum's own last block
/// vouches for the commits before it that this quorum also decided. The last commit of every
/// quorum is still verified, so a different quorum never vouches for another one's blocks.
pub(crate) fn check_commits(chain_id: &str, blocks: &[Kept]) -> Result<(), MoveError> {
    let next = blocks.iter().skip(1).map(Some).chain([None]);
    let is_proven = |kept: &Kept, next: Option<&Kept>| {
        next.is_some_and(|next| {
            // The hash leaves out the type, which is in what a member signs.
            let quorum = |kept: &Kept| (kept.validators.quorum_type, kept.validators.hash());
            next.block.last_commit == kept.commit && quorum(next) == quorum(kept)
        })
    };
    let unproven: Vec<_> = blocks
        .iter()
        .zip(next)
        .filter(|(kept, next)| !is_proven(kept, *next))
        .map(|(kept, _)| kept)
        .collect();
    let threads = thread::available_parallelism().map_or(1, |threads| threads.get());
    let share = unproven.len().div_ceil(threads.min(THREADS)).max(1);
    let check = |kept: &&Kept| {
        let (id, commit) = (&kept.block.id, &kept.commit);
        kept.validators
            .verify_commit(&Bls, chain_id, id, commit.height, commit)
            .map_err(at(commit.height))
    };
    thread::scope(|scope| {
        let checks: Vec<_> = unproven
            .chunks(share)
            .map(|blocks| scope.spawn(|| blocks.iter().try_for_each(check)))
            .collect();
        checks.into_iter().try_for_each(|checked| {
            checked
                .join()
                .map_err(|_| MoveError::refused("a check of commits failed"))?
        })
    })
}

pub(crate) fn open_store(directory: &std::path::Path) -> Result<Store, MoveError> {
    Ok(Store::new(Arc::new(RocksDatabase::open(directory)?)))
}

fn open_to_fill(directory: &std::path::Path) -> Result<Store, MoveError> {
    Ok(Store::new(Arc::new(RocksDatabase::open_to_fill(
        directory,
    )?)))
}

/// Whether the engine's store and Tenderdash's have the same block at a height.
fn agree(store: &Store, source: &mut Tenderdash, height: i64) -> Result<bool, MoveError> {
    let engine = store.meta(height)?.and_then(|meta| meta.block_id);
    let tenderdash = source.meta(height)?.and_then(|meta| meta.block_id);
    Ok(engine.is_some() && engine == tenderdash)
}

/// Takes over what a stopped Tenderdash stored, so that the engine goes on where it stopped. What
/// is there already from an earlier import stays, and one that was interrupted goes on.
///
/// With `verify_commits` the signatures of the commits it takes are checked too. An export that was
/// interrupted is finished first, as only Tenderdash's files can tell then what was signed last.
pub fn import(node: &Node<'_>, verify_commits: bool) -> Result<Imported, MoveError> {
    let places = node.places;
    if places.owner()? == Some(Owner::Nobody) && places.blocks().exists() {
        info!("finishing the export that was interrupted");
        export(node)?;
    }
    if !source::has_data(&places.data) {
        let place = places.data.display();
        let reason = format!("Tenderdash has no data in {place}");
        return Ok(Imported::Nothing(reason));
    }
    places.check_backend()?;
    let _locks = Locks::take(&places.data)?;
    let mut record = places.stop_engine()?;
    let mut source = Tenderdash::open(&places.data, &places.scratch())?;
    let range = source.range()?;
    let last = range.map_or(0, |(_, _, last)| last);
    let state = source.state()?;
    check_chain(node, state.as_ref(), last)?;

    let owner = places.owner()?;
    let is_stale = matches!(owner, Some(Owner::Tenderdash | Owner::Nobody));
    let (blocks, unfinished) = (places.blocks(), places.unfinished());
    if blocks.exists() {
        let store = open_store(&blocks)?;
        let engine = store.range()?.map_or(0, |(_, last)| last);
        let is_taken = match last.cmp(&engine) {
            Ordering::Less => true,
            Ordering::Equal => !places.has_foreign_log()?,
            Ordering::Greater => false,
        };
        if !is_stale && is_taken {
            // Tenderdash can have signed again only for heights that the engine has.
            places.set_engine(places.idle_since()?)?;
            return Ok(Imported::Nothing(format!(
                "the engine has a store of its own already, up to height {engine}"
            )));
        }
        if !is_stale && engine > 0 && !agree(&store, &mut source, engine)? {
            return Err(MoveError::refused(format!(
                "the engine has another block at height {engine} than Tenderdash"
            )));
        }
        drop(store);
        if unfinished.exists() {
            fs::remove_dir_all(&unfinished)?;
        }
        fs::rename(&blocks, &unfinished)?;
    }

    let mut store = open_to_fill(&unfinished)?;
    let stored = store.range()?;
    let first = range.map_or(0, |(_, first, _)| first);
    let fits = match stored {
        Some((_, engine)) if range.is_some() => {
            engine + 1 >= first && agree(&store, &mut source, engine.min(last))?
        }
        _ => true,
    };
    if !fits {
        // It is from another chain, or leaves a gap.
        warn!("the engine's old blocks do not fit Tenderdash's, and give way to them");
        drop(store);
        fs::remove_dir_all(&unfinished)?;
        if places.log().exists() {
            fs::remove_dir_all(places.log())?;
        }
        store = open_to_fill(&unfinished)?;
    }
    let engine = store.range()?.map_or(0, |(_, last)| last);
    if let Some((oldest, first, last)) = range.filter(|(_, _, last)| *last > engine) {
        if engine == 0 {
            take_headers(&mut source, &store, oldest, first)?;
        }
        let commits = verify_commits.then_some(node.chain_id);
        take_blocks(&mut source, &store, first.max(engine + 1), last, commits)?;
    }
    if last >= engine {
        if let Some(state) = &state {
            store.save_state(state)?;
        }
        take_evidence(&mut source, &store)?;
    }
    // It was filled without compaction, so put it in order before a node opens it to run.
    store.database().tidy()?;
    store.database().write(Vec::new(), true)?;
    let all = store.range()?;
    drop(store);

    let signing = take_signatures(node, state.as_ref(), last, engine, &mut record)?;
    let idle_since = match node.voter {
        Some(_) => None,
        None => Some(now()?),
    };
    places.set_engine(idle_since)?;
    fs::rename(&unfinished, &blocks)?;
    fs::File::open(&places.engine)?.sync_all()?;
    Ok(Imported::Done {
        blocks: all,
        added: all.map_or(0, |(first, last)| last - engine.max(first - 1)),
        signing,
    })
}

fn now() -> Result<Time, MoveError> {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let nanos = since
        .ok()
        .and_then(|since| since.as_nanos().try_into().ok());
    nanos
        .map(Time)
        .ok_or_else(|| MoveError::refused("the clock of this machine is wrong"))
}

fn check_chain(node: &Node<'_>, state: Option<&ChainState>, last: i64) -> Result<(), MoveError> {
    let Some(state) = state else {
        return match last {
            0 => Ok(()),
            _ => Err(MoveError::refused(
                "Tenderdash has blocks here and no state",
            )),
        };
    };
    if state.chain_id != node.chain_id || state.initial_height != node.initial_height {
        return Err(MoveError::refused(format!(
            "Tenderdash's data is of the chain {} that starts at height {}, and the genesis file \
             of {} at height {}",
            state.chain_id, state.initial_height, node.chain_id, node.initial_height
        )));
    }
    match last - state.last_height {
        // A crash can leave the state one block behind.
        0 | 1 => Ok(()),
        _ if state.last_height == 0 && last == state.initial_height => Ok(()),
        _ => Err(MoveError::refused(format!(
            "Tenderdash's state is from height {} and its last block from {last}",
            state.last_height
        ))),
    }
}

/// Takes the headers from before the first block, the newest first.
fn take_headers(
    source: &mut Tenderdash,
    store: &Store,
    oldest: i64,
    first: i64,
) -> Result<(), MoveError> {
    let newest = store.oldest()?.unwrap_or(first);
    for height in (oldest..newest).rev() {
        match source.header(height) {
            Ok(light) => store.save_light_block(&light)?,
            Err(MoveError::Damaged { height, reason }) => {
                // They only serve to judge old evidence.
                warn!(height, reason, "no older headers can be taken over");
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn take_blocks(
    source: &mut Tenderdash,
    store: &Store,
    first: i64,
    last: i64,
    commits_of: Option<&str>,
) -> Result<(), MoveError> {
    let mut past = Past::new(store.clone());
    let at_a_time = commits_of.map_or(1, |_| CHECKED);
    let mut told = Instant::now();
    let mut blocks = source.blocks(first, last)?;
    info!(first, last, "taking over blocks");
    loop {
        let mut some = Vec::new();
        while some.len() < at_a_time {
            let Some(kept) = blocks.next()? else { break };
            some.push(kept);
        }
        if some.is_empty() {
            return Ok(past.finish()?);
        }
        // An import that goes on does not look at what is stored.
        if let Some(chain_id) = commits_of {
            check_commits(chain_id, &some)?;
        }
        for kept in &some {
            past.add(&PastBlock {
                block: &kept.block,
                parts: &kept.parts,
                commit: &kept.commit,
                witnesses: kept.witnesses.as_ref(),
                omits_witnesses: kept.omits_witnesses,
                validators: &kept.validators,
                params: &kept.params,
                response: kept.response.as_deref(),
            })?;
        }
        if let Some(kept) = some.last().filter(|_| told.elapsed() >= NEWS) {
            told = Instant::now();
            info!(height = kept.block.height(), last, "taking over blocks");
        }
    }
}

/// What waited in the engine can be in a block by now.
fn take_evidence(source: &mut Tenderdash, store: &Store) -> Result<(), MoveError> {
    store.forget_evidence()?;
    for piece in source.committed_evidence()? {
        store.note_committed_evidence(piece)?;
    }
    for piece in source.pending_evidence()? {
        store.save_pending_evidence(&piece)?;
    }
    Ok(())
}

/// Works out what the validator signed at the next height, and hands over what Tenderdash was
/// told there. `last` is Tenderdash's last block and `engine` the last one the engine had.
fn take_signatures(
    node: &Node<'_>,
    state: Option<&ChainState>,
    last: i64,
    engine: i64,
    store: &mut impl RecordStore,
) -> Result<Signing, MoveError> {
    let places = node.places;
    let next = match last {
        0 => node.initial_height,
        last => last + 1,
    };
    let entries = match last < engine {
        true => Ok(Vec::new()),
        false => Wal::new(&node.places.wal).since(last)?,
    };
    let handover = places.handover(next);
    if let Some(directory) = handover.parent() {
        fs::create_dir_all(directory)?;
    }
    if last >= engine {
        let inputs = entries.as_deref().unwrap_or_default();
        replace(&handover, &write_log(&signed::inputs(inputs, next)))?;
    }
    let Some(voter) = node.voter else {
        // What the engine signed before Tenderdash ran says nothing any more.
        let is_over = |old: &Record| match &old.stopped {
            Some(reason) => reason == MOVED,
            None => last >= engine,
        };
        if store.load()?.as_ref().is_some_and(is_over) {
            store.clear()?;
        }
        return Ok(Signing::NoValidator);
    };
    let me = voter().map_err(|reason| {
        MoveError::refused(format!(
            "cannot find out which masternode this validator is: {reason}. Try again"
        ))
    })?;
    let old = store.load()?;
    // Nothing says that the record is of another validator while Dash Core does not know this one.
    let is_ours =
        |old: &Record| old.chain_id == node.chain_id && me.is_none_or(|me| me == old.pro_tx_hash);
    let old = old.filter(is_ours);
    let me = me.ok_or_else(|| "the masternode is not registered yet".to_string());
    let found = me.and_then(|me| match (last < engine, state) {
        // Tenderdash is behind the engine, whose own record is the newest.
        (true, _) => old
            .clone()
            .ok_or_else(|| "the engine had none either".to_string()),
        (false, Some(state)) if state.next_height() == next => {
            if state.validators.index_of(&me).is_none() {
                // Tenderdash signs only for its own quorum.
                return Ok(signed::nothing_signed(node.chain_id, me, next));
            }
            entries.and_then(|entries| signed::record(state, me, &entries))
        }
        // Tenderdash does nothing at a height before it stored the state.
        (false, _) => entries.and_then(|entries| {
            let is_ahead = |entry: &Entry| entry.own_height().is_some_and(|at| at >= next);
            match entries.iter().any(is_ahead) {
                false => Ok(signed::nothing_signed(node.chain_id, me, next)),
                true => Err("Tenderdash's log is ahead of its state".to_string()),
            }
        }),
    });
    let found = found.and_then(|mut record| {
        let state = places.sign_state.as_ref().filter(|path| path.exists());
        if let Some(path) = state {
            let state = fs::read(path).map_err(|error| error.to_string())?;
            signed::follow_signer(&mut record, &state)?;
        }
        Ok(record)
    });
    match found {
        Ok(found) => {
            let record = newest(found, old);
            let words = describe(&record);
            store.save(&record)?;
            Ok(Signing::Known(words))
        }
        Err(reason) => match old.as_ref().and_then(foreign) {
            Some(stopped) => Ok(Signing::Stopped(stopped)),
            None => {
                store.clear()?;
                Ok(Signing::Unknown(reason))
            }
        },
    }
}

/// Why the engine stopped signing, when that is because another process votes with this key. It
/// may still do so.
fn foreign(record: &Record) -> Option<String> {
    record.stopped.clone().filter(|reason| reason != MOVED)
}

/// The record that says more. The engine's own can be ahead of what reached Tenderdash's log.
fn newest(found: Record, old: Option<Record>) -> Record {
    let Some(old) = old else {
        return found;
    };
    let is_same_height = old.position.height == found.position.height;
    let stopped = foreign(&old);
    let locks = [found.lock.clone(), old.lock.clone()];
    let mut newest = match old.position > found.position {
        true => old,
        false => found,
    };
    if is_same_height {
        newest.lock = locks.into_iter().flatten().max_by_key(|lock| lock.round);
    }
    newest.stopped = stopped;
    newest
}

fn describe(record: &Record) -> String {
    let position = record.position;
    let mut words = format!(
        "height {}, round {}, {:?}",
        position.height, position.round, position.step
    );
    if let Some(lock) = &record.lock {
        words += &format!(", locked on a block since round {}", lock.round);
    }
    words
}
