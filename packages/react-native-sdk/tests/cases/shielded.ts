/**
 * Forwarding cases of `shielded.ts` (native module `DashSdkShielded`), run
 * by `tests/forwarding.test.ts`.
 */
import { ADDR, C, forward, I, M, W, written } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';
import type { WalletWriteEvidenceResult } from '../../src/tokens';

const OPERATION = '6f1c2b0e-8d3a-4b5c-9e7f-0a1b2c3d4e5f';
const TXID = 'ee'.repeat(32);
const ACTIVITY = 'ab'.repeat(32);
const TOKEN = 'cd'.repeat(32);

/** One batch of a seed pool run: a waited `shield_from_asset_lock` step. */
const [seedBatch] = (written('shield_from_asset_lock') as Extract<WalletWriteEvidenceResult, { kind: 'available' }>)
  .steps;

/** A seed pool run of two batches: two steps of one name, in the order they were sent. */
const seeded: WalletWriteEvidenceResult = { kind: 'available', steps: [seedBatch, { ...seedBatch }] };

/** A resume of a drain's lock refused as consumed, whose lock a proved read then showed consumed. */
const lockEffectProvedLater: WalletWriteEvidenceResult = {
  kind: 'available',
  steps: [{ step: 'shield_from_asset_lock', wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } } }],
};

const outcome = {
  state: 'pending',
  outpoint: { txid: TXID, vout: 0 },
  error: {
    domain: 'wallet',
    code: 6,
    consensusCode: null,
    consensusKind: null,
    delivery: 'maybeSent',
    retryable: false,
    message: 'unconfirmed',
  },
};

const record = {
  account: 0,
  activityId: ACTIVITY,
  identityId: I,
  nonce: '7',
  amount: '100000',
  status: 'retrying',
};

/** What holds a wallet: a transfer the wallet reads in full, one it reads nothing more of, and one it cannot read. */
const hold = {
  transfers: [
    {
      account: 0,
      activityId: ACTIVITY,
      recipient: ADDR,
      amount: '18446744073709551615',
      fee: '150000000',
      startedAtMs: '1700000000000',
      rebroadcasts: 2,
    },
    { account: 1, activityId: ACTIVITY, recipient: null, amount: null, fee: null, startedAtMs: null, rebroadcasts: 0 },
  ],
  unreadable: true,
};

const lock = {
  outPoint: `${TXID}:0`,
  status: 3,
  amountDuffs: '100000',
  account: 0,
  recipient: ADDR,
  operationId: null,
  createdAtMs: '1700000000000',
  updatedAtMs: '1700000000500',
};

const preview = {
  status: 'ready',
  candidateInputCount: '3',
  candidateBalanceDuffs: '250000',
  poolFeeCredits: '5000000',
  estimatedL1FeeDuffs: '226',
  estimatedRecipientCredits: '244774000',
  estimatedLockDuffs: '249774',
};

const poolBalance = {
  tokenId: TOKEN,
  dataContractId: C,
  tokenPosition: 0,
  account: 0,
  balance: '500',
  unspentNoteCount: 2,
  reservedBalance: '0',
  scannedNoteCount: '1024',
  poolNoteCount: '1024',
  scannedHeight: '120000',
  lastError: null,
};

const key = {
  keyId: 0,
  keyType: 0,
  purpose: 0,
  securityLevel: 0,
  publicKey: '02'.concat('11'.repeat(32)),
  readOnly: false,
};

