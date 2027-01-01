/**
 * Forwarding cases of `addresses.ts` (native module `DashSdkAddresses`), run
 * by `tests/forwarding.test.ts`.
 */
import { forward, M, W, written } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';

const HASH = '11'.repeat(20);
const P2PKH = `00${HASH}`;
const P2PQKH = `02${'22'.repeat(32)}`;
const TXID = '33'.repeat(32);

const updated = [{ addressType: 0, hash: HASH, balance: '5', nonce: 1, accountIndex: 0, addressIndex: 3 }];
const preflight = {
  canWithdraw: true,
  netWithdrawable: '900',
  estimatedFee: '100',
  reason: null,
  inputCount: null,
  minWithdrawable: null,
  maxWithdrawable: null,
};
const pqAddress = { hash: '22'.repeat(32), destination: P2PQKH, bech32m: 'tdash1q' };
const pqRecord = {
  address: pqAddress,
  accountIndex: 0,
  keyClass: 0,
  keyType: 12,
  addressIndex: 0,
  funds: null,
  isUsed: false,
};

const outputs = [{ addressType: 0, hash: HASH, credits: '1000' }];
const destinations = [{ destination: P2PQKH, credits: '1000' }];
const fundArgs = {
  amountDuffs: '100000',
  fundingAccountIndex: 0,
  platformAccountIndex: 0,
  recipients: [{ addressType: 0, hash: HASH, credits: 'remainder' }],
};
const fundDestinationArgs = {
  amountDuffs: '100000',
  fundingAccountIndex: 0,
  platformAccountIndex: 0,
  destinations: [{ destination: P2PQKH, credits: 'remainder' }],
  maxFeeDuffs: '1000',
};
const resumeArgs = { outPointTxid: TXID, outPointVout: 0, platformAccountIndex: 0, recipients: fundArgs.recipients };
const resumeDestinationArgs = {
  outPointTxid: TXID,
  outPointVout: 0,
  platformAccountIndex: 0,
  destinations: fundDestinationArgs.destinations,
};
const withdrawArgs = { accountIndex: 0, coreAddress: 'yAddress', amount: '50000', coreFeePerByte: 1 };
const branchArgs = { key: 'ab', depth: 4, expectedHash: '44'.repeat(32), checkpointHeight: '100' };

