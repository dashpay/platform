"""Compare both Core images with binaries from the authenticated release tarballs."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parent
ARCHES = {"amd64": "x86_64", "arm64": "aarch64"}
REPOSITORY = "dashpay/dashd"


def output(*args):
    return subprocess.check_output(args, timeout=600)


def authenticate(manifest, directory, rings=None):
    plaintext = directory / "authenticated-sums"
    rings = rings or [ROOT / "core-keys" / (name + ".gpg") for name in ("pasta", "knst")]
    result = subprocess.run(
        ["gpgv", "--homedir", directory, *(x for ring in rings for x in ("--keyring", ring)),
         "--status-fd", "1", "--output", plaintext, "--", manifest],
        capture_output=True, timeout=30, check=False,
    )
    statuses = result.stdout.decode("ascii", errors="replace").splitlines()
    if (sum(line.startswith("[GNUPG:] PLAINTEXT ") for line in statuses) != 1 or
            not any(line.startswith("[GNUPG:] VALIDSIG ") for line in statuses) or
            not any(line.startswith("[GNUPG:] GOODSIG ") for line in statuses) or
            any(re.match(r"\[GNUPG:\] (?:BADSIG|EXPSIG|EXPKEYSIG|REVKEYSIG|NODATA|FAILURE)\b", line)
                for line in statuses) or
            (result.returncode and not any(line.startswith("[GNUPG:] NO_PUBKEY ") for line in statuses))):
        raise ValueError("Unauthenticated Core checksum manifest")
    return plaintext.read_text(encoding="ascii")


def check_tarball(archive, checksums, version, image_binary):
    names = [match[1] for line in checksums.splitlines()
             if (match := re.fullmatch(r"([a-f0-9]{64})  " + re.escape(archive.name), line))]
    with archive.open("rb") as stream:
        if names != [hashlib.file_digest(stream, "sha256").hexdigest()]:
            raise ValueError("Core tarball differs from authenticated manifest")
    with tarfile.open(archive, "r:gz") as tar:
        for name in ("dashd", "dash-cli"):
            members = [m for m in tar if m.name == f"dashcore-{version}/bin/{name}"]
            if len(members) != 1 or not members[0].isfile():
                raise ValueError(f"Missing or ambiguous release binary {name}")
            with tar.extractfile(members[0]) as stream:
                if hashlib.file_digest(stream, "sha256").digest() != image_binary(name):
                    raise ValueError(f"Image binary differs from Core release: {name}")


def architectures(index):
    images = {}
    for item in index["manifests"]:
        platform = item["platform"]
        if (platform["os"], platform["architecture"]) == ("unknown", "unknown") and (
            item.get("annotations", {}).get("vnd.docker.reference.type") == "attestation-manifest"
        ):
            continue
        arch = platform["architecture"]
        if platform["os"] != "linux" or arch not in ARCHES or arch in images:
            raise ValueError("Unexpected Core platform")
        if not re.fullmatch(r"sha256:[0-9a-f]{64}", item["digest"]):
            raise ValueError("Invalid Core platform digest")
        images[arch] = item["digest"]
    if images.keys() != ARCHES.keys():
        raise ValueError("Incomplete Core index")
    return images


def check(version, digest):
    if not re.fullmatch(r"(0|[1-9]\d{0,8})(\.(0|[1-9]\d{0,8})){2}", version):
        raise ValueError("Invalid Core final version")
    raw = output("docker", "buildx", "imagetools", "inspect", "--raw", f"{REPOSITORY}:{version}")
    if digest != "sha256:" + hashlib.sha256(raw).hexdigest():
        raise ValueError("Core tag and digest disagree")
    with tempfile.TemporaryDirectory() as temp:
        directory = Path(temp)
        def download(name):
            output("gh", "release", "download", "v" + version, "--repo", "dashpay/dash",
                   "--pattern", name, "--dir", directory)
            return directory / name
        sums = authenticate(download("SHA256SUMS.asc"), directory)
        for arch, child in architectures(json.loads(raw)).items():
            archive = download(f"dashcore-{version}-{ARCHES[arch]}-linux-gnu.tar.gz")
            ref = REPOSITORY + "@" + child
            output("docker", "pull", "--platform", "linux/" + arch, ref)
            config = json.loads(output("docker", "image", "inspect", ref))[0]["Config"]
            if config["Entrypoint"] != ["/docker-entrypoint.sh"] or any(
                value.split("=")[0] in ("LD_PRELOAD", "LD_LIBRARY_PATH") for value in config["Env"]
            ):
                raise ValueError("Unexpected Core image configuration")
            container = output("docker", "create", "--platform", "linux/" + arch, ref).decode().strip()
            try:
                def image_binary(name):
                    target = directory / (arch + "-" + name)
                    output("docker", "cp", f"{container}:/usr/local/bin/{name}", target)
                    if target.is_symlink() or not target.is_file():
                        raise ValueError("Expected regular image binary")
                    with target.open("rb") as stream:
                        return hashlib.file_digest(stream, "sha256").digest()
                check_tarball(archive, sums, version, image_binary)
            finally:
                output("docker", "rm", "-v", container)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("digest")
    args = parser.parse_args()
    check(args.version, args.digest)
