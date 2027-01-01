/**
 * The Platform address screens: each press makes one native call with the
 * form's values and the session's handles; list rows open their detail
 * screens with the values the next call needs; and the app logic the
 * reference apps keep in their own code (fee rates, outpoints, top-up
 * stages) gives what they give.
 *
 * @format
 */

import {
  inputValue,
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
import type { AssetLockRow } from '@dashevo/react-native-sdk';
import { RESULTS } from '../jest/results/addresses';
import {
  fibonacciFeeRates,
  isResumableTopUp,
  outPointOf,
  SPV_FIRST,
  statusLabel,
  storageBytesOf,
  SYNC_FIRST,
  topUpStage,
} from '../src/screens/addresses/common';
import { linesOf } from '../src/screens/addresses/AddressQueriesScreen';
import { amountWarning } from '../src/screens/addresses/TransferScreen';
import { preflightSummary } from '../src/screens/addresses/WithdrawScreen';

const HASH = '11'.repeat(20);

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
});

afterEach(unmountApp);

describe('the app logic of the address screens', () => {
  test('should offer the non-zero Fibonacci fee rates up to the ceiling, as the reference apps do', () => {
    expect(fibonacciFeeRates(10_000)).toStrictEqual([
      1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987, 1597, 2584,
      4181, 6765,
    ]);
    expect(fibonacciFeeRates(0)).toStrictEqual([]);
  });

  test('should turn a stored outpoint into its display-order txid and the output index', () => {
    const display = `${'00'.repeat(31)}ff`;
    expect(outPointOf(`${display}:3`)).toStrictEqual({
      txid: display,
      vout: 3,
    });
    expect(outPointOf(`${display.toUpperCase()}:0`)?.txid).toBe(display);
    expect(outPointOf('ab:0')).toBeNull();
    expect(outPointOf(`${display}`)).toBeNull();
  });

  test('should list as resumable every address top-up but a consumed, drain-completed or refunded one, a built one included', () => {
    const resumable = [0, 1, 2, 3, 4, 5, 6, 7].map(statusRaw =>
      isResumableTopUp({ fundingTypeRaw: 4, statusRaw }),
    );
    expect(resumable).toStrictEqual([
      true,
      true,
      true,
      true,
      false,
      true,
      false,
      false,
    ]);
    expect(isResumableTopUp({ fundingTypeRaw: 0, statusRaw: 2 })).toBe(false);
    expect(isResumableTopUp({ fundingTypeRaw: 5, statusRaw: 2 })).toBe(false);
    expect(topUpStage(1)).toContain('waiting');
    expect(topUpStage(4)).toContain('Done');
    expect(statusLabel(7)).toBe('Refunded');
    expect(topUpStage(7)).toContain('back to this wallet');
  });

  test('should build the storage bytes of a hash address, and read the form helpers', () => {
    expect(storageBytesOf(0, HASH)).toBe(`00${HASH}`);
    expect(storageBytesOf(1, HASH)).toBe(`01${HASH}`);
    expect(linesOf(' a \n\n b\n')).toStrictEqual(['a', 'b']);
    expect(
      amountWarning('10', { minInput: '100', minOutput: '500' }),
    ).toContain('500');
    expect(amountWarning('500', { minInput: '100', minOutput: '500' })).toBe(
      '',
    );
    expect(amountWarning('x', { minInput: '1', minOutput: '1' })).toBe('');
    expect(preflightSummary(null)).toBe('no preflight yet');
  });
});

