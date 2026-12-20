/**
 * Renders the app for a test and drives it by testID, the way a device run
 * does: press a button, type into an input, read a text. One app at a time:
 * {@link renderApp} in `beforeEach`, {@link unmountApp} in `afterEach`.
 *
 * Each test file mocks the package's native module itself, before this file
 * imports the app:
 *
 * ```ts
 * jest.mock('../../src/NativeDashSdk', () => ({
 *   __esModule: true,
 *   default: require('../jest/nativeDashSdkMock').nativeModule,
 * }));
 * ```
 */
import React from 'react';
import ReactTestRenderer, {
  ReactTestInstance,
  ReactTestRenderer as Renderer,
} from 'react-test-renderer';
import App from '../src/App';

export const FILES = '/data/user/0/org.dashfoundation.dashsdk.example/files';

let renderer: Renderer | null = null;

function root(): ReactTestInstance {
  if (renderer === null) {
    throw new Error('renderApp() first');
  }
  return renderer.root;
}

export async function renderApp(filesDirectory = FILES): Promise<void> {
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

/** Every element carrying `testID` under `within`; a composite and its host element both do. */
export function allByTestId(
  testID: string,
  within: ReactTestInstance = root(),
): ReactTestInstance[] {
  return within.findAll(node => node.props.testID === testID);
}

/** Every testID the rendered app carries, on every tab: the screens stay mounted. */
export function renderedTestIds(): Set<string> {
  return new Set(
    root()
      .findAll(node => typeof node.props.testID === 'string')
      .map(node => node.props.testID as string),
  );
}

/** The element of `testID` that handles presses. */
export function pressable(
  testID: string,
  within: ReactTestInstance = root(),
): ReactTestInstance {
  const node = allByTestId(testID, within).find(
    candidate => typeof candidate.props.onPress === 'function',
  );
  if (node === undefined) {
    throw new Error(`no pressable ${testID}`);
  }
  return node;
}

function input(testID: string): ReactTestInstance {
  const node = allByTestId(testID).find(
    candidate => typeof candidate.props.onChangeText === 'function',
  );
  if (node === undefined) {
    throw new Error(`no input ${testID}`);
  }
  return node;
}

export async function press(testID: string): Promise<void> {
  await ReactTestRenderer.act(async () => {
    pressable(testID).props.onPress();
  });
}

export async function type(testID: string, value: string): Promise<void> {
  const node = input(testID);
  await ReactTestRenderer.act(async () => {
    node.props.onChangeText(value);
  });
}

export function inputValue(testID: string): string {
  return input(testID).props.value;
}

/** The text a host element of `testID` shows. */
export function text(testID: string): string {
  const node = allByTestId(testID).find(
    candidate => typeof candidate.type === 'string',
  );
  if (node === undefined) {
    throw new Error(`no host element ${testID}`);
  }
  const { children } = node.props;
  return Array.isArray(children) ? children.join('') : String(children ?? '');
}

/** The parsed JSON of a call's output box. */
export function output(call: string): unknown {
  return JSON.parse(text(`${call}-output`));
}

/** The element of `screen-<key>`. */
export function screen(key: string): ReactTestInstance {
  const node = allByTestId(`screen-${key}`)[0];
  if (node === undefined) {
    throw new Error(`no screen ${key}`);
  }
  return node;
}

/** Runs `effect` (an event, a promise settling) inside `act`. */
export async function settle(effect: () => unknown): Promise<void> {
  await ReactTestRenderer.act(async () => {
    await effect();
  });
}
