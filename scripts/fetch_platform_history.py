#!/usr/bin/env python3
"""Fetch a network's state transition history from the public Platform explorer, and prove it
has no gap.

`packages/rs-dpp/src/tests/legacy_schema_history.rs` replays it. For each network named, writes
under the output directory the history up to one block height (the one named after the network,
or the tip the explorer served when the fetch began):

- `<network>/protocol_versions.json`: that height (`latest_height`) and the first block height
  of each protocol version up to it, read from every block's `appVersion`;
- `<network>/transactions.jsonl`: every state transition of those blocks, one per line,
  ascending by block height and position, with the transition's bytes (`data`, base64), its
  block height and its status;
- `<network>/coverage.json`: what was fetched, and the checks it passed.

The history is read twice, from the explorer's list of transitions and from its list of
blocks, and is written only if the two hold the same: every height from 1 to the last once,
every transition a block names, in that block and at its position, and no other, each with bytes
that hash to the name the block gives it.

The explorer serves only transitions included in a block, which are the ones a block's
results hash covers. It serves at most 100 rows a request and takes seconds a request, so
testnet takes hours. Two requests run at a time (`--workers`), each worker pausing between two
and backing off when the explorer fails or refuses one: keep it so, as its database has failed
under more. Each answer is kept under `<network>/pages/` and `<network>/blocks/` as it arrives,
and a run started again fetches only what is not held yet, up to the same height.

    python3 scripts/fetch_platform_history.py <output directory> mainnet:494175 testnet:740732
"""
import argparse
import base64
import collections
import concurrent.futures
import functools
import hashlib
import json
import os
import pathlib
import random
import sys
import threading
import time
import urllib.error
import urllib.request

NETWORKS = {
    'mainnet': 'https://platform-explorer.pshenmic.dev',
    'testnet': 'https://testnet.platform-explorer.pshenmic.dev',
}
KEEP = ('hash', 'index', 'blockHash', 'blockHeight', 'type', 'batchType', 'data', 'status',
        'error', 'gasUsed', 'timestamp')
PAGE = 100
PAUSE_SECONDS = 0.15
ATTEMPTS = 9
LONGEST_WAIT_SECONDS = 120


def get(url):
    for attempt in range(ATTEMPTS):
        try:
            request = urllib.request.Request(url, headers={'User-Agent': 'history-fetch'})
            with urllib.request.urlopen(request, timeout=90) as response:
                body = json.load(response)
            time.sleep(PAUSE_SECONDS)
            return body
        except (OSError, json.JSONDecodeError) as error:
            asked = getattr(error, 'headers', None) and error.headers.get('Retry-After')
            wait = int(asked) if asked and asked.isdigit() else 2 ** attempt
            wait = min(wait, LONGEST_WAIT_SECONDS) + random.random()
            print(f'  retry {attempt + 1} after {error} in {wait:.0f}s: {url}', file=sys.stderr)
            time.sleep(wait)
    raise RuntimeError(f'giving up on {url}')


def write_atomically(path, text):
    """Writes `text` to `path` whole or not at all: an interrupted write leaves no part."""
    partial = path.with_name(f'{path.name}.{threading.get_ident()}.partial')
    partial.write_text(text)
    os.replace(partial, path)


def read_json(path):
    """The JSON at `path`, or `None` when there is none or it does not parse."""
    try:
        return json.loads(path.read_text())
    except (OSError, json.JSONDecodeError):
        return None


def pinned_height(base, directory, asked):
    """The height this network's fetch runs up to: the one asked for, or the explorer's tip
    when it first began, kept so that a fetch started again runs up to the same height."""
    path = directory / 'pinned_height.json'
    held = read_json(path)
    if held is not None:
        if asked is not None and asked != held['height']:
            sys.exit(f'{directory} holds a fetch up to height {held["height"]}, not {asked}')
        return held['height']
    height = asked
    if height is None:
        newest = get(f'{base}/blocks?page=1&limit=1&order=desc')['resultSet'][0]
        height = int(newest['header']['height'])
    write_atomically(path, json.dumps({'height': height}))
    return height


class Progress:
    """Says how far a list of requests is, about once a minute."""

    def __init__(self, what, total):
        self.what, self.total = what, total
        self.done = self.asked = 0
        self.began = self.said = time.monotonic()
        self.lock = threading.Lock()

    def step(self, asked):
        with self.lock:
            now = time.monotonic()
            if asked and not self.asked:
                self.began = now
            self.done += 1
            self.asked += asked
            if now - self.said >= 60 or self.done == self.total:
                self.said = now
                rate = self.asked / max(now - self.began, 1e-9)
                left = (self.total - self.done) / rate / 60 if rate else 0
                print(f'  {self.what}: {self.done}/{self.total}, {rate:.2f} requests/s, '
                      f'about {left:.0f} min left', file=sys.stderr, flush=True)


