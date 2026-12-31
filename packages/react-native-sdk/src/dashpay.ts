/**
 * DashPay: DashPay profiles, contacts and payments beyond the calls
 * `core.ts` already has.
 *
 * This area's calls go here, over the native module `DashSdkDashPay`
 * (`NativeDashSdkDashPay.ts`), with its public types; `index.ts` re-exports this
 * file. See "Package layout" in the README for the checklist of a new call.
 *
 * On iOS a wallet is a `ManagedPlatformWallet`; on Android the DashPay calls
 * are on `ManagedPlatformWallet.dashpay` (class `Dashpay`). Both SDKs sign a
 * document with the manager's identity signer (iOS `KeychainSigner`, Android
 * `signerHandle`) and derive DashPay's contact keys through the manager's
 * mnemonic resolver, which reads the stored mnemonic.
 */
import NativeDashSdkDashPay from './NativeDashSdkDashPay';
import { call } from './internal/call';
import type { IdentityKey } from './identities';
import type { WalletWriteEvidenceResult, WalletWriteResult } from './tokens';
import type {
  AcceptedContactRequest,
  ContactRequestIntent,
  ContactRequestResult,
  Credits,
  DashPayProfile,
  Hex,
  IdentityId,
  ManagerId,
  Network,
  PaymentAddressKind,
  Txid,
  UInt64String,
  WalletId,
  ShieldedAddressChoice,
} from './types';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * What a profile write does with one payment address: keep the published
 * value, set it to stored bytes ({@link paymentAddressBytes} gives them), or
 * remove it. Swift `DashPayPaymentAddressUpdate`, Kotlin
 * `DashPayPaymentAddressUpdate`.
 */
export type PaymentAddressUpdate =
  | { action: 'keep' }
  | { action: 'set'; bytes: Hex }
  | { action: 'remove' };

/** Arguments of {@link createProfile} and {@link updateProfile}. */
export interface ProfileUpdateArgs {
  /** One of the wallet's identities. */
  identityId: IdentityId;
  /** Omitted: left out of the document. */
  displayName?: string;
  /** Omitted: left out of the document. */
  publicMessage?: string;
  /** Omitted: left out of the document. */
  avatarUrl?: string;
  /**
   * The avatar image the host downloaded from `avatarUrl`. The wallet hashes
   * it (SHA-256 and dHash), publishes only the hashes and drops the bytes.
   * Omitted: no hashes are published.
   */
  avatarBytes?: Hex;
  /** Omitted: `keep`, the default of both SDKs. */
  corePaymentAddress?: PaymentAddressUpdate;
  /** Omitted: `keep`, the default of both SDKs. */
  platformPaymentAddress?: PaymentAddressUpdate;
  /** Omitted: `keep`, the default of both SDKs. */
  shieldedAddress?: PaymentAddressUpdate;
}

/**
 * Which payment addresses a profile write may set on the network the wallet
 * is connected to, as the wallet reports it. Removing an address needs no
 * support.
 */
export interface DashPayPaymentAddressSupport {
  core: boolean;
  platform: boolean;
  shielded: boolean;
}

/**
 * One stored DashPay contact request row: one per owner identity, contact
 * and direction. A pair is established when both directions are stored.
 * The alias, note, hidden flag and payment-channel state are the
 * relationship's, written on both rows of an established pair and empty on
 * a pending one; the contact's account label is on the incoming row only.
 * The encrypted payloads are not included.
 */
export interface StoredContactRequest {
  ownerIdentityId: IdentityId;
  /** The recipient for an outgoing row, the sender for an incoming one. */
  contactIdentityId: IdentityId;
  /** `true`: the owner sent it; `false`: the contact sent it to the owner. */
  isOutgoing: boolean;
  senderKeyIndex: number;
  recipientKeyIndex: number;
  accountReference: number;
  /** The Core block height the request landed at. */
  coreHeightCreatedAt: number;
  /** When the request document was created, in milliseconds since the Unix epoch. */
  createdAtMillis: UInt64String;
  /** The request's auto-accept proof, when it carries one. */
  autoAcceptProof: Hex | null;
  /** The established relationship's payment channel is broken for good: ask the contact for a new request. */
  paymentChannelBroken: boolean;
  /** The owner's private alias for the contact (`contactInfo`). */
  contactAlias: string | null;
  /** The owner's private note (`contactInfo`). */
  contactNote: string | null;
  /** The owner hid the contact (`contactInfo.displayHidden`). */
  contactHidden: boolean;
  /** The label the contact gave the account they shared, decrypted; incoming rows only. */
  contactAccountLabel: string | null;
}

/** One stored ignored sender of an owner identity. */
export interface StoredIgnoredSender {
  ownerIdentityId: IdentityId;
  ignoredSenderId: IdentityId;
  /** When it was ignored on this device, in milliseconds since the Unix epoch. */
  ignoredAtMs: UInt64String;
}

/** Arguments of {@link setContactInfo}. */
export interface SetContactInfoArgs {
  /** One of the wallet's identities. */
  identityId: IdentityId;
  /** An established contact of it. */
  contactId: IdentityId;
  /** Omitted: no alias. */
  alias?: string;
  /** Omitted: no note. */
  note?: string;
  hidden: boolean;
}

/**
 * What became of the `contactInfo` document {@link setContactInfo} wrote.
 * Local state is updated in each case.
 *
 * - `published`: published on Platform, so other devices see it.
 * - `deferredUntilTwoContacts`: kept local until the identity has two
 *   established contacts (DIP-15).
 * - `skippedWatchOnly`: kept local; a watch-only identity cannot publish.
 */
export type ContactInfoPublishOutcome = 'published' | 'deferredUntilTwoContacts' | 'skippedWatchOnly';

/**
 * What a contact request from one of the wallet's identities waits for, as
 * the wallet decides it. Swift `PrivateContactReadiness`, Kotlin
 * `Dashpay.PrivateContactReadiness`.
 */
export interface PrivateContactReadiness {
  /** While false, contact requests and acceptances are refused (wallet code 72). */
  privatePaymentsRestored: boolean;
  /** Whether a private sync read the private request store to its end (refusals while not: wallet code 74). */
  privateStoreRead: boolean;
  /** A private contact request the identity paid for may still be unresolved. */
  unresolvedPrivatePayment: boolean;
  /** The last restoration failed; {@link privatePaymentsRestoreFailure} says why. */
  privatePaymentsRestoreFailed: boolean;
}

/**
 * Whether a read of the requests through a key exchange got everything
 * (`KEY_EXCHANGE_READ_*` of the C interface):
 *
 * - `complete`: nothing is left for any identity of the wallet.
 * - `blocked`: something is left, and another read right now would stop at it
 *   again. Something else has to change first: the device's secret store is
 *   unlocked, a node that was behind catches up, or the secret of an exchange
 *   can be opened again.
 * - `readAgain`: something is left that another read may reach.
 */
export type KeyExchangeReadDisposition = 'complete' | 'blocked' | 'readAgain';

/**
 * What one read of the contact requests through a key exchange did, as Rust
 * counted it ({@link syncKeyExchangeContactRequests}). Whether it left something
 * is `disposition` alone: the counts say how much was read, and no sum of them
 * says that it was all. Swift `KeyExchangeContactRequestsResult`, Kotlin
 * `Dashpay.KeyExchangeContactSyncResult`.
 */
export interface KeyExchangeContactSyncReport {
  /**
   * The requests now tracked that were not before: from a new sender, or in
   * place of an older request of theirs.
   */
  newRequestCount: number;
  /** Entries read, over all pages. */
  entriesRead: UInt64String;
  /**
   * Requests opened and kept, those in an identity's own direction included.
   * Not the number of requests to show: that is `newRequestCount`.
   */
  requestsOpened: UInt64String;
  /** Entries that opened but hold no request the type takes. */
  requestsRejected: UInt64String;
  /** Entries left for a later read. */
  entriesNotYet: UInt64String;
  /** Entries proved to exist that no page served yet. */
  entriesNotServed: UInt64String;
  /** The buckets whose pages were read. */
  bucketsReadCount: number;
  /** Identities that read nothing, because their exchanges were never read to the end yet. Read again. */
  identitiesWaitingCount: number;
  /** Identities with a request that was not stored; the next read tracks it. */
  unpersistedIdentityCount: number;
  /** Identities removed, or removed and loaded again, during the read. Read again. */
  identitiesReplacedCount: number;
  /**
   * Whether an entry, or an exchange one may be under, was left for later
   * because the device's secret store was locked. Read again once the device
   * is unlocked.
   */
  wrappingKeyUnavailable: boolean;
  /** Whether the read got everything, and whether another one helps. Decide by this. */
  disposition: KeyExchangeReadDisposition;
}

/**
 * How the latest contact request in one direction went: there is `none`, it is
 * of an `olderType` (a `contactRequest` or a `privateContactRequest`), or it
 * went through a `keyExchange`.
 */
export type LatestContactRequest = 'none' | 'olderType' | 'keyExchange';

/**
 * Whether an identity can send a contact another request through a key exchange
 * (`intent: 'rotation'`):
 *
 * - `possible`: it can. The only value that says so.
 * - `nothingToFollow`: it sent the contact no request through a key exchange.
 * - `earlierUnsettled`: a request to the contact, of any type, is being sent or
 *   may still land.
 * - `referencesUsedUp`: every account reference to the contact is used, so no
 *   further request can be sent (code 128).
 * - `notReadYet`: the wallet has not read everything that says so. Read the
 *   requests ({@link syncKeyExchangeContactRequests}) and ask again.
 */
export type KeyExchangeRotation =
  | 'possible'
  | 'nothingToFollow'
  | 'earlierUnsettled'
  | 'referencesUsedUp'
  | 'notReadYet';

/** How the latest contact requests between an identity and a contact went ({@link latestContactRequests}). */
export interface LatestContactRequests {
  /** The identity's to the contact. */
  sent: LatestContactRequest;
  /** The contact's to the identity. One through a key exchange gives no Core address to pay its sender at. */
  received: LatestContactRequest;
  rotation: KeyExchangeRotation;
}

/**
 * Which identities a read of the public contact requests did not cover
 * ({@link syncContactRequestsReporting}). An identity in none of the three lists
 * was read, if the wallet had it when the call began.
 */
