"""Locate or install the pinned Cosign binary used to sign or attach release images."""
import hashlib
import platform
import shutil
import subprocess
import sys
from pathlib import Path

VERSION = "v2.6.6"
CHECKSUMS = {
    "cosign-linux-amd64": "5fa3aa8eb78b8bdb29f129ee080a7581b411fa2240e270174f8b0ce18ef78905",
    "cosign-linux-pivkey-pkcs11key-amd64": "e699ac9b94d3166fc00fda5b2c11551feac8f37454a97beb6fadfb7208bb00b5",
    "cosign-linux-pivkey-pkcs11key-arm64": "f5a6a6b60f75a49103a84a86616ec73a63f64c7f76a84560f140daef30ac813b",
}


def locate(directory, sign):
    arch = {"aarch64": "arm64", "arm64": "arm64", "x86_64": "amd64"}[platform.machine()]
    if platform.system() != "Linux":
        raise ValueError("Use a Linux signing host with the pinned PIV-enabled Cosign distribution")
    name = "cosign-linux-" + ("pivkey-pkcs11key-" if sign else "") + arch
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
    print(locate(Path(sys.argv[1]), sys.argv[2] == "sign"))
