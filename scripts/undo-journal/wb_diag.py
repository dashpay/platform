"""Run serialized WriteBatch traces and alternating stock/reserve replay pairs."""
import csv
import json
import os
import subprocess
import sys
import time
from collections import defaultdict
from contextlib import contextmanager
from pathlib import Path
from statistics import median

from analyze import CONTROLS, SAME, check, measure, p95, total
from suite import REPLAY

# (R, C, filler, item, N) -> timed roles. Trace the additional counterparts
# in the archive even where only one side had a rewind cliff.
LONG = {
    (16, 100, 4, "tiny", 10): ("Prepfull", "Prepord"),
    (16, 100, 4, "tok", 10): ("Prepord", "Prepfull", "Vrep"),
    (16, 100, 1, "tiny", 10): ("Prepfull", "Prepord", "Vrep"),
    (16, 100, 6, "tiny", 10): ("Prepord",),
    (16, 100, 6, "tok", 10): ("Vrep",),
    (16, 100, 2, "tok", 2): ("Prepord", "Prepfull"),
}
SHORT = {(4, 8, f, k, 10): REPLAY if (f, k) != (1, "tok") else ()
         for f in (4, 1, 6) for k in ("tiny", "tok")}
ARMS = ("baseline", "reserve")
PHASES = ("items", "rewind", "settlement", "close", "outer")
SNAP = ("rep_size", "rep_cap", "rep_ptr", "wb_count", "relocations")
UNDO = ("undo_distinct_keys", "missing_before_images", "present_before_images",
        "undo_key_bytes", "undo_old_bytes", "undo_put_cf", "undo_delete_cf")


def label(case):
    r, c, f, k, n = case
    return f"R{r}-C{c}-F{f}-{k}{n}"


def fields(case, role):
    return dict(zip(("R", "C", "f", "k", "n", "role"), (*case, role)))


def compare(left, right, *, counts=True):
    keys = SAME + (("wb_count",) if counts else ())
    diff = [key for key in keys if left[key] != right[key]]
    assert not diff, (left.get("role"), diff, [(left[k], right[k]) for k in diff])


def validate_phase(before, after, reserve):
    size, cap, ptr, count, moves = before
    assert 0 < size <= cap and ptr and 0 < after[0] <= after[1] and after[2]
    assert size <= after[0] and cap <= after[1] and count <= after[3] and moves <= after[4]
    if ptr != after[2] or after[0] > cap:
        assert after[4] > moves, (before, after)
    if reserve:
        assert cap >= reserve and moves == after[4] == 0, (reserve, before, after)


@contextmanager
def engine(out, case, arm, reserve=0):
    r, c, f, k, n = case
    dest = out / "logs" / f"{label(case)}-{arm}-{reserve}.log"
    env = dict(os.environ, F=str(f), K=k, N=str(n), C=str(c), R=str(r),
               WB_RESERVE_BYTES=str(reserve), TMPDIR=str(out / "db"))
    with dest.open("x", buffering=1) as log, subprocess.Popen(
        [out / f"bench-{arm}", "--nocapture", "--test-threads=1", "--exact", "should_replay"],
        cwd=out / "platform/packages/rs-drive-abci", env=env, stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    ) as proc:
        def receive(stop):
            data = {}
            for line in proc.stdout:
                log.write(line)
                if line.rstrip().endswith(stop):
                    return data
                tag, _, value = line.partition(" ")
                if tag in ("INITIAL", "EVENTS", "COUNT", "RB", "SETUP"):
                    data[tag] = json.loads(value)
            raise RuntimeError(f"Missing {stop}, see {dest}")

        def request(role, trial=0, prefix=0, verify=False):
            line = f"{role} {trial} {prefix}" + (" verify" if verify else "")
            log.write(f"> {line}\n")
            print(line, file=proc.stdin, flush=True)
            data = receive("DONE")
            row = data["RB"]
            assert (row["role"], row["trial"], row["f"], row["k"], row["n"]) == (role, trial, f, k, n)
            assert row["target"] == row["groups"] <= row["fit"]
            row["reserve_ns"] = data.get("SETUP", 0)
            if reserve:
                assert "SETUP" in data
            if arm == "baseline":
                assert "SETUP" not in data
            if arm != "trace":
                assert "EVENTS" not in data and "INITIAL" not in data
            if verify or arm == "trace":
                row["wb_count"] = data["COUNT"]
            if arm == "trace":
                row["initial"], row["events"] = data["INITIAL"], data["EVENTS"]
            return row

        try:
            receive("READY")
            yield request
            proc.stdin.close()
            rest = proc.stdout.read()
            log.write(rest)
            if proc.wait() or "test result: ok. 1 passed" not in rest:
                raise RuntimeError(f"Failed benchmark, see {dest}")
        finally:
            if proc.poll() is None:
                proc.terminate()


