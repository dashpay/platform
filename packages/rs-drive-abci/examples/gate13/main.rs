//! Release-only real executor benchmark. Setup, admission and durability are outside request timers.
mod durability;
mod fixture;
mod trials;
use clap::Parser;
use dpp::{
    block::block_info::BlockInfo,
    identifier::Identifier,
    identity::{identity_nonce::IDENTITY_NONCE_VALUE_FILTER, KeyType},
    state_transition::split_form::{
        DecodedStateTransition, RawStateTransition, SplitStateTransition,
    },
    version::PlatformVersion,
};
use drive::grovedb::Transaction;
use drive_abci::{
    gate13_bench::{self as bench, Plan, Time, Trace},
    platform_types::state_transitions_processing_result::{
        NotExecutedReason as Reason, StateTransitionExecutionResult as Outcome,
    },
};
use fixture::{block, root, Fixture, Platform};
use nix::sys::resource::{getrusage, UsageWho};
use prost::{length_delimiter_len, Message};
use rand::{rngs::StdRng, seq::SliceRandom, SeedableRng};
use serde::Serialize;
use serde_json::{json, Value};
use tenderdash_abci::merkle::merkle_hash;
use tenderdash_abci::proto::types::{PartSetHeader, WitnessData};

// Tenderdash MaxDataBytes, no evidence, max commit without vote extensions.
// Reserve the witness header whenever enabled, even for a legacy-only block.
const TX_BYTES: usize = 1048576 - 11 - 726 - 132 - 260 - 42;
const WITNESS: usize = 1048576;
const GAS: u64 = 57_631_392_000;

#[derive(Parser, Debug)]
struct Args {
    #[arg(long)]
    r: usize,
    #[arg(long)]
    c: usize,
    #[arg(long)]
    n: usize,
    #[arg(long)]
    f: usize,
    #[arg(long)]
    workload: String,
    #[arg(long)]
    split: bool,
    #[arg(long)]
    fail: Option<usize>,
    #[arg(long)]
    success: bool,
    #[arg(long)]
    durability: usize,
    #[arg(long)]
    seed: u64,
    #[arg(long)]
    trials: usize,
    #[arg(long, default_value_t = 0)]
    prior: usize,
    #[arg(long, alias = "rewind-fee", default_value_t = 0)]
    fee: u64,
    #[arg(long)]
    prefix: Option<usize>,
    /// Reserve this many filler transactions before fitting replay groups.
    #[arg(long, conflicts_with = "prefix")]
    filler_count: Option<usize>,
}

struct Group {
    raw: RawStateTransition,
    owner: Identifier,
    checks: [(Time, u64, u64); 2],
}
impl Group {
    fn declared(&self, v: &PlatformVersion) -> u64 {
        match self.raw.decode(None, v).unwrap() {
            DecodedStateTransition::Legacy(_) => 0,
            DecodedStateTransition::Split(SplitStateTransition::V0(s)) => s
                .declared_witness_bytes(v)
                .unwrap()
                .total(Some(KeyType::ECDSA_SECP256K1))
                .unwrap(),
        }
    }
}

#[derive(Default, Copy, Clone, Debug, Serialize)]
struct Cost {
    count: usize,
    bytes: usize,
    payload: usize,
    witness: usize,
    gas: u64,
    reserve: u64,
}
impl Cost {
    fn add(&mut self, g: &Group) {
        let bytes = g.raw.transaction.len();
        self.count += 1;
        self.payload += bytes;
        self.bytes += 1 + length_delimiter_len(bytes) + bytes;
        let w = g.raw.witness.as_ref().unwrap().len();
        if w > 0 || self.witness > 0 {
            if self.witness == 0 {
                self.witness = 2 * (self.count - 1);
            }
            self.witness += 1 + length_delimiter_len(w) + w;
        }
        self.gas += g.checks[0].1;
        self.reserve += g.checks[0].2;
    }
    fn limit(&self) -> Option<&'static str> {
        if self.bytes > TX_BYTES {
            Some("bytes")
        } else if self.witness > WITNESS {
            Some("witness")
        } else if self.gas > GAS {
            Some("gas")
        } else {
            None
        }
    }
    fn exceeded(&self, a: &Args) -> Option<&'static str> {
        if self.count > a.filler_count.unwrap_or(usize::MAX) {
            Some("fixed")
        } else if self.count > a.prefix.unwrap_or(usize::MAX) {
            Some("prefix")
        } else if a.f == 1 && self.count > 100 {
            Some("count")
        } else if a.f == 2 && self.bytes > 524288 {
            Some("512KiB")
        } else {
            self.limit()
        }
    }
}

#[derive(Clone)]
struct Request<'a> {
    info: BlockInfo,
    role: &'static str,
    proposer: bool,
    filler: usize,
    start: usize,
    targets: Vec<&'a Group>,
    txs: Vec<Vec<u8>>,
    witnesses: Vec<Vec<u8>>,
    fit: Value,
}

