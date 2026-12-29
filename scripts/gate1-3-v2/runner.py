"""Serial, randomized, process-isolated PV16 calibration."""

import argparse
import hashlib
import itertools
import json
import math
import os
import platform
import random
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from analyze import derive, read_case, report, save_csv

ROOT = Path(__file__).resolve().parents[2]
LINUX = sys.platform == "linux"
START = time.monotonic()
WARMUPS = 5


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def capture(*cmd):
    try:
        result = subprocess.run(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=25, text=True
        )
        return result.stdout.strip()
    except (OSError, subprocess.TimeoutExpired) as exc:
        return str(exc)


def telemetry(path, cpu, fio):
    commands = [
        ["uname", "-srmv"],
        ["df", "-Pk", str(path)],
        ["rustc", "-Vv"],
        ["cargo", "-V"],
        [os.getenv("PROTOC", "protoc"), "--version"],
        ["git", "status", "--short"],
    ]
    if LINUX:
        commands += [
            ["findmnt", "-T", str(path)],
            ["lsblk", "-o", "NAME,TYPE,PKNAME,ROTA,TRAN,MODEL,MOUNTPOINTS"],
            ["nvme", "list"],
            ["lscpu"],
            ["lscpu", "-e=CPU,CORE,SOCKET,NODE"],
            ["cat", "/proc/meminfo"],
            ["sensors"],
            ["mpstat", "-P", "ALL", "1", "1"],
        ]
    else:
        commands.append(["sysctl", "hw.model", "hw.ncpu", "hw.memsize", "machdep.cpu.brand_string"])
    with (path / "host.txt").open("w") as out:
        for cmd in commands:
            print("$", " ".join(cmd), file=out)
            print(capture(*cmd), file=out)
        print("CPU", cpu, "allocator system", os.getenv("LD_PRELOAD", ""), file=out)
        if LINUX and fio:
            if not shutil.which("fio") or not capture("fio", "--version").startswith("fio-"):
                print("fio unavailable", file=out)
                return
            with tempfile.TemporaryDirectory(dir=path) as folder:
                base = [
                    "fio",
                    "--name=gate13",
                    f"--filename={folder}/fresh",
                    "--size=1G",
                    "--direct=1",
                    "--group_reporting",
                ]
                for options in [
                    ["--rw=write", "--bs=1M", "--end_fsync=1"],
                    [
                        "--rw=randread",
                        "--bs=4k",
                        "--iodepth=1",
                        "--time_based",
                        "--runtime=15",
                        "--readonly",
                    ],
                ]:
                    subprocess.run(
                        base + options,
                        stdout=out,
                        stderr=subprocess.STDOUT,
                        check=True,
                        timeout=120,
                    )


def snapshot(cpu, file):
    if not LINUX:
        return {}
    path = Path(f"/sys/devices/system/cpu/cpu{cpu}")
    stat = next(
        line.split()
        for line in Path("/proc/stat").read_text().splitlines()
        if line.startswith(f"cpu{cpu} ")
    )
    vm = dict(line.split() for line in Path("/proc/vmstat").read_text().splitlines())
    file.write_text(Path("/proc/diskstats").read_text())
    info = dict(
        steal=int(stat[8]),
        swap_in=int(vm["pswpin"]),
        swap_out=int(vm["pswpout"]),
        load=Path("/proc/loadavg").read_text().strip(),
        disk=file.name,
    )
    for field in (
        "cpufreq/scaling_cur_freq",
        "cpufreq/scaling_governor",
        "topology/thread_siblings_list",
        "thermal_throttle/core_throttle_count",
    ):
        if (path / field).is_file():
            info[field] = (path / field).read_text().strip()
    return info


def dirty(before, after):
    return any(
        int(after.get(key, 0)) > int(before.get(key, 0))
        for key in ("steal", "swap_in", "swap_out", "thermal_throttle/core_throttle_count")
    )


