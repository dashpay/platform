/**
 * The names screens' own logic: the fill-ins (give-up document, prices),
 * the rows that open a name, the app-kept main name, and the guards the
 * reference apps have: Register only after a positive check, give-up
 * methods the network allows, and the marketplace trade hold. A guard that
 * refuses makes no native call; every other press is one native call.
 *
 * @format
 */

import { Platform } from 'react-native';
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import {
  allByTestId,
  inputValue,
  isShown,
  open,
  output,
  press,
  renderApp,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import { registerCap, registerRefusal } from '../src/screens/names/registration';
import { isMainName, normalizeLabel } from '../src/screens/names/state';

const DOC = 'dd'.repeat(32);
const OWNER = 'bb'.repeat(32);

function storedName(label: string) {
  return {
    label,
    normalizedLabel: normalizeLabel(label),
    parentDomainName: 'dash',
    normalizedParentDomainName: 'dash',
    acquiredAt: '0',
    documentId: null,
    priceCredits: null,
    saleStatus: null,
    counterpartyId: null,
  };
}

function rejection(delivery: string | null, platformRefusal = false) {
  return Object.assign(new Error('refused'), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'wallet',
      code: 1,
      consensusCode: platformRefusal ? 40706 : null,
      consensusKind: platformRefusal ? 'state' : null,
      delivery,
      retryable: false,
      platformRefusal,
      message: 'refused',
    },
  });
}

function shown(testID: string): boolean {
  return allByTestId(testID).filter(isShown).length > 0;
}

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', 'i');
});

afterEach(() => {
  jest.restoreAllMocks();
  return unmountApp();
});

const AVAILABLE = {
  available: true,
  valid: true,
  isContested: false,
  normalizedLabel: 'a11ce',
  message: 'available',
};

test('should match a main name as Rust does: homograph-safe labels, with or without .dash', () => {
  expect(normalizeLabel('AliCe-OIL')).toBe('a11ce-011');
  expect(isMainName('a11ce', 'Alice')).toBe(true);
  expect(isMainName('Alice.dash', 'Alice')).toBe(true);
  expect(isMainName('alice', 'a11ce.DASH')).toBe(true);
  // One suffix is dropped, as in Rust: `Alice.dash.dash` is the label `Alice.dash`.
  expect(isMainName('Alice.dash.dash', 'Alice.dash')).toBe(false);
  expect(isMainName('Alice.dash.dash', 'Alice.dash.dash')).toBe(true);
  expect(isMainName('alice.dashx', 'Alice')).toBe(false);
  expect(isMainName('alicia', 'Alice')).toBe(false);
  expect(isMainName('alice', undefined)).toBe(false);
  expect(isMainName('alice', '')).toBe(false);
  expect(isMainName('.dash', '.dash')).toBe(false);
});

test('should allow Register only after a positive check of the name entered, and on iOS its fund read', () => {
  const ok = { name: 'alice', value: AVAILABLE };
  const fund = { name: 'alice', value: '10000000000' };
  expect(registerRefusal('', undefined, undefined, true)).toBe('enter a name first');
  expect(registerRefusal('alice', undefined, fund, true)).toBe('check this name first');
  expect(registerRefusal('alice', { name: 'bob', value: AVAILABLE }, fund, true)).toBe('check this name first');
  expect(registerRefusal('alice', { name: 'alice', value: { ...AVAILABLE, available: false } }, fund, true)).toBe(
    'the last check found this name not available',
  );
  expect(registerRefusal('alice', ok, undefined, true)).toBe('read the fund to join first');
  expect(registerRefusal('alice', ok, { name: 'bob', value: null }, true)).toBe('read the fund to join first');
  expect(registerRefusal('alice', ok, fund, true)).toBeUndefined();
  // Android: the Kotlin SDK has no fund read, so none is waited for.
  expect(registerRefusal('alice', ok, undefined, false)).toBeUndefined();

  expect(registerCap('alice', fund)).toBe('10000000000');
  expect(registerCap('alice', { name: 'alice', value: null })).toBeUndefined();
  expect(registerCap('alice', { name: 'bob', value: '1' })).toBeUndefined();
  expect(registerCap('alice', undefined)).toBeUndefined();
});

