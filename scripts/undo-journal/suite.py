"""Run and report the eligible Gate 1.3 matrix, one benchmark process at a time."""

import itertools
import math
import os
import subprocess
import sys
import time
from fractions import Fraction
from operator import le, lt
from pathlib import Path

from analyze import GAS, LIMIT, check, measure, read, save

ROOT = Path(__file__).resolve().parents[2]
REPLAY = ("Vrep", "Vrepplus", "Prepord", "Prepfull")
FEE_LIMIT = 19_000_000
ROLES = {
    "A": [("Alose", 0), ("Asinglebare", 0), ("Awin", 0)],
    "B": [(role, 0) for role in ("Plose", "Pwin", "Pctrl")] + [
        (role, prior) for prior in (0, 1, 10) for role in ("Vlose", "Vwin", "Vctrl")
    ],
    "rep": [(role, 0) for role in (*REPLAY, "Vrepbare", "Vrepplusbare", "Prepbare")],
}


def run(out, logs, part, case, warmups, samples, policy=None, room=1, native=False):
    f, k, n = case
    r, c, fee = policy if policy else (4, 6, 0)
    stage = f"replay-R{r}-C{c}-fee{fee}" if policy else part
    directory = logs / stage
    directory.mkdir(exist_ok=True)
    dest = directory / f"F{f}.{k}.N{n}.log"
    trials = warmups + samples
    env = dict(os.environ, RUST_MIN_STACK="8388608", TMPDIR=str(logs / "db"),
               K=k, F=str(f), MIN=str(n), MAX=str(n), HOW=part, NG=str(room),
               ENGINE="both" if native else "journal", R=str(r), C=str(c),
               FEE=str(fee), RUNS=str(trials))
    start = time.monotonic()
    with dest.open("x") as stdout:
        result = subprocess.run([out / "bench", "--nocapture", "--test-threads=1", "bench"],
                                cwd=ROOT / "packages/rs-drive-abci", env=env,
                                stdout=stdout, stderr=subprocess.STDOUT)
    if result.returncode:
        raise RuntimeError(f"Benchmark exited {result.returncode}; see {dest}")
    raw = read(dest, trials=trials, warmups=warmups)
    expected = {(*case, role, prior, True) for role, prior in ROLES[part]}
    if native:
        expected |= {(*case, role, prior, False) for role, prior in ROLES[part]}
    observed = set(raw) if native else {key for key in raw if not key[3].endswith("bare") or key[-1]}
    if observed != expected:
        raise RuntimeError(f"Unexpected series in {dest}: missing {expected - observed}, extra {observed - expected}")
    rows = []
    for key in sorted(expected):
        check(key, raw[key], raw)
        rows.append(dict(part=part, stage=stage, requested_R=r if policy else None,
                         requested_C=c if policy else None, fixture_fee=fee if policy else None,
                         **measure(key, raw[key], raw)))
    print(f"{stage}/{dest.name} {time.monotonic() - start:.2f}s", flush=True)
    return rows


