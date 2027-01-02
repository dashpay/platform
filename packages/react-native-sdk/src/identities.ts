/**
 * Identities: registration, top-ups, transfers, withdrawals, keys and their
 * details, and the identity queries (the Identities tab of the reference
 * apps, and their identity rows under Settings).
 *
 * The calls go over the native module `DashSdkIdentities`
 * (`NativeDashSdkIdentities.ts`); `index.ts` re-exports this file. The
 * identity calls that came first (`walletIdentityIds`, `discoverIdentities`)
 * stay in `core.ts`.
 *
 * Swift names: `ManagedPlatformWallet` (a wallet), `PlatformWalletManager`
 * (the manager), `SDK` (the manager's SDK object), `KeychainSigner` (built per
 * call over the manager's SwiftData container) and `KeychainManager.shared`.
 * Kotlin names: `PlatformWalletManager` and its sub-objects
 * `identityRegistration`, `identityCredits` and `identityUpdates`, which take
 * the wallet's handle, the manager's `signerHandle` and
 * `mnemonicResolverHandle`; `Sdk.identities` for the queries; the process's
 * `WalletStorage` and Room `DashDatabase`.
 *
 * Key enums are DPP's numbers, as both SDKs number them: `keyType`
 * (0 `ECDSA_SECP256K1`, 1 `BLS12_381`, 2 `ECDSA_HASH160`, 3
 * `BIP13_SCRIPT_HASH`, 4 `EDDSA_25519_HASH160`, then the post-quantum types),
 * `purpose` (0 authentication, 1 encryption, 2 decryption, 3 transfer, 4
 * system, 5 voting, 6 owner) and `securityLevel` (0 master, 1 critical, 2
 * high, 3 medium). A number the SDK does not know is a `bridge` error.
 * Stored rows keep the strings the SDKs store.
 */
import NativeDashSdkIdentities from './NativeDashSdkIdentities';
import { call } from './internal/call';
import type { WalletWriteEvidenceResult, WalletWriteResult } from './tokens';
import type {
  Credits,
  Hex,
  IdentityId,
  ManagerId,
  Txid,
  UInt64String,
  WalletId,
} from './types';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/** Where a key may be used, when it is bound to a contract. `id` is 32 bytes. */
export type ContractBounds =
  | { kind: 'singleContract'; id: Hex }
  | { kind: 'singleContractDocumentType'; id: Hex; documentTypeName: string }
  | { kind: 'contractGroup'; id: Hex };

/**
 * One key of an identity, as a registration or an identity update takes it
 * (Swift `ManagedPlatformWallet.IdentityPubkey`, Kotlin `IdentityPubkey`).
 */
export interface IdentityKey {
  keyId: number;
  /** DPP key type number. */
  keyType: number;
  /** DPP purpose number. */
  purpose: number;
  /** DPP security level number. */
  securityLevel: number;
  /** The key's data as the identity holds it. */
  publicKey: Hex;
  readOnly: boolean;
  contractBounds: ContractBounds | null;
  /**
   * Lifetime credit budget (protocol version 14), `null` for none. Android
   * refuses 2^63 or more as a `bridge` error (the Kotlin SDK takes a `Long`).
   */
  totalBudget: Credits | null;
  /** Block time in milliseconds after which the key cannot sign, `null` for none; as `totalBudget` on Android. */
  expiresAt: UInt64String | null;
}

/**
 * A new identity the wallet provisioned ({@link provisionNewIdentity}): the
 * slot it picked and holds, and the keys to register there, their private
 * keys already stored.
 */
export interface ProvisionedIdentity {
  /** The slot the wallet picked and holds for the identity. Register at it. */
  identityIndex: number;
  /**
   * In key id order, as Rust decided them: the identity's own keys, then the
   * classical DashPay pair when `includesClassicalDashPayKeys`. Register them
   * unchanged.
   */
  keys: IdentityKey[];
  /** Whether the network takes the classical DashPay pair (before protocol version 16). */
  takesClassicalDashPayKeys: boolean;
  /** Whether the pair is among `keys`: it was asked for and the network takes it. */
  includesClassicalDashPayKeys: boolean;
  /** The credits a lock funding exactly `keys` (the pair included) must hold, by Rust's estimate. */
  fundingMinimumCredits: Credits;
}

/** What {@link provisionNewIdentity} takes. */
export interface ProvisionNewIdentityOptions {
  /**
   * Add the classical DashPay pair after the own keys where the network takes
   * it (before protocol version 16); the wallet adds none where it does not.
   * `false` for a reclaim of an invitation, which sends no contact request.
   */
  withClassicalDashPayKeys: boolean;
}

/** The keys a new identity at `identityIndex` registers, their private keys already stored. */
export interface NewIdentityKeySet {
  identityIndex: number;
  /** The identity's own keys, in key id order, as Rust decided them. Register them unchanged. */
  keys: IdentityKey[];
  /**
   * Whether the classical DashPay pair may follow `keys` (before protocol
   * version 16). Add it only when `true`.
   */
  takesClassicalDashPayKeys: boolean;
  /**
   * The credits a lock funding exactly `keys` must hold, by Rust's estimate.
   * Android only (`NewIdentityKeySet.fundingMinimumCredits`); `null` on iOS,
   * whose key set carries no figure: ask {@link newIdentityFundingMinimumCredits}.
   */
  fundingMinimumCredits: Credits | null;
}

/** What {@link deriveAndStoreIdentityKey} takes. */
export interface DeriveIdentityKeyArgs {
  identityIndex: number;
  keyId: number;
  keyType: number;
  /** Recorded with the stored key on iOS (its Keychain metadata). */
  purpose: number;
  /** Recorded with the stored key on iOS (its Keychain metadata). */
  securityLevel: number;
  /**
   * The identity the key is for; omit it for a key of an identity not yet
   * registered. Recorded with the stored key. On Android, removing the identity
   * from the device ({@link removeIdentityFromDevice}) then deletes the key even
   * when the update adding it did not land, unless another identity or wallet on
   * the device still uses it. iOS deletes no stored key then.
   */
  identityId?: IdentityId;
}

/** A key derived at a slot, its private key stored. */
export interface DerivedIdentityKey {
  /** The key's data as an identity holds it (the HASH160 for `ECDSA_HASH160`). */
  publicKey: Hex;
  /** iOS: the path Rust formats; Android: `null` (the Kotlin SDK returns none). */
  derivationPath: string | null;
}

/** What {@link registerIdentityWithFunding} takes. */
export interface RegisterIdentityWithFundingArgs {
  /** Duffs to lock, a decimal string. */
  amountDuffs: UInt64String;
  /** The standard account index whose funds the lock pools. */
  accountIndex: number;
  identityIndex: number;
  /**
   * The rows of {@link provisionNewIdentity}, or of
   * {@link prepareNewIdentityKeys} then any DashPay pair.
   */
  keys: IdentityKey[];
}

/** What {@link registerIdentityFromAddresses} takes. */
export interface RegisterIdentityFromAddressesArgs {
  /** The Platform-payment account Rust picks the input addresses from. */
  accountIndex: number;
  /** The credits the new identity is created holding. */
  amountCredits: Credits;
  identityIndex: number;
  keys: IdentityKey[];
}

/**
 * A Core asset lock the wallet tracks. `outPointTxid` is the lock's txid in
 * display order (see {@link Txid}), as explorers show it and as the resume
 * calls take it.
 */
export interface TrackedAssetLock {
  outPointTxid: Txid;
  outPointVout: number;
  /** 0 registration, 1 top-up, 2 top-up not bound to an identity; others on iOS (see {@link trackedAssetLocks}). */
  fundingType: number;
  /** 0 built, 1 broadcast, 2 InstantSend locked, 3 ChainLocked, 5 recovered from chain; others on iOS. */
  status: number;
  /**
   * The identity slot to resume the lock at. After a restore a registration
   * lock does not say which slot it was made for: this is then the lowest slot
   * the wallet has free, the same for several such locks, so read the list
   * again after each resume.
   */
  registrationIndex: number;
  instantLockPresent: boolean;
  chainLockHeight: number;
  identityRecipient: IdentityId | null;
  identityRecipientUnassigned: boolean;
}

/**
 * What takes an unfinished asset lock further, as Rust decided it.
 *
 * - `registerIdentity`: resume the registration at `identityIndex` with
 *   {@link resumeIdentityWithAssetLock}. When the lock already registered its
 *   identity, the resume returns that one and sends nothing. For a lock rebuilt
 *   from the chain, whose slot is not known, it is the lowest slot the wallet
 *   has free, the same for several such locks: read the list again before each
 *   resume.
 * - `registrationSlotTaken`: nothing. Another identity is at `identityIndex`,
 *   the slot the lock registers. Do not resume it: Platform would refuse the
 *   registration and charge the lock for it.
 * - `topUpIdentity`: resume the top-up, which pays `identityId`, with
 *   {@link resumeTopUpToRecordedRecipient}.
 * - `loadIdentity`: load the identity at `identityIndex` first. The lock tops
 *   it up, and the wallet does not hold it.
 * - `assignRecipient`: assign the identity the top-up pays first, with
 *   {@link assignTopUpRecipient}. The lock records none.
 *
 * `identityIndex` and `identityId` are `null` where the kind has none.
 */
export interface UnfinishedAssetLockAction {
  kind:
    | 'registerIdentity'
    | 'registrationSlotTaken'
    | 'topUpIdentity'
    | 'loadIdentity'
    | 'assignRecipient';
  identityIndex: number | null;
  identityId: IdentityId | null;
}

/**
 * An asset lock for an identity's registration or top-up that nothing says
 * Platform used up, with what takes it further. Every field is Rust's.
 */
