"""Summarize the paired runs and check controls, costs, fit and rollback data."""

import csv
import json
import math
import os
import statistics
from collections import defaultdict
from pathlib import Path

ROOT = Path(os.environ.get("UNDO_OUT", "target/undo"))
CONTROLS = {"Awin": "Asinglebare", "Vwin": "Vctrl", "Pwin": "Pctrl",
            "Vrep": "Vrepbare", "Vrepplus": "Vrepplusbare",
            "Prepord": "Prepbare", "Prepfull": "Prepbare"}
SAME = ("start", "end", "group_fees", "prefix", "suffix", "group", "early",
        "total", "next", "groups", "target", "proc", "storage", "fit", "paid",
        "internals", "delayed", "outer", "nonce_dirty", "marks_before")
LIMIT = 2097152 - 11 - 726 - 132 - 260
GAS = 57631392000


def p95(values):
    return sorted(values)[math.ceil(0.95 * len(values)) - 1]


def read(file, count=False, trials=35, warmups=5):
    result = defaultdict(list)
    text = file.read_text()
    assert "test result: ok. 1 passed; 0 failed; 0 ignored" in text, file
    for line in text.splitlines():
        if "RB {" not in line:
            continue
        row = json.loads(line.split("RB ")[1])
        key = (row["f"], row["k"], row["n"], row["role"], row["prior"])
        for j in ([False, True] if row["role"].endswith("bare") else [row["journal"]]):
            result[key + (j,)].append(row)
    for key, rows in result.items():
        assert [x["trial"] for x in rows] == list(range(1 if count else trials)), key
        if not count:
            result[key] = rows[warmups:]
    return result


def check(key, rows, raw, counter=None):
    f, k, n, role, prior, journal = key
    a = rows[0]
    counterpart = raw.get(key[:-1] + (not journal,), [])[:1]
    for b in rows + counterpart + ([counter] if counter else []):
        assert all(a[q] == b[q] for q in SAME), (key, [q for q in SAME if a[q] != b[q]])
    assert a["group"]["items"] == n and a["group"]["bytes"] <= 65535
    if k == "cost" and n >= 2:
        assert a["group"]["bytes"] > 65515
    assert f or not a["prefix"]["items"]
    if f == 1:
        assert (a["prefix"]["bytes"], a["prefix"]["items"]) == (65536, 100)
    if f == 4:
        assert a["prefix"]["bytes"] == 65535 * a["prefix"]["items"]
    if f == 5:
        assert a["prefix"]["items"] == 10 * a["prefix"]["wire"]
    for q in ("bytes", "gas", "wire", "items"):
        assert a["total"][q] == (sum(a[s][q] for s in ("prefix", "early", "suffix"))
                                 + a["groups"] * a["group"][q])
    if role != "Xstress":
        assert a["total"]["bytes"] <= LIMIT and a["total"]["gas"] <= GAS
        assert a["groups"] == min(a["target"], a["fit"])
        if f >= 2:
            size = a["total"]["bytes"] + 65536 * role.endswith("lose")
            gas = a["total"]["gas"] + 4457446400 * role.endswith("lose")
            assert size <= LIMIT and gas <= GAS
            assert (size + a["next"]["bytes"] > LIMIT or gas + a["next"]["gas"] > GAS
                    or (f == 2 and a["prefix"]["bytes"] + a["next"]["bytes"] > 524288)), key
    if role.endswith("bare"):
        assert not (a["marks_before"] or a["marks_after"] or a["loop_ns"] or a["set_ns"])
    if role.endswith("lose") or role in ("Xstress", "Prepfull"):
        assert a["start"] == a["end"]
    if role in ("Plose", "Prepfull"):
        assert a["nonce_dirty"] and a["outer"] == 1 and a["internals"] == a["groups"] - 1
    if role in ("Vrep", "Vrepplus", "Prepord"):
        assert a["paid"] + a["delayed"] == a["groups"]
    if journal:
        assert a["marks_after"] == a["marks_before"] + 100 * (role in ("Pwin", "Pctrl")), key
    if role in CONTROLS:
        ctrl = raw[f, k, n, CONTROLS[role], prior, journal][0]
        assert all(a[q] == ctrl[q] for q in ("start", "prefix", "group", "total", "early"))
        if role.endswith("win"):
            assert (a["end"], a["group_fees"]) == (ctrl["end"], ctrl["group_fees"])
            assert a["start"] != a["end"] and a["suffix"]["items"] == 100
    assert all(x.get("pre", [0, 0]) == [0, 0] and x["rmax"] >= x["rf"] > 0 for x in rows)
    if counter:
        assert not any([counter["block_ns"], counter["hi"], counter["rmax"], counter["after_ns"],
                        counter["outer_ns"], *counter["rb_ns"], *counter["items_ns"]])
        assert counter["marks_after"] == a["marks_after"]
        for i, rewound in enumerate(counter["rewound"]):
            written = counter["writes"][i]
            assert all((rewound[q] > written[q] if journal else rewound[q] < written[q])
                       for q in (0, 1)), key
        if not journal and not prior and (role.endswith("lose") or role in ("Prepfull", "Xstress")):
            assert counter["post"] == counter["pre"]


def total(row, *fields):
    return sum(sum(row[q]) if isinstance(row[q], list) else row[q] for q in fields)