export interface ContactRequestSyncReport {
  /** The requests to these could not be read: nothing is known of them. */
  failedIdentityIds: IdentityId[];
  /** The requests to these were read, those they sent were not. */
  degradedIdentityIds: IdentityId[];
  /** These were read, and not everything was stored. */
  unpersistedIdentityIds: IdentityId[];
  /** The identities the read tried. Their number only: list them before the call (`inMemoryIdentityIds`). */
  identitiesAttempted: number;
  /** Whether the three lists are empty. */
  complete: boolean;
  /** There were identities, and Platform answered for none of them. The call resolves then too. */
  reachedNone: boolean;
}

/**
 * How an identity sends a contact request to a contact now, or replies to one
 * from it, as Rust decides it ({@link contactRequestRoute}). Follow it: a host
 * holds no protocol version and no preference of its own.
 *
 * - `classical`: with one of DashPay's older request types, by the calls that
 *   were there before protocol version 16 (`sendContactRequest`,
 *   `sendPrivateContactRequest`, `acceptContactRequest`).
 * - `keyExchange`: through a key exchange, paid from the shielded balance
 *   ({@link sendKeyExchangeContactRequest},
 *   {@link acceptContactRequestThroughKeyExchange}).
 * - `keyExchangeKeysMissing`: not yet. It has to go through a key exchange and
 *   the identity lacks a key for one: add its keys first
 *   (`prepareKeyExchangeKeys`, then `updateIdentity`).
 * - `classicalKeysMissing`: not yet. The contact holds only the classical
 *   DashPay keys, which the identity lacks: add those first
 *   (`prepareClassicalDashPayKeys`, then `updateIdentity`).
 *
 * Swift `ContactRequestRoute`, Kotlin `Dashpay.ContactRequestRoute`.
 */
export type ContactRequestRoute =
  | 'classical'
  | 'keyExchange'
  | 'keyExchangeKeysMissing'
  | 'classicalKeysMissing';

/**
 * Which request through a key exchange is wanted: the user's to say, because a
 * wallet that was stopped after a payment does not know whether an earlier
 * request landed.
 *
 * - `first`: the first one through a key exchange to the contact. One already sent
 *   that way is the answer, and nothing is paid for it again. So is one of an older
 *   type that the wallet finds only while this call waits. One of an older type it
 *   knew before is replaced, and that is paid for.
 * - `rotation`: another one, after one already sent, which gives the contact a
 *   new shielded address. Every call can pay, a repeated one included: send it
 *   only on the user's explicit wish, and never repeat it as a retry.
 *
 * Swift and Kotlin `KeyExchangeRequestIntent`.
 */
export type KeyExchangeRequestIntent = 'first' | 'rotation';

/**
 * How {@link sendKeyExchangeContactRequest} ended.
 *
 * - `sent`: this call paid for the request, and the wallet read it back.
 * - `alreadySent`: the wallet found a request that was sent before. Nothing
 *   was sent and nothing was paid.
 *
 * Swift and Kotlin `KeyExchangeRequestOutcome`.
 */
export type KeyExchangeRequestOutcome = 'sent' | 'alreadySent';

/** Arguments of {@link sendKeyExchangeContactRequest}. */
export interface SendKeyExchangeContactRequestArgs {
  /** The shielded account that pays, as `sendPrivateContactRequest` takes it. */
  account: number;
  /** One of the wallet's identities. */
  senderId: IdentityId;
  recipientId: IdentityId;
  intent: KeyExchangeRequestIntent;
  /** The sender's name for the account. Omitted: none. */
  accountLabel?: string;
}

/**
 * Which kind of contact request a contact code holds a key for: one of DashPay's
 * older types, or one through a key exchange.
 *
 * Swift and Kotlin `ContactCodeKind`.
 */
export type ContactCodeKind = 'olderRequest' | 'keyExchangeRequest';

/** A contact code to show ({@link showContactCode}). */
export interface ShownContactCode {
  /** What the QR code holds. It has a key in it, so it is for the screen alone: never log it. */
  code: string;
  kind: ContactCodeKind;
  /** When it expires, in seconds since the Unix epoch. */
  validUntil: number;
  /**
   * Whether this device can tell the requests that came from it
   * ({@link contactRequestsFromCode}). `false` for `olderRequest`, which has no
   * record, and where none could be kept: the code works all the same, and
   * requests from it are ordinary ones here. Showing a code again tries again.
   */
  recorded: boolean;
}

/** Arguments of {@link sendKeyExchangeContactRequestFromCode}. */
export interface SendKeyExchangeContactRequestFromCodeArgs {
  /** The shielded account that pays, as `sendPrivateContactRequest` takes it. */
  account: number;
  /** One of the wallet's identities. */
  senderId: IdentityId;
  /** The owner of the code that the user was asked about. */
  recipientId: IdentityId;
  /** The scanned contact code. */
  code: string;
}

/** How {@link sendKeyExchangeContactRequestFromCode} ended. */
export interface KeyExchangeRequestFromCode {
  outcome: KeyExchangeRequestOutcome;
  /**
   * Whether the request carries the proof that it came from the code. `false` when
   * the code holds a key for the other kind ({@link contactCodeKind}), when it had
   * expired, or when the request had been sent before without one. `null` when it
   * could not be read, which says nothing against `outcome`.
   */
  hasContactCodeProof: boolean | null;
}

/** Arguments of {@link sendDashPayPayment}. */
export interface SendDashPayPaymentArgs {
  /** One of the wallet's identities. */
  fromIdentityId: IdentityId;
  /** An established contact of it. */
  toContactIdentityId: IdentityId;
  /** In duffs (10^8 per DASH), not credits. */
  amountDuffs: UInt64String;
  /** Omitted: no memo. */
  memo?: string;
}

/** A broadcast DashPay payment. */
export interface DashPayPaymentSent {
  /**
   * The transaction id in display order (see {@link Txid}): the `txid` of
   * its {@link DashPayPayment} row and the id block explorers show.
   */
  txid: Txid;
  /** The exact network fee of the broadcast transaction, in duffs. */
  feeDuffs: UInt64String;
}

/**
 * One DashPay payment of an identity, as the wallet holds it. The numbers are
 * the SDKs' own: `direction` 0 sent, 1 received; `status` 0 pending,
 * 1 confirmed, 2 failed.
 */
export interface DashPayPayment {
  counterpartyIdentityId: IdentityId;
  amountDuffs: UInt64String;
  direction: number;
  status: number;
  /** The transaction id in display order (see {@link Txid}), as the SDK stores it. */
  txid: Txid;
  memo: string | null;
}

/** One stored DashPay payment row of an owner identity. */
export interface StoredDashPayPayment extends DashPayPayment {
  ownerIdentityId: IdentityId;
  /** When the row was first stored on this device, in milliseconds since the Unix epoch. */
  createdAtMs: UInt64String;
}

/** The fixed bounds of an invitation voucher, in duffs. */
export interface InvitationDuffsLimits {
  /** The fixed floor under every voucher; not the minimum a new one needs ({@link invitationMinimumDuffs}). */
  minDuffs: UInt64String;
  /** The cap `createInvitation` refuses above. */
  maxDuffs: UInt64String;
}

/** Arguments of {@link createInvitation}. */
export interface CreateInvitationArgs {
  /** In duffs. */
  amountDuffs: UInt64String;
  /**
   * The Core account funding the voucher's asset lock. A u32 on iOS; Android
   * refuses 2^31 or more as a `bridge` error, as the Kotlin SDK takes a
   * non-negative `Int`.
   */
  fundingAccount: number;
  /** Pass with `inviterUsername` to let the invitee send a contact request back. */
  inviterIdentityId?: IdentityId;
  inviterUsername?: string;
  /** The current time in seconds since the Unix epoch; the advisory expiry is derived from it. */
  nowUnix: UInt64String;
}

/**
 * A `dashpay://invite` link decoded without claiming it. When
 * `structurallyValid` is false every other field is unset.
 */
export interface InvitationPreview {
  structurallyValid: boolean;
  /** The link carried an InstantSend lock; `false` is a ChainLock invitation. */
  isInstant: boolean;
  /** The link carried inviter metadata; gate the contact request back on `inviterUsername`, not on this. */
  hasInviter: boolean;
  /** The inviter's DPNS username, when the link carried it. */
  inviterUsername: string | null;
  /** Always `"0"`: the link does not carry the amount. */
  amountDuffs: UInt64String;
  /** Always `"0"`: the link carries no expiry. */
  expiryUnix: UInt64String;
  /** iOS only (always `null` on Android, whose preview has no such field): the inviter's display name. */
  inviterDisplayName: string | null;
  /** iOS only (always `null` on Android): the inviter's avatar URL, untrusted. */
  inviterAvatarUrl: string | null;
}

/** One stored invitation this device created. Holds no secret. */
export interface StoredInvitation {
  /** `<txid display hex>:<vout>`. */
  outPointHex: string;
  /** The voucher's txid in display order (see {@link Txid}), as {@link reclaimInvitationAsTopUp} takes it. */
  outPointTxid: Txid;
  /** The voucher's output index. */
  outPointVout: number;
  walletId: WalletId;
  /** The DIP-13 invitation funding index. */
  fundingIndex: number;
  amountDuffs: UInt64String;
  /** Advisory expiry, in seconds since the Unix epoch. */
  expiryUnix: UInt64String;
  /** Creation time, in seconds since the Unix epoch. */
  createdAtSecs: UInt64String;
  hasInviter: boolean;
  /**
   * 0 created, 1 claimed, 2 reclaimed, as the SDK stored it. Neither SDK
   * updates it when this device claims or reclaims the voucher, and the
   * reclaim calls of this module write no row: after a reclaim it still
   * reads 0. Do not read it as the voucher's state; keep your own record of
   * reclaims you submitted, as the reference apps do in app code.
   */
  status: number;
  /**
   * The SDK's stored marker of a reclaim in flight. The reclaim calls of this
   * module do not set it (the reference apps set it in app code), so it is
   * `false` unless something else wrote it.
   */
  reclaimInFlight: boolean;
}

/** Arguments of {@link claimInvitation}. */
export interface ClaimInvitationArgs {
  /** The `dashpay://invite` link. A bearer credential: never log it. */
  uri: string;
  /**
   * The wallet's identity slot the new identity takes, the slot `keys` were
   * derived at: the `identityIndex` of `provisionNewIdentity`, or an unused
   * one of the caller's. A hardened derivation index: Rust refuses
   * 2^31 or more, and Android refuses it first as a `bridge` error (the
   * Kotlin SDK takes a non-negative `Int`).
   */
  identityIndex: number;
  /**
   * Every key the new identity registers, in key id order, each private key
   * already stored (see {@link claimInvitation}): the identities calls' key
   * rows. Passed to the SDK as given.
   */
  keys: IdentityKey[];
  /** The current time in seconds since the Unix epoch. */
  nowUnix: UInt64String;
}

