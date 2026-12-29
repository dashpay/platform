//! Thread-local probes. No control or injection is active outside a measured call.
pub use crate::execution::check_tx::CheckTxInput;
use crate::platform_types::block_proposal::{BlockTransactions, WITNESS_PART_BYTES};
use dpp::version::PlatformVersion;
use drive::{drive::Drive, grovedb::Transaction};
use nix::sys::time::TimeValLike;
use nix::time::{clock_gettime, ClockId};
use serde::Serialize;
use std::cell::RefCell;
use std::ops::{AddAssign, Sub};
use tenderdash_abci::proto::types::PartSetHeader;

/// Construct the same aligned live proposal view consumed by the raw loop.
pub fn block<'a>(
    txs: &'a [Vec<u8>],
    witnesses: &'a [Vec<u8>],
    header: Option<&'a PartSetHeader>,
    budget: usize,
) -> BlockTransactions<'a> {
    let block = BlockTransactions {
        txs,
        witnesses: Some(witnesses),
        header,
        budget,
    };
    assert!(block.valid_sidecar(budget));
    block
}

/// Sidecar part count checked by Drive.
pub fn parts(bytes: usize) -> u32 {
    bytes.div_ceil(WITNESS_PART_BYTES) as u32
}

/// Wall and thread CPU nanoseconds.
#[derive(Default, Clone, Copy, Debug, Serialize)]
pub struct Time {
    /// Elapsed monotonic time.
    pub wall: u64,
    /// CPU time on the execution thread.
    pub cpu: u64,
}

impl Time {
    /// Read both clocks together at every boundary.
    pub fn now() -> Self {
        let read = |id| {
            clock_gettime(id)
                .expect("benchmark clock unavailable")
                .num_nanoseconds() as u64
        };
        Self {
            wall: read(ClockId::CLOCK_MONOTONIC),
            cpu: read(ClockId::CLOCK_THREAD_CPUTIME_ID),
        }
    }
}
impl AddAssign for Time {
    fn add_assign(&mut self, rhs: Self) {
        self.wall += rhs.wall;
        self.cpu += rhs.cpu;
    }
}
impl Sub for Time {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self {
            wall: self.wall.saturating_sub(rhs.wall),
            cpu: self.cpu.saturating_sub(rhs.cpu),
        }
    }
}

/// One ordered request. All indices are absolute transaction positions.
#[derive(Default)]
pub struct Plan {
    /// Number of filler transactions.
    pub filler: usize,
    /// Range after any prior successes and before the suffix.
    pub targets: std::ops::Range<usize>,
    /// Disable the inner journal on a successful target.
    pub control: bool,
    /// Stop a disposable bare request at this group's failure boundary.
    pub bare: Option<usize>,
    /// Final group with nonce failure. Earlier targets fail after writes.
    pub full: Option<usize>,
    /// Inject the earlier errors after this many applies.
    pub applies: usize,
    /// Singleton reference uses the ordinary executor.
    pub singleton: bool,
}

/// Equal inputs and attempted work must produce identical pre- and post-item roots.
#[derive(Default, Clone, Debug, Serialize, PartialEq)]
pub struct Work {
    /// Root before any target writes.
    pub start: [u8; 32],
    /// Root immediately after the attempted prefix.
    pub forward: [u8; 32],
    /// In-order indices attempted.
    pub indices: Vec<usize>,
    /// Applied operation counts and their processing and storage charges.
    pub writes: Vec<(usize, u64, u64)>,
}

/// Timings are disjoint except for the explicitly nested GroveDB subspan.
#[derive(Default, Debug, Serialize)]
pub struct Trace {
    /// Filler only.
    pub filler: Time,
    /// Fixed suffix.
    pub suffix: Time,
    /// Item loop excluding nested scope opening.
    pub items: Time,
    /// Scope begin and finish.
    pub scopes: Time,
    /// Trial rewind, in execution order.
    pub rewinds: Vec<Time>,
    /// Nested storage rollback.
    pub grove: Vec<Time>,
    /// True for an outer rewind.
    pub outer: Vec<bool>,
    /// Fee and nonce settlement.
    pub settlement: Time,
    /// Per-position equivalence evidence.
    pub work: Vec<Work>,
    /// Surcharge actually included in each refusal.
    pub surcharges: Vec<u64>,
    /// Consensus paid rewind counter.
    pub paid: u16,
    /// Proposer local rewind counter.
    pub local: u16,
}

#[derive(Default)]
struct Probe {
    plan: Plan,
    index: usize,
    trace: Trace,
    start: Time,
    item_start: Option<(Time, Time)>,
    active: bool,
    writes: usize,
}
thread_local! { static PROBE: RefCell<Probe> = RefCell::default(); }

/// Limit the benchmark switches to a single synchronous call, including on unwind.
pub fn measure<T>(plan: Plan, execute: impl FnOnce() -> T) -> (T, Trace) {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            PROBE.take();
        }
    }
    let _guard = Guard;
    let cap = plan.targets.len() + 1;
    let trace = Trace {
        work: Vec::with_capacity(cap),
        rewinds: Vec::with_capacity(cap),
        grove: Vec::with_capacity(cap),
        outer: Vec::with_capacity(cap),
        surcharges: Vec::with_capacity(cap),
        ..Default::default()
    };
    PROBE.set(Probe {
        plan,
        trace,
        ..Default::default()
    });
    let data = execute();
    (data, PROBE.take().trace)
}

