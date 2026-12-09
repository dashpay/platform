#!/usr/bin/env python3
"""Fetch a network's contract and document history from the public Platform explorer.

`packages/rs-dpp/src/tests/legacy_schema_history.rs` replays it. For each network named, writes
under the output directory a snapshot of the history up to one block height, the tip the
explorer served when the fetch began:

- `<network>/protocol_versions.json`: that height (`latest_height`) and the first block height
  of each protocol version up to it, found by bisecting the blocks' `appVersion`, then
  confirmed on exact heights;
- `<network>/transactions.jsonl`: every data contract create, data contract update and batch
  transition the explorer lists up to that height, one per line, ascending by block height
  and position, with the transition's bytes (`data`, base64), its block height and its status.

The explorer serves only transitions included in a block, which are the ones a block's
results hash covers. It serves at most 100 rows a page and takes seconds a page, so testnet
takes hours. Each page is kept under `<network>/pages/` as it arrives, and the height the
fetch began at under `<network>/pinned_height.json`; a run started again fetches only the
pages it does not hold yet, plus the last, partly filled one, up to the same height. To fetch
a later history, delete the network's directory.

    python3 scripts/fetch_platform_history.py <output directory> mainnet testnet
"""
import json
import os
import pathlib
import sys
import time
import urllib.error
import urllib.request

NETWORKS = {
    'mainnet': 'https://platform-explorer.pshenmic.dev',
    'testnet': 'https://testnet.platform-explorer.pshenmic.dev',
}
# The explorer's transaction type numbers
TYPES = {0: 'DATA_CONTRACT_CREATE', 4: 'DATA_CONTRACT_UPDATE', 1: 'BATCH'}
KEEP = ('hash', 'index', 'blockHash', 'blockHeight', 'type', 'batchType', 'data', 'status',
        'error', 'gasUsed', 'timestamp')
PAGE = 100
PAUSE_SECONDS = 0.15


def get(url, attempts=8):
    for attempt in range(attempts):
        try:
            request = urllib.request.Request(url, headers={'User-Agent': 'platform-history-fetch'})
            with urllib.request.urlopen(request, timeout=60) as response:
                return json.load(response)
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as error:
            wait = 2 ** attempt
            print(f'  retry {attempt + 1} after {error} in {wait}s: {url}', file=sys.stderr)
            time.sleep(wait)
    raise RuntimeError(f'giving up on {url}')


def write_atomically(path, text):
    """Writes `text` to `path` whole or not at all: an interrupted write leaves no part."""
    partial = path.with_name(path.name + '.partial')
    partial.write_text(text)
    os.replace(partial, path)


def read_json(path):
    """The JSON at `path`, or `None` when there is none or it does not parse."""
    try:
        return json.loads(path.read_text())
    except (OSError, json.JSONDecodeError):
        return None


def block_at(base, height):
    """The header of the block at `height`, or of the next block the explorer serves: it
    fails some heights (the genesis block among them), and the protocol version changes only
    at an epoch's first block."""
    for candidate in range(height, height + 25):
        try:
            rows = get(f'{base}/blocks?height_min={candidate}&height_max={candidate}', attempts=2)
        except RuntimeError:
            continue
        result = rows['resultSet']
        return result[0]['header'] if result else None
    raise RuntimeError(f'no block served near height {height}')


def header_at(base, height):
    """The header of the block at exactly `height`. Raises when the explorer does not serve
    it, so that no other block stands in for it."""
    rows = get(f'{base}/blocks?height_min={height}&height_max={height}')
    time.sleep(PAUSE_SECONDS)
    if not rows['resultSet']:
        raise RuntimeError(f'no block served at height {height}')
    return rows['resultSet'][0]['header']


def runs_version(base, height, version):
    """Whether the block at exactly `height` runs `version` or later."""
    return header_at(base, height)['appVersion'] >= version


