"""One manifest at a time. Never round an input to a gate."""

import csv
import json
import math
import random
from collections import defaultdict
from fractions import Fraction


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


def derive(rows):
    keys = {(row["policy"], row["fee"]) for row in rows}
    if len(keys) != 1:
        raise ValueError("expected one policy and fee")
    policy, fee = keys.pop()
    r, c = map(int, policy.split("/"))
    rates = [(Fraction(row["proc"], row["filler"]), row["case"], row["role"]) for row in rows]
    positions = [
        (value, Fraction(value, row["filler"]), row["case"], row["role"], i + 1)
        for row in rows
        for i, value in enumerate(row["positions"])
    ]
    t, _, case, role, index = max(positions, default=(0, 0, "", "", 0))
    rate, rate_case, rate_role = max(rates)
    share = max((p[1] for p in positions), default=Fraction(0))
    price = round_fee(t * rate)
    return dict(
        T=t,
        s=share,
        rate=rate,
        price=price,
        setter=f"{case}/{role} #{index}",
        rate_setter=f"{rate_case}/{rate_role}",
        ceiling=price <= 19_000_000,
        funded=0 < price <= fee <= 19_000_000,
        max_r=min(16, Fraction(1, 10) // share) if share else None,
        max_c=Fraction(1, 4) // share if share else None,
        budget=bool(positions)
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
    fit = first["fit"]
    out = dict(
        policy=policy,
        fee=fee,
        case=case["name"],
        role=role,
        n=case["n"],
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
    out["s"] = out["max_rewind"] / out["filler"]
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
        ok = (
            compare(q95(items), q95(bare), 105)
            and compare(q95(total), q95(all_control), 105)
            and (role != "B" or compare(out["suffix_wall_p95"], control_suffix, 102))
        )
        out["pass"] = ok or case["n"] == 1
    else:
        neg = paired(bare, [sum(t["items"]["wall"] for t in group) for group in negative])
        stats(out, "negative", neg)
        out["negative_ratio"] = q95(neg) / out["filler"]
        out["negative_reverse_ratio"] = q95(-x for x in neg) / out["filler"]
        out["replay_ratio"] = q95(extra) / out["filler"]
        limit = 25 if role in ("ordinary", "full") else 10
        out["pass"] = (
            role not in ("R", "ordinary", "full")
            or out["clipped"]
            or compare(q95(extra), out["filler"], limit)
        )
        out["noise"] = not compare(max(q95(neg), q95(-x for x in neg)), out["filler"], limit)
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
    if case["durability"] >= 2 and {x["role"] for x in matched} != {"A", "R"}:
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
    with path.open("w", newline="") as stream:
        writer = csv.DictWriter(
            stream, fieldnames=list(dict.fromkeys(k for row in rows for k in row))
        )
        writer.writeheader()
        writer.writerows(rows)


def verdict(manifest, result, misses, noisy, clipped, durable):
    if not result["budget"] or not result["ceiling"] or misses:
        return "MISS"
    if (
        manifest["status"] != "complete"
        or noisy
        or clipped
        or manifest["contaminated"]
        or manifest.get("source_status")
        or manifest["preset"] != "full"
        or manifest["trials"] < 50
        or not result["funded"]
        or not durable
    ):
        return "INCOMPLETE"
    return "PASS"


def report(path, manifest, rows, commits):
    policy, fee = manifest["policy"], manifest["fee"]
    r, c = map(int, policy.split("/"))
    result = derive(rows)
    measured = [x for x in rows if "pass" in x]
    misses = [x for x in measured if not x["pass"]]
    clipped = sum(x["clipped"] for x in measured)
    noisy = sum(x.get("noise", False) for x in measured)
    decision = verdict(manifest, result, len(misses), noisy, clipped, bool(commits))
    lines = [
        f"## {policy} at {fee:,} credits — {decision}",
        "",
        f"{manifest['preset']} · {manifest['status']} · {len(manifest['cases'])} cases · "
        f"{len(measured)} measured series · {len(misses)} misses · {clipped} clipped · {noisy} noisy · "
        f"unmatched controls 0 · uncommitted sources {bool(manifest['source_status'])} · host contamination {manifest['contaminated']}",
        "",
        f"**T = {result['T']:,} ns** at {result['setter']}. Highest filler processing rate "
        f"{float(result['rate']):.6f} credits/ns at {result['rate_setter']}.",
        f"**Calibrated surcharge = {result['price']:,} credits**. Ceiling ≤19,000,000 "
        f"{result['ceiling']}. Funded at this price or higher within ceiling {result['funded']}.",
        f"Single s {float(result['s']):.5%} (<2.5%), R×s {float(result['s'] * r):.5%} (≤10%), "
        f"C×s {float(result['s'] * c):.5%} (≤25%). Budget {result['budget']}. "
        f"Two local slots before the last paid attempt {c >= r + 1}. Legacy C≥R+2 {c >= r + 2}. "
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
        "| Case | Role | Paid rewinds | Unpaid | Local | Cap | Rewind p95 by position (ns) | Items / control | All-in / control | Suffix / control | Extra / filler | Bare / bare Δ | Gate |",
        "|---|---|---:|---:|---:|---|---|---:|---:|---:|---:|---:|---|",
    ]
    for row in measured:

        def pct(k):
            return f"{row[k]:.3%}" if k in row else "—"

        cell = (
            "clipped"
            if row["clipped"]
            else "diagnostic"
            if row["n"] == 1 or row["role"] in ("R+1", "first", "firstP")
            else "pass"
            if row["pass"]
            else "MISS"
        )
        lines.append(
            f"| {row['case']} | {row['role']} | {row['paid']} | {row['unpaid']} | {row['local']} | "
            f"{row['cap']} | {row['positions']} | {pct('items_ratio')} | {pct('all_ratio')} | "
            f"{pct('suffix_ratio')} | {pct('replay_ratio')} | {pct('negative_ratio')} | {cell} |"
        )
    lines += [
        "",
        "### Saturation cost for observed ordinary blocks",
        "",
        "| Case | Fee | Unpaid delays | Credits per block | Credits per 28,800 blocks |",
        "|---|---:|---:|---:|---:|",
    ]
    for x in measured:
        if x["role"] == "ordinary" and not x["clipped"]:
            for price in (0, result["price"]):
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
    if manifest["status"] != "complete":
        lines.append(
            f"Stopped early after {len(manifest['cases'])}/{manifest['planned']} planned cases including any confirmations. No qualification."
        )
    save_csv(path / "GATE13_V2_SERIES.csv", rows)
    (path / "GATE13_V2_SUMMARY.md").write_text("\n".join(lines))
    return lines
