/**
 * Wallets: mnemonics, wallets, accounts, balances, transactions and Core
 * payments (the Wallets tab of the reference apps). The wallet calls that
 * came first (`createWallet`, `loadWallets`, `deleteWallet`, ...) stay in
 * `core.ts`.
 *
 * This area's calls go here, over the native module `DashSdkWallet`
 * (`NativeDashSdkWallet.ts`), with its public types; `index.ts` re-exports
 * this file. See "Package layout" in the README for the checklist of a new
 * call.
 */
import NativeDashSdkWallet from './NativeDashSdkWallet';
import { call } from './internal/call';
import type {
  Hex,
  IdentityId,
  ManagerId,
  Network,
  PaymentDelivery,
  PendingOperation,
  Txid,
  UInt64String,
  WalletId,
} from './types';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * The wallet metadata the SDKs keep beside a wallet's mnemonic, so a wallet
 * recovered after a reinstall gets its name, networks and birth height back:
 * in the Keychain on iOS (`WalletKeychainMetadata`), in the Kotlin SDK's
 * wallet storage on Android (`WalletMetadata`).
 */
export interface WalletKeychainMetadata {
  /** The name the user gave the wallet. */
  name: string | null;
  /** A free-form description (`walletDescription` in Swift). */
  description: string | null;
  /** The networks the wallet was enabled on, as the SDK writes them (`mainnet`, `testnet`, `devnet`, `regtest`). */
  networks: string[] | null;
  /** The chain height the wallet was created at. */
  birthHeight: number | null;
}

/** What {@link setWalletKeychainMetadata} writes; an omitted or `null` field is written as absent. */
export interface WalletKeychainMetadataInput {
  name?: string | null;
  description?: string | null;
  networks?: string[] | null;
  birthHeight?: number | null;
}

/**
 * One stored wallet row: SwiftData `PersistentWallet` on iOS, Room
 * `WalletEntity` on Android. Fields are copied as stored.
 */
export interface StoredWallet {
  walletId: WalletId;
  /** The id of the group of wallets made from one mnemonic on several networks; `null` when the row has none. */
  walletGroupId: Hex | null;
  /** The SDKs' raw network number as stored (0 mainnet, 1 testnet, 2 devnet, 3 regtest); `null` for an old row without one. */
  networkRaw: number | null;
  name: string | null;
  description: string | null;
  birthHeight: number;
  syncedHeight: number;
  /** When the wallet last synced, in Unix seconds. */
  lastSynced: UInt64String;
  isImported: boolean;
  createdAtMs: UInt64String;
  lastUpdatedMs: UInt64String;
}

/** The fields that tell one account of a wallet from another. */
export interface StoredAccountKey {
  /** The SDKs' account type tag (`AccountTypeTagFFI`: 0 standard, 1 CoinJoin, ... 14 Platform payment, 15 and 16 identity authentication). */
  accountType: number;
  accountIndex: number;
  /** For a standard account: 0 BIP44, 1 BIP32. */
  standardTag: number;
  /** For an identity top-up account: its registration index. */
  registrationIndex: number;
  /** For a Platform payment account: its key class. */
  keyClass: number;
  /** For a DashPay account: the user's identity id; `null` for every other account. */
  userIdentityId: IdentityId | null;
  /** For a DashPay account: the contact's identity id; `null` for every other account. */
  friendIdentityId: IdentityId | null;
}

/** One stored account row: `PersistentAccount` on iOS, `AccountEntity` on Android. */
export interface StoredAccount extends StoredAccountKey {
  accountTypeName: string;
  /**
   * This wallet's confirmed balance in the account, in duffs, as the SDK
   * stored it after the wallet's last round that brought a transaction or a
   * block. `"0"` for an account that holds none of the wallet's own coins.
   * The live value is `accountBalances`.
   */
  balanceConfirmed: UInt64String;
  /** This wallet's unconfirmed balance in the account, stored with `balanceConfirmed`. */
  balanceUnconfirmed: UInt64String;
  /** Highest used external (receive) address index; -1 when none. */
  externalHighestUsed: number;
  /** Highest used internal (change) address index; -1 when none. */
  internalHighestUsed: number;
  /** The account's encoded extended public key as stored; `null` when the row has none. See {@link accountExtendedPublicKey}. */
  extendedPublicKeyBytes: Hex | null;
  createdAtMs: UInt64String;
  lastUpdatedMs: UInt64String;
}

