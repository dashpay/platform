# PV16 batch executor benchmark

This branch is for measurement only. Build the `gate13` example with its optional
`gate13-bench` feature. Keep the feature out of node builds. It includes disposable
controls and deliberate errors at two write boundaries. No storage patches are used.

## Run

Use a clean checkout, Python 3.10+, the repository Rust toolchain, a working
C/C++ and libclang setup, protoc and a writable external Cargo target directory.
The wrapper defaults to `$HOME/.cache/gate13-v2-target`. An initial optimized
RocksDB build can take longer than a warm smoke run.

```sh
scripts/gate1-3-v2/run_linux_gate13_v2.sh --preset smoke --out-dir "$HOME/.cache/gate13-v2-smoke-out"
python3 -m unittest scripts/gate1-3-v2/test_analyze.py
```

For the Linux runs reserve **ubuntu-server-2** (fallback **boat.dev**) with ≥16 GiB RAM
and a quiet physical core. Check that the output filesystem maps to local NVMe,
that CPU 2 and its SMT sibling are idle and that enough disk space is available
for the build, checkpoints and logs. Change the paths and CPU below if needed.
Keep other workloads off the machine. Install util-linux, sysstat, nvme-cli,
lm-sensors and fio for complete capture. The optional host check writes its own
fresh 1 GiB file, then reads it. Review `host.txt` for storage and topology.

```sh
scripts/gate1-3-v2/run_linux_gate13_v2.sh --check-host --pin-cpu 2 --out-dir "$HOME/gate13-v2-host"
scripts/gate1-3-v2/run_linux_gate13_v2.sh --preset pilot --policies 4/5,7/8,4/8 --rewind-fee 0 --pin-cpu 2 --out-dir "$HOME/gate13-v2-pilot"
```

Use a fresh empty output directory per invocation. Add `--fio` to repeat the
storage test inside the pilot. Linux uses taskset, a single execution thread,
and before/after CPU, swap, throttle and disk counters per process. Preserve
and repeat contaminated runs with a fresh `--seed`. Zero steal alone cannot
establish that a host was quiet. Treat missing telemetry as unresolved.

* **Smoke** runs two cases per policy with five retained pairs, including legacy
  F4 tiny10 and split F1 tok2. It is a functional check on macOS or Linux.
* **Pilot** runs stock 4/8 first, then the other requested policies. Each gets
  ten randomized cases and 30 retained pairs. A budget or price miss triggers a
  fresh-seed confirmation. Reproduction stops that policy early. The four-hour
  window includes the build. A timed-out case stays on disk and contributes no
  samples. The ETA uses the observed mix and excludes adaptive repeats.
* **Full** crosses N=1…10, four workloads, F1…F6, both wire forms, zero, one and
  ten prior groups, and distinct refusal indices 0, 1 and N−1 for multi-item
  groups. It adds short prefixes and collects 50 pairs per base case, then two
  independent 100-pair runs for critical cells. Plan space and wall time from
  the pilot first. Use `--policy 4/5` for one policy and `--rewind-fee` with its
  calculated integer price for a separate funded run. `--trials` overrides
  retained base pairs. All presets discard five warm-ups but preserve raw data.

## Funded confirmation on ubuntu-server-2

Pause CI for the reservation. Use a clean benchmark checkout, verify local NVMe,
check free space and confirm CPU 2 and its sibling are idle. Run inside tmux.
These commands reuse the pilot target directory and expect fresh output paths.
The rehearsal warms the release build and checks all cases. The second command
uses five discarded warm-ups and 200 retained pairs per case.

```sh
env CARGO_TARGET_DIR="$HOME/gate/gate13-v2-target" scripts/gate1-3-v2/run_linux_gate13_v2.sh --preset confirm --policies 7/8 --rewind-fee 19000000 --trials 1 --pin-cpu 2 --timeout-hours 6 --out-dir "$HOME/gate/gate13-v2-confirm-rehearsal"
env CARGO_TARGET_DIR="$HOME/gate/gate13-v2-target" scripts/gate1-3-v2/run_linux_gate13_v2.sh --preset confirm --policies 7/8 --rewind-fee 19000000 --trials 200 --pin-cpu 2 --timeout-hours 8 --out-dir "$HOME/gate/gate13-v2-confirm"
```

Allow 3.5–4.5 hours for the base run. For 200 trials on ubuntu-server-2,
use `--timeout-hours 8` to include compilation and noise repeats. The default
remains six hours for confirmation and four hours for the pilot. A short
macOS confirmation is diagnostic.

Confirmation runs F4 price_upd3 split first, then the other 12 base cases in
random order, then any noise repeats. A valid miss appears in the next
checkpoint and remains a **MISS** even if the run later fails or times out.

| Filler | Target | Wire | Zero-based failure | Exact filler transactions |
|---|---|---|---:|---|
| F5 | hist5 | legacy | 4 | 20, 21, 22 |
| F4 | tiny10 | legacy | 9 | 5, 6, 7 and fitted |
| F4 | tok10 | split | 9 | fitted |
| F6 | tiny10 | legacy | 9 | fitted |
| F6 | tok2 | split | 1 | fitted |
| F1 | tiny10 | split | 9 | fitted |
| F3 | tiny10 | split | 9 | fitted |
| F4 | price_upd3 | split | 2 | fitted |

