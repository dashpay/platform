//! Runs many networks that order blocks ahead of running them, and says which seeds fail.

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use clap::Parser;
use platform_consensus_safety::RecordStep;
use platform_consensus_sim::cluster::ahead::{AheadCluster, Cut, Report, Settings};

#[derive(Parser)]
struct Args {
    /// The first seed.
    #[arg(long, default_value_t = 1)]
    from: u64,
    /// How many seeds.
    #[arg(long, default_value_t = 100)]
    count: u64,
    /// How many networks at once.
    #[arg(long, default_value_t = 4)]
    threads: usize,
    /// The simulated seconds with faults.
    #[arg(long, default_value_t = 40)]
    seconds: i64,
    /// How many seconds to go on with new seeds, or 0 for all of them.
    #[arg(long, default_value_t = 0)]
    limit: u64,
    /// What the networks go through: some of crashes, blackouts, bans, faults, kills, slow, lossy,
    /// returns, byzantine, rotation, disjoint, idle, patient, big, serial, careless, odd, bare, halves
    /// and draws. All but the last eight take turns without this.
    #[arg(long, value_delimiter = ',')]
    with: Vec<String>,
    /// Whether to print every block when the first node decides it.
    #[arg(long)]
    trace: bool,
    /// The size of the quorum, which the mix decides otherwise.
    #[arg(long)]
    nodes: Option<usize>,
    /// How long the disks take for each signature, in milliseconds.
    #[arg(long, default_value_t = 0)]
    disk: i64,
    /// How many nodes have such disks, or all.
    #[arg(long)]
    slow_disks: Option<usize>,
    /// Power cuts at signatures of orders: proposal, prevote or precommit, then late when the
    /// signature gets out before or early, how many nodes at once, and how often the signer is silent
    /// after that, as in prevote:late:4:1.
    #[arg(long)]
    cut: Option<String>,
    /// How many nodes lose their Dash Core at once, now and then, and for how many seconds, as in
    /// 2:10.
    #[arg(long)]
    outage: Option<String>,
    /// Whether to count the messages.
    #[arg(long)]
    messages: bool,
}

const ALL: [&str; 12] = [
    "crashes",
    "blackouts",
    "bans",
    "faults",
    "kills",
    "slow",
    "lossy",
    "returns",
    "byzantine",
    "rotation",
    "disjoint",
    "idle",
];

fn settings(seed: u64, args: &Args) -> Settings {
    // Without a wish, every network goes through a mix that follows from its seed.
    let mix = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40;
    let has = |name: &str| match args.with.is_empty() {
        false => args.with.iter().any(|one| one == name),
        true => {
            let place = ALL.iter().position(|one| *one == name);
            place.is_some_and(|place| (mix >> place) & 1 == 1)
        }
    };
    // These are never part of a mix that follows from the seed, or old seeds would change.
    let is_odd = args.with.iter().any(|one| one == "odd");
    let is_bare = args.with.iter().any(|one| one == "bare");
    let is_patient = args.with.iter().any(|one| one == "patient");
    let (validators, threshold) = match has("big") {
        true => (10, 7),
        false => (4, 3),
    };
    let (validators, threshold) = match args.nodes {
        Some(nodes) => (nodes, nodes * 2 / 3 + 1),
        None => (validators, threshold),
    };
    let size = validators as u64;
    let quorums = match (has("rotation"), has("disjoint")) {
        (_, true) => vec![0, size, 2 * size],
        // Only one member has the keys of both.
        (true, false) if is_odd => vec![0, size - 1],
        (true, false) => vec![0, 1, 2],
        (false, false) => vec![0],
    };
    let masternodes = quorums.iter().max().map_or(size, |last| last + size) as usize;
    Settings {
        seed,
        validators,
        threshold,
        masternodes,
        quorums,
        byzantine: usize::from(has("byzantine")),
        crashes: has("crashes"),
        blackouts: has("blackouts"),
        bans: has("bans"),
        faults: has("faults"),
        kills: has("kills"),
        idle: has("idle") || is_patient,
        patient: is_patient,
        careless: args.with.iter().any(|one| one == "careless"),
        odd: is_odd,
        draws: args.with.iter().any(|one| one == "draws"),
        // Without room for evidence, as on Dash's networks.
        evidence_bytes: if is_bare { 0 } else { 512_000 },
        serial: args.with.iter().any(|one| one == "serial"),
        slowness: if has("slow") { 8 } else { 1 },
        disk: args.disk,
        slow_disks: args.slow_disks.unwrap_or(masternodes),
        halves: args.with.iter().any(|one| one == "halves"),
        cut: args.cut.as_deref().map(cut),
        outage: args.outage.as_deref().map(|text| {
            let (count, seconds) = text.split_once(':').expect("two parts");
            let number = |text: &str| text.parse().expect("a number");
            (number(count) as usize, number(seconds))
        }),
        bad_network: has("lossy"),
        returns: has("returns"),
        pace: 150,
        seconds: args.seconds,
        trace: args.trace,
    }
}

fn cut(text: &str) -> (Cut, usize) {
    let parts: Vec<_> = text.split(':').collect();
    let [step, time, count, silence] = parts.as_slice() else {
        panic!("four parts");
    };
    let step = match *step {
        "proposal" => RecordStep::Proposal,
        "prevote" => RecordStep::Prevote,
        "precommit" => RecordStep::Precommit,
        _ => panic!("no such step"),
    };
    let cut = Cut {
        step,
        is_late: *time == "late",
        silence: silence.parse().expect("a number"),
    };
    (cut, count.parse().expect("a number"))
}

