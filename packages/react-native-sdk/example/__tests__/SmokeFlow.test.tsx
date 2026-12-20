/**
 * The device smoke test, `e2e/smoke.yaml`, finds every element by its
 * testID. This file renders the app and fails when the flow names an id the
 * app does not render, so renaming a testID breaks this test instead of the
 * nightly device run. It also checks the texts the flow waits for.
 *
 * @format
 */
/// <reference types="node" />

import fs from 'fs';
import path from 'path';
import {
  FILES,
  inputValue,
  renderApp,
  renderedTestIds,
  text,
  unmountApp,
} from '../jest/harness';
import { resetNativeModule } from '../jest/nativeDashSdkMock';

jest.mock('../../src/NativeDashSdk', () => ({
  __esModule: true,
  default: require('../jest/nativeDashSdkMock').nativeModule,
}));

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

test('should render every testID the smoke flow uses', () => {
  const rendered = renderedTestIds();
  const missing = [...new Set(FLOW_IDS)].filter(id => !rendered.has(id));
  expect(missing).toStrictEqual([]);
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

test('should render the texts the smoke flow waits for in its format', () => {
  // The flow waits for `subscriptions: 1`, `received: [1-9][0-9]*` and
  // `in flight: 0`, and expects the suggested shielded store path.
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