The example's `--filler-count` reserves exactly that prefix before fitting
targets. A count that cannot accommodate even one target fails. Omitting it
keeps the original fitted behavior. Fixed-count cases test growth boundaries.
Gas permits only six refusals at 21 F5 fillers and four at 22. At 22 the
success arm with its required 100-create suffix needs 59,102,127,130 gas
against a 57,631,392,000 limit, so this cell runs replay and durability only.
F4 at seven fillers fits seven tiny10 groups. Shortened roles are labelled and
their observed replay extra is still checked. Each needs complete coverage in
another cell with the same workload, wire and role. The three-item price-update
case fits eight groups. Four items clipped the eighth in rehearsal.

Each completed case refreshes the run and policy reports and manifests. A
failed case leaves its log, active case and error in the policy directory,
preserves prior results and makes the command exit nonzero. To rebuild reports
on an **extracted copy** of an archive, run the following command. It verifies
raw SHA-256 hashes and rewrites only summaries and CSVs.

```sh
python3 scripts/gate1-3-v2/analyze.py "$HOME/gate/gate13-v2-confirm"
```

## What the results mean

The top-level summary and CSV index individual policy/fee directories. Each has
its own manifest, raw JSONL, timer logs, CSV and summary. Keep these with
`gate13`, `host.txt` and `build.log`. No estimates cross policy or fee boundaries.
A completed command can report **MISS**. Only complete, clean, funded confirmation or full runs
can pass. Inspect clipped positions, bare-control noise, order strata, reversal
tails and the host before using any number. Smoke and pilot cannot certify release.

* Requests use signed V1 batches at a synthetic post-genesis height. Core RPC is
  mocked. Both CheckTx levels run on committed state. The proposal measurements
  cover the real raw execution loop in each mode, excluding network and ABCI
  transport. The transaction budget uses Tenderdash framing with a maximum
  ordinary commit, no evidence or vote extensions and room for a witness header.
  Per-entry protobuf costs include length delimiters. CheckTx gas can bind before
  a nominal filler size or requested rewind count. Inspect `fit` and `clip_detail`.
* F1 uses 100 small creates. F2 and F3 use ten-index small writes with 512 KiB
  and block limits respectively. F4 fills 65,535 bytes per signed transition.
  F5 uses ten-item successful groups. F6 erases 100 large revisions per standalone
  transaction. Price updates and history writes use 65,000-byte prior bodies.
  Their failure slot uses a committed unique-key conflict. Token prefixes spend
  past 100,000 at the requested index, with a single overdraw for index zero.
* A compares validator success to no scopes. B keeps the proposer outer scope
  on both arms. Replay controls reconstruct all preceding work before each bare
  prefix. Both bare runs must match the measured inputs, receipts, attempted
  indices, applied counts, costs and roots. A mismatch aborts the driver. Full C
  injects C−2 post-apply errors and one post-nonce error. Ordinary runs have no
  injected failures. The aligned policies use C=R+1, leaving two slots at the
  R-th attempt. The summary also shows the plan's older C≥R+2 check separately.
* All times are nanoseconds. The request includes probes and invariant reads.
  Items exclude nested scope entry. All-in adds scope and rewind times exactly
  once. The GroveDB subspan is nested. Replay extra subtracts the paired bare
  item sum. Settlement, CheckTx, suffix and durability are separate.
* Price each non-F6 rewind p95 at the highest processing credits per filler
  p95 nanosecond from its own case and role, including its matched controls.
  Take the maximum and round up to two significant digits. The funded fee
  must cover it and stay within 19M. The legacy cross-block price includes F6
  and is diagnostic. Saturation costs replace only the observed surcharge.
* The worst rewind p95 divided by its own whole request p95 must be below 2.5%.
  Multiplying the share by R or C must stay within 10% or 25% respectively.
  F6 and possible buffer growth steps remain in this test. Direct paired replay
  extra still uses the filler p95 denominator, with limits of 10% at R and
  25% on both proposer roles. R+1 and bare-control tails are diagnostic.
* A/B journal-to-control filler p95 must be within 98–102% inclusive. Both
  confirmation roles require items and all-in ≤105% and suffix ≤102%.
  INVALID_NOISE rows count toward neither passes nor misses. Confirmation
  repeats the entire case once with a new order seed if either role is invalid.
  A clean observation resolves only the same role. A repeat cannot erase a
  valid miss. No unresolved role, contaminated run, missing durability check
  or short rehearsal can pass.
* Durability uses matched valid requests, synthetic quorum metadata and real
  FinalizeBlock commits on checkpoint copies. A second pass partitions the
  signed prefix across up to eight consecutive heights without intermediate
  flushes. Raw records include commit, finalize, explicit post-commit WAL sync,
  WAL file growth, SST growth, flush, compaction and reopened state checks.
  Compaction counters cover the explicit drain on the closed disposable copy.
  File growth is a delta and can miss rotated files. RSS units are KiB on
  Linux and bytes on macOS. These samples exclude live quorum and networking.