def flatten(case, row, reserve, sweep):
    role = row["role"]
    events = defaultdict(dict)
    previous = row["initial"]
    for e in row["events"]:
        before, after = e["before"], e["after"]
        if not events:
            validate_phase(previous, before, reserve)  # includes the entire filler
        else:
            assert previous == before, (role, previous, before)
        validate_phase(before, after, reserve)
        previous = after
        assert (e["undo"] is not None) == (e["name"] in ("rewind", "outer"))
        if e["undo"] is not None:
            distinct, missing, present, keys, _, puts, deletes = e["undo"]
            assert distinct == missing + present == after[3] - before[3] > 0 and keys > 0
            assert (puts, deletes) == (present, missing)
        pos = e["position"] + int(e["name"] == "outer")
        assert e["name"] not in events[pos]
        events[pos][e["name"]] = e
    assert previous[3] == row["wb_count"] > 0
    assert previous[4] == 0 if reserve else previous[4] > 0
    assert set(events) == set(range(1, row["groups"] + row["outer"] + 1))
    assert sum("settlement" in p for p in events.values()) == row["paid"] + row["outer"]
    assert sum("close" in p for p in events.values()) == len(row["close_ns"])
    for pos, phases in events.items():
        outer = "outer" in phases
        assert outer or "items" in phases and ("rewind" in phases or role.endswith("bare"))
        start = next(iter(phases.values()))["before"]
        end = list(phases.values())[-1]["after"]
        entry = dict(**fields(case, role), trial=row["trial"], sweep=sweep, reserve_bytes=reserve,
                     prefix_items=row["prefix"]["items"], position=pos,
                     scope="outer" if outer else "inner", items_ns=0 if outer else row["items_ns"][pos-1],
                     rb_ns=row["outer_ns"] if outer else row["rb_ns"][pos-1] if row["rb_ns"] else 0)
        for suffix, snap in (("before", start), ("after", end)):
            entry.update({f"{key}_{suffix}": value for key, value in zip(SNAP, snap)})
        undo = phases.get("outer" if outer else "rewind", {}).get("undo")
        entry.update(zip(UNDO, undo or [0] * len(UNDO)))
        for name in PHASES:
            phase = phases.get(name)
            entry[f"relocations_in_{name}"] = phase["after"][4] - phase["before"][4] if phase else 0
            entry[f"minflt_{name}"], entry[f"majflt_{name}"] = phase["faults"] if phase else (0, 0)
            for side in ("before", "after"):
                for index, key in enumerate(SNAP[:4]):
                    entry[f"{key}_{side}_{name}"] = phase[side][index] if phase else ""
        yield entry


def with_controls(roles):
    return tuple(dict.fromkeys([*roles, *(CONTROLS[role] for role in roles)]))


def history(sample):
    return [(e["name"], e["position"], e["after"][0], e["after"][3], e["undo"])
            for e in sample["events"]]


def trace_case(out, case, timed_roles, traces, smoke):
    r, _, f, k, _ = case
    roles = timed_roles
    if not smoke and (r == 4 or f in (1, 4)):
        roles = REPLAY
    if not smoke and r == 16 and (f, k) == (6, "tok"):
        roles = ("Vrep", "Vrepplus")
    reference = {}
    with engine(out, case, "trace") as trace:
        for role in with_controls(roles):
            row = reference[role] = trace(role)
            traces.extend(flatten(case, row, 0, False))
        # Cover every admissible nonempty truncation. This brackets actual
        # crossings without assuming a growth factor or bytes per wire item.
        if r == 4:
            for role in ("Prepfull", "Prepord"):
                cut = reference[role]["prefix"]["items"]
                for prefix in ([1] if smoke else range(1, cut)):
                    row = trace(role, prefix=prefix)
                    assert row["prefix"]["items"] == prefix
                    traces.extend(flatten(case, row, 0, True))
    reserve = max(row["events"][-1]["after"][0] for row in reference.values()) + 65536
    with engine(out, case, "trace", reserve) as twin:
        for role, original in reference.items():
            row = twin(role)
            compare(original, row)
            traces.extend(flatten(case, row, reserve, False))
            assert history(original) == history(row), (case, role)
    return reference, reserve


