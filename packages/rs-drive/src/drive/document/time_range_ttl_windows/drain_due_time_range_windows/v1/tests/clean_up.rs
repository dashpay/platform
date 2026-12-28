//! What is done in the storage after a block that dropped trees, with a flush of GroveDB before it.

use super::*;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::Duration;

const NAME: &str = "drive::document::time_range_ttl_windows::drain_due_time_range_windows::v1::tests::clean_up::a_node_that_gets_killed";
const DIRECTORY: &str = "DRIVE_TEST_DIRECTORY";
const BLOCKS: u64 = 30;

/// Notes that are ranked in windows, a small one and a large one.
fn contract() -> DataContract {
    let (_, indices) = kinds().swap_remove(1);
    contract_of(indices)
}

impl Notes<'_> {
    /// The state after a block of a chain in which each block depends on its number alone.
    fn run_block(&self, number: u64) -> [u8; 32] {
        let time_ms = START + number * SECOND;
        let mut random = StdRng::seed_from_u64(number);
        let block = self.drive.grove.start_transaction();
        for place in 0..3 {
            let note = random_note(&mut random, number * 10 + place, time_ms);
            self.insert(&note, time_ms, &block);
        }
        self.end_block(time_ms, &block);
        self.drive.grove.commit_transaction(block).unwrap().unwrap();
        self.root()
    }

    fn root(&self) -> [u8; 32] {
        let grove_version = &self.version.drive.grove_version;
        let root = self.drive.grove.root_hash(None, grove_version);
        root.unwrap().unwrap()
    }

    /// Makes the next clean-up one that takes long, so it flushes before.
    fn expect_much(&self) {
        let dropped = &self.drive.dropped_trees;
        dropped.in_last_run.store(1_024, Ordering::Relaxed);
        dropped.in_memtable.store(1_024, Ordering::Relaxed);
    }

    /// All notes of the windows that still live, and the proof of them.
    fn proofs(&self, time_ms: u64) -> Vec<Vec<u8>> {
        let document_type = self.contract.document_type_for_name("note").unwrap();
        let transform = document_type.indexes()["a"].time_range.clone().unwrap();
        let windows = (0..3).map(|before| time_ms - before * SECOND);
        let proofs = windows.map(|window| {
            let mut query = DriveDocumentQuery::from_value(
                platform_value!({ "where": [["$createdAt", "==", window]] }),
                self.contract,
                document_type,
                &DriveConfig::default(),
                self.version,
            )
            .unwrap();
            query.resolved_time_ranges = vec![ResolvedTimeRange {
                transform: transform.clone().into(),
            }];
            let proof = query.execute_with_proof(&self.drive, None, None, self.version);
            proof.unwrap().0
        });
        proofs.collect()
    }
}

/// Nodes flush after different blocks, and one that starts again begins to count anew.
#[test]
fn should_leave_the_same_whenever_a_node_flushes() {
    let contract = contract();
    let [never, sometimes] = [(); 2].map(|_| Notes {
        drive: drive_with(&contract),
        contract: &contract,
        version: PlatformVersion::latest(),
    });
    let mut random = StdRng::seed_from_u64(1);
    let mut flushes = 0;
    for number in 0..200 {
        let roots = [&never, &sometimes].map(|to| to.run_block(number));
        assert_eq!(roots[0], roots[1], "{number}");
        let version = never.version;
        let kept = never.drive.clean_up_dropped_trees_v0(version).unwrap();
        if random.gen_bool(0.3) {
            sometimes.expect_much();
        }
        let cleaned = sometimes.drive.clean_up_dropped_trees(version).unwrap();
        assert_eq!(kept.report, cleaned.report);
        flushes += usize::from(matches!(cleaned.flush, Some(Ok(()))));
        assert_eq!(never.root(), sometimes.root());
        let time_ms = START + number * SECOND;
        assert_eq!(never.proofs(time_ms), sometimes.proofs(time_ms));
    }
    assert!(flushes > 40, "{flushes}");
    assert_eq!(never.stored_keys(), sometimes.stored_keys());
}