/** Arguments of {@link reclaimInvitationAsTopUp}. */
export interface ReclaimInvitationAsTopUpArgs {
  /** The identity credited. */
  identityId: IdentityId;
  /** The invitation's `outPointTxid`, in display order (see {@link Txid}). */
  outPointTxid: Txid;
  /**
   * The invitation's `outPointVout`. A u32 on iOS; Android
   * refuses 2^31 or more as a `bridge` error, as the Kotlin SDK takes a
   * non-negative `Int` (no Core transaction has that many outputs).
   */
  outPointVout: number;
}

/** Arguments of {@link reclaimInvitationAsNewIdentity}. */
export interface ReclaimInvitationAsNewIdentityArgs {
  /** As {@link ReclaimInvitationAsTopUpArgs.outPointTxid}. */
  outPointTxid: Txid;
  /** As {@link ReclaimInvitationAsTopUpArgs.outPointVout}, Android's range included. */
  outPointVout: number;
  /** As {@link ClaimInvitationArgs.identityIndex}. */
  identityIndex: number;
  /**
   * Every key the new identity registers, each private key already stored,
   * as {@link ClaimInvitationArgs.keys}. Both reference apps register the
   * identity's own keys only here, without the classical DashPay pair: a
   * reclaim recovers funds and sends no contact request.
   */
  keys: IdentityKey[];
}

// ---------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------

/**
 * Publishes a new DashPay profile for one of the wallet's identities and
 * returns it as the wallet now holds it.
 * iOS: `ManagedPlatformWallet.createDashPayProfile(identityId:update:signer:)`.
 * Android: `dashpay.createOrUpdateProfile(..., doCreate = true, signerHandle, ...)`.
 */
export function createProfile(
  managerId: ManagerId,
  walletId: WalletId,
  args: ProfileUpdateArgs,
): Promise<DashPayProfile> {
  return call(() => NativeDashSdkDashPay.createProfile(managerId, walletId, args) as Promise<DashPayProfile>);
}

/**
 * {@link createProfile}, returning the profile as the wallet now holds it
 * with the evidence of the write's wait: one `waited` step,
 * `dashpay_profile_create`. A profile write always sends and waits, so its
 * evidence always has that step.
 *
 * A rejection with `delivery: 'maybeSent'` may have written the profile: sync
 * profiles ({@link syncProfiles}) before writing it again. On Android a panic
 * in the native call rejects with `maybeSent` too; the iOS library aborts on
 * a panic.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.createDashPayProfileWithWaitResult`.
 * Android: `Dashpay.createOrUpdateProfileWithWaitResult` with `doCreate = true`.
 */
export function createProfileWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ProfileUpdateArgs,
): Promise<WalletWriteResult<DashPayProfile>> {
  return call(
    () => NativeDashSdkDashPay.createProfileWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<DashPayProfile>>,
  );
}

/**
 * Replaces the identity's published DashPay profile and returns it as the
 * wallet now holds it.
 * iOS: `ManagedPlatformWallet.updateDashPayProfile(identityId:update:signer:)`.
 * Android: `dashpay.createOrUpdateProfile(..., doCreate = false, signerHandle, ...)`.
 */
export function updateProfile(
  managerId: ManagerId,
  walletId: WalletId,
  args: ProfileUpdateArgs,
): Promise<DashPayProfile> {
  return call(() => NativeDashSdkDashPay.updateProfile(managerId, walletId, args) as Promise<DashPayProfile>);
}

/**
 * {@link updateProfile}, returning the profile as the wallet now holds it
 * with the evidence of the write's wait: one `waited` step,
 * `dashpay_profile_replace`. A profile write always sends and waits, so its
 * evidence always has that step.
 *
 * A rejection with `delivery: 'maybeSent'` may have written the profile: sync
 * profiles ({@link syncProfiles}) before writing it again. On Android a panic
 * in the native call rejects with `maybeSent` too; the iOS library aborts on
 * a panic.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.updateDashPayProfileWithWaitResult`.
 * Android: `Dashpay.createOrUpdateProfileWithWaitResult` with `doCreate = false`.
 */
export function updateProfileWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ProfileUpdateArgs,
): Promise<WalletWriteResult<DashPayProfile>> {
  return call(
    () => NativeDashSdkDashPay.updateProfileWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<DashPayProfile>>,
  );
}

/**
 * Refreshes the cached profile of every identity of the wallet from the
 * network and returns how many have a profile there, whether or not a cached
 * profile changed. Rejects when the profiles cannot be fetched, leaving every
 * cached profile as it was.
 * iOS: `ManagedPlatformWallet.syncDashPayProfiles()`.
 * Android: `dashpay.syncProfiles()`.
 */
export function syncProfiles(managerId: ManagerId, walletId: WalletId): Promise<number> {
  return call(() => NativeDashSdkDashPay.syncProfiles(managerId, walletId));
}

/**
 * Which payment addresses a profile write may set on the network. Fetches
 * the network's DashPay contract.
 * iOS: `ManagedPlatformWallet.dashPayPaymentAddressSupport()`.
 * Android: `dashpay.paymentAddressSupport()`.
 */