/** One stored Core address row: `PersistentCoreAddress` on iOS, `CoreAddressEntity` on Android. */
export interface StoredCoreAddress {
  address: string;
  /** The account the address belongs to. */
  account: StoredAccountKey;
  /** The address's public key; `null` when the row stores none. */
  publicKey: Hex | null;
  /** The curve of `publicKey` (0 ECDSA, 1 BLS, 2 EdDSA); `null` on Android, whose rows have no such field. */
  keyType: number | null;
  /** The address pool: 0 external (receive), 1 internal (change), 2 and 3 a single pool (plain and hardened). */
  poolTypeTag: number;
  addressIndex: number;
  derivationPath: string;
  isUsed: boolean;
  firstSeenHeight: number;
  lastSeenHeight: number;
  balance: UInt64String;
  createdAtMs: UInt64String;
  lastUpdatedMs: UInt64String;
}

/**
 * One stored transaction output: `PersistentTxo` on iOS, `TxoEntity` on
 * Android. Its txids are in display order (see {@link Txid}), as block
 * explorers show them; the SDKs store them reversed.
 */
export interface StoredTxo {
  /** `<txid>:<vout>`, the txid in display order: the row's stored 36-byte outpoint. */
  outPointHex: string;
  /** The txid of the transaction that created the output; `null` on Android when the row has none. */
  txid: Txid | null;
  vout: number;
  amount: UInt64String;
  address: string;
  height: number;
  isCoinbase: boolean;
  isConfirmed: boolean;
  isInstantLocked: boolean;
  isLocked: boolean;
  isSpent: boolean;
  /** The txid of the transaction that spent the output; `null` while unspent or unknown. */
  spendingTxid: Txid | null;
  createdAtMs: UInt64String;
  lastUpdatedMs: UInt64String;
}

/**
 * One stored transaction as one wallet sees it: the `WalletTransaction` of
 * either SDK, the row every wallet shares (`PersistentTransaction` on iOS,
 * `TransactionEntity` on Android) with that wallet's own accounting
 * (`PersistentTransactionAccounting`, `TransactionAccountingEntity`). `txid`
 * and `blockHash` are in display order (see {@link Txid}), as block explorers
 * show them; the SDKs store them reversed.
 *
 * A payment between two wallets of one manager is Outgoing for the payer and
 * Incoming for the payee.
 */
export interface StoredTransaction {
  txid: Txid;
  /** The consensus-serialized transaction. */
  transactionData: Hex;
  /** 0 mempool, 1 InstantSend, 2 in block, 3 chain locked. */
  context: number;
  blockHeight: number;
  blockHash: Hex | null;
  blockTimestamp: number;
  /** The position in its block; `null` when the row has none. */
  blockPosition: number | null;
  /**
   * For this wallet: 0 incoming, 1 outgoing, 2 internal, 3 CoinJoin. `null`
   * while the SDK has not yet worked out this wallet's side of the
   * transaction (it is filled in later, never guessed).
   */
  direction: number | null;
  transactionType: string;
  /** The special transaction kind tag; 255 when not yet known. */
  transactionTypeKind: number;
  /**
   * This wallet's net change in duffs: a signed decimal string, negative for
   * an outgoing payment. `null` when not yet known, as for `direction`; a
   * known zero is `"0"`.
   */
  netAmount: string | null;
  /**
   * The fee in duffs, known only to a wallet that funded every input; `null`
   * for a payment received, one another wallet co-funded, or one not yet
   * worked out.
   */
  fee: UInt64String | null;
  label: string;
  firstSeen: UInt64String;
  createdAtMs: UInt64String;
  lastUpdatedMs: UInt64String;
}

/** One stored public key of an identity the wallet holds, as the key-health check reads it. */
export interface WalletIdentityKey {
  identityId: IdentityId;
  /** The identity's registration index in the wallet. */
  identityIndex: number;
  keyId: number;
  /** As stored (the SDKs store the number as text). */
  purpose: string;
  securityLevel: string;
  keyType: string;
  publicKeyData: Hex;
  readOnly: boolean;
  disabledAt: UInt64String | null;
  /** Whether the row names a stored private key. */
  hasPrivateKeyIdentifier: boolean;
}

/** One account's balance from the wallet manager's memory (`AccountBalance` in Swift). */
export interface AccountBalance {
  typeTag: number;
  standardTag: number;
  index: number;
  registrationIndex: number;
  keyClass: number;
  /** All zero when the account has none. */
  userIdentityId: Hex;
  /** All zero when the account has none. */
  friendIdentityId: Hex;
  confirmed: UInt64String;
  unconfirmed: UInt64String;
  immature: UInt64String;
  locked: UInt64String;
  keysUsed: number;
  keysTotal: number;
}

/**
 * The wallet's Core balance in duffs, from memory. `confirmed` is what the
 * Swift SDK calls `spendable`; both SDKs read the same Rust value, which
 * counts the wallet's own unconfirmed change, so it is not what a payment
 * can spend now.
 */
export interface WalletBalance {
  confirmed: UInt64String;
  unconfirmed: UInt64String;
  immature: UInt64String;
  locked: UInt64String;
}

