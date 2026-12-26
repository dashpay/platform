//! A signing record that takes one write to the disk for each change. It is for a chain on which a
//! validator signs so often that the time of a disk counts.
//!
//! The file has two places, and each change overwrites the older one. A power cut in the middle of
//! that leaves a place that cannot be read. So does a disk that lost something later, when the
//! signature may be out: nothing in the file tells one from the other. So a file with such a place
//! has no record any more, whatever the other place says. An old copy of the whole file is not
//! noticed: a record is never restored from a copy.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::record::{private, sync_directory, Record, RecordStore};

/// The bytes of a place. It is at least a block of the file system, so what goes wrong while one is
/// written does not touch the other.
const PLACE: usize = 1024 * 1024;
/// How many of them a record can take.
const ROOM: usize = 64 * 1024;
const MAGIC: [u8; 8] = *b"twoplace";
/// The magic, the number of the change, the length of the record and the checksum.
const HEAD: usize = 8 + 8 + 4 + 32;

/// The file of a record, and what it needs of the file system.
trait Place: Send {
    /// Opens the file, if there is one. Gives its length.
    fn open(&mut self) -> io::Result<Option<u64>>;

    /// Makes a file without a name. Gives the size of the blocks it consists of.
    fn make(&mut self) -> io::Result<u64>;

    /// Gives the file that was made its name.
    fn name(&mut self) -> io::Result<()>;

    fn read(&self, bytes: &mut [u8], at: u64) -> io::Result<()>;

    fn write(&self, bytes: &[u8], at: u64) -> io::Result<()>;

    /// Has all that was written reach the disk.
    fn sync(&self) -> io::Result<()>;

    /// Has the name of the file reach the disk, or that it has none.
    fn sync_name(&self) -> io::Result<()>;

    /// Takes the name away, and gives it another one if the file is to be kept.
    fn unname(&mut self, is_kept: bool) -> io::Result<()>;
}

struct Named {
    path: PathBuf,
    _lock: File,
    file: Option<File>,
}

impl Named {
    fn file(&self) -> io::Result<&File> {
        self.file.as_ref().ok_or(io::ErrorKind::NotFound.into())
    }
}

impl Place for Named {
    fn open(&mut self) -> io::Result<Option<u64>> {
        let file = match private().read(true).create(false).open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let length = file.metadata()?.len();
        self.file = Some(file);
        Ok(Some(length))
    }

    fn make(&mut self) -> io::Result<u64> {
        let next = self.path.with_extension("next");
        let file = private().read(true).truncate(true).open(&next)?;
        let block = file.metadata()?.blksize();
        self.file = Some(file);
        Ok(block)
    }

    fn name(&mut self) -> io::Result<()> {
        fs::rename(self.path.with_extension("next"), &self.path)
    }

    fn read(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
        self.file()?.read_exact_at(bytes, at)
    }

    fn write(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        self.file()?.write_all_at(bytes, at)
    }

    fn sync(&self) -> io::Result<()> {
        self.file()?.sync_data()
    }

    fn sync_name(&self) -> io::Result<()> {
        sync_directory(&self.path)
    }

    fn unname(&mut self, is_kept: bool) -> io::Result<()> {
        self.file = None;
        let gone = match is_kept {
            true => fs::rename(&self.path, self.path.with_extension("damaged")),
            false => fs::remove_file(&self.path),
        };
        gone.or_else(|error| match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        })
    }
}

/// A record in a file with two places, which this process locks for as long as the value lives.
pub struct PlacedRecord {
    file: Box<dyn Place>,
    /// The number of the last change, once the record was read or made.
    last: Option<u64>,
}

fn damaged(what: &str) -> io::Error {
    let text = format!("the signing record is damaged: {what}");
    io::Error::new(io::ErrorKind::InvalidData, text)
}

fn checksum(number: u64, content: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MAGIC);
    hasher.update(number.to_le_bytes());
    hasher.update((content.len() as u32).to_le_bytes());
    hasher.update(content);
    hasher.finalize().into()
}

