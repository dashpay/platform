//! The files of a LevelDB database: its journals, its tables, and the lists that name them.
//!
//! A database's file `CURRENT` names a list, which is a journal of changes to the set of tables.
//! What was written last is in journals, from the number on that the list has for them.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use prost::encoding::{decode_varint, encode_varint};

use crate::error::MoveError;

/// Journals are made of blocks of this size, and no head of a piece goes over the end of one.
const JOURNAL_BLOCK: usize = 32 << 10;
/// A checksum, a length and a kind.
const JOURNAL_HEAD: usize = 7;
const WHOLE: u8 = 1;
const FIRST: u8 = 2;
const MIDDLE: u8 = 3;
const LAST: u8 = 4;

/// The number that ends a table.
const MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const FOOTER: usize = 48;
/// A compression and a checksum.
const BLOCK_TAIL: usize = 5;
const PLAIN: u8 = 0;
const SNAPPY: u8 = 1;
/// The size of a block before it is compressed.
const TABLE_BLOCK: usize = 4 << 10;
/// Every so many entries a key is stored as a whole.
const RESTART: usize = 16;

const COMPARATOR: &[u8] = b"leveldb.BytewiseComparator";
/// Far more levels than a database has.
const MAX_LEVEL: u64 = 64;

/// The sequence number and the kind behind a key in a table.
const KEY_TAIL: usize = 8;
const DELETED: u8 = 0;
const VALUE: u8 = 1;

fn damaged(path: &Path, reason: &str) -> MoveError {
    MoveError::Level(format!("{}: {reason}", path.display()))
}

fn failed(path: &Path) -> impl Fn(io::Error) -> MoveError + '_ {
    move |error| MoveError::Level(format!("{}: {error}", path.display()))
}

/// The CRC-32C of some bytes, turned as LevelDB stores it.
fn checksum(parts: &[&[u8]]) -> u32 {
    let sum = parts
        .iter()
        .fold(0, |sum, part| crc32c::crc32c_append(sum, part));
    sum.rotate_right(15).wrapping_add(0xa282_ead8)
}

fn take<'a>(input: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    input.split_off(..length)
}

fn number(input: &mut &[u8]) -> Option<u64> {
    decode_varint(input).ok()
}

fn sized<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::try_from(number(input)?).ok()?;
    take(input, length)
}

fn fixed_32(input: &mut &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(take(input, 4)?.try_into().ok()?))
}

fn fixed_64(input: &mut &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(take(input, 8)?.try_into().ok()?))
}

fn put_sized(output: &mut Vec<u8>, bytes: &[u8]) {
    encode_varint(bytes.len() as u64, output);
    output.extend(bytes);
}

/// The records of a journal. One that was being written when its program ended is left out.
fn read_journal(path: &Path) -> Result<Vec<Vec<u8>>, MoveError> {
    let content = fs::read(path).map_err(failed(path))?;
    let mut records = Vec::new();
    let mut record: Option<Vec<u8>> = None;
    // A file system can make a file longer before it has what goes there.
    let zeros = content.iter().rev().take_while(|byte| **byte == 0).count();
    let written = content.len() - zeros;
    let mut start = 0;
    while start < content.len() {
        let end = content.len().min(start + JOURNAL_BLOCK);
        let is_last = end == content.len();
        let mut at = start;
        while at + JOURNAL_HEAD <= end {
            let mut head = &content[at..at + JOURNAL_HEAD - 1];
            let sum = fixed_32(&mut head).unwrap_or_default();
            let length = usize::from(u16::from_le_bytes([head[0], head[1]]));
            let kind = content[at + JOURNAL_HEAD - 1];
            let body = at + JOURNAL_HEAD;
            let piece = content[..end]
                .get(body..body + length)
                .filter(|piece| checksum(&[&[kind], piece]) == sum);
            let Some(piece) = piece else {
                if body + length > written || (is_last && body + length > end) {
                    return Ok(records);
                }
                return Err(damaged(path, "a record has another checksum"));
            };
            match (kind, record.take()) {
                (WHOLE, None) => records.push(piece.to_vec()),
                (FIRST, None) => record = Some(piece.to_vec()),
                (MIDDLE, Some(mut whole)) => {
                    whole.extend(piece);
                    record = Some(whole);
                }
                (LAST, Some(mut whole)) => {
                    whole.extend(piece);
                    records.push(whole);
                }
                _ => return Err(damaged(path, "a record lacks a piece")),
            }
            at = body + length;
        }
        start = end;
    }
    Ok(records)
}