impl<'a> Request<'a> {
    fn new(a: &Args, f: &'a Fixture, role: &'static str) -> Self {
        let proposer = matches!(role, "B" | "ordinary" | "full" | "repeat" | "firstP");
        let success = matches!(role, "A" | "B");
        let mut targets = match role {
            "A" | "B" => vec![&f.success],
            "R" => f.failures.iter().take(a.r).collect(),
            "R+1" => f.failures.iter().take(a.r + 1).collect(),
            "ordinary" | "full" => f.failures.iter().take(a.c).collect(),
            "repeat" => vec![&f.failures[0], &f.failures[0]],
            "first" | "firstP" => vec![&f.failures[0]],
            _ => unreachable!(),
        };
        let requested = targets.len();
        let mut clipped = None;
        let mut reserved = Cost::default();
        let minimum = a.filler_count.unwrap_or(1);
        assert!(
            minimum > 0 && minimum < f.filler.len(),
            "{role}: requested filler count {minimum} cannot fit the filler budget"
        );
        for g in f.prior.iter().chain(&f.filler[..minimum]) {
            reserved.add(g);
        }
        if success {
            for g in &f.suffix {
                reserved.add(g);
            }
        }
        for (j, g) in targets.iter().enumerate() {
            reserved.add(g);
            if let Some(limit) = reserved.limit() {
                clipped = Some((limit, reserved, j));
                break;
            }
        }
        if let Some((_, _, j)) = clipped {
            assert!(j > 0, "{role}: requested filler count {minimum} cannot fit even one target with its required suffix: {clipped:?}");
            targets.truncate(j);
        }
        let mut after: Vec<_> = f.prior.iter().chain(targets.iter().copied()).collect();
        if success {
            after.extend(&f.suffix);
        }
        let mut total = Cost::default();
        for g in &after {
            total.add(g);
        }
        assert!(
            total.limit().is_none(),
            "reserved transactions do not fit {total:?}"
        );
        let mut prefix = Cost::default();
        let mut excluded = None;
        for g in &f.filler {
            let mut next = total;
            next.add(g);
            let mut next_prefix = prefix;
            next_prefix.add(g);
            if let Some(stop) = next.limit().or_else(|| next_prefix.exceeded(a)) {
                excluded = Some((stop, next));
                break;
            }
            total = next;
            prefix = next_prefix;
        }
        assert!(prefix.count > 0, "no admissible filler {excluded:?}");
        if let Some(fixed) = a.filler_count {
            assert_eq!(
                prefix.count, fixed,
                "{role}: exact filler count unavailable: {excluded:?}"
            );
        }
        let groups: Vec<_> = f.filler[..prefix.count].iter().chain(after).collect();
        let txs = groups.iter().map(|g| g.raw.transaction.clone()).collect();
        let witnesses = if a.split {
            groups
                .iter()
                .map(|g| g.raw.witness.clone().unwrap())
                .collect()
        } else {
            vec![]
        };
        let (reason, next) = excluded.expect("first excluded filler required");
        let mut hasher = blake3::Hasher::new();
        for g in &groups {
            for bytes in [&g.raw.transaction, g.raw.witness.as_ref().unwrap()] {
                hasher.update(&(bytes.len() as u64).to_le_bytes());
                hasher.update(bytes);
            }
        }
        let fit = json!({"fixed_count":a.filler_count, "input_hash":hasher.finalize().to_hex().to_string(),"requested":requested,"observed":targets.len(),"clipped":clipped,"total":total,"filler":prefix,"next":next,"reason":reason,"max_tx_bytes":TX_BYTES});
        Self {
            info: block(),
            role,
            proposer,
            filler: prefix.count,
            start: prefix.count + a.prior,
            targets,
            txs,
            witnesses,
            fit,
        }
    }
    fn success(&self) -> bool {
        matches!(self.role, "A" | "B")
    }
    fn attempted(&self) -> usize {
        self.targets.len()
            - usize::from(
                self.fit["clipped"].is_null()
                    && matches!(self.role, "ordinary" | "full" | "repeat"),
            )
    }
    fn plan(&self, a: &Args, control: bool, bare: Option<usize>) -> Plan {
        Plan {
            filler: self.filler,
            targets: self.start..self.start + self.targets.len(),
            control,
            bare,
            full: (self.role == "full").then_some(self.start + a.c - 2),
            applies: a.fail.unwrap_or(0),
            singleton: a.n == 1,
        }
    }