fn encode(number: u64, record: &Record) -> io::Result<Vec<u8>> {
    let content = serde_json::to_vec(record)?;
    if HEAD + content.len() > ROOM {
        return Err(io::Error::other("the signing record is too long"));
    }
    let mut bytes = MAGIC.to_vec();
    bytes.extend(number.to_le_bytes());
    bytes.extend((content.len() as u32).to_le_bytes());
    bytes.extend(checksum(number, &content));
    bytes.extend(content);
    Ok(bytes)
}

fn decode(place: &[u8]) -> io::Result<(u64, Record)> {
    let (magic, rest) = place.split_first_chunk::<8>().ok_or(damaged("a head"))?;
    let (number, rest) = rest.split_first_chunk::<8>().ok_or(damaged("a head"))?;
    let (length, rest) = rest.split_first_chunk::<4>().ok_or(damaged("a head"))?;
    let (sum, rest) = rest.split_first_chunk::<32>().ok_or(damaged("a head"))?;
    let number = u64::from_le_bytes(*number);
    let content = rest.get(..u32::from_le_bytes(*length) as usize);
    let content = content.ok_or(damaged("a length"))?;
    if *magic != MAGIC || checksum(number, content) != *sum {
        return Err(damaged("a checksum"));
    }
    let record = serde_json::from_slice(content).map_err(|_| damaged("a record"))?;
    Ok((number, record))
}

impl PlacedRecord {
    /// Takes the file for this process, or fails when another one has it.
    pub fn open(path: &Path) -> io::Result<Self> {
        let lock = private().open(path.with_extension("lock"))?;
        lock.try_lock()?;
        let file = Named {
            path: path.to_path_buf(),
            _lock: lock,
            file: None,
        };
        Ok(Self::new(file))
    }

    fn new(file: impl Place + 'static) -> Self {
        Self {
            file: Box::new(file),
            last: None,
        }
    }

    /// Puts a damaged file out of the way. The validator has lost its record then.
    pub fn set_aside(&mut self) -> io::Result<()> {
        self.last = None;
        self.file.unname(true)?;
        self.file.sync_name()
    }

    /// Both places have the record at first, so that they are allocated and can be read.
    fn create(&mut self, record: &Record) -> io::Result<()> {
        let mut content = vec![0; 2 * PLACE];
        for number in [0, 1] {
            let bytes = encode(number, record)?;
            let start = number as usize * PLACE;
            content[start..start + bytes.len()].copy_from_slice(&bytes);
        }
        if self.file.make()? > PLACE as u64 {
            return Err(io::Error::other(
                "the file system has blocks that are too large for a signing record",
            ));
        }
        self.file.write(&content, 0)?;
        self.file.sync()?;
        self.file.name()?;
        self.file.sync_name()?;
        self.last = Some(1);
        Ok(())
    }
}

impl RecordStore for PlacedRecord {
    fn load(&mut self) -> io::Result<Option<Record>> {
        self.last = None;
        match self.file.open()? {
            None => return Ok(None),
            Some(length) if length == 2 * PLACE as u64 => {}
            Some(_) => return Err(damaged("a file of another length")),
        }
        let mut places = [vec![0; ROOM], vec![0; ROOM]];
        for (number, place) in places.iter_mut().enumerate() {
            let read = self.file.read(place, (number * PLACE) as u64);
            read.map_err(|error| damaged(&format!("a place that cannot be read, {error}")))?;
        }
        let (first, second) = (decode(&places[0])?, decode(&places[1])?);
        if first.0 % 2 != 0 || second.0 % 2 != 1 || first.0.abs_diff(second.0) != 1 {
            return Err(damaged("places that do not follow each other"));
        }
        // A process that died after a write may not have synced it, or its sync failed, and then
        // the disk never hears of it. Written again it does, and that changes nothing.
        for (number, place) in places.iter().enumerate() {
            self.file.write(place, (number * PLACE) as u64)?;
        }
        self.file.sync()?;
        self.file.sync_name()?;
        let (number, record) = match first.0 > second.0 {
            true => first,
            false => second,
        };
        self.last = Some(number);
        Ok(Some(record))
    }