test('should refuse Register without a call until the name is checked and its fund read, then cap it at that fund', async () => {
  nativeModule.dpnsCheckAvailability.mockResolvedValue({ ...AVAILABLE, valid: null, isContested: null, normalizedLabel: null, message: null });
  nativeModule.dpnsContestFundToJoin.mockResolvedValue('10000000000');
  nativeModule.registerDpnsName.mockResolvedValue('alice.dash');
  await open('dpns-register');
  await type('registerName-name-input', 'alice');

  await press('registerName-register-button');
  expect(text('registerName-register-status')).toBe('error');
  expect(text('registerName-refusal')).toBe('Not yet: check this name first.');

  await press('dpnsCheckAvailability-button');
  await press('registerName-register-button');
  expect(text('registerName-refusal')).toBe('Not yet: read the fund to join first.');

  await press('dpnsContestFundToJoin-button');
  expect(text('registerName-contest-status')).toMatch(/^Contested/);
  expect(shown('registerName-refusal')).toBe(false);

  // Another name entered: the results read for alice say nothing about it.
  await type('registerName-name-input', 'bob');
  await press('registerName-register-button');
  expect(text('registerName-refusal')).toBe('Not yet: check this name first.');
  await type('registerName-name-input', 'alice');

  await press('registerName-register-button');
  expect(text('registerName-register-status')).toBe('ok');
  expect(text('registerName-success')).toMatch(/^Started or joined the contest for alice/);
  expect(nativeCalls()).toStrictEqual({
    dpnsCheckAvailability: [['m', 'alice']],
    dpnsContestFundToJoin: [['m', 'alice']],
    registerDpnsName: [['m', 'w', 'i', 'alice', '10000000000']],
  });
});

test('should refuse Register for a name the check found taken', async () => {
  nativeModule.dpnsCheckAvailability.mockResolvedValue({ ...AVAILABLE, available: false, message: 'taken' });
  nativeModule.dpnsContestFundToJoin.mockResolvedValue(null);
  await open('dpns-register');
  await type('registerName-name-input', 'alice');
  await press('dpnsCheckAvailability-button');
  await press('dpnsContestFundToJoin-button');

  await press('registerName-register-button');

  expect(text('registerName-availability')).toBe('taken (stored as a11ce.dash)');
  expect(text('registerName-refusal')).toBe('Not yet: the last check found this name not available.');
  expect(nativeCalls().registerDpnsName).toBeUndefined();
});

test('should register a name that joins no contest with no cap, and show the normalized form', async () => {
  nativeModule.dpnsContestFundToJoin.mockResolvedValue(null);
  nativeModule.dpnsCheckAvailability.mockResolvedValue({ ...AVAILABLE, normalizedLabel: 'a11ce-long-name' });
  nativeModule.registerDpnsName.mockResolvedValue('alice-long-name.dash');
  await open('dpns-register');
  await type('registerName-name-input', 'alice-long-name');

  await press('dpnsContestFundToJoin-button');
  await press('dpnsCheckAvailability-button');
  await press('registerName-register-button');

  expect(text('registerName-availability')).toBe('Available (stored as a11ce-long-name.dash)');
  expect(text('registerName-contest-status')).toBe('Regular name: no contest.');
  expect(text('registerName-success')).toBe('Registered alice-long-name.dash');
  expect(nativeCalls().registerDpnsName).toStrictEqual([['m', 'w', 'i', 'alice-long-name', null]]);
});