def build(out, timeout):
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    if target.is_relative_to(ROOT) or out.is_relative_to(ROOT):
        raise ValueError("use build and output directories outside the source tree")
    lock = (ROOT / "Cargo.lock").read_text()
    for pin in (
        'name = "grovedb"\nversion = "7.1.0"\nsource = "git+https://github.com/dashpay/grovedb?tag=v7.1.0#d9298a9e3055529794ea2b7a79128d819285a497"',
        'name = "rocksdb"\nversion = "0.25.0"\nsource = "registry+',
        'name = "librocksdb-sys"\nversion = "0.19.0+11.8.1"\nsource = "registry+',
    ):
        if pin not in lock:
            raise ValueError(f"unexpected storage dependency, need {pin}")
    cmd = [
        "cargo",
        "build",
        "--locked",
        "--release",
        "-p",
        "drive-abci",
        "--features",
        "gate13-bench",
        "--example",
        "gate13",
    ]
    print("Building optimized driver", out / "build.log")
    with (out / "build.log").open("w") as log:
        subprocess.run(cmd, check=True, stdout=log, stderr=subprocess.STDOUT, timeout=timeout)
    binary = out / "gate13"
    shutil.copy2(target / "release/examples/gate13", binary)
    return dict(
        command=cmd,
        source_status=capture("git", "status", "--short"),
        binary_sha256=digest(binary),
        lock_sha256=digest(ROOT / "Cargo.lock"),
        git=capture("git", "rev-parse", "HEAD"),
        rustc=capture("rustc", "-Vv"),
        flags={
            k: os.getenv(k)
            for k in (
                "RUSTFLAGS",
                "CXXFLAGS",
                "RUST_MIN_STACK",
                "CARGO_BUILD_JOBS",
                "CARGO_TARGET_DIR",
                "LD_PRELOAD",
                "DYLD_INSERT_LIBRARIES",
            )
        },
        allocator="system",
        database="GroveDB 7.1.0 default OptimisticTransactionDB",
        host_sha256=digest(out / "host.txt"),
        platform=platform.platform(),
        warmups=WARMUPS,
    )


def matrix(preset):
    # Each row is a complete process. A late failure also carries the two success pairs.
    # Shorter refusal positions need only the replay arms.
    if preset == "smoke":
        yield 4, "tiny", 10, False, 9, 0, None
        yield 1, "tok", 2, True, 1, 0, None
    elif preset == "pilot":
        yield from [
            (4, "tiny", 10, False, 9, 0, None),
            (4, "tok", 10, True, 9, 0, None),
            (4, "tiny", 10, True, 1, 1, None),
            (4, "tok", 2, False, 0, 0, None),
            (1, "tiny", 10, True, 9, 0, None),
            (1, "tok", 1, False, None, 0, None),
            (5, "hist", 5, False, 4, 0, None),
            (6, "tiny", 10, False, 9, 0, None),
            (6, "tok", 2, True, 1, 0, None),
            (1, "hist", 5, True, 0, 0, None),
        ]
    else:
        for f, k, n, split, prior in itertools.product(
            range(1, 7),
            ("tiny", "tok", "hist", "price_upd"),
            range(1, 11),
            (False, True),
            (0, 1, 10),
        ):
            for fail in [None] if n == 1 else sorted({0, 1, n - 1}):
                yield f, k, n, split, fail, prior, None
        # Legal short prefixes around observed allocator-sensitive regions.
        for f, k, split in itertools.product((1, 4, 6), ("tiny", "tok"), (False, True)):
            for prefix in {1: (49, 50, 51, 85, 86, 87), 4: (1, 2, 3), 6: (3, 4, 5)}[f]:
                yield f, k, 10, split, 9, 0, prefix


def case_for(cell, trials, seed, durability, run):
    f, k, n, split, fail, prior, prefix = cell
    name = f"F{f}-{k}{n}-{'split' if split else 'legacy'}-i{fail}-p{prior}-x{prefix}-{run}"
    return dict(
        name=name,
        f=f,
        workload=k,
        n=n,
        split=split,
        fail=fail,
        prior=prior,
        prefix=prefix,
        success=fail is None or fail == n - 1,
        durability=durability,
        trials=trials,
        seed=seed,
    )