    fn save(&mut self, record: &Record) -> io::Result<()> {
        if self.last.is_none() && self.load()?.is_none() {
            return self.create(record);
        }
        // Nobody knows what is on disk after a write that failed, so the next one reads it first.
        let number = self.last.take().ok_or(damaged("no file"))? + 1;
        let place = number % 2 * PLACE as u64;
        self.file.write(&encode(number, record)?, place)?;
        self.file.sync()?;
        self.last = Some(number);
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        self.last = None;
        self.file.unname(false)?;
        self.file.sync_name()
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;
    use std::sync::{Arc, Mutex};

    use super::*;

    fn record(height: i64) -> Record {
        Record::beginning("chain/orders", [7; 32], height)
    }

    /// The file after so many changes: the first one makes it.
    fn file_after(directory: &Path, changes: i64) -> Vec<u8> {
        let path = directory.join(format!("{changes}.record"));
        let mut store = PlacedRecord::open(&path).unwrap();
        store.clear().unwrap();
        for height in 1..=changes {
            store.save(&record(height)).unwrap();
        }
        fs::read(&path).unwrap()
    }

    /// What a new process finds in a file.
    fn found(directory: &Path, content: &[u8]) -> io::Result<Option<Record>> {
        let path = directory.join("found.record");
        fs::write(&path, content).unwrap();
        PlacedRecord::open(&path).unwrap().load()
    }

    fn is_damaged(found: io::Result<Option<Record>>) -> bool {
        found.is_err_and(|error| error.kind() == io::ErrorKind::InvalidData)
    }

    #[test]
    fn should_give_the_last_record_after_each_change() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("orders.record");
        for height in 1..=9 {
            let mut store = PlacedRecord::open(&path).unwrap();
            let before = store.load().unwrap();
            assert_eq!(before, (height > 1).then(|| record(height - 1)));
            store.save(&record(height)).unwrap();
            assert_eq!(store.load().unwrap(), Some(record(height)));
        }
        let mut store = PlacedRecord::open(&path).unwrap();
        assert!(PlacedRecord::open(&path).is_err(), "it is locked");
        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
    }

    /// A power cut leaves any part of a write. Whatever it leaves is the record before, the new one,
    /// or a damaged file, and never the one before when the new one may have been in use.
    #[test]
    fn should_know_a_write_that_is_torn_at_any_length() {
        let directory = tempfile::tempdir().unwrap();
        for changes in [2, 3] {
            let old = file_after(directory.path(), changes);
            let new = file_after(directory.path(), changes + 1);
            let start = (changes as usize + 1) % 2 * PLACE;
            let length = encode(changes as u64 + 1, &record(changes + 1))
                .unwrap()
                .len();
            assert!(old[..start] == new[..start], "the other place stays");
            assert!(old[start + length..] == new[start + length..]);
            // The disk may write the end of it first.
            let parts = (0..=length).flat_map(|at| [start..start + at, start + at..start + length]);
            for part in parts {
                let mut content = old.clone();
                content[part.clone()].copy_from_slice(&new[part.clone()]);
                let found = found(directory.path(), &content);
                if content == new {
                    assert_eq!(found.unwrap(), Some(record(changes + 1)));
                } else if content == old {
                    assert_eq!(found.unwrap(), Some(record(changes)));
                } else {
                    assert!(is_damaged(found), "{part:?}");
                }
            }
        }
    }

