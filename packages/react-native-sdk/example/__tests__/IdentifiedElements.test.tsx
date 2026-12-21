/**
 * Every testID a device run reads is reachable on both platforms
 * (`src/components/identified.tsx`). On iOS a testID becomes an
 * accessibility identifier only on an accessibility element, and a `Text`
 * gives the accessibility tree an element without it, so no rendered `Text`
 * may carry a testID there: its view around it does. On Android every
 * element keeps its testID as its resource id, as before.
 *
 * @format
 */

import React from 'react';
import { Platform, StyleSheet, Text, View } from 'react-native';
import ReactTestRenderer, { ReactTestInstance } from 'react-test-renderer';
import { IdText, IdView } from '../src/components/identified';
import { SCREENS } from '../src/navigation/registry';
import { appRoot, open, press, renderApp, unmountApp } from '../jest/harness';
import { resetNativeModule } from '../jest/nativeDashSdkMock';
import { textContent } from '../jest/textContent';

async function render(element: React.ReactElement): Promise<ReactTestInstance> {
  let renderer: ReactTestRenderer.ReactTestRenderer | null = null;
  await ReactTestRenderer.act(async () => {
    renderer = ReactTestRenderer.create(element);
  });
  return (renderer as unknown as ReactTestRenderer.ReactTestRenderer).root;
}

/** The host (native) elements carrying `testID`. */
function hostsOf(root: ReactTestInstance, testID: string): ReactTestInstance[] {
  return root.findAll(
    node => node.props.testID === testID && typeof node.type === 'string',
  );
}

function onAndroid(): void {
  jest.replaceProperty(Platform, 'OS', 'android');
}

afterEach(() => {
  jest.restoreAllMocks();
});

const TEXT_STYLE = { marginTop: 8, flexShrink: 1, color: 'red', padding: 4 };

test('should put a text id on an accessible view around the text on iOS, with the text as its content and the text where it was laid out', async () => {
  const root = await render(
    <IdText testID="call-status" selectable style={TEXT_STYLE}>
      ok
    </IdText>,
  );

  const [host] = hostsOf(root, 'call-status');
  expect(host.type).toBe('View');
  expect(host.props.accessible).toBe(true);
  expect(host.props.accessibilityRole).toBe('text');
  expect(StyleSheet.flatten(host.props.style)).toStrictEqual({
    marginTop: 8,
    flexShrink: 1,
  });
  expect(textContent(host)).toBe('ok');

  const text = host.findByType(Text);
  expect(text.props.testID).toBeUndefined();
  expect(text.props.selectable).toBe(true);
  expect(StyleSheet.flatten(text.props.style)).toStrictEqual({
    color: 'red',
    padding: 4,
  });
});

test('should keep a text id on the text itself on Android, with the props it was given', async () => {
  onAndroid();
  const root = await render(
    <IdText testID="call-status" selectable style={TEXT_STYLE}>
      ok
    </IdText>,
  );

  const [host] = hostsOf(root, 'call-status');
  expect(host.type).toBe('Text');
  expect(host.props.selectable).toBe(true);
  expect(host.props.accessible).not.toBe(false);
  expect(StyleSheet.flatten(host.props.style)).toStrictEqual(TEXT_STYLE);
  expect(root.findAllByType(View)).toHaveLength(0);
});

test('should render a text without an id as a plain text on iOS', async () => {
  const root = await render(<IdText style={TEXT_STYLE}>ok</IdText>);

  expect(root.findAllByType(View)).toHaveLength(0);
  expect(StyleSheet.flatten(root.findByType(Text).props.style)).toStrictEqual(
    TEXT_STYLE,
  );
});

test('should make an id view one accessibility element on iOS only', async () => {
  const ios = await render(
    <IdView testID="list-rows-0">
      <IdText testID="list-rows-0-title">title</IdText>
    </IdView>,
  );
  expect(hostsOf(ios, 'list-rows-0')[0].props.accessible).toBe(true);

  onAndroid();
  const android = await render(
    <IdView testID="list-rows-0">
      <IdText testID="list-rows-0-title">title</IdText>
    </IdView>,
  );
  expect(hostsOf(android, 'list-rows-0')[0].props.accessible).toBeUndefined();
  expect(hostsOf(android, 'list-rows-0-title')[0].type).toBe('Text');
});

describe('the whole app', () => {
  beforeEach(async () => {
    resetNativeModule();
    await renderApp();
  });

  afterEach(unmountApp);

  /** The rendered texts that carry a testID, as `<where>: <testID>`. */
  function textsWithTestIds(where: string): string[] {
    return appRoot()
      .findAll(
        node =>
          typeof node.type === 'string' &&
          (node.type as string) === 'Text' &&
          typeof node.props.testID === 'string',
      )
      .map(node => `${where}: ${node.props.testID}`);
  }

  test('should carry no testID on a rendered text on iOS, on any screen', async () => {
    const found = new Set<string>(textsWithTestIds('every tab'));
    for (const entry of SCREENS) {
      // A screen renders with any params, missing ones included.
      await open(entry.key);
      textsWithTestIds(entry.key).forEach(item => found.add(item));
      await press('back-button');
    }

    expect([...found]).toStrictEqual([]);
  }, 120_000);
});