#[test]
fn should_flush_only_where_the_clean_up_would_take_longer() {
    let contract = contract();
    let notes = Notes {
        drive: drive_with(&contract),
        contract: &contract,
        version: PlatformVersion::latest(),
    };
    let dropped = &notes.drive.dropped_trees;
    for (now, before, is_flushed) in [
        (256, 1_171, false),
        (256, 1_172, true),
        (1_024, 292, false),
        (1_024, 293, true),
        (5_000, 0, false),
        (0, 1_000_000, false),
    ] {
        dropped.in_last_run.store(now, Ordering::Relaxed);
        dropped.in_memtable.store(before, Ordering::Relaxed);
        let cleaned = notes.drive.clean_up_dropped_trees(notes.version).unwrap();
        assert_eq!(cleaned.flush.is_some(), is_flushed, "{now} after {before}");
        let left = dropped.in_memtable.load(Ordering::Relaxed);
        assert_eq!(left, if is_flushed { 0 } else { before });
        assert_eq!(dropped.in_last_run.load(Ordering::Relaxed), 0);
    }
    // Before protocol version 18 nothing is flushed.
    notes.expect_much();
    let version = PlatformVersion::get(17).unwrap();
    let cleaned = notes.drive.clean_up_dropped_trees(version).unwrap();
    assert!(cleaned.flush.is_none());
}

#[test]
fn should_clean_up_and_try_again_when_a_flush_fails() {
    let contract = contract();
    let notes = Notes {
        drive: drive_with(&contract),
        contract: &contract,
        version: PlatformVersion::latest(),
    };
    for number in 0..10 {
        notes.run_block(number);
    }
    let root = notes.root();
    notes.expect_much();
    let fail = || Err(GroveError::InternalError("no space".to_string()));
    let cleaned = notes.drive.clean_up_dropped_trees_v1(fail, notes.version);
    let cleaned = cleaned.unwrap();
    assert!(matches!(cleaned.flush, Some(Err(_))));
    assert!(cleaned.report.reclaimed_records > 0);
    assert_eq!(notes.root(), root);
    let dropped = &notes.drive.dropped_trees;
    let before = dropped.in_memtable.load(Ordering::Relaxed);
    assert_eq!(before, 1_024 + cleaned.report.reclaimed_records);
    dropped.in_last_run.store(1_024, Ordering::Relaxed);
    let again = notes.drive.clean_up_dropped_trees(notes.version).unwrap();
    assert!(matches!(again.flush, Some(Ok(()))));
    assert_eq!(again.report, Default::default());
    notes.check(None);
}

/// Nobody calls it then, but the next block could begin meanwhile.
#[test]
fn should_leave_alone_what_an_open_block_has_written() {
    let contract = contract();
    let [alone, notes] = [(); 2].map(|_| Notes {
        drive: drive_with(&contract),
        contract: &contract,
        version: PlatformVersion::latest(),
    });
    for number in 0..10 {
        assert_eq!(alone.run_block(number), notes.run_block(number));
    }
    for is_committed in [false, true] {
        let before = notes.root();
        let time_ms = START + 10 * SECOND;
        let note = random_note(&mut StdRng::seed_from_u64(1_000), 100, time_ms);
        let block = notes.drive.grove.start_transaction();
        notes.insert(&note, time_ms, &block);
        let drained = notes.end_block(time_ms, &block);
        assert!(drained.dropped_trees > 0);
        notes.expect_much();
        let cleaned = notes.drive.clean_up_dropped_trees(notes.version).unwrap();
        assert!(matches!(cleaned.flush, Some(Ok(()))));
        // Those of the blocks before, and none of the open one.
        assert_eq!(cleaned.report.reclaimed_records > 0, !is_committed);
        assert_eq!(notes.root(), before);
        if !is_committed {
            notes.drive.grove.rollback_transaction(&block).unwrap();
            assert_eq!(notes.root(), before);
            continue;
        }
        notes
            .drive
            .grove
            .commit_transaction(block)
            .unwrap()
            .unwrap();
        let block = alone.drive.grove.start_transaction();
        alone.insert(&note, time_ms, &block);
        assert_eq!(alone.end_block(time_ms, &block), drained);
        alone
            .drive
            .grove
            .commit_transaction(block)
            .unwrap()
            .unwrap();
        assert_eq!(notes.root(), alone.root());
        let cleaned = notes.drive.clean_up_dropped_trees(notes.version).unwrap();
        assert_eq!(
            cleaned.report.reclaimed_records,
            u64::from(drained.dropped_trees)
        );
        notes.check(None);
    }
}