/** The calls of `shielded.ts`, over the native module `DashSdkShielded`. */
export const cases: ForwardCase[] = [
  // Prover and fees
  forward('isShieldedProverReady', [], 'isShieldedProverReady', [], false),
  forward('warmUpShieldedProver', [], 'warmUpShieldedProver', [], undefined),
  forward('estimateShieldedFee', [M, 'unshield', 2], 'estimateShieldedFee', [M, 'unshield', 2], '6500000'),
  forward(
    'estimateShieldedFee',
    [M, 'tokenPurchaseFromPool', 3],
    'estimateShieldedFee',
    [M, 'tokenPurchaseFromPool', 3],
    '9000000',
    'another kind',
  ),

  // Spends from the pool
  (() => {
    const args = { walletId: W, account: 0, toPlatformAddress: 'tdash1qq', amount: '100000' };
    return forward('shieldedUnshield', [M, args], 'shieldedUnshield', [M, args], undefined);
  })(),
  (() => {
    const args = { walletId: W, account: 0, toCoreAddress: 'yXy', amount: '100000', coreFeePerByte: 1 };
    return forward('shieldedWithdraw', [M, args], 'shieldedWithdraw', [M, args], undefined);
  })(),
  (() => {
    const args = { walletId: W, account: 0, toCoreAddress: 'yXy', amount: '100000' };
    return forward('shieldedWithdraw', [M, args], 'shieldedWithdraw', [M, args], undefined, 'no fee rate');
  })(),
  (() => {
    const args = { walletId: W, account: 1, identityId: I, amount: '100000' };
    return forward('shieldedIdentityTopUpFromPool', [M, args], 'shieldedIdentityTopUpFromPool', [M, args], undefined);
  })(),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      identityIndex: 2,
      keys: [key, { ...key, keyId: 1, contractBounds: { kind: 'singleContract' as const, contractId: C } }],
      denomination: '10000000000',
      fallbackAddress: '00'.concat('12'.repeat(20)),
    };
    return forward('shieldedIdentityCreateFromPool', [M, args], 'shieldedIdentityCreateFromPool', [M, args], I);
  })(),
  (() => {
    const args = { walletId: W, account: 0, toPlatformAddress: 'tdash1qq', amount: '100000' };
    return forward('shieldedUnshieldWithWaitResult', [M, args], 'shieldedUnshieldWithWaitResult', [M, args], written('unshield'));
  })(),
  (() => {
    const args = { walletId: W, account: 0, toCoreAddress: 'yXy', amount: '100000', coreFeePerByte: 1 };
    return forward(
      'shieldedWithdrawWithWaitResult',
      [M, args],
      'shieldedWithdrawWithWaitResult',
      [M, args],
      written('shielded_withdrawal'),
    );
  })(),
  (() => {
    const args = { walletId: W, account: 1, identityId: I, amount: '100000' };
    return forward(
      'shieldedIdentityTopUpFromPoolWithWaitResult',
      [M, args],
      'shieldedIdentityTopUpFromPoolWithWaitResult',
      [M, args],
      written('identity_top_up_from_shielded_pool'),
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      identityIndex: 2,
      keys: [key],
      denomination: '10000000000',
      fallbackAddress: '00'.concat('12'.repeat(20)),
    };
    // A create whose wait returned nothing, and whose identity proved reads found later.
    const proved: WalletWriteEvidenceResult = {
      kind: 'available',
      steps: [
        {
          step: 'identity_create_from_shielded_pool',
          wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } },
        },
      ],
    };
    return forward(
      'shieldedIdentityCreateFromPoolWithWaitResult',
      [M, args],
      'shieldedIdentityCreateFromPoolWithWaitResult',
      [M, args],
      { value: I, evidence: proved },
    );
  })(),

  // Identity debit recovery
  forward('shieldedIdentityDebitRecoveryRecords', [M, W], 'shieldedIdentityDebitRecoveryRecords', [M, W], [record]),
  (() => {
    const args = { walletId: W, account: 0, activityId: ACTIVITY, acknowledgePossibleExecution: true };
    return forward('abandonShieldedIdentityDebit', [M, args], 'abandonShieldedIdentityDebit', [M, args], undefined);
  })(),

  // The wallet's hold after a shielded transfer of unknown outcome
  forward('shieldedTransferHold', [M, W], 'shieldedTransferHold', [M, W], hold),
  (() => {
    const args = { walletId: W, account: 0, activityId: ACTIVITY, acknowledgePossibleExecution: true };
    return forward('releaseShieldedTransferHold', [M, args], 'releaseShieldedTransferHold', [M, args], undefined);
  })(),
  (() => {
    // Passed on as given: Rust refuses `false`.
    const args = { walletId: W, acknowledgePossibleExecution: false };
    return forward(
      'releaseUnreadableShieldedTransferHold',
      [M, args],
      'releaseUnreadableShieldedTransferHold',
      [M, args],
      undefined,
    );
  })(),

  // Funding the pool from Core
  (() => {
    const args = { walletId: W, fundingAccount: 0, amountDuffs: '100000', recipient: ADDR, operationId: 'fund-1' };
    return forward('shieldedFundFromAssetLock', [M, args], 'shieldedFundFromAssetLock', [M, args], undefined);
  })(),
  (() => {
    const args = { walletId: W, fundingAccount: 0, amountDuffs: '100000', recipient: ADDR, operationId: 'fund-1' };
    return forward(
      'shieldedFundFromAssetLockWithWaitResult',
      [M, args],
      'shieldedFundFromAssetLockWithWaitResult',
      [M, args],
      written('shield_from_asset_lock'),
    );
  })(),
  (() => {
    const args = { walletId: W, txid: TXID, vout: 0, recipient: ADDR };
    return forward(
      'shieldedResumeFundFromAssetLock',
      [M, args],
      'shieldedResumeFundFromAssetLock',
      [M, args],
      undefined,
    );
  })(),
  (() => {
    const args = { walletId: W, txid: TXID, vout: 0, recipient: ADDR };
    return forward(
      'shieldedResumeFundFromAssetLockWithWaitResult',
      [M, args],
      'shieldedResumeFundFromAssetLockWithWaitResult',
      [M, args],
      lockEffectProvedLater,
    );
  })(),
  forward('shieldedAssetLocks', [M, W], 'shieldedAssetLocks', [M, W], [lock]),
  (() => {
    const args = { walletId: W, account: 0, targetTotalNotes: '250', fundingAccount: 0, operationId: 'seed-1' };
    return forward('seedShieldedPoolNotes', [M, args], 'seedShieldedPoolNotes', [M, args], undefined);
  })(),
  (() => {
    const args = { walletId: W, account: 0, targetTotalNotes: '250', fundingAccount: 0, operationId: 'seed-1' };
    return forward(
      'seedShieldedPoolNotesWithWaitResult',
      [M, args],
      'seedShieldedPoolNotesWithWaitResult',
      [M, args],
      seeded,
    );
  })(),
  (() => {
    const args = { walletId: W, account: 0, targetTotalNotes: '0', fundingAccount: 0 };
    // A run that found the pool at its target sent nothing: the one write where no steps mean that.
    return forward(
      'seedShieldedPoolNotesWithWaitResult',
      [M, args],
      'seedShieldedPoolNotesWithWaitResult',
      [M, args],
      { kind: 'available', steps: [] },
      'at its target',
    );
  })(),

  // Wallet drains
  forward('shieldedWalletDrainPreview', [M, W, 0], 'shieldedWalletDrainPreview', [M, W, 0], preview),
  (() => {
    const args = {
      walletId: W,
      operationId: OPERATION,
      fundingAccount: 0,
      recipient: ADDR,
      minimumLockDuffs: '249774',
      minimumRecipientCredits: '244774000',
    };
    return forward('shieldedFundFromWalletDrain', [M, args], 'shieldedFundFromWalletDrain', [M, args], outcome);
  })(),
  (() => {
    const args = {
      walletId: W,
      operationId: OPERATION,
      fundingAccount: 0,
      recipient: ADDR,
      minimumLockDuffs: '249774',
      minimumRecipientCredits: '244774000',
    };
    return forward(
      'shieldedFundFromWalletDrainWithWaitResult',
      [M, args],
      'shieldedFundFromWalletDrainWithWaitResult',
      [M, args],
      { outcome, evidence: null },
      'a failed drain',
    );
  })(),
  (() => {
    const args = { walletId: W, operationId: OPERATION, fundingAccount: 0, recipient: ADDR };
    return forward(
      'shieldedFundFromWalletDrainWithWaitResult',
      [M, args],
      'shieldedFundFromWalletDrainWithWaitResult',
      [M, args],
      {
        outcome: { state: 'completed', outpoint: { txid: TXID, vout: 0 }, error: null },
        evidence: written('shield_from_asset_lock'),
      },
      'a completed drain',
    );
  })(),
  forward(
    'shieldedWalletDrainStatus',
    [M, W, OPERATION],
    'shieldedWalletDrainStatus',
    [M, W, OPERATION],
    { state: 'completed', outpoint: null, error: null },
  ),
  forward('walletDrainStartOffered', ['testnet'], 'walletDrainStartOffered', ['testnet'], true),
  forward('walletDrainPreviewAllowsStart', ['ready'], 'walletDrainPreviewAllowsStart', ['ready'], true),
  forward('walletDrainAttemptFinished', ['pending'], 'walletDrainAttemptFinished', ['pending'], false),
  (() => {
    const args = {
      attemptInFlight: false,
      lastRead: { kind: 'reported' as const, state: 'pending' as const },
      readNamedAssetLock: true,
    };
    return forward('walletDrainRecoveryAction', [args], 'walletDrainRecoveryAction', [args], 'resume');
  })(),
  (() => {
    const args = { attemptInFlight: false, lastRead: null, readNamedAssetLock: false };
    return forward(
      'walletDrainRecoveryAction',
      [args],
      'walletDrainRecoveryAction',
      [args],
      'checkAgain',
      'before any read',
    );
  })(),
  (() => {
    const args = { read: { kind: 'failed' as const }, attemptOverlappedRead: false };
    return forward('walletDrainKeepsStoredId', [args], 'walletDrainKeepsStoredId', [args], true);
  })(),
  (() => {
    const args = { fundingType: 5, status: 0, hasOperationId: true, hostHoldsStoredId: true };
    return forward('walletDrainLockListing', [args], 'walletDrainLockListing', [args], 'hidden');
  })(),
  (() => {
    const args = { fundingType: 99, status: 0, hasOperationId: false, hostHoldsStoredId: false };
    return forward('walletDrainLockListing', [args], 'walletDrainLockListing', [args], null, 'an unknown type');
  })(),

  // Token shielded pools
  forward('shieldedTokenPoolBalances', [M, W], 'shieldedTokenPoolBalances', [M, W], [poolBalance]),
  forward('shieldedTokenPoolWatch', [M, W, C, 0], 'shieldedTokenPoolWatch', [M, W, C, 0], TOKEN),
  forward('shieldedTokenPoolUnwatch', [M, W, TOKEN], 'shieldedTokenPoolUnwatch', [M, W, TOKEN], undefined),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      contractId: C,
      tokenPosition: 0,
      kind: 'unshield' as const,
      amount: '10',
    };
    return forward('shieldedTokenSpendPreview', [M, args], 'shieldedTokenSpendPreview', [M, args], {
      tokenNotes: 1,
      feeNotes: 1,
      fee: '7000000',
    });
  })(),
  (() => {
    const args = { walletId: W, account: 0, contractId: C, tokenPosition: 0, recipient: ADDR, amount: '10' };
    return forward('shieldedTokenTransfer', [M, args], 'shieldedTokenTransfer', [M, args], undefined);
  })(),
  (() => {
    const args = { walletId: W, account: 0, contractId: C, tokenPosition: 0, recipient: ADDR, amount: '10' };
    return forward(
      'shieldedTokenTransferWithWaitResult',
      [M, args],
      'shieldedTokenTransferWithWaitResult',
      [M, args],
      written('token_shielded_transfer_with_shielded_fee'),
    );
  })(),
  (() => {
    const args = { walletId: W, account: 0, contractId: C, tokenPosition: 0, recipientIdentityId: I, amount: '10' };
    return forward('shieldedTokenUnshield', [M, args], 'shieldedTokenUnshield', [M, args], undefined);
  })(),
  (() => {
    const args = { walletId: W, account: 0, contractId: C, tokenPosition: 0, recipientIdentityId: I, amount: '10' };
    return forward(
      'shieldedTokenUnshieldWithWaitResult',
      [M, args],
      'shieldedTokenUnshieldWithWaitResult',
      [M, args],
      written('token_unshield_with_shielded_fee'),
    );
  })(),
  forward(
    'shieldedTokenPurchaseAvailability',
    [M, C, 1],
    'shieldedTokenPurchaseAvailability',
    [M, C, 1],
    'noShieldedPool',
  ),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      contractId: C,
      tokenPosition: 0,
      tokenCount: '5',
      totalAgreedPrice: '500000',
    };
    return forward('shieldedTokenPurchaseFromPool', [M, args], 'shieldedTokenPurchaseFromPool', [M, args], undefined);
  })(),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      contractId: C,
      tokenPosition: 0,
      tokenCount: '5',
      totalAgreedPrice: '500000',
    };
    return forward(
      'shieldedTokenPurchaseFromPoolWithWaitResult',
      [M, args],
      'shieldedTokenPurchaseFromPoolWithWaitResult',
      [M, args],
      written('token_purchase_from_shielded_pool'),
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      recipient: ADDR,
      amount: '10',
    };
    return forward(
      'shieldedTokenTransferFromIdentity',
      [M, args],
      'shieldedTokenTransferFromIdentity',
      [M, args],
      undefined,
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      recipient: ADDR,
      amount: '10',
    };
    return forward(
      'shieldedTokenTransferFromIdentityWithWaitResult',
      [M, args],
      'shieldedTokenTransferFromIdentityWithWaitResult',
      [M, args],
      written('token_shielded_transfer'),
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      recipientIdentityId: I,
      amount: '10',
    };
    return forward(
      'shieldedTokenUnshieldFromIdentity',
      [M, args],
      'shieldedTokenUnshieldFromIdentity',
      [M, args],
      undefined,
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      account: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      recipientIdentityId: I,
      amount: '10',
    };
    return forward(
      'shieldedTokenUnshieldFromIdentityWithWaitResult',
      [M, args],
      'shieldedTokenUnshieldFromIdentityWithWaitResult',
      [M, args],
      written('token_unshield'),
    );
  })(),
  (() => {
    const args = { walletId: W, account: 0, identityId: I, contractId: C, tokenPosition: 0, amount: '10' };
    return forward(
      'shieldedTokenBurnFromPoolFromIdentity',
      [M, args],
      'shieldedTokenBurnFromPoolFromIdentity',
      [M, args],
      undefined,
    );
  })(),
  (() => {
    const args = { walletId: W, account: 0, identityId: I, contractId: C, tokenPosition: 0, amount: '10' };
    return forward(
      'shieldedTokenBurnFromPoolFromIdentityWithWaitResult',
      [M, args],
      'shieldedTokenBurnFromPoolFromIdentityWithWaitResult',
      [M, args],
      written('token_burn_from_pool'),
    );
  })(),
  (() => {
    const args = { walletId: W, shieldedAccount: 0, identityId: I, contractId: C, tokenPosition: 0, amount: '10' };
    return forward('shieldedTokenShieldFromIdentity', [M, args], 'shieldedTokenShieldFromIdentity', [M, args], '90');
  })(),
  (() => {
    const args = { walletId: W, shieldedAccount: 0, identityId: I, contractId: C, tokenPosition: 0, amount: '10' };
    return forward(
      'shieldedTokenShieldFromIdentityWithWaitResult',
      [M, args],
      'shieldedTokenShieldFromIdentityWithWaitResult',
      [M, args],
      { value: '90', evidence: written('token_shield') },
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      shieldedAccount: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      tokenCount: '5',
      totalAgreedPrice: '500000',
    };
    return forward(
      'shieldedTokenPurchaseToPoolFromIdentity',
      [M, args],
      'shieldedTokenPurchaseToPoolFromIdentity',
      [M, args],
      undefined,
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      shieldedAccount: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      tokenCount: '5',
      totalAgreedPrice: '500000',
    };
    return forward(
      'shieldedTokenPurchaseToPoolFromIdentityWithWaitResult',
      [M, args],
      'shieldedTokenPurchaseToPoolFromIdentityWithWaitResult',
      [M, args],
      written('token_direct_purchase_to_pool'),
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      shieldedAccount: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      amount: '10',
      publicNote: 'airdrop',
    };
    return forward(
      'shieldedTokenMintToPoolFromIdentity',
      [M, args],
      'shieldedTokenMintToPoolFromIdentity',
      [M, args],
      undefined,
    );
  })(),
  (() => {
    const args = {
      walletId: W,
      shieldedAccount: 0,
      identityId: I,
      contractId: C,
      tokenPosition: 0,
      amount: '10',
      publicNote: 'airdrop',
    };
    return forward(
      'shieldedTokenMintToPoolFromIdentityWithWaitResult',
      [M, args],
      'shieldedTokenMintToPoolFromIdentityWithWaitResult',
      [M, args],
      written('token_mint_to_pool'),
    );
  })(),
];
