/**
 * Shielded pool: the shielded (Orchard) pool beyond the calls `core.ts`
 * already has: funding the pool from Core funds (an asset lock, or a whole
 * wallet drain, "Max"), unshielding to a Platform address, withdrawing to
 * Core, topping up or creating an identity from the pool, the Halo 2
 * prover, fee estimates, recovery of identity debits, seeding the pool, and
 * the token shielded pools. Native module `DashSdkShielded`
 * (`NativeDashSdkShielded.ts`); `index.ts` re-exports this file.
 *
 * Every function forwards its arguments unchanged and returns what native
 * returns; the conventions of `core.ts` apply. Each doc comment names the
 * Swift call first, then the Kotlin call. The calls are on
 * `PlatformWalletManager` in both SDKs (on Android the drain calls are its
 * extension functions in `org.dashfoundation.dashsdk.wallet`). On iOS a call
 * that spends notes reads the stored mnemonic through `MnemonicResolver()`,
 * and an identity signs through `KeychainSigner(modelContainer:network:)`;
 * on Android the manager holds both.
 *
 * A call marked "iOS only" exists only in the Swift SDK: on Android it reads
 * its arguments and then rejects with a `bridge` error saying the Kotlin SDK
 * has no such method, as KotlinExampleApp lacks the feature too.
 */
import NativeDashSdkShielded from './NativeDashSdkShielded';
import { call } from './internal/call';
import { registerEmitter } from './internal/events';
import type { WalletWriteEvidenceResult, WalletWriteResult } from './tokens';
import type {
  Credits,
  DashSdkErrorInfo,
  Hex,
  IdentityId,
  ManagerId,
  Network,
  ShieldedAddress,
  Txid,
  UInt64String,
  WalletId,
} from './types';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * The consensus fee formula a pool-paid shielded transition is charged
 * under. Swift `PlatformWalletManager.ShieldedFeeKind`, Kotlin
 * `ShieldedProver.FeeKind`.
 *
 * - `transfer`: a shielded transfer or a shield (Kotlin `TransferOrShield`).
 * - `unshield`: an unshield to a Platform address.
 * - `withdrawal`: a withdrawal to a Core address.
 * - `shieldFromIdentity`: the fee floor an identity must hold on top of the
 *   amount it shields.
 * - `identityTopUpFromPool`: an identity top-up paid from the pool.
 * - `tokenPurchaseFromPool`: a token purchase paid from the pool, on top of
 *   the price.
 */
export type ShieldedFeeKind =
  | 'transfer'
  | 'unshield'
  | 'withdrawal'
  | 'shieldFromIdentity'
  | 'identityTopUpFromPool'
  | 'tokenPurchaseFromPool';

/** Arguments of {@link shieldedUnshield}. */
export interface ShieldedUnshieldArgs {
  walletId: WalletId;
  /** The shielded account whose notes pay. */
  account: number;
  /** The bech32m Platform address (`tdash1...` on testnet) that receives the credits. */
  toPlatformAddress: string;
  /** Credits the address receives; the fee is spent from the notes on top. */
  amount: Credits;
}

/** Arguments of {@link shieldedWithdraw}. */
export interface ShieldedWithdrawArgs {
  walletId: WalletId;
  account: number;
  /** The Core address (base58) that receives the withdrawal. */
  toCoreAddress: string;
  /** Credits taken from the pool for the withdrawal (the reserve the Core fee is paid from). */
  amount: Credits;
  /** Core fee rate in duffs per byte. Omitted: the SDK's default (`WithdrawalFees.defaultCoreFeePerByte` in both SDKs). */
  coreFeePerByte?: number;
}

/** Arguments of {@link shieldedIdentityTopUpFromPool}. */
export interface ShieldedIdentityTopUpFromPoolArgs {
  walletId: WalletId;
  account: number;
  /** Any identity on Platform; it does not have to belong to the wallet. */
  identityId: IdentityId;
  /** Credits the identity receives; the fee is spent from the notes on top. */
  amount: Credits;
}

/**
 * Contract bounds of a new identity key. Swift
 * `ManagedPlatformWallet.ContractBounds`, Kotlin `ContractBounds`.
 */
export type ShieldedIdentityKeyBounds =
  | { kind: 'singleContract'; contractId: Hex }
  | { kind: 'singleContractDocumentType'; contractId: Hex; documentType: string }
  | { kind: 'contractGroup'; contractGroupId: Hex };

/**
 * One public key of an identity to register: Swift
 * `ManagedPlatformWallet.IdentityPubkey`, Kotlin `IdentityPubkey`. The
 * numbers are the protocol's: `keyType` as rs-dpp numbers `KeyType`
 * (0 ECDSA_SECP256K1 ... 14 ML_DSA_65_ECDSA_P384_HASH256), `purpose` (0 AUTHENTICATION ...
 * 6 OWNER) and `securityLevel` (0 MASTER ... 3 MEDIUM).
 */
export interface ShieldedIdentityKey {
  keyId: number;
  keyType: number;
  purpose: number;
  securityLevel: number;
  /** The serialized public key. */
  publicKey: Hex;
  readOnly: boolean;
  contractBounds?: ShieldedIdentityKeyBounds;
  /** Credits the key may take from the identity over its lifetime. */
  totalBudget?: UInt64String;
  /** Block time in milliseconds from which the key can no longer sign. */
  expiresAt?: UInt64String;
}

/** Arguments of {@link shieldedIdentityCreateFromPool}. */
export interface ShieldedIdentityCreateFromPoolArgs {
  walletId: WalletId;
  account: number;
  /** The wallet's identity index the new identity takes: the `identityIndex` of `provisionNewIdentity`. */
  identityIndex: number;
  /**
   * The new identity's keys, whose private halves the SDK has already stored:
   * the `keys` of `provisionNewIdentity`, each written in this form.
   */
  keys: ShieldedIdentityKey[];
  /** The note value spent, in credits: one of the active protocol version's exit denominations. */
  denomination: Credits;
  /**
   * The Platform address, as its storage bytes (21 bytes for P2PKH or P2SH,
   * 33 for P2PQKH or P2PQSH), that receives the value less a penalty if the
   * creation fails a stateful check.
   */
  fallbackAddress: Hex;
}

/** Whether the wallet is retrying an identity-funded shield (Swift `ShieldedIdentityDebitRecoveryStatus`). */
export type ShieldedIdentityDebitRecoveryStatus = 'retrying' | 'parked' | 'unknown';

/**
 * A durable identity-funded shield record. It is named by the wallet id plus
 * `account` and `activityId`. `identityId`, `nonce` and `amount` are `null`
 * when the record cannot be read in full.
 */
export interface ShieldedIdentityDebitRecoveryRecord {
  account: number;
  activityId: Hex;
  identityId: IdentityId | null;
  nonce: UInt64String | null;
  amount: Credits | null;
  status: ShieldedIdentityDebitRecoveryStatus;
}

/** Arguments of {@link abandonShieldedIdentityDebit}. */
export interface AbandonShieldedIdentityDebitArgs {
  walletId: WalletId;
  account: number;
  activityId: Hex;
  /** The user's acknowledgement that the original payment may still execute; `false` is refused. */
  acknowledgePossibleExecution: boolean;
}

/**
 * A shielded transfer whose outcome is not known: it is being sent, or it may
 * have been sent and no proof of its outcome has arrived. Rust reads it from
 * the record it saved before sending. A value is `null` when the wallet
 * cannot read it.
 */
export interface UnresolvedShieldedTransfer {
  /** The shielded account whose notes it spends. */
  account: number;
  /** The id of its row in the shielded history: `entryId` of `shieldedActivity`. */
  activityId: Hex;
  /** The address it pays. When `null`, the wallet counts the transfer as paying anyone. */
  recipient: ShieldedAddress | null;
  amount: Credits | null;
  fee: Credits | null;
  /** When the wallet recorded it, in milliseconds since the epoch. */
  startedAtMs: UInt64String | null;
  /**
   * How far the re-broadcasts of it have come: 0 until a shielded sync claimed
   * the first one. Not a number of sendings: a sync after a long absence sends
   * once and moves this past every sending it missed.
   */
  rebroadcasts: number;
}

/** What holds a wallet's shielded transfers ({@link shieldedTransferHold}). Show it; keep no record of it. */
export interface ShieldedTransferHold {
  /** The transfers on file, ordered by account and history id. */
  transfers: UnresolvedShieldedTransfer[];
  /** A saved shielded spend of the wallet does not read back, so what it pays is not known. */
  unreadable: boolean;
}

/** Arguments of {@link releaseShieldedTransferHold}. */
export interface ReleaseShieldedTransferHoldArgs {
  walletId: WalletId;
  /** `account` of the {@link UnresolvedShieldedTransfer}. */
  account: number;
  /** `activityId` of the {@link UnresolvedShieldedTransfer}. */
  activityId: Hex;
  /** The user's acknowledgement that the transfer may have executed, or may still; `false` is refused. */
  acknowledgePossibleExecution: boolean;
}

/** Arguments of {@link releaseUnreadableShieldedTransferHold}. */
export interface ReleaseUnreadableShieldedTransferHoldArgs {
  walletId: WalletId;
  /** The user's acknowledgement that what is released may have executed, or may still; `false` is refused. */
  acknowledgePossibleExecution: boolean;
}