/// Runs blocks in the directory that it is given, from the one after the last, and flushes after each.
#[test]
#[ignore = "runs in a process of its own that the next test kills"]
fn a_node_that_gets_killed() {
    let Ok(directory) = std::env::var(DIRECTORY) else {
        return;
    };
    let contract = contract();
    let notes = Notes {
        drive: Drive::open(directory, None).unwrap().0,
        contract: &contract,
        version: PlatformVersion::latest(),
    };
    let first = after_the_last(&notes);
    println!("begins");
    for number in first..BLOCKS {
        notes.run_block(number);
        notes.expect_much();
        let cleaned = notes.drive.clean_up_dropped_trees(notes.version).unwrap();
        assert!(matches!(cleaned.flush, Some(Ok(()))));
    }
}

/// Each block writes to the window that begins with it, in the grid with one for each second.
fn after_the_last(notes: &Notes) -> u64 {
    let block = notes.drive.grove.start_transaction();
    let levels = notes.levels();
    let is_fine = |level: &IndexLevel| level.time_range().unwrap().step_seconds == 1;
    let (path, _) = levels.iter().find(|(_, level)| is_fine(level)).unwrap();
    let all = Query::new_range_full();
    let windows = notes
        .drive
        .elements_at(path, all, None, Some(&block), notes.version);
    let last = windows.unwrap().pop().map(|(key, _)| {
        let time_ms = DocumentPropertyType::decode_date_timestamp(&key).unwrap();
        (time_ms - START) / SECOND
    });
    last.map_or(0, |last| last + 1)
}

#[test]
fn should_lose_nothing_when_a_node_dies_between_two_blocks() {
    let contract = contract();
    let version = PlatformVersion::latest();
    let [own, directory] = [(); 2].map(|_| tempfile::tempdir().unwrap());
    let open = |path: &std::path::Path| Notes {
        drive: Drive::open(path, None).unwrap().0,
        contract: &contract,
        version,
    };
    for path in [own.path(), directory.path()] {
        let drive = open(path).drive;
        drive.create_initial_state_structure(None, version).unwrap();
        let block = BlockInfo::default();
        let flags = StorageFlags::optional_default_as_cow();
        drive
            .apply_contract(&contract, block, true, flags, None, version)
            .unwrap();
    }
    let control = open(own.path());
    let mut roots = vec![control.root()];
    for number in 0..BLOCKS {
        roots.push(control.run_block(number));
        control.drive.clean_up_dropped_trees(version).unwrap();
    }
    let mut random = StdRng::seed_from_u64(1);
    let (mut left_behind, mut kills) = (0, 0);
    loop {
        let mut node = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--ignored", "--nocapture"])
            .env(DIRECTORY, directory.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = std::io::BufReader::new(node.stdout.take().unwrap());
        let mut lines = std::io::BufRead::lines(output);
        assert!(lines.any(|line| line.unwrap().contains("begins")));
        std::thread::sleep(Duration::from_micros(random.gen_range(1_000..120_000)));
        node.kill().unwrap();
        node.wait().unwrap();
        kills += 1;

        let notes = open(directory.path());
        let number = after_the_last(&notes);
        assert_eq!(notes.root(), roots[number as usize], "{number}");
        let cleaned = notes.drive.clean_up_dropped_trees(version).unwrap();
        left_behind += usize::from(cleaned.report.reclaimed_records > 0);
        assert_eq!(cleaned.report.unresolved_records, 0);
        assert_eq!(notes.root(), roots[number as usize]);
        let again = notes.drive.clean_up_dropped_trees(version).unwrap();
        assert_eq!(again.report, Default::default());
        notes.check(None);
        let all = notes.drive.grove.start_transaction();
        let in_use = notes.prefixes_in_use(&all);
        for (family, key) in notes.stored_keys() {
            let prefix = key.first_chunk::<32>().filter(|_| family == "default");
            assert!(prefix.is_none_or(|prefix| in_use.contains(prefix)));
        }
        if number == BLOCKS {
            break;
        }
    }
    println!("{kills} kills, {left_behind} in the middle of a clean-up");
    assert!(kills > 3 && left_behind > 0, "{kills}, {left_behind}");
}