def blocks_to_fetch(base, network, directory, top):
    """A request for every block up to `top`, kept in files of 100 heights: `[height, hash,
    appVersion, time, gas used, [transition hashes]]` each."""
    directory.mkdir(parents=True, exist_ok=True)
    starts = range(1, top + 1, PAGE)
    progress = Progress(f'{network} blocks', len(starts))

    def one(first):
        last = min(first + PAGE - 1, top)
        path = directory / f'{first:07d}.json'
        heights = list(range(first, last + 1))
        held = read_json(path)
        if held is not None and [row[0] for row in held] == heights:
            progress.step(0)
            return
        for attempt in range(ATTEMPTS):
            body = get(f'{base}/blocks?height_min={first}&height_max={last}&page=1&limit={PAGE}'
                       '&order=asc')
            rows = sorted([int(block['header']['height']), block['header']['hash'],
                           block['header']['appVersion'], block['header']['timestamp'],
                           block['header']['totalGasUsed'], block['txs']] for block in body['resultSet'])
            if [row[0] for row in rows] == heights:
                write_atomically(path, json.dumps(rows))
                progress.step(1)
                return
            time.sleep(min(2 ** attempt, LONGEST_WAIT_SECONDS))
        raise RuntimeError(f'{network}: the explorer does not serve every block of '
                           f'{first} to {last}')

    return [functools.partial(one, first) for first in starts]