/** Arguments of {@link shieldedFundFromAssetLock}. */
export interface ShieldedFundFromAssetLockArgs {
  walletId: WalletId;
  /** The Core account index the asset lock is funded from. */
  fundingAccount: number;
  /** The asset lock's value in duffs. */
  amountDuffs: UInt64String;
  /** The 43-byte Orchard address that receives the lock value less the pool fee: the wallet's own, or anyone's. */
  recipient: ShieldedAddress;
  /** Optional Platform address, as storage bytes, for a surplus; structurally zero today. */
  surplusOutput?: Hex;
  /** Names this call's `shieldedAssetLockBuilt` event; chosen by the caller. */
  operationId?: string;
}

/** Arguments of {@link shieldedResumeFundFromAssetLock}. */
export interface ShieldedResumeFundFromAssetLockArgs {
  walletId: WalletId;
  /** The lock's txid in display order (see {@link Txid}): the txid part of its {@link ShieldedAssetLock.outPoint}. */
  txid: Txid;
  vout: number;
  recipient: ShieldedAddress;
  surplusOutput?: Hex;
}

/**
 * A stored asset lock that funds the shielded pool (funding type 5), as the
 * SDK stored it. Read with {@link shieldedAssetLocks}.
 */
export interface ShieldedAssetLock {
  /** `<txid in display order>:<vout>`, the row's key. */
  outPoint: string;
  /** The SDK's stored status: 0 built, 1 broadcast, 2 InstantSend-locked, 3 chain-locked, 4 consumed, 5 recovered from chain, 6 drain-completed. */
  status: number;
  amountDuffs: UInt64String;
  /** The Core account the lock was funded from. */
  account: number;
  /** The recipient the lock was built to pay, when it recorded one. */
  recipient: ShieldedAddress | null;
  /** The 16-byte operation id of the wallet drain that built the lock, as hex. */
  operationId: Hex | null;
  createdAtMs: UInt64String;
  updatedAtMs: UInt64String;
}

/** Arguments of {@link seedShieldedPoolNotes}. */
export interface SeedShieldedPoolNotesArgs {
  walletId: WalletId;
  /** The shielded account whose default address receives each batch's real note. */
  account: number;
  /** The pool note count to reach. */
  targetTotalNotes: UInt64String;
  /** The Core account index each batch's asset lock is funded from. */
  fundingAccount: number;
  /** Names this call's `shieldedSeedProgress` events; chosen by the caller. */
  operationId?: string;
}

/** Status of a {@link WalletDrainPreview}. */
export type WalletDrainPreviewStatus = 'ready' | 'insufficientFunds' | 'inputLimitMayBeExceeded';

/** An estimate of a wallet drain ("Max"). Show every amount as an estimate. */
export interface WalletDrainPreview {
  status: WalletDrainPreviewStatus;
  candidateInputCount: UInt64String;
  candidateBalanceDuffs: UInt64String;
  poolFeeCredits: Credits;
  estimatedL1FeeDuffs: UInt64String | null;
  /** Pass as `minimumRecipientCredits` when the user confirms. */
  estimatedRecipientCredits: Credits | null;
  /** Pass as `minimumLockDuffs` when the user confirms. */
  estimatedLockDuffs: UInt64String | null;
}

/** Arguments of {@link shieldedFundFromWalletDrain}. */
export interface ShieldedFundFromWalletDrainArgs {
  walletId: WalletId;
  /**
   * The operation id, a UUID in its canonical text form. Store it durably
   * before calling; a repeated id names the same operation, and it is never
   * replaced by a new one after an unknown result.
   */
  operationId: string;
  fundingAccount: number;
  recipient: ShieldedAddress;
  minimumLockDuffs?: UInt64String;
  minimumRecipientCredits?: Credits;
}

/** State of a wallet drain operation. */
export type WalletDrainState = 'notSent' | 'pending' | 'completed';

/** The asset lock of a wallet drain. */
export interface WalletDrainOutpoint {
  /**
   * The lock's txid in display order (see {@link Txid}): the txid part of
   * its {@link ShieldedAssetLock.outPoint}, as {@link shieldedResumeFundFromAssetLock} takes it.
   */
  txid: Txid;
  vout: number;
}

/**
 * What the SDK reports for one wallet drain operation id. `error` is the
 * error the call returned beside the outcome; it does not erase `outpoint`,
 * and neither an error nor an absent outpoint allows a new drain.
 */
export interface WalletDrainOutcome {
  state: WalletDrainState;
  outpoint: WalletDrainOutpoint | null;
  error: DashSdkErrorInfo | null;
}

/**
 * What {@link shieldedFundFromWalletDrainWithWaitResult} resolves with: the
 * plain call's outcome exactly as {@link shieldedFundFromWalletDrain}
 * resolves with it, beside the evidence of the drain's wait. A drain reports
 * a failure in its outcome instead of rejecting, and the wallet hands out
 * evidence only for a drain that succeeded, so `evidence` is `null` whenever
 * `outcome.error` is set, and otherwise holds what the call wrote, or why it
 * handed out none. This is the one wallet write whose `...WithWaitResult`
 * form does not resolve with a {@link WalletWriteResult}: that type means the
 * write succeeded, and a drain's outcome does not.
 */
export interface WalletDrainWithEvidence {
  outcome: WalletDrainOutcome;
  evidence: WalletWriteEvidenceResult | null;
}

/** One status read of a drain operation, as the drain rules take it. */
export type WalletDrainStatusRead = { kind: 'reported'; state: WalletDrainState } | { kind: 'failed' };

/** What a host offers for a stored drain operation id. */
export type WalletDrainRecoveryAction = 'inProgress' | 'resume' | 'checkAgain';

/** Where a tracked asset lock is listed, as far as wallet drains are concerned. */
export type WalletDrainLockListing = 'unaffected' | 'hidden' | 'offered';

/** Arguments of {@link walletDrainRecoveryAction}. */
export interface WalletDrainRecoveryActionArgs {
  attemptInFlight: boolean;
  /** `null` before any status read has finished. */
  lastRead: WalletDrainStatusRead | null;
  readNamedAssetLock: boolean;
}

/** Arguments of {@link walletDrainKeepsStoredId}. */
export interface WalletDrainKeepsStoredIdArgs {
  read: WalletDrainStatusRead;
  attemptOverlappedRead: boolean;
}

/** Arguments of {@link walletDrainLockListing}. */
export interface WalletDrainLockListingArgs {
  /** The stored lock's funding type. */
  fundingType: number;
  /** The stored lock's status. */
  status: number;
  hasOperationId: boolean;
  hostHoldsStoredId: boolean;
}

/** One account's tokens in one watched token shielded pool. Amounts are in the token's smallest unit. */
export interface ShieldedTokenPoolBalance {
  tokenId: Hex;
  dataContractId: Hex;
  tokenPosition: number;
  account: number;
  /** Unspent notes no spend in flight holds: what a spend can use now. */
  balance: UInt64String;
  unspentNoteCount: number;
  /** Unspent notes a spend in flight holds; not part of `balance`. */
  reservedBalance: UInt64String;
  scannedNoteCount: UInt64String | null;
  poolNoteCount: UInt64String | null;
  scannedHeight: UInt64String | null;
  lastError: string | null;
}

/** Which token pool spend {@link shieldedTokenSpendPreview} asks about. */
export type ShieldedTokenPoolSpendKind = 'shieldedTransfer' | 'unshield';

/** What a token pool spend would take from an account's notes. */
export interface ShieldedTokenSpendPreview {
  tokenNotes: number;
  feeNotes: number;
  /** Credits, paid from the credit pool. */
  fee: Credits;
}

/** Arguments of {@link shieldedTokenSpendPreview}. */
export interface ShieldedTokenSpendPreviewArgs {
  walletId: WalletId;
  account: number;
  contractId: Hex;
  tokenPosition: number;
  kind: ShieldedTokenPoolSpendKind;
  amount: UInt64String;
}

/** Arguments of {@link shieldedTokenTransfer}. */
export interface ShieldedTokenTransferArgs {
  walletId: WalletId;
  account: number;
  contractId: Hex;
  tokenPosition: number;
  recipient: ShieldedAddress;
  amount: UInt64String;
}

/** Arguments of {@link shieldedTokenUnshield}. */
export interface ShieldedTokenUnshieldArgs {
  walletId: WalletId;
  account: number;
  contractId: Hex;
  tokenPosition: number;
  /** The identity whose token balance receives the tokens. */
  recipientIdentityId: IdentityId;
  amount: UInt64String;
}

/** Whether a token can be bought with {@link shieldedTokenPurchaseFromPool}. */
export type ShieldedTokenPurchaseAvailability = 'available' | 'noShieldedPool' | 'configurationUnreadable';

/** Arguments of {@link shieldedTokenPurchaseFromPool}. */
export interface ShieldedTokenPurchaseFromPoolArgs {
  walletId: WalletId;
  account: number;
  contractId: Hex;
  tokenPosition: number;
  tokenCount: UInt64String;
  /** The price the buyer agreed to, in credits. */
  totalAgreedPrice: Credits;
}

/** Arguments of {@link shieldedTokenTransferFromIdentity}. */
export interface ShieldedTokenTransferFromIdentityArgs extends ShieldedTokenTransferArgs {
  /** The identity that signs and pays the fee in credits. */
  identityId: IdentityId;
}

/** Arguments of {@link shieldedTokenUnshieldFromIdentity}. */
export interface ShieldedTokenUnshieldFromIdentityArgs extends ShieldedTokenUnshieldArgs {
  identityId: IdentityId;
}

/** Arguments of {@link shieldedTokenBurnFromPoolFromIdentity}. */
export interface ShieldedTokenBurnFromPoolFromIdentityArgs {
  walletId: WalletId;
  account: number;
  identityId: IdentityId;
  contractId: Hex;
  tokenPosition: number;
  amount: UInt64String;
}

