/**
 * The names both native modules give a pending operation's fields, kinds,
 * statuses and stores, against the public types. iOS and Android have to send
 * the same ones; where the Kotlin SDK has no case for a kind, Android sends
 * `unknown`, which this pins too, so a case added there is added here.
 *
 * This reads the Swift and Kotlin sources: no simulator or emulator is needed.
 * `PendingOperationMarshalTest.kt` runs the Android half.
 */
import { readFileSync } from 'fs';
import path from 'path';
import * as api from '../src/index';
import type {
  DashSdkEvent,
  PendingOperation,
  PendingOperationKind,
  PendingOperationStatus,
  PendingOperationStoreStatus,
} from '../src/index';
import { pendingOperation } from './cases/wallet';
import { emitNativeEvent } from './react-native-mock';

const ROOT = path.join(__dirname, '..');
const IOS = readFileSync(path.join(ROOT, 'ios', 'DashSdkWalletMarshal.swift'), 'utf8');
const ANDROID = readFileSync(
  path.join(ROOT, 'android/src/main/java/org/dashfoundation/dashsdk/reactnative/WalletResults.kt'),
  'utf8',
);

// A name missing from, or added to, the public type fails type-checking here.
const KINDS: Record<PendingOperationKind['kind'], string[]> = {
  identityTopUpFromAddresses: ['identityId'],
  identityCreditWithdrawal: ['identityId'],
  identityCreditTransfer: ['identityId', 'recipientId'],
  identityCreditTransferToAddresses: ['identityId'],
  platformAddressTransfer: [],
  platformAddressWithdrawal: [],
  shieldFromAddresses: [],
  shieldFromIdentity: ['identityId'],
  unknown: ['tag'],
};
const ANDROID_KINDS = ['identityTopUpFromAddresses', 'identityCreditWithdrawal', 'unknown'];
const STATUSES: Record<PendingOperationStatus['kind'], string[]> = {
  recorded: [],
  dispatched: [],
  landed: ['height'],
  failedPaid: ['height', 'code'],
  cannotLand: [],
  unattributed: ['height'],
  abandoned: [],
  unreadable: [],
  unknown: ['raw'],
};
const STORES: Record<PendingOperationStoreStatus, true> = { inMemory: true, file: true, database: true };
const FIELDS: Record<keyof PendingOperation, true> = {
  id: true,
  walletId: true,
  kind: true,
  status: true,
  isOpen: true,
  outcomeApplied: true,
  isStalled: true,
  canAbandon: true,
  createdAtUnixSeconds: true,
  lastAttemptAtUnixSeconds: true,
  closedAtUnixSeconds: true,
  rebroadcasts: true,
};

/** The source of the function that starts at `signature`, up to the next one. */
function body(source: string, signature: string): string {
  const start = source.indexOf(signature);
  expect(start).toBeGreaterThan(-1);
  const rest = source.slice(start + signature.length);
  const end = rest.search(/\n {4}(?:\/\*\*|\/\/\/|(?:private )?(?:static )?fun[c]? )/);
  return end < 0 ? rest : rest.slice(0, end);
}

/** `name: its other keys` of every `["kind": "name", ...]` (Swift) or `"kind" to "name", ...` (Kotlin). */
function variants(text: string): Record<string, string[]> {
  const found: Record<string, string[]> = {};
  const parts = text.split(/"kind"(?::| to) "/).slice(1);
  for (const part of parts) {
    const name = part.slice(0, part.indexOf('"'));
    found[name] = [...part.slice(name.length + 1).matchAll(/"(\w+)"(?::| to) /g)].map(([, key]) => key);
  }
  return found;
}

/** The keys of the one dictionary or map `text` builds. */
const keys = (text: string) => [...text.matchAll(/^\s+"(\w+)"(?::| to) /gm)].map(([, key]) => key);

const pick = (names: string[]) => Object.fromEntries(Object.entries(KINDS).filter(([name]) => names.includes(name)));

describe('pending operations of the native modules', () => {
  it('should carry the same fields on both platforms', () => {
    const expected = Object.keys(FIELDS).sort();

    expect(keys(body(IOS, 'static func pendingOperation(_ operation')).sort()).toStrictEqual(expected);
    expect(keys(body(ANDROID, 'fun pendingOperation(operation')).sort()).toStrictEqual(expected);
  });

  it('should name every kind on iOS, and on Android the ones the Kotlin SDK has a case for', () => {
    expect(variants(body(IOS, 'func pendingOperationKind(_ kind'))).toStrictEqual(KINDS);
    expect(variants(body(ANDROID, 'fun pendingOperationKind(kind'))).toStrictEqual(pick(ANDROID_KINDS));
  });

  it('should name every status alike, with the unknown one on Android only', () => {
    const onIos = Object.fromEntries(Object.entries(STATUSES).filter(([name]) => name !== 'unknown'));

    expect(variants(body(IOS, 'func pendingOperationStatus(_ status'))).toStrictEqual(onIos);
    expect(variants(body(ANDROID, 'fun pendingOperationStatus(status'))).toStrictEqual(STATUSES);
  });

  it('should name the three stores alike', () => {
    const ios = body(IOS, 'func pendingOperationStoreStatus(_ status');
    const android = body(ANDROID, 'fun pendingOperationStoreStatus(status');

    expect([...ios.matchAll(/return "(\w+)"/g)].map(([, name]) => name)).toStrictEqual(Object.keys(STORES));
    expect([...android.matchAll(/-> "(\w+)"/g)].map(([, name]) => name)).toStrictEqual(Object.keys(STORES));
  });
});

describe('pendingOperationResolved', () => {
  it('should deliver the closed operation to the listener as native sent it', () => {
    const event = {
      type: 'pendingOperationResolved',
      managerId: 'manager-1',
      operation: {
        ...pendingOperation,
        status: { kind: 'landed', height: '1234' },
        isOpen: false,
        canAbandon: false,
        closedAtUnixSeconds: '1766200070',
      },
    };
    const received: DashSdkEvent[] = [];
    const subscription = api.addListener((given) => received.push(given));

    emitNativeEvent(event);
    subscription.remove();

    expect(received).toStrictEqual([event]);
    const [first] = received;
    // Compiles only when the event is part of the public type.
    expect(first.type === 'pendingOperationResolved' && first.operation.id).toBe(pendingOperation.id);
  });
});