def transitions_to_fetch(base, network, directory, top):
    """A request for every page of transitions up to height `top`, ascending. Pages only grow
    at the end, so a full page is never asked for again."""
    directory.mkdir(parents=True, exist_ok=True)

    def url(page):
        return f'{base}/transactions?page={page}&limit={PAGE}&order=asc'

    # The last page needed, by bisection on the height each page begins at
    total = get(url(1))['pagination']['total']
    low, high = 1, max(1, -(-total // PAGE))
    while low < high:
        middle = (low + high + 1) // 2
        rows = read_json(directory / f'{middle:06d}.json') or get(url(middle))['resultSet']
        if rows and int(rows[0]['blockHeight']) <= top:
            low = middle
        else:
            high = middle - 1
    pages = range(1, low + 1)
    progress = Progress(f'{network} transitions', len(pages))

    def one(page):
        path = directory / f'{page:06d}.json'
        held = read_json(path)
        if held is not None and len(held) == PAGE:
            progress.step(0)
            return
        rows = [{key: row.get(key) for key in KEEP} for row in get(url(page))['resultSet']]
        write_atomically(path, json.dumps(rows))
        progress.step(1)

    return [functools.partial(one, page) for page in pages]


def in_parallel(requests, workers):
    """Makes `requests`, `workers` at a time, stopping at the first that fails for good."""
    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        running = [pool.submit(request) for request in requests]
        try:
            for one in concurrent.futures.as_completed(running):
                one.result()
        except BaseException:
            pool.shutdown(wait=False, cancel_futures=True)
            raise


def assemble(network, directory, top):
    """Holds the transitions to the blocks, and writes the history if they agree."""
    blocks = [row for path in sorted((directory / 'blocks').glob('*.json'))
              for row in read_json(path) if row[0] <= top]
    problems = []
    if [row[0] for row in blocks] != list(range(1, top + 1)):
        problems.append('the blocks are not every height from 1 to the last, once each')
    named = [(height, name) for height, _, _, _, _, names in blocks for name in names]
    headers = {height: (hash_, time_) for height, hash_, _, time_, _, _ in blocks}

    rows, unlike = {}, []
    for path in sorted((directory / 'pages').glob('*.json')):
        for row in read_json(path):
            if int(row['blockHeight']) <= top:
                key = (int(row['blockHeight']), row['hash'])
                if rows.setdefault(key, row) != row:
                    unlike.append(key)
    if unlike:
        problems.append(f'{len(unlike)} transitions listed twice, unlike: {unlike[:5]}')
    missing = [name for name in named if name not in rows]
    unnamed = rows.keys() - set(named)
    if len(named) != len(set(named)):
        problems.append('a block names a transition twice')
    if missing:
        problems.append(f'{len(missing)} transitions of blocks not listed: {missing[:5]}')
    if unnamed:
        problems.append(f'{len(unnamed)} transitions listed that no block names: '
                        f'{sorted(unnamed)[:5]}')
    misnamed = [key for key, row in rows.items() if not row['data'] or hashlib.sha256(
        base64.b64decode(row['data'])).hexdigest().upper() != row['hash'].upper()]
    if misnamed:
        problems.append(f'{len(misnamed)} transitions whose bytes do not hash to their name: '
                        f'{misnamed[:5]}')
    misplaced = [key for key, row in rows.items()
                 if (row['blockHash'], row['timestamp']) != headers.get(key[0])]
    if misplaced:
        problems.append(f'{len(misplaced)} transitions with another hash or time than their '
                        f'block: {misplaced[:5]}')
    # The replay follows the order of the positions, so it must be the blocks' own
    ordered = sorted(rows.values(), key=lambda row: (int(row['blockHeight']), int(row['index'])))
    moved = [key for key, row in zip(named, ordered)
             if key != (int(row['blockHeight']), row['hash'])]
    if moved:
        problems.append(f'{len(moved)} transitions at another position than in their block: '
                        f'{moved[:5]}')

    # The gas a block used, which its header holds, is what its transitions used
    used = collections.Counter()
    for (height, _), row in rows.items():
        used[height] += int(row['gasUsed'] or 0)
    unequal = [height for height, _, _, _, gas, _ in blocks if int(gas or 0) != used[height]]
    if unequal:
        problems.append(f'{len(unequal)} blocks used other gas than their transitions: '
                        f'{unequal[:5]}')

    # Every block runs protocol version 1 or later, and a version never goes back
    first, running = {}, 0
    for height, _, version, _, _, _ in blocks:
        if version < running:
            problems.append(f'block {height} runs version {version}, after {running}')
        for reached in range(running + 1, version + 1):
            first[reached] = height
        running = max(running, version)
    if problems:
        sys.exit(f'{network}: the history is not whole, nothing written:\n  '
                 + '\n  '.join(problems))

    kinds = collections.Counter((row['type'], row['status']) for row in ordered)
    coverage = {
        'source': NETWORKS[network],
        'first_height': 1,
        'last_height': top,
        'last_block_hash': blocks[-1][1],
        'last_block_time': blocks[-1][3],
        'blocks': len(blocks),
        'transitions': len(ordered),
        'transitions_by_kind_and_status': {f'{kind} {status}': count
                                           for (kind, status), count in sorted(kinds.items())},
        'every_height_once': True,
        'transitions_listed_are_those_the_blocks_name': True,
        'transitions_are_in_the_order_of_their_blocks': True,
        'every_transition_hashes_to_its_name': True,
        'every_block_used_the_gas_of_its_transitions': True,
    }
    versions = {'latest_height': top, 'latest_version': running, 'first_height': first}
    # The version map after the transactions: a fetch stopped between the two leaves the
    # transitions beside no map, or beside an older one they run past, and the replay refuses
    # both, where it would take an older, shorter history under a newer map for a whole one
    write_atomically(directory / 'transactions.jsonl',
                     ''.join(json.dumps(row) + '\n' for row in ordered))
    write_atomically(directory / 'protocol_versions.json', json.dumps(versions, indent=2))
    write_atomically(directory / 'coverage.json', json.dumps(coverage, indent=2))
    print(network, json.dumps(coverage, indent=2), json.dumps(versions), file=sys.stderr)


def fetch(network, asked, out, workers):
    base = NETWORKS[network]
    directory = out / network
    directory.mkdir(parents=True, exist_ok=True)
    top = pinned_height(base, directory, asked)
    in_parallel(transitions_to_fetch(base, network, directory / 'pages', top)
                + blocks_to_fetch(base, network, directory / 'blocks', top), workers)
    assemble(network, directory, top)


def network_and_height(text):
    name, _, height = text.partition(':')
    if name not in NETWORKS or (height and not height.isdigit()):
        raise argparse.ArgumentTypeError(f'expected one of {", ".join(NETWORKS)}, with or '
                                         f'without a height (mainnet:494175), not {text}')
    return name, int(height) if height else None


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('out', type=pathlib.Path, help='the output directory')
    parser.add_argument('networks', nargs='+', type=network_and_height,
                        metavar='network[:height]')
    parser.add_argument('--workers', type=int, default=2,
                        help='requests at a time (default 2)')
    arguments = parser.parse_args()
    for name, height in arguments.networks:
        fetch(name, height, arguments.out, arguments.workers)