/** Arguments of {@link shieldedTokenShieldFromIdentity}. */
export interface ShieldedTokenShieldFromIdentityArgs {
  walletId: WalletId;
  /** The shielded account whose default address receives the note. */
  shieldedAccount: number;
  identityId: IdentityId;
  contractId: Hex;
  tokenPosition: number;
  amount: UInt64String;
}

/** Arguments of {@link shieldedTokenPurchaseToPoolFromIdentity}. */
export interface ShieldedTokenPurchaseToPoolFromIdentityArgs {
  walletId: WalletId;
  shieldedAccount: number;
  identityId: IdentityId;
  contractId: Hex;
  tokenPosition: number;
  tokenCount: UInt64String;
  totalAgreedPrice: Credits;
}

/** Arguments of {@link shieldedTokenMintToPoolFromIdentity}. */
export interface ShieldedTokenMintToPoolFromIdentityArgs {
  walletId: WalletId;
  shieldedAccount: number;
  identityId: IdentityId;
  contractId: Hex;
  tokenPosition: number;
  amount: UInt64String;
  /** The mint's public note; omitted or empty means none. */
  publicNote?: string;
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/**
 * The events of `DashSdkShielded`, delivered to `addListener` with the other
 * modules' events.
 *
 * - `shieldedAssetLockBuilt`: {@link shieldedFundFromAssetLock} built its
 *   asset lock, before the lock was stored or broadcast. `txid` is in
 *   display order (see {@link Txid}), the order
 *   {@link shieldedResumeFundFromAssetLock} takes; `outPoint` is the stored
 *   row's key ({@link ShieldedAssetLock}), `<txid>:<vout>`. Both SDKs
 *   report it (Swift and Kotlin `onAssetLockBuilt`).
 * - `shieldedSeedProgress`: {@link seedShieldedPoolNotes} is about to run,
 *   or has run, batch `batchIndex`. Both SDKs report it before and after
 *   each batch (Swift `progress`, Kotlin `onProgress`).
 *
 * `operationId` is the one the call was given, or `null`.
 */
export type ShieldedEvent =
  | {
      type: 'shieldedAssetLockBuilt';
      managerId: ManagerId;
      walletId: WalletId;
      operationId: string | null;
      txid: Txid;
      vout: number;
      outPoint: string;
    }
  | {
      type: 'shieldedSeedProgress';
      managerId: ManagerId;
      walletId: WalletId;
      operationId: string | null;
      batchIndex: UInt64String;
      batchesTotalEstimate: UInt64String;
      poolNotesNow: UInt64String;
      target: UInt64String;
    };

declare module './types' {
  interface DashSdkAreaEvents {
    shielded: ShieldedEvent;
  }
}

registerEmitter((handler) => NativeDashSdkShielded.onEvent(handler));

// ---------------------------------------------------------------------------
// Prover and fees
// ---------------------------------------------------------------------------

/**
 * Whether the Halo 2 proving key has been built in this process. `false`
 * does not make a shielded spend fail: the next one builds it first (about
 * 30 seconds). No manager is needed: the key is process-wide.
 * iOS: `PlatformWalletManager.isShieldedProverReady` (static).
 * Android: `ShieldedProver.isReady()`.
 */
export function isShieldedProverReady(): Promise<boolean> {
  return call(() => NativeDashSdkShielded.isShieldedProverReady());
}

/**
 * Builds the Halo 2 proving key in the background, so the first shielded
 * spend does not wait for it, and resolves once it is built. A call made
 * during the build waits for it; a later one resolves at once. On Android a
 * build that fails is logged and leaves {@link isShieldedProverReady}
 * `false`; the next spend builds the key.
 * iOS: `PlatformWalletManager.warmUpShieldedProver()` (static).
 * Android: `ShieldedProver.warmUp()`.
 */
export function warmUpShieldedProver(): Promise<void> {
  return call(() => NativeDashSdkShielded.warmUpShieldedProver());
}

/**
 * The consensus fee, in credits, of a pool-paid shielded transition with
 * `numActions` Orchard actions (a single-note spend with change is 2), at
 * the protocol version the manager's network runs. No network request:
 * `configureShielded` learns that version in the background, and an
 * estimate read before that, or offline, is priced at the version the SDK
 * starts from and can be lower. The fee is the network's when
 * `verifiedVersion` of `protocolVersionInfo` is not `null` and equals
 * `effectiveVersion`.
 * iOS: `estimateShieldedFee(kind:numActions:)`.
 * Android: `estimateShieldedFee(kind, numActions)`.
 */
export function estimateShieldedFee(
  managerId: ManagerId,
  kind: ShieldedFeeKind,
  numActions: number,
): Promise<Credits> {
  return call(() => NativeDashSdkShielded.estimateShieldedFee(managerId, kind, numActions));
}

// ---------------------------------------------------------------------------
// Spends from the pool
// ---------------------------------------------------------------------------

/**
 * Spends notes of the wallet's shielded `account` to credit a Platform
 * address. Reads the stored mnemonic. A rejection with `delivery:
 * 'maybeSent'` (`shieldedSpendUnconfirmed`) may still execute: do not send
 * it again; the notes stay reserved until a sync settles them.
 * iOS: `shieldedUnshield(walletId:resolver:account:toPlatformAddress:amount:)`.
 * Android: `shieldedUnshield(walletId, toPlatformAddress, amount, account)`.
 */
export function shieldedUnshield(managerId: ManagerId, args: ShieldedUnshieldArgs): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedUnshield(managerId, args));
}

/**
 * {@link shieldedUnshield}, resolving with the evidence of the unshield's
 * wait (one step, `unshield`, always `waited`), or why the call handed out
 * none. Resolving at all means the unshield was sent. A rejection with
 * `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`) may still execute: do
 * not send it again; its notes stay reserved until a shielded sync settles
 * them.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedUnshieldWithWaitResult` (without a plan).
 * Android: `PlatformWalletManager.shieldedUnshieldWithWaitResult`.
 */
export function shieldedUnshieldWithWaitResult(
  managerId: ManagerId,
  args: ShieldedUnshieldArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedUnshieldWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Spends notes of the wallet's shielded `account` to withdraw to a Core
 * address. Reads the stored mnemonic. `maybeSent` as for
 * {@link shieldedUnshield}.
 * iOS: `shieldedWithdraw(walletId:resolver:account:toCoreAddress:amount:coreFeePerByte:)`.
 * Android: `shieldedWithdraw(walletId, toCoreAddress, amount, coreFeePerByte, account)`.
 */
export function shieldedWithdraw(managerId: ManagerId, args: ShieldedWithdrawArgs): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedWithdraw(managerId, args));
}

/**
 * {@link shieldedWithdraw}, resolving with the evidence of the withdrawal's
 * wait (one step, `shielded_withdrawal`, always `waited`), or why the call
 * handed out none. Resolving at all means the withdrawal was sent. A
 * rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`) may
 * still execute: do not send it again; its notes stay reserved until a
 * shielded sync settles them.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedWithdrawWithWaitResult` (without a plan).
 * Android: `PlatformWalletManager.shieldedWithdrawWithWaitResult`.
 */
export function shieldedWithdrawWithWaitResult(
  managerId: ManagerId,
  args: ShieldedWithdrawArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedWithdrawWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Tops up an existing identity's balance from the wallet's shielded notes
 * (type 22). The identity does not have to belong to the wallet, and no
 * identity key signs. Reads the stored mnemonic. `maybeSent` as for
 * {@link shieldedUnshield}.
 * iOS: `shieldedIdentityTopUpFromPool(walletId:resolver:account:identityId:amount:)`.
 * Android: `shieldedIdentityTopUpFromPool(walletId, identityId, amount, account)`.
 */
export function shieldedIdentityTopUpFromPool(
  managerId: ManagerId,
  args: ShieldedIdentityTopUpFromPoolArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedIdentityTopUpFromPool(managerId, args));
}

/**
 * {@link shieldedIdentityTopUpFromPool}, resolving with the evidence of the
 * top-up's wait (one step, `identity_top_up_from_shielded_pool`, always
 * `waited`), or why the call handed out none. Resolving at all means the
 * top-up was sent. A rejection with `delivery: 'maybeSent'`
 * (`shieldedSpendUnconfirmed`) may still execute: do not send it again; its
 * notes stay reserved until a shielded sync settles them.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedIdentityTopUpFromPoolWithWaitResult` (without a plan).
 * Android: `PlatformWalletManager.shieldedIdentityTopUpFromPoolWithWaitResult`.
 */