/** `DashPayUnlockStatus` of both SDKs. */
export interface WalletUnlockStatus {
  /**
   * Deferred operations waiting for an unlock: payment accounts of contacts to
   * build, up to two for one contact, and requests made with a contact code to
   * check. Not a number of contacts. Contact details to decrypt are not counted.
   */
  pendingAccountBuilds: number;
  /** The stored seed does not bind to this wallet: signing that needs it stays disabled. */
  seedMismatch: boolean;
  /** A drain of deferred contact crypto is running. */
  draining: boolean;
}

/** A Core address's private key. A secret: never log it. */
export interface CoreAddressPrivateKey {
  /** The 32-byte secret as hex. */
  hex: string;
  /** The compressed, network-aware WIF. */
  wif: string;
}

/** The provider key families of `ManagedPlatformWallet.ProviderKeyKind` (Swift). */
export type ProviderKeyKind = 'operatorBLS' | 'platformNodeEdDSA' | 'votingECDSA' | 'ownerECDSA';

/** The arguments of {@link providerKey}. */
export interface ProviderKeyArgs {
  kind: ProviderKeyKind;
  index: number;
  /** Also return the private key. */
  includePrivate: boolean;
}

/** One provider key (`ProviderDerivedKey` in Swift). The private fields are secrets. */
export interface ProviderKey {
  index: number;
  publicKey: Hex;
  /** The BLS legacy serialization; `null` for other families. */
  legacyPublicKey: Hex | null;
  /** The platform node id; `null` for other families. */
  nodeId: Hex | null;
  /** Present only when asked for. */
  privateKey: Hex | null;
  /** The P2PKH address, for the secp256k1 families. */
  address: string | null;
  /** Present only when asked for, for the secp256k1 families. */
  privateKeyWif: string | null;
}

/** The funding account types of a Core payment. */
export type CoreAccountType = 'bip44' | 'bip32' | 'coinJoin' | 'allSpendable';

/** One output of a Core payment. */
export interface CoreRecipient {
  address: string;
  /** Duffs. */
  amount: UInt64String;
}

/** The arguments of {@link sendCoreTransaction}. */
export interface SendCoreTransactionArgs {
  recipients: CoreRecipient[];
  /** Omitted: the SDK's default, `allSpendable` on both. */
  accountType?: CoreAccountType;
  /** Omitted: the SDK's default, 0. */
  accountIndex?: number;
}

/**
 * What the network said about a Core payment. On Android only `accepted`
 * occurs: the Kotlin SDK rejects the promise for a refused or unconfirmed
 * broadcast instead.
 */
export type CoreSendOutcome =
  | { kind: 'accepted'; txid: Txid }
  | {
      kind: 'rejected' | 'unknown';
      txid: Txid;
      reason: string;
      /** Rust's payment class of the result; `null` when it gave none. */
      delivery: PaymentDelivery | null;
      /** `null` when Rust gave no class. */
      retryable: boolean | null;
    };

/** The outcome of a testnet faucet request (`TestnetFaucetOutcome` in Swift). */
export type TestnetFaucetOutcome =
  | { kind: 'sent'; txid: Txid; amount: number }
  | { kind: 'rateLimited'; message: string }
  | { kind: 'failed'; reason: string };

/**
 * Where a manager keeps its pending operations.
 *
 * - `inMemory`: a restart forgets them.
 * - `file`: in a file the wallet owns. No manager of this package asks for it.
 * - `database`: in the SDK's store on the device (Swift `modelContainer`,
 *   Kotlin `DATABASE`), so a restart finds them again. What `openManager` gives
 *   on both platforms.
 */
export type PendingOperationStoreStatus = 'inMemory' | 'file' | 'database';

/** The arguments of {@link abandonPendingOperation}. */
export interface AbandonPendingOperationArgs {
  /** `id` of the {@link PendingOperation}. */
  operationId: Hex;
  /** The user's acknowledgement that the operation may have executed, or may still; `false` is refused. */
  acknowledgePossibleExecution: boolean;
}

/** The arguments of {@link deriveIdentityKeyAtSlot}. */
export interface DeriveIdentityKeyAtSlotArgs {
  identityIndex: number;
  keyId: number;
  /** The key type number (0 ECDSA secp256k1, 2 ECDSA HASH160, ...); omitted: the SDK's default, 0. */
  keyType?: number;
  /** When given, Rust refuses a derived key whose data is not this. */
  expectedPublicKeyData?: Hex;
}

/** The public half of the Swift SDK's `ManagedPlatformWallet.DerivedIdentityKey`; the private key is not returned. */
export interface IdentityKeyAtSlot {
  keyType: number;
  identityIndex: number;
  keyIndex: number;
  derivationPath: string;
  publicKeyData: Hex;
  publicKeyHash: Hex;
}

// ---------------------------------------------------------------------------
// Mnemonics
// ---------------------------------------------------------------------------