def timed_case(out, case, roles, reference, reserve, warmups, samples):
    _, _, f, k, n = case
    raw = {arm: defaultdict(list) for arm in ARMS}
    schedule = with_controls(roles)
    with engine(out, case, "baseline") as baseline, engine(out, case, "reserve", reserve) as reserved:
        pair = (baseline, reserved)
        for i in range(warmups + samples):
            for role in (schedule[::-1] if i % 2 else schedule):
                key = (f, k, n, role, 0, True)
                for j in (i % 2, 1 - i % 2):
                    row = pair[j](role, i)
                    compare(row, reference[role], counts=False)
                    if i >= warmups:
                        raw[ARMS[j]][key].append(row)
        for role in schedule:
            # One independent physical count per arm and role, outside timing.
            for run in pair:
                compare(reference[role], run(role, verify=True))
    for j, arm in enumerate(ARMS):
        data = raw[arm]
        for key, rows in data.items():
            check(key, rows, data)
            role = key[3]
            if role not in roles:
                continue
            if arm == "reserve":
                assert max(a["reserve_ns"] for a in rows) > 0
            result = measure(key, rows, data)
            ctrl = data[(f, k, n, CONTROLS[role], 0, True)]
            extras = [total(a, "loop_ns", "set_ns", "items_ns", "rb_ns", "outer_ns", "close_ns")
                      - total(b, "items_ns") + a["reserve_ns"] for a, b in zip(rows, ctrl)]
            common = dict(**fields(case, role), arm=arm, reserve_bytes=reserve if j else 0,
                          samples=len(rows), wb_count=reference[role]["wb_count"],
                          replay_inclusive_pct=100 * p95(extras) / result["block_ns_p95"])
            for field in ("start", "end", "fit", "groups", "paid", "peak_rss", "sampled_trial_rss_bytes",
                          "replay_pct", "block_ns_p95", "max_rb_ns"):
                common[field] = result[field]
            for stat, fn in (("p50", median), ("p95", p95)):
                common[f"reserve_ns_{stat}"] = fn([a["reserve_ns"] for a in rows])
                common[f"filler_inclusive_ns_{stat}"] = fn([a["reserve_ns"] + a["block_ns"] for a in rows])
            for i in range(result["groups"] + result["outer"]):
                outer = i == result["groups"]
                entry = dict(common, position=i + 1, scope="outer" if outer else "inner")
                for field in ("items_ns", "rb_ns"):
                    vals = [(a["outer_ns"] if field == "rb_ns" else 0) if outer else a[field][i]
                            for a in rows]
                    entry[field + "_p50"] = median(vals)
                    entry[field + "_p95"] = p95(vals)
                    if not outer:
                        entry[field + "_over_2x"] = sum(x > 2 * median(a[field]) for x, a in zip(vals, rows))
                        contrasts = []
                        for a, value in zip(rows, vals):
                            series = a[field]
                            neighbors = series[max(i-1, 0):i] + series[i+1:i+2]
                            contrasts.append(value - median(neighbors))
                        entry[field + "_contrast_ns"] = median(contrasts)
                        for order in (0, 1):
                            entry[f"{field}_contrast_ns_{'BA' if order else 'AB'}"] = median(
                                x for x, a in zip(contrasts, rows) if a["trial"] % 2 == order)
                            entry[f"{field}_p50_{'BA' if order else 'AB'}"] = median(
                                x for x, a in zip(vals, rows) if a["trial"] % 2 == order)
                yield entry


def save_csv(path, rows):
    with path.open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=rows[0].keys())
        writer.writeheader()
        writer.writerows(rows)