export interface UnfinishedAssetLock {
  /** The lock's txid in display order (see {@link Txid}), as the resume calls take it. */
  outPointTxid: Txid;
  outPointVout: number;
  /** As {@link TrackedAssetLock.fundingType}: 0 registration, 1 top-up, 2 top-up not bound to an identity. */
  fundingType: number;
  /**
   * 0 built, 1 broadcast, 2 InstantSend locked, 3 ChainLocked, 5 recovered
   * from chain. With 5 Platform may have used the lock, and no read has proved
   * yet whether it did.
   */
  status: number;
  amountDuffs: UInt64String;
  action: UnfinishedAssetLockAction;
  /**
   * Whether the user agreed to pay with a new lock although this one is
   * unfinished ({@link acknowledgeUnfinishedAssetLock}). It can still be
   * resumed. Not kept once the wallet is loaded again.
   */
  acknowledged: boolean;
}

/** What {@link refreshUnfinishedAssetLocks} got no answer about; both are 0 when Platform answered for every lock. */
export interface UnfinishedAssetLocksRefresh {
  /** Locks whose read failed, for a reason that can pass, such as no connection. */
  readFailed: number;
  /** Locks whose state the network does not serve yet: its protocol version is below 16. */
  notServed: number;
}

/**
 * Keys of a registration together with the identity slot that derived them:
 * pass the {@link NewIdentityKeySet} of {@link prepareNewIdentityKeys} as it
 * came (its other fields are not read).
 */
export interface RegistrationKeySet {
  /** The slot the keys were derived at, as {@link prepareNewIdentityKeys} returned it. */
  identityIndex: number;
  keys: IdentityKey[];
}

/** What {@link resumeIdentityWithAssetLock} takes. */
export interface ResumeIdentityWithAssetLockArgs {
  /** The lock's txid in display order, as {@link TrackedAssetLock.outPointTxid}. */
  outPointTxid: Txid;
  outPointVout: number;
  /**
   * The identity's own keys only, without a DashPay pair, with the slot that
   * derived them: the registration's one slot, which is the lock's (the
   * tracked lock's `registrationIndex`). There is no separate slot argument.
   */
  keySet: RegistrationKeySet;
}

/** A Core asset lock's outpoint, the txid in display order (see {@link Txid}). */
export interface OutPoint {
  txid: Txid;
  vout: number;
}

/** An identity row the SDK stored (SwiftData `PersistentIdentity`, Room `IdentityEntity`). */
export interface StoredIdentity {
  identityId: IdentityId;
  walletId: WalletId | null;
  identityIndex: number;
  balance: Credits;
  revision: UInt64String;
  isLocal: boolean;
  alias: string | null;
  dpnsName: string | null;
  mainDpnsName: string | null;
  identityType: string;
  /** Milliseconds since 1970, a decimal string. */
  createdAt: UInt64String;
  lastUpdated: UInt64String;
  lastSyncedAt: UInt64String | null;
}

/** A public key row the SDK stored (SwiftData `PersistentPublicKey`, Room `PublicKeyEntity`). */
export interface StoredIdentityKey {
  keyId: number;
  /** The DPP number as the SDK stores it, a decimal string (`"0"` authentication). */
  purpose: string;
  /** The DPP number as the SDK stores it, a decimal string (`"0"` master). */
  securityLevel: string;
  /** The DPP number as the SDK stores it, a decimal string (`"0"` ECDSA_SECP256K1). */
  keyType: string;
  readOnly: boolean;
  /** Block time in milliseconds, a decimal string, `null` for an enabled key. */
  disabledAt: UInt64String | null;
  totalBudget: Credits | null;
  expiresAt: UInt64String | null;
  publicKey: Hex;
  /** 0 none, 1 single contract, 2 single contract document type, 3 contract group; `null` on older rows. */
  contractBoundsKind: number | null;
  /** The bounds column as the SDK stores it (JSON of the base64 id), hex; `null` for none. */
  contractBoundsData: Hex | null;
  contractBoundsDocumentTypeName: string | null;
  /** Whether the row names a stored private key (its private key identifier is set). */
  hasPrivateKey: boolean;
}

/** Options of {@link previewIdentityRegistrationKeys}; an omitted one keeps the SDK's default. */
export interface PreviewIdentityRegistrationKeysOptions {
  startIndex?: number;
  count?: number;
}

/**
 * One MASTER key a discovery scan probes. Holds a private key: a secret.
 */
export interface RegistrationKeyPreview {
  identityIndex: number;
  derivationPath: string;
  publicKey: Hex;
  /** The private key. A secret: show it only behind the host's authentication, never log it. */
  privateKey: Hex;
  /** iOS: the private key as WIF; Android: `null` (the Kotlin SDK gives no WIF). */
  privateKeyWif: string | null;
}

/** What {@link removeIdentityFromDevice} reports. */
export interface IdentityRemovalResult {
  /** Whether a running wallet managed the identity and removed it. */
  wasManaged: boolean;
  /**
   * Android: the secrets the secure storage refused to delete (empty when
   * none). iOS: `null`, as the Swift SDK deletes no Keychain item (see
   * {@link removeIdentityFromDevice}).
   */
  keysLeft: string[] | null;
}

/** A Platform address by its 20-byte hash and an amount of credits: an input of {@link topUpIdentityFromAddresses}. */
export interface AddressCredits {
  /** 0 P2PKH, 1 P2SH. */
  addressType: number;
  /** The 20-byte address hash. */
  hash: Hex;
  credits: Credits;
}

/**
 * A recipient of {@link transferCreditsToAddresses}: a Platform address of
 * any type by its storage bytes, and the credits it receives.
 */
export interface AddressDestinationCredits {
  /**
   * The address's storage bytes, the type byte then the hash, as Rust's
   * `PlatformAddress::to_bytes` writes them: 21 bytes for P2PKH (`00`) or
   * P2SH (`01`), 33 for P2PQKH (`02`) or P2PQSH (`03`). Not the bech32m
   * payload. Rust decodes it and the protocol decides which types may be
   * credited (from protocol version 16, P2PQKH and P2PQSH only).
   */
  destination: Hex;
  /** Android refuses 2^63 or more as a `bridge` error (the Kotlin SDK takes a `Long`). */
  credits: Credits;
}

/** What {@link topUpIdentityFromAccountAddresses} takes. */
export interface TopUpIdentityFromAccountAddressesArgs {
  /** The Platform payment account Rust picks the input addresses from. */
  accountIndex: number;
  /** The credits the identity receives; the fee is paid on top. */
  amountCredits: Credits;
  /**
   * What the address that pays the fee keeps for it. Omitted: the minimum
   * Rust requires, which it also applies to a smaller value. What is kept and
   * not charged stays on the address.
   */
  feeReserveCredits?: Credits;
}

/** What {@link topUpIdentityFromCore} takes. */
export interface TopUpIdentityFromCoreArgs {
  amountDuffs: UInt64String;
  accountIndex: number;
}

/** What {@link resumeTopUpToRecordedRecipient} returns. */
export interface IdentityTopUpResult {
  identityId: IdentityId;
  newBalance: Credits;
}

/** What {@link assignTopUpRecipient} takes. */
export interface AssignTopUpRecipientArgs {
  /** The lock's txid in display order, as {@link TrackedAssetLock.outPointTxid}. */
  outPointTxid: Txid;
  outPointVout: number;
  identityId: IdentityId;
  /** Set only after telling the user that Platform may already have used the lock. */
  acknowledgeUnknownConsumption: boolean;
}

/** What {@link transferCredits} takes. */
export interface TransferCreditsArgs {
  fromIdentityId: IdentityId;
  toIdentityId: IdentityId;
  amount: Credits;
}

/** What {@link withdrawCredits} takes. */
export interface WithdrawCreditsArgs {
  identityId: IdentityId;
  amount: Credits;
  /** A Core address, as text. */
  toAddress: string;
}

/** A withdrawal of an identity, as Platform records it. */
export interface IdentityWithdrawal {
  id: Hex;
  ownerId: IdentityId;
  amountCredits: Credits;
  coreFeePerByte: number;
  /** 0 queued, 1 pooled, 2 broadcast, 3 complete, 4 expired, 5 failed. */
  status: number;
  statusLabel: string;
  isFinal: boolean;
  destination: string | null;
  outputScript: Hex;
  transactionIndex: UInt64String | null;
  transactionSignHeight: number | null;
  createdAtMs: UInt64String;
  updatedAtMs: UInt64String;
}

/** What {@link updateIdentity} takes. */
export interface UpdateIdentityArgs {
  addPublicKeys: IdentityKey[];
  /**
   * Ids of the added keys that are not the key the wallet derives at the
   * identity's index and the key's id: a key generated or received outside the
   * wallet, or derived at another path, such as an app's session key. They are
   * stored without a derivation path. The wallet cannot tell them apart by
   * itself; omit when {@link deriveAndStoreIdentityKey},
   * {@link prepareClassicalDashPayKeys} or {@link prepareKeyExchangeKeys} made
   * every added key.
   */
  externalKeyIds?: number[];
  disablePublicKeyIds: number[];
}

/** What {@link previewIdentityKeyLimitsUpdate} takes. */
export interface PreviewKeyLimitsUpdateArgs {
  identityId: IdentityId;
  keyId: number;
  /** Credits to add to the key's budget; omit for none. */
  addBudget?: Credits;
  /** The new expiry, block time in milliseconds; omit for none. */
  expiresAt?: UInt64String;
}

