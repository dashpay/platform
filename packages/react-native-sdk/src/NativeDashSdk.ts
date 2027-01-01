/**
 * Turbo Module spec of the native `DashSdk` module. React Native's codegen
 * reads this file and generates the Objective-C++ protocol
 * (`NativeDashSdkSpec`) and the Java base class
 * (`org.dashfoundation.dashsdk.reactnative.NativeDashSdkSpec`) the iOS and
 * Android modules implement.
 *
 * Codegen accepts no unions of object types, so this file carries plain shapes:
 * a tagged union in `types.ts` is one object here with a `kind` or `type`
 * string and every variant's fields optional. `index.ts` maps between the two
 * at the type level only. The encoding rules of `types.ts` apply: bytes are
 * lowercase hex, 64-bit quantities are decimal strings.
 *
 * Arguments are declared so that native can check what it was given. React
 * Native does not type-check arguments, and on iOS a typed object argument is
 * read through a generated accessor that crashes on a value that is not an
 * object and turns a missing or wrong-typed number into 0 or 1. So:
 *
 * - An object argument is an untyped object here (`UnsafeObject`: an
 *   `NSDictionary` on iOS, a `ReadableMap` on Android). Its fields are the
 *   ones of the public type named in the method's doc comment in `index.ts`,
 *   and the native side reads and type-checks each one itself.
 * - A required number is declared nullable (`NSNumber` on iOS, `Double` on
 *   Android). `null` is not a value of it: native refuses it.
 *
 * A missing or `null` required argument or field, a field of the wrong type,
 * and a number that is not a whole number in range all reject as a `bridge`
 * error. A top-level argument of the wrong JavaScript type does too on iOS; on
 * Android React Native itself refuses it before the module runs, and the call
 * throws a plain JavaScript `Error`.
 *
 * Every promise rejects with code `NATIVE_ERROR_CODE` (`errors.ts`) and
 * `userInfo` holding `domain`, `code`, `consensusCode`, `consensusKind`,
 * `documentActionNotPermitted`, `delivery`, `heldAssetLock`, `retryable`, `platformRefusal` and `message`
 * (see `DashSdkErrorInfo` in `types.ts`).
 *
 * A `...WithWaitResult` method resolves with a `WalletWriteResult` or a
 * `WalletWriteEvidenceResult` of `tokens.ts`, a union codegen cannot
 * declare, so its result is an `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `DpnsSearchResult`. */
export type NativeDpnsSearchResult = {
  fullName: string;
  identityId: string;
};

/** Plain shape of `DashPayProfile`. */
export type NativeDashPayProfile = {
  displayName: string | null;
  publicMessage: string | null;
  avatarUrl: string | null;
  avatarHash: string | null;
  avatarFingerprint: string | null;
  corePaymentAddress: string | null;
  platformPaymentAddress: string | null;
  shieldedAddress: string | null;
};

/** Plain shape of `ShieldedAccountBalance`. */
export type NativeShieldedAccountBalance = {
  account: number;
  spendableCredits: string;
  reservedCredits: string;
  established: boolean;
  lastScannedIndex: string | null;
  source: string;
};

/** Plain shape of `ShieldedBalanceState`: `kind` is `unbound`, `restoreIncomplete` or `ready`; the other fields only for `ready`. */
export type NativeShieldedBalanceState = {
  kind: string;
  ordinarySpendableCredits?: string;
  ordinaryReservedCredits?: string;
  ordinaryBalanceEstablished?: boolean;
  accounts?: Array<NativeShieldedAccountBalance>;
};

/** Plain shape of `ShieldedBalanceUpdate`. */
export type NativeShieldedBalanceUpdate = {
  walletId: string;
  revision: string;
  state: NativeShieldedBalanceState;
};

/** Plain shape of `ShieldedTipRecipient`. */
export type NativeShieldedTipRecipient = {
  identityId: string;
  address: string;
};

/** Plain shape of `ShieldedTipRecipientChange`: `kind` is `new`, `unchanged`, `changed` or `maybePaid`; `previous` only for `changed`, `recipient` only for `maybePaid`. */
export type NativeShieldedTipRecipientChange = {
  kind: string;
  previous?: NativeShieldedTipRecipient;
  recipient?: NativeShieldedTipRecipient;
};

/** Plain shape of `ShieldedTipReview`. */
export type NativeShieldedTipReview = {
  recipient: NativeShieldedTipRecipient;
  change: NativeShieldedTipRecipientChange;
  unresolved: boolean;
};