    /// The file has its name only once all of it is on disk.
    #[test]
    fn should_have_no_record_after_a_power_cut_while_it_is_made() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("orders.record");
        let whole = file_after(directory.path(), 1);
        for length in [0, 1, HEAD, PLACE, PLACE + HEAD, whole.len()] {
            fs::write(path.with_extension("next"), &whole[..length]).unwrap();
            let mut store = PlacedRecord::open(&path).unwrap();
            assert_eq!(store.load().unwrap(), None);
        }
        let mut store = PlacedRecord::open(&path).unwrap();
        store.save(&record(4)).unwrap();
        assert_eq!(store.load().unwrap(), Some(record(4)));
        let cut = &whole[..whole.len() - 1];
        assert!(is_damaged(found(directory.path(), cut)));
    }

    /// Any one bit. The signature of the newest record may be out, and the other place does not say.
    #[test]
    fn should_have_no_record_when_a_place_is_damaged() {
        let directory = tempfile::tempdir().unwrap();
        let whole = file_after(directory.path(), 4);
        let length = encode(4, &record(4)).unwrap().len();
        for start in [0, PLACE] {
            for at in 0..length {
                let mut content = whole.clone();
                content[start + at] ^= 1;
                assert!(is_damaged(found(directory.path(), &content)), "byte {at}");
            }
        }
        for places in [vec![0], vec![1], vec![0, 1]] {
            let mut content = whole.clone();
            for place in places {
                content[place * PLACE..][..PLACE].fill(0);
            }
            assert!(is_damaged(found(directory.path(), &content)));
        }
    }

    /// Each place is good, and one of them is not of this time.
    #[test]
    fn should_have_no_record_when_a_place_comes_from_an_old_copy() {
        let directory = tempfile::tempdir().unwrap();
        let old = file_after(directory.path(), 2);
        let whole = file_after(directory.path(), 6);
        for place in [0, PLACE] {
            let mut content = whole.clone();
            content[place..place + PLACE].copy_from_slice(&old[place..place + PLACE]);
            assert!(is_damaged(found(directory.path(), &content)));
        }
        let mut turned = whole[PLACE..].to_vec();
        turned.extend(&whole[..PLACE]);
        assert!(is_damaged(found(directory.path(), &turned)));
    }

    /// A process that died after a write and before the sync has the newest record in no safe place.
    #[test]
    fn should_not_write_over_a_file_that_it_cannot_read() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("orders.record");
        let mut content = file_after(directory.path(), 3);
        content[HEAD] ^= 1;
        fs::write(&path, &content).unwrap();
        let mut store = PlacedRecord::open(&path).unwrap();
        assert!(store.save(&record(9)).is_err());
        assert!(fs::read(&path).unwrap() == content);
        store.set_aside().unwrap();
        assert_eq!(store.load().unwrap(), None);
        store.save(&record(9)).unwrap();
        assert_eq!(store.load().unwrap(), Some(record(9)));
        let aside = fs::read(path.with_extension("damaged")).unwrap();
        assert!(aside == content);
    }
    /// A disk that forgets at a power cut what was not synced, or keeps any part of it.
    #[derive(Clone, Default)]
    struct Drive(Arc<Mutex<Cells>>);

    #[derive(Clone, Default)]
    struct Cells {
        /// The files, as programs see them and as they are on the disk.
        files: Vec<(Vec<u8>, Vec<u8>)>,
        /// The writes of a file that are not on the disk, and that the next sync takes there.
        dirty: Vec<(usize, usize, Vec<u8>)>,
        /// Which file has the name, for programs and on the disk.
        name: (Option<usize>, Option<usize>),
        /// The file that is open.
        open: Option<usize>,
        /// How many calls there will be before one fails, and all after it.
        left: Option<usize>,
        /// Whether only that one call fails.
        goes_on: bool,
        cannot_read: bool,
        block: u64,
    }

    impl Drive {
        fn cells(&self) -> std::sync::MutexGuard<'_, Cells> {
            self.0.lock().unwrap()
        }

        /// Counts a call that changes something.
        fn call(&self) -> io::Result<std::sync::MutexGuard<'_, Cells>> {
            let mut cells = self.cells();
            match cells.left {
                Some(0) => {
                    if cells.goes_on {
                        cells.left = None;
                        // The disk takes the writes for done, and never hears of them.
                        cells.dirty.clear();
                    }
                    Err(io::Error::other("no power"))
                }
                left => {
                    cells.left = left.map(|left| left - 1);
                    Ok(cells)
                }
            }
        }

        fn failing_after(&self, calls: usize) {
            self.cells().left = Some(calls);
        }

        /// The disk after a power cut. A part of each write that was not synced got there, from its
        /// start or its end, and the name did or did not.
        fn after_cut(&self, part: impl Fn(usize) -> Range<usize>, has_name: bool) -> Self {
            let mut cells = self.cells().clone();
            for (file, at, bytes) in std::mem::take(&mut cells.dirty) {
                let kept = part(bytes.len());
                let disk = &mut cells.files[file].1;
                disk.resize(disk.len().max(at + kept.end), 0);
                disk[at + kept.start..at + kept.end].copy_from_slice(&bytes[kept]);
            }
            for (seen, disk) in &mut cells.files {
                seen.clone_from(disk);
            }
            if has_name {
                cells.name.1 = cells.name.0;
            }
            cells.name.0 = cells.name.1;
            (cells.open, cells.left) = (None, None);
            Self(Arc::new(Mutex::new(cells)))
        }

        fn record(&self) -> PlacedRecord {
            PlacedRecord::new(self.clone())
        }
    }

    impl Place for Drive {
        fn open(&mut self) -> io::Result<Option<u64>> {
            let mut cells = self.cells();
            cells.open = cells.name.0;
            Ok(cells.open.map(|file| cells.files[file].0.len() as u64))
        }

        fn make(&mut self) -> io::Result<u64> {
            let mut cells = self.call()?;
            cells.files.push(Default::default());
            cells.open = Some(cells.files.len() - 1);
            Ok(cells.block)
        }

        fn name(&mut self) -> io::Result<()> {
            let mut cells = self.call()?;
            cells.name.0 = cells.open;
            Ok(())
        }

        fn read(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
            let cells = self.cells();
            if cells.cannot_read {
                return Err(io::Error::from_raw_os_error(5));
            }
            let content = &cells.files[cells.open.unwrap()].0[at as usize..];
            bytes.copy_from_slice(&content[..bytes.len()]);
            Ok(())
        }

        fn write(&self, bytes: &[u8], at: u64) -> io::Result<()> {
            // What a call that fails wrote may be there all the same.
            let result = self.call().map(drop);
            let mut cells = self.cells();
            let (file, at) = (cells.open.unwrap(), at as usize);
            let content = &mut cells.files[file].0;
            content.resize(content.len().max(at + bytes.len()), 0);
            content[at..at + bytes.len()].copy_from_slice(bytes);
            cells.dirty.push((file, at, bytes.to_vec()));
            result
        }

        fn sync(&self) -> io::Result<()> {
            let mut cells = self.call()?;
            let file = cells.open.unwrap();
            for (_, at, bytes) in cells
                .dirty
                .extract_if(.., |write| write.0 == file)
                .collect::<Vec<_>>()
            {
                let disk = &mut cells.files[file].1;
                disk.resize(disk.len().max(at + bytes.len()), 0);
                disk[at..at + bytes.len()].copy_from_slice(&bytes);
            }
            Ok(())
        }

        fn sync_name(&self) -> io::Result<()> {
            let mut cells = self.call()?;
            cells.name.1 = cells.name.0;
            Ok(())
        }

        fn unname(&mut self, _: bool) -> io::Result<()> {
            let mut cells = self.call()?;
            (cells.open, cells.name.0) = (None, None);
            Ok(())
        }
    }

    type Part = fn(usize) -> Range<usize>;

    const PARTS: [Part; 4] = [|_| 0..0, |all| 0..all, |all| 0..all / 3, |all| all / 3..all];

    /// All that a disk can have after a power cut now.
    fn cuts(drive: &Drive) -> impl Iterator<Item = Drive> + '_ {
        let ways = PARTS.iter().flat_map(|part| [(part, false), (part, true)]);
        ways.map(|(part, has_name)| drive.after_cut(part, has_name))
    }

    /// Whoever was told that a record is saved finds it after a power cut, or a later one, or a
    /// damaged file: never an older one, or none.
    #[test]
    fn should_have_on_disk_what_it_said_is_saved() {
        for calls in 0..14 {
            let drive = Drive::default();
            drive.failing_after(calls);
            let mut store = drive.record();
            let saved = (1..=4)
                .take_while(|height| store.save(&record(*height)).is_ok())
                .count() as i64;
            for disk in cuts(&drive) {
                match disk.record().load() {
                    Ok(None) => assert_eq!(saved, 0, "{calls}"),
                    Ok(Some(found)) => {
                        let height = found.position.height;
                        assert!((saved..=saved + 1).contains(&height), "{calls}: {height}");
                    }
                    Err(error) => {
                        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                        let is_cut_short = !drive.cells().dirty.is_empty();
                        assert!(saved > 0 && is_cut_short, "{calls}: {error}");
                    }
                }
            }
        }
    }

    /// A process that died before its sync, or was told that a sync failed, leaves a record that
    /// only programs see.
    #[test]
    fn should_have_on_disk_what_it_reads() {
        let new = [(true, 2), (true, 4)];
        let changed = [0, 1, 4, 5].map(|calls| (false, calls));
        for (is_new, calls) in new.into_iter().chain(changed) {
            for goes_on in [false, true] {
                let drive = Drive::default();
                if !is_new {
                    drive.record().save(&record(1)).unwrap();
                }
                drive.cells().goes_on = goes_on;
                drive.failing_after(calls);
                drive.record().save(&record(2)).unwrap_err();
                drive.cells().left = None;
                let read = drive.record().load().unwrap();
                for disk in cuts(&drive) {
                    assert_eq!(disk.record().load().unwrap(), read, "{is_new} {calls}");
                }
            }
        }
    }

    #[test]
    fn should_go_on_after_a_write_that_failed() {
        for calls in [0, 1] {
            let drive = Drive::default();
            let mut store = drive.record();
            store.save(&record(1)).unwrap();
            drive.cells().goes_on = true;
            drive.failing_after(calls);
            store.save(&record(2)).unwrap_err();
            store.save(&record(3)).unwrap();
            for disk in cuts(&drive) {
                assert_eq!(disk.record().load().unwrap(), Some(record(3)));
            }
        }
    }

    #[test]
    fn should_take_a_place_that_the_disk_cannot_read_for_a_damaged_one() {
        let drive = Drive::default();
        drive.record().save(&record(1)).unwrap();
        drive.cells().cannot_read = true;
        assert!(is_damaged(drive.record().load()));
        assert!(is_damaged(drive.record().save(&record(2)).map(|()| None)));
    }

    #[test]
    fn should_refuse_a_file_system_whose_blocks_hold_both_places() {
        let drive = Drive::default();
        drive.cells().block = PLACE as u64;
        drive.record().save(&record(1)).unwrap();
        let drive = Drive::default();
        drive.cells().block = PLACE as u64 + 1;
        drive.record().save(&record(1)).unwrap_err();
        assert_eq!(drive.record().load().unwrap(), None);
    }

    /// Once it says that a file is out of the way, that file never comes back.
    #[test]
    fn should_not_find_again_what_it_set_aside_or_forgot() {
        for is_kept in [false, true] {
            let drive = Drive::default();
            drive.record().save(&record(1)).unwrap();
            let mut store = drive.record();
            let gone = match is_kept {
                true => store.set_aside(),
                false => store.clear(),
            };
            gone.unwrap();
            for disk in cuts(&drive) {
                assert_eq!(disk.record().load().unwrap(), None);
            }
        }
    }
}
