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

For the pilot reserve **ubuntu-server-2** (fallback **boat.dev**) with ≥16 GiB RAM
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

## What the results mean

The top-level summary and CSV index individual policy/fee directories. Each has
its own manifest, raw JSONL, timer logs, CSV and summary. Keep these with
`gate13`, `host.txt` and `build.log`. No estimates cross policy or fee boundaries.
A completed command can report **MISS**. Only complete, clean, funded full runs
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
  item sum. Settlement, CheckTx, suffix and durability are separate. The highest
  processing-only rate includes controls. The 19M ceiling applies to the
  surcharge. Saturation costs use the actual paid debits with only the fee
  replaced, at 28,800 blocks/day. Validate a proposed fee in a new funded run.
* Durability uses matched valid requests, synthetic quorum metadata and real
  FinalizeBlock commits on checkpoint copies. A second pass partitions the
  signed prefix across up to eight consecutive heights without intermediate
  flushes. Raw records include commit, finalize, explicit post-commit WAL sync,
  WAL file growth, SST growth, flush, compaction and reopened state checks.
  Compaction counters cover the explicit drain on the closed disposable copy.
  File growth is a delta and can miss rotated files. RSS units are KiB on
  Linux and bytes on macOS. These samples exclude live quorum and networking.
