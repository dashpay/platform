/**
 * The names screens' own logic: the fill-ins (contest fund, give-up
 * document, prices), the rows that open a name, the app-kept main name and
 * the marketplace trade hold. Each press is still one native call.
 *
 * @format
 */

import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import {
  allByTestId,
  inputValue,
  isShown,
  open,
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

function rejection(delivery: string | null) {
  return Object.assign(new Error('refused'), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'wallet',
      code: 1,
      consensusCode: null,
      consensusKind: null,
      delivery,
      retryable: false,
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

afterEach(unmountApp);

test('should match a main name by its homograph-safe form, as SwiftExampleApp does', () => {
  expect(normalizeLabel('AliCe-OIL')).toBe('a11ce-011');
  expect(isMainName('a11ce', 'Alice')).toBe(true);
  expect(isMainName('alicia', 'Alice')).toBe(false);
  expect(isMainName('alice', undefined)).toBe(false);
  expect(isMainName('alice', '')).toBe(false);
});

test('should fill maxContestFund from the contest fund, and pass what the field then holds', async () => {
  nativeModule.dpnsContestFundToJoin.mockResolvedValue('10000000000');
  nativeModule.registerDpnsName.mockResolvedValue('alice.dash');
  await open('dpns-register');
  await type('registerName-name-input', 'alice');

  await press('dpnsContestFundToJoin-button');
  expect(inputValue('registerDpnsName-maxContestFund-input')).toBe('10000000000');
  expect(text('registerName-contest-status')).toMatch(/^Contested/);

  await type('registerDpnsName-maxContestFund-input', '');
  await press('registerDpnsName-button');

  expect(nativeCalls()).toStrictEqual({
    dpnsContestFundToJoin: [['m', 'alice']],
    registerDpnsName: [['m', 'w', 'i', 'alice', null]],
  });
});

test('should leave maxContestFund empty for a name that joins no contest, and show the normalized form', async () => {
  nativeModule.dpnsContestFundToJoin.mockResolvedValue(null);
  nativeModule.dpnsCheckAvailability.mockResolvedValue({
    available: true,
    valid: true,
    isContested: false,
    normalizedLabel: 'a11ce-long-name',
    message: 'available',
  });
  await open('dpns-register');
  await type('registerName-name-input', 'alice-long-name');

  await press('dpnsContestFundToJoin-button');
  await press('dpnsCheckAvailability-button');

  expect(inputValue('registerDpnsName-maxContestFund-input')).toBe('');
  expect(text('registerName-availability')).toBe('Available (stored as a11ce-long-name.dash)');
  expect(text('registerName-contest-status')).toBe('Regular name: no contest.');
});

test('should open a stored name to give it up, and clear the main name it was', async () => {
  nativeModule.identityDpnsNames.mockResolvedValue([storedName('Alice'), storedName('Bob')]);
  nativeModule.dpnsNameGiveUpChoices.mockResolvedValue({ documentId: DOC, canDelete: false, canTombstone: true });
  nativeModule.giveUpDpnsName.mockResolvedValue({ documentId: DOC, method: 'tombstone', tombstoneId: OWNER });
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

test('should hold trades after one that may still execute, until released, and not after one that sent nothing', async () => {
  await open('dpns-marketplace-name', { name: 'alice', priceCredits: '5000' });

  nativeModule.purchaseDpnsName.mockRejectedValueOnce(rejection('notSent'));
  await press('purchaseDpnsName-button');
  expect(shown('tradeHold-text')).toBe(false);

  nativeModule.purchaseDpnsName.mockRejectedValueOnce(rejection('maybeSent'));
  await press('purchaseDpnsName-button');
  expect(text('tradeHold-text')).toMatch(/^purchaseDpnsName alice may still execute/);
  expect(nativeCalls().purchaseDpnsName).toStrictEqual([
    ['m', 'w', 'i', 'alice', '5000'],
    ['m', 'w', 'i', 'alice', '5000'],
  ]);

  await press('tradeHold-release-button');
  expect(shown('tradeHold-text')).toBe(false);
});
