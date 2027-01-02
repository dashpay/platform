//! LevelDB databases that Tenderdash wrote, or is to read.
//!
//! What is written goes to a directory of its own, and the database itself stays as it is until
//! [`Finished::publish`] adds the new files and then names them in one step. New entries go into
//! tables of their own, as deep as nothing is in their way, so Tenderdash has little to sort.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::vec;

use crate::error::MoveError;
use crate::keys::{height_in, key};
use crate::leveldb::{replay, Entry, List, Memory, Reader, Writer};

/// The file that names the current list of files.
const CURRENT: &str = "CURRENT";
const LOCK: &str = "LOCK";
/// The bytes in memory after which they go to tables.
const MAX_MEMORY: usize = 32 << 20;
/// The bytes after which a table ends.
const TABLE_SIZE: u64 = 2 << 20;
/// The deepest level that new tables go to. LevelDB lets it have 10 GB before it sorts it again.
const DEEPEST: usize = 3;

/// Whether there is a database in a directory.
pub(crate) fn is_there(directory: &Path) -> bool {
    directory.join(CURRENT).exists()
}

/// Keeps Tenderdash from opening a database for as long as the value lives.
pub(crate) struct Lock(#[allow(dead_code)] File);

impl Lock {
    /// Takes the lock of a database, or fails when a process has it open.
    pub(crate) fn take(directory: &Path) -> Result<Self, MoveError> {
        let path = directory.join(LOCK);
        let file = match File::open(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => File::create(&path)?,
            file => file?,
        };
        file.try_lock().map_err(|_| {
            let place = directory.display();
            MoveError::refused(format!(
                "Tenderdash is running: {place} is in use. Stop it first"
            ))
        })?;
        Ok(Self(file))
    }
}

/// An open database.
pub(crate) struct Level {
    base: PathBuf,
    top: PathBuf,
    list: List,
    /// What is not in tables yet.
    memory: Memory,
    /// The size of what was written there.
    written: usize,
    /// The files of the database that nothing needs any more.
    gone: Vec<OsString>,
}

fn sync(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// The number in the name of a file.
fn number_in(name: &str) -> Option<u64> {
    let number = match name.split_once(['-', '.'])? {
        ("MANIFEST" | "CURRENT", number) => number,
        (number, _) => number,
    };
    number.parse().ok()
}

impl Level {
    /// Opens the database in `base`, or makes one. What is written goes to `top`, whose content is
    /// deleted first.
    pub(crate) fn open(base: &Path, top: &Path) -> Result<Self, MoveError> {
        match fs::remove_dir_all(top) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        fs::create_dir_all(top)?;
        let mut level = Self {
            base: base.to_path_buf(),
            top: top.to_path_buf(),
            list: List::default(),
            memory: Memory::new(),
            written: 0,
            gone: Vec::new(),
        };
        if is_there(base) {
            level.read()?;
        }
        level.list.next = level.list.next.max(1);
        Ok(level)
    }

    fn read(&mut self) -> Result<(), MoveError> {
        let place = self.base.join(CURRENT);
        let current = fs::read_to_string(&place)?;
        let name = current.strip_suffix('\n');
        let name = name
            .filter(|name| name.starts_with("MANIFEST-") && !name.contains(['/', '\\']))
            .ok_or_else(|| {
                let place = place.display();
                MoveError::Level(format!("{place} names no list of files"))
            })?;
        self.list = List::read(&self.base, name)?;
        self.gone.push(name.into());
        let mut journals = BTreeMap::new();
        for entry in fs::read_dir(&self.base)? {
            let name = entry?.file_name();
            let text = name.to_str().unwrap_or_default();
            let Some(number) = number_in(text) else {
                continue;
            };
            self.list.next = self.list.next.max(number.saturating_add(1));
            if text.ends_with(".log") {
                journals.insert(number, name);
            }
        }
        for (number, name) in journals {
            let is_previous = number > 0 && number == self.list.previous_journal;
            if number >= self.list.journal || is_previous {
                let last = replay(&self.base.join(&name), &mut self.memory)?;
                self.list.sequence = self.list.sequence.max(last);
            }
            self.gone.push(name);
        }
        Ok(())
    }

    /// The value of a key.
    pub(crate) fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, MoveError> {
        let after = [key, &[0]].concat();
        let entry = self.range(key, after)?.next().transpose()?;
        Ok(entry.map(|(_, value)| value))
    }

    /// The entries of a kind from a height on, in order.
    pub(crate) fn entries(&mut self, kind: i64, from: i64) -> Result<Entries, MoveError> {
        self.range(&key(&[kind, from]), key(&[kind + 1]))
    }

    fn range(&self, from: &[u8], end: Vec<u8>) -> Result<Entries, MoveError> {
        let memory = self.memory.range(from.to_vec()..end.clone());
        let memory: Vec<_> = memory
            .map(|(key, (sequence, value))| Entry {
                key: key.clone(),
                sequence: *sequence,
                value: value.clone(),
            })
            .collect();
        let mut rests = vec![Rest::Memory(memory.into_iter())];
        for (level, tables) in self.list.levels.iter().enumerate() {
            let tables = tables
                .iter()
                .filter(|table| table.last() >= from && table.first() < end.as_slice())
                .map(|table| table.path.clone());
            let mut add = |paths: Vec<_>| {
                rests.push(Rest::Tables {
                    paths: paths.into_iter(),
                    reader: Box::default(),
                    from: from.to_vec(),
                });
            };
            match level {
                0 => tables.for_each(|path| add(vec![path])),
                _ => add(tables.collect()),
            }
        }
        let sources = rests.into_iter().map(|mut rest| {
            let next = rest.next()?;
            Ok(Source { next, rest })
        });
        Ok(Entries {
            sources: sources.collect::<Result<_, MoveError>>()?,
            end,
        })
    }

    /// The height of the first entry of a kind.
    pub(crate) fn first(&mut self, kind: i64) -> Result<Option<i64>, MoveError> {
        let entry = self.entries(kind, 0)?.next().transpose()?;
        Ok(entry.and_then(|(key, _)| height_in(&key)))
    }

    /// Writes an entry. It is there for others only after [`Finished::publish`].
    pub(crate) fn put(&mut self, key: &[u8], value: &[u8]) -> Result<(), MoveError> {
        self.write(key, Some(value.to_vec()));
        if self.written >= MAX_MEMORY {
            self.flush()?;
        }
        Ok(())
    }

    pub(crate) fn delete(&mut self, key: &[u8]) {
        self.write(key, None);
    }

    fn write(&mut self, key: &[u8], value: Option<Vec<u8>>) {
        self.list.sequence += 1;
        self.written += key.len() + value.as_ref().map_or(0, Vec::len);
        self.memory
            .insert(key.to_vec(), (self.list.sequence, value));
    }

    fn take_number(&mut self) -> u64 {
        let number = self.list.next;
        self.list.next += 1;
        number
    }

    /// The deepest level where nothing from one key to another is, nor above it, or the first one.
    fn free_level(&self, first: &[u8], last: &[u8]) -> usize {
        (0..=DEEPEST)
            .take_while(|level| !self.list.overlaps(*level, first, last))
            .last()
            .unwrap_or_default()
    }

    /// Puts what is in memory into tables.
    fn flush(&mut self) -> Result<(), MoveError> {
        self.written = 0;
        let mut open: Option<(usize, Writer)> = None;
        for (key, (sequence, value)) in std::mem::take(&mut self.memory) {
            let own = self.free_level(&key, &key);
            if let Some((level, writer)) = open.take() {
                // The kinds of entries grow side by side. A table over two of them would be in the
                // way of all that comes later.
                let goes_on = writer.size() < TABLE_SIZE
                    && writer.first().first() == key.first()
                    && own == level
                    && self.free_level(writer.first(), &key) == level;
                match goes_on {
                    true => open = Some((level, writer)),
                    false => self.list.add(level, writer.finish()?),
                }
            }
            let (_, writer) = match &mut open {
                Some(open) => open,
                None => {
                    let number = self.take_number();
                    open.insert((own, Writer::create(&self.top, number)?))
                }
            };
            writer.add(&Entry {
                key,
                sequence,
                value,
            })?;
        }
        if let Some((level, writer)) = open {
            self.list.add(level, writer.finish()?);
        }
        Ok(())
    }

    /// Ends the writing. Everything is in tables after this, and nothing in a journal.
    pub(crate) fn finish(mut self) -> Result<Finished, MoveError> {
        self.flush()?;
        let name = format!("MANIFEST-{:06}", self.take_number());
        self.list.journal = self.take_number();
        fs::write(self.top.join(&name), self.list.encode())?;
        fs::write(self.top.join(CURRENT), format!("{name}\n"))?;
        for entry in fs::read_dir(&self.top)? {
            sync(&entry?.path())?;
        }
        sync(&self.top)?;
        Ok(Finished {
            base: self.base,
            top: self.top,
            gone: self.gone,
        })
    }
}

/// A database that is written and not yet in its place.
pub(crate) struct Finished {
    base: PathBuf,
    top: PathBuf,
    gone: Vec<OsString>,
}

impl Finished {
    /// Puts the database in its place. After a crash there is the old one or the new one.
    pub(crate) fn publish(self) -> io::Result<()> {
        let is_new = !self.base.exists();
        fs::create_dir_all(&self.base)?;
        for entry in fs::read_dir(&self.top)? {
            let name = entry?.file_name();
            if name != CURRENT {
                fs::rename(self.top.join(&name), self.base.join(&name))?;
            }
        }
        sync(&self.base)?;
        fs::rename(self.top.join(CURRENT), self.base.join(CURRENT))?;
        sync(&self.base)?;
        if is_new {
            if let Some(parent) = self.base.parent() {
                sync(parent)?;
            }
        }
        for name in &self.gone {
            match fs::remove_file(self.base.join(name)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        fs::remove_dir_all(&self.top)
    }
}

/// Entries that come in the order of their keys: those in memory, those of a table in the first
/// level, or those of another level.
enum Rest {
    Memory(vec::IntoIter<Entry>),
    Tables {
        paths: vec::IntoIter<PathBuf>,
        reader: Box<Option<Reader>>,
        from: Vec<u8>,
    },
}

impl Rest {
    fn next(&mut self) -> Result<Option<Entry>, MoveError> {
        let (paths, reader, from) = match self {
            Self::Memory(entries) => return Ok(entries.next()),
            Self::Tables {
                paths,
                reader,
                from,
            } => (paths, reader, from),
        };
        loop {
            if let Some(reader) = reader.as_mut() {
                if let Some(entry) = reader.next()? {
                    return Ok(Some(entry));
                }
            }
            let Some(path) = paths.next() else {
                return Ok(None);
            };
            **reader = Some(Reader::open(&path, from)?);
        }
    }
}

struct Source {
    next: Option<Entry>,
    rest: Rest,
}

/// A key and its value.
type Pair = (Vec<u8>, Vec<u8>);

/// Entries in the order of their keys.
pub(crate) struct Entries {
    sources: Vec<Source>,
    end: Vec<u8>,
}

impl Entries {
    fn read(&mut self) -> Result<Option<Pair>, MoveError> {
        loop {
            let next = self
                .sources
                .iter()
                .filter_map(|source| source.next.as_ref());
            let Some(key) = next.map(|entry| &entry.key).min().cloned() else {
                return Ok(None);
            };
            if key >= self.end {
                return Ok(None);
            }
            let mut newest: Option<Entry> = None;
            for source in &mut self.sources {
                while let Some(entry) = source.next.take_if(|entry| entry.key == key) {
                    source.next = source.rest.next()?;
                    if newest
                        .as_ref()
                        .is_none_or(|newest| newest.sequence < entry.sequence)
                    {
                        newest = Some(entry);
                    }
                }
            }
            if let Some(value) = newest.and_then(|entry| entry.value) {
                return Ok(Some((key, value)));
            }
        }
    }
}

impl Iterator for Entries {
    type Item = Result<Pair, MoveError>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.read().transpose();
        if matches!(entry, Some(Err(_))) {
            self.sources.clear();
        }
        entry
    }
}

/// Entries to look keys up in that come in order, which is much faster than one by one.
pub(crate) struct Lookup {
    entries: Entries,
    next: Option<Pair>,
}

impl Lookup {
    pub(crate) fn new(mut entries: Entries) -> Result<Self, MoveError> {
        let next = entries.next().transpose()?;
        Ok(Self { entries, next })
    }

    /// The value of a key that comes after the last one that was asked for.
    pub(crate) fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, MoveError> {
        while self.next.as_ref().is_some_and(|(next, _)| **next < *key) {
            self.next = self.entries.next().transpose()?;
        }
        let Some((_, value)) = self.next.take_if(|(next, _)| *next == key) else {
            return Ok(None);
        };
        self.next = self.entries.next().transpose()?;
        Ok(Some(value))
    }
}

/// Reads a file from its start.
pub(crate) fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    BufReader::new(File::open(path)?).read_to_end(&mut content)?;
    Ok(content)
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use tempfile::TempDir;

    use super::*;
    use crate::leveldb::add_record;
    use crate::tests::{fixture, put};

    type Content = BTreeMap<Vec<u8>, Vec<u8>>;

    fn open(home: &TempDir) -> Result<Level, MoveError> {
        Level::open(&home.path().join("base"), &home.path().join("top"))
    }

    fn put_in_place(level: Level) {
        let finished = level.finish().expect("it writes");
        finished.publish().expect("it is there");
    }

    fn content(level: &Level) -> Result<Content, MoveError> {
        level.range(&[], vec![0xff])?.collect()
    }

    fn random_key(rng: &mut StdRng) -> Vec<u8> {
        key(&[rng.gen_range(0..6), rng.gen_range(0..400)])
    }

    #[test]
    fn should_give_what_was_written_last() {
        for seed in 0..2 {
            let mut rng = StdRng::seed_from_u64(seed);
            let home = TempDir::new().expect("a directory");
            let mut expected = Content::new();
            for _ in 0..3 {
                let mut level = open(&home).expect("it opens");
                for _ in 0..rng.gen_range(0..1500) {
                    let place = random_key(&mut rng);
                    match rng.gen_range(0..400) {
                        0 => level.flush().expect("it writes"),
                        1..130 => {
                            level.delete(&place);
                            expected.remove(&place);
                        }
                        _ => {
                            let value = vec![rng.gen(); rng.gen_range(0..200)];
                            level.put(&place, &value).expect("it writes");
                            expected.insert(place, value);
                        }
                    }
                }
                assert_eq!(content(&level).expect("it reads"), expected);
                put_in_place(level);

                let mut level = open(&home).expect("it opens");
                assert_eq!(content(&level).expect("it reads"), expected);
                for _ in 0..50 {
                    let place = random_key(&mut rng);
                    let value = level.get(&place).expect("it reads");
                    assert_eq!(value.as_ref(), expected.get(&place));
                    let end = random_key(&mut rng);
                    let entries = level.range(&place, end.clone()).expect("it reads");
                    let expected = expected
                        .iter()
                        .filter(|(key, _)| **key >= place && **key < end);
                    assert!(entries
                        .map(|entry| entry.expect("it reads"))
                        .eq(expected.map(|(key, value)| (key.clone(), value.clone()))));
                }
            }
        }
    }

    #[test]
    fn should_read_what_goleveldb_wrote() {
        let home = TempDir::new().expect("a directory");
        put(&home.path().join("base"), &fixture("goleveldb"));
        let expected = fixture("goleveldb-content").into_iter();
        let mut expected: Content = expected
            .map(|(key, value)| (hex::decode(key).expect("it is hex"), value))
            .collect();
        let mut level = open(&home).expect("it opens");
        let tables: Vec<_> = level.list.levels.iter().map(Vec::len).collect();
        assert_eq!(tables, [1, 6]);
        assert!(!level.memory.is_empty());
        assert_eq!(content(&level).expect("it reads"), expected);
        for (key, value) in &expected {
            assert_eq!(level.get(key).expect("it reads").as_ref(), Some(value));
        }

        let (first, _) = expected.pop_first().expect("there is one");
        level.delete(&first);
        put_in_place(level);
        let level = open(&home).expect("it opens");
        assert_eq!(content(&level).expect("it reads"), expected);
    }

    #[test]
    fn should_keep_new_heights_out_of_the_first_level() {
        let home = TempDir::new().expect("a directory");
        for turn in 0..3 {
            let mut level = open(&home).expect("it opens");
            for height in 0..3000 {
                for kind in 0..4 {
                    let place = key(&[kind, turn * 3000 + height]);
                    level.put(&place, &[7; 100]).expect("it writes");
                }
                if height == 1500 {
                    level.flush().expect("it writes");
                }
            }
            put_in_place(level);
        }
        let level = open(&home).expect("it opens");
        let tables: Vec<_> = level.list.levels.iter().map(Vec::len).collect();
        assert_eq!(tables, [0, 0, 0, 24]);
    }

    /// A database whose only content is in a journal of two batches, the place and the content of
    /// the journal, and where the second batch starts.
    fn journal() -> (TempDir, PathBuf, Vec<u8>, usize) {
        let home = TempDir::new().expect("a directory");
        put_in_place(open(&home).expect("it opens"));
        let path = home.path().join("base/000009.log");
        let mut journal = Vec::new();
        let mut start = 0;
        for (number, length) in [(1, 20), (2, 40_000)] {
            start = journal.len();
            let mut batch = u64::from(number).to_le_bytes().to_vec();
            batch.extend(1u32.to_le_bytes());
            batch.extend([1, 1, number]);
            prost::encoding::encode_varint(length, &mut batch);
            batch.resize(batch.len() + length as usize, number);
            add_record(&mut journal, &batch);
        }
        (home, path, journal, start)
    }

    #[test]
    fn should_leave_out_what_a_crash_cut_off_a_journal() {
        let (home, path, journal, start) = journal();
        let read = |bytes: &[u8]| {
            fs::write(&path, bytes).expect("it writes");
            let content = content(&open(&home).expect("it opens")).expect("it reads");
            content.keys().map(|key| key[0]).collect::<Vec<_>>()
        };
        assert_eq!(read(&journal), [1, 2]);
        for length in (start..journal.len()).step_by(997) {
            assert_eq!(read(&journal[..length]), [1], "{length}");
        }
        // A file system can make a file longer before it has what goes there.
        for length in (start..journal.len() - 1).step_by(997) {
            for end in [journal.len(), 100_000] {
                let mut bytes = journal[..length].to_vec();
                bytes.resize(end, 0);
                assert_eq!(read(&bytes), [1], "{length} of {end}");
            }
        }
    }

    #[test]
    fn should_refuse_an_entry_that_claims_more_than_its_batch_holds() {
        let (home, path, mut journal, _) = journal();
        let mut batch = 3u64.to_le_bytes().to_vec();
        batch.extend(1u32.to_le_bytes());
        batch.extend([1, 1, 3, 100, 3]);
        add_record(&mut journal, &batch);
        fs::write(&path, &journal).expect("it writes");
        let read = open(&home).and_then(|level| content(&level));
        assert!(matches!(read, Err(MoveError::Level(_))));
    }

    #[test]
    fn should_not_take_damaged_files_for_whole_ones() {
        let (home, path, journal, start) = journal();
        fs::write(&path, &journal[..start]).expect("it writes");
        let mut level = open(&home).expect("it opens");
        for height in 0..60 {
            level
                .put(&key(&[1, height]), &[height as u8; 50])
                .expect("it writes");
        }
        put_in_place(level);
        let expected = content(&open(&home).expect("it opens")).expect("it reads");
        assert_eq!(expected.len(), 61);
        for entry in fs::read_dir(home.path().join("base")).expect("it is there") {
            let path = entry.expect("it is there").path();
            let bytes = fs::read(&path).expect("it reads");
            for at in 0..bytes.len() {
                let mut damaged = bytes.clone();
                damaged[at] ^= 0x40;
                fs::write(&path, &damaged).expect("it writes");
                if let Ok(content) = open(&home).and_then(|level| content(&level)) {
                    let name = path.display();
                    assert_eq!(content, expected, "{name}: byte {at}");
                }
                fs::write(&path, &bytes[..at]).expect("it writes");
                assert!(open(&home).and_then(|level| content(&level)).is_err());
            }
            fs::write(&path, &bytes).expect("it writes");
        }
    }
}
