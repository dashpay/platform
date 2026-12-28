//! The log in files, the database in memory and the waiting transactions.

use std::fs;

use platform_consensus::machine::Witnessed;
use platform_consensus_node::{
    Database, FileLogs, LogStore, MemoryDatabase, MemoryPool, Transactions, Write,
};

#[test]
fn should_keep_the_log_of_a_height_in_a_file() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("logs");
    let mut logs = FileLogs::open(&path).expect("the log opens");
    assert_eq!(logs.read(7).expect("it reads"), None);
    assert!(logs.append(b"too early").is_err());

    logs.create(7).expect("a file is made");
    logs.append(b"one").expect("it writes");
    logs.append(b"two").expect("it writes");
    logs.sync().expect("it syncs");
    drop(logs);

    let mut logs = FileLogs::open(&path).expect("the log opens again");
    assert_eq!(logs.read(7).expect("it reads"), Some(b"onetwo".to_vec()));
    // The second entry does not count, so what comes next takes its place.
    logs.resume(7, 3).expect("it goes on");
    logs.append(b"three").expect("it writes");
    assert_eq!(logs.read(7).expect("it reads"), Some(b"onethree".to_vec()));

    logs.create(8).expect("a file is made");
    logs.remove_below(8).expect("old files go");
    assert_eq!(logs.read(7).expect("it reads"), None);
    assert_eq!(logs.read(8).expect("it reads"), Some(Vec::new()));
}

#[test]
fn should_leave_other_files_next_to_the_log_alone() {
    let directory = tempfile::tempdir().expect("a directory");
    let other = directory.path().join("notes.txt");
    fs::write(&other, "mine").expect("it writes");
    let mut logs = FileLogs::open(directory.path()).expect("the log opens");
    logs.create(1).expect("a file is made");
    logs.remove_below(100).expect("old files go");
    assert!(other.exists());
    assert_eq!(logs.read(1).expect("it reads"), None);
}

#[test]
fn should_lose_only_the_last_batches_in_a_crash() {
    let database = MemoryDatabase::default();
    let put = |key: &[u8], value: &[u8]| vec![Write::Put(key.to_vec(), value.to_vec())];
    database.write(put(b"a", b"1"), false).expect("it writes");
    database.write(put(b"b", b"2"), true).expect("it writes");
    database.write(put(b"c", b"3"), false).expect("it writes");
    database
        .write(
            vec![Write::DeleteRange(b"a".to_vec(), b"b".to_vec())],
            false,
        )
        .expect("it writes");
    assert_eq!(database.get(b"a").expect("it reads"), None);
    assert_eq!(database.unsynced(), 2);

    database.crash(1);
    let all = database.scan(b"", b"z", 10).expect("it reads");
    let keys: Vec<_> = all.iter().map(|(key, _)| key.as_slice()).collect();
    assert_eq!(keys, [b"a", b"b", b"c"]);
}

#[test]
fn should_fill_a_block_with_the_first_transactions_that_fit() {
    let mut pool = MemoryPool::default();
    assert!(pool.add(vec![1; 10]));
    assert!(!pool.add(vec![1; 10]), "it is there already");
    assert!(pool.add(vec![2; 10]));
    assert!(pool.add(vec![3; 10]));

    // Each takes a tag, a length and ten bytes.
    assert_eq!(pool.take(23, -1, 0).len(), 1);
    assert_eq!(pool.take(24, -1, 0).len(), 2);

    pool.decided(1, &[vec![1; 10], vec![3; 10]], &[]);
    assert_eq!(pool.take(1000, -1, 0), [vec![2; 10].into()]);
    pool.remove(&[2; 10]);
    assert!(pool.is_empty());
}

#[test]
fn should_fill_a_block_with_the_witnesses_that_fit() {
    let mut pool = MemoryPool::default();
    let offered = |byte: u8, witness: usize| Witnessed {
        transaction: vec![byte; 10],
        witness: vec![byte; witness],
    };
    pool.add(offered(1, 0));
    pool.add(offered(2, 5));
    pool.add(offered(3, 5));
    // An empty witness takes two bytes, and these take seven.
    let taken = |pool: &mut MemoryPool, limit| pool.take(1000, -1, limit).len();
    assert_eq!(taken(&mut pool, 0), 1);
    assert_eq!(taken(&mut pool, 9), 2);
    assert_eq!(taken(&mut pool, 16), 3);
}

