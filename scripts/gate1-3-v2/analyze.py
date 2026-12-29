"""One manifest at a time. Never round an input to a gate."""

import argparse
import csv
import hashlib
import json
import math
import random
from collections import defaultdict
from fractions import Fraction
from pathlib import Path
from statistics import median


def quantile(values, percentile):
    ordered = sorted(values)
    if not ordered:
        raise ValueError("empty series")
    return ordered[(len(ordered) * percentile + 99) // 100 - 1]


def paired(left, right):
    return [x - y for x, y in zip(left, right, strict=True)]


def compare(numerator, denominator, percent):
    return 100 * numerator <= percent * denominator


def round_fee(price):
    step = 10 ** max(0, len(str(math.ceil(price))) - 2)
    return math.ceil(Fraction(price, step)) * step


def saturation(r, c, base, fee):
    cost = base + r * fee
    return c - 1 - r, cost, cost * 28800


def untreated(journal, control):
    return control > 0 and 98 * control <= 100 * journal <= 102 * control


def unresolved(rows):
    # A repeat is a new observation for each role. Never replace a valid miss.
    valid = {}
    for row in rows:
        if row["role"] in ("A", "B"):
            key = row.get("repeat_of") or row["case"], row["role"]
            valid[key] = valid.get(key, False) or not row["invalid_noise"]
    return sum(not ok for ok in valid.values())


def growth_steps(row):
    positions = row["positions"]
    steps = []
    for i, value in enumerate(positions):
        siblings = positions[:i] + positions[i + 1 :]
        if (row["f"] == 5 and value > 200_000) or (
            siblings and value > 3 * median(map(Fraction, siblings))
        ):
            steps.append(i + 1)
    return steps


def derive(rows):
    keys = {(row["policy"], row["fee"]) for row in rows}
    if len(keys) != 1:
        raise ValueError("expected one policy and fee")
    policy, fee = keys.pop()
    r, c = map(int, policy.split("/"))
    rates = {}
    for row in rows:
        # Only the measured role and its own matched controls share this prefix.
        key = row["case"], row["role"].split(".")[0]
        rate = Fraction(row["proc"], row["filler"])
        rates[key] = max(rates.get(key, (0, "")), (rate, row["role"]))
    rate, rate_case, rate_role = max((v, k[0], name) for k, (v, name) in rates.items())
    peak = (0, "")
    share_peak = (Fraction(0), "")
    price_peak = (Fraction(0), "")
    for row in rows:
        values = row["positions"]
        if not values:
            continue
        worst = max(values)
        name = f"{row['case']}/{row['role']} #{values.index(worst) + 1}"
        peak = max(peak, (worst, name))
        share_peak = max(share_peak, (Fraction(worst, row["request_wall_p95"]), name))
        if row.get("f") == 6:
            continue
        v, source = rates[row["case"], row["role"]]
        raw = v * worst
        row["same_block_fee"] = round_fee(raw)
        row["rate_source"] = source
        price_peak = max(price_peak, (raw, f"{name} at {source}"))
    t, setter = peak
    share, share_setter = share_peak
    raw, price_setter = price_peak
    price = round_fee(raw)
    return dict(
        T=t,
        s=share,
        share_setter=share_setter,
        rate=rate,
        price=price,
        raw_price=raw,
        price_setter=price_setter,
        legacy_price=round_fee(t * rate),
        setter=setter,
        rate_setter=f"{rate_case}/{rate_role}",
        ceiling=price <= 19_000_000,
        funded=0 < price <= fee <= 19_000_000,
        max_r=min(16, Fraction(1, 10) // share) if share else None,
        max_c=Fraction(1, 4) // share if share else None,
        budget=bool(t)
        and 4 <= r <= 16
        and c >= r + 1
        and share * 40 < 1
        and share * r * 10 <= 1
        and share * c * 4 <= 1,
    )


def q95(values):
    return quantile(values, 95)


def stats(out, key, values):
    for q in (50, 95):
        out[f"{key}_p{q}"] = quantile(values, q)


def bootstrap(deltas, seed):
    rng = random.Random(seed)
    estimates = [q95(rng.choices(deltas, k=len(deltas))) for _ in range(500)]
    return [quantile(estimates, q) for q in (3, 98)]


def summarize(case, policy, fee, role, samples):
    first = samples[0]
    count = len(first["trace"]["rewinds"])
    for sample in samples:
        for key in (
            "start",
            "end",
            "fit",
            "work",
            "paid",
            "local",
            "debit_base",
            "proc",
            "cap",
            "unpaid",
            "role",
            "declared",
            "target_bytes",
        ):
            if sample[key] != first[key]:
                raise ValueError(f"{case['name']}/{role}: {key} changed")
        if sample["divergence"] or len(sample["trace"]["rewinds"]) != count:
            raise ValueError("unmatched control or missing rewind")
        if case.get("confirm"):
            expected = fee * sample["paid"]
            if (
                sample["surcharges"] != [fee] * sample["paid"]
                or sample["debit_paid"] != sample["debit_base"] + expected
            ):
                raise ValueError("funded refusal debit mismatch")
    fit = first["fit"]
    fixed = case.get("filler_count")
    if fixed is not None and fit["filler"]["count"] != fixed:
        raise ValueError("incorrect fixed filler count")
    out = dict(
        policy=policy,
        fee=fee,
        case=case["name"],
        role=role,
        n=case["n"],
        f=case["f"],
        workload=case["workload"],
        split=case["split"],
        repeat_of=case.get("repeat_of"),
        debit_paid=first.get("debit_paid", first["debit_base"] + first["paid"] * fee),
        samples=len(samples),
        positions=[],
        clipped=bool(fit["clipped"]),
        **{
            k: first[k]
            for k in (
                "proc",
                "paid",
                "unpaid",
                "local",
                "cap",
                "debit_base",
                "target_bytes",
                "declared",
                "divergence",
                "start",
                "end",
            )
        },
    )
    out.update({key: json.dumps(value, separators=(",", ":")) for key, value in fit.items()})
    out["clipped"] = bool(fit["clipped"])
    out["fit_filler"] = out.pop("filler")
    out["clip_detail"] = json.dumps(fit["clipped"])
    out["target_admission"] = json.dumps(first["admission_gas_reserve"])
    out["matched_work_hash"] = first["work"]
    out["filler_count"] = fit["filler"]["count"]
    out["gas_wanted"] = fit["total"]["gas"]
    out["fee_reserve"] = fit["total"]["reserve"]
    out["admission_floor"] = 1_000_000 + fee + 6750 * out["target_bytes"] + 844 * out["declared"]
    traces = [x["trace"] for x in samples]
    controls = [x["control"] for x in samples]
    negative = [x["negative"] for x in samples]
    out["filler"] = q95(t["filler"]["wall"] for t in traces)
    # Control filler samples are independent rate series, never averaged over positions.
    rates = []
    for label, group in [("control", controls), ("negative", negative)]:
        for index, column in enumerate(zip(*group, strict=True)):
            series = dict(
                case=case["name"],
                policy=policy,
                fee=fee,
                role=f"{role}.{label}.{index + 1}",
                proc=first["proc"],
                filler=q95(t["filler"]["wall"] for t in column),
                positions=[],
            )
            for clock in ("wall", "cpu"):
                for phase in ("filler", "items", "scopes", "suffix", "request"):
                    stats(series, f"{phase}_{clock}", [t[phase][clock] for t in column])
            rates.append(series)
    for clock in ("wall", "cpu"):
        for phase in ("filler", "items", "scopes", "settlement", "suffix", "request"):
            stats(out, f"{phase}_{clock}", [t[phase][clock] for t in traces])
        for phase in ("check_tx_first", "check_tx_recheck"):
            stats(out, f"{phase}_{clock}", [s[phase][clock] for s in samples])
        for phase in ("rewinds", "grove"):
            for i in range(count):
                values = [t[phase][i][clock] for t in traces]
                if phase == "rewinds" and clock == "wall":
                    out["positions"].append(q95(values))
                stats(out, f"{phase}_{i + 1}_{clock}", values)
    out["outer"] = first["trace"]["outer"]
    out["rss_max"] = max(t["usage"]["rss"] for t in traces)
    out["max_rewind"] = max(out["positions"], default=0)
    out["s_whole"] = out["max_rewind"] / out["request_wall_p95"]
    out["growth_steps"] = growth_steps(out)
    out["steady_max_p95"] = max(
        (t for j, t in enumerate(out["positions"], 1) if j not in out["growth_steps"]), default=None
    )
    items = [t["items"]["wall"] for t in traces]
    total = [
        t["items"]["wall"] + t["scopes"]["wall"] + sum(x["wall"] for x in t["rewinds"])
        for t in traces
    ]
    bare = [sum(t["items"]["wall"] for t in group) for group in controls]
    stats(out, "control_items", bare)
    stats(out, "all_in", total)
    extra = paired(total, bare)
    if role in ("A", "B"):
        all_control = [g[0]["items"]["wall"] + g[0]["scopes"]["wall"] for g in controls]
        stats(out, "control_all_in", all_control)
        extra = paired(total, all_control)
        out["items_ratio"] = q95(items) / q95(bare)
        out["all_ratio"] = q95(total) / q95(all_control)
        control_suffix = q95(g[0]["suffix"]["wall"] for g in controls)
        out["suffix_ratio"] = out["suffix_wall_p95"] / control_suffix
        control_filler = q95(g[0]["filler"]["wall"] for g in controls)
        out["untreated_filler"] = out["filler"] / control_filler
        out["invalid_noise"] = not untreated(out["filler"], control_filler)
        ok = (
            compare(q95(items), q95(bare), 105)
            and compare(q95(total), q95(all_control), 105)
            and (
                (role != "B" and not case.get("confirm"))
                or compare(out["suffix_wall_p95"], control_suffix, 102)
            )
        )
        out["pass"] = None if out["invalid_noise"] else ok or case["n"] == 1
    else:
        neg = paired(bare, [sum(t["items"]["wall"] for t in group) for group in negative])
        stats(out, "negative", neg)
        out["negative_ratio"] = q95(neg) / out["filler"]
        out["negative_reverse_ratio"] = q95(-x for x in neg) / out["filler"]
        out["replay_ratio"] = q95(extra) / out["filler"]
        limit = 25 if role in ("ordinary", "full") else 10
        out["pass"] = (
            role not in ("R", "ordinary", "full")
            or (out["clipped"] and not case.get("confirm"))
            or compare(q95(extra), out["filler"], limit)
        )
        out["noise"] = not compare(max(q95(neg), q95(-x for x in neg)), out["filler"], limit)
    out["gate"] = "INVALID_NOISE" if out["pass"] is None else ("pass" if out["pass"] else "MISS")
    stats(out, "paired_extra", extra)
    out["paired_bootstrap_ns"] = bootstrap(extra, case["seed"])
    for reverse in (False, True):
        values = [delta for x, delta in zip(samples, extra) if x["reverse"] == reverse]
        if values:
            stats(out, "BA" if reverse else "AB", values)
    return [out] + rates


def read_case(path, case, policy, fee):
    groups = defaultdict(list)
    commits = []
    with path.open() as stream:
        for line in stream:
            sample = json.loads(line)
            if "durability" in sample:
                if not sample["verified"]:
                    raise ValueError("reopen mismatch")
                commits.append(sample)
            else:
                groups[sample["role"]].append(sample)
    expected = {"A", "B"} if case["success"] else set()
    if case["fail"] is not None:
        expected |= {"first", "firstP"} if case["fail"] == 0 else {"R", "R+1", "ordinary", "full"}
    if (
        groups.keys() != expected
        or sum(not c["sequence"] for c in commits) != case["durability"]
        or (
            case["durability"]
            and groups["R"][0]["fit"]["filler"]["count"] > 1
            and not any(c["sequence"] for c in commits)
        )
    ):
        raise ValueError("missing roles or durability pass")
    matched = [x for x in commits if not x["sequence"]]
    if case["success"] and case["durability"] >= 2 and {x["role"] for x in matched} != {"A", "R"}:
        raise ValueError("missing successful or paid-refusal commit")
    for record in matched:
        if record["root"] != groups[record["role"]][0]["end"]:
            raise ValueError("committed state differs from measured execution")
    result = []
    for role, samples in groups.items():
        if [s["trial"] for s in samples] != list(range(case["trials"] + 5)):
            raise ValueError("missing or unordered trial")
        result.extend(summarize(case, policy, fee, role, samples[5:]))
    return result, commits


def save_csv(path, rows):
    temp = path.with_suffix(".csv.tmp")
    with temp.open("w", newline="") as stream:
        writer = csv.DictWriter(
            stream, fieldnames=list(dict.fromkeys(k for row in rows for k in row))
        )
        writer.writeheader()
        writer.writerows(rows)
    temp.replace(path)


def save_summary(directory, lines):
    path = directory / "GATE13_V2_SUMMARY.md"
    temp = path.with_suffix(".md.tmp")
    temp.write_text("\n".join(lines))
    temp.replace(path)


def verdict(manifest, result, misses, noisy, clipped, durable, invalid=0):
    confirm = manifest["preset"] == "confirm"
    # An unfinished run may have only success rows or only unpriced erase rewinds.
    if (
        misses
        or (result["T"] and not result["budget"])
        or not result["ceiling"]
        or (confirm and result["price"] and not result["funded"])
    ):
        return "MISS"
    if manifest["status"] in ("running", "failed", "deadline"):
        return "INCOMPLETE"
    if invalid:
        return "INVALID_NOISE"
    if (
        manifest["status"] != "complete"
        or (noisy and not confirm)
        or clipped
        or manifest["contaminated"]
        or manifest.get("source_status")
        or manifest["preset"] not in ("confirm", "full")
        or manifest["trials"] < (200 if confirm else 50)
        or not result["funded"]
        or not durable
    ):
        return "INCOMPLETE"
    return "PASS"


def report(path, manifest, rows, commits):
    policy, fee = manifest["policy"], manifest["fee"]
    r, c = map(int, policy.split("/"))
    status = manifest["status"]
    errors = (
        [f"Failed case: {manifest['error'].splitlines()[0]}", ""] if "error" in manifest else []
    )
    if not rows:
        lines = [
            f"## {policy} at {fee:,} credits — INCOMPLETE",
            "",
            f"{status} · no completed cases",
            "",
            *errors,
        ]
        save_csv(path / "GATE13_V2_SERIES.csv", rows)
        save_summary(path, lines)
        return lines
    result = derive(rows)
    measured = [x for x in rows if "pass" in x]
    misses = [x for x in measured if x["pass"] is False]
    invalid = unresolved(measured)
    clipped = sum(x["clipped"] for x in measured)
    noisy = sum(x.get("noise", False) for x in measured)
    # A pinned prefix deliberately leaves space for fewer targets. Require
    # unshortened coverage elsewhere for every workload and role.
    missing = clipped
    durable = bool(commits)
    if manifest["preset"] == "confirm":

        def shape(row):
            return row["f"], row["workload"], row["n"], row["split"], row["role"]

        complete_roles = {shape(x) for x in measured if not x["clipped"]}
        missing = sum(
            x["clipped"]
            and (x.get("fixed_count") in (None, "null") or shape(x) not in complete_roles)
            for x in measured
        )
        finished = {
            x["name"] for x in manifest["cases"] if not x.get("repeat_of") and x["durability"] >= 2
        }
        durable = (
            durable
            and finished == set(manifest["expected"])
            and len(finished) == manifest["planned"]
        )
    decision = verdict(manifest, result, len(misses), noisy, missing, durable, invalid)
    lines = [
        f"## {policy} at {fee:,} credits — {decision}",
        "",
        *errors,
        f"{manifest['preset']} · {manifest['status']} · {manifest['trials']} retained base trials · {len(manifest['cases'])} cases including repeats · "
        f"{len(measured)} measured series · {len(misses)} misses · {clipped} clipped · {noisy} noisy · "
        f"{invalid} unresolved INVALID_NOISE · unmatched controls 0 · uncommitted sources {bool(manifest['source_status'])} · host contamination {manifest['contaminated']}",
        "",
        f"**T = {result['T']:,} ns** at {result['setter']}. Highest legacy filler processing rate "
        f"{float(result['rate']):.6f} credits/ns at {result['rate_setter']}.",
        f"Legacy cross-block T × maximum rate including F6 = {result['legacy_price']:,} credits (diagnostic).",
        f"**Amended surcharge = {result['price']:,} credits**. Same-block maximum before rounding "
        f"{float(result['raw_price']):,.2f} credits at {result['price_setter']}. Ceiling ≤19,000,000 "
        f"{result['ceiling']}. Funded at this price or higher within ceiling {result['funded']}.",
        f"Whole-block s {float(result['s']):.5%} (<2.5%), R×s {float(result['s'] * r):.5%} (≤10%), "
        f"C×s {float(result['s'] * c):.5%} (≤25%). Budget {result['budget']}. "
        f"Binding share at {result['share_setter']}. C≥R+1 {c >= r + 1}. Legacy C≥R+2 {c >= r + 2}. "
        f"Feasible maxima R {result['max_r']}, C {result['max_c']}.",
        "",
        "The plain ten-item signer floor is 1,000,000 + surcharge + 6,750 × transaction bytes "
        "+ 844 × declared witness bytes, before other reserves.",
    ]
    floors = [x["admission_floor"] - fee + result["price"] for x in measured if x["n"] == 10]
    if floors:
        lines.append(
            f"Observed ten-item layouts at calibrated price span {min(floors):,}–{max(floors):,} credits."
        )
    lines += [
        "",
        "| Case | Role | Filler count | Targets fit / requested | Paid rewinds | Unpaid | Local | Cap | Rewind p95 by position (ns) | Items / control | All-in / control | Suffix / control | Untreated filler | Extra / filler | Bare / bare Δ | Gate |",
        "|---|---|---:|---|---:|---:|---:|---|---|---:|---:|---:|---:|---:|---:|---|",
    ]
    for row in measured:

        def pct(k):
            return f"{row[k]:.3%}" if k in row else "—"

        cell = row["gate"]
        if cell == "pass" and (row["n"] == 1 or row["role"] in ("R+1", "first", "firstP")):
            cell = "diagnostic"
        if row["clipped"]:
            cell += f" (shortened by {json.loads(row['clip_detail'])[0]})"
        lines.append(
            f"| {row['case']} | {row['role']} | {row['filler_count']} | {row['observed']} / {row['requested']} | {row['paid']} | {row['unpaid']} | {row['local']} | "
            f"{row['cap']} | {row['positions']} | {pct('items_ratio')} | {pct('all_ratio')} | "
            f"{pct('suffix_ratio')} | {pct('untreated_filler')} | {pct('replay_ratio')} | {pct('negative_ratio')} | {cell} |"
        )
    if any(c.get("filler_count") == 22 and c["f"] == 5 for c in manifest["cases"]):
        lines += [
            "",
            "F5 at 22 fillers is replay-only. The 100-create success suffix exceeds the remaining gas.",
        ]
    lines += [
        "",
        "### Possible buffer growth steps",
        "",
        "Values above 3× the sibling median or above 200 µs on F5 remain in all gates.",
        "",
        "| Case | Role | Step position → p95 ns | Largest other p95 ns |",
        "|---|---|---|---:|",
    ]
    for x in measured:
        if not x["growth_steps"]:
            continue
        steps = x["growth_steps"]
        steady = x["steady_max_p95"] or "—"
        values = ", ".join(f"{i} → {x['positions'][i - 1]:,}" for i in steps)
        lines.append(f"| {x['case']} | {x['role']} | {values} | {steady} |")
    lines += [
        "",
        "### Saturation cost for observed ordinary blocks",
        "",
        "| Case | Fee | Unpaid delays | Credits per block | Credits per 28,800 blocks |",
        "|---|---:|---:|---:|---:|",
    ]
    for x in measured:
        if x["role"] == "ordinary" and not x["clipped"]:
            for price in dict.fromkeys((0, result["price"], fee)):
                delays, block, day = saturation(r, c, x["debit_base"], price)
                lines.append(f"| {x['case']} | {price:,} | {delays} | {block:,} | {day:,} |")
    lines += [
        "",
        "Costs replace only the observed surcharge. A reprice requires a new funded run.",
        "",
    ]
    if commits:
        lines += [
            f"**Durability** · {len(commits)} checkpoint copies flushed, compacted and reopened with matching roots, fees and nonces."
        ]
        for role, label in [
            ("A", "Successful blocks"),
            ("R", "Paid refusal blocks"),
            (None, "Consecutive prefix blocks"),
        ]:
            blocks = [
                block
                for x in commits
                if (None if x["sequence"] else x["role"]) == role
                for block in x["blocks"]
            ]
            if not blocks:
                continue
            for clock in ("wall", "cpu"):
                values = [x["commit"][clock] for x in blocks]
                lines.append(
                    f"{label} ({len(values)}) commit {clock} p50 / p95 / max = {quantile(values, 50):,} / {q95(values):,} / {max(values):,} ns."
                )
        lines.append(
            f"WAL growth {sum(x['wal'] for x in commits):,} bytes. Peak RSS {max(x['rss'] for x in commits):,} native units."
        )
    seconds = sum(x["seconds"] for x in manifest["cases"])
    trials = sum(x["trials"] + 5 for x in manifest["cases"])
    lines += [
        "",
        f"Elapsed cases {seconds:.1f} s. Mean {seconds / len(manifest['cases']):.2f} s/case. "
        f"Full baseline ETA {seconds / trials * manifest['full_trials'] / 3600:.2f} serial hours "
        "at this mix, excluding adaptive repeats and builds.",
        "",
    ]
    if manifest["status"] not in ("complete", "running"):
        lines.append(
            f"Stopped early after {len(manifest['cases'])}/{manifest['planned']} planned cases including any confirmations. No qualification."
        )
    save_csv(path / "GATE13_V2_SERIES.csv", rows)
    save_summary(path, lines)
    return lines


def publish(out, reports):
    lines = [
        "# PV16 executor calibration",
        "",
        "Results are isolated by policy and fee. Smoke, pilot and short rehearsals are diagnostic.",
        "",
    ]
    rows = []
    for section, series in reports:
        lines.extend(section)
        rows.extend(series)
    save_summary(out, lines)
    save_csv(out / "GATE13_V2_SERIES.csv", rows)


def regenerate(out):
    index_path = out / "manifest.json"
    if index_path.exists():
        index = json.loads(index_path.read_text())
    else:
        # The pilot raw tarball contains policy directories without the run index.
        children = sorted(out.glob("*/manifest.json"))
        if not children:
            raise ValueError(f"no run or policy manifests under {out}")
        index = {"manifests": [str(p.relative_to(out)) for p in children]}
    reports = []
    for ref in index.get("manifests", ["manifest.json"]):
        path = out / ref
        m = json.loads(path.read_text())
        rows, commits = [], []
        for case in m["cases"]:
            raw = path.parent / (case["name"] + ".jsonl")
            if hashlib.sha256(raw.read_bytes()).hexdigest() != case["sha256"]:
                raise ValueError(f"raw checksum mismatch: {raw}")
            data, durable = read_case(raw, case, m["policy"], m["fee"])
            rows.extend(data)
            commits.extend(durable)
        reports.append((report(path.parent, m, rows, commits), rows))
    if "manifests" in index:
        publish(out, reports)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out_dir", type=Path)
    regenerate(parser.parse_args().out_dir)