def measure(key, rows, raw, counter=None):
    f, k, n, role, prior, journal = key
    a = rows[0]
    d = dict(f=f, k=k, n=n, role=role, prior=prior, engine="journal" if journal else "native")
    for q in ("prefix", "group", "early", "suffix", "total"):
        d.update({f"{q}_{field}": value for field, value in a[q].items()})
    for q in ("fit", "target", "groups", "paid", "delayed", "outer", "internals", "marks_before",
              "marks_after", "proc", "storage", "start", "end"):
        d[q] = a[q]
    d["peak_rss"] = max(r["hi"] for r in rows)
    d["group_fees"] = a["group_fees"]
    if "pre" not in a:
        d["prefix_rss_bytes"] = max(r["rf"] for r in rows)
        d["sampled_trial_rss_bytes"] = max(r["rmax"] for r in rows)
    for q in ("block_ns", "items_ns", "set_ns", "loop_ns", "close_ns",
              "rb_ns", "outer_ns", "after_ns", "success_ns"):
        fields = ("loop_ns", "set_ns", "items_ns", "close_ns") if q == "success_ns" else (q,)
        vals = [total(r, *fields) for r in rows]
        for stat, fn in (("p50", statistics.median), ("p95", p95)):
            d[q+"_"+stat] = fn(vals)
    d["positions"] = [p95([r["rb_ns"][i] for r in rows]) for i in range(len(a["rb_ns"]))]
    d["max_rb_ns"] = max([d["outer_ns_p95"]] + d["positions"])
    d["budget_pct"] = 100*d["max_rb_ns"]/d["block_ns_p95"] if f and role != "Xstress" else None
    d["write_p50"] = d["write_p95"] = d["suffix_pct"] = d["success_pct"] = d["replay_pct"] = None
    if role in CONTROLS:
        ctrl = raw[f, k, n, CONTROLS[role], prior, journal]
        if role.endswith("win"):
            for stat, fn in (("p50", statistics.median), ("p95", p95)):
                d["write_"+stat] = 100*(d["items_ns_"+stat]/fn([total(r, "items_ns") for r in ctrl])-1)
            d["suffix_pct"] = 100*(d["after_ns_p95"]/p95([r["after_ns"] for r in ctrl])-1)
            d["success_pct"] = 100*(d["success_ns_p95"]/p95([
                total(r, "loop_ns", "set_ns", "items_ns", "close_ns") for r in ctrl])-1)
        else:
            extra = [total(r, "loop_ns", "set_ns", "items_ns", "rb_ns", "outer_ns", "close_ns")
                     - total(c, "items_ns") for r, c in zip(rows, ctrl)]
            d["replay_pct"] = 100*p95(extra)/d["block_ns_p95"]
    if counter:
        for q in ("pre", "writes", "rewound", "post", "suffix_w"):
            d[q] = counter[q]
    return d


def analyze(phase, counts=True):
    result = {}
    for file in sorted((ROOT/phase).glob("*.log")):
        data = read(file)
        if counts:
            directory = "count" if phase == "main" else phase+"-count"
            observed = read(ROOT/directory/file.name, True)
            assert data.keys() == observed.keys()
        for key, rows in data.items():
            c = observed[key][0] if counts else None
            check(key, rows, data, c)
            assert key not in result
            result[key] = measure(key, rows, data, c)
    return result


def save(out, rows):
    with out.open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=rows[0])
        writer.writeheader()
        writer.writerows(rows)


def gates(data, engine, cap):
    cases = [d for d in data.values() if d["engine"] == engine and d["f"]
             and d["role"] != "Xstress" and d["n"] <= cap]
    worst = max(cases, key=lambda d: d["budget_pct"])
    peak = max(cases, key=lambda d: d["max_rb_ns"])
    rate = max(d["proc"]/d["block_ns_p95"] for d in cases)
    rho = worst["budget_pct"]
    r = min(16, int(10/rho))
    c = int(25/rho)
    fee = peak["max_rb_ns"] * rate
    step = 10**max(0, len(str(math.ceil(fee)))-2)
    result = dict(engine=engine, cap=cap, budget_pct=rho, R=r, C_bound=c,
                  C=c if c >= r+2 else None, fee=math.ceil(fee/step)*step,
                  peak_ms=peak["max_rb_ns"]/1e6,
                  worst="/".join(str(worst[q]) for q in ("f","k","n","role","prior")))
    for role in ("Vrep","Vrepplus","Prepord","Prepfull"):
        result[role] = max(d["replay_pct"] for d in cases if d["role"] == role)
    for q in ("write_p95", "suffix_pct", "success_pct"):
        result[q] = max(d[q] for d in cases if d[q] is not None and d["n"] >= 2)
    scales = []
    for d in cases:
        if d["n"] < 2 or not d["positions"]:
            continue
        ref = data[d["f"], d["k"], 1, d["role"], d["prior"], engine == "journal"]
        scales.extend(x/y for x, y in zip(d["positions"], ref["positions"]))
        if d["outer"]:
            scales.append(d["outer_ns_p95"]/ref["outer_ns_p95"])
    result["ratio_to_one"] = max(scales)
    return result


if __name__ == "__main__":
    data = analyze("main")
    extra = analyze("isolated")
    endpoints = analyze("endpoints")
    assert len(endpoints) == 36 * 6
    save(ROOT/"endpoints.csv", list(endpoints.values()))
    assert len(data) == 2*3480 and len(extra) == 2*(38+36)
    for engine in ("native", "journal"):
        for family, length in (("A",630),("X",60),("B",1530),("rep",1260)):
            subset = [row for row in data.values() if row["engine"] == engine and (
                "rep" if "rep" in row["role"] else "B" if row["role"][0] in "PV" else row["role"][0]
            ) == family]
            assert len(subset) == length
    save(ROOT/"paired.csv", list(data.values()))
    save(ROOT/"isolated.csv", list(extra.values()))
    bounds = [gates(data, e, n) for e in ("native", "journal") for n in range(2,11)]
    save(ROOT/"gates.csv", bounds)
    print("Verified", len(data), len(extra), "including shared controls")
    print(bounds[0], bounds[8], bounds[9], bounds[-1], sep="\n")
