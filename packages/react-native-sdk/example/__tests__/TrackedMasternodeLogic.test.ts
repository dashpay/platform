/**
 * What the tracked masternode screens decide by themselves
 * (`src/screens/sync/trackedMasternodeLogic.ts`): how a record reads, the
 * amount a withdrawal form starts from and accepts, which failure of a
 * withdrawal holds the form, and where a hold is kept.
 *
 * @format
 */

import { DashSdkError } from '@dashevo/react-native-sdk';
import type { DashSdkErrorInfo } from '@dashevo/react-native-sdk';
import { base58OfHex } from '../src/screens/identities/format';
import { rolesOf } from '../src/screens/sync/TrackedMasternodeCallsScreen';
import {
  defaultWithdrawal,
  describeError,
  hasCredits,
  heldBalancesText,
  KEY_ROLES,
  keyCheckFailedText,
  managerScope,
  masternodeIdentityId,
  mayHaveBeenSent,
  proTxHashShort,
  roleName,
  typeName,
  UNCONFIRMED_NOTE,
  unconfirmedText,
  withdrawalAmount,
  withdrawalHoldKey,
  withdrawalHolds,
  withdrawalKeyName,
  withdrawalRefusal,
} from '../src/screens/sync/trackedMasternodeLogic';

/** 32 bytes, 01 to 20: the wire order a record carries. */
const WIRE = Array.from({ length: 32 }, (_, index) =>
  (index + 1).toString(16).padStart(2, '0'),
).join('');
/** The same bytes as explorers print them. */
const DISPLAY = (WIRE.match(/../g) ?? []).reverse().join('');

function sdkError(fields: Partial<DashSdkErrorInfo>): DashSdkError {
  return new DashSdkError({
    domain: 'wallet',
    code: 2,
    consensusCode: null,
    consensusKind: null,
    delivery: null,
    retryable: false,
    message: 'refused',
    ...fields,
  });
}

beforeEach(() => {
  withdrawalHolds.reset();
});

test('should shorten a proTxHash in display order, the first and last six characters', () => {
  expect(DISPLAY.startsWith('201f1e')).toBe(true);
  expect(proTxHashShort(WIRE)).toBe('201f1e…030201');
  // Too short to shorten: shown whole, still reversed.
  expect(proTxHashShort('0102')).toBe('0201');
});

test('should name the types and the key roles as the reference apps do', () => {
  expect(typeName(true)).toBe('Evonode');
  expect(typeName(false)).toBe('Masternode');
  expect(KEY_ROLES).toStrictEqual([
    'owner',
    'voting',
    'operator',
    'platformNode',
    'ownerPayout',
    'operatorPayout',
  ]);
  expect(KEY_ROLES.map(roleName)).toStrictEqual([
    'Owner',
    'Voting',
    'Operator',
    'Platform node',
    'Payout address',
    'Operator payout address',
  ]);
  expect(withdrawalKeyName('owner')).toBe('Owner key');
  expect(withdrawalKeyName('ownerPayout')).toBe('Payout address key');
});

test("should read a masternode's balance from the identity whose id is its proTxHash in display order", () => {
  expect(masternodeIdentityId('00'.repeat(32))).toBe('1'.repeat(32));
  expect(masternodeIdentityId(WIRE)).toBe(base58OfHex(DISPLAY));
  expect(masternodeIdentityId(WIRE)).not.toBe(base58OfHex(WIRE));
});

test('should start a withdrawal from the balance less the fee headroom', () => {
  expect(defaultWithdrawal('1500000000')).toBe('1000000000');
  expect(defaultWithdrawal('500000001')).toBe('1');
  // Not more than the headroom: nothing to start from.
  expect(defaultWithdrawal('500000000')).toBe('0');
  expect(defaultWithdrawal('0')).toBe('0');
  expect(defaultWithdrawal(null)).toBe('0');
  // Above what a JavaScript number holds exactly.
  expect(defaultWithdrawal('18446744073709551615')).toBe(
    '18446744073209551615',
  );
});

