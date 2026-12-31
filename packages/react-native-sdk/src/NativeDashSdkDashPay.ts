/**
 * Turbo Module spec of the native module `DashSdkDashPay`: the DashPay area
 * (`dashpay.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkDashPaySpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkDashPaySpec`, which
 * `ios/DashSdkDashPay.mm` and `DashSdkDashPayModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are `UnsafeObject`
 * (their fields are those of the public type named in the function's doc
 * comment in `dashpay.ts`), required numbers are nullable (native refuses
 * `null`), results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. A `...WithWaitResult`
 * method resolves with a `WalletWriteResult` of `tokens.ts`, a union codegen
 * cannot declare, so its result is an `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `DashPayProfile`, as `NativeDashSdk.ts` has it. */
export type NativeDashPayProfileResult = {
  displayName: string | null;
  publicMessage: string | null;
  avatarUrl: string | null;
  avatarHash: string | null;
  avatarFingerprint: string | null;
  corePaymentAddress: string | null;
  platformPaymentAddress: string | null;
  shieldedAddress: string | null;
};

/** Plain shape of `DashPayPaymentAddressSupport`. */
export type NativeDashPayPaymentAddressSupport = {
  core: boolean;
  platform: boolean;
  shielded: boolean;
};

/** Plain shape of `StoredContactRequest`. */
export type NativeStoredContactRequest = {
  ownerIdentityId: string;
  contactIdentityId: string;
  isOutgoing: boolean;
  senderKeyIndex: number;
  recipientKeyIndex: number;
  accountReference: number;
  coreHeightCreatedAt: number;
  createdAtMillis: string;
  autoAcceptProof: string | null;
  paymentChannelBroken: boolean;
  contactAlias: string | null;
  contactNote: string | null;
  contactHidden: boolean;
  contactAccountLabel: string | null;
};

/** Plain shape of `StoredIgnoredSender`. */
export type NativeStoredIgnoredSender = {
  ownerIdentityId: string;
  ignoredSenderId: string;
  ignoredAtMs: string;
};

/** Plain shape of `PrivateContactReadiness`. */
export type NativePrivateContactReadiness = {
  privatePaymentsRestored: boolean;
  privateStoreRead: boolean;
  unresolvedPrivatePayment: boolean;
  privatePaymentsRestoreFailed: boolean;
};

/** Plain shape of `KeyExchangeContactSyncReport`. */
export type NativeKeyExchangeContactSyncReport = {
  newRequestCount: number;
  entriesRead: string;
  requestsOpened: string;
  requestsRejected: string;
  entriesNotYet: string;
  entriesNotServed: string;
  bucketsReadCount: number;
  identitiesWaitingCount: number;
  unpersistedIdentityCount: number;
  identitiesReplacedCount: number;
  wrappingKeyUnavailable: boolean;
  disposition: string;
};

/** Plain shape of `LatestContactRequests`. */
export type NativeLatestContactRequests = {
  sent: string;
  received: string;
  rotation: string;
};