export function paymentAddressSupport(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<DashPayPaymentAddressSupport> {
  return call(() => NativeDashSdkDashPay.paymentAddressSupport(managerId, walletId));
}

/**
 * The bytes a profile stores for the address `text` of `kind` on `network`,
 * for {@link PaymentAddressUpdate}. The wallet parses and checks the address
 * and refuses one of another network or kind. Needs no manager.
 * iOS: `DashPayProfile.paymentAddressBytes(kind:from:network:)`.
 * Android: `DashPayPaymentAddresses.bytes(kind, text, network)`.
 */
export function paymentAddressBytes(kind: PaymentAddressKind, text: string, network: Network): Promise<Hex> {
  return call(() => NativeDashSdkDashPay.paymentAddressBytes(kind, text, network));
}

/**
 * The text of the contact code (`dash:?du=<username>&dapk=<key>`) that
 * {@link showContactCode} gives, alone. Use that one to show a code: it says which
 * kind it is and until when it is valid. Pass the identity's DPNS label, or `""`
 * to have the wallet resolve it on the network. Derives keys from the stored
 * mnemonic; sends nothing.
 * iOS: `ManagedPlatformWallet.buildAutoAcceptQR(ownerIdentityId:username:)`.
 * Android: `dashpay.buildAutoAcceptQr(identityId, username, mnemonicResolverHandle)`.
 */
export function buildAutoAcceptQr(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  username: string,
): Promise<string> {
  return call(() => NativeDashSdkDashPay.buildAutoAcceptQr(managerId, walletId, identityId, username));
}

/**
 * The contact code `identityId` shows to be added as a contact, valid for an hour,
 * with what the wallet says of it. A contact code belongs to the identity that
 * showed it. The wallet decides which kind it is, and records it on this device
 * before it is given, so that {@link contactRequestsFromCode} can tell the requests
 * that came from it. `username` is as for {@link buildAutoAcceptQr}. It asks the
 * network, and can wait for the shielded store; it sends and pays nothing.
 *
 * iOS: `ManagedPlatformWallet.showContactCode(ownerIdentityId:username:)`.
 * Android: `dashpay.showContactCode(identityId, username, mnemonicResolverHandle)`.
 */
export function showContactCode(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  username: string,
): Promise<ShownContactCode> {
  return call(
    () => NativeDashSdkDashPay.showContactCode(
      managerId,
      walletId,
      identityId,
      username,
    ) as Promise<ShownContactCode>,
  );
}

/**
 * The senders of the pending requests to `identityId` that came from a contact code
 * it showed on this device, for an app to show those first. Each waits for the user
 * as any other does: nothing is paid without a tap. One that is not among them is an
 * ordinary request.
 *
 * Ask after each {@link syncKeyExchangeContactRequests} and whenever the list is
 * shown, and keep no copy: the wallet makes the answer anew each time. The order says
 * nothing of when they came. It asks neither the network nor a signer, but can wait
 * for the shielded store.
 *
 * iOS: `ManagedPlatformWallet.contactRequestsFromCode(identityId:)`.
 * Android: `dashpay.contactRequestsFromCode(ourIdentityId)`.
 */
export function contactRequestsFromCode(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<IdentityId[]> {
  return call(() => NativeDashSdkDashPay.contactRequestsFromCode(managerId, walletId, identityId));
}

/**
 * The username the scanned contact `code` names, as the wallet reads it. Resolve it
 * (`resolveName`) and ask the user about its owner before a request goes out. Rejects
 * for a text that is no contact code. Needs no manager; asks no network.
 *
 * iOS: `ManagedPlatformWallet.contactCodeUsername(_:)`.
 * Android: `Dashpay.contactCodeUsername(code)`.
 */
export function contactCodeUsername(code: string): Promise<string> {
  return call(() => NativeDashSdkDashPay.contactCodeUsername(code));
}

/**
 * Which kind of request the scanned contact `code` holds a key for. It does not say
 * how a request to its owner goes: that is {@link contactRequestRoute}'s. Where the
 * two differ, the request carries no proof that it came from the code. Rejects as
 * {@link contactCodeUsername} does. Needs no manager; asks no network.
 *
 * iOS: `ManagedPlatformWallet.contactCodeKind(_:)`.
 * Android: `Dashpay.contactCodeKind(code)`.
 */
export function contactCodeKind(code: string): Promise<ContactCodeKind> {
  return call(() => NativeDashSdkDashPay.contactCodeKind(code) as Promise<ContactCodeKind>);
}

/**
 * Sends a contact request of one of DashPay's older types from `senderIdentityId` to
 * the owner of a scanned or pasted contact code. Where {@link contactRequestRoute}
 * answers `keyExchange` for them, {@link sendKeyExchangeContactRequestFromCode} sends it.
 * `intent`, `shieldedAddress` (omitted: `give`) and the result are as for {@link sendContactRequest}.
 * iOS: `ManagedPlatformWallet.sendContactRequestFromQR(senderIdentityId:uri:intent:shieldedAddress:signer:)`.
 * Android: `dashpay.sendContactRequestFromQr(senderIdentityId, uri, intent, signerHandle, mnemonicResolverHandle, shieldedAddress)`.
 */
export function sendContactRequestFromQr(
  managerId: ManagerId,
  walletId: WalletId,
  senderIdentityId: IdentityId,
  uri: string,
  intent: ContactRequestIntent,
  shieldedAddress?: ShieldedAddressChoice,
): Promise<ContactRequestResult> {
  return call(
    () => NativeDashSdkDashPay.sendContactRequestFromQr(
      managerId,
      walletId,
      senderIdentityId,
      uri,
      intent,
      shieldedAddress ?? null,
    ),
  ) as Promise<ContactRequestResult>;
}

/**
 * {@link sendContactRequestFromQr}, returning what it returns (whether this
 * call sent the request, and why a request it sent carries no shielded
 * address, unchanged) with the evidence of the send's wait: one step at most,
 * `dashpay_contact_request`, as for `sendContactRequestWithWaitResult`.
 *
 * - `outcome` `sent`: the step is `waited`, with what the wait for the
 *   request established.
 * - `outcome` `alreadySent`, for a request this call found on Platform with a
 *   proved read and took over: the step is `absent` with
 *   `earlierResultAdopted`. An earlier send, of this device or another,
 *   published it; this call sent nothing and waited for nothing. Only a
 *   request that is the very one the read found (the same sender, recipient,
 *   account reference and kind, public or private) is reported so. The read
 *   shows a `contactRequest` document of the sender, to the recipient, with
 *   that account reference, on Platform at the read's height; it does not
 *   show which transition created it.
 * - `outcome` `alreadySent`, for a request the wallet tracked as sent already
 *   and no read of this call returned: no steps. This call holds no result of
 *   a wait, and no more: never that nothing was sent, and not that any call
 *   waited for the request, which the wallet may track from a proved read
 *   alone, as one another device sent.
 *
 * A rejection with `delivery: 'maybeSent'` may have published the request: do
 * not send it again before contact requests are synced
 * (`syncContactRequests`) or the request is read. While a public request is
 * broadcast with no proof of its outcome, the wallet holds it and refuses
 * every request or acceptance to that recipient (wallet code 76,
 * {@link publicContactRequestUnconfirmed}); the DashPay sync settles it. On
 * Android a panic in the native call rejects with `maybeSent` too
 * (`transactionBroadcastUnconfirmed`, wallet code 20); the iOS library aborts
 * on a panic.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.sendContactRequestFromQRWithWaitResult`.
 * Android: `Dashpay.sendContactRequestFromQrWithWaitResult`.
 */
export function sendContactRequestFromQrWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  senderIdentityId: IdentityId,
  uri: string,
  intent: ContactRequestIntent,
  shieldedAddress?: ShieldedAddressChoice,
): Promise<WalletWriteResult<ContactRequestResult>> {
  return call(
    () => NativeDashSdkDashPay.sendContactRequestFromQrWithWaitResult(
        managerId,
        walletId,
        senderIdentityId,
        uri,
        intent,
        shieldedAddress ?? null,
      ) as Promise<WalletWriteResult<ContactRequestResult>>,
  );
}

// ---------------------------------------------------------------------------
// Contacts and requests
// ---------------------------------------------------------------------------

/**
 * Every contact request row the SDK has stored for `ownerIdentityId`, both
 * directions, in the store's order. A local read of the SDK's own store,
 * which the DashPay sync fills; no network request.
 * iOS: the `PersistentDashpayContactRequest` rows whose `ownerIdentityId` it is.
 * Android: `DashDatabase.dashpayDao().observeContactRequests(ownerIdentityId)`, its current value.
 */
export function dashPayContactRequests(
  managerId: ManagerId,
  ownerIdentityId: IdentityId,
): Promise<StoredContactRequest[]> {
  return call(() => NativeDashSdkDashPay.dashPayContactRequests(managerId, ownerIdentityId));
}

/**
 * Sets the owner's private alias, note and hidden flag for an established
 * contact, and publishes them encrypted as a `contactInfo` document when
 * DIP-15 allows it. Unhiding is the same call with `hidden: false`.
 * iOS: `ManagedPlatformWallet.setDashPayContactInfo(identityId:contactId:alias:note:hidden:signer:)`.
 * Android: `dashpay.setContactInfo(identityId, contactId, alias, note, displayHidden, signerHandle, mnemonicResolverHandle)`.
 */
export function setContactInfo(
  managerId: ManagerId,
  walletId: WalletId,
  args: SetContactInfoArgs,
): Promise<ContactInfoPublishOutcome> {
  return call(
    () => NativeDashSdkDashPay.setContactInfo(managerId, walletId, args) as Promise<ContactInfoPublishOutcome>,
  );
}

/**
 * {@link setContactInfo}, returning what it returns with the evidence of the
 * save's wait.
 *
 * - `published`: one `waited` step, `dashpay_contact_info_create` where the
 *   contact had no document yet, `dashpay_contact_info_replace` where its
 *   newest one was rewritten.
 * - `deferredUntilTwoContacts` and `skippedWatchOnly`: the edit is stored
 *   locally and nothing is published, so there are no steps, and here no
 *   steps do mean that nothing was sent; the value says why.
 *
 * A rejection with `delivery: 'maybeSent'` may have published the document.
 * The wallet stores the edit locally before it sends and keeps it when the
 * send fails, so the contact shows the edit whether or not Platform has the
 * document, and a sync that could not read the document leaves it so. Run a
 * DashPay sync and read the contact before deciding to save again, and do
 * not take matching details alone as proof that the document was published.
 * On Android a panic in the native call rejects with `maybeSent` too
 * (`transactionBroadcastUnconfirmed`, wallet code 20); the iOS library aborts
 * on a panic.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.setDashPayContactInfoWithWaitResult`.
 * Android: `Dashpay.setContactInfoWithWaitResult`.
 */
export function setContactInfoWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: SetContactInfoArgs,
): Promise<WalletWriteResult<ContactInfoPublishOutcome>> {
  return call(
    () => NativeDashSdkDashPay.setContactInfoWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContactInfoPublishOutcome>>,
  );
}

/**
 * Ignores a contact sender: drops their pending request and hides all their
 * requests from later syncs. Local only, nothing is published; reversed by
 * {@link unignoreContactSender}.
 * iOS: `ManagedPlatformWallet.ignoreContactSender(ourIdentityId:contactIdentityId:)`.
 * Android: `dashpay.ignoreContactSender(ourIdentityId, contactIdentityId)`.
 */
export function ignoreContactSender(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  contactIdentityId: IdentityId,
): Promise<void> {
  return call(() => NativeDashSdkDashPay.ignoreContactSender(managerId, walletId, ourIdentityId, contactIdentityId));
}

/**
 * Stops ignoring a contact sender; the next sync reads their requests again.
 * A sender not ignored is a no-op.
 * iOS: `ManagedPlatformWallet.unignoreContactSender(ourIdentityId:contactIdentityId:)`.
 * Android: `dashpay.unignoreContactSender(ourIdentityId, contactIdentityId)`.
 */
export function unignoreContactSender(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  contactIdentityId: IdentityId,
): Promise<void> {
  return call(
    () => NativeDashSdkDashPay.unignoreContactSender(managerId, walletId, ourIdentityId, contactIdentityId),
  );
}

/**
 * The senders `ownerIdentityId` ignores, as the SDK stored them. A local read.
 * iOS: the `PersistentDashpayIgnoredSender` rows whose `ownerIdentityId` it is.
 * Android: `DashDatabase.dashpayDao().observeIgnoredSenders(ownerIdentityId)`, its current value.
 */
export function dashPayIgnoredSenders(
  managerId: ManagerId,
  ownerIdentityId: IdentityId,
): Promise<StoredIgnoredSender[]> {
  return call(() => NativeDashSdkDashPay.dashPayIgnoredSenders(managerId, ownerIdentityId));
}

/**
 * Reads the contact requests that came through a key exchange (DashPay's
 * `privateContactRequestV2`, protocol version 16) for every identity of the
 * wallet, and tracks them as contact requests and contacts: read them with
 * `contactLists` and {@link dashPayContactRequests}, and the shielded address
 * one carries with `privateContact`, as for every other request. Rust reads
 * the wallet's key exchanges first, so no call is needed before this one.
 *
 * No other sync reads them: not `syncContactRequests`, not
 * `syncPrivateContactRequests`, not the DashPay sync. An identity receives
 * such requests only once it holds the keys for key exchanges
 * (`prepareKeyExchangeKeys`).
 *
 * The secrets of the exchanges are kept wrapped under one random key per
 * wallet, which the SDK keeps in the device's secret store (Keychain on iOS,
 * Keystore-encrypted storage on Android), also for a `hostHeld` wallet.
 * `deleteWallet` deletes it, and Rust makes a new one when it is gone: no
 * exchange is lost with it. When the store refuses that key as locked the call
 * still resolves, with `wrappingKeyUnavailable` set.
 *
 * Rejects with `domain` `wallet` and `code` 70 on a network below protocol
 * version 16, which has no key exchanges. Rust reads the wallet's mnemonic
 * for the call, so it rejects where that cannot be read: a stored one on a
 * locked device, or a `hostHeld` wallet's before `unlockWalletWithMnemonic`.
 * What was tracked before an error stays tracked.
 *
 * iOS: `ManagedPlatformWallet.syncKeyExchangeContactRequests(secretStore:)`
 * with the SDK's `KeyExchangeSecretStore()`.
 * Android: `PlatformWalletManager.syncKeyExchangeContactRequests(walletId)`.
 */