/**
 * Generates a new English BIP-39 mnemonic of `wordCount` words. Both SDKs
 * take 12, 15, 18, 21 or 24 and refuse any other count; there is no default
 * here, as the SDKs' own defaults differ (24 on iOS, 12 on Android).
 *
 * The phrase is the wallet's secret. Show it only to the user who is backing
 * it up, behind the host's own authentication, and never log it or send it
 * anywhere. Pass it to {@link createWallet}, which keeps the SDK's encrypted
 * copy, and drop it from memory afterwards.
 *
 * iOS: `Mnemonic.generate(wordCount:)`. Android: `Mnemonic.generate(wordCount)`.
 */
export function generateMnemonic(wordCount: number): Promise<string> {
  return call(() => NativeDashSdkWallet.generateMnemonic(wordCount));
}

/**
 * Whether `phrase` is a valid BIP-39 mnemonic in any language the SDK
 * supports. The phrase is the wallet's secret: never log it.
 *
 * iOS: `Mnemonic.validate(_:)`. Android: `Mnemonic.validate(phrase)`.
 */
export function validateMnemonic(phrase: string): Promise<boolean> {
  return call(() => NativeDashSdkWallet.validateMnemonic(phrase));
}

// ---------------------------------------------------------------------------
// Secure storage: mnemonics and wallet metadata
// ---------------------------------------------------------------------------

/**
 * The wallet's stored mnemonic, for a seed backup or reveal screen only.
 *
 * The phrase is the wallet's secret. Call this only after the host has
 * authenticated the device owner (the reference apps ask for Face ID, Touch
 * ID or the device passcode first), show it only to that user, hide it again
 * when the screen goes away, and never log it or send it anywhere.
 *
 * When no mnemonic is stored for the wallet the platforms differ, as their
 * SDKs do: iOS rejects with a `keystore` error (the Swift SDK's
 * `WalletStorageError.mnemonicNotFound`), Android resolves `null`.
 *
 * A mnemonic the native module holds in memory for the wallet (a `hostHeld`
 * wallet, or after {@link unlockWalletWithMnemonic}) is returned as well,
 * before a stored one: it is the one the SDK reads. After {@link lockWallet}
 * a `hostHeld` wallet has none.
 *
 * iOS: `WalletStorage().retrieveMnemonic(for:)`.
 * Android: `WalletStorage.retrieveMnemonic(walletId)` of the manager's
 * storage, which may itself ask for authentication under the `authGated` key
 * policy.
 */
export function walletMnemonic(managerId: ManagerId, walletId: WalletId): Promise<string | null> {
  return call(() => NativeDashSdkWallet.walletMnemonic(managerId, walletId));
}

/**
 * The ids of every wallet whose mnemonic is stored on this device, loaded or
 * not. An id with a stored mnemonic but no stored wallet row (see
 * {@link storedWallets}) is an orphan the reference apps offer to recover
 * with {@link createWallet} or to delete with {@link deleteWalletMnemonic}.
 * A `hostHeld` wallet is not in the list: the list is of stored mnemonics
 * only, and nothing is stored for it.
 *
 * iOS: `WalletStorage().listWalletIdsWithMnemonic()`, 64-character lowercase
 * hex ids. Android: `WalletStorage.listWalletIdsWithMnemonic()`, the ids as
 * the storage's entry names hold them.
 */
export function walletIdsWithMnemonic(managerId: ManagerId): Promise<WalletId[]> {
  return call(() => NativeDashSdkWallet.walletIdsWithMnemonic(managerId));
}

/**
 * Deletes the wallet's stored mnemonic. Nothing else of the wallet is
 * removed; use {@link deleteWallet} for a loaded wallet. A wallet without its
 * mnemonic cannot sign. Deleting an absent mnemonic succeeds. A mnemonic the
 * native module holds in memory for the wallet is wiped too, as by
 * {@link lockWallet}.
 *
 * iOS: `WalletStorage().deleteMnemonic(for:)`. Android:
 * `WalletStorage.deleteMnemonic(walletId)`.
 */
export function deleteWalletMnemonic(managerId: ManagerId, walletId: WalletId): Promise<void> {
  return call(() => NativeDashSdkWallet.deleteWalletMnemonic(managerId, walletId));
}

/**
 * The wallet's stored metadata (name, description, networks, birth
 * height), or `null` when none is stored.
 *
 * iOS: `WalletStorage().metadata(for:)`. Android:
 * `WalletStorage.metadata(walletId)` of the manager's storage.
 */