export function shieldedIdentityTopUpFromPoolWithWaitResult(
  managerId: ManagerId,
  args: ShieldedIdentityTopUpFromPoolArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedIdentityTopUpFromPoolWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Creates an identity funded by one shielded note of `denomination`
 * (type 20) and returns its id. The keys' private halves must already be
 * stored by the SDK (`provisionNewIdentity` does that); the
 * identity's new keys sign. Reads the stored mnemonic. Takes tens of seconds
 * for the proof.
 * iOS: `shieldedIdentityCreateFromPool(walletId:resolver:account:identityIndex:identityPubkeys:denomination:sendToAddressOnCreationFailure:identitySigner:)`.
 * Android: `shieldedIdentityCreateFromPool(walletId, identityIndex, keys, denomination, fallbackAddress, account)`.
 */
export function shieldedIdentityCreateFromPool(
  managerId: ManagerId,
  args: ShieldedIdentityCreateFromPoolArgs,
): Promise<IdentityId> {
  return call(() => NativeDashSdkShielded.shieldedIdentityCreateFromPool(managerId, args));
}

/**
 * {@link shieldedIdentityCreateFromPool}, returning the new identity's id
 * with the evidence of the create's wait: one step,
 * `identity_create_from_shielded_pool`. It is `waited`, or `absent` with
 * `effectProvedByLaterRead` when the wait returned no result and proved reads
 * then found an identity at the id the create derives holding every submitted
 * key. That read does not show which transition created the identity: the id
 * commits to the spent notes, so another device with the same seed spending
 * the same notes for the same keys makes the same identity. A create never
 * gives `provedByLaterRead`.
 *
 * A rejection with `delivery: 'maybeSent'` is one of two things, told apart
 * by its wallet `code`, and neither is to be sent again. A create whose
 * inputs are consumed (code 91) can never execute: proved reads showed every
 * note it spends already spent and the identity absent, so do not show an
 * identity as pending for it. It stays `maybeSent` because the notes may
 * have been used; they stay reserved until a shielded sync sees them spent.
 * Any other one is an unconfirmed create, which may still execute: show the
 * identity as pending; its note stays reserved until a shielded sync settles
 * it. Rust reports an unconfirmed create as wallet code 17; code 18, which
 * the other shielded spends use, reaches this call only for a panic in the
 * native call on Android.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedIdentityCreateFromPoolWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedIdentityCreateFromPoolWithWaitResult`.
 */
export function shieldedIdentityCreateFromPoolWithWaitResult(
  managerId: ManagerId,
  args: ShieldedIdentityCreateFromPoolArgs,
): Promise<WalletWriteResult<IdentityId>> {
  return call(
    () => NativeDashSdkShielded.shieldedIdentityCreateFromPoolWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteResult<IdentityId>>,
  );
}

// ---------------------------------------------------------------------------
// Identity debit recovery
// ---------------------------------------------------------------------------

/**
 * The durable records of the shields from an identity that a version of the
 * app from before the wallet's pending operations sent, active and archived:
 * the ones the wallet retries, parked ones, and abandoned ones whose outcome is
 * unknown. No private keys or signed bytes.
 *
 * A shield sent now ({@link shieldFromIdentity}) is never in this list: it is
 * one of {@link pendingOperations}. An empty list therefore says nothing about
 * it. An active record here still makes a new shield from its identity reject
 * with wallet code 55 (`shieldedIdentityDebitPending`), and one that cannot be
 * read does so for every identity of the wallet, until a shielded sync settles
 * it or the user gives it up ({@link abandonShieldedIdentityDebit}).
 * `shieldedIdentityDebitRecoveryRecords(walletId)` in both SDKs.
 */
export function shieldedIdentityDebitRecoveryRecords(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<ShieldedIdentityDebitRecoveryRecord[]> {
  return call(
    () => NativeDashSdkShielded.shieldedIdentityDebitRecoveryRecords(managerId, walletId) as Promise<
      ShieldedIdentityDebitRecoveryRecord[]
    >,
  );
}

/**
 * Stops the automatic retry of one shield
 * {@link shieldedIdentityDebitRecoveryRecords} lists and archives its record (a
 * shield sent now is given up with {@link abandonPendingOperation}). It does not cancel a payment already relayed: a new shield may
 * debit the identity again. Ask the user to acknowledge that first; Rust
 * refuses `acknowledgePossibleExecution: false`.
 * iOS: `abandonShieldedIdentityDebit(walletId:accountIndex:activityId:acknowledgePossibleExecution:)`.
 * Android: `abandonShieldedIdentityDebit(walletId, accountIndex, activityId, acknowledgePossibleExecution)`.
 */
export function abandonShieldedIdentityDebit(
  managerId: ManagerId,
  args: AbandonShieldedIdentityDebitArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.abandonShieldedIdentityDebit(managerId, args));
}

// ---------------------------------------------------------------------------
// The wallet's hold after a shielded transfer of unknown outcome
// ---------------------------------------------------------------------------

/**
 * What holds the wallet's shielded transfers: each one whose outcome is not
 * known, read from the records the wallet saved before sending them.
 *
 * While it lists a transfer, or `unreadable` is `true`, the wallet refuses
 * another shielded transfer, whoever it pays, and a payment into the pool for
 * the recipient of a listed transfer (for anyone, when that recipient is
 * `null` or `unreadable` is `true`). Both reject with wallet code 133
 * (`SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE`) and `delivery` `notSent`. A
 * payment into the pool for an address of the wallet itself is never refused.
 *
 * A transfer leaves the list when a shielded sync sees it executed or proves
 * that it never can, and when the user releases it
 * ({@link releaseShieldedTransferHold}). A balance, a restart or deleting the
 * wallet do not end the hold: a wallet added again from its phrase is still
 * held. Read it again after a shielded sync and after every send.
 * `shieldedTransferHold(walletId)` in both SDKs.
 */
export function shieldedTransferHold(managerId: ManagerId, walletId: WalletId): Promise<ShieldedTransferHold> {
  return call(() => NativeDashSdkShielded.shieldedTransferHold(managerId, walletId));
}

/**
 * Releases the hold of one transfer {@link shieldedTransferHold} lists, on the
 * user's word. It cancels nothing: the transfer may have executed, or may
 * still, so a payment made after the release can pay a second time. Run a
 * shielded sync first, which may settle the transfer with no risk, then ask
 * the user to acknowledge that; Rust refuses
 * `acknowledgePossibleExecution: false`. Refused too while a shielded transfer
 * or a tip from the wallet is being sent. A transfer that is settled already
 * is no error. Its row in the shielded history stays unknown until a sync
 * settles it.
 * iOS: `releaseShieldedTransferHold(walletId:accountIndex:activityId:acknowledgePossibleExecution:)`.
 * Android: `releaseShieldedTransferHold(walletId, accountIndex, activityId, acknowledgePossibleExecution)`.
 */
export function releaseShieldedTransferHold(
  managerId: ManagerId,
  args: ReleaseShieldedTransferHoldArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.releaseShieldedTransferHold(managerId, args));
}

/**
 * Releases the hold of the wallet's saved shielded spends that do not read
 * back ({@link ShieldedTransferHold.unreadable}), on the user's word. No sync
 * can settle a record it cannot read, so this is the one way out of that hold.
 * It covers the records that hold the wallet now: one that stops reading back
 * later holds it again. What such a record pays is not known, so the user has
 * to acknowledge the same as for {@link releaseShieldedTransferHold}, and it
 * is refused in the same cases.
 * iOS: `releaseUnreadableShieldedTransferHold(walletId:acknowledgePossibleExecution:)`.
 * Android: `releaseUnreadableShieldedTransferHold(walletId, acknowledgePossibleExecution)`.
 */
export function releaseUnreadableShieldedTransferHold(
  managerId: ManagerId,
  args: ReleaseUnreadableShieldedTransferHoldArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.releaseUnreadableShieldedTransferHold(managerId, args));
}

// ---------------------------------------------------------------------------
// Funding the pool from Core
// ---------------------------------------------------------------------------

/**
 * Funds the shielded pool from the wallet's Core funds: builds an asset lock
 * of `amountDuffs`, waits for its InstantSend or ChainLock proof, and
 * submits the shield (type 18) that pays `recipient` the lock value less the
 * pool fee. The recipient may be the wallet's own address or anyone's. Reads
 * the stored mnemonic. The note arrives with a later shielded sync. The wait
 * for a ChainLock has no deadline.
 *
 * A failure after the lock was built leaves it stored: list it with
 * {@link shieldedAssetLocks} and finish it with
 * {@link shieldedResumeFundFromAssetLock}. A `shieldedAssetLockBuilt` event
 * names the lock as soon as it is built.
 *
 * iOS: `shieldedFundFromAssetLock(walletId:fundingAccountIndex:amountDuffs:recipients:surplusOutput:onAssetLockBuilt:)`,
 * one recipient with no explicit credits.
 * Android: `shieldedFundFromAssetLock(walletId, recipientRaw43, amountDuffs, fundingAccountIndex, surplusOutput, onAssetLockBuilt)`.
 */
export function shieldedFundFromAssetLock(managerId: ManagerId, args: ShieldedFundFromAssetLockArgs): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedFundFromAssetLock(managerId, args));
}

/**
 * {@link shieldedFundFromAssetLock}, resolving with the evidence of the
 * shield's wait (one step, `shield_from_asset_lock`), or why the call handed
 * out none. Resolving at all means the funding succeeded. It emits the same
 * `shieldedAssetLockBuilt` event.
 *
 * The step holds what the wait established: the state the shield affects (the
 * lock, consumed), which alone does not prove that this shield executed. A
 * verified receipt of its success, when the node sent one, does: the step's
 * `executionProved` says which. When the shield was submitted again with a
 * ChainLock proof, the step holds the wait of that submission.
 *
 * The write holds an asset lock. A rejection with `delivery: 'lockHeld'`
 * names it in `heldAssetLock`: finish it with
 * {@link shieldedResumeFundFromAssetLock} (or its `...WithWaitResult` form),
 * never by funding again. A rejected resume is resumed again only when it is
 * `lockHeld` too. On Android a panic in the native call comes back as
 * `transactionBroadcastUnconfirmed` (wallet code 20): `maybeSent`, not
 * retryable, with no lock named; reconcile the stored locks
 * ({@link shieldedAssetLocks}) before sending a replacement.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedFundFromAssetLockWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedFundFromAssetLockWithWaitResult`.
 */