export function syncKeyExchangeContactRequests(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<KeyExchangeContactSyncReport> {
  return call(
    () => NativeDashSdkDashPay.syncKeyExchangeContactRequests(
      managerId,
      walletId,
    ) as Promise<KeyExchangeContactSyncReport>,
  );
}

/**
 * How `identityId`, one of the wallet's identities, sends a contact request to
 * `contactId` now, or replies to one from it. Rust reads the network's DashPay
 * contract and both identities, proved, on every call. Without a `contactId`
 * only the identity's own side is judged: ask again once the contact is known.
 * Nothing is sent or paid.
 *
 * The order for a host, for every send and accept, of the older kinds too:
 * {@link syncKeyExchangeContactRequests}, then this, then the call the route
 * names. Until that sync has run since the manager was opened, and saved what
 * it read, this and the older sends can reject with wallet code 74; asking
 * again alone does not help then, the sync does.
 *
 * iOS: `ManagedPlatformWallet.contactRequestRoute(identityId:contactId:)`.
 * Android: `dashpay.contactRequestRoute(identityId, contactId)`.
 */
export function contactRequestRoute(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  contactId?: IdentityId,
): Promise<ContactRequestRoute> {
  return call(
    () => NativeDashSdkDashPay.contactRequestRoute(
      managerId,
      walletId,
      identityId,
      contactId ?? null,
    ) as Promise<ContactRequestRoute>,
  );
}

/**
 * Sends a contact request through a key exchange (DashPay's
 * `privateContactRequestV2`, protocol version 16), paid from the shielded
 * account `account`, so nothing on chain names either identity. Call it only
 * where {@link contactRequestRoute} answered `keyExchange`. One payment writes
 * the request, and the key exchange it is written under when the two have none.
 * It reads the network and proves, which takes a minute or two: keep it running
 * when the user leaves the screen, and offer no second call for the pair
 * meanwhile.
 *
 * Read `delivery` of a rejection before its `code`:
 * - `notSent`: nothing was paid. The module gives it too, for what fails before
 *   the call that pays (an argument, an unknown manager). `retryable` says whether
 *   the same call may be made again. The codes are {@link KEY_EXCHANGE_ERROR_CODES}, and 71 while
 *   another request to the contact is being sent or is not settled.
 * - `maybeSent`, or none at all: do not send again. Only `notSent` says that
 *   nothing went out. 71 means here that this request is paid for and not read back yet, which a
 *   later {@link syncKeyExchangeContactRequests} does; 18 that the payment may
 *   be on chain. A `first` request may be asked for once more when the user
 *   says so: Rust finds one that arrived, refuses while its payment may still
 *   land, and pays only once it cannot. A `rotation` must never be repeated so.
 *
 * iOS: `PlatformWalletManager.sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:intent:accountLabel:)`
 * with the SDK's `MnemonicResolver()` and `KeyExchangeSecretStore()`.
 * Android: `PlatformWalletManager.sendKeyExchangeContactRequest(walletId, senderIdentityId, recipientIdentityId, intent, accountLabel, account, onPaying)`.
 */
export function sendKeyExchangeContactRequest(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendKeyExchangeContactRequestArgs,
): Promise<KeyExchangeRequestOutcome> {
  return call(
    () => NativeDashSdkDashPay.sendKeyExchangeContactRequest(
      managerId,
      walletId,
      args,
    ) as Promise<KeyExchangeRequestOutcome>,
  );
}

/**
 * {@link sendKeyExchangeContactRequest}, returning the outcome it returns
 * with the evidence of the send's wait. The request is one state transition,
 * a private document create paid from the shielded pool that appends the
 * request and, where the request starts one, its key exchange: one step, not
 * two.
 *
 * - `sent`: one step, `dashpay_key_exchange_contact_request`, `waited`. This
 *   call paid.
 * - `alreadySent`: no steps. The wallet had sent the request, and this call
 *   paid for nothing. This call holds no result of a wait, and no more: never
 *   that nothing was sent.
 *
 * It never gives `earlierResultAdopted`: a request through a key exchange is
 * never taken over from a read.
 *
 * Where this call paid, which its evidence shows as a step under the write's
 * own name holding a wait, the payment was submitted and its wait came back:
 * the wait proves the notes the payment spent, and `executionProved` says
 * whether a verified receipt showed its transition executed. After that wait
 * the wallet marks the notes spent; they stay reserved until a later shielded
 * sync settles them only where the confirmed activity row did not reach the
 * host or the local spent-state update failed.
 *
 * It rejects as the plain form does, with the same codes; read `delivery`
 * first. A `notSent` rejection paid for nothing.
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the payment may be on chain: do not start another
 * write for it, as not seeing it after a shielded sync does not prove that
 * it failed. The wallet saved the transition before broadcasting it and may
 * broadcast the same saved bytes again during a later shielded sync while the
 * spend is still eligible, so the write can still land later; that is not a
 * second payment. Where no panic caused it, the wallet keeps the payment's
 * notes reserved until a shielded sync settles it. On Android a panic in the
 * native call rejects with `shieldedSpendUnconfirmed` and `maybeSent` too; the
 * iOS library aborts on a panic.
 *
 * It pays, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.sendKeyExchangeContactRequestWithWaitResult(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:intent:accountLabel:)`.
 * Android: `PlatformWalletManager.sendKeyExchangeContactRequestWithWaitResult(walletId, senderIdentityId, recipientIdentityId, intent, accountLabel, account, onPaying)`.
 */
export function sendKeyExchangeContactRequestWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendKeyExchangeContactRequestArgs,
): Promise<WalletWriteResult<KeyExchangeRequestOutcome>> {
  return call(
    () => NativeDashSdkDashPay.sendKeyExchangeContactRequestWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<KeyExchangeRequestOutcome>>,
  );
}

/**
 * Sends a first contact request through a key exchange to `recipientId`, the owner of
 * the scanned contact `code` that the user was asked about. It is
 * {@link sendKeyExchangeContactRequest} with `first`, paid, slow and rejecting as that
 * is, and carries a proof that it came from the code where the code holds a key for
 * this kind and has not expired: `hasContactCodeProof` tells.
 *
 * The wallet looks the code's username up again. Where it belongs to another identity
 * by now it rejects with `wallet` code 86 and `delivery` `notSent`: nothing was sent.
 * Resolve the name again and ask the user about the new owner; never send to them by
 * yourself. 86 speaks of this call alone: an earlier request to the same identity that
 * may have been sent stays so.
 *
 * Call it only where {@link contactRequestRoute} answered `keyExchange`. A request that
 * has to go the older way is refused with `notSent`: {@link sendContactRequestFromQr}
 * sends that.
 *
 * iOS: `PlatformWalletManager.sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:contactCode:)`,
 * then `hasContactCodeProof()` of the outcome's request.
 * Android: `PlatformWalletManager.sendKeyExchangeContactRequestFromCode(walletId, senderIdentityId, recipientIdentityId, code, account, onPaying)`,
 * then `hasContactCodeProof()` of the request it returned.
 */
export function sendKeyExchangeContactRequestFromCode(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendKeyExchangeContactRequestFromCodeArgs,
): Promise<KeyExchangeRequestFromCode> {
  return call(
    () => NativeDashSdkDashPay.sendKeyExchangeContactRequestFromCode(
      managerId,
      walletId,
      args,
    ) as Promise<KeyExchangeRequestFromCode>,
  );
}

/**
 * {@link sendKeyExchangeContactRequestFromCode}, returning what it returns
 * (the outcome, and whether the request carries the proof that it came from
 * the code, unchanged) with the evidence of the send's wait, as
 * {@link sendKeyExchangeContactRequestWithWaitResult} gives it:
 *
 * - `outcome` `sent`: one step, `dashpay_key_exchange_contact_request`,
 *   `waited`. This call paid.
 * - `outcome` `alreadySent`: no steps. The wallet had sent the request, and
 *   this call paid for nothing. This call holds no result of a wait, and no
 *   more: never that nothing was sent.
 *
 * It never gives `earlierResultAdopted`.
 *
 * Where this call paid, which its evidence shows as a step under the write's
 * own name holding a wait, the payment was submitted and its wait came back:
 * the wait proves the notes the payment spent, and `executionProved` says
 * whether a verified receipt showed its transition executed. After that wait
 * the wallet marks the notes spent; they stay reserved until a later shielded
 * sync settles them only where the confirmed activity row did not reach the
 * host or the local spent-state update failed.
 *
 * It rejects as the plain form does, wallet code 86 (the name belongs to
 * another identity by now; nothing was sent) among them; read `delivery`
 * first.
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the payment may be on chain: do not start another
 * write for it, as not seeing it after a shielded sync does not prove that
 * it failed. The wallet saved the transition before broadcasting it and may
 * broadcast the same saved bytes again during a later shielded sync while the
 * spend is still eligible, so the write can still land later; that is not a
 * second payment. Where no panic caused it, the wallet keeps the payment's
 * notes reserved until a shielded sync settles it. On Android a panic in the
 * native call rejects with `shieldedSpendUnconfirmed` and `maybeSent` too; the
 * iOS library aborts on a panic.
 *
 * It pays, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.sendKeyExchangeContactRequestWithWaitResult(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:contactCode:)`,
 * then `hasContactCodeProof()` of the outcome's request.
 * Android: `PlatformWalletManager.sendKeyExchangeContactRequestFromCodeWithWaitResult(walletId, senderIdentityId, recipientIdentityId, code, account, onPaying)`,
 * then `hasContactCodeProof()` of the request it returned.
 */
export function sendKeyExchangeContactRequestFromCodeWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendKeyExchangeContactRequestFromCodeArgs,
): Promise<WalletWriteResult<KeyExchangeRequestFromCode>> {
  return call(
    () => NativeDashSdkDashPay.sendKeyExchangeContactRequestFromCodeWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<KeyExchangeRequestFromCode>>,
  );
}

/**
 * Accepts the incoming request from `senderIdentityId`, of any type, with a
 * request through a key exchange to them, paid from the shielded account
 * `account`. Call it only where {@link contactRequestRoute} answered
 * `keyExchange`. A request the wallet already sent to that identity is taken as
 * the reply and nothing is paid; this form does not say which of the two it
 * was, so do not tell the user that a fee was paid from it
 * ({@link acceptContactRequestThroughKeyExchangeWithWaitResult} says). It takes as long as
 * {@link sendKeyExchangeContactRequest} and rejects as that does for a `first`
 * request.
 *
 * When the wallet holds no incoming request from that sender, the module
 * rejects with a `bridge` error without calling accept (as
 * `acceptContactRequest` does). After a sync that can mean that the request was
 * answered before: `contactLists` then has the sender under `established`.
 *
 * iOS: `managedIdentity(identityId:).getIncomingContactRequest(senderId:)`, then
 * `PlatformWalletManager.acceptContactRequestThroughKeyExchange(walletId:resolver:secretStore:account:request:)`.
 * Android: `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
 * `PlatformWalletManager.acceptContactRequestThroughKeyExchange(walletId, request, account, onPaying)`.
 */
export function acceptContactRequestThroughKeyExchange(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  senderIdentityId: IdentityId,
  account: number,
): Promise<void> {
  return call(
    () => NativeDashSdkDashPay.acceptContactRequestThroughKeyExchange(
      managerId,
      walletId,
      ourIdentityId,
      senderIdentityId,
      account,
    ),
  );
}