export function walletKeychainMetadata(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<WalletKeychainMetadata | null> {
  return call(() => NativeDashSdkWallet.walletKeychainMetadata(managerId, walletId));
}

/**
 * Writes (replaces) the wallet's Keychain metadata. The Swift app writes it
 * when it creates, renames or adds a wallet to another network, so that an
 * orphan recovery restores the name and network. It does not rename the
 * stored wallet row ({@link storedWallets}).
 *
 * iOS: `WalletStorage().setMetadata(_:for:)`. Android:
 * `WalletStorage.setMetadata(metadata, walletId)` of the manager's storage.
 */
export function setWalletKeychainMetadata(
  managerId: ManagerId,
  walletId: WalletId,
  metadata: WalletKeychainMetadataInput,
): Promise<void> {
  return call(() => NativeDashSdkWallet.setWalletKeychainMetadata(managerId, walletId, metadata));
}

/**
 * Deletes the wallet's stored metadata. Deleting absent metadata succeeds.
 *
 * iOS: `WalletStorage().deleteMetadata(for:)`. Android:
 * `WalletStorage.deleteMetadata(walletId)` of the manager's storage.
 */
export function deleteWalletKeychainMetadata(managerId: ManagerId, walletId: WalletId): Promise<void> {
  return call(() => NativeDashSdkWallet.deleteWalletKeychainMetadata(managerId, walletId));
}

// ---------------------------------------------------------------------------
// Stored rows
// ---------------------------------------------------------------------------

/**
 * Every stored wallet row in the manager's store, of every network, in the
 * order the store returns them.
 *
 * iOS: the `PersistentWallet` rows of the manager's SwiftData container.
 * Android: `DashDatabase.walletDao().observeAll()`, its current value.
 */
export function storedWallets(managerId: ManagerId): Promise<StoredWallet[]> {
  return call(() => NativeDashSdkWallet.storedWallets(managerId));
}

/**
 * The wallet's stored account rows.
 *
 * iOS: the `PersistentAccount` rows whose wallet is `walletId`. Android:
 * `accountDao().observeByWallet(walletId)`, its current value.
 */
export function walletAccounts(managerId: ManagerId, walletId: WalletId): Promise<StoredAccount[]> {
  return call(() => NativeDashSdkWallet.walletAccounts(managerId, walletId));
}

/**
 * The stored Core address rows of every account of the wallet, account by
 * account in {@link walletAccounts} order, each with its account's key.
 *
 * iOS: each `PersistentAccount`'s `coreAddresses`. Android:
 * `coreAddressDao().observeByAccount(accountId)` of each account row, its
 * current value.
 */
export function walletCoreAddresses(managerId: ManagerId, walletId: WalletId): Promise<StoredCoreAddress[]> {
  return call(() => NativeDashSdkWallet.walletCoreAddresses(managerId, walletId));
}

/**
 * The wallet's stored transaction outputs, spent and unspent.
 *
 * iOS: the `PersistentTxo` rows whose `walletId` is `walletId`. Android:
 * `txoDao().observeByWallet(walletId)`, its current value.
 */
export function walletTxos(managerId: ManagerId, walletId: WalletId): Promise<StoredTxo[]> {
  return call(() => NativeDashSdkWallet.walletTxos(managerId, walletId));
}

/**
 * The stored transactions of the given txids as wallet `walletId` sees them
 * (see {@link StoredTransaction}), each txid in display order (see
 * {@link Txid}), as {@link StoredTxo} and {@link sendCoreTransaction} give
 * them. Each txid is read once, in no set order. A txid without a row is
 * left out; a value that is not 32 bytes of hex is refused as a `bridge`
 * error. The reference apps list a wallet's transactions this way: the txids
 * that created or spent its outputs.
 *
 * iOS: `WalletTransaction.history(for: walletId, from:)` of the
 * `PersistentTransaction` row of each txid. Android:
 * `transactionDao().getWalletTransactions(walletId, txids)`. Both leave out a
 * txid the wallet has no part in, and look the txids up in the wire order the
 * rows are keyed by.
 */
export function storedTransactions(
  managerId: ManagerId,
  walletId: WalletId,
  txids: Txid[],
): Promise<StoredTransaction[]> {
  return call(() => NativeDashSdkWallet.storedTransactions(managerId, walletId, txids));
}

/**
 * The stored public keys of every identity the wallet holds, identity by
 * identity, for the key-health check.
 *
 * iOS: each `PersistentIdentity` of the wallet and its `publicKeys`.
 * Android: `identityDao().observeByWallet(walletId)`, then
 * `publicKeyDao().getByIdentityId(base58 id)` of each.
 */
export function walletIdentityKeys(managerId: ManagerId, walletId: WalletId): Promise<WalletIdentityKey[]> {
  return call(() => NativeDashSdkWallet.walletIdentityKeys(managerId, walletId));
}

// ---------------------------------------------------------------------------
// Balances and unlock
// ---------------------------------------------------------------------------

/**
 * Every account's balance and key counts from the wallet manager's memory,
 * as SPV keeps them; no stored row is read. The reference apps use it for
 * the account list and for DashPay's "received from contacts" balance.
 *
 * iOS: `PlatformWalletManager.accountBalances(for:)`, which answers an empty
 * list for an unknown wallet or a failed read. Android:
 * `PlatformWalletManager.accountBalances(walletId)`, its JSON array.
 */
export function accountBalances(managerId: ManagerId, walletId: WalletId): Promise<AccountBalance[]> {
  return call(() => NativeDashSdkWallet.accountBalances(managerId, walletId));
}

/**
 * The wallet's Core balance from memory.
 *
 * iOS: `ManagedPlatformWallet.balance()`. Android:
 * `ManagedPlatformWallet.balance()`.
 */
export function walletBalance(managerId: ManagerId, walletId: WalletId): Promise<WalletBalance> {
  return call(() => NativeDashSdkWallet.walletBalance(managerId, walletId));
}

/**
 * Unlocks a restored wallet: verifies that the stored seed belongs to it,
 * then lets the SDK finish the DashPay work it deferred while the seed was
 * not verified (in the background). Resolves `false` for a wallet with no
 * stored mnemonic (nothing to unlock), `true` once the seed verified. A seed
 * that does not belong to the wallet rejects, and {@link walletUnlockStatus}
 * then reports `seedMismatch`.
 *
 * A mnemonic the native module holds in memory counts as the wallet's: a
 * `hostHeld` wallet resolves `false` until {@link unlockWalletWithMnemonic}
 * has handed its phrase over, and that call already does this unlock.
 *
 * iOS: `PlatformWalletManager.unlockWalletFromKeychain(_:)`. Android:
 * `PlatformWalletManager.unlockWalletFromKeystore(managed)`.
 */
export function unlockWallet(managerId: ManagerId, walletId: WalletId): Promise<boolean> {
  return call(() => NativeDashSdkWallet.unlockWallet(managerId, walletId));
}

/**
 * The wallet's unlock status, or `null` when the SDK has published none for
 * it. The reference apps show an unlock banner from it.
 *
 * iOS: `PlatformWalletManager.dashPayUnlockStatus[walletId]`. Android:
 * `PlatformWalletManager.dashPayUnlockStatus.value[walletIdHex]`.
 */
export function walletUnlockStatus(managerId: ManagerId, walletId: WalletId): Promise<WalletUnlockStatus | null> {
  return call(() => NativeDashSdkWallet.walletUnlockStatus(managerId, walletId));
}

// ---------------------------------------------------------------------------
// Keys
// ---------------------------------------------------------------------------

/**
 * An account's extended public key as an `xpub...` or `tpub...` string, from
 * {@link StoredAccount.extendedPublicKeyBytes}; `null` when the bytes do not
 * decode.
 *
 * iOS: `PlatformWalletManager.accountExtendedPubKeyString(bytes:)`. Android:
 * `AccountExtendedPublicKey.toText(bytes)`.
 */
export function accountExtendedPublicKey(extendedPublicKeyBytes: Hex): Promise<string | null> {
  return call(() => NativeDashSdkWallet.accountExtendedPublicKey(extendedPublicKeyBytes));
}

/**
 * Derives the wallet's provider (masternode) key of a family at an index.
 * With `includePrivate` the private key is returned too: a secret, for a
 * reveal the host gates behind authentication; never log it.
 *
 * iOS: `ManagedPlatformWallet.providerKeyAtIndex(kind:index:includePrivate:)`.
 * Android: `PlatformWalletManager.providerKeyAtIndex(walletId, kind, index, includePrivate)`.
 */
export function providerKey(managerId: ManagerId, walletId: WalletId, args: ProviderKeyArgs): Promise<ProviderKey> {
  return call(() => NativeDashSdkWallet.providerKey(managerId, walletId, args));
}

/**
 * The private key of one of the wallet's Core addresses. A secret: call it
 * only after the host has authenticated the device owner, show it only on a
 * reveal, and never log it.
 *
 * iOS: `ManagedPlatformWallet.coreAddressPrivateKey(address:)`. Android:
 * `PlatformWalletManager.coreAddressPrivateKey(walletId, address)`, whose
 * result the module clears once copied.
 */
export function coreAddressPrivateKey(
  managerId: ManagerId,
  walletId: WalletId,
  address: string,
): Promise<CoreAddressPrivateKey> {
  return call(() => NativeDashSdkWallet.coreAddressPrivateKey(managerId, walletId, address));
}

// ---------------------------------------------------------------------------
// Core payments
// ---------------------------------------------------------------------------

/**
 * Builds, signs and broadcasts one Core payment to one or more recipients,
 * funded from the wallet. The SDK selects and reserves the inputs, signs
 * with the stored mnemonic, and validates the addresses for the manager's
 * network.
 *
 * Both SDKs broadcast through the manager's SPV client, which this call does
 * not start: start it first (`startSpv` of the sync module) and let it sync,
 * or the SDK refuses the broadcast (and has no current outputs to fund the
 * payment from).
 *
 * iOS: `CoreTransactionBuilder(network:)`, `addOutput(address:amountDuffs:)`
 * per recipient, `finalizeAtomic(wallet:accountType:accountIndex:)`, then
 * `ManagedPlatformWallet.coreWallet().broadcastTransactionWithOutcome(_:)`,
 * whose outcome is returned: a refused (`rejected`) or unconfirmed
 * (`unknown`) broadcast resolves, it does not reject. Do not retry an
 * `unknown` one automatically: the network may have taken it.
 * Android: `ManagedPlatformWallet.sendToAddresses(recipients, network,
 * coreSignerHandle, accountType, accountIndex)`, which rejects for a refused
 * broadcast, so only `accepted` resolves.
 */
export function sendCoreTransaction(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendCoreTransactionArgs,
): Promise<CoreSendOutcome> {
  return call(
    () => NativeDashSdkWallet.sendCoreTransaction(managerId, walletId, args) as Promise<CoreSendOutcome>,
  );
}

/**
 * Whether `address` is a valid Core address on `network`.
 *
 * iOS: `Address.validate(_:network:)`. Android: `Address.validate(address, network)`.
 */
export function validateCoreAddress(address: string, network: Network): Promise<boolean> {
  return call(() => NativeDashSdkWallet.validateCoreAddress(address, network));
}

/**
 * Asks the public testnet faucet to send test Dash to `address`. A
 * development tool: it solves the faucet's proof-of-work captcha on the
 * device and never throws for a refusal, which comes back as `rateLimited`
 * or `failed`.
 *
 * iOS: `TestnetFaucet().requestCoreDash(address:)`. Android:
 * `TestnetFaucet().requestCoreDash(address)`.
 */
export function requestTestnetFaucet(address: string): Promise<TestnetFaucetOutcome> {
  return call(() => NativeDashSdkWallet.requestTestnetFaucet(address) as Promise<TestnetFaucetOutcome>);
}

// ---------------------------------------------------------------------------
// Pending operations
// ---------------------------------------------------------------------------

/**
 * The wallet's pending operations, oldest first: each write the wallet sent, or
 * possibly sent, without seeing its outcome (`isOpen`), and the ones it closed
 * in about the last 30 days, with their outcome.
 *
 * The wallet records these before it sends them: a transfer or a withdrawal of
 * an identity's credits, a top-up of an identity from Platform addresses, a
 * transfer, a withdrawal or a shield from Platform addresses, a shield from an
 * identity, and the registration of an identity paid by an asset lock. It then
 * looks for the outcome by itself, also after a restart, once the wallet is
 * loaded again ({@link loadWallets}). A shield that did not execute is closed
 * only while its shielded account is bound ({@link bindShielded}). While one is
 * open, the same operation and
 * any spend from what it holds reject with wallet code 101 and `delivery`
 * `notSent`; code 102, `notSent` too, says that the earlier one turned out to
 * have executed. A third refusal has no code of its own: with the general code
 * 99, which other errors have too, `notSent` and not `retryable`, its `message`
 * says that the earlier one **may** have executed and the wallet cannot tell
 * (its status here is then `unattributed`). `notSent` is about the new request
 * only. Code 102 and this third refusal are given once: the same call made again
 * is a new payment, so the user checks the balance first.
 *
 * So after such a write rejects with `delivery` `maybeSent`, read this instead
 * of sending it again, and read it again on a `pendingOperationResolved` event.
 * Other writes are not listed: spends from the shielded pool are in
 * `shieldedActivity`, held shielded transfers in `shieldedTransferHold`, batches
 * in `listPendingBatches`, and shields from an identity that a version of the
 * app from before this list sent in `shieldedIdentityDebitRecoveryRecords`.
 *
 * An operation the SDK has no case for is listed too, with `unknown` for its
 * `kind`, and keeps its other fields (see {@link PendingOperationKind} for how
 * Android and iOS differ).
 *
 * iOS: `PlatformWalletManager.pendingOperations(walletId:)`. Android:
 * `PlatformWalletManager.pendingOperations(walletId)`.
 */
export function pendingOperations(managerId: ManagerId, walletId: WalletId): Promise<PendingOperation[]> {
  return call(() => NativeDashSdkWallet.pendingOperations(managerId, walletId) as Promise<PendingOperation[]>);
}

/**
 * Where the manager keeps the pending operations of its wallets, which says
 * whether a restart finds them again.
 * iOS: `PlatformWalletManager.pendingOperationStoreStatus()`. Android:
 * `PlatformWalletManager.pendingOperationStoreStatus()`.
 */
export function pendingOperationStoreStatus(managerId: ManagerId): Promise<PendingOperationStoreStatus> {
  return call(
    () => NativeDashSdkWallet.pendingOperationStoreStatus(managerId) as Promise<PendingOperationStoreStatus>,
  );
}

/**
 * Gives up on a pending operation whose outcome is not known, on the user's
 * word: it is closed without an outcome, the wallet stops sending it and
 * looking for its outcome, and what it held is free again.
 *
 * **This is not a cancel.** The operation may already have executed, and it may
 * still execute later. Giving up does not make sending the same thing again
 * safe: both can execute, and the user then pays twice. Say so to the user
 * first, have them check the balance before they send again, and pass
 * `acknowledgePossibleExecution: true` only once they accepted it. Never call
 * this on the app's own account, to make a refused write go through.
 *
 * Wallet code 104 refuses it and leaves the operation as it was: without the
 * acknowledgement, for an operation whose `canAbandon` is `false` (it is being
 * signed, or it is closed), and when the wallet cannot write what giving up
 * leaves. That last case is a busy wallet, or a shield whose shielded account
 * is not bound: call {@link bindShielded} first, then give it up again. Given
 * up, a shield's entry in `shieldedActivity` reads as unknown. The `delivery`
 * of a rejection (`notSent`) is about this call: it does not say that the
 * operation was not sent.
 *
 * Read {@link pendingOperations} again afterwards, whatever it came to.
 *
 * iOS: `PlatformWalletManager.abandonPendingOperation(walletId:operationId:acknowledgingPossibleExecution:)`.
 * Android: `PlatformWalletManager.abandonPendingOperation(walletId, operationId, acknowledgingPossibleExecution)`.
 */
export function abandonPendingOperation(
  managerId: ManagerId,
  walletId: WalletId,
  args: AbandonPendingOperationArgs,
): Promise<void> {
  return call(() => NativeDashSdkWallet.abandonPendingOperation(managerId, walletId, args));
}

// ---------------------------------------------------------------------------
// Key health
// ---------------------------------------------------------------------------

/**
 * Derives an identity key of the wallet at its slot (identity index, key
 * id) and returns its public half: the check SwiftExampleApp's key-health
 * sheet makes to tell whether a stored key can be derived again. With
 * `expectedPublicKeyData`, Rust refuses a derived key whose data differs.
 * The private key the SDK derives is not returned.
 *
 * iOS: `ManagedPlatformWallet.deriveIdentityAuthKeyAtSlot(identityIndex:keyId:keyType:expectedPublicKeyData:network:)`
 * with the manager's network. Android:
 * `PlatformWalletManager.deriveIdentityAuthKeyAtSlot(walletId, identityIndex, keyId[, keyType], expectedPublicKeyData)`,
 * on the manager's network.
 */
export function deriveIdentityKeyAtSlot(
  managerId: ManagerId,
  walletId: WalletId,
  args: DeriveIdentityKeyAtSlotArgs,
): Promise<IdentityKeyAtSlot> {
  return call(() => NativeDashSdkWallet.deriveIdentityKeyAtSlot(managerId, walletId, args));
}

/**
 * Whether the stored private key of the identity key with this public key
 * data can be used on this device now. With `keyType`, it is checked as that
 * key type's private key (Android: only a refusal recorded for that key type
 * counts).
 *
 * iOS: `PlatformWalletManager.probeIdentityKeyRecoverability(publicKeyData:keyType:)`:
 * the Keychain item the signer reads for this data, checked by Rust as the
 * key's private key (without `keyType`, as the type its metadata records);
 * a Keychain that cannot be read (a locked device) rejects. Android:
 * `WalletStorage.probeIdentityKeyRecoverability(pubkeyHex[, keyType])`,
 * no prompt: a decrypt, or, while the authentication window is closed, a
 * match of the stored key fingerprint, so `true` there means recoverable and
 * signing can still need an authentication.
 */
export function probeIdentityKeyRecoverability(
  managerId: ManagerId,
  publicKeyData: Hex,
  keyType?: number,
): Promise<boolean> {
  return call(() => NativeDashSdkWallet.probeIdentityKeyRecoverability(managerId, publicKeyData, keyType ?? null));
}

/**
 * Derives the identity key again from the wallet's mnemonic and stores its
 * private key, after Rust checked that it is the key the stored row holds.
 * Resolves the storage identifier the SDK recorded.
 *
 * iOS: `PlatformWalletManager.repairIdentityKey(walletId:identityId:keyId:)`,
 * which never resolves `null`. Android:
 * `PlatformWalletManager.repairIdentityKey(walletId, identityId, keyId)`.
 */
export function repairIdentityKey(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  keyId: number,
): Promise<string | null> {
  return call(() => NativeDashSdkWallet.repairIdentityKey(managerId, walletId, identityId, keyId));
}
