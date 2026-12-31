/**
 * The Shielded tab: each press makes one native call with the form's raw
 * values and the session's handles, and the two fill-ins (the parsed amount
 * and the reviewed recipient) only fill fields that stay editable.
 *
 * @format
 */

import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import { Action } from '../src/components/Action';
import {
  appRoot,
  inputValue,
  open,
  output,
  press,
  renderApp,
  settle,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';

const RECIPIENT = { identityId: 'cd'.repeat(32), address: 'ef'.repeat(43) };

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', 'i');
  await open('shielded');
});

afterEach(unmountApp);

test('bindShielded takes comma-separated numbers or JSON, and passes what is not a list unchanged', async () => {
  const typed = ['0, 1', '[2]', '[]', '["a", 1.5]', '7,,x', '[1,', ''];
  for (const accounts of typed) {
    await type('bindShielded-accounts-input', accounts);
    await press('bindShielded-button');
  }

  expect(nativeCalls()).toStrictEqual({
    bindShielded: [
      ['m', 'w', [0, 1]],
      ['m', 'w', [2]],
      ['m', 'w', []],
      ['m', 'w', ['a', 1.5]],
      ['m', 'w', [7, undefined, NaN]],
      ['m', 'w', '[1,'],
      ['m', 'w', undefined],
    ],
  });
  expect(output('bindShielded')).toStrictEqual({ call: 7, ok: true });
});

test('the sync calls pass the manager id, and the interval as typed', async () => {
  await type('setShieldedSyncInterval-seconds-input', ' 0');
  for (const call of [
    'startShieldedSync',
    'stopShieldedSync',
    'setShieldedSyncInterval',
    'syncShieldedNow',
  ]) {
    await press(`${call}-button`);
  }

  expect(nativeCalls()).toStrictEqual({
    startShieldedSync: [['m']],
    stopShieldedSync: [['m']],
    setShieldedSyncInterval: [['m', ' 0']],
    syncShieldedNow: [['m']],
  });
});

test('balances, activity and addresses use the session handles and show the result as it came', async () => {
  const balance = {
    walletId: 'w',
    revision: '3',
    state: {
      kind: 'ready',
      ordinarySpendableCredits: '100000000000',
      ordinaryReservedCredits: '0',
      ordinaryBalanceEstablished: true,
      accounts: [],
    },
  };
  nativeModule.shieldedBalance.mockResolvedValue(balance);
  nativeModule.shieldedActivity.mockResolvedValue([]);
  nativeModule.shieldedDefaultAddress.mockResolvedValue(null);
  nativeModule.prepareShieldedIdentityAddress.mockResolvedValue(
    'ef'.repeat(43),
  );
  nativeModule.shieldedIdentityBalance.mockResolvedValue({
    kind: 'unverified',
  });

  await type('shieldedDefaultAddress-account-input', '1');
  for (const call of [
    'shieldedBalance',
    'shieldedActivity',
    'shieldedDefaultAddress',
    'prepareShieldedIdentityAddress',
    'shieldedIdentityBalance',
  ]) {
    await press(`${call}-button`);
  }
  await type('shieldedDefaultAddress-account-input', '');
  await press('shieldedDefaultAddress-button');

  expect(nativeCalls()).toStrictEqual({
    shieldedBalance: [['m', 'w']],
    shieldedActivity: [['m', 'w']],
    shieldedDefaultAddress: [
      ['m', 'w', 1],
      ['m', 'w', undefined],
    ],
    prepareShieldedIdentityAddress: [['m', 'w', 'i']],
    shieldedIdentityBalance: [['m', 'w', 'i']],
  });
  expect(output('shieldedBalance')).toStrictEqual({
    call: 1,
    ok: true,
    value: balance,
  });
  expect(output('shieldedIdentityBalance')).toStrictEqual({
    call: 1,
    ok: true,
    value: { kind: 'unverified' },
  });
});

test('a tip: the parsed amount and the reviewed recipient fill the send form, which passes them unchanged', async () => {
  nativeModule.parseShieldedTipAmount.mockResolvedValue('50000000000');
  nativeModule.reviewShieldedTip.mockResolvedValue({
    recipient: RECIPIENT,
    change: { kind: 'new' },
    unresolved: false,
  });
  nativeModule.sendShieldedTip.mockResolvedValue(null);

  await type('parseShieldedTipAmount-text-input', '0.5');
  await press('parseShieldedTipAmount-button');
  expect(inputValue('sendShieldedTip-amount-input')).toBe('50000000000');

  await type('sendShieldedTip-sourceAccount-input', '0');
  await type('reviewShieldedTip-username-input', 'alice');
  await press('reviewShieldedTip-button');
  expect(
    JSON.parse(inputValue('sendShieldedTip-expectedRecipient-input')),
  ).toStrictEqual(RECIPIENT);

  await type('sendShieldedTip-username-input', 'alice');
  await press('sendShieldedTip-button');

  expect(nativeCalls()).toStrictEqual({
    parseShieldedTipAmount: [['m', '0.5']],
    reviewShieldedTip: [['m', 'w', { kind: 'account', account: 0 }, 'alice', null]],
    sendShieldedTip: [
      [
        'm',
        {
          walletId: 'w',
          source: { kind: 'account', account: 0 },
          username: 'alice',
          expectedRecipient: RECIPIENT,
          amount: '50000000000',
        },
      ],
    ],
  });
  expect(output('sendShieldedTip')).toStrictEqual({
    call: 1,
    ok: true,
    value: null,
  });
});

