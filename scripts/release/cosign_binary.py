"""Locate or install the pinned Cosign binary the finalizer uses to attach and verify release image signatures."""
import hashlib
import platform
import shutil
import subprocess
import sys
from pathlib import Path

VERSION = "v2.6.6"
CHECKSUMS = {
    "cosign-linux-amd64": "5fa3aa8eb78b8bdb29f129ee080a7581b411fa2240e270174f8b0ce18ef78905",
}


def locate(directory):
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise ValueError("The pinned Cosign attaches and verifies image signatures on a Linux amd64 runner only")
    name = "cosign-linux-amd64"
    known = CHECKSUMS[name]
    local = shutil.which("cosign")
    if local and hashlib.sha256(Path(local).read_bytes()).hexdigest() == known:
        return local
    target = directory / name
    subprocess.run(["gh", "release", "download", VERSION, "--repo", "sigstore/cosign", "--pattern", name,
                    "--output", target], check=True)
    if hashlib.sha256(target.read_bytes()).hexdigest() != known:
        raise ValueError("Cosign binary checksum mismatch")
    target.chmod(0o700)
    return target.resolve()


if __name__ == "__main__":
    print(locate(Path(sys.argv[1])))
