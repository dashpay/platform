/**
 * Renders the app for a test and drives it by testID, the way a device run
 * does: open a screen, press a button, type into an input, read a text. One
 * app at a time: {@link renderApp} in `beforeEach`, {@link unmountApp} in
 * `afterEach`.
 *
 * As on a device, only what is shown can be pressed or typed into: the top
 * screen of the shown tab, the session bar, the header and the tab bar.
 * {@link open} shows a screen. Texts can be read anywhere, hidden or not.
 *
 * `jest/setup.js` mocks every native module of the package; use
 * `jest/nativeDashSdkMock.ts` to stub and inspect calls.
 */
import React from 'react';
import { StyleSheet, TextInput } from 'react-native';
import ReactTestRenderer, {
  ReactTestInstance,
  ReactTestRenderer as Renderer,
} from 'react-test-renderer';
import App from '../src/App';
import { navigationRef } from '../src/navigation/Navigator';
import { postQuantumSearches } from '../src/screens/addresses/postQuantumSearches';
import { contactRequestReads } from '../src/screens/dashpay/contactRequestReads';
import { contactRequests } from '../src/screens/dashpay/contactRequests';
import { resetHolds } from '../src/screens/shielded/shieldedTransferHolds';
import { withdrawalHolds } from '../src/screens/sync/trackedMasternodeLogic';
import { light } from '../src/theme';
import { textContent } from './textContent';

export const FILES = '/data/user/0/org.dashfoundation.dashsdk.example/files';

let renderer: Renderer | null = null;

function root(): ReactTestInstance {
  if (renderer === null) {
    throw new Error('renderApp() first');
  }
  return renderer.root;
}

/** The rendered app, to search it in ways the helpers below do not. */
export function appRoot(): ReactTestInstance {
  return root();
}

export async function renderApp(filesDirectory = FILES): Promise<void> {
  // Kept outside the React tree, as long as the bundle: a new app has none.
  contactRequests.reset();
  contactRequestReads.reset();
  postQuantumSearches.reset();
  resetHolds();
  withdrawalHolds.reset();
  await ReactTestRenderer.act(async () => {
    renderer = ReactTestRenderer.create(
      <App filesDirectory={filesDirectory} />,
    );
  });
}

export async function unmountApp(): Promise<void> {
  const current = renderer;
  renderer = null;
  if (current !== null) {
    await ReactTestRenderer.act(async () => current.unmount());
  }
}

/** Shows the screen `key` on the tab that lists it, as the navigation's `open` does. */
export async function open(
  key: string,
  params?: Record<string, string>,
): Promise<void> {
  await ReactTestRenderer.act(async () => {
    if (navigationRef.current === null) {
      throw new Error('no navigator mounted');
    }
    navigationRef.current.open(key, params);
  });
}

/** Whether `node` is shown: neither it nor an element above it is `display: 'none'`. */
export function isShown(node: ReactTestInstance): boolean {
  for (
    let current: ReactTestInstance | null = node;
    current !== null;
    current = current.parent
  ) {
    if (StyleSheet.flatten(current.props.style)?.display === 'none') {
      return false;
    }
  }
  return true;
}

/** Every element carrying `testID` under `within`; a composite and its host element both do. */
export function allByTestId(
  testID: string,
  within: ReactTestInstance = root(),
): ReactTestInstance[] {
  return within.findAll(node => node.props.testID === testID);
}

/** Every testID the rendered app carries, shown or hidden. */
export function renderedTestIds(): Set<string> {
  return new Set(
    root()
      .findAll(node => typeof node.props.testID === 'string')
      .map(node => node.props.testID as string),
  );
}

/** Every testID of an element that is shown. */
export function shownTestIds(): Set<string> {
  return new Set(
    root()
      .findAll(node => typeof node.props.testID === 'string' && isShown(node))
      .map(node => node.props.testID as string),
  );
}

/** The shown element of `testID` that handles presses. */
export function pressable(
  testID: string,
  within: ReactTestInstance = root(),
): ReactTestInstance {
  const candidates = allByTestId(testID, within).filter(
    candidate => typeof candidate.props.onPress === 'function',
  );
  const node = candidates.find(isShown);
  if (node === undefined) {
    throw new Error(
      candidates.length === 0
        ? `no pressable ${testID}`
        : `${testID} is not shown: open its screen first`,
    );
  }
  return node;
}

/**
 * The text input of `testID` (the shown one when several are mounted): the
 * `TextInput` itself, as a device types into it, not a component that wraps
 * it and takes the same props.
 */
export function input(testID: string): ReactTestInstance {
  const candidates = allByTestId(testID).filter(
    candidate =>
      candidate.type === TextInput &&
      typeof candidate.props.onChangeText === 'function',
  );
  const node = candidates.find(isShown) ?? candidates[0];
  if (node === undefined) {
    throw new Error(`no input ${testID}`);
  }
  return node;
}

export async function press(testID: string): Promise<void> {
  const node = pressable(testID);
  await ReactTestRenderer.act(async () => {
    node.props.onPress();
  });
}

export async function type(testID: string, value: string): Promise<void> {
  const node = input(testID);
  if (!isShown(node)) {
    throw new Error(`${testID} is not shown: open its screen first`);
  }
  await ReactTestRenderer.act(async () => {
    node.props.onChangeText(value);
  });
}

/**
 * An edit as iOS reports it: `onChange` with the field's whole text and the
 * caret after the edit, then `onChangeText` with the text, as React Native's
 * TextInput calls them. {@link type} reports only the text.
 */
export async function edit(
  testID: string,
  shown: string,
  caret: number,
): Promise<void> {
  const node = input(testID);
  if (!isShown(node)) {
    throw new Error(`${testID} is not shown: open its screen first`);
  }
  await ReactTestRenderer.act(async () => {
    node.props.onChange?.({
      nativeEvent: {
        text: shown,
        selection: { start: caret, end: caret },
        eventCount: 0,
        target: 0,
      },
    });
    node.props.onChangeText(shown);
  });
}

export function inputValue(testID: string): string {
  return input(testID).props.value;
}

/**
 * The text a host element of `testID` shows (the shown one when several are
 * mounted). On iOS the id of a text is on a view around it
 * (`src/components/identified.tsx`), so this reads the text inside it.
 */
export function text(testID: string): string {
  const hosts = allByTestId(testID).filter(
    candidate => typeof candidate.type === 'string',
  );
  const node = hosts.find(isShown) ?? hosts[0];
  if (node === undefined) {
    throw new Error(`no host element ${testID}`);
  }
  return textContent(node);
}

/** The colour of the text of `testID` (the first shown one), by its name in the light palette. */
export function colourOf(testID: string): string | undefined {
  const [shown] = allByTestId(testID).filter(
    node => typeof node.type === 'string' && isShown(node),
  );
  const [label] = shown.findAll(node => (node.type as unknown) === 'Text');
  const colour = StyleSheet.flatten(label.props.style)?.color;
  return Object.entries(light).find(([, value]) => value === colour)?.[0];
}

/** The parsed JSON of a call's output box. */
export function output(call: string): unknown {
  return JSON.parse(text(`${call}-output`));
}

/** The element of `screen-<key>`. */
export function screen(key: string): ReactTestInstance {
  const node = allByTestId(`screen-${key}`)[0];
  if (node === undefined) {
    throw new Error(`no screen ${key}: open it first`);
  }
  return node;
}

/** Runs `effect` (an event, a promise settling) inside `act`. */
export async function settle(effect: () => unknown): Promise<void> {
  await ReactTestRenderer.act(async () => {
    await effect();
  });
}
