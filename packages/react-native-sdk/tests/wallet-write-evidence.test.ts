/**
 * The `...WithWaitResult` forms of the wallet's identity credit writes. Each
 * returns what native resolves with, unchanged, for every evidence the native
 * modules give: the cases of `android/src/test/resources/wallet-write-evidence.json`,
 * the shapes `BatchMarshalWalletWriteTest` holds the Android module to and
 * iOS's `DashSdkBatchMarshal` gives for the same SDK values. A rejection stays
 * the plain form's error.
 *
 * The TypeScript layer passes on whatever evidence native gives, so every case
 * runs through every form here; which reasons a write can give is Rust's (see
 * `WalletWriteAbsentWait`), not this layer's.
 */
import { readFileSync } from 'fs';
import path from 'path';
import * as api from '../src/index';
import type { WalletWriteEvidenceResult, WalletWriteResult } from '../src/tokens';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

beforeEach(() => {
  resetNativeModule();
});

interface FixtureCase {
  name: string;
  js: unknown;
}

const fixture = JSON.parse(
  readFileSync(path.join(__dirname, '../android/src/test/resources/wallet-write-evidence.json'), 'utf8'),
) as { cases: FixtureCase[] };

const metadata = (height: number) => ({
  height: String(height),
  coreChainLockedHeight: 7,
  epoch: 3,
  timeMs: String(1800000000000 + height),
  protocolVersion: 16,
  chainId: 'dash-test-1',
});

/** A wait with no receipt, no balance and no state before the block. */
const bareWait = {
  guarantee: { type: 'executionProved' },
  executionProved: true,
  ownerBalance: null,
  metadata: metadata(43),
  receipt: null,
  stateBeforeBlock: { type: 'notInResponse' },
} as const;

/**
 * Every case of the fixture, written as the public type: this compiles only
 * because each shape the native modules give is a `WalletWriteEvidenceResult`.
 */
const typed: Record<string, WalletWriteEvidenceResult> = {
  waited: {
    kind: 'available',
    steps: [
      {
        step: 'identity_top_up',
        wait: {
          kind: 'waited',
          evidence: {
            guarantee: { type: 'affectedState' },
            executionProved: true,
            ownerBalance: '1000',
            metadata: metadata(42),
            receipt: { blockHeight: '42', code: 0, gasUsed: '123' },
            stateBeforeBlock: {
              type: 'verifiedIdentity',
              identity: { identityId: '04'.repeat(32), balance: '900', revision: null },
              ownerBalance: null,
              metadata: metadata(41),
            },
          },
        },
      },
    ],
  },
  waitedWithoutReceipt: {
    kind: 'available',
    steps: [{ step: 'identity_credit_transfer', wait: { kind: 'waited', evidence: bareWait } }],
  },
  earlierResultAdopted: {
    kind: 'available',
    steps: [{ step: 'identity_create', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } }],
  },
  provedByLaterRead: {
    kind: 'available',
    steps: [{ step: 'identity_credit_withdrawal', wait: { kind: 'absent', reason: { type: 'provedByLaterRead' } } }],
  },
  unknownStepAndReason: {
    kind: 'available',
    steps: [
      {
        step: 'identity_later_step',
        wait: {
          kind: 'absent',
          reason: { type: 'other', tag: 7, json: '{"note":"x","tag":7,"type":"later_reason"}' },
        },
      },
      { step: 'identity_top_up', wait: { kind: 'waited', evidence: bareWait } },
    ],
  },
  noSteps: { kind: 'available', steps: [] },
  // Any reason (`*`): each platform words it; both give `unreadable` and keep the value.
  malformedIdentity: { kind: 'unreadable', reason: '*' },
  notWritten: { kind: 'notWritten' },
  unreadable: { kind: 'unreadable', reason: 'evidence.steps[0]: expected exactly one of wait_result and absent' },
};

