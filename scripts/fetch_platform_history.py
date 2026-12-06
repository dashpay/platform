#!/usr/bin/env python3
"""Fetch a network's contract and document history from the public Platform explorer.

`packages/rs-dpp/tests/legacy_schema_history.rs` replays it. For each network named, writes
under the output directory:

- `<network>/transactions.jsonl`: every data contract create, data contract update and batch
  transition the explorer lists, one per line, ascending by block height and position, with
  the transition's bytes (`data`, base64), its block height and its status;
- `<network>/protocol_versions.json`: the first block height of each protocol version,
  found by bisecting the blocks' `appVersion`.

The explorer serves only transitions included in a block, which are the ones a block's
results hash covers. It serves at most 100 rows a page and takes seconds a page, so testnet
takes hours. Each page is kept under `<network>/pages/` as it arrives, and a run started
again fetches only the pages it does not hold yet, plus the last, partly filled one.

    python3 scripts/fetch_platform_history.py <output directory> mainnet testnet
"""
import json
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


def runs_version(base, height, version):
    """Whether the block at exactly `height` runs `version` or later. Raises when the
    explorer does not serve that block, so that no other block decides a boundary."""
    rows = get(f'{base}/blocks?height_min={height}&height_max={height}')
    time.sleep(PAUSE_SECONDS)
    if not rows['resultSet']:
        raise RuntimeError(f'no block served at height {height}')
    return rows['resultSet'][0]['header']['appVersion'] >= version


def protocol_versions(base):
    latest = get(f'{base}/blocks?page=1&limit=1&order=desc')['resultSet'][0]['header']
    top, top_version = latest['height'], latest['appVersion']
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


def fetch_pages(base, network, type_number, name, pages):
    """Every page of transitions of one type, each written to `pages` as it arrives. Pages
    in ascending order only grow at the end, so a full page already held is kept."""
    pages.mkdir(parents=True, exist_ok=True)
    page = 1
    while True:
        path = pages / f'{page:06d}.json'
        held = json.loads(path.read_text()) if path.exists() else None
        if held is not None and len(held) == PAGE:
            page += 1
            continue
        url = f'{base}/transactions?page={page}&limit={PAGE}&order=asc&transaction_type={type_number}'
        body = get(url)
        batch = [{key: item.get(key) for key in KEEP} for item in body['resultSet']]
        path.write_text(json.dumps(batch))
        total = body['pagination']['total']
        if page % 50 == 0 or len(batch) < PAGE:
            print(f'  {network} {name} page {page}: total {total}', file=sys.stderr)
        if len(batch) < PAGE or page * PAGE >= total:
            return
        page += 1
        time.sleep(PAUSE_SECONDS)


def fetch(network, out):
    base = NETWORKS[network]
    directory = out / network
    for type_number, name in TYPES.items():
        fetch_pages(base, network, type_number, name, directory / 'pages' / name)
    rows = {}
    for path in sorted((directory / 'pages').glob('*/*.json')):
        for row in json.loads(path.read_text()):
            rows[row['hash']] = row
    ordered = sorted(rows.values(), key=lambda row: (int(row['blockHeight']), int(row['index'])))
    with (directory / 'transactions.jsonl').open('w') as handle:
        for row in ordered:
            handle.write(json.dumps(row) + '\n')
    print(network, 'wrote', len(ordered), 'transactions', file=sys.stderr)
    # Last, so that the protocol versions cover every transition fetched
    versions = protocol_versions(base)
    (directory / 'protocol_versions.json').write_text(json.dumps(versions, indent=2))
    print(network, 'protocol versions', versions, file=sys.stderr)


if __name__ == '__main__':
    if len(sys.argv) < 3 or any(network not in NETWORKS for network in sys.argv[2:]):
        sys.exit(f'usage: {sys.argv[0]} <output directory> {" ".join(NETWORKS)}')
    for network in sys.argv[2:]:
        fetch(network, pathlib.Path(sys.argv[1]))