def command(binary, cpu, case, policy, fee):
    r, c = policy.split("/")
    cmd = ["taskset", "-c", str(cpu)] if LINUX else []
    cmd += [str(binary), "--r", r, "--c", c, "--fee", str(fee)]
    for key in ("n", "f", "workload", "trials", "seed", "durability", "prior", "fail", "prefix"):
        if case[key] is not None:
            cmd += ["--" + key, str(case[key])]
    return cmd + ["--" + flag for flag in ("split", "success") if case[flag]]


def write(path, data):
    temp = path.with_suffix(".tmp")
    temp.write_text(json.dumps(data, indent=2) + "\n")
    temp.replace(path)


def critical(cell, rows):
    if cell[-1] is not None or (
        cell[0] in (4, 6) and cell[2] in (2, 10) and cell[4] == cell[2] - 1
    ):
        return True
    return any(
        not x["pass"]
        or x["s"] >= 0.02
        or x.get("replay_ratio", 0) >= 0.09
        or x.get("all_ratio", 0) >= 1.04
        or x.get("items_ratio", 0) >= 1.04
        or x.get("suffix_ratio", 0) >= 1.015
        for x in rows
        if "pass" in x
    )


def run_policy(args, policy, base, deadline):
    out = args.out_dir / (policy.replace("/", "-") + f"-fee{args.rewind_fee}")
    out.mkdir()
    trials = args.trials or dict(smoke=5, pilot=30, full=50)[args.preset]
    rng = random.Random(args.seed)
    cells = list(matrix(args.preset))
    rng.shuffle(cells)
    queue = [(cell, "base", trials) for cell in cells]
    manifest = dict(
        **base,
        policy=policy,
        fee=args.rewind_fee,
        preset=args.preset,
        cpu=args.pin_cpu,
        trials=trials,
        seed=args.seed,
        planned=len(cells),
        cases=[],
        status="running",
        contaminated=False,
        full_trials=len(list(matrix("full"))) * (50 + WARMUPS),
    )
    rows, commits = [], []
    previous_misses = set()
    write(out / "manifest.json", manifest)
    for i, (cell, run, count) in enumerate(queue):
        if time.monotonic() >= deadline:
            manifest["status"] = "pilot deadline"
            break
        durability = 0
        if cell[4] == cell[2] - 1 and run == "base" and cell[-1] is None and cell[5] == 0:
            durability = {"smoke": 2, "pilot": 5, "full": 20}[args.preset]
        case = case_for(cell, count, rng.getrandbits(63), durability, run)
        print(f"{policy} {i + 1}/{len(queue)}", case["name"], flush=True)
        raw = out / (case["name"] + ".jsonl")
        cmd = command(args.out_dir / "gate13", args.pin_cpu, case, policy, args.rewind_fee)
        case.update(
            command=cmd, before=snapshot(args.pin_cpu, raw.with_suffix(".before.diskstats"))
        )
        manifest["active"] = case
        write(out / "active.json", case)
        start = time.monotonic()
        try:
            with raw.open("x") as output, raw.with_suffix(".log").open("x") as log:
                subprocess.run(
                    cmd,
                    stdout=output,
                    stderr=log,
                    check=True,
                    timeout=max(1, deadline - time.monotonic()) if deadline != math.inf else None,
                    env=dict(os.environ, TMPDIR=str(out), RAYON_NUM_THREADS="1"),
                )
            case.update(
                after=snapshot(args.pin_cpu, raw.with_suffix(".after.diskstats")),
                seconds=time.monotonic() - start,
                sha256=digest(raw),
            )
            case["contaminated"] = dirty(case["before"], case["after"])
            manifest["contaminated"] |= case["contaminated"]
            data, durable = read_case(raw, case, policy, args.rewind_fee)
        except subprocess.TimeoutExpired:
            manifest["status"] = "pilot deadline"
            break
        except Exception:
            manifest["status"] = "failed"
            write(out / "manifest.json", manifest)
            raise
        manifest["cases"].append(manifest.pop("active"))
        rows.extend(data)
        commits.extend(durable)
        # A single tail event cannot terminate a pilot. Repeat an isolated
        # duration or price failure under a fresh seed before stopping this policy.
        if (
            args.preset == "pilot"
            and not case["contaminated"]
            and any(x["positions"] for x in data)
        ):
            result = derive(data)
            misses = {key for key in ("budget", "ceiling") if not result[key]}
            if run == "base" and misses:
                previous_misses = misses
                queue.insert(i + 1, (cell, "confirm", count))
            elif run == "confirm" and previous_misses & misses:
                manifest["status"] = "confirmed miss on " + ", ".join(
                    sorted(previous_misses & misses)
                )
                break
        if args.preset == "full" and run == "base" and critical(cell, data):
            queue.extend([(cell, "repeat1", 100), (cell, "repeat2", 100)])
        if args.preset != "full" or i % 25 == 0:
            write(out / "manifest.json", manifest)
    else:
        manifest["status"] = "complete"
    write(out / "manifest.json", manifest)
    if "active" not in manifest:
        (out / "active.json").unlink(missing_ok=True)
    if not rows:
        return [f"## {policy} incomplete, no finished cases", ""], []
    return report(out, manifest, rows, commits), rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--preset", choices=("smoke", "pilot", "full"), default="smoke")
    parser.add_argument("--out-dir", required=True, type=Path)
    parser.add_argument("--policies", "--policy", default="4/8,4/5,7/8")
    parser.add_argument("--rewind-fee", type=int, default=0)
    parser.add_argument("--seed", type=int, default=1302)
    parser.add_argument("--trials", type=int)
    parser.add_argument("--pin-cpu", type=int)
    parser.add_argument("--check-host", action="store_true")
    parser.add_argument("--fio", action="store_true")
    args = parser.parse_args()
    if LINUX:
        allowed = os.sched_getaffinity(0)
        if args.pin_cpu is None:
            args.pin_cpu = min(allowed)
        if args.pin_cpu not in allowed:
            parser.error("CPU outside allowed affinity")
    elif args.preset != "smoke":
        parser.error("pilot and full require Linux")
    if (args.trials is not None and args.trials < 1) or args.rewind_fee < 0:
        parser.error("invalid trials or fee")
    policies = args.policies.split(",")
    for value in policies:
        r, c = map(int, value.split("/"))
        if not 0 < r < c <= 65535 or value != f"{r}/{c}" or policies.count(value) != 1:
            parser.error("provide distinct R/C values with 0 < R < C")
    policies.sort(key=lambda p: p != "4/8")
    out = args.out_dir = args.out_dir.expanduser().resolve()
    if out.is_relative_to(ROOT):
        parser.error("output must be outside the checkout")
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output directory must be empty")
    telemetry(out, args.pin_cpu, args.fio or args.check_host)
    if args.check_host:
        return
    deadline = START + 4 * 3600 - 30 if args.preset == "pilot" else math.inf
    base = build(out, deadline - time.monotonic() if args.preset == "pilot" else None)
    summary = [
        "# PV16 executor calibration",
        "",
        "Only isolated per-policy, per-fee results follow. Smoke and pilot are diagnostic.",
        f"{len(list(matrix('pilot')))} pilot cases and {len(list(matrix('full')))} full base cases per policy.",
        "",
    ]
    all_rows = []
    for policy in policies:
        lines, rows = run_policy(args, policy, base, deadline)
        summary.extend(lines)
        all_rows.extend(rows)
        (out / "GATE13_V2_SUMMARY.md").write_text("\n".join(summary))
        save_csv(out / "GATE13_V2_SERIES.csv", all_rows)
        write(
            out / "manifest.json",
            dict(
                **base,
                policies=policies,
                preset=args.preset,
                fee=args.rewind_fee,
                manifests=sorted(str(p.relative_to(out)) for p in out.glob("*/manifest.json")),
            ),
        )
    print(out / "GATE13_V2_SUMMARY.md")


if __name__ == "__main__":
    main()
