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
 * Every promise rejects with code `NATIVE_ERROR_CODE` (`errors.ts`) and
 * `userInfo` holding `domain`, `code`, `consensusCode`, `consensusKind`,
 * `delivery`, `retryable` and `message` (see `DashSdkErrorInfo` in
 * `types.ts`).
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `OpenManagerOptions`. */
export type NativeOpenManagerOptions = {
  network: string;
  contextProvider?: string;
  iosStorePath?: string;
  androidKeySecurityPolicy?: string;
};

/** Plain shape of `CreateWalletOptions`. */
export type NativeCreateWalletOptions = {
  mnemonic: string;
  name?: string;
  birthHeight?: number;
};

/** Plain shape of `DiscoverIdentitiesOptions`. */
export type NativeDiscoverIdentitiesOptions = {
  startIndex?: number;
  gapLimit?: number;
};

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
  established: boolean;
  lastScannedIndex: string | null;
  source: string;
};

/** Plain shape of `ShieldedBalanceState`: `kind` is `unbound`, `restoreIncomplete` or `ready`; the other fields only for `ready`. */
export type NativeShieldedBalanceState = {
  kind: string;
  ordinarySpendableCredits?: string;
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

/** Plain shape of `ShieldedTipRecipientChange`: `kind` is `new`, `unchanged` or `changed`; `previous` only for `changed`. */
export type NativeShieldedTipRecipientChange = {
  kind: string;
  previous?: NativeShieldedTipRecipient;
};

/** Plain shape of `ShieldedTipReview`. */
export type NativeShieldedTipReview = {
  recipient: NativeShieldedTipRecipient;
  change: NativeShieldedTipRecipientChange;
  unresolved: boolean;
};

/** Plain shape of `ShieldedTipSource`: `kind` is `identity` (with `identityId`) or `account` (with `account`). */
export type NativeShieldedTipSource = {
  kind: string;
  identityId?: string;
  account?: number;
};

/** Plain shape of `ShieldedIdentityBalance`: `kind` is `unverified`, `unavailable` (with `account`) or `available` (with `account` and `credits`). */
export type NativeShieldedIdentityBalance = {
  kind: string;
  account?: number;
  credits?: string;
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
};

/** Plain shape of `SendShieldedTipArgs`. */
export type NativeSendShieldedTipArgs = {
  walletId: string;
  source: NativeShieldedTipSource;
  username: string;
  expectedRecipient: NativeShieldedTipRecipient;
  contactIdentityId?: string;
  amount: string;
  memo?: string;
};

/** Plain shape of `ShieldedTransferArgs`. */
export type NativeShieldedTransferArgs = {
  walletId: string;
  account: number;
  recipient: string;
  amount: string;
  memo?: string;
};

/** Plain shape of `ShieldFromPlatformAddressArgs`. */
export type NativeShieldFromPlatformAddressArgs = {
  walletId: string;
  shieldedAccount: number;
  paymentAccount: number;
  amount: string;
};

/** Plain shape of `ShieldFromIdentityArgs`. */
export type NativeShieldFromIdentityArgs = {
  walletId: string;
  shieldedAccount: number;
  identityId: string;
  amount: string;
};

/** Plain shape of `SendContactRequestArgs`. */
export type NativeSendContactRequestArgs = {
  senderId: string;
  recipientId: string;
  accountLabel?: string;
  autoAcceptProof?: string;
};

/** Plain shape of `SendPrivateContactRequestArgs`. */
export type NativeSendPrivateContactRequestArgs = {
  account: number;
  senderId: string;
  recipientId: string;
  accountLabel?: string;
  autoAcceptProof?: string;
};

/** Plain shape of `ContactLists`. */
export type NativeContactLists = {
  incoming: Array<string>;
  outgoing: Array<string>;
  established: Array<string>;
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
};

export interface Spec extends TurboModule {
  /** The single event stream; native emits a `NativeEvent` per event. */
  readonly onEvent: CodegenTypes.EventEmitter<NativeEvent>;

  // Setup
  openManager(options: NativeOpenManagerOptions): Promise<string>;
  closeManager(managerId: string): Promise<void>;
  configureShielded(managerId: string, dbPath: string): Promise<void>;
  loadWallets(managerId: string): Promise<Array<string>>;
  createWallet(managerId: string, options: NativeCreateWalletOptions): Promise<string>;
  deleteWallet(managerId: string, walletId: string): Promise<void>;
  walletIdentityIds(managerId: string, walletId: string): Promise<Array<string>>;
  discoverIdentities(
    managerId: string,
    walletId: string,
    options: NativeDiscoverIdentitiesOptions,
  ): Promise<Array<string>>;

  // Names
  resolveName(managerId: string, walletId: string, name: string): Promise<string | null>;
  searchNames(
    managerId: string,
    walletId: string,
    prefix: string,
    limit: number,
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
  shieldedDefaultAddress(managerId: string, walletId: string, account: number): Promise<string | null>;
  prepareShieldedIdentityAddress(managerId: string, walletId: string, identityId: string): Promise<string>;
  shieldedIdentityBalance(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<NativeShieldedIdentityBalance>;
  parseShieldedTipAmount(managerId: string, text: string): Promise<string>;
  reviewShieldedTip(
    managerId: string,
    walletId: string,
    username: string,
    contactIdentityId: string | null,
  ): Promise<NativeShieldedTipReview>;
  sendShieldedTip(managerId: string, args: NativeSendShieldedTipArgs): Promise<void>;
  shieldedTransfer(managerId: string, args: NativeShieldedTransferArgs): Promise<void>;
  shieldFromPlatformAddress(managerId: string, args: NativeShieldFromPlatformAddressArgs): Promise<void>;
  shieldFromIdentity(managerId: string, args: NativeShieldFromIdentityArgs): Promise<string>;

  // DashPay sync
  startDashPaySync(managerId: string): Promise<void>;
  stopDashPaySync(managerId: string): Promise<void>;
  setDashPaySyncInterval(managerId: string, seconds: string): Promise<void>;
  dashPaySyncNow(managerId: string): Promise<NativeDashPaySyncSummary>;

  // Contacts
  sendContactRequest(managerId: string, walletId: string, args: NativeSendContactRequestArgs): Promise<void>;
  sendPrivateContactRequest(
    managerId: string,
    walletId: string,
    args: NativeSendPrivateContactRequestArgs,
  ): Promise<void>;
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
    account: number,
  ): Promise<void>;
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
