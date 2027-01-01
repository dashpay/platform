/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `addresses.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
import { written } from './evidence';

const HASH = '11'.repeat(20);
const P2PKH = `00${HASH}`;
const TXID = 'ab'.repeat(32);

const pqAddress = { hash: '22'.repeat(32), destination: `02${'22'.repeat(32)}`, bech32m: 'tdash1qexample' };

export const RESULTS: Readonly<Record<string, unknown>> = {
  platformAddresses: [
    {
      address: 'tdash1kexample',
      addressType: 0,
      addressHash: HASH,
      publicKey: '',
      accountIndex: 0,
      addressIndex: 0,
      derivationPath: "m/9'/1'/17'/0'/0'/0",
      isUsed: true,
      balance: '1000',
      nonce: 1,
      firstSeenHeight: 10,
      lastSeenHeight: '12',
      createdAtMs: '1',
      lastUpdatedMs: '2',
    },
  ],
  platformAddressBalances: [{ addressType: 0, hash: HASH, credits: '1000' }],
  platformAddressMinAmounts: { minInput: '100000', minOutput: '500000' },
  platformAddressBalanceHistory: {
    recent: [{ blockHeight: '12', addressType: 0, hash: HASH, address: 'tdash1kexample', change: { kind: 'set', credits: '1000' } }],
    compacted: [
      {
        startBlockHeight: '1',
        endBlockHeight: '9',
        addressType: 0,
        hash: HASH,
        address: 'tdash1kexample',
        change: { kind: 'additions', total: '5', entries: [{ blockHeight: '3', credits: '5' }] },
      },
    ],
    provedHeight: '12',
  },
  defaultWithdrawalCoreFeePerByte: 144,
  withdrawalPayout: { coreFee: '27360000', payout: '972640000', minimum: '28360000' },
  nextCoreReceiveAddress: 'yExampleCoreAddress',
  preflightPlatformWithdrawal: {
    canWithdraw: true,
    netWithdrawable: '900',
    estimatedFee: '100',
    reason: null,
    inputCount: null,
    minWithdrawable: null,
    maxWithdrawable: null,
  },
  preflightPlatformWithdrawalAmount: {
    canWithdraw: false,
    netWithdrawable: '0',
    estimatedFee: '0',
    reason: 'the amount is above the maximum',
    inputCount: 0,
    minWithdrawable: '10',
    maxWithdrawable: '900',
  },
  walletAssetLocks: [
    {
      outPointHex: `${TXID}:0`,
      transactionBytes: '01',
      fundingTypeRaw: 4,
      identityIndexRaw: 0,
      accountIndexRaw: 0,
      amountDuffs: '100000',
      statusRaw: 2,
      proofBytes: '02',
      recipientPlatformAddressHash: HASH,
      recipientPlatformAddressType: 0,
      recipientIsExternal: false,
      operationId: null,
      shieldedRecipientRaw43: null,
      identityRecipientId: null,
      createdAtMs: '1',
      updatedAtMs: '2',
    },
  ],
  postQuantumAddresses: [
    { address: pqAddress, accountIndex: 0, keyClass: 0, keyType: 12, addressIndex: 0, funds: null, isUsed: false },
  ],
  postQuantumReceiveAddress: pqAddress,
  discoverPostQuantumAddresses: { end: 'complete', derived: '40', passes: 3, showsEveryCredit: true, isComplete: true },
  platformAddressStorageBytes: P2PKH,
  getAddressTrunkState: {
    checkpointHeight: '100',
    elements: [{ key: 'aa', nonce: 0, balance: '1' }],
    leafBoundaries: [{ key: 'ab', hash: '44'.repeat(32), estimatedCount: '7' }],
  },
  getAddressBranchState: {
    elements: [],
    leafBoundaries: [{ key: 'ab01', hash: '55'.repeat(32), estimatedCount: '3' }],
  },
  addressBranchQueryDepth: 4,
  fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult: {
    value: [],
    evidence: written('address_funding_from_asset_lock'),
  },
  resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult: {
    value: [],
    evidence: written('address_funding_from_asset_lock'),
  },
};