export function shieldedFundFromAssetLockWithWaitResult(
  managerId: ManagerId,
  args: ShieldedFundFromAssetLockArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedFundFromAssetLockWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Finishes a shield funding from an asset lock the wallet already tracks,
 * from whatever stage it reached. A lock that recorded its recipient pays
 * only that one. Reads the stored mnemonic.
 * iOS: `shieldedResumeFundFromAssetLock(walletId:outPointTxid:outPointVout:recipients:surplusOutput:)`.
 * Android: `shieldedResumeFundFromAssetLock(walletId, outPointTxid, outPointVout, recipientRaw43, surplusOutput)`.
 */
export function shieldedResumeFundFromAssetLock(
  managerId: ManagerId,
  args: ShieldedResumeFundFromAssetLockArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedResumeFundFromAssetLock(managerId, args));
}

/**
 * {@link shieldedResumeFundFromAssetLock}, resolving with the evidence of the
 * shield's wait (one step, `shield_from_asset_lock`), or why the call handed
 * out none. Resolving at all means the funding succeeded.
 *
 * The step holds what the wait established: the state the shield affects (the
 * lock, consumed), which alone does not prove that this shield executed. A
 * verified receipt of its success, when the node sent one, does: the step's
 * `executionProved` says which. When the shield was submitted again with a
 * ChainLock proof, the step holds the wait of that submission.
 *
 * A drain's lock can be done with no wait of this call, and the step then
 * carries the reason and no wait. Read the reason as it comes:
 *
 * - `earlierResultAdopted`: before anything was priced, proved or sent,
 *   Platform proved the lock consumed by an earlier attempt. This call sent
 *   nothing.
 * - `effectProvedByLaterRead`: this call submitted the shield, a node refused
 *   it as spending a lock that is already consumed, and a proved read made
 *   afterwards showed the lock consumed. That read proves the lock is
 *   consumed. It does not say which submission consumed it, this call's or an
 *   earlier attempt's.
 *
 * A drain's lock never gives `provedByLaterRead`.
 *
 * The write holds an asset lock. A rejection with `delivery: 'lockHeld'`
 * names it in `heldAssetLock`: finish it with
 * {@link shieldedResumeFundFromAssetLock} (or its `...WithWaitResult` form),
 * never by funding again. A rejected resume is resumed again only when it is
 * `lockHeld` too. On Android a panic in the native call comes back as
 * `transactionBroadcastUnconfirmed` (wallet code 20): `maybeSent`, not
 * retryable, with no lock named; reconcile the stored locks
 * ({@link shieldedAssetLocks}) before sending a replacement.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedResumeFundFromAssetLockWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedResumeFundFromAssetLockWithWaitResult`.
 */