describe('the address screens', () => {
  test('should open a stored address and carry it to the transfer form', async () => {
    nativeModule.platformAddresses.mockResolvedValue(RESULTS.platformAddresses);
    nativeModule.transferPlatformCredits.mockResolvedValue([]);
    await open('platformAddresses');

    await press('platformAddresses-button');
    await press('platformAddresses-rows-0');

    expect(shownTestIds().has('screen-platformAddressDetail')).toBe(true);
    expect(text('platformAddressDetail-addressHash')).toBe(HASH);
    expect(text('platformAddressDetail-storageBytes')).toBe(`00${HASH}`);

    await press('platformAddressDetail-transfer-button');
    expect(inputValue('transferPlatformCredits-hash-input')).toBe(HASH);
    expect(
      inputValue('transferPlatformCreditsToDestinations-destination-input'),
    ).toBe(`00${HASH}`);

    await type('transferPlatformCredits-credits-input', '700000');
    await press('transferPlatformCredits-button');

    expect(nativeCalls()).toStrictEqual({
      platformAddresses: [['m', 'w']],
      transferPlatformCredits: [
        ['m', 'w', 0, [{ addressType: 0, hash: HASH, credits: '700000' }]],
      ],
    });
  });

  test('should fill the fee rate and the own Core address, then withdraw with them', async () => {
    nativeModule.defaultWithdrawalCoreFeePerByte.mockResolvedValue(144);
    nativeModule.nextCoreReceiveAddress.mockResolvedValue('yCore');
    nativeModule.withdrawPlatformCredits.mockResolvedValue([]);
    await open('withdrawPlatformCredits');

    await press('defaultWithdrawalCoreFeePerByte-button');
    await press('nextCoreReceiveAddress-button');
    await press('withdrawPlatformCredits-button');
    await press('withdrawPlatform-feeRate-233');
    await press('withdrawPlatformCredits-button');

    expect(nativeCalls()).toStrictEqual({
      defaultWithdrawalCoreFeePerByte: [[]],
      nextCoreReceiveAddress: [['m', 'w', 0]],
      withdrawPlatformCredits: [
        ['m', 'w', 0, 'yCore', 144],
        ['m', 'w', 0, 'yCore', 233],
      ],
    });
  });

  test('should say which Sync tab control comes first on the balance, top-up and resume screens', async () => {
    expect(SPV_FIRST).toContain('Sync tab > Core (SPV) > startSpv');
    expect(SYNC_FIRST).toContain('Sync tab > Platform addresses > syncPlatformAddressNow');

    await open('platformAddresses');
    expect(shownTestIds().has('platformAddresses-sync')).toBe(true);
    await open('fundPlatformAddresses');
    expect(shownTestIds().has('fundPlatformAddresses-spv')).toBe(true);
    await open('resumeFundPlatformAddresses');
    expect(shownTestIds().has('resumeFundPlatformAddresses-spv')).toBe(true);
  });

  test('should fund typed destinations with the evidence of the wait, from the same fields as the plain funding', async () => {
    const written = RESULTS.fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult;
    nativeModule.fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult.mockResolvedValue(written);
    await open('fundPlatformAddresses');
    await type('fundPlatformAddresses-amountDuffs-input', '100000');
    await type('fundPlatformAddressesFromAssetLockToDestinations-destination-input', '02'.concat('dd'.repeat(32)));

    await press('fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult-button');

    expect(nativeCalls()).toStrictEqual({
      fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult: [
        [
          'm',
          'w',
          {
            amountDuffs: '100000',
            fundingAccountIndex: 0,
            platformAccountIndex: 0,
            destinations: [{ destination: '02'.concat('dd'.repeat(32)), credits: 'remainder' }],
          },
        ],
      ],
    });
    expect(output('fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult')).toStrictEqual({
      call: 1,
      ok: true,
      value: written,
    });
  });

  test('should offer a built top-up lock for resume', async () => {
    const [lock] = RESULTS.walletAssetLocks as AssetLockRow[];
    nativeModule.walletAssetLocks.mockResolvedValue([{ ...lock, statusRaw: 0 }]);
    await open('walletAssetLocks');

    await press('walletAssetLocks-button');

    expect(text('walletAssetLocks-rows-0-detail')).toContain('Built');
    expect(text('walletAssetLocks-rows-0-detail')).toContain('Tap to resume');
  });

  test('should open a resumable top-up and resume it with the display-order txid', async () => {
    nativeModule.walletAssetLocks.mockResolvedValue(RESULTS.walletAssetLocks);
    nativeModule.resumeFundPlatformAddressesFromAssetLock.mockResolvedValue(
      [],
    );
    await open('walletAssetLocks');

    await press('walletAssetLocks-button');
    expect(text('walletAssetLocks-rows-0-detail')).toContain('Tap to resume');
    await press('walletAssetLocks-rows-0');
    await press('resumeFundPlatformAddressesFromAssetLock-button');

    expect(
      nativeCalls().resumeFundPlatformAddressesFromAssetLock,
    ).toStrictEqual([
      [
        'm',
        'w',
        {
          outPointTxid: 'ab'.repeat(32),
          outPointVout: 0,
          platformAccountIndex: 0,
          recipients: [{ addressType: 0, hash: HASH, credits: 'remainder' }],
        },
      ],
    ]);
  });

  test('should fund one remainder recipient and leave an empty fee ceiling out', async () => {
    nativeModule.fundPlatformAddressesFromAssetLock.mockResolvedValue([]);
    await open('fundPlatformAddresses', { recipientHash: HASH });

    await type('fundPlatformAddresses-amountDuffs-input', '100000');
    await press('fundPlatformAddressesFromAssetLock-button');
    await type('fundPlatformAddresses-maxFeeDuffs-input', '5000');
    await press('fundPlatformAddressesFromAssetLock-button');

    const recipients = [{ addressType: 0, hash: HASH, credits: 'remainder' }];
    expect(nativeCalls().fundPlatformAddressesFromAssetLock).toStrictEqual([
      [
        'm',
        'w',
        {
          amountDuffs: '100000',
          fundingAccountIndex: 0,
          platformAccountIndex: 0,
          recipients,
        },
      ],
      [
        'm',
        'w',
        {
          amountDuffs: '100000',
          fundingAccountIndex: 0,
          platformAccountIndex: 0,
          maxFeeDuffs: '5000',
          recipients,
        },
      ],
    ]);
  });

  test('should carry a trunk leaf boundary to its branch query', async () => {
    nativeModule.getAddressTrunkState.mockResolvedValue(
      RESULTS.getAddressTrunkState,
    );
    nativeModule.addressBranchQueryDepth.mockResolvedValue(4);
    nativeModule.getAddressBranchState.mockResolvedValue(
      RESULTS.getAddressBranchState,
    );
    await open('addressSyncQueries');

    await press('getAddressTrunkState-button');
    await press('getAddressTrunkState-leaves-0');
    await press('addressBranchQueryDepth-button');
    await press('getAddressBranchState-button');

    expect(nativeCalls()).toStrictEqual({
      getAddressTrunkState: [['m']],
      addressBranchQueryDepth: [['m', '7']],
      getAddressBranchState: [
        [
          'm',
          {
            key: 'ab',
            depth: 4,
            expectedHash: '44'.repeat(32),
            checkpointHeight: '100',
          },
        ],
      ],
    });
  });

  test('should read storage bytes from a bech32m address into the query fields', async () => {
    nativeModule.platformAddressStorageBytes.mockResolvedValue(`00${HASH}`);
    nativeModule.getAddressInfos.mockResolvedValue([]);
    await open('addressQueries');

    await type('platformAddressStorageBytes-bech32m-input', 'tdash1k');
    await press('platformAddressStorageBytes-button');
    await press('platformAddressStorageBytes-button');
    await press('getAddressInfos-button');

    expect(inputValue('getAddressInfo-address-input')).toBe(`00${HASH}`);
    expect(nativeCalls().getAddressInfos).toStrictEqual([
      ['m', [`00${HASH}`, `00${HASH}`]],
    ]);
  });
});
