/**
 * Sync > Platform addresses: the "Stream platform addresses" choice, off by
 * default with its privacy note, set on the session's manager by its button
 * and on each manager `openManager` opens while it is on; and the read-only
 * rows of the state transition watch, filled by their reads.
 *
 * @format
 */

import {
  allByTestId,
  open,
  output,
  press,
  pressable,
  renderApp,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import { textContent } from '../jest/textContent';
import {
  resetStreamPreference,
  STREAM_PRIVACY_NOTE,
} from '../src/screens/sync/PlatformAddressStreaming';

function chosen(): string | undefined {
  return ['false', 'true'].find(
    option =>
      pressable(`setStreamPlatformAddresses-enabled-${option}`).props
        .accessibilityState.selected,
  );
}

beforeEach(async () => {
  resetNativeModule();
  resetStreamPreference();
  await renderApp();
  await type('session-managerId-input', 'm');
});

afterEach(unmountApp);

test('should start off, with the privacy note beside the choice', async () => {
  await open('syncPlatform');

  expect(chosen()).toBe('false');
  const section = allByTestId('setStreamPlatformAddresses-section')[0];
  expect(textContent(section)).toContain(STREAM_PRIVACY_NOTE);
  expect(STREAM_PRIVACY_NOTE).toContain(
    'learn which addresses belong together',
  );
  expect(text('syncPlatform-watchRunning')).toBe('-');
  expect(text('syncPlatform-watchStreaming')).toBe('-');
  expect(text('syncPlatform-streamsPlatformAddresses')).toBe('-');
  expect(nativeCalls()).toStrictEqual({});
});

test('should set the choice on the session manager with one call per press', async () => {
  nativeModule.setStreamPlatformAddresses.mockResolvedValue(undefined);
  await open('syncPlatform');

  await press('setStreamPlatformAddresses-button');
  await press('setStreamPlatformAddresses-enabled-true');
  await press('setStreamPlatformAddresses-button');

  expect(nativeCalls()).toStrictEqual({
    setStreamPlatformAddresses: [
      ['m', false],
      ['m', true],
    ],
  });
  expect(text('syncPlatform-streamsPlatformAddresses')).toBe('Yes');
});

test('should fill the watch rows from their reads', async () => {
  nativeModule.isStateTransitionWatchRunning.mockResolvedValue(true);
  nativeModule.isStateTransitionWatchStreaming.mockResolvedValue(false);
  nativeModule.streamsPlatformAddresses.mockResolvedValue(true);
  await open('syncPlatform');

  await press('isStateTransitionWatchRunning-button');
  await press('isStateTransitionWatchStreaming-button');
  await press('streamsPlatformAddresses-button');

  expect(text('syncPlatform-watchRunning')).toBe('Yes');
  expect(text('syncPlatform-watchStreaming')).toBe('No');
  expect(text('syncPlatform-streamsPlatformAddresses')).toBe('Yes');
  expect(output('isStateTransitionWatchStreaming')).toStrictEqual({
    call: 1,
    ok: true,
    value: false,
  });
});

test('should set the choice on each manager openManager opens while it is on, and on none while it is off', async () => {
  nativeModule.setStreamPlatformAddresses.mockResolvedValue(undefined);
  nativeModule.openManager.mockResolvedValueOnce('manager-1');
  await open('wallet');
  await press('openManager-button');
  expect(Object.keys(nativeCalls())).toStrictEqual(['openManager']);

  await open('syncPlatform');
  await press('setStreamPlatformAddresses-enabled-true');
  nativeModule.openManager.mockResolvedValueOnce('manager-2');
  await open('wallet');
  await press('closeManager-button');
  await press('openManager-button');

  expect(nativeCalls().setStreamPlatformAddresses).toStrictEqual([
    ['manager-2', true],
  ]);
  await open('syncPlatform');
  expect(text('syncPlatform-streamAtOpen')).toBe('on for manager-…');
});

test('should keep the choice while the app runs', async () => {
  await open('syncPlatform');
  await press('setStreamPlatformAddresses-enabled-true');
  await press('back-button');

  await press('open-syncPlatform');

  expect(chosen()).toBe('true');
});