export function shieldedResumeFundFromAssetLockWithWaitResult(
  managerId: ManagerId,
  args: ShieldedResumeFundFromAssetLockArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedResumeFundFromAssetLockWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Every asset lock the SDK has stored for the wallet that funds the shielded
 * pool (funding type 5), in no particular order: shield fundings, wallet
 * drains and seeding batches, finished or not. A local read of the SDK's own
 * store, no network request.
 * iOS: the `PersistentAssetLock` rows with `fundingTypeRaw == 5` of the wallet.
 * Android: `AssetLockDao.observeByWalletAndFundingType(walletId, 5)`, its current value.
 */
export function shieldedAssetLocks(managerId: ManagerId, walletId: WalletId): Promise<ShieldedAssetLock[]> {
  return call(() => NativeDashSdkShielded.shieldedAssetLocks(managerId, walletId));
}

/**
 * Devnet and testnet only (Rust refuses mainnet): adds notes to the shielded
 * pool until it holds `targetTotalNotes`, in batches of shields from Core
 * asset locks, each with one real note to the wallet's own address and
 * zero-value fillers. Batches run one after another and each waits for its
 * proven execution, so this can take a long time. `shieldedSeedProgress`
 * events report each batch. Reads the stored mnemonic.
 *
 * A failed run is classified as a whole and never names a lock. It rejects
 * with `delivery: 'notSent'` only when it failed before anything was sent (on
 * mainnet, which Rust refuses, or when the first batch was refused before its
 * lock was built, for example). Any other failure is `maybeSent`, with no
 * `heldAssetLock`, even when the failing batch holds a lock: batches before
 * it may have executed, and it may have too. Do not start another run on that
 * signal alone. Reconcile first: list the stored locks
 * ({@link shieldedAssetLocks}) and finish a batch's lock that is still held
 * with {@link shieldedResumeFundFromAssetLock} rather than funding it again.
 * A new run reads the pool's note count before it sends anything and seeds
 * only what is still missing (the failed run's last `shieldedSeedProgress`
 * event shows the count it saw). On Android a panic in the native call comes
 * back as `transactionBroadcastUnconfirmed` (wallet code 20): `maybeSent`,
 * not retryable, with no lock named.
 *
 * iOS: `seedShieldedPoolNotes(walletId:account:targetTotalNotes:fundingAccountIndex:progress:)`.
 * Android: `seedShieldedPoolNotes(walletId, targetTotalNotes, account, fundingAccountIndex, onProgress)`.
 */
export function seedShieldedPoolNotes(managerId: ManagerId, args: SeedShieldedPoolNotesArgs): Promise<void> {
  return call(() => NativeDashSdkShielded.seedShieldedPoolNotes(managerId, args));
}

/**
 * {@link seedShieldedPoolNotes}, resolving with the evidence of its waits, or
 * why the call handed out none. Resolving at all means the run succeeded. It
 * emits the same `shieldedSeedProgress` events.
 *
 * A run sends one shield per batch, so its evidence has one step per batch,
 * in the order the batches were sent, and every one of them is
 * `shield_from_asset_lock`, each as the funding's step is: this is the one
 * write whose steps share a name. Read the whole list; a lookup by step name
 * finds the first batch only. A run that found the pool at its target sends
 * nothing, and its evidence has no steps: the one write where no steps means
 * nothing was sent. A run that fails rejects and hands out no evidence, also
 * when earlier batches succeeded; the notes of those batches stay in the
 * pool.
 *
 * It fails exactly as the plain form does: see {@link seedShieldedPoolNotes}
 * for what a failed run reports and what to reconcile before another one.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.seedShieldedPoolNotesWithWaitResult`.
 * Android: `PlatformWalletManager.seedShieldedPoolNotesWithWaitResult`.
 */
export function seedShieldedPoolNotesWithWaitResult(
  managerId: ManagerId,
  args: SeedShieldedPoolNotesArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.seedShieldedPoolNotesWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

// ---------------------------------------------------------------------------
// Wallet drains ("Max")
// ---------------------------------------------------------------------------

/**
 * Estimates a drain of the wallet's Core funds at `fundingAccount` into the
 * pool, without reserving inputs, deriving addresses, signing or
 * broadcasting.
 * `shieldedWalletDrainPreview(walletId, fundingAccountIndex)` in both SDKs.
 */
export function shieldedWalletDrainPreview(
  managerId: ManagerId,
  walletId: WalletId,
  fundingAccount: number,
): Promise<WalletDrainPreview> {
  return call(
    () => NativeDashSdkShielded.shieldedWalletDrainPreview(managerId, walletId, fundingAccount) as Promise<
      WalletDrainPreview
    >,
  );
}

/**
 * Drains the wallet's permitted Core accounts at `fundingAccount` into one
 * shielded recipient. Store `operationId` durably first; Rust picks the
 * inputs and the amount and ties the asset lock to the id before sending. Ask
 * {@link walletDrainStartOffered} before a new drain. Reads the stored
 * mnemonic.
 *
 * A failure the SDK reports resolves: the outcome carries the state, the
 * asset lock if one exists and the error together (`error` then holds the SDK
 * error's fields). Do what the drain rules
 * ({@link walletDrainAttemptFinished}, {@link walletDrainRecoveryAction}) say
 * for it.
 *
 * A rejection comes only from the bridge, before the native drain is entered:
 * an argument the module cannot read, a `managerId` that names no open
 * manager (closed or removed), or, on Android, the module torn down before
 * the call started. That call started nothing. An earlier attempt with the
 * same operation id may still have run, so keep the id: read its status
 * ({@link shieldedWalletDrainStatus}) and do what the drain rules say before
 * starting another drain. Once the native drain is entered the promise
 * resolves with what the SDK returned, also when React Native tears the
 * module down meanwhile, as long as React Native can still deliver it.
 *
 * iOS: `shieldedFundFromWalletDrain(walletId:operationId:fundingAccountIndex:recipientRaw43:minimumLockDuffs:minimumRecipientCredits:)`.
 * Android: `shieldedFundFromWalletDrain(walletId, operationId, fundingAccountIndex, recipientRaw43, minimumLockDuffs, minimumRecipientCredits)`.
 */
export function shieldedFundFromWalletDrain(
  managerId: ManagerId,
  args: ShieldedFundFromWalletDrainArgs,
): Promise<WalletDrainOutcome> {
  return call(
    () => NativeDashSdkShielded.shieldedFundFromWalletDrain(managerId, args) as Promise<WalletDrainOutcome>,
  );
}

/**
 * {@link shieldedFundFromWalletDrain}, resolving with the plain call's
 * outcome, unchanged, beside the evidence of the drain's wait (see
 * {@link WalletDrainWithEvidence}). Like the plain form it resolves for a
 * failure the SDK reports, and rejects only in the bridge, before the native
 * drain is entered (see {@link shieldedFundFromWalletDrain}): such a call
 * started nothing, though an earlier attempt with the same operation id may
 * have run. `evidence` is `null` whenever the outcome has an error: read the
 * outcome's `state` for whether anything was sent, and do what the drain
 * rules ({@link walletDrainAttemptFinished},
 * {@link walletDrainRecoveryAction}) say for it, as for the plain call.
 *
 * The drain is one shield, so its evidence has one step,
 * `shield_from_asset_lock`. It holds what the wait established: the state the
 * shield affects (the lock, consumed), which alone does not prove that this
 * shield executed. A verified receipt of its success, when the node sent one,
 * does: the step's `executionProved` says which.
 *
 * A drain can complete with no wait of this call, and the step then carries
 * the reason and no wait. Read the reason as it comes:
 *
 * - `earlierResultAdopted`: before anything was priced, proved or sent,
 *   Platform proved the drain's lock consumed by an earlier attempt. This
 *   call sent nothing.
 * - `effectProvedByLaterRead`: this call submitted the shield, a node refused
 *   it as spending a lock that is already consumed, and a proved read made
 *   afterwards showed the lock consumed. That read proves the lock is
 *   consumed. It does not say which submission consumed it, this call's or an
 *   earlier attempt's.
 *
 * A drain never gives `provedByLaterRead`.
 *
 * The drain holds an asset lock: an outcome that is not completed goes on
 * only as the drain rules say for its operation id, never as a new drain. On
 * Android a panic in the native call comes back as an outcome whose error is
 * `transactionBroadcastUnconfirmed` (wallet code 20, `maybeSent`, not
 * retryable), with no evidence. When the Android SDK runs out of memory
 * holding the result, it resolves with the pending outcome the plain form
 * falls back to, carrying the prepared handback error and no evidence; read
 * the operation's status by its stored id
 * ({@link shieldedWalletDrainStatus}).
 *
 * It sends and fails exactly as the plain form does; only what it resolves
 * with differs. A broken or missing evidence never changes the outcome (see
 * {@link WalletWriteEvidenceResult}).
 *
 * iOS: `PlatformWalletManager.shieldedFundFromWalletDrainWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedFundFromWalletDrainWithWaitResult`.
 */
export function shieldedFundFromWalletDrainWithWaitResult(
  managerId: ManagerId,
  args: ShieldedFundFromWalletDrainArgs,
): Promise<WalletDrainWithEvidence> {
  return call(
    () => NativeDashSdkShielded.shieldedFundFromWalletDrainWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletDrainWithEvidence>,
  );
}

/**
 * Reads one drain operation by its id, also after a restart. Sends nothing.
 * Rejects when the read fails; neither that nor a pending state is evidence
 * that nothing was sent.
 * `shieldedWalletDrainStatus(walletId, operationId)` in both SDKs.
 */
export function shieldedWalletDrainStatus(
  managerId: ManagerId,
  walletId: WalletId,
  operationId: string,
): Promise<WalletDrainOutcome> {
  return call(
    () => NativeDashSdkShielded.shieldedWalletDrainStatus(managerId, walletId, operationId) as Promise<
      WalletDrainOutcome
    >,
  );
}

/**
 * Whether a NEW drain is offered on `network` (Rust's rule). Recovering an
 * existing one is offered everywhere and does not ask this.
 * iOS: `WalletDrainRules.startOffered(on:)`. Android: `WalletDrainRules.startOffered(network)`.
 */
export function walletDrainStartOffered(network: Network): Promise<boolean> {
  return call(() => NativeDashSdkShielded.walletDrainStartOffered(network));
}

/**
 * Whether a drain may start after a preview with `status` (Rust's rule).
 * `WalletDrainRules.previewAllowsStart(status)` in both SDKs.
 */
export function walletDrainPreviewAllowsStart(status: WalletDrainPreviewStatus): Promise<boolean> {
  return call(() => NativeDashSdkShielded.walletDrainPreviewAllowsStart(status));
}

/**
 * Whether a returned drain attempt in `state` needs nothing more (Rust's
 * rule). An attempt that is not finished is shown as failed, with its error.
 * `WalletDrainRules.attemptFinished(state)` in both SDKs.
 */
export function walletDrainAttemptFinished(state: WalletDrainState): Promise<boolean> {
  return call(() => NativeDashSdkShielded.walletDrainAttemptFinished(state));
}

/**
 * What the host offers for a stored drain operation id (Rust's rule):
 * `resume` only for a pending report that named an asset lock.
 * iOS: `WalletDrainRules.recoveryAction(attemptInFlight:lastRead:readNamedAssetLock:)`.
 * Android: `WalletDrainRules.recoveryAction(attemptInFlight, lastRead, readNamedAssetLock)`.
 */
export function walletDrainRecoveryAction(args: WalletDrainRecoveryActionArgs): Promise<WalletDrainRecoveryAction> {
  return call(() => NativeDashSdkShielded.walletDrainRecoveryAction(args) as Promise<WalletDrainRecoveryAction>);
}

/**
 * Whether the host keeps a stored drain operation id after a status read
 * (Rust's rule); `false` means remove it.
 * iOS: `WalletDrainRules.keepsStoredId(after:attemptOverlappedRead:)`.
 * Android: `WalletDrainRules.keepsStoredId(read, attemptOverlappedRead)`.
 */
export function walletDrainKeepsStoredId(args: WalletDrainKeepsStoredIdArgs): Promise<boolean> {
  return call(() => NativeDashSdkShielded.walletDrainKeepsStoredId(args));
}

/**
 * Where the host lists a stored asset lock, as far as wallet drains are
 * concerned (Rust's rule), or `null` for a funding type or status Rust does
 * not know: such a lock is offered nowhere.
 * iOS: `WalletDrainRules.lockListingIfKnown(fundingTypeRaw:statusRaw:hasOperationId:hostHoldsStoredId:)`.
 * Android: `WalletDrainRules.lockListingOrNull(fundingTypeRaw, statusRaw, hasOperationId, hostHoldsStoredId)`.
 */
export function walletDrainLockListing(args: WalletDrainLockListingArgs): Promise<WalletDrainLockListing | null> {
  return call(
    () => NativeDashSdkShielded.walletDrainLockListing(args) as Promise<WalletDrainLockListing | null>,
  );
}

// ---------------------------------------------------------------------------
// Token shielded pools
// ---------------------------------------------------------------------------

/**
 * The wallet's tokens in every token shielded pool it watches, one entry per
 * watched pool and bound account, as the local scan knows them.
 * `shieldedTokenPoolBalances(walletId)` in both SDKs.
 */
export function shieldedTokenPoolBalances(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<ShieldedTokenPoolBalance[]> {
  return call(() => NativeDashSdkShielded.shieldedTokenPoolBalances(managerId, walletId));
}

/**
 * Starts watching the shielded pool of the token at `tokenPosition` of
 * `contractId` for the wallet, and returns the token's id. The next
 * shielded sync scans it.
 * iOS: `shieldedTokenPoolWatch(walletId:dataContractId:tokenContractPosition:)`.
 * Android: `shieldedTokenPoolWatch(walletId, contractId, tokenPosition)`.
 */
export function shieldedTokenPoolWatch(
  managerId: ManagerId,
  walletId: WalletId,
  contractId: Hex,
  tokenPosition: number,
): Promise<Hex> {
  return call(() => NativeDashSdkShielded.shieldedTokenPoolWatch(managerId, walletId, contractId, tokenPosition));
}

/** Stops watching a token's shielded pool. `shieldedTokenPoolUnwatch(walletId, tokenId)` in both SDKs. */
export function shieldedTokenPoolUnwatch(managerId: ManagerId, walletId: WalletId, tokenId: Hex): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenPoolUnwatch(managerId, walletId, tokenId));
}

/**
 * The notes a token pool spend of `amount` would use and its fee, as Rust
 * picks them now. Nothing is reserved or sent. The fee is that of the
 * network's protocol version, which one proved read learns first when it is
 * not known yet.
 * iOS: `shieldedTokenSpendPreview(walletId:account:dataContractId:tokenContractPosition:kind:amount:)`.
 * Android: `shieldedTokenSpendPreview(walletId, contractId, tokenPosition, kind, amount, account)`.
 */
export function shieldedTokenSpendPreview(
  managerId: ManagerId,
  args: ShieldedTokenSpendPreviewArgs,
): Promise<ShieldedTokenSpendPreview> {
  return call(() => NativeDashSdkShielded.shieldedTokenSpendPreview(managerId, args));
}

/**
 * Sends tokens within the token's shielded pool to a shielded address
 * (type 26); the fee is paid from the wallet's credit notes. Reads the
 * stored mnemonic. `maybeSent` as for {@link shieldedUnshield}.
 * iOS: `shieldedTokenTransfer(walletId:resolver:account:dataContractId:tokenContractPosition:recipientRaw43:amount:)`.
 * Android: `shieldedTokenTransfer(walletId, contractId, tokenPosition, recipientRaw43, amount, account)`.
 */
export function shieldedTokenTransfer(managerId: ManagerId, args: ShieldedTokenTransferArgs): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenTransfer(managerId, args));
}

/**
 * {@link shieldedTokenTransfer}, resolving with the evidence of the
 * transfer's wait (one step, `token_shielded_transfer_with_shielded_fee`, the
 * wait as it came), or why the call handed out none.
 *
 * Resolving means the transfer was submitted and its wait came back, not that
 * it executed. The proof in that wait shows the state the transfer affects,
 * which alone does not prove that this transfer executed; a verified receipt
 * of its success, when the node sent one, does, and the step's
 * `executionProved` says which. The wallet keeps the transfer pending until a
 * shielded sync settles it either way.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the transfer may have executed: do not send it again.
 * Its token notes and the credit notes of its fee stay reserved until a
 * shielded sync settles it. On Android a panic in the native call comes back
 * as that error too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenTransferWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenTransferWithWaitResult`.
 */