def derive(rows):
    eligible = [row for row in rows if row["engine"] == "journal"]
    shares = [Fraction(row["max_rb_ns"], row["block_ns_p95"]) for row in eligible]
    worst = max(shares)
    r = min(16, Fraction(1, 10) // worst)
    c = Fraction(1, 4) // worst
    rate = max(Fraction(row["proc"], row["block_ns_p95"]) for row in eligible)
    price = max(row["max_rb_ns"] for row in eligible) * rate
    step = 10 ** max(0, len(str(math.ceil(price))) - 2)
    return r, c, math.ceil(price / step) * step


def replay_policy(bounds):
    r, c, _ = bounds
    # A diagnostic replay still works if the measured model has no valid policy.
    return max(1, r), max(max(1, r) + 2, c), FEE_LIMIT


def label(row):
    case = f'F{row["f"]} {row["k"]} N={row["n"]} {row["role"]} (prior={row["prior"]})'
    if row["part"] == "rep":
        return f'{case}, R={row["requested_R"]}, C={row["requested_C"]}'
    return case


def metric(name, rows, key, threshold, op, provisional=False):
    eligible = [row for row in rows if row["engine"] == "journal" and row[key] is not None]
    worst = max(eligible, key=lambda row: row[key])
    value = worst[key]
    fails = sum(not op(row[key], threshold) for row in eligible)
    verdict = "Diagnostic" if provisional else "FAIL" if fails else "PASS"
    return f"| {name} | {value:+.3f}% | {label(worst)} | {fails}/{len(eligible)} | {verdict} |"


def report(out, logs, sizes, cases, rows, replay, bounds, mode, warmups, samples, elapsed):
    smoke = mode == "smoke"
    parts = {part: [row for row in rows if row["part"] == part] for part in ROLES}
    lines = [
        "# Linux Gate 1.3 calibration",
        "",
        f"Mode **{mode}**. Sizes {', '.join(map(str, sizes))}. "
        f"{warmups} warm-up and {samples} retained trials per series. "
        f"Serial benchmark wall time {elapsed:.2f}s (build excluded).",
        "",
        f"Part A covered {len(cases)} selected endpoints. "
        + ("Part B and replay were omitted for smoke testing." if smoke else
           f"Part B measured all {len(cases)} endpoints, plus validator stacks with 0/1/10 prior groups."),
        "",
        f"Raw JSON-line logs are under `{logs.name}/`. "
        "Per-series timings, replay fit and RSS in bytes are in `GATE_SERIES.csv`.",
        "",
        "Percentiles use nearest rank. Rollback shares include the outer settlement rewind "
        "and use the p95 of the same trial series' filler. Item, all-in and suffix premiums "
        "use matched controls. All-in sums scope begin, items and successful close per trial.",
        "",
        "| Metric and threshold | Worst p95 | Case | Breaches | Result |",
        "|---|---:|---|---:|---|",
        metric("One rewind / block (<2.5%)", rows, "budget_pct", 2.5, lt, smoke),
    ]
    for part in ("A",) if smoke else ("A", "B"):
        series = parts[part]
        lines.extend([
            metric(f"{part} successful items (≤+5%)", series, "write_p95", 5, le, smoke),
            metric(f"{part} successful items all-in (≤+5%)", series, "success_pct", 5, le, smoke),
            metric(f"{part} suffix (≤+2%)", series, "suffix_pct", 2, le, smoke or part == "A"),
        ])
    lines += ["", "## Rewind policy and replay", ""]
    if smoke:
        lines.append("Smoke data does not qualify thresholds or derive a policy.")
    else:
        r, c, fee = bounds
        valid = c >= r + 2
        replay_r, replay_c, replay_fee = replay_policy(bounds)
        lines.extend([
            f"- **R = {r}** at ≤10% of the matching block time, capped at 16. "
            f"Target ≥4 {'PASS' if r >= 4 else 'FAIL'}.",
            f"- **C = {c}** at ≤25% of the matching block time. "
            f"Target ≥R+2 {'PASS' if valid else 'FAIL'}.",
            f"- **Flat rewind fee = {fee:,} credits**. Target ≤{FEE_LIMIT:,} "
            f"{'PASS' if fee <= FEE_LIMIT else 'FAIL'}. "
            "The largest p95 rewind is priced at the highest filler processing-fee rate "
            "using p95 filler time, rounded up to two significant digits.",
            f"- Final replay used R={replay_r}, C={replay_c}, fixture fee={replay_fee:,}. "
            "Each replay is clipped to its bytes/gas fit. "
            "Replay overhead is the paired difference from bare item execution, including scopes "
            "and rewinds. Synthetic nonce/payment work sits outside this overhead timer.",
            "",
            "| Metric and threshold | Worst p95 | Case | Breaches | Result |",
            "|---|---:|---|---:|---|",
        ])
        for role, name, threshold in zip(REPLAY, ("Validator R", "Validator R+1",
                                                "Proposer ordinary C−1", "Proposer full C"),
                                         (10, 10, 25, 25)):
            series = [row for row in replay if row["role"] == role]
            lines.append(metric(f"{name} (≤{threshold}%)", series, "replay_pct", threshold,
                                le, role == "Vrepplus" or not valid or not r))
        target = next(row for row in parts["B"] if (row["f"], row["k"], row["n"], row["role"]) ==
                      (4, "tiny", 10, "Pwin"))
        lines += ["", f"F4 tiny N=10 proposer p95 was {target['write_p95']:+.3f}% "
                  f"({target['success_pct']:+.3f}% all-in)."]
    peak = max(rows, key=lambda row: row["peak_rss"])
    lines += [
        "", "## Memory and scope", "",
        f"Peak process RSS was **{peak['peak_rss']:,} bytes**, in the case process for {label(peak)}. "
        "Process peak includes fixture setup and all series in that process. "
        "CSV columns also give sampled RSS after the filler and during each individual series.",
        "",
        "Transactions are dropped after their final root check. Final commit time, WAL and compaction "
        "costs are outside the timing. The pinned API has no pending-write inspection hook. "
        "Retained record counts and serialized bytes are unavailable.",
        "",
        "This is a synthetic singleton workload under journal scopes. Production executor, actual "
        "settlement, admission, proof, witness-sidecar budgets, and large eligible stored-value "
        "groups remain outside this calibration. The prefix keeps the original comparison's native "
        "marker pattern. Endpoint mode leaves intermediate sizes open.",
        "",
        "## Host and revisions", "", "```text",
        (out / "host_info.txt").read_text().rstrip(),
        "```", "",
    ]
    (out / "LINUX_GATE_SUMMARY.md").write_text("\n".join(lines))


def main(out, logs, mode):
    start = time.monotonic()
    smoke = mode == "smoke"
    sizes = tuple(range(2, 11)) if mode == "full-n" else (2,) if smoke else (2, 10)
    cases = [(1, "tiny", 2)] if smoke else list(itertools.product(range(1, 7), ("tiny", "tok"), sizes))
    warmups, samples = (1, 2) if smoke else (5, 30)
    rows = []
    replay = []
    bounds = None
    for part in ("A",) if smoke else ("A", "B"):
        for case in cases:
            rows.extend(run(out, logs, part, case, warmups, samples, native=smoke))
    if not smoke:
        group_room = {
            (row["f"], row["k"], row["n"]): min(LIMIT // row["group_bytes"], GAS // row["group_gas"])
            for row in rows if row["role"] == "Awin"
        }
        while True:
            policy = replay_policy(derive(rows))
            r, c, _ = policy
            replay = []
            for case in cases:
                room = min(group_room[case], max(r + 1, c - 1))
                replay.extend(run(out, logs, "rep", case, warmups, samples, policy, room))
            rows.extend(replay)
            bounds = derive(rows)
            if policy == replay_policy(bounds):
                break
    save(out / "GATE_SERIES.csv", rows)
    report(out, logs, sizes, cases, rows, replay, bounds, mode, warmups, samples,
           time.monotonic() - start)


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3])
