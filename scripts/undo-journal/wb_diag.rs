// Keep fixture generation, fitting, timers, and settlement identical to the archive.
include!("experiment1.rs");

use drive::grovedb::GroveDb;
use rocksdb::{Options, DB as Rocks};
use std::cell::Cell;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;

thread_local! {
    static PREFIX: Cell<Option<usize>> = const { Cell::new(None) };
    static VERIFY: Cell<bool> = const { Cell::new(false) };
}

fn prefix_limit() -> Option<usize> {
    PREFIX.get()
}

fn verifying() -> bool {
    VERIFY.get()
}

fn sequence(path: &Path) -> u64 {
    let opts = Options::default();
    let families = Rocks::list_cf(&opts, path).unwrap();
    Rocks::open_cf_for_read_only(&opts, path, families, false)
        .unwrap()
        .latest_sequence_number()
}

// Serial stdin requests keep the expensive F6 history fixture alive. Only one
// worker is executing a request at any point in the paired schedule.
#[tokio::test]
async fn should_replay() {
    assert!(!cfg!(debug_assertions));
    assert_eq!(pv().protocol_version, 16);
    let (r, c, n) = (args("R", 4), args("C", 8), args("N", 10));
    let mut d = Data::new(args("F", 4), &std::env::var("K").unwrap(), c - 1).await;
    let groups = d.groups(n).await;
    println!("READY");
    io::stdout().flush().unwrap();
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let mut words = line.split_whitespace();
        let role = words.next().unwrap();
        let index = words.next().unwrap().parse().unwrap();
        let limit: usize = words.next().unwrap().parse().unwrap();
        PREFIX.set((limit > 0).then_some(limit));
        VERIFY.set(words.next() == Some("verify"));
        let want = match role {
            "Vrep" | "Vrepbare" => r,
            "Vrepplus" | "Vrepplusbare" => r + 1,
            "Prepord" | "Prepfull" | "Prepbare" => c - 1,
            _ => panic!("unknown role"),
        };
        let replay = |data: &Data| {
            trial(true, data, n, &groups, index, role, 0, want, r, 19_000_000);
        };
        if verifying() {
            // Stock Tx hides its batch. Commit a separate replay to a fresh
            // checkpoint after all timing. With one writer and one sequence
            // per record the sequence delta independently gives Count().
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("copy");
            d.p.drive.grove.create_checkpoint(&path).unwrap();
            let before = sequence(&path);
            let copy = Arc::new(GroveDb::open(&path).unwrap());
            let original = std::mem::replace(&mut d.p.drive.grove, copy);
            replay(&d);
            d.p.drive.grove = original;
            let count = sequence(&path).checked_sub(before).unwrap();
            assert!(count > 0);
            println!("COUNT {count}");
        } else {
            replay(&d);
        }
        println!("DONE");
        io::stdout().flush().unwrap();
    }
}

#[cfg(wb_trace)]
use tracing_batch::Trace;

#[cfg(wb_trace)]
mod tracing_batch {
    use super::Tx;
    use serde::Serialize;
    use std::mem;

    type Batch = [u64; 5];

    #[derive(Serialize)]
    struct Phase {
        name: &'static str,
        position: usize,
        before: Batch,
        after: Batch,
        faults: [i64; 2],
        undo: Option<[usize; 7]>,
    }

    pub(super) struct Trace {
        events: Vec<Phase>,
    }

    fn faults() -> [i64; 2] {
        #[cfg(target_os = "linux")]
        let who = libc::RUSAGE_THREAD;
        #[cfg(target_os = "macos")]
        let who = libc::RUSAGE_SELF;
        // getrusage fills the POD before any fields are read.
        unsafe {
            let mut usage: libc::rusage = mem::zeroed();
            assert_eq!(libc::getrusage(who, &mut usage), 0);
            [usage.ru_minflt, usage.ru_majflt]
        }
    }

    impl Trace {
        pub(super) fn new(t: &Tx, groups: usize) -> Self {
            t.wb_watch();
            let start = t.wb_read();
            assert_eq!(start[3], 0);
            println!("INITIAL {}", serde_json::to_string(&start).unwrap());
            Self {
                events: Vec::with_capacity(4 * groups),
            }
        }

        pub(super) fn before(&self, t: &Tx) -> (Batch, [i64; 2]) {
            (t.wb_read(), faults())
        }

        pub(super) fn after(
            &mut self,
            t: &Tx,
            (before, pre): (Batch, [i64; 2]),
            name: &'static str,
            completed: usize,
        ) {
            let post = faults();
            self.events.push(Phase {
                name,
                position: completed + usize::from(name == "items"),
                before,
                after: t.wb_read(),
                faults: [post[0] - pre[0], post[1] - pre[1]],
                undo: matches!(name, "rewind" | "outer").then(|| t.wb_undo()),
            });
        }

        pub(super) fn finish(self, t: &Tx) {
            println!("EVENTS {}", serde_json::to_string(&self.events).unwrap());
            println!("COUNT {}", t.wb_read()[3]);
        }
    }
}
