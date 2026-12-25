"""Publish a merged index only from the tagged commit and preserve recorded release identities."""
import hashlib
import json
import os
import re
import subprocess
import tempfile
from pathlib import Path

from image_lock_bundle import ASSET, load_bundle


def out(*cmd):
    return subprocess.check_output(cmd)


def index_digest(ref, *, allow_missing=False):
    result = subprocess.run(["docker", "buildx", "imagetools", "inspect", "--raw", ref], capture_output=True)
    if result.returncode:
        # Buildx reports missing manifests and authentication or transport errors with the same exit code.
        if allow_missing and result.stderr.decode().strip() in (f"ERROR: {ref}: not found",
                                                                f"ERROR: docker.io/{ref}: not found"):
            return None
        raise RuntimeError(f"Cannot inspect {ref}: {result.stderr.decode().strip()}")
    data = result.stdout
    validate_index(json.loads(data))
    return "sha256:" + hashlib.sha256(data).hexdigest()


def validate_index(index):
    platforms = []
    for desc in index["manifests"]:
        platform = desc["platform"]
        pair = (platform["os"], platform["architecture"])
        if pair == ("unknown", "unknown") and desc.get("annotations", {}).get("vnd.docker.reference.type") == "attestation-manifest":
            continue
        platforms.append(pair)
    if sorted(platforms) != [("linux", "amd64"), ("linux", "arm64")]:
        raise ValueError("Expected exactly two Linux platform manifests")


def publish(env):
    tag, repo = env["RELEASE_TAG"], env["IMAGE_REPO"]
    source = tag.removesuffix("-debug") if env["CARGO_PROFILE"] == "dev" else tag
    if (not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-(?:rc|dev|alpha|beta)\.[0-9]+)?", source)
            or env["GITHUB_REF"] != "refs/tags/" + source):
        raise ValueError("Publishing images requires a release tag ref")
    api = "repos/" + env["GITHUB_REPOSITORY"] + "/"
    def check_ref():
        if out("gh", "api", api + "commits/refs/tags/" + source, "--jq", ".sha").decode().strip() != env["GITHUB_SHA"]:
            raise ValueError("Tag no longer points to the release commit")
    check_ref()
    asset = "image-lock.json"
    release = json.loads(out("gh", "api", api + "releases/tags/" + source))["id"]
    assets = out("gh", "api", "--paginate", api + f"releases/{release}/assets?per_page=100",
                 "--jq", ".[].name").decode().splitlines()
    service = {"drive": "drive_abci", "rs-dapi": "rs_dapi", "dashmate-helper": "dashmate_helper"}.get(repo.split("/")[1])
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        if service and tag == source and (ASSET in assets or asset in assets):
            recorded = ASSET if ASSET in assets else asset
            out("gh", "release", "download", source, "--pattern", recorded, "--dir", tmp)
            lock = (load_bundle(directory / ASSET, source, env["GITHUB_SHA"])[asset]
                    if recorded == ASSET else (directory / asset).read_bytes())
            entry = json.loads(lock)["images"][service]
            ref = repo + ":" + source[1:]
            if entry["ref"] != ref or index_digest(ref) != entry["digest"]:
                raise ValueError("Recorded image differs from registry; refusing to move release tags")
            return entry["digest"]
        children = sorted(p.name for p in Path(env["DIGEST_DIR_PATH"]).iterdir())
        if len(children) != 2 or any(not re.fullmatch("[a-f0-9]{64}", d) for d in children):
            raise ValueError("Expected one digest per platform")
        metadata = directory / "index.json"
        staging = repo + ":build-" + env["GITHUB_RUN_ID"] + "-" + env["GITHUB_RUN_ATTEMPT"] + "-" + env["CARGO_PROFILE"]
        out("docker", "buildx", "imagetools", "create", "--metadata-file", metadata, "-t", staging,
            *(repo + "@sha256:" + d for d in children))
        digest = json.loads(metadata.read_bytes())["containerimage.descriptor"]["digest"]
        selected = repo + "@" + digest
        if not re.fullmatch("sha256:[a-f0-9]{64}", digest) or index_digest(selected) != digest:
            raise ValueError("Merged image digest mismatch")
        tags = json.loads(env["DOCKER_METADATA_OUTPUT_JSON"])["tags"]
        if repo + ":" + tag[1:] not in tags or any(not t.startswith(repo + ":") for t in tags):
            raise ValueError("Unexpected release tags")
        check_ref()
        exact = repo + ":" + tag[1:]
        if index_digest(exact, allow_missing=True) not in (None, digest):
            raise ValueError(f"Existing index differs for {exact}; refusing to move release tags")
        out("docker", "buildx", "imagetools", "create", *(s for t in tags for s in ("-t", t)), selected)
        if index_digest(repo + ":" + tag[1:]) != digest:
            raise ValueError("Published index failed readback")
        return digest


if __name__ == "__main__":
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as outputs:
        print("digest=" + publish(os.environ), file=outputs)
