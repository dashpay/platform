# Gate 1.3 undo-journal calibration

Run on a quiet Ubuntu evonode-class host, in a scratch directory on the NVMe
volume used for the calibration. The benchmark creates fresh local RocksDB
fixtures and uses mock Core RPC. It needs no credentials or live node
configuration. Network access is used to download public sources and build
dependencies.

Install Rust through rustup and have these Ubuntu packages available before the
run.

```bash
sudo apt-get install git python3 build-essential clang libclang-dev cmake pkg-config ca-certificates
```

The harness uses Platform source `25ddc9440154182f43fcfbddb79f9d318535cfe0`,
which selects Rust 1.98.1. The build checks out GroveDB
`1522d1b40da1f094147b9055d9d3cb2a1cfcbbdb` from
[dashpay/grovedb#1105](https://github.com/dashpay/grovedb/pull/1105) in
`$UNDO_OUT/grovedb`. Cargo resolves that commit from the local Git checkout.
A first build may take several minutes to compile RocksDB and Platform.
If the installed Protobuf compiler is missing, older than v25 or fails its
version probe, the build downloads and verifies a pinned v31.1 release binary
for x86-64 or ARM64 Linux. Keep other Cargo jobs out of the harness checkout
while it temporarily patches `Cargo.lock` and adds the benchmark test entry.

## Run

From an empty working directory where the clone and output can be created, run
the following command. It uses at least 10 GiB of free space for the Cargo target
and 2 GiB for the benchmark output, including the temporary databases.

```bash
git clone --single-branch --branch bench/grovedb-undo-journal-gate1-3 https://github.com/dashpay/platform.git platform-gate13 && env UNDO_OUT="$PWD/gate13-results" ./platform-gate13/scripts/undo-journal/run_linux_gate.sh
```

- **Default** measures the 24 endpoints, F1–F6 × `tiny`/`tok` × N=2/10, for Parts A
  and B and replay. One benchmark process runs at a time with five warm-ups
  and 30 retained trials per series. Allow roughly **30–45 minutes** after the
  build as a planning estimate from the original per-case timings and local
  sample runs. CPU and disk speed, fit and additional replay rounds can
  extend this estimate.
- **`--full-n`** includes every N from 2 through 10 in all phases (108
  endpoints). Plan for roughly **2¼–3½ hours** after the build, plus any
  additional replay rounds.
- **`--smoke`** compiles the same release executable and checks a single F1
  small-create case at N=2 with both journal and native savepoints. Allow
  less than 30 seconds after build. macOS also supports this mode.

Set `UNDO_OUT` to reuse a dependency checkout or choose another disk. Its
default is `target/undo` under the Platform checkout. Every run starts a fresh
`logs.*/` subdirectory and publishes the latest report at the output root.
Use the run's `logs.*/` copy to retrieve a previous completed result. Return
these files from the same run.

- `LINUX_GATE_SUMMARY.md` for threshold results, derived policy and host details.
- `GATE_SERIES.csv` for per-series percentiles, bytes/gas fit, replay counts, costs
  and peak and sampled RSS in bytes.
- `host_info.txt` and the corresponding `logs.*/` directory for host details, build
  and suite logs, and raw `RB` JSON lines by case.

## What the run measures

Part A uses an unmarked control. Part B includes the proposer with an enclosing
trial, the validator with zero, one and ten earlier successful groups, and the
F4 small-create proposer case at N=10. The Linux calibration times the journal
with matched controls. The original comparison against native savepoints
remains in the Experiment 1 archive. The synthetic prefixes keep those native
marker patterns. F6 contains history erase in the filler only.

The initial R, C and fee estimate comes from the individual rewind series.
Replay measures validator R and R+1, proposer ordinary C−1, and the full C
rewind path with an injected failed settlement. The reported counts fit both
the transaction byte budget and gas. Replay results can lower R or C before
another round at the revised counts. The synthetic charge fixture uses
19,000,000 credits plus item processing fees. The fee estimate uses the
largest p95 rewind across Parts A and B, including replay, and is rounded up
to two significant digits.

The summary evaluates the instrumented Gate 1.3 metrics. Production cap
qualification still requires the actual executor, large eligible stored-value
groups, commit and retention costs, and separate transaction and witness
budgets. The harness measures wall-clock block execution, successful close,
individual rewinds, suffix and replay overhead. It drops every timed
transaction after checking its final root, so final commit, WAL and compaction
costs remain outside the measurement. The pinned GroveDB API has no raw
write-batch inspection hook. Peak process RSS includes fixture setup and the
series sharing a process. Per-series sampled RSS includes a sample after the
matching filler for comparison.

`analyze.py` and `compare.py` also retain the original archive readers for
the prototype's paired logs and separate counter passes. The Linux runner
uses only the single timed benchmark binary.

## Short WriteBatch diagnostic

Use the same prerequisites above, Python 3.9+ and an empty output directory
outside the checkout. Allow 15 GiB of scratch space. From a fresh public clone
of `bench/grovedb-undo-journal-gate1-3-wb-diag` with its history, run

```bash
env UNDO_OUT="$PWD/../wb-results" ./scripts/undo-journal/run_linux_wb_diag.sh
```

Plan for **10–15 minutes to build and 15–25 minutes to measure** on the
8-vCPU Linux sandbox. This is an estimate from the earlier 370-second stock
build, archived replay times and a reduced macOS rehearsal. The runner records
actual wall times. The full run stops after 59 minutes if incomplete.
Add `--smoke` on Linux or macOS to build all three binaries
and run F4 tiny N=10 with one warm-up and two pairs at both 16/100 and 4/8.

The builder exports the pinned Platform tree into `$UNDO_OUT/platform`.
Only that export gets temporary test entries and lockfiles. The stock build
uses the pinned unmodified GroveDB and registry crates. The other two builds
patch disposable copies, reusing unchanged stock RocksDB objects. No private
checkout, node, credentials or preloaded Cargo cache is required.

- `WB_TRACE.csv` records live batch snapshots, pointer changes, journal
  counters and page faults per phase. Linux uses thread faults and macOS uses
  process faults. Trace times are diagnostic only. The 4/8 proposer sweep tries
  each nonempty prefix through the fitted count, including outer position 8.
- `RESERVE_AB.csv` compares stock and reserve with tracing compiled out. One
  process per arm keeps the fixture warm. Requests execute serially in AB/BA
  order for five warm-ups and 30 retained pairs. Each fixture reserves the
  largest observed fitted batch across roles and bare controls plus 65,536
  bytes before filler. A trace twin checks for zero further relocations.
  After timing, each arm commits one extra replay per role to a disposable
  checkpoint. Its sequence delta independently checks the trace record count.
- Return both CSVs, `DIAG_SUMMARY.md` and `host_info.txt`. Raw requests,
  responses and build output are under `logs/`. Keep these synthetic results
  separate from production qualification and policy estimates.
