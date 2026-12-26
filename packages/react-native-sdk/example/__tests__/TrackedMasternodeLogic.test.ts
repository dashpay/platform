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
  newWithdrawalAttempt,
  proTxHashShort,
  RELEASE_DIALOG_TEXT,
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

test('should start an attempt only while the masternode has no hold, running or held', () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  expect(withdrawalHolds.get(key)).toBeUndefined();
  expect(withdrawalRefusal(withdrawalHolds.get(key))).toBeNull();

  const first = newWithdrawalAttempt('9');
  expect(withdrawalHolds.acquire(key, first)).toBe(true);
  expect(withdrawalHolds.get(key)).toBe(first);
  expect(withdrawalRefusal(withdrawalHolds.get(key))).toBe(
    'a withdrawal of this masternode is still running',
  );

  // A second attempt while the first runs: refused, nothing changed.
  const second = newWithdrawalAttempt('9');
  expect(withdrawalHolds.acquire(key, second)).toBe(false);
  expect(withdrawalHolds.acquire(key, first)).toBe(false);
  expect(withdrawalHolds.get(key)).toBe(first);

  // And while its outcome is not known.
  const held = withdrawalHolds.markHeld(key, first, 'unknown');
  expect(held).toStrictEqual({
    state: 'held',
    text: 'unknown',
    submittedBalance: '9',
  });
  expect(withdrawalHolds.acquire(key, second)).toBe(false);
  expect(withdrawalHolds.get(key)).toBe(held);
  expect(withdrawalRefusal(withdrawalHolds.get(key))).toContain(
    'may have gone through',
  );

  // Another masternode is not held.
  const other = withdrawalHoldKey('m1', {}, DISPLAY);
  expect(withdrawalHolds.get(other)).toBeUndefined();
  expect(withdrawalHolds.acquire(other, second)).toBe(true);
});

test('should refuse to start an attempt from a hold that is not a new attempt', () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);

  expect(
    withdrawalHolds.acquire(key, {
      state: 'held',
      text: 'unknown',
      submittedBalance: null,
    }),
  ).toBe(false);
  expect(withdrawalHolds.get(key)).toBeUndefined();
});

test("should let an attempt's end change only that attempt's own hold", () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  const a = newWithdrawalAttempt('9');
  withdrawalHolds.acquire(key, a);
  // The same fields, another attempt: holds are compared by identity.
  const stranger = newWithdrawalAttempt('9');

  expect(withdrawalHolds.settle(key, stranger)).toBe(false);
  expect(withdrawalHolds.markHeld(key, stranger, 'unknown')).toBeNull();
  expect(withdrawalHolds.get(key)).toBe(a);

  expect(withdrawalHolds.settle(key, a)).toBe(true);
  expect(withdrawalHolds.get(key)).toBeUndefined();
  // Settled once: a second end of the same attempt changes nothing.
  expect(withdrawalHolds.settle(key, a)).toBe(false);
  expect(withdrawalHolds.markHeld(key, a, 'late')).toBeNull();
  expect(withdrawalHolds.get(key)).toBeUndefined();
});

test("should not let a late completion of one attempt clear or replace another attempt's hold", () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  const a = newWithdrawalAttempt('9');
  withdrawalHolds.acquire(key, a);
  // A's hold is gone before A ends, and B holds the masternode.
  withdrawalHolds.reset();
  const b = newWithdrawalAttempt('5');
  expect(withdrawalHolds.acquire(key, b)).toBe(true);

  // A succeeds late, or ends late with an outcome that is not known.
  expect(withdrawalHolds.settle(key, a)).toBe(false);
  expect(withdrawalHolds.markHeld(key, a, "A's outcome")).toBeNull();
  expect(withdrawalHolds.get(key)).toBe(b);

  // The same when B's outcome is the one not known.
  const heldB = withdrawalHolds.markHeld(key, b, "B's outcome");
  expect(withdrawalHolds.settle(key, a)).toBe(false);
  expect(withdrawalHolds.markHeld(key, a, "A's outcome")).toBeNull();
  expect(withdrawalHolds.get(key)).toBe(heldB);
  expect(withdrawalHolds.get(key)?.text).toBe("B's outcome");
});