/** Plain shape of `ShownContactCode`. */
export type NativeShownContactCode = {
  code: string;
  kind: string;
  validUntil: number;
  recorded: boolean;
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

/** Plain shape of `KeyExchangeRequestFromCode`. */
export type NativeKeyExchangeRequestFromCode = {
  outcome: string;
  hasContactCodeProof: boolean | null;
};

/** Plain shape of `ContactRequestSyncReport`. */
export type NativeContactRequestSyncReport = {
  failedIdentityIds: Array<string>;
  degradedIdentityIds: Array<string>;
  unpersistedIdentityIds: Array<string>;
  identitiesAttempted: number;
  complete: boolean;
  reachedNone: boolean;
};

/** Plain shape of `DashPayPaymentSent`. */
export type NativeDashPayPaymentSent = {
  txid: string;
  feeDuffs: string;
};

/** Plain shape of `DashPayPayment`. */
export type NativeDashPayPayment = {
  counterpartyIdentityId: string;
  amountDuffs: string;
  direction: number;
  status: number;
  txid: string;
  memo: string | null;
};

/** Plain shape of `StoredDashPayPayment`. */
export type NativeStoredDashPayPayment = {
  ownerIdentityId: string;
  counterpartyIdentityId: string;
  amountDuffs: string;
  direction: number;
  status: number;
  txid: string;
  memo: string | null;
  createdAtMs: string;
};

/** Plain shape of `InvitationDuffsLimits`. */
export type NativeInvitationDuffsLimits = {
  minDuffs: string;
  maxDuffs: string;
};

/** Plain shape of `InvitationPreview`. */
export type NativeInvitationPreview = {
  structurallyValid: boolean;
  isInstant: boolean;
  hasInviter: boolean;
  inviterUsername: string | null;
  amountDuffs: string;
  expiryUnix: string;
  inviterDisplayName: string | null;
  inviterAvatarUrl: string | null;
};

/** Plain shape of `StoredInvitation`. */
export type NativeStoredInvitation = {
  outPointHex: string;
  outPointTxid: string;
  outPointVout: number;
  walletId: string;
  fundingIndex: number;
  amountDuffs: string;
  expiryUnix: string;
  createdAtSecs: string;
  hasInviter: boolean;
  status: number;
  reclaimInFlight: boolean;
};

export interface Spec extends TurboModule {
  // Profiles
  createProfile(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeDashPayProfileResult>;
  createProfileWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  updateProfile(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeDashPayProfileResult>;
  updateProfileWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  syncProfiles(managerId: string, walletId: string): Promise<number>;
  paymentAddressSupport(managerId: string, walletId: string): Promise<NativeDashPayPaymentAddressSupport>;
  paymentAddressBytes(kind: string, text: string, network: string): Promise<string>;
  buildAutoAcceptQr(managerId: string, walletId: string, identityId: string, username: string): Promise<string>;
  sendContactRequestFromQr(
    managerId: string,
    walletId: string,
    senderIdentityId: string,
    uri: string,
    intent: string,
    shieldedAddress: string | null,
  ): Promise<NativeContactRequestResult>;
  sendContactRequestFromQrWithWaitResult(
    managerId: string,
    walletId: string,
    senderIdentityId: string,
    uri: string,
    intent: string,
    shieldedAddress: string | null,
  ): Promise<CodegenTypes.UnsafeObject>;
  showContactCode(
    managerId: string,
    walletId: string,
    identityId: string,
    username: string,
  ): Promise<NativeShownContactCode>;
  contactRequestsFromCode(managerId: string, walletId: string, identityId: string): Promise<Array<string>>;
  contactCodeUsername(code: string): Promise<string>;
  contactCodeKind(code: string): Promise<string>;

  // Contacts and requests
  dashPayContactRequests(managerId: string, ownerIdentityId: string): Promise<Array<NativeStoredContactRequest>>;
  setContactInfo(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  setContactInfoWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  ignoreContactSender(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    contactIdentityId: string,
  ): Promise<void>;
  unignoreContactSender(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    contactIdentityId: string,
  ): Promise<void>;
  dashPayIgnoredSenders(managerId: string, ownerIdentityId: string): Promise<Array<NativeStoredIgnoredSender>>;
  syncKeyExchangeContactRequests(managerId: string, walletId: string): Promise<NativeKeyExchangeContactSyncReport>;
  contactRequestRoute(
    managerId: string,
    walletId: string,
    identityId: string,
    contactId: string | null,
  ): Promise<string>;
  sendKeyExchangeContactRequest(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  sendKeyExchangeContactRequestWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  sendKeyExchangeContactRequestFromCode(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeKeyExchangeRequestFromCode>;
  sendKeyExchangeContactRequestFromCodeWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  acceptContactRequestThroughKeyExchange(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    senderIdentityId: string,
    account: number | null,
  ): Promise<void>;
  acceptContactRequestThroughKeyExchangeWithWaitResult(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    senderIdentityId: string,
    account: number | null,
  ): Promise<CodegenTypes.UnsafeObject>;
  keyExchangeRequestPending(
    managerId: string,
    walletId: string,
    senderIdentityId: string,
    recipientIdentityId: string,
  ): Promise<boolean>;
  latestContactRequests(
    managerId: string,
    walletId: string,
    identityId: string,
    contactId: string,
  ): Promise<NativeLatestContactRequests>;
  syncContactRequestsReporting(managerId: string, walletId: string): Promise<NativeContactRequestSyncReport>;
  acceptPrivateContactRequest(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    senderIdentityId: string,
    account: number | null,
    shieldedAddress: string | null,
  ): Promise<NativeAcceptedContactRequest>;
  acceptPrivateContactRequestWithWaitResult(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    senderIdentityId: string,
    account: number | null,
    shieldedAddress: string | null,
  ): Promise<CodegenTypes.UnsafeObject>;
  acceptPublicContactRequest(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    senderIdentityId: string,
    shieldedAddress: string | null,
  ): Promise<NativeAcceptedContactRequest>;
  acceptPublicContactRequestWithWaitResult(
    managerId: string,
    walletId: string,
    ourIdentityId: string,
    senderIdentityId: string,
    shieldedAddress: string | null,
  ): Promise<CodegenTypes.UnsafeObject>;
  privateContactReadiness(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<NativePrivateContactReadiness>;
  privatePaymentsRestoreFailure(managerId: string, walletId: string, identityId: string): Promise<string | null>;
  privatePairHeld(
    managerId: string,
    walletId: string,
    senderIdentityId: string,
    recipientIdentityId: string,
  ): Promise<boolean>;
  publicContactRequestUnconfirmed(
    managerId: string,
    walletId: string,
    senderIdentityId: string,
    recipientIdentityId: string,
  ): Promise<boolean>;

  // Payments
  sendDashPayPayment(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeDashPayPaymentSent | null>;
  contactPaymentSpendableBalance(managerId: string, walletId: string): Promise<string>;
  refreshDashPayPayments(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Array<NativeDashPayPayment> | null>;
  dashPayPayments(managerId: string, ownerIdentityId: string): Promise<Array<NativeStoredDashPayPayment>>;

  // Invitations
  invitationDuffsLimits(): Promise<NativeInvitationDuffsLimits>;
  invitationMinimumDuffs(managerId: string, walletId: string): Promise<string>;
  createInvitation(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  parseInvitation(managerId: string, walletId: string, uri: string): Promise<NativeInvitationPreview>;
  invitations(managerId: string, walletId: string): Promise<Array<NativeStoredInvitation>>;
  claimInvitation(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  claimInvitationWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  reclaimInvitationAsTopUp(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  reclaimInvitationAsTopUpWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  reclaimInvitationAsNewIdentity(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  reclaimInvitationAsNewIdentityWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkDashPay');