/** The calls of `addresses.ts`, over the native module `DashSdkAddresses`. */
export const cases: ForwardCase[] = [
  // The wallet's Platform addresses
  forward('platformAddresses', [M, W], 'platformAddresses', [M, W], []),
  forward('platformAddressBalances', [M, W], 'platformAddressBalances', [M, W], [
    { addressType: 0, hash: HASH, credits: '7' },
  ]),
  forward('platformAddressTotalCredits', [M, W], 'platformAddressTotalCredits', [M, W], '18446744073709551615'),
  forward('platformAddressMinAmounts', [M, W], 'platformAddressMinAmounts', [M, W], {
    minInput: '100000',
    minOutput: '500000',
  }),
  forward('platformAddressBalanceHistory', [M, W, true, '0'], 'platformAddressBalanceHistory', [M, W, true, '0'], {
    recent: [],
    compacted: [],
    provedHeight: '12',
  }),

  // Transfers between Platform addresses
  forward('transferPlatformCredits', [M, W, 0, outputs], 'transferPlatformCredits', [M, W, 0, outputs], updated),
  forward(
    'transferPlatformCreditsToDestinations',
    [M, W, 1, destinations],
    'transferPlatformCreditsToDestinations',
    [M, W, 1, destinations],
    [],
  ),

  // Withdrawals to Core
  forward('defaultWithdrawalCoreFeePerByte', [], 'defaultWithdrawalCoreFeePerByte', [], 1),
  forward('withdrawalPayout', [M, '28360000'], 'withdrawalPayout', [M, '28360000', null], {
    coreFee: '27360000',
    payout: '1000000',
    minimum: '28360000',
  }),
  forward(
    'withdrawalPayout',
    [M, '27000000', 144],
    'withdrawalPayout',
    [M, '27000000', 144],
    { coreFee: '27360000', payout: '0', minimum: '28360000' },
    'an amount that does not cover the Core fee',
  ),
  forward('nextCoreReceiveAddress', [M, W, 0], 'nextCoreReceiveAddress', [M, W, 0], 'yAddress'),
  forward('preflightPlatformWithdrawal', [M, W, 0, 1], 'preflightPlatformWithdrawal', [M, W, 0, 1], preflight),
  forward(
    'preflightPlatformWithdrawal',
    [M, W, 0, 4],
    'preflightPlatformWithdrawal',
    [M, W, 0, 4],
    { ...preflight, canWithdraw: false, reason: 'not a Fibonacci rate' },
    'a rate Platform refuses is passed unchanged',
  ),
  forward(
    'preflightPlatformWithdrawalAmount',
    [M, W, 0, '50000', 1],
    'preflightPlatformWithdrawalAmount',
    [M, W, 0, '50000', 1],
    { ...preflight, inputCount: 2, minWithdrawable: '10', maxWithdrawable: '900' },
  ),
  forward(
    'preflightPlatformWithdrawalReason',
    [M, W, 0, 1],
    'preflightPlatformWithdrawalReason',
    [M, W, 0, 1],
    null,
  ),
  forward(
    'withdrawPlatformCredits',
    [M, W, 0, 'yAddress', 1],
    'withdrawPlatformCredits',
    [M, W, 0, 'yAddress', 1],
    updated,
  ),
  forward(
    'withdrawPlatformCreditsAmount',
    [M, W, withdrawArgs],
    'withdrawPlatformCreditsAmount',
    [M, W, withdrawArgs],
    updated,
  ),

  // Funding from a Core asset lock
  forward(
    'fundPlatformAddressesFromAssetLock',
    [M, W, fundArgs],
    'fundPlatformAddressesFromAssetLock',
    [M, W, fundArgs],
    updated,
  ),
  forward(
    'fundPlatformAddressesFromAssetLockToDestinations',
    [M, W, fundDestinationArgs],
    'fundPlatformAddressesFromAssetLockToDestinations',
    [M, W, fundDestinationArgs],
    [],
  ),
  forward(
    'fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult',
    [M, W, fundDestinationArgs],
    'fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult',
    [M, W, fundDestinationArgs],
    { value: [], evidence: written('address_funding_from_asset_lock') },
  ),
  forward(
    'resumeFundPlatformAddressesFromAssetLock',
    [M, W, resumeArgs],
    'resumeFundPlatformAddressesFromAssetLock',
    [M, W, resumeArgs],
    updated,
  ),
  forward(
    'resumeFundPlatformAddressesFromAssetLockToDestinations',
    [M, W, resumeDestinationArgs],
    'resumeFundPlatformAddressesFromAssetLockToDestinations',
    [M, W, resumeDestinationArgs],
    [],
  ),
  forward(
    'resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult',
    [M, W, resumeDestinationArgs],
    'resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult',
    [M, W, resumeDestinationArgs],
    { value: [], evidence: written('address_funding_from_asset_lock') },
  ),
  forward('walletAssetLocks', [M, W], 'walletAssetLocks', [M, W], []),

  // Post-quantum (P2PQKH) addresses
  forward('postQuantumAddresses', [M, W], 'postQuantumAddresses', [M, W], [pqRecord]),
  forward('postQuantumBalance', [M, W], 'postQuantumBalance', [M, W], { proven: '0', unprovenAddresses: '0' }),
  forward('postQuantumAddressesAwaitingStorage', [M, W], 'postQuantumAddressesAwaitingStorage', [M, W], [pqAddress]),
  forward('postQuantumReceiveAddress', [M, W], 'postQuantumReceiveAddress', [M, W, {}], pqAddress, 'options omitted'),
  forward(
    'postQuantumReceiveAddress',
    [M, W, { accountIndex: 1, keyType: 12 }],
    'postQuantumReceiveAddress',
    [M, W, { accountIndex: 1, keyType: 12 }],
    pqAddress,
  ),
  forward('postQuantumAddressesToDerive', [M, W], 'postQuantumAddressesToDerive', [M, W, {}], '3', 'options omitted'),
  forward(
    'derivePostQuantumAddresses',
    [M, W, { keyType: 12 }],
    'derivePostQuantumAddresses',
    [M, W, { keyType: 12 }],
    [pqRecord],
  ),
  forward('refreshPostQuantumAddresses', [M, W, [pqAddress]], 'refreshPostQuantumAddresses', [M, W, [pqAddress]], [
    pqRecord,
  ]),

  // Address queries
  forward('platformAddressStorageBytes', ['tdash1k'], 'platformAddressStorageBytes', ['tdash1k'], P2PKH),
  forward('getAddressInfo', [M, P2PKH], 'getAddressInfo', [M, P2PKH], { address: P2PKH, nonce: 1, balance: '9' }),
  forward('getAddressInfo', [M, P2PQKH], 'getAddressInfo', [M, P2PQKH], null, 'an address Platform does not have'),
  forward('getAddressInfos', [M, [P2PKH, P2PQKH]], 'getAddressInfos', [M, [P2PKH, P2PQKH]], [
    { address: P2PKH, found: true, nonce: 1, balance: '9' },
    { address: P2PQKH, found: false, nonce: null, balance: null },
  ]),
  forward('getAddressInfos', [M, []], 'getAddressInfos', [M, []], [], 'an empty list'),
  forward('getAddressPublicKeys', [M, [P2PQKH]], 'getAddressPublicKeys', [M, [P2PQKH]], [
    { address: P2PQKH, publicKey: { keyType: 12, data: 'ee' } },
  ]),

  // Address sync queries
  forward('getAddressTrunkState', [M], 'getAddressTrunkState', [M], {
    checkpointHeight: '100',
    elements: [],
    leafBoundaries: [{ key: 'ab', hash: '44'.repeat(32), estimatedCount: '7' }],
  }),
  forward('getAddressBranchState', [M, branchArgs], 'getAddressBranchState', [M, branchArgs], {
    elements: [{ key: 'ab01', nonce: 0, balance: '3' }],
    leafBoundaries: [],
  }),
  forward('addressBranchQueryDepth', [M, '7'], 'addressBranchQueryDepth', [M, '7'], 4),
  forward('getRecentAddressBalanceChanges', [M, '1'], 'getRecentAddressBalanceChanges', [M, '1'], [
    { blockHeight: '2', changes: [{ address: P2PKH, operation: 'add', credits: '5' }] },
  ]),
  forward('getCompactedAddressBalanceChanges', [M, '1'], 'getCompactedAddressBalanceChanges', [M, '1'], [
    {
      startBlockHeight: '1',
      endBlockHeight: '9',
      changes: [{ address: P2PKH, operation: { kind: 'add', entries: [{ blockHeight: '3', credits: '5' }] } }],
    },
  ]),
];
