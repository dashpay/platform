/**
 * The `...WithWaitResult` forms of the wallet's identity credit, token,
 * document and contract writes. Each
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

/** A wait in block 44 with the keys of `entries` at the block before. */
const withEntries = (ownerBalance: string | null, entries: api.BatchStateEntry[]): api.WaitEvidence => ({
  guarantee: { type: 'affectedState' },
  executionProved: true,
  ownerBalance,
  metadata: metadata(44),
  receipt: { blockHeight: '44', code: 0, gasUsed: '2100' },
  stateBeforeBlock: { type: 'verifiedEntries', entries, ownerBalance, metadata: metadata(43) },
});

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
  tokenMinted: {
    kind: 'available',
    steps: [
      {
        step: 'token_mint',
        wait: {
          kind: 'waited',
          evidence: withEntries('5000', [
            {
              key: { type: 'tokenBalance', tokenId: '0a'.repeat(32), identityId: '0b'.repeat(32) },
              state: { type: 'value', value: { type: 'tokenAmount', amount: '100' } },
            },
          ]),
        },
      },
    ],
  },
  documentReplaced: {
    kind: 'available',
    steps: [
      {
        step: 'document_replace',
        wait: {
          kind: 'waited',
          evidence: withEntries(null, [
            {
              key: {
                type: 'document', contractId: '0c'.repeat(32), documentType: 'note', documentId: '0d'.repeat(32), contested: false,
              },
              state: { type: 'absent' },
            },
          ]),
        },
      },
    ],
  },
  dataContractCreated: {
    kind: 'available',
    steps: [
      {
        step: 'data_contract_create',
        wait: {
          kind: 'waited',
          evidence: withEntries('880000', [
            {
              key: { type: 'identityCreditBalance', identityId: '0b'.repeat(32) },
              state: { type: 'value', value: { type: 'credits', credits: '900000' } },
            },
          ]),
        },
      },
    ],
  },
  // An erase that submitted nothing: valid evidence with no step.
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
const C = 'cc'.repeat(32);
const token = { identityId: I, contractId: C, tokenPosition: 0 };
const doc = { contractId: C, documentType: 'note', documentId: 'dd'.repeat(32) };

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
  {
    module: 'DashSdkTokens',
    method: 'tokenTransferWithWaitResult',
    call: () => api.tokenTransferWithWaitResult(M, W, { ...token, recipientId: I, amount: '5', signingKeyId: 0 }),
    value: { [I]: '95' },
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenMintWithWaitResult',
    call: () => api.tokenMintWithWaitResult(M, W, { ...token, amount: '5', signingKeyId: 0 }),
    value: {},
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenBurnWithWaitResult',
    call: () => api.tokenBurnWithWaitResult(M, W, { ...token, amount: '5', signingKeyId: 0 }),
    value: null,
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenFreezeWithWaitResult',
    call: () => api.tokenFreezeWithWaitResult(M, W, { ...token, frozenIdentityId: I, signingKeyId: 0 }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenUnfreezeWithWaitResult',
    call: () => api.tokenUnfreezeWithWaitResult(M, W, { ...token, frozenIdentityId: I, signingKeyId: 0 }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenDestroyFrozenFundsWithWaitResult',
    call: () => api.tokenDestroyFrozenFundsWithWaitResult(M, W, { ...token, frozenIdentityId: I, signingKeyId: 0 }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenPauseWithWaitResult',
    call: () => api.tokenPauseWithWaitResult(M, W, { ...token, signingKeyId: 0 }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenResumeWithWaitResult',
    call: () => api.tokenResumeWithWaitResult(M, W, { ...token, signingKeyId: 0 }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenClaimWithWaitResult',
    call: () => api.tokenClaimWithWaitResult(M, W, { ...token, distributionType: 'perpetual', signingKeyId: 0 }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenSetPriceWithWaitResult',
    call: () => api.tokenSetPriceWithWaitResult(M, W, { ...token, pricePerToken: '10', signingKeyId: 0 }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenSetPriceTiersWithWaitResult',
    call: () => api.tokenSetPriceTiersWithWaitResult(M, W, {
      ...token, tiers: [{ minimumAmount: '1', pricePerToken: '10' }],
    }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenPurchaseWithWaitResult',
    call: () => api.tokenPurchaseWithWaitResult(M, W, {
      ...token, amount: '5', expectedTotalCost: '50', signingKeyId: 0,
    }),
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenUpdateConfigWithWaitResult',
    call: () => api.tokenUpdateConfigWithWaitResult(M, W, {
      ...token, change: { kind: 'maxSupply', maxSupply: '1000' }, signingKeyId: 0,
    }),
    value: { kind: 'applied' },
  },
  {
    module: 'DashSdkTokens',
    method: 'tokenCoSignConfigUpdateWithWaitResult',
    call: () => api.tokenCoSignConfigUpdateWithWaitResult(M, W, {
      ...token, proposedChange: { ffiTag: 1, payloadJson: '{}' }, groupPosition: 0, actionId: C,
    }),
    value: { kind: 'applied' },
  },
  {
    module: 'DashSdkContracts',
    method: 'createDataContractWithWaitResult',
    call: () => api.createDataContractWithWaitResult(M, W, { ownerIdentityId: I, documentSchemasJson: '{}' }),
    value: C,
  },
  {
    module: 'DashSdkContracts',
    method: 'updateDataContractWithWaitResult',
    call: () => api.updateDataContractWithWaitResult(M, W, {
      ownerIdentityId: I, contractId: C, documentSchemasJson: '{}',
    }),
    value: C,
  },
  {
    module: 'DashSdkContracts',
    method: 'createDocumentWithWaitResult',
    call: () => api.createDocumentWithWaitResult(M, W, {
      ownerIdentityId: I, contractId: C, documentType: 'note', propertiesJson: '{}',
    }),
    value: '{"$id":"x"}',
  },
  {
    module: 'DashSdkContracts',
    method: 'replaceDocumentWithWaitResult',
    call: () => api.replaceDocumentWithWaitResult(M, W, { ...doc, ownerIdentityId: I, propertiesJson: '{}' }),
    value: '{"$id":"x","$revision":2}',
  },
  {
    module: 'DashSdkContracts',
    method: 'deleteDocumentWithWaitResult',
    call: () => api.deleteDocumentWithWaitResult(M, W, { ...doc, ownerIdentityId: I }),
    value: doc.documentId,
  },
  {
    module: 'DashSdkContracts',
    method: 'eraseDocumentWithWaitResult',
    call: () => api.eraseDocumentWithWaitResult(M, W, { ...doc, submittingIdentityId: I }),
    value: { kind: 'notSubmitted', reason: 'notNewestOwner', owner: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec', before: null },
  },
  {
    module: 'DashSdkContracts',
    method: 'transferDocumentWithWaitResult',
    call: () => api.transferDocumentWithWaitResult(M, W, { ...doc, ownerIdentityId: I, recipientId: W }),
    value: '{"$id":"x"}',
  },
  {
    module: 'DashSdkContracts',
    method: 'setDocumentPriceWithWaitResult',
    call: () => api.setDocumentPriceWithWaitResult(M, W, { ...doc, ownerIdentityId: I, price: '1000' }),
    value: '{"$id":"x","$price":1000}',
  },
  {
    module: 'DashSdkContracts',
    method: 'purchaseDocumentWithWaitResult',
    call: () => api.purchaseDocumentWithWaitResult(M, W, { ...doc, purchaserId: I, price: '1000' }),
    value: '{"$id":"x"}',
  },
  {
    module: 'DashSdkContracts',
    method: 'claimContractFeesWithWaitResult',
    call: () => api.claimContractFeesWithWaitResult(M, W, { claimantIdentityId: I, contractId: C, pot: 'owner' }),
    value: { contractId: C, pot: 'owner', balances: [] },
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
  ResolvesWith<typeof api.tokenTransferWithWaitResult, WalletWriteResult<api.TokenBalances | null>>,
  ResolvesWith<typeof api.tokenMintWithWaitResult, WalletWriteResult<api.TokenBalances | null>>,
  ResolvesWith<typeof api.tokenBurnWithWaitResult, WalletWriteResult<api.TokenBalances | null>>,
  ResolvesWith<typeof api.tokenFreezeWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenUnfreezeWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenDestroyFrozenFundsWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenPauseWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenResumeWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenClaimWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenSetPriceWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenSetPriceTiersWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenPurchaseWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.tokenUpdateConfigWithWaitResult, WalletWriteResult<api.TokenConfigUpdateOutcome>>,
  ResolvesWith<typeof api.tokenCoSignConfigUpdateWithWaitResult, WalletWriteResult<api.TokenConfigUpdateOutcome>>,
  ResolvesWith<typeof api.createDataContractWithWaitResult, WalletWriteResult<api.Hex>>,
  ResolvesWith<typeof api.updateDataContractWithWaitResult, WalletWriteResult<api.Hex>>,
  ResolvesWith<typeof api.createDocumentWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<typeof api.replaceDocumentWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<typeof api.deleteDocumentWithWaitResult, WalletWriteResult<api.Hex>>,
  ResolvesWith<typeof api.eraseDocumentWithWaitResult, WalletWriteResult<api.DocumentEraseOutcome>>,
  ResolvesWith<typeof api.transferDocumentWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<typeof api.setDocumentPriceWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<typeof api.purchaseDocumentWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<typeof api.claimContractFeesWithWaitResult, WalletWriteResult<api.ClaimedContractFees>>,
];

describe('evidence of a wallet write', () => {
  it('should give every evidence the native modules give as the public type', () => {
    const fromNative = Object.fromEntries(fixture.cases.map((entry) => [entry.name, entry.js]));

    expect(fromNative).toStrictEqual(typed);
  });

  it('should declare what each form resolves with', () => {
    // Compiles only when each form resolves with the type named beside it.
    const checks: Declared = [
      true, true, true, true, true, true, true, true, true, true, true, true, true,
      true, true, true, true, true, true, true, true, true, true, true, true, true, true,
      true, true, true, true, true, true, true, true, true, true,
    ];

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
