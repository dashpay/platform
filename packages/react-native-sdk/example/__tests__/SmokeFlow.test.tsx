/**
 * The device smoke test, `e2e/smoke.yaml`, finds every element by its
 * testID. This file replays the flow's steps on the app, in order, against
 * the mocked native module: each tap presses (or, for an input, focuses) the
 * element, each wait and assertion needs its element shown at that step. So
 * a renamed testID or a screen moved to another tab breaks this test instead
 * of the nightly device run. It also checks the texts the flow waits for.
 *
 * @format
 */
/// <reference types="node" />

import fs from 'fs';
import path from 'path';
import * as sdk from '@dashevo/react-native-sdk';
import {
  allByTestId,
  FILES,
  inputValue,
  isShown,
  open,
  press,
  renderApp,
  settle,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  emitNativeEvent,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';

const E2E = path.join(__dirname, '..', 'e2e');

/** The flow and the subflows it runs, as `[path relative to e2e/, text]`. */
function flowFiles(): [string, string][] {
  const subflows = fs
    .readdirSync(path.join(E2E, 'subflows'))
    .filter(name => name.endsWith('.yaml'))
    .map(name => path.join('subflows', name));
  return ['smoke.yaml', ...subflows].map(file => [
    file,
    fs.readFileSync(path.join(E2E, file), 'utf8'),
  ]);
}

/** Every `id:` selector of a flow, in block (`id: "x"`) or inline (`{ id: x }`) form. */
function selectorIds(flow: string): string[] {
  return [
    ...flow.matchAll(/(?<![\w-])id:\s*(?:"([^"]*)"|'([^']*)'|([^\s,}#]+))/g),
  ].map(match => match[1] ?? match[2] ?? match[3]);
}

/** One top-level command of a flow: its name and its text, nested lines included. */
interface Step {
  command: string;
  block: string;
}

/** The flow's commands in order, after its header (`---`). */
function flowSteps(flow: string): Step[] {
  const body = flow.slice(flow.indexOf('\n---\n') + 5);
  const found: Step[] = [];
  for (const line of body.split('\n')) {
    const start = /^- (\w+)/.exec(line);
    if (start !== null) {
      found.push({ command: start[1], block: line });
    } else if (found.length > 0) {
      found[found.length - 1].block += `\n${line}`;
    }
  }
  return found;
}

/** What the native mock resolves with for the calls the flow makes. */
const FLOW_RESULTS: Record<string, unknown> = {
  openManager: 'manager-1',
  createWallet: 'ab'.repeat(32),
  searchNames: [{ fullName: 'alice.dash', identityId: 'cd'.repeat(32) }],
  resolveName: 'cd'.repeat(32),
};

/** Every file a flow names in `runFlow:` or `file:`, relative to that flow. */
function referencedFiles(flow: string): string[] {
  return [
    ...flow.matchAll(/(?:runFlow|file):\s*["']?([\w./-]+\.(?:yaml|js))/g),
  ].map(match => match[1]);
}

const SMOKE = fs.readFileSync(path.join(E2E, 'smoke.yaml'), 'utf8');
const FLOW_IDS = flowFiles().flatMap(([, flow]) => selectorIds(flow));

beforeEach(async () => {
  resetNativeModule();
  await renderApp(FILES);
});

afterEach(unmountApp);

test('should find the selectors of the smoke flow', () => {
  // A miss here means selectorIds no longer reads the flow, not that the
  // flow has no ids: the checks below would then pass on nothing.
  expect(FLOW_IDS.length).toBeGreaterThan(50);
});

test('should only use literal testIDs in the smoke flow', () => {
  // Maestro reads an id as a regular expression and expands `${...}` in
  // it: a literal is the only id this file can check.
  for (const id of FLOW_IDS) {
    expect(id).toMatch(/^[A-Za-z0-9-]+$/);
  }
});

test('should find each element of the smoke flow shown at the step that uses it', async () => {
  let focused: string | null = null;
  const replayed: string[] = [];
  for (const { command, block } of flowSteps(SMOKE)) {
    const id = selectorIds(block)[0];
    if (command === 'inputText') {
      expect(focused).not.toBeNull();
      await type(focused as string, 'typed by the flow');
      continue;
    }
    if (id === undefined) {
      continue;
    }
    replayed.push(id);
    // Maestro's waits and taps need the element on screen.
    expect([command, id, shownTestIds().has(id)]).toStrictEqual([
      command,
      id,
      true,
    ]);
    if (command !== 'tapOn') {
      continue;
    }
    const nodes = allByTestId(id).filter(isShown);
    if (nodes.some(node => typeof node.props.onChangeText === 'function')) {
      focused = id;
      continue;
    }
    const call = /^(\w+)-button$/.exec(id)?.[1];
    if (
      call !== undefined &&
      typeof (sdk as Record<string, unknown>)[call] === 'function'
    ) {
      nativeModule[call].mockResolvedValue(FLOW_RESULTS[call] ?? null);
    }
    await press(id);
  }
  // A miss here means flowSteps() no longer reads the flow.
  expect(replayed.length).toBeGreaterThan(50);
  expect(replayed).toEqual(
    expect.arrayContaining(['tab-wallets', 'open-wallet', 'back-button']),
  );
});

test('should press the button of every step of the smoke test', () => {
  // The steps, in order: subscribe, open the manager on testnet with the
  // deviceBound policy, the shielded store, the wallet, names, shielded
  // bind and sync, then the clean-up.
  const pressed = [
    ...SMOKE.matchAll(/- tapOn:\s*\n\s+id:\s*(["']?)([\w-]+)\1\s*\n/g),
  ].map(match => match[2]);
  const steps = [
    'events-subscribe-button',
    'openManager-network-testnet',
    'openManager-androidKeySecurityPolicy-deviceBound',
    'openManager-button',
    'configureShielded-button',
    'createWallet-button',
    'searchNames-button',
    'resolveName-button',
    'bindShielded-button',
    'syncShieldedNow-button',
    'shieldedBalance-button',
    'deleteWallet-button',
    'closeManager-button',
  ];
  expect(pressed.filter(id => steps.includes(id))).toStrictEqual(steps);
});

test('should give every scroll of the smoke flow time for slow screen reads', () => {
  // Maestro's default is 20 s, which a scroll of two swipes exceeds on a
  // runner that takes 8 s to read a screen; see the flow's header.
  const scrolls = flowSteps(SMOKE).filter(
    ({ command }) => command === 'scrollUntilVisible',
  );
  expect(scrolls.length).toBeGreaterThan(10);
  for (const { block } of scrolls) {
    const timeout = /\n\s+timeout: (\d+)/.exec(block)?.[1];
    expect([selectorIds(block)[0], Number(timeout) >= 120_000]).toStrictEqual([
      selectorIds(block)[0],
      true,
    ]);
  }
});

test('should follow every scroll down of the smoke flow with a scroll up to the same element', () => {
  // A scroll down can carry its element behind the session bar, where a tap
  // misses it; the scroll up brings it back. Both only do so with
  // `centerElement`. See the flow's header.
  const directionOf = (block?: string) =>
    /\n\s+direction: (\w+)/.exec(block ?? '')?.[1];
  const isCentered = (block?: string) =>
    /\n\s+centerElement: true\b/.test(block ?? '');
  const steps = flowSteps(SMOKE);
  const down = steps.flatMap(({ command, block }, index) =>
    command === 'scrollUntilVisible' && directionOf(block) === 'DOWN'
      ? [index]
      : [],
  );
  expect(down.length).toBeGreaterThan(10);
  for (const index of down) {
    const id = selectorIds(steps[index].block)[0];
    const next = steps[index + 1];
    expect([
      next?.command,
      selectorIds(next?.block ?? '')[0],
      directionOf(next?.block),
      isCentered(steps[index].block),
      isCentered(next?.block),
    ]).toStrictEqual(['scrollUntilVisible', id, 'UP', true, true]);
  }
});

test('should take the mnemonic from DASH_SMOKE_MNEMONIC, not from the flow', () => {
  expect(SMOKE).toMatch(/\n\s+text: (["'])\$\{DASH_SMOKE_MNEMONIC\}\1\n/);
  expect(SMOKE).not.toMatch(/\babandon\b/);
});

test('should name only flows and scripts that exist', () => {
  for (const [file, flow] of flowFiles()) {
    for (const referenced of referencedFiles(flow)) {
      expect(
        fs.existsSync(path.join(E2E, path.dirname(file), referenced)),
      ).toBe(true);
    }
  }
  expect(referencedFiles(SMOKE)).toEqual(
    expect.arrayContaining([
      'subflows/end-typing.yaml',
      'scripts/pick-name.js',
      'scripts/check-resolved.js',
    ]),
  );
});

test('should render the texts the smoke flow waits for in its format', async () => {
  // The flow waits for `subscriptions: 1`, `received: [1-9][0-9]*` and
  // `in flight: 0`, and expects the suggested shielded store path.
  await open('wallet');
  expect(text('events-status')).toBe('subscriptions: 0');
  expect(text('events-count')).toBe('received: 0');
  expect(text('inflight-status')).toBe('in flight: 0');
  expect(text('openManager-status')).toBe('idle');
  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-testnet.db`,
  );
  expect(inputValue('configureShielded-dbPath-input')).toMatch(
    /^.+\/shielded-testnet\.db$/,
  );
});

test('should find a shielded event in the text the smoke flow waits for, however many events follow it', async () => {
  const pattern = /id: 'events-types'\n\s+text: '([^']+)'/.exec(SMOKE)?.[1];
  // Maestro matches the whole text.
  const waitedFor = new RegExp(`^(?:${pattern})$`);
  const event = (eventType: string) => ({ type: eventType, managerId: 'm' });
  await press('events-subscribe-button');

  await settle(() => emitNativeEvent(event('walletPersisted')));
  expect(text('events-types')).not.toMatch(waitedFor);

  await settle(() => {
    emitNativeEvent(event('shieldedSyncCompleted'));
    // More than the log shows: the shielded event is no longer in it.
    for (let index = 0; index < 60; index += 1) {
      emitNativeEvent(event('walletPersisted'));
    }
  });
  expect(text('events-output')).not.toContain('shieldedSyncCompleted');
  expect(text('events-types')).toBe(
    'types: walletPersisted 61, shieldedSyncCompleted 1',
  );
  expect(text('events-types')).toMatch(waitedFor);
});