    fn execute(&self, p: &Platform, tx: &Transaction, plan: Plan, v: &PlatformVersion) -> Sample {
        let end = plan.bare.map_or(self.txs.len(), |i| i + 1);
        let witnesses = &self.witnesses[..self.witnesses.len().min(end)];
        let header = sidecar(witnesses);
        let input = bench::block(&self.txs[..end], witnesses, header.as_ref(), WITNESS);
        let state = p.state.load();
        let start = root(p, tx);
        assert_eq!(tx.undo_scope_depth(), 0);
        let before = usage();
        let ((results, total), trace) = bench::measure(plan, || {
            let now = Time::now();
            let results = p
                .process_raw_state_transitions(
                    input,
                    &state,
                    &self.info,
                    tx,
                    v,
                    self.proposer,
                    None,
                )
                .unwrap();
            (results.into_execution_results(), Time::now() - now)
        });
        let after = usage();
        assert_eq!(results.len(), end);
        assert_eq!(tx.undo_scope_depth(), 0);
        assert!(!tx.is_poisoned());
        let proc = results[..self.filler]
            .iter()
            .map(|o| match o {
                Outcome::SuccessfulExecution { fee_result, .. } => fee_result.processing_fee,
                _ => panic!("unexpected filler {o:?}"),
            })
            .sum();
        Sample {
            trace,
            total,
            proc,
            start,
            end: root(p, tx),
            results,
            usage: json!({"rss":after[4],"minflt":after[0]-before[0],"majflt":after[1]-before[1],"voluntary":after[2]-before[2],"involuntary":after[3]-before[3]}),
        }
    }
}

fn usage() -> [i64; 5] {
    #[cfg(target_os = "linux")]
    let who = UsageWho::RUSAGE_THREAD;
    #[cfg(not(target_os = "linux"))]
    let who = UsageWho::RUSAGE_SELF;
    let u = getrusage(who).unwrap();
    [
        u.minor_page_faults(),
        u.major_page_faults(),
        u.voluntary_context_switches(),
        u.involuntary_context_switches(),
        getrusage(UsageWho::RUSAGE_SELF).unwrap().max_rss(),
    ]
}

struct Sample {
    trace: Trace,
    total: Time,
    proc: u64,
    start: [u8; 32],
    end: [u8; 32],
    results: Vec<Outcome>,
    usage: Value,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let a = Args::parse();
    let exact = Cost {
        bytes: TX_BYTES,
        witness: WITNESS,
        gas: GAS,
        ..Default::default()
    };
    assert_eq!(exact.limit(), None);
    assert_eq!(
        Cost {
            bytes: TX_BYTES + 1,
            ..exact
        }
        .limit(),
        Some("bytes")
    );
    assert_eq!(
        Cost {
            witness: WITNESS + 1,
            ..exact
        }
        .limit(),
        Some("witness")
    );
    assert_eq!(
        Cost {
            gas: GAS + 1,
            ..exact
        }
        .limit(),
        Some("gas")
    );
    let overhead = (0..1000)
        .map(|_| {
            let start = Time::now();
            Time::now() - start
        })
        .collect::<Vec<_>>();
    eprintln!(
        "timer min wall={} ns CPU={} ns",
        overhead.iter().map(|t| t.wall).min().unwrap(),
        overhead.iter().map(|t| t.cpu).min().unwrap()
    );
    let mut v = PlatformVersion::latest().clone();
    assert_eq!(v.protocol_version, 16);
    assert_eq!(v.system_limits.max_transitions_in_documents_batch, 10);
    assert_eq!(v.system_limits.max_paid_rewinds_per_block, Some(4));
    assert_eq!(
        v.drive_abci
            .methods
            .state_transition_processing
            .process_batch,
        Some(0)
    );
    assert_eq!(
        v.drive_abci
            .methods
            .state_transition_processing
            .process_raw_state_transitions,
        1
    );
    assert_eq!(v.system_limits.max_state_transition_size, 65535);
    assert_eq!(v.consensus.max_witness_bytes as usize, WITNESS);
    assert_eq!(v.consensus.block.unwrap().max_bytes, 1048576);
    assert_eq!(v.consensus.block.unwrap().max_gas as u64, GAS);
    assert_eq!(v.fee_version.batch_rewind_fee, 0);
    assert!((1..=10).contains(&a.n) && a.r >= 1 && a.c > a.r && a.c <= u16::MAX as usize);
    assert!(a.fail.is_none_or(|i| a.n > 1 && i < a.n));
    v.system_limits.max_paid_rewinds_per_block = Some(a.r as u16);
    v.fee_version.batch_rewind_fee = a.fee;
    assert_eq!(v.fee_version.archive.transaction_credit_per_byte, 6750);
    assert_eq!(v.fee_version.archive.witness_credit_per_byte, 844);
    let f = Fixture::new(&a, &v).await;
    trials::run(&a, &f, &v);
    if a.durability > 0 {
        durability::run(&a, &f, &v);
    }
}

fn sidecar(witnesses: &[Vec<u8>]) -> Option<PartSetHeader> {
    if witnesses.is_empty() {
        return None;
    }
    let bytes = WitnessData {
        witnesses: witnesses.to_vec(),
    }
    .encode_to_vec();
    Some(PartSetHeader {
        total: bench::parts(bytes.len()),
        hash: merkle_hash(&bytes.chunks(65536).collect::<Vec<_>>()).to_vec(),
    })
}