# The phase is part of the prediction. The same position can be expensive
# in a different phase after settlement changes the preceding record stream.
TARGETS = [
    (6, "tiny", "Prepord", 4, "rewind"),
    (1, "tiny", "Prepord", 6, "rewind"),
    (1, "tiny", "Vrep", 6, "rewind"),
    (4, "tiny", "Prepfull", 13, "rewind"),
    (4, "tiny", "Prepord", 13, "items"),
    (6, "tok", "Vrep", 16, "rewind"),
    (4, "tiny", "Prepfull", 34, "rewind"),
    (4, "tiny", "Prepord", 34, "items"),
    (1, "tiny", "Prepfull", 44, "rewind"),
    (1, "tiny", "Prepord", 44, "items"),
    (4, "tok", "Prepord", 50, "rewind"),
    (4, "tok", "Prepfull", 51, "items"),
    (2, "tok", "Prepord", 51, "rewind"),
    (2, "tok", "Prepfull", 55, "items"),
]


def identity(row):
    return tuple(row[k] for k in ("R", "C", "f", "k", "n", "role", "position"))


def report(out, traces, timed, warmups, samples, elapsed, smoke):
    stock = {identity(t): t for t in traces if not t["reserve_bytes"] and not t["sweep"]}
    by_arm = {(identity(t), t["arm"]): t for t in timed}
    lines = [
        "# WriteBatch relocation diagnostic", "",
        f"Serial run {elapsed:.1f}s excluding build. Each timed role had {warmups} discarded "
        f"and {samples} retained pairs. One untimed trace per condition. Synthetic singleton replay at "
        "19,000,000 credits. No production cap or fee qualification.", "",
        "All start/end roots, group fees, fit and independent checkpoint counts matched. "
        "Reserved trace twins had zero pointer moves from before filler through the final close "
        "or rewind. The timed binaries have no trace hooks.", "",
        "## Archived 16/100 predictions", "",
        "A is stock and B reserves. Sizes show bytes before → after the predicted phase, "
        "with initial capacity in parentheses. Times are µs. Excess is the median difference "
        "from adjacent positions in the same trial. BA shows stock after the reserved arm. "
        "Hits count trials above twice that trial’s median for the phase.",
        "",
        "| Case and phase | Size (cap) → size | Moves | Hits A/B | p50 A/B | p95 A/B | Excess A/B | BA stock excess | Evidence |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---|",
    ]
    hits = supported = 0
    targets = [t for t in TARGETS if not smoke or t[:2] == (4, "tiny")]
    for f, k, role, pos, phase in targets:
        n = 2 if f == 2 else 10
        key = (16, 100, f, k, n, role, pos)
        t = stock[key]
        a, b = (by_arm[key, arm] for arm in ARMS)
        field = "rb_ns" if phase == "rewind" else "items_ns"
        moves = t[f"relocations_in_{phase}"]
        hits += int(moves > 0)
        sizes = (t[f"rep_size_before_{phase}"], t[f"rep_cap_before_{phase}"], t[f"rep_size_after_{phase}"])
        excess = field + "_contrast_ns"
        loss = a[excess] > 0 and b[excess] < a[excess] / 2
        returns = a[excess + "_BA"] > max(0, b[excess + "_BA"] * 2)
        if moves and loss and returns:
            supported += 1
        verdict = ("smoke" if smoke else "no move" if not moves else
                   "loss + return" if loss and returns else "mixed")
        times = " | ".join(f"{a[q]/1000:.1f}/{b[q]/1000:.1f}"
                           for q in (field + "_p50", field + "_p95", excess))
        lines.append(f"| F{f} {k}{n} {role} #{pos} {phase} | {sizes[0]} ({sizes[1]}) → {sizes[2]} "
                     f"| {moves} | {a[field + '_over_2x']}/{b[field + '_over_2x']} "
                     f"| {times} | {a[excess + '_BA']/1000:.1f} | {verdict} |")
    lines += ["", f"**{hits}/{len(targets)}** predicted phases relocated. " + (
        "Smoke checks instrumentation only. Two pairs cannot establish a timing effect." if smoke else
        f"**{supported}/{len(targets)}** also showed loss and return. This descriptive screen requires "
        "positive stock excess, a drop of more than half with reserve, and positive stock excess "
        "above twice reserved excess in BA pairs. Mixed results leave other causes open. "
        "Pointer changes establish relocation. The copy duration alone remains unknown."),
        "", "## 4/8 prefix sweep", "",
        "Each entry lists the observed positions and an example prefix count for the first hit. "
        "Position 8 is the final outer rewind. Only the full fitted prefixes are timed.", "",
        "| Fixture | Role | Prefix counts tested | Items | Inner rewind | Settlement | Outer rewind |",
        "|---|---|---:|---|---|---|---|"]
    sweep = defaultdict(list)
    for t in traces:
        if t["R"] == 4 and t["role"] in ("Prepfull", "Prepord") and not t["reserve_bytes"]:
            sweep[t["f"], t["k"], t["role"]].append(t)
    for (f, k, role), rows in sorted(sweep.items()):
        cells = []
        for phase in ("items", "rewind", "settlement", "outer"):
            examples = {t["position"]: t["prefix_items"] for t in rows if t[f"relocations_in_{phase}"]}
            positions = ", ".join(map(str, sorted(examples)))
            cells.append(f"{positions} (#{min(examples)} at {examples[min(examples)]})" if examples else "—")
        lines.append(f"| F{f} {k}10 | {role} | {len(set(t['prefix_items'] for t in rows))} | "
                     + " | ".join(cells) + " |")
    lines += ["", "## Timed replay and reserve cost", "",
              "Replay uses p95 extra over matched bare items divided by p95 filler. B+ adds "
              "setup to each trial’s extra before taking p95. Setup and worst position p95 "
              "are µs. RSS is MiB, including setup in the process high-water mark. "
              "See RESERVE_AB.csv for per-position times, inclusive filler and pair order.", "",
              "| R/C fixture and role | Reserve B (bytes) | Setup p50/p95 | Worst rewind A/B | Replay % A/B/B+ | Peak A/B | Sampled A/B |",
              "|---|---:|---:|---:|---:|---:|---:|"]
    for key, arm in sorted(by_arm):
        if arm != "baseline" or key[-1] != 1:
            continue
        r, c, f, k, n, role, _ = key
        a, b = (by_arm[key, engine_name] for engine_name in ARMS)
        rss = " | ".join(f"{a[q]/2**20:.1f}/{b[q]/2**20:.1f}" for q in ("peak_rss", "sampled_trial_rss_bytes"))
        lines.append(f"| {r}/{c} F{f} {k}{n} {role} | {b['reserve_bytes']} "
                     f"| {b['reserve_ns_p50']/1000:.2f}/{b['reserve_ns_p95']/1000:.2f} "
                     f"| {a['max_rb_ns']/1000:.1f}/{b['max_rb_ns']/1000:.1f} "
                     f"| {a['replay_pct']:.2f}/{b['replay_pct']:.2f}/{b['replay_inclusive_pct']:.2f} | {rss} |")
    lines += ["", "## Host and build", "", "```text", (out / "host_info.txt").read_text().strip(), "```", ""]
    (out / "DIAG_SUMMARY.md").write_text("\n".join(lines))