test('should offer a withdrawal only with a balance above zero', () => {
  expect(hasCredits('1')).toBe(true);
  expect(hasCredits('18446744073709551615')).toBe(true);
  expect(hasCredits('0')).toBe(false);
  expect(hasCredits(null)).toBe(false);
  // Not a balance: nothing is offered, and nothing throws.
  expect(hasCredits('1.5')).toBe(false);
  expect(hasCredits('')).toBe(false);
});

test('should accept only a whole number of credits from 1 up to the balance', () => {
  expect(withdrawalAmount('1', '1000')).toBe('1');
  expect(withdrawalAmount(' 1000 ', '1000')).toBe('1000');
  expect(withdrawalAmount('0007', '1000')).toBe('7');
  expect(withdrawalAmount('1001', '1000')).toBeNull();
  expect(withdrawalAmount('0', '1000')).toBeNull();
  for (const text of ['', '1.5', '-1', '1e3', 'abc', '0x10']) {
    expect(withdrawalAmount(text, '1000')).toBeNull();
  }
  // No balance read: nothing can be withdrawn.
  expect(withdrawalAmount('1', null)).toBeNull();
  expect(withdrawalAmount('18446744073709551615', '18446744073709551615')).toBe(
    '18446744073709551615',
  );
});

test('should hold the form for every failure of a withdrawal but one the wallet classed as not sent', () => {
  expect(mayHaveBeenSent(sdkError({ delivery: 'notSent' }))).toBe(false);
  expect(
    mayHaveBeenSent(sdkError({ delivery: 'notSent', retryable: true })),
  ).toBe(false);

  expect(mayHaveBeenSent(sdkError({ delivery: 'maybeSent', code: 42 }))).toBe(
    true,
  );
  expect(mayHaveBeenSent(sdkError({ delivery: 'maybeSent', code: 99 }))).toBe(
    true,
  );
  expect(mayHaveBeenSent(sdkError({ delivery: 'lockHeld' }))).toBe(true);
  // No class at all: how the result of a paid call arrives when it could
  // not be handed back, and how text that is not a key is refused.
  expect(mayHaveBeenSent(sdkError({ delivery: null }))).toBe(true);
  expect(mayHaveBeenSent(sdkError({ domain: 'bridge', code: null }))).toBe(
    true,
  );
  // The unconfirmed error holds whatever class it came with.
  expect(mayHaveBeenSent(sdkError({ delivery: 'notSent', code: 42 }))).toBe(
    true,
  );
  // The same number in another domain is another error.
  expect(
    mayHaveBeenSent(sdkError({ domain: 'sdk', delivery: 'notSent', code: 42 })),
  ).toBe(false);
  // Anything thrown that is not an SDK error.
  expect(mayHaveBeenSent(new Error('network down'))).toBe(true);
  expect(mayHaveBeenSent('text')).toBe(true);
  expect(mayHaveBeenSent(undefined)).toBe(true);
});

test("should describe an error with the SDK's message and Platform's consensus code", () => {
  expect(describeError(sdkError({ message: 'not a private key' }))).toBe(
    'not a private key',
  );
  expect(
    describeError(sdkError({ message: 'refused', consensusCode: 40722 })),
  ).toBe('refused\n\nConsensus error code: 40722');
  expect(describeError(new TypeError('boom'))).toBe('boom');
  expect(describeError('plain')).toBe('plain');
});

test('should say nothing was sent when the local key check throws', () => {
  expect(
    keyCheckFailedText(sdkError({ message: 'the key is for another network' })),
  ).toBe('Nothing was sent. the key is for another network');
});