/** Plain shape of `ShieldedIdentityBalance`: `kind` is `unverified`, `unavailable` (with `account`) or `available` (with `account` and `credits`). */
export type NativeShieldedIdentityBalance = {
  kind: string;
  account?: number;
  credits?: string;
};

/** Plain shape of `PaidShieldedAddress`: `kind` is `other`, `contact` (with `contactId`) or `unknownContact`. */
export type NativePaidShieldedAddress = {
  kind: string;
  contactId?: string;
};

/** Plain shape of `ReceivedShieldedPayment`. */
export type NativeReceivedShieldedPayment = {
  noteCommitment: string;
  paidTo: NativePaidShieldedAddress;
  credits: string;
  seenAtHeight: string;
  firstSeenMs: string | null;
  isSpent: boolean;
  needsOthersToSpend: boolean;
};

/** Plain shape of `ReceivedShieldedPayments`. */
export type NativeReceivedShieldedPayments = {
  isEstablished: boolean;
  isAccountProved: boolean;
  isEveryContactKnown: boolean;
  loneTransferFee: string;
  movableCredits: string;
  unspentFromContacts: string;
  payments: Array<NativeReceivedShieldedPayment>;
};

/** Plain shape of `ShieldedActivityEntry`. */
export type NativeShieldedActivityEntry = {
  account: number;
  entryId: string;
  kind: number;
  direction: number;
  status: number;
  amount: string;
  fee: string | null;
  blockHeight: string | null;
  createdAtMs: string;
  identityId: string | null;
  counterparty: string | null;
  memo: string | null;
  memoText: string | null;
  noteCommitments: Array<string>;
};

/** Plain shape of `ContactLists`. */
export type NativeContactLists = {
  incoming: Array<string>;
  outgoing: Array<string>;
  established: Array<string>;
};

/** Plain shape of `MissingShieldedAddress`. */
export type NativeMissingShieldedAddress = {
  reason: string;
  isExpected: boolean;
};

/** Plain shape of `ContactRequestResult`. */
export type NativeContactRequestResult = {
  outcome: string;
  missingShieldedAddress: NativeMissingShieldedAddress | null;
};

/** Plain shape of `AcceptedContactRequest`. */
export type NativeAcceptedContactRequest = {
  missingShieldedAddress: NativeMissingShieldedAddress | null;
};

/** Plain shape of `PrivateContactInfo`. */
export type NativePrivateContactInfo = {
  receivedPrivately: boolean;
  sentPrivately: boolean;
  shieldedAddress: string | null;
};

/** Plain shape of `DashPaySyncSummary`. */
export type NativeDashPaySyncSummary = {
  success: number;
  errors: number;
  syncUnixSeconds: string;
};

/** Plain shape of `PrivateContactSyncReport`. */
export type NativePrivateContactSyncReport = {
  requestCount: number;
  pagesRead: number;
  rejectedCount: number;
  nextPosition: string;
  complete: boolean;
  unpersistedIdentityCount: number;
};

/**
 * Plain shape of `PendingOperationKind`: `identityId`, `recipientId` and `tag`
 * only for the kinds that have them.
 */
export type NativePendingOperationKind = {
  kind: string;
  identityId?: string;
  recipientId?: string;
  tag?: number;
};

/**
 * Plain shape of `PendingOperationStatus`: `height`, `code` and `raw` only for
 * the statuses that have them.
 */
export type NativePendingOperationStatus = {
  kind: string;
  height?: string;
  code?: number;
  raw?: number;
};

/** Plain shape of `PendingOperation`, which the `pendingOperationResolved` event carries. */
export type NativePendingOperation = {
  id: string;
  walletId: string;
  kind: NativePendingOperationKind;
  status: NativePendingOperationStatus;
  isOpen: boolean;
  outcomeApplied: boolean;
  isStalled: boolean;
  canAbandon: boolean;
  createdAtUnixSeconds: string;
  lastAttemptAtUnixSeconds: string | null;
  closedAtUnixSeconds: string | null;
  rebroadcasts: number;
};

/**
 * Plain shape of `DashSdkEvent`: `type` names the variant and only that
 * variant's fields are set.
 */
export type NativeEvent = {
  type: string;
  managerId: string;
  walletId?: string;
  revision?: string;
  state?: NativeShieldedBalanceState;
  scanned?: string;
  blockHeight?: string;
  committed?: string;
  total?: string;
  syncUnixSeconds?: string;
  walletCount?: number;
  syncing?: boolean;
  operation?: NativePendingOperation;
};

export interface Spec extends TurboModule {
  /** The single event stream; native emits a `NativeEvent` per event. */
  readonly onEvent: CodegenTypes.EventEmitter<NativeEvent>;