def main(out, smoke):
    if not __debug__:
        raise RuntimeError("Diagnostic validation requires Python assertions")
    start = time.monotonic()
    cases = {**LONG, **SHORT}
    if smoke:
        cases = {(r, c, 4, "tiny", 10): ("Prepfull", "Prepord") for r, c in ((16, 100), (4, 8))}
    warmups, samples = (1, 2) if smoke else (5, 30)
    traces, timed, plans = [], [], {}
    for case, roles in cases.items():
        now = time.monotonic()
        plans[case] = trace_case(out, case, roles, traces, smoke)
        print(f"{label(case)} trace + twin {time.monotonic() - now:.1f}s, reserve {plans[case][1]} B")
    assert any(t["undo_distinct_keys"] and t["wb_count_before"] and not t["reserve_bytes"]
               and any(t[f"relocations_in_{p}"] for p in PHASES) for t in traces)
    save_csv(out / "WB_TRACE.csv", traces)
    for case, roles in cases.items():
        if roles:
            now = time.monotonic()
            timed.extend(timed_case(out, case, roles, *plans[case], warmups, samples))
            print(f"{label(case)} A/B {time.monotonic() - now:.1f}s")
    save_csv(out / "RESERVE_AB.csv", timed)
    report(out, traces, timed, warmups, samples, time.monotonic() - start, smoke)


if __name__ == "__main__":
    main(Path(sys.argv[1]), sys.argv[2] == "smoke")