export function shieldedTokenTransferWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenTransferArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenTransferWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Moves tokens out of the token's shielded pool into an identity's token
 * balance (type 27). Reads the stored mnemonic. `maybeSent` as for
 * {@link shieldedUnshield}.
 * iOS: `shieldedTokenUnshield(walletId:resolver:account:dataContractId:tokenContractPosition:recipientIdentityId:amount:)`.
 * Android: `shieldedTokenUnshield(walletId, contractId, tokenPosition, recipientIdentityId, amount, account)`.
 */
export function shieldedTokenUnshield(managerId: ManagerId, args: ShieldedTokenUnshieldArgs): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenUnshield(managerId, args));
}

/**
 * {@link shieldedTokenUnshield}, resolving with the evidence of the
 * unshield's wait (one step, `token_unshield_with_shielded_fee`, the wait as
 * it came), or why the call handed out none.
 *
 * Resolving means the unshield was submitted and its wait came back, not that
 * it executed. The proof in that wait shows the state the unshield affects,
 * which alone does not prove that this unshield executed; a verified receipt
 * of its success, when the node sent one, does, and the step's
 * `executionProved` says which. The wallet keeps the unshield pending until a
 * shielded sync settles it either way.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the unshield may have executed: do not send it again.
 * Its token notes and the credit notes of its fee stay reserved until a
 * shielded sync settles it. On Android a panic in the native call comes back
 * as that error too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenUnshieldWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenUnshieldWithWaitResult`.
 */
export function shieldedTokenUnshieldWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenUnshieldArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenUnshieldWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Whether the token can be bought with
 * {@link shieldedTokenPurchaseFromPool}, from the same proven read of its
 * configuration the purchase refuses on.
 * iOS: `shieldedTokenPurchaseAvailability(contractId:tokenPosition:)`.
 * Android: `shieldedTokenPurchaseAvailability(contractId, tokenPosition)`.
 */
export function shieldedTokenPurchaseAvailability(
  managerId: ManagerId,
  contractId: Hex,
  tokenPosition: number,
): Promise<ShieldedTokenPurchaseAvailability> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenPurchaseAvailability(managerId, contractId, tokenPosition) as Promise<
      ShieldedTokenPurchaseAvailability
    >,
  );
}

/**
 * Buys `tokenCount` tokens with the wallet's shielded credit notes
 * (type 28); they are minted as a note to the wallet in the token's pool.
 * Resolving means submitted, not confirmed: its activity stays pending until
 * a sync sees it. Reads the stored mnemonic. `maybeSent` as for
 * {@link shieldedUnshield}.
 * iOS: `shieldedTokenPurchaseFromPool(walletId:resolver:account:contractId:tokenPosition:tokenCount:totalAgreedPrice:)`.
 * Android: `shieldedTokenPurchaseFromPool(walletId, contractId, tokenPosition, tokenCount, totalAgreedPrice, account)`.
 */
export function shieldedTokenPurchaseFromPool(
  managerId: ManagerId,
  args: ShieldedTokenPurchaseFromPoolArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenPurchaseFromPool(managerId, args));
}

/**
 * {@link shieldedTokenPurchaseFromPool}, resolving with the evidence of the
 * purchase's wait (one step, `token_purchase_from_shielded_pool`, the wait as
 * it came), or why the call handed out none.
 *
 * Resolving means the purchase was submitted and its wait came back, not that
 * it executed. The proof in that wait shows the state the purchase affects,
 * which alone does not prove that this purchase executed; a verified receipt
 * of its success, when the node sent one, does, and the step's
 * `executionProved` says which. The wallet keeps the purchase pending until a
 * shielded sync settles it either way.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the purchase may have executed: do not send it again.
 * Its credit notes stay reserved until a shielded sync settles it. On Android
 * a panic in the native call comes back as that error too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenPurchaseFromPoolWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenPurchaseFromPoolWithWaitResult`.
 */
export function shieldedTokenPurchaseFromPoolWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenPurchaseFromPoolArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenPurchaseFromPoolWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * {@link shieldedTokenTransfer} with the fee paid by `identityId` in credits
 * instead of from the credit pool; the identity signs. Reads the stored
 * mnemonic for the note spend.
 * iOS: `shieldedTokenTransferFromIdentity(walletId:resolver:account:identityId:dataContractId:tokenContractPosition:recipientRaw43:amount:identitySigner:)`.
 * Android: `shieldedTokenTransferFromIdentity(walletId, identityId, contractId, tokenPosition, recipientRaw43, amount, account)`.
 */
export function shieldedTokenTransferFromIdentity(
  managerId: ManagerId,
  args: ShieldedTokenTransferFromIdentityArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenTransferFromIdentity(managerId, args));
}

/**
 * {@link shieldedTokenTransferFromIdentity}, resolving with the evidence of
 * the transfer's wait (one step, `token_shielded_transfer`, the wait as it
 * came), or why the call handed out none.
 *
 * Resolving means the transfer was submitted and its wait came back, not that
 * it executed. The proof in that wait shows the state the transfer affects,
 * which alone does not prove that this transfer executed; a verified receipt
 * of its success, when the node sent one, does, and the step's
 * `executionProved` says which. The wallet keeps the transfer pending until a
 * shielded sync settles it either way.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the transfer may have executed: do not send it again.
 * Its token notes stay reserved until a shielded sync settles it. On Android
 * a panic in the native call comes back as that error too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenTransferFromIdentityWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenTransferFromIdentityWithWaitResult`.
 */
export function shieldedTokenTransferFromIdentityWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenTransferFromIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenTransferFromIdentityWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * {@link shieldedTokenUnshield} with the fee paid by `identityId` in
 * credits; the identity signs.
 * iOS: `shieldedTokenUnshieldFromIdentity(walletId:resolver:account:identityId:dataContractId:tokenContractPosition:recipientIdentityId:amount:identitySigner:)`.
 * Android: `shieldedTokenUnshieldFromIdentity(walletId, identityId, contractId, tokenPosition, recipientIdentityId, amount, account)`.
 */
export function shieldedTokenUnshieldFromIdentity(
  managerId: ManagerId,
  args: ShieldedTokenUnshieldFromIdentityArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenUnshieldFromIdentity(managerId, args));
}

/**
 * {@link shieldedTokenUnshieldFromIdentity}, resolving with the evidence of
 * the unshield's wait (one step, `token_unshield`, the wait as it came), or
 * why the call handed out none.
 *
 * Resolving means the unshield was submitted and its wait came back, not that
 * it executed. The proof in that wait shows the state the unshield affects,
 * which alone does not prove that this unshield executed; a verified receipt
 * of its success, when the node sent one, does, and the step's
 * `executionProved` says which. The wallet keeps the unshield pending until a
 * shielded sync settles it either way.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the unshield may have executed: do not send it again.
 * Its token notes stay reserved until a shielded sync settles it. On Android
 * a panic in the native call comes back as that error too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenUnshieldFromIdentityWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenUnshieldFromIdentityWithWaitResult`.
 */
export function shieldedTokenUnshieldFromIdentityWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenUnshieldFromIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenUnshieldFromIdentityWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Burns tokens from the wallet's notes in the token's shielded pool;
 * `identityId` signs and pays the fee in credits.
 * iOS: `shieldedTokenBurnFromPoolFromIdentity(walletId:resolver:account:identityId:dataContractId:tokenContractPosition:amount:identitySigner:)`.
 * Android: `shieldedTokenBurnFromPoolFromIdentity(walletId, identityId, contractId, tokenPosition, amount, account)`.
 */
export function shieldedTokenBurnFromPoolFromIdentity(
  managerId: ManagerId,
  args: ShieldedTokenBurnFromPoolFromIdentityArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenBurnFromPoolFromIdentity(managerId, args));
}

/**
 * {@link shieldedTokenBurnFromPoolFromIdentity}, resolving with the evidence
 * of the burn's wait (one step, `token_burn_from_pool`, the wait as it came),
 * or why the call handed out none.
 *
 * Resolving means the burn was submitted and its wait came back, not that it
 * executed. The proof in that wait shows the state the burn affects, which
 * alone does not prove that this burn executed; a verified receipt of its
 * success, when the node sent one, does, and the step's `executionProved`
 * says which. The wallet keeps the burn pending until a shielded sync settles
 * it either way.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the burn may have executed: do not send it again. Its
 * token notes stay reserved until a shielded sync settles it. On Android a
 * panic in the native call comes back as that error too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentityWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentityWithWaitResult`.
 */
export function shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenBurnFromPoolFromIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Moves `amount` of an identity's token balance into the token's shielded
 * pool, as one note to `shieldedAccount`'s default address, and
 * returns the identity's token balance the result proof shows. The identity
 * signs and pays the fee. A `maybeSent` rejection may have executed: do not
 * call again to retry it (see
 * {@link shieldedTokenShieldFromIdentityWithWaitResult} for what a later
 * deposit does).
 * iOS: `shieldedTokenShieldFromIdentity(walletId:shieldedAccount:identityId:dataContractId:tokenContractPosition:amount:identitySigner:)`.
 * Android: `shieldedTokenShieldFromIdentity(walletId, identityId, contractId, tokenPosition, amount, shieldedAccount)`.
 */
