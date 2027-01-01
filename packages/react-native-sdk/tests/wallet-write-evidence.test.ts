/**
 * The `...WithWaitResult` forms of the wallet's identity credit, token,
 * document, contract, identity key, DPNS, proposal, moderation, masternode,
 * fee share, shielded and Platform address funding writes. Each returns what
 * native resolves with, unchanged, for
 * every evidence the native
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

/** A wait in block `height` (44 unless given) with the keys of `entries` at the block before. */
const withEntries = (
  ownerBalance: string | null,
  entries: api.BatchStateEntry[],
  height = 44,
): api.WaitEvidence => ({
  guarantee: { type: 'affectedState' },
  executionProved: true,
  ownerBalance,
  metadata: metadata(height),
  receipt: { blockHeight: String(height), code: 0, gasUsed: '2100' },
  stateBeforeBlock: { type: 'verifiedEntries', entries, ownerBalance, metadata: metadata(height - 1) },
});

/** The owner's credit balance at the block before a DPNS registration's step. */
const ownerCredits = (credits: string): api.BatchStateEntry => ({
  key: { type: 'identityCreditBalance', identityId: '0b'.repeat(32) },
  state: { type: 'value', value: { type: 'credits', credits } },
});

/** A DPNS registration's domain step: the domain document did not exist at the block before. */
const dpnsDomain = {
  step: 'dpns_domain',
  wait: {
    kind: 'waited',
    evidence: withEntries('897000', [
      {
        key: {
          type: 'document', contractId: '0e'.repeat(32), documentType: 'domain', documentId: '1b'.repeat(32), contested: false,
        },
        state: { type: 'absent' },
      },
    ], 46),
  },
} as const;

/**
 * Every case of the fixture, written as the public type: this compiles only
 * because each shape the native modules give is a `WalletWriteEvidenceResult`.
 */