fn root(drive: &Drive, tx: &Transaction, v: &PlatformVersion) -> [u8; 32] {
    drive
        .grove
        .root_hash(Some(tx), &v.drive.grove_version)
        .value
        .expect("benchmark root")
}

pub(crate) fn enter(index: usize, drive: &Drive, tx: &Transaction, v: &PlatformVersion) {
    PROBE.with_borrow_mut(|p| {
        p.index = index;
        p.writes = 0;
        p.active = p.plan.targets.contains(&index) && p.plan.bare.is_none_or(|i| i == index);
        if p.active {
            p.trace.work.push(Work {
                start: root(drive, tx, v),
                indices: Vec::with_capacity(10),
                writes: Vec::with_capacity(10),
                ..Default::default()
            });
        }
        if index == 0 || index == p.plan.targets.end || (p.active && p.plan.singleton) {
            p.start = Time::now();
        }
    });
}
pub(crate) fn leave() {
    PROBE.with_borrow_mut(|p| {
        if p.index + 1 == p.plan.filler {
            p.trace.filler = Time::now() - p.start;
        }
        if p.index >= p.plan.targets.end {
            p.trace.suffix = Time::now() - p.start;
        }
        if p.active && p.plan.singleton {
            p.trace.items = Time::now() - p.start;
        }

        p.active = false;
    });
}
pub(crate) fn bare() -> bool {
    PROBE.with_borrow(|p| p.active && p.plan.bare == Some(p.index))
}
pub(crate) fn suppress_inner() -> bool {
    PROBE.with_borrow(|p| p.active && (p.plan.control || p.plan.bare.is_some()))
}
pub(crate) fn items() {
    PROBE.with_borrow_mut(|p| {
        if p.active {
            p.item_start = Some((Time::now(), p.trace.scopes));
        }
    });
}
pub(crate) fn attempt(index: usize) {
    PROBE.with_borrow_mut(|p| {
        if p.active {
            if let Some(w) = p.trace.work.last_mut() {
                w.indices.push(index);
            }
        }
    });
}
pub(crate) fn items_done(drive: &Drive, tx: &Transaction, v: &PlatformVersion) {
    PROBE.with_borrow_mut(|p| {
        if let Some((start, before)) = p.item_start.take() {
            p.trace.items += (Time::now() - start) - (p.trace.scopes - before);
            if let Some(w) = p.trace.work.last_mut() {
                w.forward = root(drive, tx, v);
            }
        }
    });
}
pub(crate) fn applied(count: usize, processing: u64, storage: u64) -> bool {
    PROBE.with_borrow_mut(|p| {
        if p.active {
            if let Some(w) = p.trace.work.last_mut() {
                w.writes.push((count, processing, storage));
            }
        }
        p.writes += 1;
        p.plan.targets.contains(&p.index)
            && p.plan.full.is_some_and(|i| p.index < i)
            && p.writes == p.plan.applies
    })
}
pub(crate) fn fail_nonce() -> bool {
    PROBE.with_borrow(|p| p.plan.full == Some(p.index))
}
pub(crate) fn surcharge(amount: u64) {
    PROBE.with_borrow_mut(|p| {
        if p.active {
            p.trace.surcharges.push(amount);
        }
    });
}

pub(crate) enum Span {
    Scope,
    Rewind(bool),
    Grove,
    Settlement,
}
pub(crate) struct Timer(Span, Time);
impl Timer {
    pub(crate) fn start(span: Span) -> Option<Self> {
        PROBE.with_borrow(|p| p.active.then(|| Self(span, Time::now())))
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed = Time::now() - self.1;
        PROBE.with_borrow_mut(|p| match self.0 {
            Span::Scope => p.trace.scopes += elapsed,
            Span::Grove => p.trace.grove.push(elapsed),
            Span::Rewind(outer) => {
                p.trace.rewinds.push(elapsed);
                p.trace.outer.push(outer);
            }
            Span::Settlement => p.trace.settlement += elapsed,
        });
    }
}

pub(crate) fn counts(paid: u16, local: u16) {
    PROBE.with_borrow_mut(|p| {
        p.trace.paid = paid;
        p.trace.local = local;
    });
}
pub(crate) fn restored(drive: &Drive, tx: &Transaction) {
    PROBE.with_borrow(|p| {
        if p.active {
            if let Some(work) = p.trace.work.last() {
                assert_eq!(
                    root(drive, tx, PlatformVersion::latest()),
                    work.start,
                    "item writes survived rewind"
                );
            }
        }
    });
}

thread_local! { static COMMIT: std::cell::Cell<Option<Time>> = const {std::cell::Cell::new(None)}; }
pub(crate) fn committed(time: Time) {
    COMMIT.set(Some(time));
}
/// Duration of Drive's commit inside the last successful FinalizeBlock call.
pub fn take_commit() -> Time {
    COMMIT.take().expect("FinalizeBlock must commit")
}