/// Adds a record to a journal.
pub(crate) fn add_record(journal: &mut Vec<u8>, record: &[u8]) {
    let mut rest = record;
    let mut is_first = true;
    loop {
        let room = JOURNAL_BLOCK - journal.len() % JOURNAL_BLOCK;
        if room < JOURNAL_HEAD {
            journal.resize(journal.len() + room, 0);
            continue;
        }
        let (piece, left) = rest.split_at(rest.len().min(room - JOURNAL_HEAD));
        let kind = match (is_first, left.is_empty()) {
            (true, true) => WHOLE,
            (true, false) => FIRST,
            (false, false) => MIDDLE,
            (false, true) => LAST,
        };
        journal.extend(checksum(&[&[kind], piece]).to_le_bytes());
        journal.extend((piece.len() as u16).to_le_bytes());
        journal.push(kind);
        journal.extend(piece);
        if left.is_empty() {
            return;
        }
        rest = left;
        is_first = false;
    }
}

/// What a database holds for a key, or that it was deleted.
#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) key: Vec<u8>,
    /// The higher one counts when there are several for a key.
    pub(crate) sequence: u64,
    pub(crate) value: Option<Vec<u8>>,
}

/// The entries that are in no table: the sequence number and the value for a key.
pub(crate) type Memory = BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>;

/// Adds the entries of a journal, and tells the last sequence number.
pub(crate) fn replay(path: &Path, memory: &mut Memory) -> Result<u64, MoveError> {
    fn read(mut batch: &[u8], memory: &mut Memory) -> Option<u64> {
        let first = fixed_64(&mut batch)?;
        let count = u64::from(fixed_32(&mut batch)?);
        let end = first.checked_add(count)?;
        for sequence in first..end {
            let kind = take(&mut batch, 1)?;
            let key = sized(&mut batch)?.to_vec();
            let value = match kind {
                [DELETED] => None,
                [VALUE] => Some(sized(&mut batch)?.to_vec()),
                _ => return None,
            };
            memory.insert(key, (sequence, value));
        }
        batch.is_empty().then_some(end.saturating_sub(1))
    }
    let mut last = 0;
    for batch in read_journal(path)? {
        let end = read(&batch, memory).ok_or_else(|| damaged(path, "a batch cannot be read"))?;
        last = last.max(end);
    }
    Ok(last)
}

/// A table in the list of a database. Its first and last key have their tail.
#[derive(Debug, Clone)]
pub(crate) struct Table {
    pub(crate) path: PathBuf,
    number: u64,
    size: u64,
    smallest: Vec<u8>,
    largest: Vec<u8>,
}

/// A key without its tail. The keys of a [`Table`] have one.
fn plain(key: &[u8]) -> &[u8] {
    &key[..key.len().saturating_sub(KEY_TAIL)]
}

impl Table {
    pub(crate) fn first(&self) -> &[u8] {
        plain(&self.smallest)
    }

    pub(crate) fn last(&self) -> &[u8] {
        plain(&self.largest)
    }
}

/// The list of a database.
#[derive(Debug, Default)]
pub(crate) struct List {
    /// Journals from this number on are not in tables yet.
    pub(crate) journal: u64,
    /// One more such journal, or 0.
    pub(crate) previous_journal: u64,
    /// The number of the next file.
    pub(crate) next: u64,
    /// The last sequence number.
    pub(crate) sequence: u64,
    /// The tables by level. Those of a level overlap only in the first one.
    pub(crate) levels: Vec<Vec<Table>>,
}

impl List {
    pub(crate) fn read(directory: &Path, name: &str) -> Result<Self, MoveError> {
        let path = directory.join(name);
        let mut list = Self::default();
        for change in read_journal(&path)? {
            list.change(directory, &change)
                .ok_or_else(|| damaged(&path, "a change of the list cannot be read"))?;
        }
        if list.next == 0 {
            return Err(damaged(&path, "the list is not whole"));
        }
        for (level, tables) in list.levels.iter_mut().enumerate() {
            for table in tables.iter_mut().filter(|table| !table.path.exists()) {
                // What LevelDB called them once.
                table.path.set_extension("sst");
            }
            if level > 0 {
                tables.sort_by(|one, other| one.first().cmp(other.first()));
                if tables.is_sorted_by(|one, other| one.last() <= other.first()) {
                    continue;
                }
                return Err(damaged(&path, "tables of a level overlap"));
            }
        }
        Ok(list)
    }

