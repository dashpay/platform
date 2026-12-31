/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `shielded.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
import { written } from './evidence';

export const RESULTS: Readonly<Record<string, unknown>> = {
  shieldedAssetLocks: [
    {
      outPoint: `${'12'.repeat(32)}:0`,
      status: 2,
      amountDuffs: '100000',
      account: 0,
      recipient: 'ef'.repeat(43),
      operationId: null,
      createdAtMs: '1700000000000',
      updatedAtMs: '1700000000500',
    },
  ],
  shieldedIdentityDebitRecoveryRecords: [
    {
      account: 0,
      activityId: 'ab'.repeat(32),
      identityId: 'cd'.repeat(32),
      nonce: '3',
      amount: '100000',
      status: 'retrying',
    },
  ],
  shieldedTransferHold: {
    transfers: [
      {
        account: 0,
        activityId: 'ab'.repeat(32),
        recipient: 'ef'.repeat(43),
        amount: '100000',
        fee: null,
        startedAtMs: '1700000000000',
        rebroadcasts: 1,
      },
    ],
    unreadable: true,
  },
  shieldedTokenPoolBalances: [
    {
      tokenId: 'cd'.repeat(32),
      dataContractId: 'cc'.repeat(32),
      tokenPosition: 0,
      account: 0,
      balance: '500',
      unspentNoteCount: 2,
      reservedBalance: '0',
      scannedNoteCount: '1024',
      poolNoteCount: '1024',
      scannedHeight: '120000',
      lastError: null,
    },
  ],
  shieldedWalletDrainPreview: {
    status: 'ready',
    candidateInputCount: '3',
    candidateBalanceDuffs: '250000',
    poolFeeCredits: '5000000',
    estimatedL1FeeDuffs: '226',
    estimatedRecipientCredits: '244774000',
    estimatedLockDuffs: '249774',
  },
  shieldedFundFromWalletDrain: {
    state: 'completed',
    outpoint: { txid: 'ee'.repeat(32), vout: 0 },
    error: null,
  },
  shieldedIdentityCreateFromPool: 'cd'.repeat(32),
  shieldedUnshieldWithWaitResult: written('unshield'),
  shieldedWithdrawWithWaitResult: written('shielded_withdrawal'),
  shieldedIdentityTopUpFromPoolWithWaitResult: written('identity_top_up_from_shielded_pool'),
  shieldedIdentityCreateFromPoolWithWaitResult: {
    value: 'cd'.repeat(32),
    evidence: written('identity_create_from_shielded_pool'),
  },
  shieldedFundFromAssetLockWithWaitResult: written('shield_from_asset_lock'),
  shieldedResumeFundFromAssetLockWithWaitResult: written('shield_from_asset_lock'),
  seedShieldedPoolNotesWithWaitResult: written('shield_from_asset_lock'),
  shieldedFundFromWalletDrainWithWaitResult: {
    outcome: { state: 'completed', outpoint: { txid: 'ee'.repeat(32), vout: 0 }, error: null },
    evidence: written('shield_from_asset_lock'),
  },
  shieldedTokenTransferWithWaitResult: written('token_shielded_transfer_with_shielded_fee'),
  shieldedTokenUnshieldWithWaitResult: written('token_unshield_with_shielded_fee'),
  shieldedTokenPurchaseFromPoolWithWaitResult: written('token_purchase_from_shielded_pool'),
  shieldedTokenTransferFromIdentityWithWaitResult: written('token_shielded_transfer'),
  shieldedTokenUnshieldFromIdentityWithWaitResult: written('token_unshield'),
  shieldedTokenBurnFromPoolFromIdentityWithWaitResult: written('token_burn_from_pool'),
  shieldedTokenShieldFromIdentityWithWaitResult: { value: '90', evidence: written('token_shield') },
  shieldedTokenPurchaseToPoolFromIdentityWithWaitResult: written('token_direct_purchase_to_pool'),
  shieldedTokenMintToPoolFromIdentityWithWaitResult: written('token_mint_to_pool'),
};
