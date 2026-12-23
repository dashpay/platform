#!/usr/bin/env python3
"""Keep the post-quantum and P-384 primitives behind dashcore-crypto.

Platform's signature schemes from protocol version 16 on (ML-DSA, SLH-DSA,
ML-KEM, ECDSA P-384) come from dashcore-crypto, the crypto crate of
dashpay/rust-dashcore, so wallets and nodes run one implementation of each.
Which signatures verify is consensus: a second copy of a scheme next to the
library, at another version or called another way, could make two nodes
disagree. This check fails when any crate in the dependency graph, a Platform
crate or a third-party one, depends on one of the primitive crates directly,
except dashcore-crypto itself. It is cargo-deny's `bans` with `wrappers`,
without adding cargo-deny to CI.

On failure: call the scheme through dashcore_crypto (dpp's util modules wrap
it for Platform). If a third-party crate needs one of these crates for a use
unrelated to Platform's signatures, add it to ALLOWED with the reason.
"""

import json
import subprocess
import sys

# The crates whose schemes Platform takes from dashcore-crypto only.
PRIMITIVES = {"ml-dsa", "ml-kem", "slh-dsa", "p384"}

# The crates allowed to depend on them directly.
WRAPPERS = {"dashcore-crypto"}

# (dependent, primitive) pairs allowed for now, each with its reason. The check fails once a
# pair is no longer in the graph, so an allowance is removed with what it was for.
ALLOWED = {}


def violations(metadata):
    """Return the sorted (dependent, primitive) pairs the rule refuses.

    `metadata` is the output of `cargo metadata --format-version 1` with its
    `resolve` graph, which holds every target platform and dependency kind.
    """
    names = {package["id"]: package["name"] for package in metadata["packages"]}
    found = set()
    for node in metadata["resolve"]["nodes"]:
        dependent = names[node["id"]]
        if dependent in WRAPPERS:
            continue
        for dep in node["deps"]:
            primitive = names[dep["pkg"]]
            if primitive in PRIMITIVES and (dependent, primitive) not in ALLOWED:
                found.add((dependent, primitive))
    return sorted(found)


def stale_allowances(metadata):
    """Return the ALLOWED pairs the graph no longer has, so they get removed."""
    names = {package["id"]: package["name"] for package in metadata["packages"]}
    present = {
        (names[node["id"]], names[dep["pkg"]])
        for node in metadata["resolve"]["nodes"]
        for dep in node["deps"]
    }
    return sorted(pair for pair in ALLOWED if pair not in present)


def duplicated_wrappers(metadata):
    """Return the sorted package ids of each wrapper the graph holds more than once.

    Two revisions of dashcore-crypto would let a wallet and a node verify with
    different code while each passes the rule above, so the graph may hold one.
    """
    resolved = {node["id"] for node in metadata["resolve"]["nodes"]}
    by_name = {}
    for package in metadata["packages"]:
        if package["name"] in WRAPPERS and package["id"] in resolved:
            by_name.setdefault(package["name"], []).append(package["id"])
    return sorted(id for ids in by_name.values() if len(ids) > 1 for id in ids)


def main() -> int:
    # Every feature on, so a dependency only an optional feature enables is in the graph too.
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--all-features"]
        )
    )
    found = violations(metadata)
    stale = stale_allowances(metadata)
    duplicated = duplicated_wrappers(metadata)
    for dependent, primitive in found:
        print(
            f"{dependent} depends on {primitive} directly: call it through "
            f"dashcore-crypto (see .github/scripts/check-crypto-wrappers.py)"
        )
    for dependent, primitive in stale:
        print(
            f"ALLOWED lists {dependent} -> {primitive}, which the graph no longer has: "
            f"remove it from .github/scripts/check-crypto-wrappers.py"
        )
    for package_id in duplicated:
        print(
            f"{package_id} is one of several revisions of a wrapper in the graph: "
            f"every crate must use the same dashcore-crypto"
        )
    if found or stale or duplicated:
        return 1
    print(f"Only {sorted(WRAPPERS)} depends on {sorted(PRIMITIVES)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
