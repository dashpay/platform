#!/usr/bin/env python3
"""Copies Tenderdash's protobuf files here without their Go options.

Usage: update.py TENDERDASH-CHECKOUT
The checkout must be the version the crate implements, v3.0.0-dev.1.
"""
import pathlib
import re
import sys

source = pathlib.Path(sys.argv[1]) / "proto"
target = pathlib.Path(__file__).parent
FILES = """abci/types blocksync/types consensus/types consensus/wal crypto/keys crypto/proof
libs/bits/types mempool/types p2p/conn p2p/pex p2p/types state/types statesync/types types/block
types/canonical types/dash types/events types/evidence types/params types/types types/validator
version/types""".split()

for name in FILES:
    text = (source / "tendermint" / f"{name}.proto").read_text()
    text = text.replace('import "gogoproto/gogo.proto";\n', "")
    text = re.sub(r"^\s*option \(gogoproto\.[^;]*;\n", "", text, flags=re.M)
    text = re.sub(r"^option go_package[^;]*;\n", "", text, flags=re.M)
    text = re.sub(r"\s*\[\s*\((?:gogoproto|[^\]])*\]", "", text)
    if "(gogoproto" in text:
        sys.exit(f"{name}: a Go option is left")
    path = target / "tendermint" / f"{name}.proto"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