/**
 * {@link acceptContactRequestThroughKeyExchange}, resolving with the
 * evidence of the accept's wait, which tells what the plain form cannot:
 * whether this call paid. The reply is one state transition, a private
 * document create paid from the shielded pool:
 *
 * - a reply this call paid for: one step,
 *   `dashpay_key_exchange_contact_request`, `waited`.
 * - a request the wallet had sent to that identity, taken as the reply, that
 *   is a public request which a proved read of this call returned: one step,
 *   `dashpay_contact_request`, `absent` with `earlierResultAdopted`. Nothing
 *   was paid.
 *   Only the very request the read returned is reported so: the same sender,
 *   recipient, account reference and kind. The read shows a `contactRequest`
 *   document of the sender, to the recipient, with that account reference, on
 *   Platform at the read's height; it does not show which transition created
 *   it.
 * - a request the wallet had sent to that identity, taken as the reply,
 *   otherwise: no steps. Nothing was paid. This call holds no result of a
 *   wait, and no more: never that nothing was sent.
 *
 * Tell the user that a fee was paid only for the `waited` step.
 *
 * Where this call paid, which its evidence shows as a step under the write's
 * own name holding a wait, the payment was submitted and its wait came back:
 * the wait proves the notes the payment spent, and `executionProved` says
 * whether a verified receipt showed its transition executed. After that wait
 * the wallet marks the notes spent; they stay reserved until a later shielded
 * sync settles them only where the confirmed activity row did not reach the
 * host or the local spent-state update failed.
 *
 * It rejects as the plain form does, the `bridge` error for a sender the
 * wallet holds no incoming request from among them.
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the payment may be on chain: do not start another
 * write for it, as not seeing it after a shielded sync does not prove that
 * it failed. The wallet saved the transition before broadcasting it and may
 * broadcast the same saved bytes again during a later shielded sync while the
 * spend is still eligible, so the write can still land later; that is not a
 * second payment. Where no panic caused it, the wallet keeps the payment's
 * notes reserved until a shielded sync settles it. On Android a panic in the
 * native call rejects with `shieldedSpendUnconfirmed` and `maybeSent` too; the
 * iOS library aborts on a panic.
 *
 * It pays, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `managedIdentity(identityId:).getIncomingContactRequest(senderId:)`, then
 * `PlatformWalletManager.acceptContactRequestThroughKeyExchangeWithWaitResult(walletId:resolver:secretStore:account:request:)`.
 * Android: `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
 * `PlatformWalletManager.acceptContactRequestThroughKeyExchangeWithWaitResult(walletId, request, account, onPaying)`.
 */
