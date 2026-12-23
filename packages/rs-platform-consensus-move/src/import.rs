use std::fmt::{self, Display};
use std::fs;
use std::io;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use platform_consensus::{BlockId, Bls, ChainState, Commit, ValidatorSet};
use platform_consensus_node::{write_log, Past, PastBlock, RocksDatabase, Store};
use platform_consensus_safety::{Record, RecordStore};
use tracing::{info, warn};

use crate::error::{at, MoveError};
use crate::place::{replace, Owner, Places};
use crate::signed;
use crate::source::{self, Kept, Locks, Tenderdash};
use crate::wal::{Entry, Wal};

/// How often to tell how far it is.
pub(crate) const NEWS: Duration = Duration::from_secs(5);
/// The commits that are checked at a time, and by how many threads at most.
const COMMITS: usize = 1024;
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

/// Checks commits on many threads.
struct Commits<'a> {
    chain_id: &'a str,
    waiting: Vec<(Arc<ValidatorSet>, BlockId, Commit)>,
}

impl Commits<'_> {
    fn add(&mut self, kept: &Kept) -> Result<(), MoveError> {
        self.waiting.push((
            kept.validators.clone(),
            kept.block.id.clone(),
            kept.commit.clone(),
        ));
        match self.waiting.len() >= COMMITS {
            true => self.check(),
            false => Ok(()),
        }
    }

    fn check(&mut self) -> Result<(), MoveError> {
        let waiting = std::mem::take(&mut self.waiting);
        let threads = thread::available_parallelism().map_or(1, |threads| threads.get());
        let share = waiting.len().div_ceil(threads.min(THREADS)).max(1);
        thread::scope(|scope| {
            let checks: Vec<_> = waiting
                .chunks(share)
                .map(|commits| scope.spawn(|| self.check_some(commits)))
                .collect();
            checks.into_iter().try_for_each(|check| {
                check
                    .join()
                    .map_err(|_| MoveError::refused("a check of commits failed"))?
            })
        })
    }

    fn check_some(
        &self,
        commits: &[(Arc<ValidatorSet>, BlockId, Commit)],
    ) -> Result<(), MoveError> {
        commits.iter().try_for_each(|(validators, id, commit)| {
            validators
                .verify_commit(&Bls, self.chain_id, id, commit.height, commit)
                .map_err(at(commit.height))
        })
    }
}

fn open_store(directory: &std::path::Path) -> Result<Store, MoveError> {
    Ok(Store::new(Arc::new(RocksDatabase::open(directory)?)))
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
/// With `verify_commits` the signatures of all commits are checked too.
pub fn import(node: &Node<'_>, verify_commits: bool) -> Result<Imported, MoveError> {
    let places = node.places;
    if !source::has_data(&places.data) {
        let place = places.data.display();
        let reason = format!("Tenderdash has no data in {place}");
        return match places.owner()? {
            // An export that did not come to an end.
            Some(Owner::Nobody) => Err(MoveError::refused(format!(
                "{reason}, and an export was interrupted. Run `export` again"
            ))),
            _ => Ok(Imported::Nothing(reason)),
        };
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
        if !is_stale && last <= engine {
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

    let mut store = open_store(&unfinished)?;
    let stored = store.range()?;
    let first = range.map_or(0, |(_, first, _)| first);
    let fits = match stored {
        Some((_, engine)) => engine + 1 >= first && agree(&store, &mut source, engine.min(last))?,
        None => true,
    };
    if !fits {
        // It is from another chain, or leaves a gap.
        warn!("the engine's old blocks do not fit Tenderdash's, and give way to them");
        drop(store);
        fs::remove_dir_all(&unfinished)?;
        if places.log().exists() {
            fs::remove_dir_all(places.log())?;
        }
        store = open_store(&unfinished)?;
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
    store.database().write(Vec::new(), true)?;
    let all = store.range()?;
    drop(store);

    let signing = take_signatures(node, state.as_ref(), last, engine, &mut record)?;
    places.set_owner(Owner::Engine)?;
    fs::rename(&unfinished, &blocks)?;
    fs::File::open(&places.engine)?.sync_all()?;
    Ok(Imported::Done {
        blocks: all,
        added: all.map_or(0, |(first, last)| last - engine.max(first - 1)),
        signing,
    })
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
    let mut commits = commits_of.map(|chain_id| Commits {
        chain_id,
        waiting: Vec::new(),
    });
    let mut told = Instant::now();
    let mut blocks = source.blocks(first, last)?;
    info!(first, last, "taking over blocks");
    while let Some(kept) = blocks.next()? {
        if let Some(commits) = &mut commits {
            commits.add(&kept)?;
        }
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
        if told.elapsed() >= NEWS {
            told = Instant::now();
            info!(height = kept.block.height(), last, "taking over blocks");
        }
    }
    if let Some(commits) = &mut commits {
        commits.check()?;
    }
    Ok(past.finish()?)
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
        false => since_last_block(node, state, last)?,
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
        return Ok(Signing::NoValidator);
    };
    let me = voter().map_err(|reason| {
        MoveError::refused(format!(
            "cannot find out which masternode this validator is: {reason}. Try again"
        ))
    })?;
    let old = store.load()?;
    let old = old.filter(|old| old.chain_id == node.chain_id && Some(old.pro_tx_hash) == me);
    let me = me.ok_or_else(|| "the masternode is not registered yet".to_string());
    let found = me.and_then(|me| match (last < engine, state) {
        // Tenderdash is behind the engine, whose own record is the newest.
        (true, _) => old
            .clone()
            .ok_or_else(|| "the engine had none either".to_string()),
        (false, Some(state)) if state.next_height() == next => {
            entries.and_then(|entries| signed::record(state, me, &entries))
        }
        // Tenderdash does nothing at a height before it stored the state.
        (false, _) => entries.and_then(|entries| match entries.is_empty() {
            true => Ok(signed::nothing_signed(node.chain_id, me, next)),
            false => Err("Tenderdash's log is ahead of its state".to_string()),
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
        Err(reason) => {
            match fs::remove_file(places.record()) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
            Ok(Signing::Unknown(reason))
        }
    }
}

/// What Tenderdash logged since its last block.
fn since_last_block(
    node: &Node<'_>,
    state: Option<&ChainState>,
    last: i64,
) -> Result<Result<Vec<Entry>, String>, MoveError> {
    let wal = Wal::new(&node.places.wal);
    let entries = wal.since(last)?;
    let decided = state.map_or(0, |state| state.last_height);
    if entries.is_ok() || decided == last {
        return Ok(entries);
    }
    // Tenderdash stores a block, logs the end of its height and goes on after that. Without that
    // end it did not go on.
    let earlier = wal.since(decided)?;
    Ok(match earlier {
        Ok(earlier) if !earlier.iter().any(|entry| matches!(entry, Entry::End(_))) => {
            Ok(Vec::new())
        }
        _ => entries,
    })
}

/// The record that says more. The engine's own can be ahead of what reached Tenderdash's log.
fn newest(found: Record, old: Option<Record>) -> Record {
    let Some(old) = old else {
        return found;
    };
    let is_same_height = old.position.height == found.position.height;
    let locks = [found.lock.clone(), old.lock.clone()];
    let mut newest = match old.position > found.position {
        true => old,
        false => found,
    };
    if is_same_height {
        newest.lock = locks.into_iter().flatten().max_by_key(|lock| lock.round);
    }
    newest.stopped = None;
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
