"""Recheck the non-erase endpoints and compare with the archived paired run."""

import os
from pathlib import Path
from statistics import median

import analyze

ROOT = Path(os.environ.get("UNDO_OUT", "target/undo-optimized"))
BEFORE = Path(os.environ.get("UNDO_BEFORE", "target/undo"))
CASES = [(f, k, n) for f in range(1, 7) for k in ("tiny", "tok") for n in (2, 10)]
PHYSICAL = ("pre", "writes", "rewound", "post", "suffix_w")


def load(root, phase):
    analyze.ROOT = root
    return analyze.analyze(phase)


def equivalent(before, after):
    for key, row in after.items():
        ref = before[key]
        # The first columns hold block fit, costs, markers and Merkle roots.
        fields = list(row)[:list(row).index("peak_rss")] + ["group_fees", *PHYSICAL]
        diff = [q for q in fields if row[q] != ref[q]]
        assert not diff, (key, diff)


def check(before, after):
    expected = {case + (role, 0, journal) for case in CASES
                for role in ("Alose", "Asinglebare", "Awin") for journal in (False, True)}
    assert set(after) == expected
    equivalent(before, after)
    for key, row in after.items():
        if row["role"] == "Awin":
            ctrl = after[key[:3] + ("Asinglebare", 0, True)]
            assert all(row[q] == ctrl[q] for q in PHYSICAL), key
        if row["role"] == "Alose" and row["engine"] == "journal":
            assert row["post"] == row["rewound"][0], key


def summarize(label, data, cases=CASES, journal=True):
    win = [data[case + ("Awin", 0, journal)] for case in cases]
    lose = [data[case + ("Alose", 0, journal)] for case in cases]
    print(label, len(cases))
    for field, rows, limit in (("write_p50", win, 5), ("write_p95", win, 5),
                               ("success_pct", win, 5), ("budget_pct", lose, 2.5)):
        values = [r[field] for r in rows]
        fails = [case for case, v in zip(cases, values)
                 if (v >= limit if field == "budget_pct" else v > limit)]
        print(field, "median %.4f, max %.4f," % (median(values), max(values)),
              len(fails), "failures", fails if journal else "")


def stacks():
    before = {k: v for k, v in load(BEFORE, "main").items()
              if k[:3] in CASES and k[3][0] in "PV"}
    data = load(ROOT, "stacks")
    assert len(data) == 744 and data.keys() == before.keys()
    equivalent(before, data)
    cross = load(ROOT, "isolated-stacks")
    expected = {k for k in data if k[:3] in ((2, "tiny", 2), (5, "tiny", 2), (4, "tiny", 10))
                and k[3] in ("Pwin", "Plose", "Pctrl", "Vwin", "Vlose", "Vctrl")}
    assert cross.keys() == expected
    equivalent(data, cross)
    analyze.save(ROOT / "isolated-stacks.csv", list(cross.values()))
    for key, row in cross.items():
        if key[-1] and key[3].endswith("win"):
            print("B isolated", key, row["write_p50"], row["write_p95"])
    analyze.save(ROOT / "stacks.csv", list(data.values()))
    for label, source in (("before", before), ("after", data)):
        for engine in ("native", "journal"):
            rows = [row for row in source.values() if row["engine"] == engine]
            rewinds = [d for d in rows if d["max_rb_ns"]]
            print(label, engine, "rollback", len(rewinds), "max share",
                  max(d["budget_pct"] for d in rewinds),
                  "failures", sum(d["budget_pct"] >= 2.5 for d in rewinds))
            for role in ("Pwin", "Vwin"):
                wins = [d for d in rows if d["role"] == role]
                print(label, engine, role, len(wins),
                      "p50 median", median(d["write_p50"] for d in wins),
                      "p95 median", median(d["write_p95"] for d in wins),
                      "p95 max", max(d["write_p95"] for d in wins),
                      "failures", sum(d["write_p95"] > 5 for d in wins))
            print("max retained bytes", max(d["post"][1] - d["pre"][1] for d in rewinds))


def main():
    original = load(BEFORE, "endpoints")
    isolated = load(BEFORE, "isolated")
    matched = [case for case in CASES if case + ("Awin", 0, True) in isolated]
    assert len(matched) == 9
    summarize("before", original)
    summarize("before isolated", isolated, matched)
    for phase in ("eligible", "isolated-eligible"):
        data = load(ROOT, phase)
        check(original, data)
        analyze.save(ROOT / (phase + ".csv"), list(data.values()))
        summarize(phase + " native", data, journal=False)
        summarize(phase + " journal", data)
        if phase.startswith("isolated"):
            summarize(phase + " matched", data, matched)
        for f, k, n in CASES:
            lose = data[f, k, n, "Alose", 0, True]
            win = data[f, k, n, "Awin", 0, True]
            retained = lose["post"][1] - lose["pre"][1]
            print(f, k, n, "rollback %.2f us (%.4f%%), items %+.2f%%, retained %d B" %
                  (lose["max_rb_ns"] / 1000, lose["budget_pct"], win["write_p95"], retained))
    stacks()


if __name__ == "__main__":
    main()