#[cfg(feature = "rocksdb")]
#[test]
fn should_keep_the_first_batches_when_a_database_is_filled() {
    use std::fs;

    use platform_consensus_node::RocksDatabase;

    let directory = tempfile::tempdir().expect("a directory");
    let (whole, crashed) = (
        directory.path().join("whole"),
        directory.path().join("crashed"),
    );
    let batch = |number: u32| {
        let keys = (0..10u32).map(|key| (number * 10 + key).to_be_bytes().to_vec());
        keys.map(|key| Write::Put(key.clone(), key)).collect()
    };
    let count = |database: &RocksDatabase| {
        let entries = database.scan(&[], &[0xff], usize::MAX).expect("it reads");
        let expected = (0..entries.len() as u32).map(|key| key.to_be_bytes().to_vec());
        assert!(entries
            .iter()
            .map(|(key, _)| key)
            .eq(expected.collect::<Vec<_>>().iter()));
        entries.len()
    };

    // What an engine that ran before left in its log counts too.
    let earlier = RocksDatabase::open(&whole).expect("it opens");
    earlier.write(batch(0), false).expect("it writes");
    drop(earlier);
    let filled = RocksDatabase::open_to_fill(&whole).expect("it opens");
    for number in 1..5 {
        filled.write(batch(number), number == 3).expect("it writes");
    }
    fs::create_dir(&crashed).expect("it is made");
    for file in fs::read_dir(&whole).expect("it lists") {
        let file = file.expect("a file");
        fs::copy(file.path(), crashed.join(file.file_name())).expect("it copies");
    }
    let crashed = RocksDatabase::open_to_fill(&crashed).expect("it opens");
    assert_eq!(count(&crashed), 40);
    crashed.write(batch(4), false).expect("it writes");
    assert_eq!(count(&crashed), 50);

    filled.write(Vec::new(), true).expect("it writes");
    drop(filled);
    assert_eq!(count(&RocksDatabase::open(&whole).expect("it opens")), 50);
}

#[cfg(feature = "rocksdb")]
#[test]
fn should_keep_the_same_entries_on_disk_as_in_memory() {
    use platform_consensus_node::RocksDatabase;

    let directory = tempfile::tempdir().expect("a directory");
    let open = || RocksDatabase::open(directory.path()).expect("the database opens");
    let (disk, memory) = (open(), MemoryDatabase::default());
    let put = |key: &str| Write::Put(key.into(), key.into());
    for (batch, sync) in [
        (vec![put("a"), put("b"), put("c"), put("d"), put("e")], true),
        (vec![Write::Delete("a".into()), put("f")], false),
        (vec![Write::DeleteRange("c".into(), "e".into())], false),
    ] {
        disk.write(batch.clone(), sync).expect("it writes");
        memory.write(batch, sync).expect("it writes");
    }
    drop(disk);
    let disk = open();
    for (from, to, limit) in [("", "z", 9), ("b", "f", 9), ("", "z", 2), ("e", "e", 9)] {
        let scan = |database: &dyn Database| {
            database
                .scan(from.as_bytes(), to.as_bytes(), limit)
                .expect("it reads")
        };
        assert_eq!(scan(&disk), scan(&memory), "{from} to {to}");
        let scan_back = |database: &dyn Database| {
            database
                .scan_back(from.as_bytes(), to.as_bytes(), limit)
                .expect("it reads")
        };
        assert_eq!(scan_back(&disk), scan_back(&memory), "{from} to {to}");
        if limit == 9 {
            let mut all = scan_back(&disk);
            all.reverse();
            assert_eq!(all, scan(&disk));
        }
    }
    assert_eq!(disk.get(b"b").expect("it reads"), Some(b"b".to_vec()));
    assert_eq!(disk.get(b"c").expect("it reads"), None);
}

#[test]
fn should_keep_what_was_handed_over_until_its_height_is_over() {
    let directory = tempfile::tempdir().expect("a directory");
    let mut logs = FileLogs::open(directory.path()).expect("the log opens");
    fs::write(FileLogs::handover_path(directory.path(), 7), "told").expect("it writes");
    assert_eq!(logs.handover(6).expect("it reads"), None);
    logs.create(7).expect("a file is made");
    logs.remove_below(7).expect("old files go");
    assert_eq!(logs.handover(7).expect("it reads"), Some(b"told".to_vec()));
    logs.remove_below(8).expect("old files go");
    assert_eq!(logs.handover(7).expect("it reads"), None);
}