test('should release only the held withdrawal that was shown, and nothing for a stale one', () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  const a = newWithdrawalAttempt('9');
  withdrawalHolds.acquire(key, a);

  // A withdrawal that still runs is not released.
  expect(withdrawalHolds.release(key, a)).toBe(false);
  expect(withdrawalHolds.get(key)).toBe(a);

  const heldA = withdrawalHolds.markHeld(key, a, "A's outcome")!;
  // Not by a copy of what was shown, and not under another masternode.
  expect(withdrawalHolds.release(key, { ...heldA })).toBe(false);
  expect(
    withdrawalHolds.release(withdrawalHoldKey('m1', {}, DISPLAY), heldA),
  ).toBe(false);
  expect(withdrawalHolds.get(key)).toBe(heldA);

  expect(withdrawalHolds.release(key, heldA)).toBe(true);
  expect(withdrawalHolds.get(key)).toBeUndefined();

  // A later withdrawal is held: the earlier one, shown before, releases nothing.
  const b = newWithdrawalAttempt('5');
  withdrawalHolds.acquire(key, b);
  const heldB = withdrawalHolds.markHeld(key, b, "B's outcome");
  expect(withdrawalHolds.release(key, heldA)).toBe(false);
  expect(withdrawalHolds.get(key)).toBe(heldB);
});

test("should change a masternode's token with every change to its hold, and no other masternode's", () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  const other = withdrawalHoldKey('m1', {}, DISPLAY);
  const seen = [withdrawalHolds.changes(key)];
  const otherAtStart = withdrawalHolds.changes(other);
  const a = newWithdrawalAttempt('9');

  withdrawalHolds.acquire(key, a);
  seen.push(withdrawalHolds.changes(key));
  const held = withdrawalHolds.markHeld(key, a, 'unknown')!;
  seen.push(withdrawalHolds.changes(key));
  withdrawalHolds.release(key, held);
  seen.push(withdrawalHolds.changes(key));
  const b = newWithdrawalAttempt('9');
  withdrawalHolds.acquire(key, b);
  seen.push(withdrawalHolds.changes(key));
  withdrawalHolds.settle(key, b);
  seen.push(withdrawalHolds.changes(key));

  expect(new Set(seen).size).toBe(seen.length);
  expect(withdrawalHolds.changes(other)).toBe(otherAtStart);

  // A refused start, end or release changes nothing.
  const before = withdrawalHolds.changes(key);
  withdrawalHolds.settle(key, a);
  withdrawalHolds.markHeld(key, a, 'late');
  withdrawalHolds.release(key, held);
  expect(withdrawalHolds.changes(key)).toBe(before);
});

test('should keep nothing of a withdrawal but its state, its text and the balance it was submitted on', () => {
  const key = withdrawalHoldKey('m1', {}, WIRE);
  const attempt = newWithdrawalAttempt('9');
  withdrawalHolds.acquire(key, attempt);
  const held = withdrawalHolds.markHeld(key, attempt, 'unknown');

  for (const hold of [attempt, held]) {
    expect(Object.keys(hold ?? {}).sort()).toStrictEqual([
      'state',
      'submittedBalance',
      'text',
    ]);
  }
});

test('should offer only the payout on Core as evidence for a release, and say a balance change proves nothing', () => {
  expect(RELEASE_DIALOG_TEXT).toBe(
    'Release only after checking whether the withdrawal went through, for example by ' +
      'confirming the payout on Core. A balance change alone does not prove the outcome. ' +
      'A new withdrawal may otherwise pay twice.',
  );
  expect(RELEASE_DIALOG_TEXT).not.toContain('went down');
});

test('should pass the typed role names on as they are, for the SDK to refuse what is not one', () => {
  expect(rolesOf('owner, ownerPayout')).toStrictEqual(['owner', 'ownerPayout']);
  expect(rolesOf(' voting ,,nonsense ')).toStrictEqual(['voting', 'nonsense']);
  expect(rolesOf('')).toStrictEqual([]);
});
