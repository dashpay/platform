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

/// <reference types="node" />

import fs from 'fs';
import path from 'path';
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

/**
 * The opening `<Text ...>` tags of `source` that carry a `testID`, as
 * `<line>: <tag>`. A tag ends at the first `>` outside braces and quotes, so
 * an attribute such as `style={a > b ? s : t}` stays inside it.
 */
function textTagsWithTestIds(source: string): string[] {
  const found: string[] = [];
  for (const match of source.matchAll(/<Text(?=[\s>/])/g)) {
    const start = match.index;
    let depth = 0;
    let quote: string | null = null;
    let end = start;
    for (; end < source.length; end += 1) {
      const char = source[end];
      if (quote !== null) {
        if (char === '\\') {
          end += 1;
        } else if (char === quote) {
          quote = null;
        }
      } else if (char === '"' || char === "'" || char === '`') {
        quote = char;
      } else if (char === '{') {
        depth += 1;
      } else if (char === '}') {
        depth -= 1;
      } else if (char === '>' && depth === 0) {
        break;
      }
    }
    const tag = source.slice(start, end + 1);
    if (/\btestID\b/.test(tag)) {
      const line = source.slice(0, start).split('\n').length;
      found.push(`${line}: ${tag.replace(/\s+/g, ' ')}`);
    }
  }
  return found;
}

/** Every `.tsx` file under `directory`. */
function tsxFiles(directory: string): string[] {
  return fs.readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      return tsxFiles(full);
    }
    return entry.name.endsWith('.tsx') ? [full] : [];
  });
}

test('should find a Text tag with a testID across lines and around a > in its attributes, and no other tag', () => {
  const source = [
    '<View testID="a">',
    '  <Text style={x > 1 ? s : t}>plain</Text>',
    '  <TextInput testID="b-input" />',
    '  <Text',
    '    style={x > 1 ? s : t}',
    '    testID={`${call}-status`}',
    '  >',
    '    {status}',
    '  </Text>',
    '  <IdText testID="c">c</IdText>',
    '</View>',
  ].join('\n');

  expect(textTagsWithTestIds(source)).toStrictEqual([
    '4: <Text style={x > 1 ? s : t} testID={`${call}-status`} >',
  ]);
});

test('should write every text with a testID under src as an IdText, rendered or not', () => {
  const SRC = path.join(__dirname, '..', 'src');
  const IDENTIFIED = path.join(SRC, 'components', 'identified.tsx');
  const found = tsxFiles(SRC)
    .filter(file => file !== IDENTIFIED)
    .flatMap(file =>
      textTagsWithTestIds(fs.readFileSync(file, 'utf8')).map(
        tag => `${path.relative(SRC, file)}:${tag}`,
      ),
    );

  expect(found).toStrictEqual([]);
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

  // The source check above also covers texts a screen shows only after a
  // call or an event; this one covers a testID handed to a Text another way.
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