const M = 'manager-1';
const W = 'aa'.repeat(32);
const I = 'bb'.repeat(32);
const TXID = 'ee'.repeat(32);
const key: api.IdentityKey = {
  keyId: 0,
  keyType: 0,
  purpose: 0,
  securityLevel: 0,
  publicKey: '02'.concat('ab'.repeat(32)),
  readOnly: false,
  contractBounds: null,
  totalBudget: null,
  expiresAt: null,
};
const outPoint = { txid: TXID, vout: 1 };

interface Form {
  module: string;
  method: string;
  call: () => Promise<unknown>;
  /** What the write returns beside its evidence; absent for a form that resolves with the evidence alone. */
  value?: unknown;
}

const forms: Form[] = [
  {
    module: 'DashSdkIdentities',
    method: 'registerIdentityWithFundingWithWaitResult',
    call: () => api.registerIdentityWithFundingWithWaitResult(M, W, {
      amountDuffs: '250000', accountIndex: 0, identityIndex: 3, keys: [key],
    }),
    value: I,
  },
  {
    module: 'DashSdkIdentities',
    method: 'registerIdentityFromAddressesWithWaitResult',
    call: () => api.registerIdentityFromAddressesWithWaitResult(M, W, {
      accountIndex: 0, amountCredits: '100000000', identityIndex: 3, keys: [key],
    }),
    value: I,
  },
  {
    module: 'DashSdkIdentities',
    method: 'resumeIdentityWithAssetLockWithWaitResult',
    call: () => api.resumeIdentityWithAssetLockWithWaitResult(M, W, {
      outPointTxid: TXID, outPointVout: 1, keySet: { identityIndex: 3, keys: [key] },
    }),
    value: I,
  },
  {
    module: 'DashSdkIdentities',
    method: 'topUpIdentityFromAddressesWithWaitResult',
    call: () => api.topUpIdentityFromAddressesWithWaitResult(M, W, I, [
      { addressType: 0, hash: '11'.repeat(20), credits: '15000' },
    ]),
    value: '15000',
  },
  {
    module: 'DashSdkIdentities',
    method: 'topUpIdentityFromAccountAddressesWithWaitResult',
    call: () => api.topUpIdentityFromAccountAddressesWithWaitResult(M, W, I, { accountIndex: 0, amountCredits: '100000' }),
    value: '115000',
  },
  {
    module: 'DashSdkIdentities',
    method: 'topUpIdentityFromCoreWithWaitResult',
    call: () => api.topUpIdentityFromCoreWithWaitResult(M, W, I, { amountDuffs: '100000', accountIndex: 0 }),
    value: '100000000',
  },
  {
    module: 'DashSdkIdentities',
    method: 'resumeTopUpWithAssetLockWithWaitResult',
    call: () => api.resumeTopUpWithAssetLockWithWaitResult(M, W, I, outPoint),
    value: '100000000',
  },
  {
    module: 'DashSdkIdentities',
    method: 'resumeTopUpToRecordedRecipientWithWaitResult',
    call: () => api.resumeTopUpToRecordedRecipientWithWaitResult(M, W, outPoint),
    value: { identityId: I, newBalance: '100000000' },
  },
  {
    module: 'DashSdkIdentities',
    method: 'transferCreditsWithWaitResult',
    call: () => api.transferCreditsWithWaitResult(M, W, { fromIdentityId: I, toIdentityId: 'cc'.repeat(32), amount: '1000' }),
  },
  {
    module: 'DashSdkIdentities',
    method: 'transferCreditsToAddressesWithWaitResult',
    call: () => api.transferCreditsToAddressesWithWaitResult(M, W, I, [
      { destination: '02'.concat('dd'.repeat(32)), credits: '5000' },
    ]),
    value: '95000',
  },
  {
    module: 'DashSdkIdentities',
    method: 'withdrawCreditsWithWaitResult',
    call: () => api.withdrawCreditsWithWaitResult(M, W, { identityId: I, amount: '200000', toAddress: 'yXdxA' }),
  },
  {
    module: 'DashSdkDashPay',
    method: 'reclaimInvitationAsTopUpWithWaitResult',
    call: () => api.reclaimInvitationAsTopUpWithWaitResult(M, W, {
      identityId: I, outPointTxid: TXID, outPointVout: 1,
    }),
    value: '12000000000',
  },
  {
    module: 'DashSdkDashPay',
    method: 'reclaimInvitationAsNewIdentityWithWaitResult',
    call: () => api.reclaimInvitationAsNewIdentityWithWaitResult(M, W, {
      outPointTxid: TXID, outPointVout: 1, identityIndex: 3, keys: [key],
    }),
    value: I,
  },
];