/** One batch of a seed pool run in block `height`: its receipt when `withReceipt`, no state before the block. */
const seedBatch = (height: number, withReceipt: boolean): api.WalletWriteStepEvidence => ({
  step: 'shield_from_asset_lock',
  wait: {
    kind: 'waited',
    evidence: {
      guarantee: { type: 'affectedState' },
      executionProved: withReceipt,
      ownerBalance: null,
      metadata: metadata(height),
      receipt: withReceipt ? { blockHeight: String(height), code: 0, gasUsed: '2100' } : null,
      stateBeforeBlock: { type: 'notInResponse' },
    },
  },
});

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
  // A withdrawal proved by its effect alone: its nonce used and its withdrawal document stored.
  effectProvedByLaterRead: {
    kind: 'available',
    steps: [{ step: 'identity_credit_withdrawal', wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } } }],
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
  // A DPNS registration's three steps, in the order they were sent.
  dpnsRegistered: {
    kind: 'available',
    steps: [
      {
        step: 'dpns_expiring_preorder_delete',
        wait: { kind: 'waited', evidence: withEntries('899000', [ownerCredits('900000')]) },
      },
      { step: 'dpns_preorder', wait: { kind: 'waited', evidence: withEntries('898000', [ownerCredits('899000')], 45) } },
      dpnsDomain,
    ],
  },
  // A registration that revealed a preorder an earlier call sent: no wait of this call for that step.
  dpnsPreorderAdopted: {
    kind: 'available',
    steps: [{ step: 'dpns_preorder', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } }, dpnsDomain],
  },
  // A spend from the shielded pool: the spent note's nullifier and the credited address at the block before.
  shieldedUnshielded: {
    kind: 'available',
    steps: [
      {
        step: 'unshield',
        wait: {
          kind: 'waited',
          evidence: withEntries(null, [
            { key: { type: 'creditPoolNullifier', nullifier: '2a'.repeat(32) }, state: { type: 'absent' } },
            {
              key: { type: 'addressBalance', address: '00'.concat('3c'.repeat(20)) },
              state: { type: 'value', value: { type: 'addressFunds', nonce: 3, balance: '50000' } },
            },
          ]),
        },
      },
    ],
  },
  // A create from the pool whose wait returned nothing, and whose identity proved reads found later.
  identityCreatedFromPoolEffectProvedLater: {
    kind: 'available',
    steps: [
      { step: 'identity_create_from_shielded_pool', wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } } },
    ],
  },
  // A seed pool run of three batches: three steps of one name, in the order they were sent.
  seedBatches: {
    kind: 'available',
    steps: [seedBatch(50, true), seedBatch(51, true), seedBatch(52, false)],
  },
  // A token pool write whose wait came back with the affected state only: no receipt, not proved executed.
  tokenPoolTransferWithoutReceipt: {
    kind: 'available',
    steps: [
      {
        step: 'token_shielded_transfer_with_shielded_fee',
        wait: {
          kind: 'waited',
          evidence: {
            guarantee: { type: 'affectedState' },
            executionProved: false,
            ownerBalance: null,
            metadata: metadata(47),
            receipt: null,
            stateBeforeBlock: {
              type: 'verifiedEntries',
              entries: [
                {
                  key: { type: 'tokenPoolNullifier', tokenId: '0a'.repeat(32), nullifier: '2b'.repeat(32) },
                  state: { type: 'absent' },
                },
                { key: { type: 'creditPoolNullifier', nullifier: '2c'.repeat(32) }, state: { type: 'absent' } },
              ],
              ownerBalance: null,
              metadata: metadata(46),
            },
          },
        },
      },
    ],
  },
  // A drain refused as spending a consumed lock, whose lock a proved read then showed consumed.
  drainLockEffectProvedLater: {
    kind: 'available',
    steps: [{ step: 'shield_from_asset_lock', wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } } }],
  },
  // A DashPay send whose request a proved read of the same call found on Platform.
  contactRequestAdopted: {
    kind: 'available',
    steps: [{ step: 'dashpay_contact_request', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } }],
  },
  // A DashPay send the wallet tracked as sent already: no step, which never says nothing was sent.
  contactRequestTracked: { kind: 'available', steps: [] },
  // A DashPay profile create: its document did not exist at the block before.
  profileCreated: {
    kind: 'available',
    steps: [
      {
        step: 'dashpay_profile_create',
        wait: {
          kind: 'waited',
          evidence: withEntries(null, [
            {
              key: {
                type: 'document',
                contractId: '0e'.repeat(32),
                documentType: 'profile',
                documentId: '1c'.repeat(32),
                contested: false,
              },
              state: { type: 'absent' },
            },
          ]),
        },
      },
    ],
  },
  // A claim whose identity a proved read found after a submission of this call with no known result.
  invitationClaimEffectProvedLater: {
    kind: 'available',
    steps: [{ step: 'identity_create', wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } } }],
  },
  // A private contact request paid from the shielded pool: the spent note's nullifier was absent at the block before.
  privateContactRequestPaid: {
    kind: 'available',
    steps: [
      {
        step: 'dashpay_private_contact_request',
        wait: { kind: 'waited', evidence: withEntries(null, [{ key: { type: 'creditPoolNullifier', nullifier: '2d'.repeat(32) }, state: { type: 'absent' } }], 48) },
      },
    ],
  },
  // A request through a key exchange whose wait came back with the affected state only.
  keyExchangeRequestPaidWithoutReceipt: {
    kind: 'available',
    steps: [
      {
        step: 'dashpay_key_exchange_contact_request',
        wait: {
          kind: 'waited',
          evidence: {
            ...withEntries(null, [{ key: { type: 'creditPoolNullifier', nullifier: '2e'.repeat(32) }, state: { type: 'absent' } }], 49),
            executionProved: false,
            receipt: null,
          },
        },
      },
    ],
  },
  // A private document entry paid from the shielded pool, with two spent notes.
  privateDocumentEntryCreated: {
    kind: 'available',
    steps: [
      {
        step: 'private_document_create',
        wait: {
          kind: 'waited',
          evidence: withEntries(null, [
            { key: { type: 'creditPoolNullifier', nullifier: '2f'.repeat(32) }, state: { type: 'absent' } },
            { key: { type: 'creditPoolNullifier', nullifier: '30'.repeat(32) }, state: { type: 'absent' } },
          ], 50),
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
const PRO = '12'.repeat(32);
const P = '4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF';
const moderation = { text: 'spam' };
const moderated = {
  moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: 'dd'.repeat(32), reason: moderation,
};
const SHIELDED = 'ab'.repeat(43);
const fundDestinations = [{ destination: '02'.concat('dd'.repeat(32)), credits: 'remainder' as const }];
const marketplaceName = {
  documentId: 'dd'.repeat(32),
  ownerId: I,
  recordsIdentityId: I,
  label: 'Alice',
  normalizedLabel: 'a11ce',
  priceCredits: '150000000000',
  createdAtMs: '1765000000000',
  updatedAtMs: null,
  transferredAtMs: null,
};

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
  {
    module: 'DashSdkIdentities',
    method: 'updateIdentityWithWaitResult',
    call: () => api.updateIdentityWithWaitResult(M, W, I, { addPublicKeys: [key], disablePublicKeyIds: [1] }),
  },
  {
    module: 'DashSdkIdentities',
    method: 'updateIdentityKeyLimitsAsReviewedWithWaitResult',
    call: () => api.updateIdentityKeyLimitsAsReviewedWithWaitResult(M, W, {
      identityId: I,
      keyId: 2,
      signingKeyId: 0,
      currentTotalBudget: '1000',
      currentExpiresAt: null,
      newTotalBudget: '2000',
      newExpiresAt: null,
    }),
  },
  {
    module: 'DashSdkNames',
    method: 'registerDpnsNameWithWaitResult',
    call: () => api.registerDpnsNameWithWaitResult(M, W, I, 'alice'),
    value: 'alice.dash',
  },
  {
    module: 'DashSdkNames',
    method: 'giveUpDpnsNameWithWaitResult',
    call: () => api.giveUpDpnsNameWithWaitResult(M, W, {
      ownerIdentityId: I, name: 'alice', expectedDocumentId: 'dd'.repeat(32), method: 'delete',
    }),
    value: { documentId: 'dd'.repeat(32), method: 'delete', tombstoneId: null },
  },
  {
    module: 'DashSdkNames',
    method: 'setDpnsNamePriceWithWaitResult',
    call: () => api.setDpnsNamePriceWithWaitResult(M, W, I, 'alice', '150000000000'),
    value: marketplaceName,
  },
  {
    module: 'DashSdkNames',
    method: 'delistDpnsNameWithWaitResult',
    call: () => api.delistDpnsNameWithWaitResult(M, W, I, 'alice'),
    value: { ...marketplaceName, priceCredits: null },
  },
  {
    module: 'DashSdkNames',
    method: 'transferDpnsNameWithWaitResult',
    call: () => api.transferDpnsNameWithWaitResult(M, W, I, 'alice', C),
    value: { ...marketplaceName, ownerId: C },
  },
  {
    module: 'DashSdkNames',
    method: 'purchaseDpnsNameWithWaitResult',
    call: () => api.purchaseDpnsNameWithWaitResult(M, W, C, 'alice', '150000000000'),
    value: { ...marketplaceName, ownerId: C },
  },
  {
    module: 'DashSdkVoting',
    method: 'createDecisionProposalWithWaitResult',
    call: () => api.createDecisionProposalWithWaitResult(M, W, I, {
      title: 'T', description: 'D', passPercent: 60, minimumTurnoutPercent: 10, endDateMs: '1736000000000',
    }),
    value: { id: P, documentJson: '{"$id":"x"}' },
  },
  {
    module: 'DashSdkVoting',
    method: 'editDecisionProposalWithWaitResult',
    call: () => api.editDecisionProposalWithWaitResult(M, W, I, P, { title: 'New title' }),
    value: '{"$revision":2}',
  },
  {
    module: 'DashSdkVoting',
    method: 'createMultipleChoiceProposalWithWaitResult',
    call: () => api.createMultipleChoiceProposalWithWaitResult(M, W, I, {
      title: 'Which logo?', url: 'https://example.org', open: false,
    }),
    value: { id: P, documentJson: '{}' },
  },
  {
    module: 'DashSdkVoting',
    method: 'editMultipleChoiceProposalWithWaitResult',
    call: () => api.editMultipleChoiceProposalWithWaitResult(M, W, I, P, { title: 'New title' }),
    value: '{"$revision":2}',
  },
  {
    module: 'DashSdkVoting',
    method: 'enterMultipleChoiceProposalChoiceWithWaitResult',
    call: () => api.enterMultipleChoiceProposalChoiceWithWaitResult(M, W, I, P, { title: 'Blue' }),
    value: { id: P, documentJson: '{}' },
  },
  {
    module: 'DashSdkVoting',
    method: 'castMasternodeContestedResourceVoteWithWaitResult',
    call: () => api.castMasternodeContestedResourceVoteWithWaitResult(M, W, {
      dataContractId: P,
      documentTypeName: 'domain',
      indexName: 'parentNameAndLabel',
      indexValues: ['dash', 'alice'],
      proTxHash: PRO,
      choice: { kind: 'lock' },
    }),
    value: 2,
  },
  {
    module: 'DashSdkSync',
    method: 'masternodeWithdrawWithWaitResult',
    call: () => api.masternodeWithdrawWithWaitResult(M, W, PRO, { amount: '500000000', signingKey: 'transfer' }),
    value: '1000',
  },
  {
    module: 'DashSdkSync',
    method: 'trackedMasternodeWithdrawWithWaitResult',
    call: () => api.trackedMasternodeWithdrawWithWaitResult(M, {
      proTxHash: PRO, amountCredits: '500000000', role: 'ownerPayout', key: 'not-a-real-key',
    }),
    value: '1000',
  },
  {
    module: 'DashSdkContracts',
    method: 'transferFeeSharesWithWaitResult',
    call: () => api.transferFeeSharesWithWaitResult(M, W, {
      senderId: I, contractId: C, recipientId: W, shares: 100000,
    }),
    value: {
      contractId: P, senderId: P, senderHolding: null, senderOffer: null, recipientId: P, recipientHolding: null,
    },
  },
  {
    module: 'DashSdkContracts',
    method: 'offerFeeSharesWithWaitResult',
    call: () => api.offerFeeSharesWithWaitResult(M, W, {
      sellerId: I, contractId: C, shares: 200000, pricePerShare: '10',
    }),
    value: { contractId: P, sellerId: P, offer: { shares: 200000, pricePerShare: '10' } },
  },
  {
    module: 'DashSdkContracts',
    method: 'withdrawFeeShareOfferWithWaitResult',
    call: () => api.withdrawFeeShareOfferWithWaitResult(M, W, { sellerId: I, contractId: C }),
    value: { contractId: P, sellerId: P, offer: null },
  },
  {
    module: 'DashSdkContracts',
    method: 'purchaseFeeSharesWithWaitResult',
    call: () => api.purchaseFeeSharesWithWaitResult(M, W, {
      buyerId: I, contractId: C, sellerId: W, shares: 100000, totalAgreedPrice: '1000000',
    }),
    value: { contractId: P, buyerId: P, buyerHolding: null, sellerId: P, sellerHolding: null, sellerOffer: null },
  },
  {
    module: 'DashSdkContracts',
    method: 'moderateContractUserWithWaitResult',
    call: () => api.moderateContractUserWithWaitResult(M, W, {
      moderatorIdentityId: I, contractId: C, targetIdentityId: W, action: 'warn', reason: moderation,
    }),
    value: { contractId: P, targetIdentityId: P, status: null },
  },
  {
    module: 'DashSdkContracts',
    method: 'deleteContractDocumentWithWaitResult',
    call: () => api.deleteContractDocumentWithWaitResult(M, W, moderated),
    value: { contractId: P, documentTypeName: 'note', documentId: P, removal: null, documentBytes: '00ff' },
  },
  {
    module: 'DashSdkContracts',
    method: 'restoreContractDocumentWithWaitResult',
    call: () => api.restoreContractDocumentWithWaitResult(M, W, {
      moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentBytes: '00ff',
    }),
    value: { contractId: P, documentTypeName: 'note', documentId: P, removal: null },
  },
  {
    module: 'DashSdkContracts',
    method: 'changeContractDocumentFieldsWithWaitResult',
    call: () => api.changeContractDocumentFieldsWithWaitResult(M, W, { ...moderated, fieldsJson: '{"title":""}' }),
    value: { contractId: P, documentTypeName: 'note', documentId: P, revision: '2', documentJson: '{}' },
  },
  {
    module: 'DashSdkContracts',
    method: 'proposeSettledContractDocumentDeletionWithWaitResult',
    call: () => api.proposeSettledContractDocumentDeletionWithWaitResult(M, W, moderated),
    value: { contractId: P, actionId: P, status: 'active' },
  },
  {
    module: 'DashSdkContracts',
    method: 'approveContractTeamActionWithWaitResult',
    call: () => api.approveContractTeamActionWithWaitResult(M, W, {
      moderatorIdentityId: I, contractId: C, actionId: 'dd'.repeat(32),
    }),
    value: { contractId: P, actionId: P, status: 'closed' },
  },
  {
    module: 'DashSdk',
    method: 'sendShieldedTipWithWaitResult',
    call: () => api.sendShieldedTipWithWaitResult(M, {
      walletId: W,
      source: { kind: 'identity', identityId: I },
      username: 'alice',
      expectedRecipient: { identityId: C, address: SHIELDED },
      amount: '150000000000',
    }),
  },
  {
    module: 'DashSdk',
    method: 'shieldedTransferWithWaitResult',
    call: () => api.shieldedTransferWithWaitResult(M, { walletId: W, account: 0, recipient: SHIELDED, amount: '1000' }),
  },
  {
    module: 'DashSdk',
    method: 'shieldFromIdentityWithWaitResult',
    call: () => api.shieldFromIdentityWithWaitResult(M, { walletId: W, shieldedAccount: 0, identityId: I, amount: '7000' }),
    value: '99000',
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedUnshieldWithWaitResult',
    call: () => api.shieldedUnshieldWithWaitResult(M, {
      walletId: W, account: 0, toPlatformAddress: 'tdash1qq', amount: '100000',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedWithdrawWithWaitResult',
    call: () => api.shieldedWithdrawWithWaitResult(M, { walletId: W, account: 0, toCoreAddress: 'yXy', amount: '100000' }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedIdentityTopUpFromPoolWithWaitResult',
    call: () => api.shieldedIdentityTopUpFromPoolWithWaitResult(M, {
      walletId: W, account: 0, identityId: I, amount: '100000',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedIdentityCreateFromPoolWithWaitResult',
    call: () => api.shieldedIdentityCreateFromPoolWithWaitResult(M, {
      walletId: W,
      account: 0,
      identityIndex: 2,
      keys: [{ keyId: 0, keyType: 0, purpose: 0, securityLevel: 0, publicKey: key.publicKey, readOnly: false }],
      denomination: '10000000000',
      fallbackAddress: '00'.concat('12'.repeat(20)),
    }),
    value: I,
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedFundFromAssetLockWithWaitResult',
    call: () => api.shieldedFundFromAssetLockWithWaitResult(M, {
      walletId: W, fundingAccount: 0, amountDuffs: '100000', recipient: SHIELDED, operationId: 'op-1',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedResumeFundFromAssetLockWithWaitResult',
    call: () => api.shieldedResumeFundFromAssetLockWithWaitResult(M, {
      walletId: W, txid: TXID, vout: 0, recipient: SHIELDED,
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'seedShieldedPoolNotesWithWaitResult',
    call: () => api.seedShieldedPoolNotesWithWaitResult(M, {
      walletId: W, account: 0, targetTotalNotes: '250', fundingAccount: 0,
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenTransferWithWaitResult',
    call: () => api.shieldedTokenTransferWithWaitResult(M, { walletId: W, account: 0, contractId: C, tokenPosition: 0, recipient: SHIELDED, amount: '5' }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenUnshieldWithWaitResult',
    call: () => api.shieldedTokenUnshieldWithWaitResult(M, {
      walletId: W, account: 0, contractId: C, tokenPosition: 0, recipientIdentityId: I, amount: '5',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenPurchaseFromPoolWithWaitResult',
    call: () => api.shieldedTokenPurchaseFromPoolWithWaitResult(M, {
      walletId: W, account: 0, contractId: C, tokenPosition: 0, tokenCount: '5', totalAgreedPrice: '50',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenTransferFromIdentityWithWaitResult',
    call: () => api.shieldedTokenTransferFromIdentityWithWaitResult(M, {
      walletId: W, account: 0, contractId: C, tokenPosition: 0, identityId: I, recipient: SHIELDED, amount: '5',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenUnshieldFromIdentityWithWaitResult',
    call: () => api.shieldedTokenUnshieldFromIdentityWithWaitResult(M, {
      walletId: W, account: 0, contractId: C, tokenPosition: 0, identityId: I, recipientIdentityId: I, amount: '5',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenBurnFromPoolFromIdentityWithWaitResult',
    call: () => api.shieldedTokenBurnFromPoolFromIdentityWithWaitResult(M, {
      walletId: W, account: 0, contractId: C, tokenPosition: 0, identityId: I, amount: '5',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenShieldFromIdentityWithWaitResult',
    call: () => api.shieldedTokenShieldFromIdentityWithWaitResult(M, {
      walletId: W, shieldedAccount: 0, identityId: I, contractId: C, tokenPosition: 0, amount: '5',
    }),
    value: '95',
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenPurchaseToPoolFromIdentityWithWaitResult',
    call: () => api.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(M, {
      walletId: W,
      shieldedAccount: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      tokenCount: '5',
      totalAgreedPrice: '50',
    }),
  },
  {
    module: 'DashSdkShielded',
    method: 'shieldedTokenMintToPoolFromIdentityWithWaitResult',
    call: () => api.shieldedTokenMintToPoolFromIdentityWithWaitResult(M, {
      walletId: W, shieldedAccount: 0, identityId: I, contractId: C, tokenPosition: 0, amount: '5', publicNote: 'n',
    }),
  },
  {
    module: 'DashSdk',
    method: 'sendContactRequestWithWaitResult',
    call: () => api.sendContactRequestWithWaitResult(M, W, { senderId: I, recipientId: C, intent: 'first' }),
    value: { outcome: 'sent', missingShieldedAddress: null },
  },
  {
    module: 'DashSdkDashPay',
    method: 'sendContactRequestFromQrWithWaitResult',
    call: () => api.sendContactRequestFromQrWithWaitResult(M, W, I, 'dash:?du=alice', 'first'),
    value: { outcome: 'alreadySent', missingShieldedAddress: null },
  },
  {
    module: 'DashSdkDashPay',
    method: 'acceptPublicContactRequestWithWaitResult',
    call: () => api.acceptPublicContactRequestWithWaitResult(M, W, I, C, 'leaveOut'),
    value: { missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
  },
  {
    module: 'DashSdkDashPay',
    method: 'setContactInfoWithWaitResult',
    call: () => api.setContactInfoWithWaitResult(M, W, { identityId: I, contactId: C, alias: 'Al', hidden: false }),
    value: 'deferredUntilTwoContacts',
  },
  {
    module: 'DashSdkDashPay',
    method: 'createProfileWithWaitResult',
    call: () => api.createProfileWithWaitResult(M, W, { identityId: I, displayName: 'Alice' }),
    value: { displayName: 'Alice' },
  },
  {
    module: 'DashSdkDashPay',
    method: 'updateProfileWithWaitResult',
    call: () => api.updateProfileWithWaitResult(M, W, { identityId: I, publicMessage: 'hi' }),
    value: { displayName: 'Alice', publicMessage: 'hi' },
  },
  {
    module: 'DashSdkDashPay',
    method: 'claimInvitationWithWaitResult',
    call: () => api.claimInvitationWithWaitResult(M, W, {
      uri: 'dashpay://invite?x=1', identityIndex: 3, keys: [key], nowUnix: '1765000000',
    }),
    value: I,
  },
  {
    module: 'DashSdk',
    method: 'sendPrivateContactRequestWithWaitResult',
    call: () => api.sendPrivateContactRequestWithWaitResult(M, W, {
      senderId: I, recipientId: C, intent: 'first', account: 0,
    }),
    value: { outcome: 'sent', missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
  },
  {
    module: 'DashSdkDashPay',
    method: 'acceptPrivateContactRequestWithWaitResult',
    call: () => api.acceptPrivateContactRequestWithWaitResult(M, W, I, C, 0, 'give'),
    value: { missingShieldedAddress: null },
  },
  {
    module: 'DashSdkDashPay',
    method: 'sendKeyExchangeContactRequestWithWaitResult',
    call: () => api.sendKeyExchangeContactRequestWithWaitResult(M, W, {
      account: 0, senderId: I, recipientId: C, intent: 'first',
    }),
    value: 'sent',
  },
  {
    module: 'DashSdkDashPay',
    method: 'sendKeyExchangeContactRequestFromCodeWithWaitResult',
    call: () => api.sendKeyExchangeContactRequestFromCodeWithWaitResult(M, W, {
      account: 0, senderId: I, recipientId: C, code: 'dash:?du=alice',
    }),
    value: { outcome: 'alreadySent', hasContactCodeProof: null },
  },
  {
    module: 'DashSdkDashPay',
    method: 'acceptContactRequestThroughKeyExchangeWithWaitResult',
    call: () => api.acceptContactRequestThroughKeyExchangeWithWaitResult(M, W, I, C, 0),
  },
  {
    module: 'DashSdkContracts',
    method: 'createPrivateDocumentEntryWithWaitResult',
    call: () => api.createPrivateDocumentEntryWithWaitResult(M, W, {
      contractId: C,
      documentTypeName: 'note',
      senderIdentityId: I,
      recipientIdentityId: C,
      recipientKeyId: 2,
      auth: 'deniableMac',
      propertiesJson: '{"text":"hi"}',
    }),
    value: { commitment: '31'.repeat(32), senderKeyId: 1 },
  },
  {
    module: 'DashSdkAddresses',
    method: 'fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult',
    call: () => api.fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(M, W, {
      amountDuffs: '100000', fundingAccountIndex: 0, platformAccountIndex: 0, destinations: fundDestinations,
    }),
    value: [],
  },
  {
    module: 'DashSdkAddresses',
    method: 'resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult',
    call: () => api.resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(M, W, {
      outPointTxid: TXID, outPointVout: 0, platformAccountIndex: 0, destinations: fundDestinations,
    }),
    value: [],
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
  ResolvesWith<typeof api.updateIdentityWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.updateIdentityKeyLimitsAsReviewedWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.registerDpnsNameWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<typeof api.giveUpDpnsNameWithWaitResult, WalletWriteResult<api.DpnsNameGivenUp>>,
  ResolvesWith<typeof api.setDpnsNamePriceWithWaitResult, WalletWriteResult<api.DpnsMarketplaceName>>,
  ResolvesWith<typeof api.delistDpnsNameWithWaitResult, WalletWriteResult<api.DpnsMarketplaceName>>,
  ResolvesWith<typeof api.transferDpnsNameWithWaitResult, WalletWriteResult<api.DpnsMarketplaceName>>,
  ResolvesWith<typeof api.purchaseDpnsNameWithWaitResult, WalletWriteResult<api.DpnsMarketplaceName>>,
  ResolvesWith<typeof api.createDecisionProposalWithWaitResult, WalletWriteResult<api.CreatedProposalDocument>>,
  ResolvesWith<typeof api.editDecisionProposalWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<typeof api.createMultipleChoiceProposalWithWaitResult, WalletWriteResult<api.CreatedProposalDocument>>,
  ResolvesWith<typeof api.editMultipleChoiceProposalWithWaitResult, WalletWriteResult<string>>,
  ResolvesWith<
    typeof api.enterMultipleChoiceProposalChoiceWithWaitResult,
    WalletWriteResult<api.CreatedProposalDocument>
  >,
  ResolvesWith<typeof api.castMasternodeContestedResourceVoteWithWaitResult, WalletWriteResult<number>>,
  ResolvesWith<typeof api.masternodeWithdrawWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.trackedMasternodeWithdrawWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.transferFeeSharesWithWaitResult, WalletWriteResult<api.ContractFeeShareTransferState>>,
  ResolvesWith<typeof api.offerFeeSharesWithWaitResult, WalletWriteResult<api.ContractFeeShareOfferState>>,
  ResolvesWith<typeof api.withdrawFeeShareOfferWithWaitResult, WalletWriteResult<api.ContractFeeShareOfferState>>,
  ResolvesWith<typeof api.purchaseFeeSharesWithWaitResult, WalletWriteResult<api.ContractFeeSharePurchaseState>>,
  ResolvesWith<typeof api.moderateContractUserWithWaitResult, WalletWriteResult<api.ModeratedContractUser>>,
  ResolvesWith<typeof api.deleteContractDocumentWithWaitResult, WalletWriteResult<api.ContractDocumentDeletion>>,
  ResolvesWith<typeof api.restoreContractDocumentWithWaitResult, WalletWriteResult<api.ContractDocumentRestore>>,
  ResolvesWith<
    typeof api.changeContractDocumentFieldsWithWaitResult,
    WalletWriteResult<api.ContractDocumentFieldsChange>
  >,
  ResolvesWith<
    typeof api.proposeSettledContractDocumentDeletionWithWaitResult,
    WalletWriteResult<api.ContractTeamActionSignature>
  >,
  ResolvesWith<typeof api.approveContractTeamActionWithWaitResult, WalletWriteResult<api.ContractTeamActionSignature>>,
  ResolvesWith<typeof api.sendShieldedTipWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTransferWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldFromIdentityWithWaitResult, WalletWriteResult<api.Credits>>,
  ResolvesWith<typeof api.shieldedUnshieldWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedWithdrawWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedIdentityTopUpFromPoolWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedIdentityCreateFromPoolWithWaitResult, WalletWriteResult<api.IdentityId>>,
  ResolvesWith<typeof api.shieldedFundFromAssetLockWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedResumeFundFromAssetLockWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.seedShieldedPoolNotesWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenTransferWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenUnshieldWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenPurchaseFromPoolWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenTransferFromIdentityWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenUnshieldFromIdentityWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenBurnFromPoolFromIdentityWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenShieldFromIdentityWithWaitResult, WalletWriteResult<api.UInt64String>>,
  ResolvesWith<typeof api.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.shieldedTokenMintToPoolFromIdentityWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<typeof api.sendContactRequestWithWaitResult, WalletWriteResult<api.ContactRequestResult>>,
  ResolvesWith<typeof api.sendContactRequestFromQrWithWaitResult, WalletWriteResult<api.ContactRequestResult>>,
  ResolvesWith<typeof api.acceptPublicContactRequestWithWaitResult, WalletWriteResult<api.AcceptedContactRequest>>,
  ResolvesWith<typeof api.setContactInfoWithWaitResult, WalletWriteResult<api.ContactInfoPublishOutcome>>,
  ResolvesWith<typeof api.createProfileWithWaitResult, WalletWriteResult<api.DashPayProfile>>,
  ResolvesWith<typeof api.updateProfileWithWaitResult, WalletWriteResult<api.DashPayProfile>>,
  ResolvesWith<typeof api.claimInvitationWithWaitResult, WalletWriteResult<api.IdentityId>>,
  ResolvesWith<typeof api.sendPrivateContactRequestWithWaitResult, WalletWriteResult<api.ContactRequestResult>>,
  ResolvesWith<typeof api.acceptPrivateContactRequestWithWaitResult, WalletWriteResult<api.AcceptedContactRequest>>,
  ResolvesWith<
    typeof api.sendKeyExchangeContactRequestWithWaitResult,
    WalletWriteResult<api.KeyExchangeRequestOutcome>
  >,
  ResolvesWith<
    typeof api.sendKeyExchangeContactRequestFromCodeWithWaitResult,
    WalletWriteResult<api.KeyExchangeRequestFromCode>
  >,
  ResolvesWith<typeof api.acceptContactRequestThroughKeyExchangeWithWaitResult, WalletWriteEvidenceResult>,
  ResolvesWith<
    typeof api.createPrivateDocumentEntryWithWaitResult,
    WalletWriteResult<api.PrivateDocumentEntryCreated>
  >,
  ResolvesWith<
    typeof api.fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult,
    WalletWriteResult<api.PlatformAddressUpdatedBalance[]>
  >,
  ResolvesWith<
    typeof api.resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult,
    WalletWriteResult<api.PlatformAddressUpdatedBalance[]>
  >,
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
      true, true, true, true, true, true, true, true, true, true, true, true, true,
      true, true, true, true, true, true, true, true, true, true, true, true, true,
      true, true, true, true, true, true, true, true, true,
      true, true, true, true, true, true, true, true, true, true, true, true,
      true, true, true, true, true, true, true,
      true, true, true, true, true, true,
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

/**
 * The drain's form resolves with the plain call's outcome beside its evidence,
 * not with a `WalletWriteResult`: a drain reports a failure in its outcome, and
 * the evidence is `null` for one.
 */
describe('shieldedFundFromWalletDrainWithWaitResult', () => {
  const drainArgs = { walletId: W, operationId: '6f1c2d3e-4b5a-4c6d-8e7f-0a1b2c3d4e5f', fundingAccount: 0, recipient: SHIELDED };
  const completed: api.WalletDrainOutcome = { state: 'completed', outpoint: { txid: TXID, vout: 0 }, error: null };

  it('should declare that it resolves with the outcome beside the evidence', () => {
    // Compiles only when the form resolves with `WalletDrainWithEvidence`.
    const declared: ResolvesWith<
      typeof api.shieldedFundFromWalletDrainWithWaitResult,
      api.WalletDrainWithEvidence
    > = true;

    expect(declared).toBe(true);
  });

  it.each(fixture.cases)('should resolve with the outcome and the $name evidence as native gave them', async ({ js }) => {
    const resolved = { outcome: completed, evidence: js };
    nativeModuleOf('DashSdkShielded').shieldedFundFromWalletDrainWithWaitResult.mockResolvedValueOnce(resolved);

    const result = await api.shieldedFundFromWalletDrainWithWaitResult(M, drainArgs);

    expect(result).toStrictEqual(resolved);
  });

  it('should resolve a failed drain with its outcome and no evidence', async () => {
    const failed = {
      outcome: {
        state: 'pending',
        outpoint: { txid: TXID, vout: 0 },
        error: {
          domain: 'wallet',
          code: 20,
          consensusCode: null,
          consensusKind: null,
          delivery: 'maybeSent',
          retryable: false,
          message: 'the broadcast was not confirmed',
        },
      },
      evidence: null,
    };
    nativeModuleOf('DashSdkShielded').shieldedFundFromWalletDrainWithWaitResult.mockResolvedValueOnce(failed);

    const result = await api.shieldedFundFromWalletDrainWithWaitResult(M, drainArgs);

    expect(result).toStrictEqual(failed);
    expect(result.evidence).toBeNull();
    expect(result.outcome.state).toBe('pending');
  });

  // A rejection comes only from the bridge, before the native drain is entered: such a call
  // started nothing, and the rejection keeps the bridge's fields as the plain form's does.
  it.each([
    ['an argument native cannot read', 'args.operationId is not a UUID'],
    ['a manager that is no longer open', 'managerId names no open manager'],
  ])('should reject only as the plain form does, for %s', async (_, message) => {
    nativeModuleOf('DashSdkShielded').shieldedFundFromWalletDrainWithWaitResult.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message,
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        message,
      },
    });

    const error = await api.shieldedFundFromWalletDrainWithWaitResult(M, drainArgs)
      .then(() => null, (reason: unknown) => reason);

    expect(api.isDashSdkError(error)).toBe(true);
    expect((error as api.DashSdkError).domain).toBe('bridge');
    expect((error as api.DashSdkError).message).toBe(message);
  });
});