export function acceptContactRequestThroughKeyExchangeWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  senderIdentityId: IdentityId,
  account: number,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkDashPay.acceptContactRequestThroughKeyExchangeWithWaitResult(
        managerId,
        walletId,
        ourIdentityId,
        senderIdentityId,
        account,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Whether a contact request through a key exchange from `senderIdentityId`
 * (one of the wallet's identities) to `recipientIdentityId` is being paid for,
 * or was paid for and is not read back yet. {@link privatePairHeld} is `true`
 * for these and for the older private ones: that is the read that says whether
 * to offer a send. This one tells the two apart, as another sync ends each.
 *
 * {@link syncKeyExchangeContactRequests} ends it by reading the request back;
 * one that returns without doing so says nothing about the payment. After a
 * restart it is `true` again for a payment that may still land, once the wallet
 * is bound to its shielded store. It is `false` for one that was seen to execute
 * and whose request was not read back before the restart.
 *
 * iOS: `managedIdentity(identityId:).isKeyExchangeRequestPending(contactId:)`,
 * which rejects for a sender the wallet does not hold.
 * Android: `dashpay.keyExchangeRequestsPending(senderId, [recipientId])` is not
 * empty; `false` for a sender the wallet does not hold.
 */
export function keyExchangeRequestPending(
  managerId: ManagerId,
  walletId: WalletId,
  senderIdentityId: IdentityId,
  recipientIdentityId: IdentityId,
): Promise<boolean> {
  return call(
    () => NativeDashSdkDashPay.keyExchangeRequestPending(managerId, walletId, senderIdentityId, recipientIdentityId),
  );
}

/**
 * How the latest contact requests between `identityId` and a contact went, in
 * both directions, and whether another one through a key exchange can follow
 * (`rotation`), as the wallet knows it. Offer a rotation only for `possible`. A
 * local read: read it again after each sync, send and accept. Rejects with
 * `domain` `wallet` and `code` 7 for an identity the wallet does not hold.
 *
 * iOS: `PlatformWalletManager.latestContactRequests(walletId:identityId:contactId:)`.
 * Android: `PlatformWalletManager.latestContactRequests(walletId, identityId, contactId)`.
 */
export function latestContactRequests(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  contactId: IdentityId,
): Promise<LatestContactRequests> {
  return call(
    () => NativeDashSdkDashPay.latestContactRequests(
      managerId,
      walletId,
      identityId,
      contactId,
    ) as Promise<LatestContactRequests>,
  );
}

/**
 * Reads the public contact requests of every identity of the wallet, as
 * `syncContactRequests` does, and says which identities that read did not cover.
 * Call it whenever an app shows how far the requests were read: the DashPay sync
 * counts a wallet as fine when only some of its identities were read.
 *
 * It resolves whenever the read ran, also when no identity could be read
 * (`reachedNone`), where `syncContactRequests` rejects. A rejection means that no
 * read ran.
 *
 * iOS: `ManagedPlatformWallet.syncContactRequestsReporting()`.
 * Android: `dashpay.syncContactRequestsReporting()`.
 */
export function syncContactRequestsReporting(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<ContactRequestSyncReport> {
  return call(() => NativeDashSdkDashPay.syncContactRequestsReporting(managerId, walletId));
}

/**
 * Accepts a contact request that came privately, replying privately and
 * paying for the reply from the shielded account `account`.
 * `acceptContactRequest` replies the way the request came and is the accept
 * a host normally calls; this one always replies privately. When the wallet
 * holds no incoming request from that sender, the module rejects with a
 * `bridge` error without calling accept (as `acceptContactRequest` does).
 * Resolves with why a reply this call sent carries no shielded address, which
 * `shieldedAddress` can ask for (omitted: `give`).
 * iOS: `managedIdentity(identityId:).getIncomingContactRequest(senderId:)`, then
 * `PlatformWalletManager.acceptPrivateContactRequest(walletId:resolver:account:request:shieldedAddress:signer:)`.
 * Android: `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
 * `PlatformWalletManager.acceptPrivateContactRequest(walletId, request, account, shieldedAddress)`.
 */
export function acceptPrivateContactRequest(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  senderIdentityId: IdentityId,
  account: number,
  shieldedAddress?: ShieldedAddressChoice,
): Promise<AcceptedContactRequest> {
  return call(
    () => NativeDashSdkDashPay.acceptPrivateContactRequest(
      managerId,
      walletId,
      ourIdentityId,
      senderIdentityId,
      account,
      shieldedAddress ?? null,
    ) as Promise<AcceptedContactRequest>,
  );
}

/**
 * {@link acceptPrivateContactRequest}, returning what it returns (why a reply
 * this call sent carries no shielded address, unchanged) with the evidence of
 * the reply's wait. The reply is one state transition, a private document
 * create paid from the shielded pool:
 *
 * - a reply this call paid for: one step, `dashpay_private_contact_request`,
 *   `waited`.
 * - a reply that is a public request which a proved read of this call
 *   returned, taken over: one step, `dashpay_contact_request`, `absent` with
 *   `earlierResultAdopted`. Nothing was paid.
 *   Only the very request the read returned is reported so: the same sender,
 *   recipient, account reference and kind. The read shows a `contactRequest`
 *   document of the sender, to the recipient, with that account reference, on
 *   Platform at the read's height; it does not show which transition created
 *   it.
 * - a reply the wallet tracked already: no steps. Nothing was paid. This call
 *   holds no result of a wait, and no more: never that nothing was sent.
 *
 * Where this call paid, which its evidence shows as a step under the write's
 * own name holding a wait, the payment was submitted and its wait came back:
 * the wait proves the notes the payment spent, and `executionProved` says
 * whether a verified receipt showed its transition executed. After that wait
 * the wallet marks the notes spent; they stay reserved until a later shielded
 * sync settles them only where the confirmed activity row did not reach the
 * host or the local spent-state update failed.
 *
 * It rejects as the plain form does, the `bridge` error for a sender the
 * wallet holds no incoming request from among them.
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the payment may be on chain: do not start another
 * write for it, as not seeing it after a shielded sync does not prove that
 * it failed. The wallet saved the transition before broadcasting it and may
 * broadcast the same saved bytes again during a later shielded sync while the
 * spend is still eligible, so the write can still land later; that is not a
 * second payment. Where no panic caused it, the wallet keeps the payment's
 * notes reserved until a shielded sync settles it. On Android a panic in the
 * native call rejects with `shieldedSpendUnconfirmed` and `maybeSent` too; the
 * iOS library aborts on a panic.
 *
 * It signs, pays, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `managedIdentity(identityId:).getIncomingContactRequest(senderId:)`, then
 * `PlatformWalletManager.acceptPrivateContactRequestWithWaitResult(walletId:resolver:account:request:shieldedAddress:signer:)`.
 * Android: `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
 * `PlatformWalletManager.acceptPrivateContactRequestWithWaitResult(walletId, request, account, shieldedAddress)`.
 */
export function acceptPrivateContactRequestWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  senderIdentityId: IdentityId,
  account: number,
  shieldedAddress?: ShieldedAddressChoice,
): Promise<WalletWriteResult<AcceptedContactRequest>> {
  return call(
    () => NativeDashSdkDashPay.acceptPrivateContactRequestWithWaitResult(
        managerId,
        walletId,
        ourIdentityId,
        senderIdentityId,
        account,
        shieldedAddress ?? null,
      ) as Promise<WalletWriteResult<AcceptedContactRequest>>,
  );
}

/**
 * Accepts a contact request with a `contactRequest` document, for an ordinary
 * document fee, and never pays from the shielded balance. Where the request came
 * privately the wallet refuses it with nothing sent: it rejects with `domain`
 * `wallet`, `code` 68 and `delivery` `notSent`. Then ask the user, and call
 * `acceptPrivateContactRequest`.
 *
 * `acceptContactRequest` pays for a private reply in that case instead, also where
 * the wallet finds the private request only during that call. So use this one
 * for an accept whose cost the user was not told. When the wallet holds no
 * incoming request from that sender, the module rejects with a `bridge` error
 * without calling accept (as `acceptContactRequest` does).
 * Resolves with why a reply this call sent carries no shielded address, which
 * `shieldedAddress` can ask for (omitted: `give`).
 * iOS: `managedIdentity(identityId:).getIncomingContactRequest(senderId:)`, then
 * `ManagedPlatformWallet.acceptContactRequest(_:shieldedAddress:signer:)`.
 * Android: `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
 * `dashpay.acceptContactRequest(request, signerHandle, coreSignerHandle, shieldedAddress)`.
 */
export function acceptPublicContactRequest(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  senderIdentityId: IdentityId,
  shieldedAddress?: ShieldedAddressChoice,
): Promise<AcceptedContactRequest> {
  return call(
    () => NativeDashSdkDashPay.acceptPublicContactRequest(
      managerId,
      walletId,
      ourIdentityId,
      senderIdentityId,
      shieldedAddress ?? null,
    ) as Promise<AcceptedContactRequest>,
  );
}

/**
 * {@link acceptPublicContactRequest}, returning what it returns (why a reply
 * this call sent carries no shielded address, unchanged) with the evidence of
 * the reply's wait. An accept sends one state transition at most, its reply,
 * `dashpay_contact_request`, and its evidence is the reply's as for a send:
 *
 * - a reply this call sent: the step is `waited`;
 * - a reply this call found on Platform with a proved read: the step is
 *   `absent` with `earlierResultAdopted`, and this call sent nothing;
 * - an accept that sent no reply because the wallet tracked one already: no
 *   steps. This call holds no result of a wait; that does not say that no
 *   reply was sent, nor that any call waited for it.
 *
 * A rejection with `delivery: 'maybeSent'` may have published the reply: do
 * not accept again before contact requests are synced (`syncContactRequests`)
 * or the contact is read. On Android a panic in the native call rejects with
 * `maybeSent` too (`transactionBroadcastUnconfirmed`, wallet code 20); the
 * iOS library aborts on a panic.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.acceptContactRequestWithWaitResult`.
 * Android: `Dashpay.acceptContactRequestWithWaitResult`.
 */
export function acceptPublicContactRequestWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  senderIdentityId: IdentityId,
  shieldedAddress?: ShieldedAddressChoice,
): Promise<WalletWriteResult<AcceptedContactRequest>> {
  return call(
    () => NativeDashSdkDashPay.acceptPublicContactRequestWithWaitResult(
        managerId,
        walletId,
        ourIdentityId,
        senderIdentityId,
        shieldedAddress ?? null,
      ) as Promise<WalletWriteResult<AcceptedContactRequest>>,
  );
}

/**
 * What a contact request from `identityId` waits for, as the wallet decides
 * it. Not a pure read: a journal record discharged since is applied first.
 * Rejects for an identity the wallet does not hold.
 * iOS: `ManagedPlatformWallet.privateContactReadiness(identityId:)`.
 * Android: `dashpay.privateContactReadiness(ourIdentityId)`.
 */
export function privateContactReadiness(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<PrivateContactReadiness> {
  return call(() => NativeDashSdkDashPay.privateContactReadiness(managerId, walletId, identityId));
}

/**
 * Why the last restoration of the wallet's private payments failed, or
 * `null` when none failed. Rejects for an identity the wallet does not hold.
 * iOS: `ManagedPlatformWallet.privatePaymentsRestoreFailure(identityId:)`.
 * Android: `dashpay.privatePaymentsRestoreFailure(ourIdentityId)`.
 */
export function privatePaymentsRestoreFailure(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<string | null> {
  return call(() => NativeDashSdkDashPay.privatePaymentsRestoreFailure(managerId, walletId, identityId));
}

/**
 * Whether a contact request from `senderIdentityId` (one of the wallet's
 * identities) to `recipientIdentityId` is held for a private one: while it
 * is, the wallet refuses another private send or reply to the recipient and
 * holds a public one, so offer neither. Not a pure read.
 * iOS: `ManagedPlatformWallet.privatePairHeld(senderId:recipientId:)`, which
 * rejects for a sender the wallet does not hold.
 * Android: `dashpay.privateRepliesPending(senderId, [recipientId])` is not
 * empty; `false` for a sender the wallet does not hold.
 */
export function privatePairHeld(
  managerId: ManagerId,
  walletId: WalletId,
  senderIdentityId: IdentityId,
  recipientIdentityId: IdentityId,
): Promise<boolean> {
  return call(
    () => NativeDashSdkDashPay.privatePairHeld(managerId, walletId, senderIdentityId, recipientIdentityId),
  );
}

/**
 * Whether a public contact request from `senderIdentityId` to
 * `recipientIdentityId` was broadcast with no proof of its outcome yet: while
 * it is, the wallet refuses every request or acceptance to the recipient
 * (wallet code 76). The DashPay sync settles it.
 * iOS: `ManagedPlatformWallet.publicContactRequestUnconfirmed(senderId:recipientId:)`,
 * which rejects for a sender the wallet does not hold.
 * Android: `dashpay.publicContactRequestsUnconfirmed(senderId, [recipientId])`
 * is not empty; `false` for a sender the wallet does not hold.
 */
export function publicContactRequestUnconfirmed(
  managerId: ManagerId,
  walletId: WalletId,
  senderIdentityId: IdentityId,
  recipientIdentityId: IdentityId,
): Promise<boolean> {
  return call(
    () => NativeDashSdkDashPay.publicContactRequestUnconfirmed(
      managerId,
      walletId,
      senderIdentityId,
      recipientIdentityId,
    ),
  );
}

// ---------------------------------------------------------------------------
// Payments
// ---------------------------------------------------------------------------

/**
 * Sends Dash on Core to an established contact, from the wallet's Core funds,
 * and returns the transaction id and its exact fee. A rejection with
 * `delivery: 'maybeSent'` means it may have been sent: never send it again.
 * Reads the stored mnemonic.
 *
 * Resolving `null` (Android only) also means the payment may have been sent:
 * the Kotlin SDK returned no result after the call, which can be after the
 * broadcast. Do not send it again (KotlinExampleApp records it as sent);
 * refresh the history ({@link refreshDashPayPayments}) or the wallet's
 * transactions to see whether it went out. iOS never resolves `null`.
 *
 * ```ts
 * const sent = await sendDashPayPayment(managerId, walletId, args);
 * if (sent === null) {
 *   // May have been sent: do not retry; check the payment history.
 * } else {
 *   show(sent.txid, sent.feeDuffs);
 * }
 * ```
 *
 * iOS: `ManagedPlatformWallet.sendDashPayPayment(fromIdentityId:toContactIdentityId:amountDuffs:memo:)`.
 * Android: `dashpay.sendPayment(fromIdentityId, toContactIdentityId, amountDuffs, mnemonicResolverHandle, memo)`,
 * which can return no result: `null` then.
 */
export function sendDashPayPayment(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendDashPayPaymentArgs,
): Promise<DashPayPaymentSent | null> {
  return call(() => NativeDashSdkDashPay.sendDashPayPayment(managerId, walletId, args));
}

/**
 * What a payment to a contact can be funded from, in duffs: the wallet's
 * final Core coins of every spendable account, before the fee. Show it as
 * the available amount; a payment needs the amount plus its fee.
 * iOS: `ManagedPlatformWallet.coreWallet().pooledSpendableBalance()`.
 * Android: `coreWallet().pooledSpendableBalance()`. The SDKs' defaults
 * (every spendable account, account 0), as both reference apps' send sheets
 * use them.
 */
export function contactPaymentSpendableBalance(managerId: ManagerId, walletId: WalletId): Promise<UInt64String> {
  return call(() => NativeDashSdkDashPay.contactPaymentSpendableBalance(managerId, walletId));
}

/**
 * Stores the identity's DashPay payment history from the wallet's state, so
 * {@link dashPayPayments} reads it, and returns it. The wallet stores a payment
 * by itself when it records or changes one: call this when rows may be missing,
 * such as before showing a contact's history.
 * iOS: `PlatformWalletManager.refreshDashPayPayments(walletId:identityId:)`,
 * which rejects for an identity no loaded wallet holds.
 * Android: `PlatformWalletManager.refreshDashPayPayments(walletId, identityId)`,
 * its JSON as rows; `null` for an identity the wallet does not hold.
 */
export function refreshDashPayPayments(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<DashPayPayment[] | null> {
  return call(() => NativeDashSdkDashPay.refreshDashPayPayments(managerId, walletId, identityId));
}

/**
 * The DashPay payments the SDK has stored for `ownerIdentityId`, in the
 * store's order. A local read; {@link refreshDashPayPayments} fills it.
 * iOS: the `PersistentDashpayPayment` rows whose `ownerIdentityId` it is.
 * Android: `DashDatabase.dashpayDao().observePayments(ownerIdentityId)`, its current value.
 */
export function dashPayPayments(managerId: ManagerId, ownerIdentityId: IdentityId): Promise<StoredDashPayPayment[]> {
  return call(() => NativeDashSdkDashPay.dashPayPayments(managerId, ownerIdentityId));
}

// ---------------------------------------------------------------------------
// Invitations
// ---------------------------------------------------------------------------

/**
 * The fixed bounds of an invitation voucher. Needs no manager.
 * iOS: `ManagedPlatformWallet.minInvitationDuffs` and `maxInvitationDuffs`.
 * Android: `Dashpay.minInvitationDuffs` and `Dashpay.maxInvitationDuffs`.
 */
export function invitationDuffsLimits(): Promise<InvitationDuffsLimits> {
  return call(() => NativeDashSdkDashPay.invitationDuffsLimits());
}

/**
 * The smallest amount, in duffs, {@link createInvitation} funds a voucher
 * with on this network now. Reads the network's protocol version.
 * iOS: `ManagedPlatformWallet.invitationMinimumDuffs()`.
 * Android: `dashpay.invitationMinimumDuffs()`.
 */
export function invitationMinimumDuffs(managerId: ManagerId, walletId: WalletId): Promise<UInt64String> {
  return call(() => NativeDashSdkDashPay.invitationMinimumDuffs(managerId, walletId));
}

/**
 * Funds an invitation voucher with a Core asset lock and returns its
 * `dashpay://invite` link. The link holds the voucher's private key: it is a
 * bearer credential. The host must show it only to the user who shares it,
 * never log it and never store it. A long call: it builds and broadcasts the
 * asset lock. The voucher is then listed by {@link invitations}.
 * iOS: `ManagedPlatformWallet.createInvitation(amountDuffs:fundingAccount:inviterIdentityId:inviterUsername:nowUnix:)`.
 * Android: `dashpay.createInvitation(amountDuffs, fundingAccountIndex, inviterIdentityId, inviterUsername, mnemonicResolverHandle, nowUnix)`.
 */
export function createInvitation(
  managerId: ManagerId,
  walletId: WalletId,
  args: CreateInvitationArgs,
): Promise<string> {
  return call(() => NativeDashSdkDashPay.createInvitation(managerId, walletId, args));
}

/**
 * Decodes a `dashpay://invite` link without claiming it: no network, no side
 * effect. A malformed link resolves with `structurallyValid: false`.
 * iOS: `ManagedPlatformWallet.parseInvitation(uri:)`.
 * Android: `dashpay.parseInvitation(uri)`.
 */
export function parseInvitation(managerId: ManagerId, walletId: WalletId, uri: string): Promise<InvitationPreview> {
  return call(() => NativeDashSdkDashPay.parseInvitation(managerId, walletId, uri));
}

/**
 * The invitations the wallet created on this device, as the SDK stored them,
 * in the store's order. A local read. Rust stores each voucher as created and
 * nothing here changes the row afterwards: a reclaim through this module
 * leaves `status` at 0 and `reclaimInFlight` unset (see
 * {@link StoredInvitation.status}), so track your own reclaims.
 * iOS: the `PersistentInvitation` rows whose `walletId` it is.
 * Android: the rows of `DashDatabase.invitationDao().observeAll()` whose
 * `walletId` it is, its current value.
 */
export function invitations(managerId: ManagerId, walletId: WalletId): Promise<StoredInvitation[]> {
  return call(() => NativeDashSdkDashPay.invitations(managerId, walletId));
}

/**
 * Claims an invitation: registers a new identity of the wallet at
 * `identityIndex` with exactly `keys`, funded by the link's voucher, and
 * returns its id. Sending a contact request back to the inviter is a separate
 * `sendContactRequest`.
 *
 * This call neither derives nor stores keys; preparing them is the caller's
 * step, as both SDKs' claim calls require. One identities call does it:
 * `provisionNewIdentity(managerId, walletId, { withClassicalDashPayKeys: true })`,
 * whose `identityIndex` and `keys` are passed unchanged; the wallet picks and
 * holds the slot and adds the classical DashPay pair where the network takes
 * it. The lower-level path, for a custom key set at a slot of the caller's:
 * - The new identity's own keys, as Rust decides them for the network's
 *   protocol version, each private key stored where the manager's signer
 *   reads it: `prepareNewIdentityKeys(managerId, walletId, identityIndex)`,
 *   whose `keys` are passed unchanged.
 * - After them, only where that key set's `takesClassicalDashPayKeys` is
 *   `true` (before protocol version 16), the classical DashPay encryption and
 *   decryption pair, as both reference apps add it to a claim: without it an
 *   identity on such a network can neither send nor receive contact requests.
 *   Its layout is app logic in both reference apps (SwiftExampleApp's
 *   `IdentityRegistrationKeys.makeDashpayKeyPair`, the Kotlin SDK's
 *   `RegistrationKeys.buildRegistrationRows`): secp256k1, MEDIUM, bound to
 *   DashPay's `contactRequest`, at the two key ids after the own keys. Each
 *   pair key is derived and stored at its slot with
 *   `deriveAndStoreIdentityKey`, and its row built from the result. From
 *   protocol version 16 Rust refuses a registration carrying the pair: the
 *   identity adds it once it is claimed (`prepareClassicalDashPayKeys`, then
 *   `updateIdentity`).
 *
 * iOS: `ManagedPlatformWallet.claimInvitation(uri:identityIndex:identityPubkeys:signer:nowUnix:)`.
 * Android: `identityRegistration.claimInvitation(walletHandle, uri, identityIndex,
 * RegistrationKeySet(identityIndex, keys), signerHandle, nowUnix)`.
 */
export function claimInvitation(
  managerId: ManagerId,
  walletId: WalletId,
  args: ClaimInvitationArgs,
): Promise<IdentityId> {
  return call(() => NativeDashSdkDashPay.claimInvitation(managerId, walletId, args));
}

/**
 * {@link claimInvitation}, returning the new identity's id with the evidence
 * of the claim's wait. A claim is one state transition, the identity create
 * the voucher pays for, `identity_create`:
 *
 * - a submission of this call created the identity: the step is `waited`;
 * - the wallet adopted a claim that had landed already (Platform refused this
 *   one because the voucher is spent, and a proved read found, at the
 *   invitation's id, an identity carrying exactly the keys submitted):
 *   nothing was waited for, and the step is `absent`. `earlierResultAdopted`
 *   where this call's one submission was refused outright: an earlier call's
 *   claim created the identity. `effectProvedByLaterRead` where the refusal
 *   came after a submission of this call whose result is not known: this call
 *   sent a claim, its wait returned no result, and the read then found the
 *   identity.
 *
 * Either read shows that an identity with those keys is at the invitation's
 * id, not which state transition created it, so with `effectProvedByLaterRead`
 * the identity may still be an earlier call's. A claim never gives
 * `provedByLaterRead`.
 *
 * A rejection with `delivery: 'maybeSent'` may have claimed the invitation:
 * do not claim again before reading the invitation's claim status, as the
 * identity it names is there once a claim went through. Both SDKs have that
 * read (Swift `invitationClaimStatus(uri:)`, Kotlin
 * `Dashpay.invitationClaimStatusForThisWallet(uri)`), which this package
 * does not bridge yet. On Android a panic in the native call rejects with
 * `maybeSent` too (`transactionBroadcastUnconfirmed`, wallet code 20); the
 * iOS library aborts on a panic.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.claimInvitationWithWaitResult`.
 * Android: `identityRegistration.claimInvitationWithWaitResult`.
 */
export function claimInvitationWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ClaimInvitationArgs,
): Promise<WalletWriteResult<IdentityId>> {
  return call(
    () => NativeDashSdkDashPay.claimInvitationWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<IdentityId>>,
  );
}

/**
 * Reclaims an unclaimed invitation this wallet created as credits on an
 * existing identity, and returns the identity's new balance. The invitee can
 * no longer claim it. Reads the stored mnemonic. The stored invitation row is
 * not changed ({@link StoredInvitation.status}).
 * iOS: `ManagedPlatformWallet.resumeTopUpWithAssetLock(identityId:outPointTxid:outPointVout:consumeInvitationVoucher: true)`.
 * Android: `identityCredits.reclaimInvitationAsTopUp(walletHandle, identityId, outPointTxid, outPointVout, mnemonicResolverHandle)`.
 */
export function reclaimInvitationAsTopUp(
  managerId: ManagerId,
  walletId: WalletId,
  args: ReclaimInvitationAsTopUpArgs,
): Promise<Credits> {
  return call(() => NativeDashSdkDashPay.reclaimInvitationAsTopUp(managerId, walletId, args));
}

/**
 * {@link reclaimInvitationAsTopUp}, returning the identity's new balance with
 * the evidence of the write's waits (one step, `identity_top_up`, `waited`).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see `WalletWriteResult`). It
 * consumes the invitation as the plain form does. {@link claimInvitation}
 * has no such form: neither SDK returns the evidence of a claim.
 *
 * iOS: `ManagedPlatformWallet.resumeTopUpWithAssetLockWithWaitResult(identityId:outPointTxid:outPointVout:consumeInvitationVoucher: true)`.
 * Android: `identityCredits.reclaimInvitationAsTopUpWithWaitResult`.
 */
export function reclaimInvitationAsTopUpWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ReclaimInvitationAsTopUpArgs,
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkDashPay.reclaimInvitationAsTopUpWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * Reclaims an unclaimed invitation this wallet created by registering a new
 * identity of the wallet at `identityIndex` with exactly `keys`, funded by
 * it, and returns its id. Reads the stored mnemonic. Each key's private key
 * must already be stored, as for {@link claimInvitation}; this call stores
 * none. The stored invitation row is not changed
 * ({@link StoredInvitation.status}).
 * iOS: `ManagedPlatformWallet.resumeIdentityWithAssetLock(outPointTxid:outPointVout:identityIndex:identityPubkeys:signer:consumeInvitationVoucher: true)`.
 * Android: `identityRegistration.reclaimInvitationAsNewIdentity(walletHandle, outPointTxid, outPointVout,
 * identityIndex, RegistrationKeySet(identityIndex, keys), signerHandle, mnemonicResolverHandle)`.
 */
export function reclaimInvitationAsNewIdentity(
  managerId: ManagerId,
  walletId: WalletId,
  args: ReclaimInvitationAsNewIdentityArgs,
): Promise<IdentityId> {
  return call(() => NativeDashSdkDashPay.reclaimInvitationAsNewIdentity(managerId, walletId, args));
}

/**
 * {@link reclaimInvitationAsNewIdentity}, returning the new identity's id with
 * the evidence of the write's waits (one step, `identity_create`). When an
 * earlier reclaim of this voucher had registered the identity, the step is
 * `absent` with `earlierResultAdopted`: this call took that identity in and
 * sent nothing. Otherwise it is `waited`, or
 * `absent` when its wait returned no verified result and proved reads made
 * afterwards showed the registration: `provedByLaterRead` where a proved
 * block holds this call's own registration, with result code 0, and
 * `effectProvedByLaterRead` where an identity at the lock's id holds a key
 * this call signed, which another registration the same lock paid for would
 * leave as well: that read proves the identity, not which transition created
 * it. A call that signs an open registration again names
 * `effectProvedByLaterRead` for a proved block too: that block can hold an
 * attempt an earlier call sent.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection does not
 * by itself mean that nothing was sent (see `WalletWriteResult`). It
 * consumes the invitation as the plain form does. A claim's form is
 * {@link claimInvitationWithWaitResult}.
 *
 * iOS: `ManagedPlatformWallet.resumeIdentityWithAssetLockWithWaitResult(outPointTxid:outPointVout:identityIndex:identityPubkeys:signer:consumeInvitationVoucher: true)`.
 * Android: `identityRegistration.reclaimInvitationAsNewIdentityWithWaitResult`.
 */
export function reclaimInvitationAsNewIdentityWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ReclaimInvitationAsNewIdentityArgs,
): Promise<WalletWriteResult<IdentityId>> {
  return call(
    () => NativeDashSdkDashPay.reclaimInvitationAsNewIdentityWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<IdentityId>>,
  );
}