#[derive(Default)]
struct Sums {
    cuts: usize,
    outages: usize,
    asks: usize,
    runs: usize,
    failures: Vec<(u64, String)>,
    ordered: usize,
    overlaps: usize,
    shortened: usize,
    crashes: usize,
    halts: usize,
    /// The seeds of the networks that stopped before the new rules began.
    old_stalls: Vec<u64>,
    fetched: usize,
    learned: usize,
    locked_blackouts: usize,
    replays: usize,
    handovers: usize,
    signatures: usize,
    activations: usize,
    seeds: usize,
    late_seeds: usize,
    serial: usize,
    rounds: BTreeMap<i32, usize>,
    order_rounds: BTreeMap<i32, usize>,
    intervals: Vec<i64>,
    messages: BTreeMap<&'static str, (usize, usize)>,
}

impl Sums {
    fn add(&mut self, report: &Report) {
        self.ordered += report.ordered;
        for (kind, (count, bytes)) in &report.messages {
            let sum = self.messages.entry(kind).or_default();
            (sum.0, sum.1) = (sum.0 + count, sum.1 + bytes);
        }
        self.overlaps += report.overlaps;
        self.shortened += report.shortened;
        self.crashes += report.crashes;
        self.cuts += report.cuts;
        self.outages += report.outages;
        self.asks += report.asks;
        self.seeds += report.seeds;
        self.late_seeds += report.late_seeds;
        self.halts += report.halts;
        self.fetched += report.fetched;
        self.learned += report.learned;
        self.locked_blackouts += report.locked_blackouts;
        self.replays += report.replays;
        self.handovers += report.handovers;
        self.signatures += report.signatures;
        self.activations += report.activations;
        self.serial += report.serial;
        for (round, count) in &report.rounds {
            *self.rounds.entry(*round).or_default() += count;
        }
        for (round, count) in &report.order_rounds {
            *self.order_rounds.entry(*round).or_default() += count;
        }
        self.intervals.extend(&report.intervals);
    }
}

fn main() {
    let args = Args::parse();
    let next = AtomicU64::new(args.from);
    let sums = Mutex::new(Sums::default());
    let started = Instant::now();
    std::panic::set_hook(Box::new(|_| {}));
    std::thread::scope(|scope| {
        for _ in 0..args.threads {
            scope.spawn(|| loop {
                let seed = next.fetch_add(1, Ordering::Relaxed);
                let is_over = args.limit > 0 && started.elapsed().as_secs() >= args.limit;
                if is_over || seed >= args.from + args.count {
                    return;
                }
                let settings = settings(seed, &args);
                let run =
                    AssertUnwindSafe(|| AheadCluster::new(settings).and_then(AheadCluster::run));
                let result = catch_unwind(run).unwrap_or_else(|panic| {
                    let text = panic.downcast_ref::<String>().cloned();
                    Err(format!("panic: {}", text.unwrap_or_default()))
                });
                let mut sums = sums.lock().unwrap_or_else(|sums| sums.into_inner());
                sums.runs += 1;
                match result {
                    Ok(report) => {
                        sums.add(&report);
                        sums.old_stalls
                            .extend((report.old_stalls > 0).then_some(seed));
                    }
                    Err(failure) => sums.failures.push((seed, failure)),
                }
            });
        }
    });
    let mut sums = sums.into_inner().unwrap_or_else(|sums| sums.into_inner());
    sums.intervals.sort_unstable();
    println!(
        "{} networks in {:.0?}: {} blocks ordered ahead, {} of them while an earlier one was open, \
         {} shortened, {} crashes, {} halts, {} times all nodes at once after a lock, {} checked restarts, {} changes of the quorum, {} activations, \
         {} serial blocks between them, {} signatures",
        sums.runs,
        started.elapsed(),
        sums.ordered,
        sums.overlaps,
        sums.shortened,
        sums.crashes,
        sums.halts,
        sums.locked_blackouts,
        sums.replays,
        sums.handovers,
        sums.activations,
        sums.serial,
        sums.signatures
    );
    println!("blocks by the round that completed them: {:?}", sums.rounds);
    println!("{} power cuts at a signature", sums.cuts);
    println!(
        "{} times some nodes lost their Dash Core, {} times a node asked again for a signature",
        sums.outages, sums.asks
    );
    println!(
        "orders by the round that decided them: {:?}",
        sums.order_rounds
    );
    let last = sums.intervals.len().saturating_sub(1);
    let part = |percent| sums.intervals.get(last * percent / 100);
    println!(
        "milliseconds between two orders: {:?} in the middle, {:?} for one in a hundred, {:?} at most",
        part(50),
        part(99),
        part(100)
    );
    println!(
        "{} blocks with a seed, {} of which gave it to a node that was late",
        sums.seeds, sums.late_seeds
    );
    println!(
        "{} orders taken from others, keys learned late {} times; networks that stopped before the new rules began: {:?}",
        sums.fetched, sums.learned, sums.old_stalls
    );
    if args.messages {
        let nodes = args.nodes.unwrap_or(4);
        let blocks = sums.ordered.max(1);
        for (kind, (count, bytes)) in &sums.messages {
            let each = |sum: &usize| sum / nodes / blocks;
            println!(
                "{kind}: {} a node and block, {} bytes",
                each(count),
                each(bytes)
            );
        }
    }
    println!("{} failures", sums.failures.len());
    for (seed, failure) in &sums.failures {
        let mut settings = settings(*seed, &args);
        settings.seed = *seed;
        println!("--- seed {seed}: {settings:?}\n{failure}");
    }
    std::process::exit(i32::from(!sums.failures.is_empty()));
}