test('should register on Android after the check alone, with no cap', async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  nativeModule.dpnsCheckAvailability.mockResolvedValue(AVAILABLE);
  await open('dpns-register');
  await type('registerName-name-input', 'alice');

  await press('dpnsCheckAvailability-button');
  await press('registerName-register-button');

  expect(nativeCalls().registerDpnsName).toStrictEqual([['m', 'w', 'i', 'alice', null]]);
});

test('should make the raw registration call with what is typed, on the DPNS transitions screen', async () => {
  await open('dpns-transitions');
  await type('registerDpnsName-name-input', 'alice');
  await type('registerDpnsName-maxContestFund-input', '5');

  await press('registerDpnsName-button');

  expect(nativeCalls()).toStrictEqual({ registerDpnsName: [['m', 'w', 'i', 'alice', '5']] });
});

test('should make the raw registration with its evidence, each step as native gave it, in send order', async () => {
  const waited = (step: string, height: string) => ({
    step,
    wait: {
      kind: 'waited',
      evidence: {
        guarantee: { type: 'affectedState' },
        executionProved: true,
        ownerBalance: '897000',
        metadata: {
          height, coreChainLockedHeight: 7, epoch: 3, timeMs: '1800000000046', protocolVersion: 16, chainId: 'dash-test-1',
        },
        receipt: { blockHeight: height, code: 0, gasUsed: '2100' },
        stateBeforeBlock: { type: 'notInResponse' },
      },
    },
  });
  const written = {
    value: 'alice.dash',
    evidence: {
      kind: 'available',
      steps: [
        waited('dpns_expiring_preorder_delete', '44'),
        { step: 'dpns_preorder', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } },
        waited('dpns_domain', '46'),
      ],
    },
  };
  nativeModule.registerDpnsNameWithWaitResult.mockResolvedValue(written);
  await open('dpns-transitions');
  await type('registerDpnsName-name-input', 'alice');

  await press('registerDpnsNameWithWaitResult-button');

  // The same arguments as the plain call, from the fields it shares with it.
  expect(nativeCalls()).toStrictEqual({ registerDpnsNameWithWaitResult: [['m', 'w', 'i', 'alice', null]] });
  expect(output('registerDpnsNameWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: written });
});

test('should refuse a give-up with its evidence by the same rule, with no call, when the network allows no method', async () => {
  nativeModule.dpnsNameGiveUpChoices.mockResolvedValueOnce({ documentId: DOC, canDelete: false, canTombstone: false });
  await open('dpns-name', { name: 'alice' });
  await press('dpnsNameGiveUpChoices-button');

  await press('giveUpDpnsNameWithWaitResult-button');

  expect(text('giveUpDpnsNameWithWaitResult-status')).toBe('error');
  expect(nativeCalls().giveUpDpnsNameWithWaitResult).toBeUndefined();
});

test('should open a stored name to give it up, and clear the main name it was', async () => {
  nativeModule.identityDpnsNames.mockResolvedValue([storedName('Alice'), storedName('Bob')]);
  nativeModule.dpnsNameGiveUpChoices.mockResolvedValue({ documentId: DOC, canDelete: false, canTombstone: true });
  nativeModule.giveUpDpnsName.mockResolvedValue({ documentId: DOC, method: 'tombstone', tombstoneId: OWNER });
  nativeModule.dpnsGiveUpClearsMainName.mockResolvedValue(true);
  await open('dpns-identity-names');
  await press('identityDpnsNames-button');
  expect(text('identityNames-main-name')).toBe('Main name: none');

  // The main name is picked among the names listed.
  await press('identityNames-select-main-button');
  expect(shownTestIds().has('screen-dpns-select-main-name')).toBe(true);
  await press('selectMainName-row-1');
  expect(text('selectMainName-current')).toBe('Main name: Alice.dash');
  await press('back-button');
  expect(text('identityNames-main-name')).toBe('Main name: Alice.dash');

  await press('identityDpnsNames-row-0');
  expect(shownTestIds().has('screen-dpns-name')).toBe(true);
  expect(inputValue('giveUpName-name-input')).toBe('Alice');
  // The SDK says whether the pick names this name.
  expect(shown('giveUpName-main-name-notice')).toBe(false);
  await press('dpnsGiveUpClearsMainName-button');
  expect(nativeCalls().dpnsGiveUpClearsMainName).toStrictEqual([['m', 'Alice', 'Alice']]);
  expect(shown('giveUpName-main-name-notice')).toBe(true);

  await press('dpnsNameGiveUpChoices-button');
  expect(inputValue('giveUpDpnsName-expectedDocumentId-input')).toBe(DOC);
  await press('giveUpDpnsName-button');

  expect(nativeCalls().giveUpDpnsName).toStrictEqual([
    ['m', 'w', { ownerIdentityId: 'i', name: 'Alice', expectedDocumentId: DOC, method: 'tombstone' }],
  ]);
  expect(shown('giveUpName-main-name-notice')).toBe(false);
  await press('back-button');
  expect(text('identityNames-main-name')).toBe('Main name: none');
});

test('should offer only the give-up methods the network allows, and refuse when it allows none', async () => {
  nativeModule.dpnsNameGiveUpChoices.mockResolvedValueOnce({ documentId: DOC, canDelete: true, canTombstone: false });
  await open('dpns-name', { name: 'alice' });
  expect(shown('giveUpDpnsName-method-delete')).toBe(true);
  expect(shown('giveUpDpnsName-method-tombstone')).toBe(true);

  await press('dpnsNameGiveUpChoices-button');
  expect(shown('giveUpDpnsName-method-delete')).toBe(true);
  expect(shown('giveUpDpnsName-method-tombstone')).toBe(false);

  nativeModule.dpnsNameGiveUpChoices.mockResolvedValueOnce({ documentId: DOC, canDelete: false, canTombstone: false });
  await press('dpnsNameGiveUpChoices-button');
  expect(shown('giveUpDpnsName-method-delete')).toBe(false);
  expect(text('giveUpDpnsName-no-method')).toBe('The network accepts no way to give up this name.');

  await press('giveUpDpnsName-button');
  expect(text('giveUpDpnsName-status')).toBe('error');
  expect(nativeCalls().giveUpDpnsName).toBeUndefined();
});

test('should clear the main name when the SDK says so after the give-up', async () => {
  nativeModule.identityDpnsNames.mockResolvedValue([storedName('Alice')]);
  nativeModule.dpnsNameGiveUpChoices.mockResolvedValue({ documentId: DOC, canDelete: true, canTombstone: true });
  nativeModule.giveUpDpnsName.mockResolvedValue({ documentId: DOC, method: 'delete', tombstoneId: null });
  nativeModule.dpnsGiveUpClearsMainName.mockResolvedValue(true);
  await open('dpns-identity-names');
  await press('identityDpnsNames-button');
  await press('identityNames-select-main-button');
  await press('selectMainName-row-1');
  await press('back-button');
  await press('identityDpnsNames-row-0');

  await press('dpnsNameGiveUpChoices-button');
  await press('giveUpDpnsName-button');
  // Not asked yet: the pick stays until the Kotlin SDK says it names this name.
  await press('back-button');
  expect(text('identityNames-main-name')).toBe('Main name: Alice.dash');

  await press('identityDpnsNames-row-0');
  await press('dpnsNameGiveUpChoices-button');
  await press('giveUpDpnsName-button');
  await press('dpnsGiveUpClearsMainName-button');
  await press('back-button');

  expect(text('identityNames-main-name')).toBe('Main name: none');
  expect(nativeCalls().dpnsGiveUpClearsMainName).toStrictEqual([['m', 'Alice', 'Alice']]);
});

test('should open a search result with its price as the expected price', async () => {
  nativeModule.searchDpnsMarketplace.mockResolvedValue([
    {
      documentId: DOC,
      ownerId: OWNER,
      recordsIdentityId: OWNER,
      label: 'Alice',
      normalizedLabel: 'a11ce',
      priceCredits: '150000000000',
      createdAtMs: null,
      updatedAtMs: null,
      transferredAtMs: null,
    },
  ]);
  await open('dpns-marketplace');
  await press('searchDpnsMarketplace-button');
  expect(nativeCalls().searchDpnsMarketplace).toStrictEqual([['m', 'w', '', null, null]]);

  await press('searchDpnsMarketplace-row-0');

  expect(shownTestIds().has('screen-dpns-marketplace-name')).toBe(true);
  expect(inputValue('marketplaceName-name-input')).toBe('Alice');
  expect(inputValue('purchaseDpnsName-expectedPriceCredits-input')).toBe('150000000000');
  expect(inputValue('purchaseDpnsName-purchaserIdentityId-input')).toBe('i');
});

test('should hold trades after one that may still execute, refusing every trade until released, and not after one that sent nothing', async () => {
  await open('dpns-marketplace-name', { name: 'alice', priceCredits: '5000' });

  nativeModule.purchaseDpnsName.mockRejectedValueOnce(rejection('notSent'));
  await press('purchaseDpnsName-button');
  expect(shown('tradeHold-text')).toBe(false);

  nativeModule.purchaseDpnsName.mockRejectedValueOnce(rejection('maybeSent'));
  await press('purchaseDpnsName-button');
  expect(text('tradeHold-text')).toMatch(/^purchaseDpnsName alice may still execute/);

  // Every trade is refused without a call while the hold is set.
  for (const call of ['purchaseDpnsName', 'setDpnsNamePrice', 'delistDpnsName', 'transferDpnsName']) {
    await press(`${call}-button`);
    expect(text(`${call}-status`)).toBe('error');
    expect(text(`${call}-output`)).toMatch(/trades are on hold: purchaseDpnsName alice may still execute/);
  }
  expect(nativeCalls()).toStrictEqual({
    purchaseDpnsName: [
      ['m', 'w', 'i', 'alice', '5000'],
      ['m', 'w', 'i', 'alice', '5000'],
    ],
  });

  await press('tradeHold-release-button');
  expect(shown('tradeHold-text')).toBe(false);
  await press('delistDpnsName-button');
  expect(nativeCalls().delistDpnsName).toStrictEqual([['m', 'w', 'i', 'alice']]);
});

test("should say Platform refused a held trade the package marked, and hold every trade the same way", async () => {
  await open('dpns-marketplace-name', { name: 'alice', priceCredits: '5000' });

  nativeModule.purchaseDpnsName.mockRejectedValueOnce(rejection('maybeSent', true));
  await press('purchaseDpnsName-button');
  expect(text('tradeHold-text')).toBe(
    'purchaseDpnsName alice: Platform refused this (consensus error code 40706). Check before trying again. ' +
      '(refused) Until the hold is released, every trade is refused.',
  );
  expect(text('tradeHold-text')).not.toMatch(/may still execute/);

  await press('delistDpnsName-button');
  expect(text('delistDpnsName-status')).toBe('error');
  expect(nativeCalls().delistDpnsName).toBeUndefined();

  await press('tradeHold-release-button');
  expect(shown('tradeHold-text')).toBe(false);
});

test('should keep the trade hold across the marketplace screens, and drop it when the last one closes', async () => {
  await open('dpns-marketplace');
  await open('dpns-marketplace-name', { name: 'alice' });
  nativeModule.delistDpnsName.mockRejectedValueOnce(rejection('maybeSent'));
  await press('delistDpnsName-button');

  // Back on the list, which is still open: the hold is kept and shown.
  await press('back-button');
  expect(text('tradeHold-text')).toMatch(/^delistDpnsName alice may still execute/);

  await press('back-button');
  await open('dpns-marketplace');
  expect(shown('tradeHold-text')).toBe(false);
});
