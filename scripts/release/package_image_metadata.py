"""Read bounded image metadata from a Debian package without executing or extracting its contents."""
import re
import subprocess
import sys
import tarfile
from pathlib import Path


def extract(deb, dest):
    prefix = "usr/lib/dashmate/"
    seen = set()
    with subprocess.Popen(["dpkg-deb", "--fsys-tarfile", deb], stdout=subprocess.PIPE) as proc:
        with tarfile.open(fileobj=proc.stdout, mode="r|") as archive:
            for member in archive:
                name = member.name.removeprefix("./").removeprefix(prefix)
                if member.name.removeprefix("./") != prefix + name:
                    continue
                if name != "image-lock.json" and not re.fullmatch(r"image-signatures/dashpay/dashd/[a-f0-9]{64}\.(payload|cosig)", name):
                    continue
                if name in seen or not member.isreg() or not 0 < member.size <= 16384 or len(seen) >= 3:
                    raise ValueError("Invalid image metadata in package")
                seen.add(name)
                file = dest / name
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(archive.extractfile(member).read())
        while proc.stdout.read(65536):
            pass
        if proc.wait() or len(seen) != 3 or "image-lock.json" not in seen:
            raise ValueError("Incomplete image metadata in package")
    return seen


if __name__ == "__main__":
    extract(Path(sys.argv[1]), Path(sys.argv[2]))
