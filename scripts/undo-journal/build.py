"""Build the release benchmark against the pinned GroveDB checkout."""

import fcntl
import json
import os
import platform
import shutil
import signal
import subprocess
import tempfile
import urllib.request
from pathlib import Path
from hashlib import sha256
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
GROVE_URL = "https://github.com/dashpay/grovedb"
GROVE_REV = "1522d1b40da1f094147b9055d9d3cb2a1cfcbbdb"
BASE_SOURCE = (
    b'source = "git+https://github.com/dashpay/grovedb?tag=v7.0.0'
    b'#5a39eaafe677632273aaac930cfab1712758dd3f"\n'
)
PROTOC_ASSETS = {
    ("Linux", "x86_64"): ("linux-x86_64", "96553041f1a91ea0efee963cb16f462f5985b4d65365f3907414c360044d8065"),
    ("Linux", "aarch64"): ("linux-aarch_64", "6c554de11cea04c56ebf8e45b54434019b1cd85223d4bbd25c282425e306ecc2"),
    ("Darwin", "arm64"): ("osx-aarch_64", "4aeea0a34b0992847b03a8489a8dbedf3746de01109b74cc2ce9b6888a901ed9"),
}


def git(*args, cwd=ROOT):
    return subprocess.check_output(["git", *args], cwd=cwd, text=True).strip()


def checkout(out):
    grove = out / "grovedb"
    if not grove.exists():
        grove.mkdir()
        git("init", "--quiet", cwd=grove)
        git("remote", "add", "origin", GROVE_URL, cwd=grove)
    if Path(git("rev-parse", "--show-toplevel", cwd=grove)).resolve() != grove:
        raise RuntimeError(f"Expected an independent GroveDB checkout in {grove}")
    if git("remote", "get-url", "origin", cwd=grove) != GROVE_URL:
        raise RuntimeError(f"Unexpected GroveDB origin in {grove}")
    if git("status", "--porcelain", "--untracked-files=all", cwd=grove):
        raise RuntimeError(f"GroveDB checkout has local changes in {grove}")
    if subprocess.run(["git", "cat-file", "-e", f"{GROVE_REV}^{{commit}}"],
                      cwd=grove, stderr=subprocess.DEVNULL).returncode:
        fetch = ["git", "fetch", "--depth=1", "origin"]
        if subprocess.run(fetch + [GROVE_REV], cwd=grove).returncode:
            subprocess.run(fetch + ["refs/pull/1105/head"], cwd=grove, check=True)
    git("checkout", "--detach", GROVE_REV, cwd=grove)
    actual = git("rev-parse", "HEAD", cwd=grove)
    if actual != GROVE_REV:
        raise RuntimeError(f"Expected GroveDB {GROVE_REV}, got {actual}")
    print(f"GroveDB {actual}", flush=True)
    return grove


def patched_lockfile(original, grove):
    if BASE_SOURCE not in original:
        raise RuntimeError("Cargo.lock has an unexpected GroveDB source")
    source = f'source = "git+{grove.as_uri()}?rev={GROVE_REV}#{GROVE_REV}"\n'
    patched = original.replace(BASE_SOURCE, source.encode())
    storage = patched.index(b'name = "grovedb-storage"')
    dep = patched.index(b' "integer-encoding",\n', storage)
    return patched[:dep] + b' "indexmap 2.14.2",\n' + patched[dep:]


def protoc_version(binary):
    if not binary:
        return None
    try:
        version = subprocess.check_output([binary, "--version"], stderr=subprocess.DEVNULL,
                                          text=True).strip()
        # Tenderdash's build script parses the last word as a float.
        if float(version.split()[-1]) >= 25:
            return version
    except (OSError, subprocess.CalledProcessError, IndexError, ValueError):
        pass
    return None


def ensure_protoc(out):
    binary = shutil.which(os.environ.get("PROTOC", "protoc"))
    version = protoc_version(binary)
    if version:
        return binary, version
    version = "31.1"
    directory = out / f"protoc-{version}"
    binary = directory / "bin/protoc"
    if not protoc_version(binary):
        host = platform.system(), platform.machine()
        if host not in PROTOC_ASSETS:
            raise RuntimeError("Install protoc 25 or newer or set PROTOC to its path")
        arch, digest = PROTOC_ASSETS[host]
        url = f"https://github.com/protocolbuffers/protobuf/releases/download/v{version}/protoc-{version}-{arch}.zip"
        with tempfile.TemporaryDirectory(dir=out) as work:
            archive = Path(work) / "protoc.zip"
            with urllib.request.urlopen(url, timeout=60) as response, archive.open("wb") as stream:
                shutil.copyfileobj(response, stream)
            if sha256(archive.read_bytes()).hexdigest() != digest:
                raise RuntimeError(f"Checksum mismatch for {url}")
            with ZipFile(archive) as package:
                package.extractall(directory)
            binary.chmod(0o755)
    return str(binary), protoc_version(binary)


def build(out):
    grove = checkout(out)
    protoc, version = ensure_protoc(out)
    if not version:
        raise RuntimeError(f"Could not run protoc at {protoc}")
    print(f"Protobuf compiler: {version}", flush=True)
    config = out / "grove-patch.toml"
    template = (HERE / "grove.toml").read_text()
    config.write_text(template.replace("@GROVE_URL@", grove.as_uri()).replace("@GROVE_REV@", GROVE_REV))
    lock = ROOT / "Cargo.lock"
    test = ROOT / "packages/rs-drive-abci/tests/experiment1.rs"
    include = b'include!("../../../scripts/undo-journal/experiment1.rs");\n'
    # Serialize builds even when they use distinct output directories.
    mutex = Path(git("rev-parse", "--absolute-git-dir")) / "undo-journal-build"
    with mutex.open("a") as guard:
        fcntl.flock(guard, fcntl.LOCK_EX)
        if git("status", "--porcelain", "--", "Cargo.lock"):
            raise RuntimeError("Cargo.lock has local changes")
        original = lock.read_bytes()
        patched = patched_lockfile(original, grove)
        with test.open("xb") as stream:
            stream.write(include)
        try:
            lock.write_bytes(patched)
            cmd = ["cargo", "--config", str(config), "test", "--release", "--locked",
                   "-p", "drive-abci", "--test", "experiment1", "--no-run",
                   "--message-format=json"]
            with subprocess.Popen(cmd, cwd=ROOT, env=dict(os.environ, PROTOC=protoc),
                                  stdout=subprocess.PIPE, text=True) as cargo:
                binary = None
                try:
                    for line in cargo.stdout:
                        record = json.loads(line)
                        if record["reason"] == "compiler-message" and record["message"]["rendered"]:
                            print(record["message"]["rendered"], flush=True)
                        if record.get("executable") and record["target"]["name"] == "experiment1":
                            binary = record["executable"]
                except KeyboardInterrupt:
                    cargo.terminate()
                    raise
                if cargo.wait():
                    raise subprocess.CalledProcessError(cargo.returncode, cmd)
            if binary is None:
                raise RuntimeError("Cargo did not report an experiment1 executable")
            shutil.copy2(binary, out / "bench")
        finally:
            if test.is_file() and test.read_bytes() == include:
                test.unlink()
            if lock.read_bytes() != patched:
                raise RuntimeError("Cargo.lock changed during the locked build; preserving it")
            lock.write_bytes(original)


def interrupted(signum, _frame):
    raise KeyboardInterrupt(f"Received signal {signum}")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    output = (ROOT / os.environ.get("UNDO_OUT", "target/undo")).resolve()
    output.mkdir(parents=True, exist_ok=True)
    build(output)