  // Setup
  openManager(options: CodegenTypes.UnsafeObject): Promise<string>;
  closeManager(managerId: string): Promise<void>;
  configureShielded(managerId: string, dbPath: string): Promise<void>;
  loadWallets(managerId: string): Promise<Array<string>>;
  createWallet(managerId: string, options: CodegenTypes.UnsafeObject): Promise<string>;
  deleteWallet(managerId: string, walletId: string): Promise<void>;
  unlockWalletWithMnemonic(managerId: string, walletId: string, mnemonic: string): Promise<void>;
  lockWallet(managerId: string, walletId: string): Promise<void>;
  walletIdentityIds(managerId: string, walletId: string): Promise<Array<string>>;
  discoverIdentities(
    managerId: string,
    walletId: string,
    options: CodegenTypes.UnsafeObject,
  ): Promise<Array<string>>;

  // Names
  resolveName(managerId: string, walletId: string, name: string): Promise<string | null>;
  searchNames(
    managerId: string,
    walletId: string,
    prefix: string,
    limit: number | null,
  ): Promise<Array<NativeDpnsSearchResult>>;

  // Profiles
  getOwnProfile(managerId: string, walletId: string, identityId: string): Promise<NativeDashPayProfile | null>;
  getContactProfile(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    contactIdentityId: string,
  ): Promise<NativeDashPayProfile | null>;
  fetchProfile(managerId: string, identityId: string): Promise<NativeDashPayProfile | null>;
  paymentAddressString(kind: string, bytes: string, network: string): Promise<string | null>;

  // Shielded pool
  bindShielded(managerId: string, walletId: string, accounts: Array<number>): Promise<void>;
  startShieldedSync(managerId: string): Promise<void>;
  stopShieldedSync(managerId: string): Promise<void>;
  setShieldedSyncInterval(managerId: string, seconds: string): Promise<void>;
  syncShieldedNow(managerId: string): Promise<void>;
  shieldedBalance(managerId: string, walletId: string): Promise<NativeShieldedBalanceUpdate | null>;
  shieldedActivity(managerId: string, walletId: string): Promise<Array<NativeShieldedActivityEntry>>;
  shieldedDefaultAddress(managerId: string, walletId: string, account: number | null): Promise<string | null>;
  prepareShieldedIdentityAddress(managerId: string, walletId: string, identityId: string): Promise<string>;
  shieldedIdentityBalance(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<NativeShieldedIdentityBalance>;
  receivedShieldedPayments(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<NativeReceivedShieldedPayments>;
  parseShieldedTipAmount(managerId: string, text: string): Promise<string>;
  reviewShieldedTip(
    managerId: string,
    walletId: string,
    source: CodegenTypes.UnsafeObject,
    username: string,
    contactIdentityId: string | null,
  ): Promise<NativeShieldedTipReview>;
  sendShieldedTip(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  sendShieldedTipWithWaitResult(managerId: string, args: CodegenTypes.UnsafeObject): Promise<CodegenTypes.UnsafeObject>;
  shieldedTransfer(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTransferWithWaitResult(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  shieldFromPlatformAddress(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldFromIdentity(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  shieldFromIdentityWithWaitResult(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // DashPay sync
  startDashPaySync(managerId: string): Promise<void>;
  stopDashPaySync(managerId: string): Promise<void>;
  setDashPaySyncInterval(managerId: string, seconds: string): Promise<void>;
  dashPaySyncNow(managerId: string): Promise<NativeDashPaySyncSummary>;

  // Contacts
  sendContactRequest(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContactRequestResult>;
  sendContactRequestWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  sendPrivateContactRequest(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContactRequestResult>;
  sendPrivateContactRequestWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  syncContactRequests(managerId: string, walletId: string): Promise<void>;
  syncPrivateContactRequests(
    managerId: string,
    walletId: string,
    maxPages: number | null,
  ): Promise<NativePrivateContactSyncReport>;
  contactLists(managerId: string, walletId: string, identityId: string): Promise<NativeContactLists>;
  acceptContactRequest(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    senderIdentityId: string,
    account: number | null,
    shieldedAddress: string | null,
  ): Promise<NativeAcceptedContactRequest>;
  privateContact(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    contactIdentityId: string,
  ): Promise<NativePrivateContactInfo | null>;
  reserveContactPaymentAddress(
    managerId: string,
    walletId: string,
    fromIdentityId: string,
    toContactIdentityId: string,
  ): Promise<string>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdk');