    fn change(&mut self, directory: &Path, mut change: &[u8]) -> Option<()> {
        fn level(change: &mut &[u8]) -> Option<usize> {
            number(change)
                .filter(|level| *level < MAX_LEVEL)?
                .try_into()
                .ok()
        }
        while !change.is_empty() {
            match number(&mut change)? {
                1 => {
                    if sized(&mut change)? != COMPARATOR {
                        return None;
                    }
                }
                2 => self.journal = number(&mut change)?,
                3 => self.next = number(&mut change)?,
                4 => self.sequence = number(&mut change)?,
                5 => {
                    level(&mut change)?;
                    sized(&mut change)?;
                }
                6 => {
                    let level = level(&mut change)?;
                    let number = number(&mut change)?;
                    if let Some(tables) = self.levels.get_mut(level) {
                        tables.retain(|table| table.number != number);
                    }
                }
                7 => {
                    let level = level(&mut change)?;
                    let number = number(&mut change)?;
                    let table = Table {
                        path: directory.join(table_name(number)),
                        number,
                        size: self::number(&mut change)?,
                        smallest: sized(&mut change)?.to_vec(),
                        largest: sized(&mut change)?.to_vec(),
                    };
                    if table.smallest.len().min(table.largest.len()) < KEY_TAIL {
                        return None;
                    }
                    self.level(level).push(table);
                }
                9 => self.previous_journal = number(&mut change)?,
                _ => return None,
            }
        }
        Some(())
    }

    fn level(&mut self, level: usize) -> &mut Vec<Table> {
        if self.levels.len() <= level {
            self.levels.resize_with(level + 1, Vec::new);
        }
        &mut self.levels[level]
    }

    /// Adds a table that overlaps none of its level, or is newer than all others.
    pub(crate) fn add(&mut self, level: usize, table: Table) {
        let tables = self.level(level);
        let place = match level {
            0 => tables.len(),
            _ => tables.partition_point(|other| other.first() < table.first()),
        };
        tables.insert(place, table);
    }

    /// Whether a table of a level has keys from one to another, both included.
    pub(crate) fn overlaps(&self, level: usize, first: &[u8], last: &[u8]) -> bool {
        let tables = self.levels.get(level).map_or(&[][..], Vec::as_slice);
        let start = match level {
            0 => 0,
            _ => tables.partition_point(|table| table.last() < first),
        };
        let mut tables = tables[start..].iter();
        match level {
            0 => tables.any(|table| table.last() >= first && table.first() <= last),
            _ => tables.next().is_some_and(|table| table.first() <= last),
        }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut list = Vec::new();
        encode_varint(1, &mut list);
        put_sized(&mut list, COMPARATOR);
        for (tag, number) in [
            (2, self.journal),
            (9, 0),
            (3, self.next),
            (4, self.sequence),
        ] {
            encode_varint(tag, &mut list);
            encode_varint(number, &mut list);
        }
        for (level, tables) in self.levels.iter().enumerate() {
            for table in tables {
                for number in [7, level as u64, table.number, table.size] {
                    encode_varint(number, &mut list);
                }
                put_sized(&mut list, &table.smallest);
                put_sized(&mut list, &table.largest);
            }
        }
        let mut journal = Vec::new();
        add_record(&mut journal, &list);
        journal
    }
}

pub(crate) fn table_name(number: u64) -> String {
    format!("{number:06}.ldb")
}

/// The keys and values of a block in their order. A key names how much it shares with the last.
struct Block {
    content: Vec<u8>,
    /// Where the next entry is.
    at: usize,
    /// Where the entries end.
    end: usize,
    key: Vec<u8>,
    value: Range<usize>,
}

impl Block {
    fn new(content: Vec<u8>) -> Option<Self> {
        let count = content.len().checked_sub(4)?;
        let restarts = fixed_32(&mut &content[count..])? as usize;
        let end = count.checked_sub(restarts.checked_mul(4)?)?;
        Some(Self {
            content,
            at: 0,
            end,
            key: Vec::new(),
            value: 0..0,
        })
    }

