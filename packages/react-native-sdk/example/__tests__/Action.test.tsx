/**
 * The `Action` component on its own: a press still running when the screen
 * clears is dropped when it ends.
 *
 * @format
 */

import React from 'react';
import ReactTestRenderer from 'react-test-renderer';
import { Action } from '../src/components/Action';

function textOf(
  renderer: ReactTestRenderer.ReactTestRenderer,
  testID: string,
): string {
  const node = renderer.root.find(
    candidate =>
      candidate.props.testID === testID && typeof candidate.type === 'string',
  );
  const children = ([] as unknown[]).concat(node.props.children);
  return children.filter(child => typeof child === 'string').join('');
}

test('a press that settles after clearEpoch changed, before any render, shows nothing and skips onSuccess', async () => {
  let resolve: (value: string) => void = () => undefined;
  const run = jest.fn(
    () =>
      new Promise<string>(settle => {
        resolve = settle;
      }),
  );
  const onSuccess = jest.fn();
  const epoch = { current: 0 };
  let renderer: ReactTestRenderer.ReactTestRenderer | null = null;
  await ReactTestRenderer.act(async () => {
    renderer = ReactTestRenderer.create(
      <Action
        call="secretCall"
        secret
        run={run}
        onSuccess={onSuccess}
        clearEpoch={epoch}
      />,
    );
  });
  const shown = renderer as unknown as ReactTestRenderer.ReactTestRenderer;
  const button = shown.root.find(
    candidate =>
      candidate.props.testID === 'secretCall-button' && candidate.props.onPress,
  );

  await ReactTestRenderer.act(async () => {
    button.props.onPress();
  });
  // The screen clears in a callback, without rendering the Action again.
  epoch.current += 1;
  await ReactTestRenderer.act(async () => {
    resolve('words');
  });

  expect(run).toHaveBeenCalledTimes(1);
  expect(onSuccess).not.toHaveBeenCalled();
  expect(textOf(shown, 'secretCall-status')).toBe('idle');
  expect(textOf(shown, 'secretCall-output')).toBe('');

  await ReactTestRenderer.act(async () => shown.unmount());
});