/** A key limits update as Rust would make it, for the user to review. */
export interface KeyLimitsUpdatePreview {
  identityId: IdentityId;
  keyId: number;
  signingKeyId: number;
  currentTotalBudget: Credits | null;
  currentExpiresAt: UInt64String | null;
  newTotalBudget: Credits | null;
  newExpiresAt: UInt64String | null;
}

/** What is left of one key's budget; `null` for a key without one, or that the identity lacks. */
export interface KeyRemainingBudget {
  keyId: number;
  remaining: Credits | null;
}

/** What {@link getIdentitiesContractKeys} takes. Ids are Base58. */
export interface IdentitiesContractKeysArgs {
  identityIds: string[];
  contractId: string;
  documentType?: string;
  /** DPP purpose numbers. */
  purposes: number[];
}

/** One identity's balance of {@link getIdentitiesBalances}. */
export interface IdentityBalanceEntry {
  identityId: IdentityId;
  /** `null` when the identity was not found (Android only; iOS leaves such an id out). */
  balance: Credits | null;
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/**
 * Whether a new identity of the wallet may register the classical DashPay
 * pair, at the protocol version the network proves now (`false` from
 * protocol version 16). Ask before offering the pair.
 *
 * iOS: `ManagedPlatformWallet.newIdentityTakesClassicalDashPayKeys()`.
 * Android: `identityRegistration.newIdentityTakesClassicalDashPayKeys(walletHandle)`.
 */
export function newIdentityTakesClassicalDashPayKeys(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<boolean> {
  return call(() => NativeDashSdkIdentities.newIdentityTakesClassicalDashPayKeys(
      managerId,
      walletId,
    ));
}

/**
 * The credits an asset lock funding a new identity must hold, by Rust's
 * estimate; with `includeDashPayKeys`, for the classical DashPay pair too
 * (adds nothing where the network does not take it). Divide by 1,000,
 * rounding up, for duffs.
 *
 * iOS: `ManagedPlatformWallet.newIdentityFundingMinimumCredits(includeDashPayKeys:)`.
 * Android: `identityRegistration.newIdentityFundingMinimumCredits(walletHandle, includeDashPayKeys)`.
 */
export function newIdentityFundingMinimumCredits(
  managerId: ManagerId,
  walletId: WalletId,
  includeDashPayKeys: boolean,
): Promise<Credits> {
  return call(() => NativeDashSdkIdentities.newIdentityFundingMinimumCredits(
      managerId,
      walletId,
      includeDashPayKeys,
    ));
}

/**
 * Provisions a new identity of the wallet: the wallet picks its slot and
 * holds it, derives the keys it registers there and stores each private key
 * where the SDK's signer finds it. Register the result's `keys` unchanged at
 * its `identityIndex`: {@link registerIdentityWithFunding},
 * {@link registerIdentityFromAddresses}, `claimInvitation`,
 * `reclaimInvitationAsNewIdentity` or `shieldedIdentityCreateFromPool`. The
 * private keys never cross the bridge.
 *
 * The wallet (Rust, beneath both SDKs) decides both; neither native module
 * checks anything:
 *
 * - The slot: the lowest one that the identities the wallet stores, the
 *   registration asset locks it tracks and has not consumed, and the slots
 *   other provisionings of this process hold leave free, so a slot given
 *   back is taken again by the next call. It is picked and held at once, so
 *   two calls never get the same slot. The wallet also looks the slot up on Platform first and skips one
 *   that already holds an identity. The hold ends when the registration,
 *   claim, reclaim or creation from the pool at that slot fails with
 *   `delivery` `notSent`, or with {@link releaseProvisionedIdentitySlot}; it
 *   stays, until the process ends, when one succeeds or may have sent
 *   something. Nothing is held across a restart.
 * - The keys: those {@link prepareNewIdentityKeys} gives at that slot, then,
 *   with `withClassicalDashPayKeys` and only where the network takes it
 *   (before protocol version 16), the classical DashPay pair. From protocol
 *   version 16 no pair is added: the keys already hold the two for key
 *   exchanges, and the identity adds the pair once it is registered
 *   ({@link prepareClassicalDashPayKeys}).
 *
 * For a custom key set, or to resume a registration at a tracked lock's slot,
 * use {@link prepareNewIdentityKeys} and {@link deriveAndStoreIdentityKey}.
 *
 * iOS: `ManagedPlatformWallet.provisionNewIdentity(withClassicalDashPayKeys:)`,
 * which stores the keys in the Keychain itself. Android:
 * `identityRegistration.provisionNewIdentity(walletHandle, mnemonicResolverHandle, withClassicalDashPayKeys)`,
 * then `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId)`
 * for each key, as the Kotlin SDK asks its caller to, then
 * `NewIdentityKeySet.close()`, which zeroes the private keys; if a key cannot
 * be stored or the result cannot be converted, the module gives the slot back
 * (`releaseProvisionedIdentitySlot`) before it rejects with that error, as
 * JavaScript never learns the slot. A key stored before a failure stays
 * stored on both platforms.
 */
export function provisionNewIdentity(
  managerId: ManagerId,
  walletId: WalletId,
  options: ProvisionNewIdentityOptions,
): Promise<ProvisionedIdentity> {
  return call(
    () => NativeDashSdkIdentities.provisionNewIdentity(
        managerId,
        walletId,
        options,
      ) as Promise<ProvisionedIdentity>,
  );
}

/**
 * Ends the wallet's hold on a slot {@link provisionNewIdentity} handed out,
 * for a host that will register nothing there: the user gave up, or the
 * host's own check refused before any registration, claim, reclaim or
 * creation from the pool was called. Resolves whether a hold was ended
 * (`false` for a slot the wallet does not hold). The next provisioning may
 * then take the slot again.
 *
 * Never call it while such a flow at the slot may run, or after one returned:
 * that flow ends the hold itself when nothing was sent, and the slot may by
 * then be held by another provisioning, whose hold this call would end. The
 * keys stored for the slot stay stored; provisioning the slot again stores
 * the same keys over them. Nothing is sent.
 *
 * iOS: `ManagedPlatformWallet.releaseProvisionedIdentitySlot(_:)`. Android:
 * `identityRegistration.releaseProvisionedIdentitySlot(walletHandle, identityIndex)`.
 */
export function releaseProvisionedIdentitySlot(
  managerId: ManagerId,
  walletId: WalletId,
  identityIndex: number,
): Promise<boolean> {
  return call(() => NativeDashSdkIdentities.releaseProvisionedIdentitySlot(
      managerId,
      walletId,
      identityIndex,
    ));
}

/**
 * Derives the keys a new identity at `identityIndex` registers, as Rust
 * decides them for the network's protocol version, and stores each private
 * key where the SDK's signer finds it. Call it before a registration; the
 * private keys never cross the bridge. The lower-level call: the caller picks
 * the slot and adds any DashPay pair, and the wallet holds nothing. A new
 * identity usually takes {@link provisionNewIdentity} instead.
 *
 * iOS: `ManagedPlatformWallet.prePersistIdentityKeysForRegistration(identityIndex:)`,
 * which stores the keys in the Keychain itself. Android:
 * `identityRegistration.newIdentityKeys(walletHandle, mnemonicResolverHandle, identityIndex)`,
 * then `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId)`
 * for each key, as the Kotlin SDK asks its caller to (the step Swift's
 * `prePersistIdentityKeysForRegistration` does inside the SDK), then
 * `NewIdentityKeySet.close()`, which zeroes the private keys. A key stored
 * before a failure stays stored on both platforms.
 */
export function prepareNewIdentityKeys(
  managerId: ManagerId,
  walletId: WalletId,
  identityIndex: number,
): Promise<NewIdentityKeySet> {
  return call(
    () => NativeDashSdkIdentities.prepareNewIdentityKeys(
        managerId,
        walletId,
        identityIndex,
      ) as Promise<NewIdentityKeySet>,
  );
}

/**
 * Derives the identity key of `keyType` at `(identityIndex, keyId)` and stores
 * its private key where the SDK's signer finds it, for a key the caller then
 * adds: the classical DashPay pair of a registration, or a key of
 * {@link updateIdentity}. The private key never crosses the bridge. The
 * caller picks the slot, as the reference apps do (`max(existing key ids) + 1`
 * for an existing identity, the key ids after the registration's own keys for
 * the DashPay pair).
 *
 * iOS: `ManagedPlatformWallet.deriveIdentityAuthKeyAtSlot(identityIndex:keyId:keyType:network:)`,
 * then `KeychainManager.shared.storeIdentityPrivateKey(_:derivationPath:metadata:)`
 * with the derived key's path, data and hash and the given purpose, security
 * level and identity (as SwiftExampleApp's `IdentityKeyAddition` does); a
 * Keychain write that fails is a `bridge` error, as that Swift call reports
 * no error of its own. The derivation runs off the main actor; the write is
 * made only if the manager still holds the same wallet when it returns (a
 * `bridge` error otherwise, and nothing is stored), so a key is never written
 * back after `deleteWallet` swept the wallet's keys. Android:
 * `PlatformWalletManager.deriveIdentityKeyPair(walletId, keyType, identityIndex, keyIndex)`,
 * then
 * `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId, forIdentityId)`
 * with the given `identityId` (as KotlinExampleApp's `IdentityKeyAdditionFlow`
 * does), and the private key is zeroed.
 */
export function deriveAndStoreIdentityKey(
  managerId: ManagerId,
  walletId: WalletId,
  args: DeriveIdentityKeyArgs,
): Promise<DerivedIdentityKey> {
  return call(() => NativeDashSdkIdentities.deriveAndStoreIdentityKey(
      managerId,
      walletId,
      args,
    ));
}

/**
 * Registers a new identity funded by a new Core asset lock built from the
 * wallet's balance, and returns its id. Each key's private key must already
 * be stored ({@link prepareNewIdentityKeys}, {@link deriveAndStoreIdentityKey}).
 * Rust refuses an amount below its estimate for the keys before anything is
 * built.
 *
 * iOS: `ManagedPlatformWallet.registerIdentityWithFunding(amountDuffs:accountIndex:identityIndex:identityPubkeys:signer:)`.
 * Android: `identityRegistration.registerWithWalletFunding(walletHandle, amountDuffs,
 * accountIndex, identityIndex, keys, signerHandle, mnemonicResolverHandle)`.
 */
export function registerIdentityWithFunding(
  managerId: ManagerId,
  walletId: WalletId,
  args: RegisterIdentityWithFundingArgs,
): Promise<IdentityId> {
  return call(() => NativeDashSdkIdentities.registerIdentityWithFunding(
      managerId,
      walletId,
      args,
    ));
}

/**
 * {@link registerIdentityWithFunding}, returning the new identity's id with
 * the evidence of the write's waits (one step, `identity_create`). It is
 * `waited`, or
 * `absent` when its wait returned no verified result and proved reads made
 * afterwards showed the registration: `provedByLaterRead` where a proved
 * block holds this call's own registration, with result code 0, and
 * `effectProvedByLaterRead` where an identity at the lock's id holds a key
 * this call signed, which another registration the same lock paid for would
 * leave as well: that read proves the identity, not which transition created
 * it.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.registerIdentityWithFundingWithWaitResult`.
 * Android: `identityRegistration.registerWithWalletFundingWithWaitResult`.
 */
export function registerIdentityWithFundingWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: RegisterIdentityWithFundingArgs,
): Promise<WalletWriteResult<IdentityId>> {
  return call(
    () => NativeDashSdkIdentities.registerIdentityWithFundingWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<IdentityId>>,
  );
}

/**
 * Registers a new identity funded by the wallet's Platform-address balances,
 * Rust choosing the input addresses of `accountIndex` among its P2PKH and
 * post-quantum ones, and returns its id. The wallet has post-quantum addresses
 * only on a manager opened with `storesPostQuantumAddresses: true`; on any
 * other, credits received at one are not found. Rust reads the wallet's mnemonic
 * when a post-quantum address may pay: without it (a `hostHeld` wallet before
 * `unlockWalletWithMnemonic`) the call rejects with `domain` `wallet`, `code`
 * 6, and nothing is sent. `postQuantumAddresses` has the new balances of the
 * post-quantum addresses.
 *
 * iOS: `ManagedPlatformWallet.registerIdentityFromAccountAddresses(accountIndex:amountCredits:identityIndex:identityPubkeys:signer:)`.
 * Android: `identityRegistration.registerFromAccountAddresses(walletHandle, identityIndex,
 * keys, accountIndex, amountCredits)`.
 */
export function registerIdentityFromAddresses(
  managerId: ManagerId,
  walletId: WalletId,
  args: RegisterIdentityFromAddressesArgs,
): Promise<IdentityId> {
  return call(() => NativeDashSdkIdentities.registerIdentityFromAddresses(
      managerId,
      walletId,
      args,
    ));
}

/**
 * {@link registerIdentityFromAddresses}, returning the new identity's id with
 * the evidence of the write's waits (one step, `identity_create_from_addresses`).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.registerIdentityFromAccountAddressesWithWaitResult`.
 * Android: `identityRegistration.registerFromAccountAddressesWithWaitResult`.
 */
export function registerIdentityFromAddressesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: RegisterIdentityFromAddressesArgs,
): Promise<WalletWriteResult<IdentityId>> {
  return call(
    () => NativeDashSdkIdentities.registerIdentityFromAddressesWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<IdentityId>>,
  );
}