    /// Goes to the next entry, and tells whether there is one.
    fn advance(&mut self) -> Option<bool> {
        let mut rest = &self.content[self.at..self.end];
        if rest.is_empty() {
            return Some(false);
        }
        let shared = usize::try_from(number(&mut rest)?).ok()?;
        let own = usize::try_from(number(&mut rest)?).ok()?;
        let length = usize::try_from(number(&mut rest)?).ok()?;
        let own = take(&mut rest, own)?;
        let start = self.end - rest.len();
        take(&mut rest, length)?;
        if shared > self.key.len() {
            return None;
        }
        self.key.truncate(shared);
        self.key.extend(own);
        self.value = start..start + length;
        self.at = start + length;
        (self.key.len() >= KEY_TAIL).then_some(true)
    }

    fn value(&self) -> &[u8] {
        &self.content[self.value.clone()]
    }
}

/// Reads the entries of a table from a key on.
pub(crate) struct Reader {
    path: PathBuf,
    file: File,
    size: u64,
    index: Block,
    block: Option<Block>,
    from: Vec<u8>,
}

impl Reader {
    pub(crate) fn open(path: &Path, from: &[u8]) -> Result<Self, MoveError> {
        let file = File::open(path).map_err(failed(path))?;
        let size = file.metadata().map_err(failed(path))?.len();
        let broken = || damaged(path, "it is no table");
        let mut footer = [0; FOOTER];
        let start = size.checked_sub(FOOTER as u64).ok_or_else(broken)?;
        read_at(&file, start, &mut footer).map_err(failed(path))?;
        let read = || {
            let (mut handles, mut magic) = footer.split_at(FOOTER - 8);
            for _ in 0..2 {
                // That of the filters, which are not used.
                number(&mut handles)?;
            }
            (fixed_64(&mut magic)? == MAGIC).then_some(handles)
        };
        let handle = read().ok_or_else(broken)?;
        Ok(Self {
            index: read_block(path, &file, size, handle)?,
            path: path.to_path_buf(),
            file,
            size,
            block: None,
            from: from.to_vec(),
        })
    }

    pub(crate) fn next(&mut self) -> Result<Option<Entry>, MoveError> {
        let broken = |path: &Path| damaged(path, "a block cannot be read");
        loop {
            if let Some(block) = &mut self.block {
                if block.advance().ok_or_else(|| broken(&self.path))? {
                    let (key, tail) = block.key.split_at(block.key.len() - KEY_TAIL);
                    if key < self.from.as_slice() {
                        continue;
                    }
                    let tail = fixed_64(&mut &tail[..]).unwrap_or_default();
                    return Ok(Some(Entry {
                        key: key.to_vec(),
                        sequence: tail >> 8,
                        value: match tail as u8 {
                            DELETED => None,
                            VALUE => Some(block.value().to_vec()),
                            _ => return Err(broken(&self.path)),
                        },
                    }));
                }
            }
            // The key of a block in the index is not before any key in the block.
            loop {
                if !self.index.advance().ok_or_else(|| broken(&self.path))? {
                    return Ok(None);
                }
                if plain(&self.index.key) >= self.from.as_slice() {
                    break;
                }
            }
            let block = read_block(&self.path, &self.file, self.size, self.index.value())?;
            self.block = Some(block);
        }
    }
}