def protocol_versions(base, top):
    """The first height of each protocol version up to the block at `top`."""
    top_version = header_at(base, top)['appVersion']
    # Every block runs protocol version 1 or later, and the chain starts at height 1, a
    # height the explorer does not serve.
    first = {1: 1}
    for version in range(2, top_version + 1):
        # A bisection on the blocks served near each height, which can land a few heights
        # off when one fails ...
        low, high = 1, top
        while low < high:
            middle = (low + high) // 2
            header = block_at(base, middle)
            time.sleep(PAUSE_SECONDS)
            if header is None or header['appVersion'] < version:
                low = middle + 1
            else:
                high = middle
        # ... then a walk on exact heights to the first block that runs the version, after
        # one that does not
        while not runs_version(base, low, version):
            low += 1
        while low > 2 and runs_version(base, low - 1, version):
            low -= 1
        first[version] = low
    return {'latest_height': top, 'latest_version': top_version, 'first_height': first}


def pinned_height(base, directory):
    """The height this network's fetch runs up to: the explorer's tip when it first began,
    kept so that a fetch started again runs up to the same height."""
    path = directory / 'pinned_height.json'
    held = read_json(path)
    if held is not None:
        return held['height']
    height = get(f'{base}/blocks?page=1&limit=1&order=desc')['resultSet'][0]['header']['height']
    write_atomically(path, json.dumps({'height': height}))
    return height


def fetch_pages(base, network, type_number, name, pages, top):
    """Every page of transitions of one type up to height `top`, each written to `pages` as
    it arrives. Pages in ascending order only grow at the end, so a full page already held is
    kept; one that does not read is fetched again."""
    pages.mkdir(parents=True, exist_ok=True)
    page = 1
    while True:
        path = pages / f'{page:06d}.json'
        held = read_json(path)
        if held is not None and len(held) == PAGE:
            if int(held[-1]['blockHeight']) > top:
                return
            page += 1
            continue
        url = f'{base}/transactions?page={page}&limit={PAGE}&order=asc&transaction_type={type_number}'
        body = get(url)
        batch = [{key: item.get(key) for key in KEEP} for item in body['resultSet']]
        write_atomically(path, json.dumps(batch))
        total = body['pagination']['total']
        if page % 50 == 0 or len(batch) < PAGE:
            print(f'  {network} {name} page {page}: total {total}', file=sys.stderr)
        if len(batch) < PAGE or page * PAGE >= total or int(batch[-1]['blockHeight']) > top:
            return
        page += 1
        time.sleep(PAUSE_SECONDS)


def fetch(network, out):
    base = NETWORKS[network]
    directory = out / network
    directory.mkdir(parents=True, exist_ok=True)
    top = pinned_height(base, directory)
    for type_number, name in TYPES.items():
        fetch_pages(base, network, type_number, name, directory / 'pages' / name, top)
    rows = {}
    for path in sorted((directory / 'pages').glob('*/*.json')):
        for row in read_json(path) or []:
            if int(row['blockHeight']) <= top:
                rows[row['hash']] = row
    ordered = sorted(rows.values(), key=lambda row: (int(row['blockHeight']), int(row['index'])))
    versions = protocol_versions(base, top)
    print(network, 'protocol versions', versions, file=sys.stderr)
    # The version map first: transactions an older snapshot left beside it are all below its
    # height, so a fetch stopped between the two writes leaves a history the map covers
    write_atomically(directory / 'protocol_versions.json', json.dumps(versions, indent=2))
    write_atomically(directory / 'transactions.jsonl',
                     ''.join(json.dumps(row) + '\n' for row in ordered))
    print(network, 'wrote', len(ordered), 'transactions up to height', top, file=sys.stderr)


if __name__ == '__main__':
    if len(sys.argv) < 3 or any(network not in NETWORKS for network in sys.argv[2:]):
        sys.exit(f'usage: {sys.argv[0]} <output directory> {" ".join(NETWORKS)}')
    for network in sys.argv[2:]:
        fetch(network, pathlib.Path(sys.argv[1]))