/** `true` only when `A` and `B` are the same type. */
type Equals<A, B> = (<T>() => T extends A ? 1 : 2) extends (<T>() => T extends B ? 1 : 2) ? true : false;
type Resolved<F extends (...args: never[]) => Promise<unknown>> = Awaited<ReturnType<F>>;
type ResolvesWith<F extends (...args: never[]) => Promise<unknown>, T> = Equals<Resolved<F>, T>;

/** What each form resolves with: its plain form's value beside the evidence, or the evidence alone. */
type Declared = [
  ResolvesWith<typeof api.registerIdentityWithFundingWithWaitResult, WalletWriteResult<api.IdentityId>>,
  ResolvesWith<typeof api.registerIdentityFromAddressesWithWaitResult, WalletWriteResult<api.IdentityId>>,
  ResolvesWith<typeof api.resumeIdentityWithAssetLockWithWaitResult, WalletWriteResult<api.IdentityId>>,
  ResolvesWith<typeof api.topUpIdentityFromAddressesWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.topUpIdentityFromAccountAddressesWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.topUpIdentityFromCoreWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.resumeTopUpWithAssetLockWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.resumeTopUpToRecordedRecipientWithWaitResult, WalletWriteResult<api.IdentityTopUpResult>>,
  ResolvesWith<typeof api.transferCreditsWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.transferCreditsToAddressesWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.withdrawCreditsWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.reclaimInvitationAsTopUpWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.reclaimInvitationAsNewIdentityWithWaitResult, WalletWriteResult<api.IdentityId>>,
];

describe('evidence of a wallet write', () => {
  it('should give every evidence the native modules give as the public type', () => {
    const fromNative = Object.fromEntries(fixture.cases.map((entry) => [entry.name, entry.js]));

    expect(fromNative).toStrictEqual(typed);
  });

  it('should declare what each form resolves with', () => {
    // Compiles only when each form resolves with the type named beside it.
    const checks: Declared = [true, true, true, true, true, true, true, true, true, true, true, true, true];

    expect(checks).toHaveLength(forms.length);
  });

  describe.each(forms)('$method', ({ module, method, call, value }) => {
    it.each(fixture.cases)('should resolve with the value and the $name evidence as native gave them', async ({ js }) => {
      const resolved = value === undefined ? js : { value, evidence: js };
      nativeModuleOf(module)[method].mockResolvedValueOnce(resolved);

      const result = await call();

      expect(result).toStrictEqual(resolved);
      if (value !== undefined) {
        expect((result as WalletWriteResult<unknown>).value).toStrictEqual(value);
      }
    });

    it('should reject with the plain form\'s error, its payment class kept', async () => {
      nativeModuleOf(module)[method].mockRejectedValueOnce({
        code: api.NATIVE_ERROR_CODE,
        message: 'the wait timed out',
        userInfo: {
          domain: 'wallet',
          code: 18,
          consensusCode: null,
          consensusKind: null,
          delivery: 'maybeSent',
          retryable: false,
          message: 'the wait timed out',
        },
      });

      const error = await call().then(() => null, (reason: unknown) => reason);

      expect(api.isDashSdkError(error)).toBe(true);
      expect((error as api.DashSdkError).delivery).toBe('maybeSent');
    });
  });
});