fn read_at(mut file: &File, start: u64, buffer: &mut [u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(buffer)
}

/// Reads the block of a table that a handle tells the place and the length of.
fn read_block(path: &Path, file: &File, size: u64, mut handle: &[u8]) -> Result<Block, MoveError> {
    let broken = || damaged(path, "a block cannot be read");
    let place = number(&mut handle).zip(number(&mut handle));
    let (start, length) = place.ok_or_else(broken)?;
    let end = start
        .checked_add(length)
        .and_then(|end| end.checked_add(BLOCK_TAIL as u64));
    if end.is_none_or(|end| end > size) {
        return Err(broken());
    }
    let length = length as usize;
    let mut content = vec![0; length + BLOCK_TAIL];
    read_at(file, start, &mut content).map_err(failed(path))?;
    let sum = fixed_32(&mut &content[length + 1..]);
    if sum != Some(checksum(&[&content[..=length]])) {
        return Err(damaged(path, "a block has another checksum"));
    }
    let content = match content[length] {
        PLAIN => {
            content.truncate(length);
            content
        }
        SNAPPY => snap::raw::Decoder::new()
            .decompress_vec(&content[..length])
            .map_err(|_| broken())?,
        _ => return Err(broken()),
    };
    Block::new(content).ok_or_else(broken)
}

#[derive(Default)]
struct BlockWriter {
    content: Vec<u8>,
    restarts: Vec<u8>,
    last: Vec<u8>,
    count: usize,
}

impl BlockWriter {
    fn add(&mut self, key: &[u8], value: &[u8], restart: usize) {
        let mut shared = 0;
        if self.count.is_multiple_of(restart) {
            self.restarts
                .extend((self.content.len() as u32).to_le_bytes());
        } else {
            let pairs = self.last.iter().zip(key);
            shared = pairs.take_while(|(last, byte)| last == byte).count();
        }
        for length in [shared, key.len() - shared, value.len()] {
            encode_varint(length as u64, &mut self.content);
        }
        self.content.extend(&key[shared..]);
        self.content.extend(value);
        self.last.clear();
        self.last.extend(key);
        self.count += 1;
    }

    fn finish(&mut self) -> Vec<u8> {
        if self.restarts.is_empty() {
            self.restarts.extend([0; 4]);
        }
        let mut content = std::mem::take(&mut self.content);
        content.extend(&self.restarts);
        content.extend((self.restarts.len() as u32 / 4).to_le_bytes());
        *self = Self::default();
        content
    }
}

/// Writes a table of entries that come in the order of their keys.
pub(crate) struct Writer {
    file: BufWriter<File>,
    table: Table,
    block: BlockWriter,
    index: BlockWriter,
}

impl Writer {
    pub(crate) fn create(directory: &Path, number: u64) -> Result<Self, MoveError> {
        let path = directory.join(table_name(number));
        Ok(Self {
            file: BufWriter::new(File::create(&path).map_err(failed(&path))?),
            table: Table {
                path,
                number,
                size: 0,
                smallest: Vec::new(),
                largest: Vec::new(),
            },
            block: BlockWriter::default(),
            index: BlockWriter::default(),
        })
    }

    /// The first key.
    pub(crate) fn first(&self) -> &[u8] {
        self.table.first()
    }

    pub(crate) fn size(&self) -> u64 {
        self.table.size
    }

    pub(crate) fn add(&mut self, entry: &Entry) -> Result<(), MoveError> {
        let kind = match entry.value {
            Some(_) => VALUE,
            None => DELETED,
        };
        let tail = entry.sequence << 8 | u64::from(kind);
        let key = [&entry.key[..], &tail.to_le_bytes()].concat();
        let value = entry.value.as_deref().unwrap_or_default();
        self.block.add(&key, value, RESTART);
        if self.table.smallest.is_empty() {
            self.table.smallest.clone_from(&key);
        }
        self.table.largest = key;
        if self.block.content.len() >= TABLE_BLOCK {
            self.end_block()?;
        }
        Ok(())
    }

    fn end_block(&mut self) -> Result<(), MoveError> {
        let content = self.block.finish();
        let handle = self.write(&content)?;
        self.index.add(&self.table.largest, &handle, 1);
        Ok(())
    }

    /// Writes a block, and gives the handle for it.
    fn write(&mut self, content: &[u8]) -> Result<Vec<u8>, MoveError> {
        let path = &self.table.path;
        let compressed = snap::raw::Encoder::new()
            .compress_vec(content)
            .map_err(|_| damaged(path, "a value is too long"))?;
        let (content, kind) = match compressed.len() < content.len() {
            true => (&compressed[..], SNAPPY),
            false => (content, PLAIN),
        };
        let sum = checksum(&[content, &[kind]]).to_le_bytes();
        for piece in [content, &[kind], &sum] {
            self.file.write_all(piece).map_err(failed(path))?;
        }
        let mut handle = Vec::new();
        encode_varint(self.table.size, &mut handle);
        encode_varint(content.len() as u64, &mut handle);
        self.table.size += (content.len() + BLOCK_TAIL) as u64;
        Ok(handle)
    }

    pub(crate) fn finish(mut self) -> Result<Table, MoveError> {
        if !self.block.content.is_empty() {
            self.end_block()?;
        }
        // There are no filters.
        let mut footer = self.write(&BlockWriter::default().finish())?;
        let index = self.index.finish();
        footer.extend(self.write(&index)?);
        footer.resize(FOOTER - 8, 0);
        footer.extend(MAGIC.to_le_bytes());
        self.file
            .write_all(&footer)
            .and_then(|()| self.file.flush())
            .map_err(failed(&self.table.path))?;
        self.table.size += FOOTER as u64;
        Ok(self.table)
    }
}
