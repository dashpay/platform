"""Build three locked integration tests in an external Platform snapshot."""
import json
import os
import re
import shutil
import subprocess
import time
from hashlib import sha256
from pathlib import Path

from build import GROVE_REV, HERE, ROOT, checkout, ensure_protoc, patched_lockfile

BASE = "25ddc9440154182f43fcfbddb79f9d318535cfe0"
CRATES = {"rocksdb": "0.25.0", "librocksdb-sys": "0.19.0+11.8.1"}
PATCHES = HERE / "diag-patches"


def archive(repo, rev, dest):
    dest.mkdir()
    with subprocess.Popen(["git", "-C", repo, "archive", rev], stdout=subprocess.PIPE) as git:
        subprocess.run(["tar", "-xf", "-", "-C", dest], stdin=git.stdout, check=True)
        if git.wait():
            raise RuntimeError(f"Cannot export {rev}")


def path_config(out, arm, stock, sources, objects, lock):
    deps = out / f"deps-{arm}"
    deps.mkdir()
    grove = out / f"grovedb-{arm}"
    archive(stock, GROVE_REV, deps / "grove")
    for name, subdir in (("rocksdb", "rocksdb"), ("librocksdb-sys", "sys")):
        shutil.copytree(sources[name], deps / subdir)
    for patch in (["reserve", "trace"] if arm == "trace" else ["reserve"]):
        subprocess.run(["git", "apply", "--no-index", PATCHES / f"{patch}.patch"],
                       cwd=deps, check=True)
    (deps / "grove").rename(grove)
    config = ['[patch."https://github.com/dashpay/grovedb"]']
    for line in (HERE / "grove.toml").read_text().splitlines()[1:]:
        name = line.split()[0]
        folder = name.removeprefix("grovedb-") if name in (
            "grovedb-costs", "grovedb-storage", "grovedb-merk", "grovedb-path") else name
        config.append(f'{name} = {{ path = {json.dumps(str(grove / folder))} }}')
    config.append("[patch.crates-io]")
    lock = lock.replace(f'source = "git+{stock.as_uri()}?rev={GROVE_REV}#{GROVE_REV}"\n', "")
    for name, subdir in (("rocksdb", "rocksdb"), ("librocksdb-sys", "sys")):
        config.append(f'{name} = {{ path = {json.dumps(str(deps / subdir))} }}')
        header = f'name = "{name}"\nversion = "{CRATES[name]}"\n'
        lock, changes = re.subn(re.escape(header) + r'source = "registry[^"]+"\nchecksum = "\w+"\n',
                                header, lock)
        if changes != 1:
            raise RuntimeError(f"Unexpected lock entry for {name}")

    # Use exactly the members of the baseline archive, excluding translation
    # units rebuilt by this patch. Never pick up stale objects by globbing.
    members = subprocess.check_output(["ar", "t", objects / "librocksdb.a"], text=True).splitlines()
    retained = []
    rebuild = {"c", "write_batch"} if arm == "trace" else {"c"}
    for member in members:
        if member.startswith("__.SYMDEF"):
            continue
        stem = Path(member).stem.split("-", 1)[-1]
        if stem in rebuild:
            rebuild.remove(stem)
        else:
            path = objects / member
            if not path.is_file():
                raise RuntimeError(f"Missing stock object {path}")
            retained.append(str(path))
    if rebuild:
        raise RuntimeError(f"Missing replacement targets {rebuild}")
    manifest = deps / "objects.txt"
    manifest.write_text("\n".join(retained) + "\n")
    return "\n".join(config) + "\n", lock, {"WB_OBJECTS": str(manifest)}


def build(out):
    grove = checkout(out)
    protoc, version = ensure_protoc(out)
    if not version:
        raise RuntimeError(f"Cannot run {protoc}")
    print(f"Protobuf compiler: {version}", flush=True)
    workspace = out / "platform"
    archive(ROOT, BASE, workspace)
    locked = patched_lockfile((workspace / "Cargo.lock").read_bytes(), grove).decode()
    stock = (HERE / "grove.toml").read_text().replace("@GROVE_URL@", grove.as_uri()).replace(
        "@GROVE_REV@", GROVE_REV)
    sources = {}
    objects = None
    for arm in ("baseline", "reserve", "trace"):
        start = time.monotonic()
        name = f"wb_{arm}"
        config, lock, extra = (stock, locked, {}) if arm == "baseline" else path_config(
            out, arm, grove, sources, objects, locked)
        cfg = out / f"{arm}.toml"
        cfg.write_text(config)
        (workspace / "Cargo.lock").write_text(lock)
        (out / f"{arm}.lock").write_text(lock)
        test = workspace / f"packages/rs-drive-abci/tests/{name}.rs"
        test.write_text(f'include!({json.dumps(str(HERE / "wb_diag.rs"))});\n')
        cmd = ["cargo", "--config", cfg, "rustc", "--release", "--locked", "-p", "drive-abci",
               "--test", name, "--message-format=json", "--", "--check-cfg=cfg(wb_reserve)",
               "--check-cfg=cfg(wb_trace)", "--check-cfg=cfg(wb_diag)", "--cfg", "wb_diag"]
        if arm != "baseline":
            cmd.extend(["--cfg", "wb_reserve"])
        if arm == "trace":
            cmd.extend(["--cfg", "wb_trace"])
        env = dict(os.environ, PROTOC=protoc, CARGO_TARGET_DIR=str(out / "target"), **extra)
        binary = None
        with subprocess.Popen(cmd, cwd=workspace, env=env, stdout=subprocess.PIPE, text=True) as cargo:
            for line in cargo.stdout:
                record = json.loads(line)
                if record["reason"] == "compiler-message":
                    print(record["message"]["rendered"], flush=True)
                if record.get("executable") and record["target"]["name"] == name:
                    binary = record["executable"]
                if arm == "baseline":
                    if record["reason"] == "compiler-artifact":
                        for crate, ver in CRATES.items():
                            if record["package_id"].endswith(f"#{crate}@{ver}"):
                                sources[crate] = Path(record["manifest_path"]).parent
                    if (record["reason"] == "build-script-executed" and
                            record["package_id"].endswith("#librocksdb-sys@" + CRATES["librocksdb-sys"])):
                        objects = Path(record["out_dir"])
            if cargo.wait() or not binary:
                raise RuntimeError(f"Failed to build {name}")
        dest = out / f"bench-{arm}"
        shutil.copy2(binary, dest)
        print(f"{dest.name} {time.monotonic() - start:.1f}s SHA256 {sha256(dest.read_bytes()).hexdigest()}",
              flush=True)


if __name__ == "__main__":
    build(Path(os.environ["UNDO_OUT"]).resolve())