test('a tip from an identity, with every optional field and edited values, reaches native as typed', async () => {
  nativeModule.reviewShieldedTip.mockResolvedValue({
    recipient: RECIPIENT,
    change: { kind: 'unchanged' },
    unresolved: true,
  });

  await press('sendShieldedTip-sourceKind-identity');
  await type('reviewShieldedTip-username-input', 'Alice.dash');
  await type('reviewShieldedTip-contactIdentityId-input', 'c');
  await press('reviewShieldedTip-button');

  await type('sendShieldedTip-sourceAccount-input', '5');
  await type('sendShieldedTip-username-input', '');
  await type('sendShieldedTip-expectedRecipient-input', 'not json');
  await type('sendShieldedTip-contactIdentityId-input', 'c');
  await type('sendShieldedTip-amount-input', '-1');
  await type('sendShieldedTip-memo-input', 'thanks');
  await press('sendShieldedTip-button');

  await press('sendShieldedTip-sourceKind-account');
  await type('sendShieldedTip-sourceAccount-input', '');
  await type('sendShieldedTip-expectedRecipient-input', '');
  await press('sendShieldedTip-button');

  expect(nativeCalls()).toStrictEqual({
    reviewShieldedTip: [['m', 'w', { kind: 'identity', identityId: 'i' }, 'Alice.dash', 'c']],
    sendShieldedTip: [
      [
        'm',
        {
          walletId: 'w',
          source: { kind: 'identity', identityId: 'i' },
          username: '',
          expectedRecipient: 'not json',
          contactIdentityId: 'c',
          amount: '-1',
          memo: 'thanks',
        },
      ],
      [
        'm',
        {
          walletId: 'w',
          source: { kind: 'account' },
          username: '',
          contactIdentityId: 'c',
          amount: '-1',
          memo: 'thanks',
        },
      ],
    ],
  });
});

test('another payer drops the review, the recipient it filled and a review still running', async () => {
  const review = {
    recipient: RECIPIENT,
    change: { kind: 'maybePaid', recipient: RECIPIENT },
    unresolved: false,
  };
  nativeModule.reviewShieldedTip.mockResolvedValueOnce(review);
  await type('sendShieldedTip-sourceAccount-input', '0');
  await type('reviewShieldedTip-username-input', 'alice');
  await press('reviewShieldedTip-button');
  expect(inputValue('sendShieldedTip-expectedRecipient-input')).not.toBe('');

  // The epoch moves with the payer, not with the next render: `Action.test`
  // shows a call that settles in between is dropped.
  const epoch = () =>
    appRoot().find(
      node => node.type === Action && node.props.call === 'reviewShieldedTip',
    ).props.clearEpoch.current;
  const before = epoch();
  await type('sendShieldedTip-sourceAccount-input', '1');
  expect(epoch()).toBe(before + 1);
  expect(text('reviewShieldedTip-status')).toBe('idle');
  expect(text('reviewShieldedTip-output')).toBe('');
  expect(inputValue('sendShieldedTip-expectedRecipient-input')).toBe('');

  let finish: (value: unknown) => void = () => {};
  nativeModule.reviewShieldedTip.mockReturnValueOnce(
    new Promise(resolve => {
      finish = resolve;
    }),
  );
  await press('reviewShieldedTip-button');
  await press('sendShieldedTip-sourceKind-identity');
  await settle(() => finish(review));
  expect(text('reviewShieldedTip-output')).toBe('');
  expect(inputValue('sendShieldedTip-expectedRecipient-input')).toBe('');
});

test('a maybeSent tip rejection shows every raw field', async () => {
  nativeModule.sendShieldedTip.mockRejectedValue(
    Object.assign(new Error('spend unconfirmed'), {
      code: NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: 84,
        consensusCode: null,
        consensusKind: null,
        delivery: 'maybeSent',
        retryable: false,
        message: 'spend unconfirmed',
      },
    }),
  );

  await press('sendShieldedTip-button');

  expect(text('sendShieldedTip-status')).toBe('error');
  expect(output('sendShieldedTip')).toStrictEqual({
    call: 1,
    ok: false,
    error: {
      kind: 'DashSdkError',
      domain: 'wallet',
      code: 84,
      consensusCode: null,
      consensusKind: null,
      delivery: 'maybeSent',
      retryable: false,
      platformRefusal: false,
      message: 'spend unconfirmed',
    },
  });
});

test('transfer and shielding pass their fields raw, empty optional ones left out', async () => {
  await type('shieldedTransfer-account-input', '0');
  await type('shieldedTransfer-recipient-input', 'EF'.repeat(43));
  await type('shieldedTransfer-amount-input', '1000');
  await press('shieldedTransfer-button');
  await type('shieldedTransfer-account-input', 'x');
  await type('shieldedTransfer-memo-input', 'm1');
  await press('shieldedTransfer-button');

  await type('shieldFromPlatformAddress-shieldedAccount-input', '0');
  await type('shieldFromPlatformAddress-paymentAccount-input', '1.5');
  await type('shieldFromPlatformAddress-amount-input', '');
  await press('shieldFromPlatformAddress-button');

  await type('shieldFromIdentity-amount-input', '200000');
  await press('shieldFromIdentity-button');

  expect(nativeCalls()).toStrictEqual({
    shieldedTransfer: [
      [
        'm',
        {
          walletId: 'w',
          account: 0,
          recipient: 'EF'.repeat(43),
          amount: '1000',
        },
      ],
      [
        'm',
        {
          walletId: 'w',
          account: NaN,
          recipient: 'EF'.repeat(43),
          amount: '1000',
          memo: 'm1',
        },
      ],
    ],
    shieldFromPlatformAddress: [
      [
        'm',
        { walletId: 'w', shieldedAccount: 0, paymentAccount: 1.5, amount: '' },
      ],
    ],
    shieldFromIdentity: [
      ['m', { walletId: 'w', identityId: 'i', amount: '200000' }],
    ],
  });
});