/**
 * The Core asset locks Rust tracks for the wallet, to resume a registration
 * or a top-up that did not finish.
 *
 * iOS: `PlatformWalletManager.trackedAssetLocks(for:)`, every tracked lock,
 * whatever its funding type and status (consumed ones, invitations and
 * address or shielded fundings included). Android:
 * `PlatformWalletManager.trackedIdentityRecoveryAssetLocks(walletId)`, only the
 * locks a generic identity recovery may use (funding types 0 to 2, statuses 0
 * to 3 and 5). A host filters the iOS list itself. On both platforms a read
 * that fails rejects with the SDK's error, so an empty list means the wallet
 * tracks no such lock.
 */
export function trackedAssetLocks(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<TrackedAssetLock[]> {
  return call(() => NativeDashSdkIdentities.trackedAssetLocks(managerId, walletId));
}

/**
 * The wallet's unfinished asset locks for an identity's registration or
 * top-up, in the order of their outpoints, each with what takes it further.
 * Rust decides which locks are listed. Reads only what the wallet holds: call
 * {@link refreshUnfinishedAssetLocks} first to leave out the ones Platform has
 * used. A lock that a running registration or top-up is paying with is listed
 * too.
 *
 * Such a lock can refuse a new registration or top-up for the same purpose
 * (`UNFINISHED_ASSET_LOCKS_ERROR_CODE`), also after a restart. Go by that
 * error, which names the locks that refused the payment, and never by this
 * list: a listed lock the user agreed to pay beside refuses nothing, nor does a
 * top-up (`fundingType` 1) recovered from the chain while the network does not
 * serve its state (protocol version below 16). The user resumes a lock, or
 * agrees to pay beside it ({@link acknowledgeUnfinishedAssetLock}).
 *
 * iOS: `ManagedPlatformWallet.unfinishedAssetLocks()`. Android:
 * `ManagedPlatformWallet.unfinishedAssetLocks()`.
 */
export function unfinishedAssetLocks(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<UnfinishedAssetLock[]> {
  return call(
    () => NativeDashSdkIdentities.unfinishedAssetLocks(managerId, walletId) as Promise<UnfinishedAssetLock[]>,
  );
}

/**
 * Asks Platform about every unfinished asset lock of the wallet and stores
 * what it proves: a used one leaves the list. It sends no transition and needs
 * no signer, so a used registration lock whose identity the wallet does not
 * hold stays listed: its resume takes the identity in.
 *
 * It waits for the network, for as long as the SDK's timeouts when Platform
 * does not answer. A count in the result means that Platform gave no answer
 * for that many locks, which stay as they were.
 *
 * iOS: `ManagedPlatformWallet.refreshUnfinishedAssetLocks()`. Android:
 * `ManagedPlatformWallet.refreshUnfinishedAssetLocks()`.
 */
export function refreshUnfinishedAssetLocks(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<UnfinishedAssetLocksRefresh> {
  return call(() => NativeDashSdkIdentities.refreshUnfinishedAssetLocks(managerId, walletId));
}

/**
 * Records that the user agreed to pay with a new asset lock although the one
 * at `outPoint` is unfinished: a new registration or top-up is then no longer
 * refused for this lock. When the lock executes after all, both pay, so call
 * this only after a warning that names it. `outPoint` can be an entry of
 * `DashSdkError.unfinishedAssetLocks` as it came.
 *
 * It holds for this lock only, until the wallet is loaded again; nothing is
 * stored or sent. The lock stays listed, with `acknowledged` set, and can still
 * be resumed.
 *
 * Rejects, with nothing recorded, with a `wallet` error. The first two codes
 * need opposite answers from the app:
 *
 * - `code` 23: pass over this lock and go on. The wallet does not track it, or
 *   no refusal has named it since it was built or the wallet was loaded: the
 *   warning was about an earlier lock at this outpoint. The new payment is
 *   refused again when this one stands against it.
 * - `code` 24: stop, do not pay. The lock was used meanwhile, so its payment
 *   may have gone through, and the wallet no longer refuses a new one beside
 *   it. Tell the user, and pay only when they confirm again. The lock keeps
 *   rejecting with this, so pass over it then.
 * - `code` 2: the lock funds no registration or top-up of an identity.
 *
 * iOS: `ManagedPlatformWallet.acknowledgeUnfinishedAssetLock(outPoint:)`.
 * Android: `ManagedPlatformWallet.acknowledgeUnfinishedAssetLock(outPoint)`.
 */
export function acknowledgeUnfinishedAssetLock(
  managerId: ManagerId,
  walletId: WalletId,
  outPoint: OutPoint,
): Promise<void> {
  return call(() => NativeDashSdkIdentities.acknowledgeUnfinishedAssetLock(managerId, walletId, outPoint));
}

/**
 * Resumes a registration from a tracked asset lock and returns the new
 * identity's id. `keySet` is the {@link NewIdentityKeySet} of
 * {@link prepareNewIdentityKeys} for the lock's slot, without a DashPay pair:
 * a spent lock funds only the keys it was built for.
 *
 * The call takes one slot, `keySet.identityIndex`, and passes it to every SDK
 * parameter that takes a slot. Neither native module checks anything itself:
 * the wallet (Rust, beneath both SDKs) refuses, before the lock is relayed or
 * anything is signed,
 *
 * - for a lock found again after a restore, whose slot is not known: a slot
 *   that already has an identity or an unfinished registration;
 * - for any other lock, a slot that is not its `registrationIndex`: a `wallet`
 *   error with `code` 114, `delivery` `notSent`, not
 *   retryable; the lock stays tracked, so resume it with its
 *   `registrationIndex` and the keys of that slot;
 * - keys that are not all the keys the wallet derives at that slot for their
 *   key ids and types: `code` 115, not retryable, `delivery` `lockHeld` with
 *   the lock in `heldAssetLock` while a resume can still take it on; derive
 *   the keys at the lock's slot again ({@link prepareNewIdentityKeys}) and
 *   resume with them, never fund a new lock.
 *
 * For the key check the wallet reads its seed through the SDK's mnemonic
 * resolver once, before submitting.
 *
 * iOS: `ManagedPlatformWallet.resumeIdentityWithAssetLock(outPointTxid:outPointVout:identityIndex:identityPubkeys:signer:)`
 * with `identityIndex: keySet.identityIndex` and `keySet.keys`. Android: the
 * lock of that outpoint in `trackedIdentityRecoveryAssetLocks(walletId)` (a
 * `bridge` error when there is none), then
 * `identityRegistration.resumeWithExistingAssetLock(walletHandle, lock,
 * keySet.identityIndex, RegistrationKeySet(keySet.identityIndex, keySet.keys),
 * signerHandle, mnemonicResolverHandle)`.
 */
export function resumeIdentityWithAssetLock(
  managerId: ManagerId,
  walletId: WalletId,
  args: ResumeIdentityWithAssetLockArgs,
): Promise<IdentityId> {
  return call(() => NativeDashSdkIdentities.resumeIdentityWithAssetLock(
      managerId,
      walletId,
      args,
    ));
}

/**
 * {@link resumeIdentityWithAssetLock}, returning the new identity's id with
 * the evidence of the write's waits (one step, `identity_create`). When an
 * earlier attempt with the lock had registered the identity, the step is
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
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.resumeIdentityWithAssetLockWithWaitResult`.
 * Android: `identityRegistration.resumeWithExistingAssetLockWithWaitResult`,
 * after the same lookup of the lock.
 */
export function resumeIdentityWithAssetLockWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ResumeIdentityWithAssetLockArgs,
): Promise<WalletWriteResult<IdentityId>> {
  return call(
    () => NativeDashSdkIdentities.resumeIdentityWithAssetLockWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<IdentityId>>,
  );
}

// ---------------------------------------------------------------------------
// Identities on the device
// ---------------------------------------------------------------------------

/**
 * The identity rows the SDK stored for the wallet, read only.
 *
 * iOS: the `PersistentIdentity` rows whose wallet is `walletId`, from the
 * manager's SwiftData container, in identity index order. Android:
 * `DashDatabase.identityDao().observeByWallet(walletId)`, its current value,
 * in identity index order.
 */
export function storedIdentities(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<StoredIdentity[]> {
  return call(() => NativeDashSdkIdentities.storedIdentities(managerId, walletId));
}

/**
 * The public key rows the SDK stored for the identity, read only, in key id
 * order.
 *
 * iOS: the `publicKeys` of the identity's `PersistentIdentity` row (empty
 * when there is no row). Android: `DashDatabase.publicKeyDao().getByIdentityId`
 * under the identity's Base58 id, and under its hex id when that finds none,
 * as KotlinExampleApp reads them.
 */
export function storedIdentityKeys(
  managerId: ManagerId,
  identityId: IdentityId,
): Promise<StoredIdentityKey[]> {
  return call(() => NativeDashSdkIdentities.storedIdentityKeys(managerId, identityId));
}

/**
 * Reads the identity from Platform, with proof, and stores its balance,
 * revision and keys in the SDK's rows. For an identity the wallet holds.
 *
 * Also checks each key not checked since the wallet was loaded against the
 * wallet's recovery phrase, so a key another device with the same phrase
 * added becomes usable here. The background sync only lists such a key: call
 * this when {@link hasIdentityPrivateKey} answers `false` for a key of
 * {@link storedIdentityKeys}. The phrase is read without a prompt; when it
 * cannot be read, the refresh still succeeds and the next one checks again.
 * On Android the private key is stored in the same step. When only that
 * fails, the refresh still succeeds and `repairIdentityKey` stores the key.
 *
 * iOS: `ManagedPlatformWallet.refreshIdentity(identityId:)`. Android:
 * `identityUpdates.refreshIdentity(walletHandle, identityId)`.
 */
export function refreshIdentity(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<void> {
  return call(() => NativeDashSdkIdentities.refreshIdentity(managerId, walletId, identityId));
}

/**
 * Reads any identity from Platform, as the SDK's JSON text (an object);
 * `null` on Android when there is none (iOS rejects). `identityId` is hex or
 * Base58. Nothing is stored: neither SDK has a call that stores an identity
 * read this way (both reference apps write those rows themselves). Parse the
 * text with a parser that keeps 64-bit numbers exact if they matter.
 *
 * iOS: `SDK.identityGet(identityId:)`, whose object is written back as JSON
 * text with sorted keys. Android: `Sdk.identities.fetch(identityId)`, its text
 * unchanged.
 */
export function fetchIdentity(
  managerId: ManagerId,
  identityId: string,
): Promise<string | null> {
  return call(() => NativeDashSdkIdentities.fetchIdentity(managerId, identityId));
}

/**
 * The MASTER keys a discovery scan probes, from `startIndex`, with their
 * private keys. **The result holds private keys**: the host shows it only
 * behind its own authentication, as the reference apps' search screens do,
 * and never logs it.
 *
 * iOS: `ManagedPlatformWallet.previewIdentityRegistrationKeys(startIndex:count:)`.
 * Android: `identityRegistration.previewRegistrationKeys(walletHandle,
 * mnemonicResolverHandle, startIndex, count)`, whose private keys are zeroed
 * once converted. Its `startIndex` has no default: an omitted one is 0 there,
 * as the Swift SDK's default is.
 */
export function previewIdentityRegistrationKeys(
  managerId: ManagerId,
  walletId: WalletId,
  options: PreviewIdentityRegistrationKeysOptions = {},
): Promise<RegistrationKeyPreview[]> {
  return call(() => NativeDashSdkIdentities.previewIdentityRegistrationKeys(
      managerId,
      walletId,
      options,
    ));
}

/**
 * Removes the identity from this device. Nothing is broadcast and the
 * identity stays on Platform. Rust refuses while its DashPay contact request
 * channel is held, and nothing is removed.
 *
 * Pass the manager whose wallet holds the identity (the manager its row was
 * listed under). iOS: `PlatformWalletManager.removeIdentityFromLiveWallets(identityId:)`;
 * the persistence handler deletes the rows of an identity a wallet held. The
 * Swift SDK leaves the identity's Keychain items to the host (SwiftExampleApp
 * deletes them itself), and this call does not delete them. Android:
 * `PlatformWalletManager.removeIdentityFromDevice(identityId)`, which also
 * deletes the rows and the stored keys, also when no wallet of the manager
 * held the identity (`wasManaged` `false`). It is tied to the manager's
 * network: an identity stored for another network is refused (a `bridge`
 * error, nothing removed); remove it with that network's manager.
 */
export function removeIdentityFromDevice(
  managerId: ManagerId,
  identityId: IdentityId,
): Promise<IdentityRemovalResult> {
  return call(() => NativeDashSdkIdentities.removeIdentityFromDevice(managerId, identityId));
}

// ---------------------------------------------------------------------------
// Credits
// ---------------------------------------------------------------------------

/**
 * Tops the identity up from the given P2PKH addresses of the wallet and
 * returns its new balance. The caller picks the inputs. An input holds a
 * 20-byte hash, so it cannot name a post-quantum address, the only kind that
 * receives credits from protocol version 16:
 * {@link topUpIdentityFromAccountAddresses} spends from both.
 *
 * iOS: `ManagedPlatformWallet.topUpIdentityFromAddresses(identityId:inputs:addressSigner:)`.
 * Android: `identityCredits.topUpIdentityFromAddresses(walletHandle, identityId, inputs, signerHandle)`.
 */
export function topUpIdentityFromAddresses(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  inputs: AddressCredits[],
): Promise<Credits> {
  return call(() => NativeDashSdkIdentities.topUpIdentityFromAddresses(
      managerId,
      walletId,
      identityId,
      inputs,
    ));
}

/**
 * {@link topUpIdentityFromAddresses}, returning the new balance with the
 * evidence of the write's waits (one step, `identity_top_up_from_addresses`).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.topUpIdentityFromAddressesWithWaitResult`.
 * Android: `identityCredits.topUpIdentityFromAddressesWithWaitResult`.
 */
export function topUpIdentityFromAddressesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  inputs: AddressCredits[],
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkIdentities.topUpIdentityFromAddressesWithWaitResult(
        managerId,
        walletId,
        identityId,
        inputs,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * Tops the identity up by exactly `amountCredits` from the Platform addresses
 * of `accountIndex`, and returns its new balance. The identity may be anyone's:
 * Rust fetches it from Platform and never adds it to the wallet. Rust chooses
 * the inputs among the account's P2PKH and post-quantum addresses, pays the
 * fee on top, and refuses an account that cannot fund the top-up before
 * anything is signed. As for {@link registerIdentityFromAddresses}, the
 * manager must be opened with `storesPostQuantumAddresses: true` to spend from
 * post-quantum addresses, and what it says of the mnemonic and of the new
 * balances holds here. A `maybeSent` failure may still
 * execute: do not send the top-up again.
 *
 * iOS: `ManagedPlatformWallet.topUpIdentityFromAccountAddresses(identityId:accountIndex:amountCredits:feeReserveCredits:signer:)`.
 * Android: `identityCredits.topUpIdentityFromAccountAddresses(walletHandle, identityId,
 * accountIndex, amountCredits, feeReserveCredits)`.
 */
export function topUpIdentityFromAccountAddresses(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  args: TopUpIdentityFromAccountAddressesArgs,
): Promise<Credits> {
  return call(() => NativeDashSdkIdentities.topUpIdentityFromAccountAddresses(
      managerId,
      walletId,
      identityId,
      args,
    ));
}

/**
 * {@link topUpIdentityFromAccountAddresses}, returning the new balance with
 * the evidence of the write's waits (one step, `identity_top_up_from_addresses`).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.topUpIdentityFromAccountAddressesWithWaitResult`.
 * Android: `identityCredits.topUpIdentityFromAccountAddressesWithWaitResult`.
 */
export function topUpIdentityFromAccountAddressesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  args: TopUpIdentityFromAccountAddressesArgs,
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkIdentities.topUpIdentityFromAccountAddressesWithWaitResult(
        managerId,
        walletId,
        identityId,
        args,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * Tops the identity up from a new Core asset lock built from the wallet's
 * balance and returns its new balance.
 *
 * iOS: `ManagedPlatformWallet.topUpIdentityWithFunding(identityId:amountDuffs:accountIndex:)`.
 * Android: `identityCredits.topUpFromCore(walletHandle, identityId, amountDuffs,
 * accountIndex, mnemonicResolverHandle)`.
 */
export function topUpIdentityFromCore(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  args: TopUpIdentityFromCoreArgs,
): Promise<Credits> {
  return call(() => NativeDashSdkIdentities.topUpIdentityFromCore(
      managerId,
      walletId,
      identityId,
      args,
    ));
}

/**
 * {@link topUpIdentityFromCore}, returning the new balance with the evidence
 * of the write's waits (one step, `identity_top_up`).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.topUpIdentityWithFundingWithWaitResult`.
 * Android: `identityCredits.topUpFromCoreWithWaitResult`.
 */
export function topUpIdentityFromCoreWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  args: TopUpIdentityFromCoreArgs,
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkIdentities.topUpIdentityFromCoreWithWaitResult(
        managerId,
        walletId,
        identityId,
        args,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * Completes a top-up of `identityId` from a tracked asset lock whose top-up
 * did not reach Platform, and returns the new balance.
 *
 * iOS: `ManagedPlatformWallet.resumeTopUpWithAssetLock(identityId:outPointTxid:outPointVout:)`.
 * Android: the lock of that outpoint in `trackedIdentityRecoveryAssetLocks(walletId)`
 * (a `bridge` error when there is none), then
 * `identityCredits.resumeTopUpWithExistingAssetLock(walletHandle, identityId, lock, mnemonicResolverHandle)`.
 */
export function resumeTopUpWithAssetLock(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  outPoint: OutPoint,
): Promise<Credits> {
  return call(() => NativeDashSdkIdentities.resumeTopUpWithAssetLock(
      managerId,
      walletId,
      identityId,
      outPoint,
    ));
}

/**
 * {@link resumeTopUpWithAssetLock}, returning the new balance with the
 * evidence of the write's waits (one step, `identity_top_up`, `waited`). A
 * top-up is never taken over from an earlier attempt: a lock that was already
 * used is refused (`AssetLockAlreadyConsumed`), as by the plain form.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.resumeTopUpWithAssetLockWithWaitResult`.
 * Android: `identityCredits.resumeTopUpWithExistingAssetLockWithWaitResult`,
 * after the same lookup of the lock.
 */
export function resumeTopUpWithAssetLockWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  outPoint: OutPoint,
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkIdentities.resumeTopUpWithAssetLockWithWaitResult(
        managerId,
        walletId,
        identityId,
        outPoint,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * Completes a top-up from a tracked asset lock into the identity the lock
 * records, and returns that identity and its new balance.
 *
 * iOS: `ManagedPlatformWallet.resumeTopUpToRecordedRecipient(outPointTxid:outPointVout:)`.
 * Android: the lock of that outpoint in `trackedIdentityRecoveryAssetLocks(walletId)`
 * (a `bridge` error when there is none), then
 * `identityCredits.resumeTopUpToRecordedRecipient(walletHandle, lock, mnemonicResolverHandle)`.
 */
export function resumeTopUpToRecordedRecipient(
  managerId: ManagerId,
  walletId: WalletId,
  outPoint: OutPoint,
): Promise<IdentityTopUpResult> {
  return call(() => NativeDashSdkIdentities.resumeTopUpToRecordedRecipient(
      managerId,
      walletId,
      outPoint,
    ));
}

/**
 * {@link resumeTopUpToRecordedRecipient}, returning the identity paid and its
 * new balance with the evidence of the write's waits (one step,
 * `identity_top_up`, `waited`). As for {@link resumeTopUpWithAssetLockWithWaitResult},
 * a lock that was already used is refused, never taken over.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.resumeTopUpToRecordedRecipientWithWaitResult`.
 * Android: `identityCredits.resumeTopUpToRecordedRecipientWithWaitResult`,
 * after the same lookup of the lock.
 */
export function resumeTopUpToRecordedRecipientWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  outPoint: OutPoint,
): Promise<WalletWriteResult<IdentityTopUpResult>> {
  return call(
    () => NativeDashSdkIdentities.resumeTopUpToRecordedRecipientWithWaitResult(
        managerId,
        walletId,
        outPoint,
      ) as Promise<WalletWriteResult<IdentityTopUpResult>>,
  );
}

/**
 * Records the identity an unbound top-up lock pays, for a lock that records
 * none. Platform may already have used such a lock, which the wallet cannot
 * tell: pass `acknowledgeUnknownConsumption` only after telling the user so.
 *
 * iOS: `ManagedPlatformWallet.assignTopUpRecipient(outPointTxid:outPointVout:identityId:acknowledgeUnknownConsumption:)`.
 * Android: the lock of that outpoint in `trackedIdentityRecoveryAssetLocks(walletId)`
 * (a `bridge` error when there is none), then
 * `identityCredits.assignTopUpRecipient(walletHandle, lock, identityId, acknowledgeUnknownConsumption)`.
 */
export function assignTopUpRecipient(
  managerId: ManagerId,
  walletId: WalletId,
  args: AssignTopUpRecipientArgs,
): Promise<void> {
  return call(() => NativeDashSdkIdentities.assignTopUpRecipient(managerId, walletId, args));
}

/**
 * Transfers credits from one of the wallet's identities to any identity.
 *
 * iOS: `ManagedPlatformWallet.transferCredits(fromIdentityId:toIdentityId:amount:signer:)`.
 * Android: `identityCredits.transfer(walletHandle, fromIdentityId, toIdentityId, amount, signerHandle)`.
 */
export function transferCredits(
  managerId: ManagerId,
  walletId: WalletId,
  args: TransferCreditsArgs,
): Promise<void> {
  return call(() => NativeDashSdkIdentities.transferCredits(managerId, walletId, args));
}

/**
 * {@link transferCredits}, resolving with the evidence of the transfer's
 * waits (one step, `identity_credit_transfer`), or why the call handed out
 * none. Resolving at all means the transfer succeeded. The step is `absent`
 * with `provedByLaterRead` when the wait returned no verified result and a
 * proved block was then found holding this call's own transfer, with result
 * code 0. That is its only later-read reason: only such a block shows that a
 * transfer executed.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.transferCreditsWithWaitResult`. Android:
 * `identityCredits.transferWithWaitResult`.
 */
export function transferCreditsWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TransferCreditsArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkIdentities.transferCreditsWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Transfers credits from one of the wallet's identities to Platform
 * addresses of any type and returns the SDK's result (the identity's
 * remaining balance). Rust decodes each destination and refuses a malformed
 * or repeated one before anything is signed; the protocol decides which
 * address types may be credited (from protocol version 16 not P2PKH or P2SH).
 *
 * iOS: `ManagedPlatformWallet.transferCreditsToAddresses(fromIdentityId:destinations:signer:)`.
 * Android: `identityCredits.transferToDestinations(walletHandle, fromIdentityId, destinations, signerHandle)`.
 */
export function transferCreditsToAddresses(
  managerId: ManagerId,
  walletId: WalletId,
  fromIdentityId: IdentityId,
  destinations: AddressDestinationCredits[],
): Promise<Credits> {
  return call(() => NativeDashSdkIdentities.transferCreditsToAddresses(
      managerId,
      walletId,
      fromIdentityId,
      destinations,
    ));
}

/**
 * {@link transferCreditsToAddresses}, returning the identity's remaining
 * balance with the evidence of the write's waits (one step,
 * `identity_credit_transfer_to_addresses`). It is `waited`, or `absent` with
 * `provedByLaterRead` when the wait returned no verified result and a proved
 * block was then found holding this call's own transfer, with result code 0.
 * That is its only later-read reason: only such a block shows that a transfer
 * executed.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.transferCreditsToAddressesWithWaitResult(fromIdentityId:destinations:signer:)`.
 * Android: `identityCredits.transferToDestinationsWithWaitResult`.
 */
export function transferCreditsToAddressesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  fromIdentityId: IdentityId,
  destinations: AddressDestinationCredits[],
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkIdentities.transferCreditsToAddressesWithWaitResult(
        managerId,
        walletId,
        fromIdentityId,
        destinations,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * Withdraws credits from one of the wallet's identities to a Core address.
 *
 * iOS: `ManagedPlatformWallet.withdrawCredits(identityId:amount:toAddress:signer:)`.
 * Android: `identityCredits.withdraw(walletHandle, identityId, amount, toAddress, signerHandle)`.
 */
export function withdrawCredits(
  managerId: ManagerId,
  walletId: WalletId,
  args: WithdrawCreditsArgs,
): Promise<void> {
  return call(() => NativeDashSdkIdentities.withdrawCredits(managerId, walletId, args));
}

/**
 * {@link withdrawCredits}, resolving with the evidence of the withdrawal's
 * waits (one step, `identity_credit_withdrawal`), or why the call handed out
 * none. Resolving at all means the withdrawal succeeded. When the wait
 * returned no verified result, the step is `absent` with what proved reads
 * then showed: `provedByLaterRead` where a proved block holds this call's own
 * withdrawal, with result code 0, and `effectProvedByLaterRead` where the
 * nonce it signed is used and Platform stores a withdrawal document with its
 * amount and script, which another withdrawal signed with the same nonce and
 * the same terms would leave as well.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.withdrawCreditsWithWaitResult`. Android:
 * `identityCredits.withdrawWithWaitResult`.
 */
export function withdrawCreditsWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: WithdrawCreditsArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkIdentities.withdrawCreditsWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * The identity's withdrawals, read from Platform with proof.
 *
 * iOS: `ManagedPlatformWallet.identityWithdrawals(identityId:)`. Android:
 * `ManagedPlatformWallet.identityWithdrawals(identityId)`.
 */
export function identityWithdrawals(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<IdentityWithdrawal[]> {
  return call(() => NativeDashSdkIdentities.identityWithdrawals(
      managerId,
      walletId,
      identityId,
    ));
}

// ---------------------------------------------------------------------------
// Keys
// ---------------------------------------------------------------------------

/**
 * Whether the wallet's identity `identityId` has yet to add a classical
 * DashPay key: an enabled secp256k1 key it can send a `contactRequest` or a
 * `privateContactRequest` with, or one such a request can be encrypted to.
 * Rust answers on the identity as the network holds it, the same at every
 * protocol version. An identity created at protocol version 16 lacks both,
 * so it can neither send nor receive such a request until it adds them
 * ({@link prepareClassicalDashPayKeys}). Reads no seed and sends nothing.
 *
 * iOS: `ManagedPlatformWallet.identityNeedsClassicalDashPayKeys(identityId:)`.
 * Android: `identityRegistration.identityNeedsClassicalDashPayKeys(walletHandle, identityId)`.
 */
export function identityNeedsClassicalDashPayKeys(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<boolean> {
  return call(() => NativeDashSdkIdentities.identityNeedsClassicalDashPayKeys(
      managerId,
      walletId,
      identityId,
    ));
}

/**
 * Derives the classical DashPay keys the wallet's identity `identityId`
 * lacks, stores each private key where the SDK's signer finds it, and returns
 * their rows in key id order: the secp256k1 ENCRYPTION key, the DECRYPTION
 * key, or both. Rust decides which are missing, their key ids and their bounds
 * to DashPay's `contactRequest`. The private keys never cross the bridge.
 * Nothing is sent: pass the rows to {@link updateIdentity} as `addPublicKeys`
 * unchanged, without `externalKeyIds`.
 *
 * `[]` means the identity needs none: do not call {@link updateIdentity} then.
 *
 * An identity that also lacks its keys for key exchanges, such as one created
 * before protocol version 16, is given the same key ids by this call and by
 * {@link prepareKeyExchangeKeys} until one update has landed: add one kind,
 * then prepare the other.
 *
 * Rejects with `domain` `wallet` and `code` 119 where Platform, at the
 * protocol version the network runs, would refuse the keys in an identity
 * update; no key was derived or stored then. A key stored before another
 * failure stays stored on both platforms; calling again stores the same key
 * over it.
 *
 * iOS: `ManagedPlatformWallet.prePersistClassicalDashPayKeys(identityId:)`,
 * which stores the keys in the Keychain itself. Android:
 * `identityRegistration.classicalDashPayKeys(walletHandle, mnemonicResolverHandle, identityId)`,
 * then
 * `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId, forIdentityId)`
 * for each key, as the Kotlin SDK asks its caller to, then
 * `ClassicalDashPayKeySet.close()`, which zeroes the private keys.
 */
export function prepareClassicalDashPayKeys(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<IdentityKey[]> {
  return call(
    () => NativeDashSdkIdentities.prepareClassicalDashPayKeys(
        managerId,
        walletId,
        identityId,
      ) as Promise<IdentityKey[]>,
  );
}

/**
 * Whether the wallet's identity `identityId` has yet to add a key for key
 * exchanges (protocol version 16): an enabled key an exchange can be written
 * to, or one that signs the exchanges it writes. Rust answers on the identity
 * as the network holds it, and `false` on a network below protocol version 16,
 * which has no key exchanges. An identity created at version 16 has both keys;
 * one created earlier takes part in no key exchange, so it receives no contact
 * request through one, until it adds them ({@link prepareKeyExchangeKeys}).
 * Reads no seed and sends nothing.
 *
 * iOS: `ManagedPlatformWallet.identityNeedsKeyExchangeKeys(identityId:)`.
 * Android: `identityRegistration.identityNeedsKeyExchangeKeys(walletHandle, identityId)`.
 */
export function identityNeedsKeyExchangeKeys(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<boolean> {
  return call(() => NativeDashSdkIdentities.identityNeedsKeyExchangeKeys(
      managerId,
      walletId,
      identityId,
    ));
}

/**
 * Derives the keys the wallet's identity `identityId` lacks for key exchanges,
 * stores each private key where the SDK's signer finds it, and returns their
 * rows in key id order: the `ML_KEM_768_ECDH_P384` DECRYPTION key an exchange
 * is written to, the `ECDSA_P384` AUTHENTICATION key that signs the exchanges
 * the identity writes, or both. Read a row's `keyType` and `purpose` for its
 * role, not its position. Rust decides which are missing, their key ids and
 * their bounds to the key exchange contract's `keyExchange`. The private keys
 * never cross the bridge. Nothing is sent: pass the rows to
 * {@link updateIdentity} as `addPublicKeys` unchanged, without
 * `externalKeyIds`.
 *
 * `[]` means the identity needs none: do not call {@link updateIdentity} then.
 *
 * An identity that also lacks its classical DashPay keys is given the same key
 * ids by this call and by {@link prepareClassicalDashPayKeys} until one update
 * has landed: add one kind, then prepare the other. An update that adds keys
 * whose ids the identity holds by then, because the other kind or another
 * device took them, rejects before signing with `domain` `wallet`, `code` 106
 * and `delivery` `notSent`: prepare the keys again. If an update fails, prepare
 * again too: only what is still missing is given.
 *
 * A key stored before a failure stays stored on both platforms; calling again
 * stores the same key over it.
 *
 * iOS: `ManagedPlatformWallet.prePersistKeyExchangeKeys(identityId:)`, which
 * stores the keys in the Keychain itself. Android:
 * `identityRegistration.keyExchangeKeys(walletHandle, mnemonicResolverHandle, identityId)`,
 * then
 * `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId, forIdentityId)`
 * for each key, as the Kotlin SDK asks its caller to, then
 * `KeyExchangeKeySet.close()`, which zeroes the private keys.
 */
export function prepareKeyExchangeKeys(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<IdentityKey[]> {
  return call(
    () => NativeDashSdkIdentities.prepareKeyExchangeKeys(
        managerId,
        walletId,
        identityId,
      ) as Promise<IdentityKey[]>,
  );
}

/**
 * Adds keys to the identity and disables keys of it in one identity update,
 * signed by its MASTER key.
 *
 * An added key of a type that signs, such as `ECDSA_SECP256K1`, signs the
 * update too, to prove who holds it. Its private key must already be stored
 * ({@link deriveAndStoreIdentityKey}, {@link prepareClassicalDashPayKeys},
 * {@link prepareKeyExchangeKeys}), also when `externalKeyIds` names it. A key
 * of a hash type, such as the `ECDSA_HASH160` login key of a browser, or of an
 * encryption type proves nothing: the wallet needs its private key only to use
 * the key later.
 *
 * iOS: `ManagedPlatformWallet.updateIdentity(identityId:addPublicKeys:externalKeyIds:disablePublicKeyIds:signer:)`.
 * Android: `identityUpdates.update(walletHandle, identityId, addPublicKeys,
 * disablePublicKeyIds, signerHandle, externalKeyIds)`.
 */
export function updateIdentity(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  args: UpdateIdentityArgs,
): Promise<void> {
  return call(() => NativeDashSdkIdentities.updateIdentity(
      managerId,
      walletId,
      identityId,
      args,
    ));
}

/**
 * {@link updateIdentity}, resolving with the evidence of the update's wait
 * (one step, `identity_update`, always `waited`), or why the call handed out
 * none. Resolving at all means the update succeeded.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.updateIdentityWithWaitResult`. Android:
 * `identityUpdates.updateWithWaitResult`.
 */
export function updateIdentityWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  args: UpdateIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkIdentities.updateIdentityWithWaitResult(
        managerId,
        walletId,
        identityId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * The key limits update Rust would make: the key's budget raised by
 * `addBudget` and its expiry set to `expiresAt`, and the key that would sign.
 * Show it, then send it unchanged with {@link updateIdentityKeyLimitsAsReviewed}.
 *
 * iOS: `ManagedPlatformWallet.previewIdentityKeyLimitsUpdate(identityId:keyId:addBudget:expiresAt:signer:)`.
 * Android: `identityUpdates.previewKeyLimitsUpdate(walletHandle, identityId, keyId, addBudget, expiresAt)`.
 */
export function previewIdentityKeyLimitsUpdate(
  managerId: ManagerId,
  walletId: WalletId,
  args: PreviewKeyLimitsUpdateArgs,
): Promise<KeyLimitsUpdatePreview> {
  return call(() => NativeDashSdkIdentities.previewIdentityKeyLimitsUpdate(
      managerId,
      walletId,
      args,
    ));
}

/**
 * Sends the key limits update the user reviewed, exactly as previewed.
 *
 * iOS: `ManagedPlatformWallet.updateIdentityKeyLimits(asReviewed:signer:)`.
 * Android: `identityUpdates.updateKeyLimitsAsReviewed(walletHandle, reviewed)`.
 */
export function updateIdentityKeyLimitsAsReviewed(
  managerId: ManagerId,
  walletId: WalletId,
  preview: KeyLimitsUpdatePreview,
): Promise<void> {
  return call(() => NativeDashSdkIdentities.updateIdentityKeyLimitsAsReviewed(
      managerId,
      walletId,
      preview,
    ));
}

/**
 * {@link updateIdentityKeyLimitsAsReviewed}, resolving with the evidence of
 * the update's wait (one step, `identity_key_limits_update`, always
 * `waited`), or why the call handed out none. Resolving at all means the
 * update succeeded. The direct key limits update of the SDKs has no such
 * form here: the Kotlin SDK has no twin of it yet.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.updateIdentityKeyLimitsWithWaitResult(asReviewed:signer:)`.
 * Android: `identityUpdates.updateKeyLimitsAsReviewedWithWaitResult`.
 */
export function updateIdentityKeyLimitsAsReviewedWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  preview: KeyLimitsUpdatePreview,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkIdentities.updateIdentityKeyLimitsAsReviewedWithWaitResult(
        managerId,
        walletId,
        preview,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * What is left of the budgets of `keyIds`, read from Platform, one entry per
 * key the node answered for, in key id order. `identityId` is Base58.
 *
 * iOS: `SDK.fetchKeysRemainingBudgets(identityId:keyIds:)`. Android:
 * `Sdk.identities.fetchKeysRemainingBudgets(identityId, keyIds)`.
 */
export function fetchKeysRemainingBudgets(
  managerId: ManagerId,
  identityId: string,
  keyIds: number[],
): Promise<KeyRemainingBudget[]> {
  return call(() => NativeDashSdkIdentities.fetchKeysRemainingBudgets(
      managerId,
      identityId,
      keyIds,
    ));
}

/**
 * Whether the device holds what it needs to sign with the identity key
 * whose data is `publicKey`, as each SDK answers it. A preflight only:
 * nothing is signed, and no private key is returned to JavaScript. What
 * `true` proves differs by platform.
 *
 * iOS: `KeychainSigner(modelContainer:network:).canSign(identityPublicKey:)`,
 * the signer's own check (a private key the key's stored row names, one
 * stored under the key's public key, or the key's derivation path and its
 * wallet's mnemonic). To decide, it may read the private key's Keychain
 * item inside the Swift SDK (when the key's stored rows do not settle the
 * answer, for example before the key has a row).
 * Android: `WalletStorage.hasPrivateKey(publicKeyHex)`, which only checks
 * that an entry is stored under the public key: `true` does not prove that
 * the entry decrypts or that the key signs.
 */
export function hasIdentityPrivateKey(
  managerId: ManagerId,
  publicKey: Hex,
): Promise<boolean> {
  return call(() => NativeDashSdkIdentities.hasIdentityPrivateKey(managerId, publicKey));
}

/**
 * The stored private key of the key with this public key data, as hex, or
 * `null` when none is stored. Android only, as in KotlinExampleApp's key
 * detail. **The result is a private key**: the host shows it only behind its
 * own authentication (KotlinExampleApp asks for biometrics first), and never
 * logs it.
 *
 * Android: `WalletStorage.retrievePrivateKey(publicKeyHex)`; under the
 * `authGated` policy it fails without a recent device authentication. iOS:
 * not available, as SwiftExampleApp reveals no identity private key: once the
 * argument has been read, the call rejects with a `bridge` error.
 */
export function revealIdentityPrivateKey(
  managerId: ManagerId,
  publicKey: Hex,
): Promise<Hex | null> {
  return call(() => NativeDashSdkIdentities.revealIdentityPrivateKey(managerId, publicKey));
}

// ---------------------------------------------------------------------------
// Identity queries (Base58 ids, the form the SDKs' queries take)
//
// A raw result is the SDK's JSON as text, never parsed natively (parsing
// turns 64-bit numbers into doubles): on iOS the Swift SDK's parsed object
// written back as JSON with sorted keys, on Android the Kotlin SDK's text
// unchanged. Parse it with a parser that keeps 64-bit numbers exact if they
// matter.
// ---------------------------------------------------------------------------

/**
 * The identity's public keys, as the SDK's JSON text (an object keyed by key
 * id); `{}` on both platforms when Platform has no such identity.
 *
 * iOS: `SDK.identityGetKeys(identityId:)`. Android: `Sdk.identities.fetchPublicKeys(identityId)`.
 */
export function getIdentityKeys(
  managerId: ManagerId,
  identityId: string,
): Promise<string | null> {
  return call(() => NativeDashSdkIdentities.getIdentityKeys(managerId, identityId));
}

/**
 * The keys Platform names for each identity, the contract (or one of its
 * document types) and each purpose, as the SDK's JSON text (an object keyed
 * by identity id).
 *
 * iOS: `SDK.identityGetContractKeys(identityIds:contractId:documentType:purposes:)`,
 * the purposes as decimal strings. Android:
 * `Sdk.identities.fetchContractKeys(identityIds, contractId, purposes, documentType)`.
 */
export function getIdentitiesContractKeys(
  managerId: ManagerId,
  args: IdentitiesContractKeysArgs,
): Promise<string> {
  return call(() => NativeDashSdkIdentities.getIdentitiesContractKeys(managerId, args));
}

/**
 * The identity's nonce. `null` on Android when Platform has no such identity
 * (iOS rejects with the SDK's not-found error).
 *
 * iOS: `SDK.identityGetNonce(identityId:)`. Android: `Sdk.identities.fetchNonce(identityId)`.
 */
export function getIdentityNonce(
  managerId: ManagerId,
  identityId: string,
): Promise<UInt64String | null> {
  return call(() => NativeDashSdkIdentities.getIdentityNonce(managerId, identityId));
}

/**
 * The identity's nonce for one contract. `null` on Android when Platform
 * holds none for the pair (iOS rejects with the SDK's not-found error).
 *
 * iOS: `SDK.identityGetContractNonce(identityId:contractId:)`. Android:
 * `Sdk.identities.fetchContractNonce(identityId, contractId)`.
 */
export function getIdentityContractNonce(
  managerId: ManagerId,
  identityId: string,
  contractId: string,
): Promise<UInt64String | null> {
  return call(() => NativeDashSdkIdentities.getIdentityContractNonce(
      managerId,
      identityId,
      contractId,
    ));
}

/**
 * The identity's balance. `null` on Android when Platform has no such
 * identity (iOS rejects with the SDK's not-found error).
 *
 * iOS: `SDK.identityGetBalance(identityId:)`. Android: `Sdk.identities.fetchBalance(identityId)`.
 */
export function getIdentityBalance(
  managerId: ManagerId,
  identityId: string,
): Promise<Credits | null> {
  return call(() => NativeDashSdkIdentities.getIdentityBalance(managerId, identityId));
}

/**
 * The balances of several identities, by 32-byte hex id, in the order asked.
 *
 * iOS: `SDK.identityGetBalances(identityIds:)` with each id in Base58 (the
 * only form its balance read takes), which reads each balance and leaves out
 * an identity whose read failed; each entry names the id in lowercase hex.
 * Android: `Sdk.identities.fetchBalances(identityIds)`, one entry per
 * identity, with a `null` balance for one not found.
 */
export function getIdentitiesBalances(
  managerId: ManagerId,
  identityIds: IdentityId[],
): Promise<IdentityBalanceEntry[]> {
  return call(() => NativeDashSdkIdentities.getIdentitiesBalances(managerId, identityIds));
}

/**
 * The identity's balance and revision, as the SDK's JSON text (an object).
 * `null` on Android when Platform has no such identity (iOS rejects with the
 * SDK's not-found error).
 *
 * iOS: `SDK.identityGetBalanceAndRevision(identityId:)`. Android:
 * `Sdk.identities.fetchBalanceAndRevision(identityId)`.
 */
export function getIdentityBalanceAndRevision(
  managerId: ManagerId,
  identityId: string,
): Promise<string | null> {
  return call(() => NativeDashSdkIdentities.getIdentityBalanceAndRevision(managerId, identityId));
}

/**
 * The identity that holds the unique public key hash (20 bytes, hex), as the
 * SDK's JSON text (an object). `null` on Android when none does.
 *
 * iOS: `SDK.identityGetByPublicKeyHash(publicKeyHash:)`. Android:
 * `Sdk.identities.fetchByPublicKeyHash(hashHex)`.
 */
export function getIdentityByPublicKeyHash(
  managerId: ManagerId,
  publicKeyHash: Hex,
): Promise<string | null> {
  return call(() => NativeDashSdkIdentities.getIdentityByPublicKeyHash(managerId, publicKeyHash));
}

/**
 * The identities sharing a non-unique public key hash (20 bytes, hex), as the
 * SDK's JSON text (an array), one page after `startAfter` (a Base58 identity
 * id; `null` for the first page). `null` on Android when the Kotlin SDK
 * returns no result.
 *
 * iOS: `SDK.identityGetByNonUniquePublicKeyHash(publicKeyHash:startAfter:)`.
 * Android: `Sdk.identities.fetchByNonUniquePublicKeyHash(hashHex, startAfter)`.
 */
export function getIdentitiesByNonUniquePublicKeyHash(
  managerId: ManagerId,
  publicKeyHash: Hex,
  startAfter: string | null,
): Promise<string | null> {
  return call(() => NativeDashSdkIdentities.getIdentitiesByNonUniquePublicKeyHash(
      managerId,
      publicKeyHash,
      startAfter,
    ));
}