export function shieldedTokenShieldFromIdentity(
  managerId: ManagerId,
  args: ShieldedTokenShieldFromIdentityArgs,
): Promise<UInt64String> {
  return call(() => NativeDashSdkShielded.shieldedTokenShieldFromIdentity(managerId, args));
}

/**
 * {@link shieldedTokenShieldFromIdentity}, returning the identity's token
 * balance the plain form returns with the evidence of the shield's wait (one
 * step, `token_shield`, the wait as it came).
 *
 * Resolving means the shield was submitted and its wait came back, not that
 * it executed. The proof in that wait shows the state the shield affects,
 * which alone does not prove that this shield executed; a verified receipt of
 * its success, when the node sent one, does, and the step's `executionProved`
 * says which. The wallet keeps the shield pending until a shielded sync
 * settles it either way.
 *
 * The shield spends no notes: the identity pays. A rejection with `delivery:
 * 'maybeSent'` (`shieldedSpendUnconfirmed`, wallet code 18) means it may have
 * executed: do not repeat it blindly. The wallet keeps a record of it under
 * the identity contract nonce it was signed with, and judges that record when
 * the next deposit of this token from this identity (a shield, a purchase
 * into the pool or a mint into the pool) is prepared, from what shielded
 * syncs have scanned of the token's pool and a fresh proof of the nonce. What
 * that next deposit does depends on the record:
 *
 * - While the earlier deposit is unresolved, its nonce is proved unused and
 *   no scan is outstanding: the next deposit goes out on the same nonce, and
 *   at most one of the two executes.
 * - While it is unresolved and that cannot be shown: the next deposit is
 *   refused before anything is sent, with `shieldedIdentityDebitPending`
 *   (wallet code 55, `delivery: 'notSent'`).
 * - Once it is settled (its note found in the scanned pool, or its nonce
 *   proved used at a height the scan covers without its note): the wallet
 *   forgets the record, and the next deposit is a new payment on a fresh
 *   nonce that executes on its own, in addition to the first if that one
 *   landed.
 *
 * So after a `maybeSent` deposit, a later deposit that goes through does not
 * tell whether the first one executed. Only the settled state does, and no
 * SDK exposes the record yet. Show the first as possibly executed, and do not
 * make a second deposit to retry it: decide whether to pay again neither from
 * a balance read nor from a second call going through, as a second deposit
 * made after the first settled pays again.
 * (`pendingOperations` and `shieldedIdentityDebitRecoveryRecords` list the
 * credit shields from an identity, not these deposits.) On Android a panic in the native call comes
 * back as `shieldedSpendUnconfirmed` (code 18), never as code 55.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenShieldFromIdentityWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenShieldFromIdentityWithWaitResult`.
 */
export function shieldedTokenShieldFromIdentityWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenShieldFromIdentityArgs,
): Promise<WalletWriteResult<UInt64String>> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenShieldFromIdentityWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteResult<UInt64String>>,
  );
}

/**
 * Buys tokens with an identity's credits and has them minted into the
 * token's shielded pool as a note to `shieldedAccount`'s default address;
 * the identity signs.
 * iOS: `shieldedTokenPurchaseToPoolFromIdentity(walletId:shieldedAccount:identityId:dataContractId:tokenContractPosition:tokenCount:totalAgreedPrice:identitySigner:)`.
 * Android: `shieldedTokenPurchaseToPoolFromIdentity(walletId, identityId, contractId, tokenPosition, tokenCount, totalAgreedPrice, shieldedAccount)`.
 */
export function shieldedTokenPurchaseToPoolFromIdentity(
  managerId: ManagerId,
  args: ShieldedTokenPurchaseToPoolFromIdentityArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenPurchaseToPoolFromIdentity(managerId, args));
}

/**
 * {@link shieldedTokenPurchaseToPoolFromIdentity}, resolving with the
 * evidence of the purchase's wait (one step, `token_direct_purchase_to_pool`,
 * the wait as it came), or why the call handed out none.
 *
 * Resolving means the purchase was submitted and its wait came back, not that
 * it executed. The proof in that wait shows the state the purchase affects,
 * which alone does not prove that this purchase executed; a verified receipt
 * of its success, when the node sent one, does, and the step's
 * `executionProved` says which. The wallet keeps the purchase pending until a
 * shielded sync settles it either way.
 *
 * The purchase spends no notes: the identity pays. A rejection with
 * `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`, wallet code 18) means
 * it may have executed: do not repeat it blindly. The wallet keeps a record
 * of it under the identity contract nonce it was signed with, and judges that
 * record when the next deposit of this token from this identity (a shield, a
 * purchase into the pool or a mint into the pool) is prepared, from what
 * shielded syncs have scanned of the token's pool and a fresh proof of the
 * nonce. What that next deposit does depends on the record:
 *
 * - While the earlier deposit is unresolved, its nonce is proved unused and
 *   no scan is outstanding: the next deposit goes out on the same nonce, and
 *   at most one of the two executes.
 * - While it is unresolved and that cannot be shown: the next deposit is
 *   refused before anything is sent, with `shieldedIdentityDebitPending`
 *   (wallet code 55, `delivery: 'notSent'`).
 * - Once it is settled (its note found in the scanned pool, or its nonce
 *   proved used at a height the scan covers without its note): the wallet
 *   forgets the record, and the next deposit is a new payment on a fresh
 *   nonce that executes on its own, in addition to the first if that one
 *   landed.
 *
 * So after a `maybeSent` deposit, a later deposit that goes through does not
 * tell whether the first one executed. Only the settled state does, and no
 * SDK exposes the record yet. Show the first as possibly executed, and do not
 * make a second deposit to retry it: decide whether to pay again neither from
 * a balance read nor from a second call going through, as a second deposit
 * made after the first settled pays again.
 * (`pendingOperations` and `shieldedIdentityDebitRecoveryRecords` list the
 * credit shields from an identity, not these deposits.) On Android a panic in the native call comes
 * back as `shieldedSpendUnconfirmed` (code 18), never as code 55.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult`.
 */
export function shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenPurchaseToPoolFromIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Mints new tokens straight into the token's shielded pool, as a note to
 * `shieldedAccount`'s default address; `identityId` must be allowed to mint
 * into the pool by itself, signs and pays the fee.
 * iOS: `shieldedTokenMintToPoolFromIdentity(walletId:shieldedAccount:identityId:dataContractId:tokenContractPosition:amount:publicNote:identitySigner:)`.
 * Android: `shieldedTokenMintToPoolFromIdentity(walletId, identityId, contractId, tokenPosition, amount, publicNote, shieldedAccount)`.
 */
export function shieldedTokenMintToPoolFromIdentity(
  managerId: ManagerId,
  args: ShieldedTokenMintToPoolFromIdentityArgs,
): Promise<void> {
  return call(() => NativeDashSdkShielded.shieldedTokenMintToPoolFromIdentity(managerId, args));
}

/**
 * {@link shieldedTokenMintToPoolFromIdentity}, resolving with the evidence of
 * the mint's wait (one step, `token_mint_to_pool`, the wait as it came), or
 * why the call handed out none.
 *
 * Resolving means the mint was submitted and its wait came back, not that it
 * executed. The proof in that wait shows the state the mint affects, which
 * alone does not prove that this mint executed; a verified receipt of its
 * success, when the node sent one, does, and the step's `executionProved`
 * says which. The wallet keeps the mint pending until a shielded sync settles
 * it either way.
 *
 * The mint spends no notes: the identity pays. A rejection with `delivery:
 * 'maybeSent'` (`shieldedSpendUnconfirmed`, wallet code 18) means it may have
 * executed: do not repeat it blindly. The wallet keeps a record of it under
 * the identity contract nonce it was signed with, and judges that record when
 * the next deposit of this token from this identity (a shield, a purchase
 * into the pool or a mint into the pool) is prepared, from what shielded
 * syncs have scanned of the token's pool and a fresh proof of the nonce. What
 * that next deposit does depends on the record:
 *
 * - While the earlier deposit is unresolved, its nonce is proved unused and
 *   no scan is outstanding: the next deposit goes out on the same nonce, and
 *   at most one of the two executes.
 * - While it is unresolved and that cannot be shown: the next deposit is
 *   refused before anything is sent, with `shieldedIdentityDebitPending`
 *   (wallet code 55, `delivery: 'notSent'`).
 * - Once it is settled (its note found in the scanned pool, or its nonce
 *   proved used at a height the scan covers without its note): the wallet
 *   forgets the record, and the next deposit is a new payment on a fresh
 *   nonce that executes on its own, in addition to the first if that one
 *   landed.
 *
 * So after a `maybeSent` deposit, a later deposit that goes through does not
 * tell whether the first one executed. Only the settled state does, and no
 * SDK exposes the record yet. Show the first as possibly executed, and do not
 * make a second deposit to retry it: decide whether to pay again neither from
 * a balance read nor from a second call going through, as a second deposit
 * made after the first settled pays again.
 * (`pendingOperations` and `shieldedIdentityDebitRecoveryRecords` list the
 * credit shields from an identity, not these deposits.) On Android a panic in the native call comes
 * back as `shieldedSpendUnconfirmed` (code 18), never as code 55.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTokenMintToPoolFromIdentityWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedTokenMintToPoolFromIdentityWithWaitResult`.
 */
export function shieldedTokenMintToPoolFromIdentityWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTokenMintToPoolFromIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkShielded.shieldedTokenMintToPoolFromIdentityWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}