test("should word an unknown outcome, and Platform's refusal in its place", () => {
  expect(
    unconfirmedText(
      sdkError({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    ),
  ).toBe(`${UNCONFIRMED_NOTE}\n\ntimed out`);
  expect(UNCONFIRMED_NOTE).toContain('may have gone through');
  // The hold is the same; only the note changes.
  expect(
    unconfirmedText(
      sdkError({
        code: 42,
        delivery: 'maybeSent',
        platformRefusal: true,
        consensusCode: 40500,
        message: 'rejected',
      }),
    ),
  ).toBe(
    'Platform refused this (consensus error code 40500). Check before trying again.\n\n' +
      'rejected\n\nConsensus error code: 40500',
  );
});

test('should show the balance a held withdrawal was submitted on, and the one read since', () => {
  expect(heldBalancesText(null, '5')).toBeNull();
  expect(heldBalancesText('200000000000', null)).toBe(
    'Balance when submitted: 2 DASH.',
  );
  expect(heldBalancesText('200000000000', '150000000000')).toBe(
    'Balance when submitted: 2 DASH. Balance now: 1.5 DASH.',
  );
});

test('should scope a screen to the manager and its network, and a hold to the network and the masternode', () => {
  const names = { m1: 'testnet', m2: 'devnet-mezcal', m3: 'testnet' };

  expect(managerScope('m1', names)).not.toBe(managerScope('m2', names));
  expect(managerScope('m1', names)).not.toBe(managerScope('m3', names));
  expect(managerScope('m1', names)).toBe(managerScope('m1', { ...names }));
  // The manager was closed and its network forgotten: another scope.
  expect(managerScope('m1', names)).not.toBe(managerScope('m1', {}));

  // One hold per network and masternode, whichever manager is open for it.
  expect(withdrawalHoldKey('m1', names, WIRE)).toBe(
    withdrawalHoldKey('m3', names, WIRE.toUpperCase()),
  );
  expect(withdrawalHoldKey('m1', names, WIRE)).not.toBe(
    withdrawalHoldKey('m2', names, WIRE),
  );
  expect(withdrawalHoldKey('m1', names, WIRE)).not.toBe(
    withdrawalHoldKey('m1', names, DISPLAY),
  );
  // A manager whose network is not known is its own, and never a network's.
  expect(withdrawalHoldKey('testnet', {}, WIRE)).not.toBe(
    withdrawalHoldKey('m1', names, WIRE),
  );
});

test('should keep a hold until it is cleared, and refuse a withdrawal while one runs or is held', () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  expect(withdrawalHolds.get(key)).toBeUndefined();
  expect(withdrawalRefusal(withdrawalHolds.get(key))).toBeNull();

  withdrawalHolds.set(key, {
    state: 'running',
    text: null,
    submittedBalance: '9',
  });
  expect(withdrawalRefusal(withdrawalHolds.get(key))).toBe(
    'a withdrawal of this masternode is still running',
  );

  withdrawalHolds.set(key, {
    state: 'held',
    text: 'unknown',
    submittedBalance: '9',
  });
  expect(withdrawalRefusal(withdrawalHolds.get(key))).toContain(
    'may have gone through',
  );
  // Another masternode is not held.
  expect(
    withdrawalHolds.get(withdrawalHoldKey('m1', {}, DISPLAY)),
  ).toBeUndefined();

  withdrawalHolds.clear(key);
  expect(withdrawalHolds.get(key)).toBeUndefined();
});

test('should keep nothing of a withdrawal but its state, its text and the balance it was submitted on', () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  withdrawalHolds.set(key, {
    state: 'held',
    text: 'unknown',
    submittedBalance: '9',
  });

  expect(Object.keys(withdrawalHolds.get(key) ?? {}).sort()).toStrictEqual([
    'state',
    'submittedBalance',
    'text',
  ]);
});

test('should pass the typed role names on as they are, for the SDK to refuse what is not one', () => {
  expect(rolesOf('owner, ownerPayout')).toStrictEqual(['owner', 'ownerPayout']);
  expect(rolesOf(' voting ,,nonsense ')).toStrictEqual(['voting', 'nonsense']);
  expect(rolesOf('')).toStrictEqual([]);
});
