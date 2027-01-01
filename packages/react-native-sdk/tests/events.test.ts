import * as api from '../src/index';
import { registerEmitter } from '../src/internal/events';
import { emitNativeEvent, nativeModuleOf, subscriptionCount } from './react-native-mock';

// Proves the pattern an area module uses to add its events to the public
// `DashSdkEvent` without editing `types.ts`: augment `DashSdkAreaEvents` from
// its own file. `eventsTest` exists only in this test.
declare module '../src/types' {
  interface DashSdkAreaEvents {
    eventsTest: { type: 'eventsTestPing'; managerId: string; height: string };
  }
}

// A second module with an emitter, registered as an area module's file does
// when it is imported.
const AREA = 'DashSdkEventsTest';
registerEmitter((handler) => nativeModuleOf(AREA).onEvent(handler));

const M = 'manager-1';
const balanceEvent = {
  type: 'shieldedBalance',
  managerId: M,
  walletId: 'aa'.repeat(32),
  revision: '3',
  state: { kind: 'unbound' },
};
const progressEvent = { type: 'shieldedSyncProgress', managerId: M, scanned: '2048', blockHeight: '120000' };
const areaEvent = { type: 'eventsTestPing', managerId: M, height: '7' };

describe('events', () => {
  it('should deliver each native event to the listener unchanged', () => {
    const received: api.DashSdkEvent[] = [];
    const subscription = api.addListener((event) => received.push(event));

    emitNativeEvent(balanceEvent);
    emitNativeEvent(progressEvent);
    subscription.remove();

    expect(received).toHaveLength(2);
    expect(received[0]).toBe(balanceEvent);
    expect(received[1]).toBe(progressEvent);
  });

  it('should stop delivering after remove()', () => {
    const listener = jest.fn();
    const subscription = api.addListener(listener);

    emitNativeEvent(progressEvent);
    subscription.remove();
    emitNativeEvent(progressEvent);

    expect(listener).toHaveBeenCalledTimes(1);
    expect(subscriptionCount()).toBe(0);
  });

  it('should deliver to every listener and remove only the one removed', () => {
    const first = jest.fn();
    const second = jest.fn();
    const firstSubscription = api.addListener(first);
    const secondSubscription = api.addListener(second);

    firstSubscription.remove();
    emitNativeEvent(balanceEvent);
    secondSubscription.remove();

    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledWith(balanceEvent);
  });

  it('should fan in the events of every registered module, and remove() should leave none subscribed', () => {
    const received: unknown[] = [];
    const subscription = api.addListener((event) => received.push(event));

    expect(subscriptionCount('DashSdk')).toBe(1);
    expect(subscriptionCount(AREA)).toBe(1);

    emitNativeEvent(progressEvent);
    emitNativeEvent(areaEvent, AREA);
    subscription.remove();
    emitNativeEvent(areaEvent, AREA);

    expect(received).toStrictEqual([progressEvent, areaEvent]);
    expect(subscriptionCount()).toBe(0);
  });

  it('should remove the subscriptions already made when a later emitter throws', () => {
    jest.isolateModules(() => {
      // A fresh copy of the emitter list, so this test registers its own.
      const events = require('../src/internal/events') as typeof import('../src/internal/events');
      const removed: string[] = [];
      events.registerEmitter(() => ({ remove: () => removed.push('first') }));
      events.registerEmitter(() => {
        throw new Error('emitter failed');
      });

      expect(() => events.subscribeAll(() => undefined)).toThrow('emitter failed');
      expect(removed).toStrictEqual(['first']);
    });
  });

  it('should keep removing, and rethrow the subscription error, when a rollback removal throws', () => {
    jest.isolateModules(() => {
      const events = require('../src/internal/events') as typeof import('../src/internal/events');
      const removed: string[] = [];
      events.registerEmitter(() => ({
        remove: () => {
          throw new Error('remove failed');
        },
      }));
      events.registerEmitter(() => ({ remove: () => removed.push('second') }));
      events.registerEmitter(() => {
        throw new Error('emitter failed');
      });

      expect(() => events.subscribeAll(() => undefined)).toThrow('emitter failed');
      expect(removed).toStrictEqual(['second']);
    });
  });

  it('should remove every subscription when one removal throws, then throw that error', () => {
    jest.isolateModules(() => {
      const events = require('../src/internal/events') as typeof import('../src/internal/events');
      const removed: string[] = [];
      events.registerEmitter(() => ({
        remove: () => {
          throw new Error('remove failed');
        },
      }));
      events.registerEmitter(() => ({ remove: () => removed.push('second') }));

      const subscription = events.subscribeAll(() => undefined);

      expect(() => subscription.remove()).toThrow('remove failed');
      expect(removed).toStrictEqual(['second']);
    });
  });

  it('should type an area event an area file adds as a DashSdkEvent the listener can narrow', () => {
    const heights: string[] = [];
    const subscription = api.addListener((event) => {
      if (event.type === 'eventsTestPing') {
        // Compiles only when the augmentation reached `DashSdkEvent`.
        heights.push(event.height);
      }
    });

    emitNativeEvent(areaEvent, AREA);
    subscription.remove();

    expect(heights).toStrictEqual(['7']);
  });
});
