/**
 * Platform addresses: the wallet's Platform payment addresses, their
 * balances and history, transfers between them, withdrawals to Core,
 * funding from a Core asset lock, the post-quantum (P2PQKH) addresses, and
 * the address queries of the Platform query catalog.
 *
 * Every call goes to the native module `DashSdkAddresses`
 * (`NativeDashSdkAddresses.ts`); `index.ts` re-exports this file. As
 * everywhere in the package, nothing is validated, defaulted, retried or
 * cached here: each function forwards its arguments unchanged and returns
 * what native returns.
 *
 * The Platform address calls are made on the wallet's address wallet: on
 * iOS `ManagedPlatformAddressWallet`, from
 * `ManagedPlatformWallet.platformAddressWallet()`; on Android the same
 * calls are on `ManagedPlatformWallet` itself. Signing calls use the
 * manager's signers: iOS `KeychainSigner(modelContainer:network:)` (and the
 * SDK's own `MnemonicResolver` for an asset lock), Android
 * `PlatformWalletManager.signerHandle` (and `mnemonicResolverHandle`).
 *
 * Addresses come in two byte forms. A stored row and a balance carry the
 * address type (0 P2PKH, 1 P2SH) and the 20-byte hash; an entry of the
 * balance history carries them for all four types. A destination and
 * the address queries take the address's storage bytes: the type byte then
 * the hash, 21 bytes for P2PKH (`00…`) or P2SH (`01…`), 33 for P2PQKH
 * (`02…`) or P2PQSH (`03…`); {@link platformAddressStorageBytes} reads them
 * from the bech32m text (`tdash1…`, `dash1…`). From protocol version 16 no
 * P2PKH or P2SH address may be credited: pay through the
 * `…ToDestinations` calls then.
 *
 * {@link transferPlatformCreditsToDestinations}, both withdrawals and their
 * preflights spend from the account's P2PKH and post-quantum addresses
 * alike. Rust picks the inputs and signs for the post-quantum ones with keys
 * derived from the wallet's mnemonic, which it reads only when the account
 * has such addresses and the network has the type (protocol version 16). A
 * wallet whose mnemonic is not there then (a `hostHeld` one before
 * `unlockWalletWithMnemonic`) rejects with `domain` `wallet`, `code` 6, and
 * nothing is sent; the preflights read no mnemonic. A wallet has
 * post-quantum addresses only on a manager opened with
 * `storesPostQuantumAddresses`.
 *
 * Two calls of the sync area (`sync.ts`) come first:
 *
 * - The balances here are what the wallet holds from its last Platform
 *   address sync. Neither SDK runs one by itself: until
 *   `syncPlatformAddressNow` or `startPlatformAddressSync` has run, credits
 *   the wallet received elsewhere (a restored wallet, a payment from
 *   another wallet) are missing from {@link platformAddressBalances},
 *   {@link platformAddressTotalCredits} and {@link platformAddresses}. The
 *   address queries at the end of this file read Platform directly and
 *   store nothing in the wallet.
 * - A funding from a new Core asset lock broadcasts the lock through the
 *   manager's SPV client: start it with `startSpv` first, or the funding
 *   rejects before anything is sent.
 *
 * On iOS, `closeManager` does not wait for a transfer, withdrawal or
 * funding of this file in flight: `PlatformWalletManager.shutdown()` waits
 * for the manager's own operations, and these are calls of the wallet's
 * `ManagedPlatformAddressWallet`, which the Swift SDK does not count among
 * them. Let such a call settle before closing the manager. A funding cut off
 * that way usually leaves its lock in {@link walletAssetLocks}, to resume
 * after the manager is opened again, but not always: the SDK stores that
 * row on a best-effort basis, so a lock that was broadcast can be missing
 * from the list after a restart. Keep the outpoint a rejection names
 * (`DashSdkError.heldAssetLock`) whenever one reaches you, and never read a
 * missing row as proof that nothing was sent.
 */
import NativeDashSdkAddresses from './NativeDashSdkAddresses';
import { call } from './internal/call';
import { runPostQuantumDiscovery } from './internal/post-quantum-discovery';
import type { PostQuantumDiscoveryStop } from './internal/post-quantum-discovery';
import type { WalletWriteResult } from './tokens';
import type { Credits, Hex, ManagerId, Txid, UInt64String, WalletId } from './types';

export { PostQuantumDiscoveryStop } from './internal/post-quantum-discovery';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * One stored Platform address of a wallet, as the SDK persists it: iOS
 * `PersistentPlatformAddress`, Android `PlatformAddressEntity`. Copied field
 * for field; only the dates become milliseconds.
 */
export interface PlatformAddressRow {
  /** The bech32m text as stored (`tdash1…`, `dash1…`). */
  address: string;
  /** 0 P2PKH, 1 P2SH. */
  addressType: number;
  /** The 20-byte address hash. */
  addressHash: Hex;
  /** The public key, empty when the SDK has not stored one. */
  publicKey: Hex;
  accountIndex: number;
  addressIndex: number;
  derivationPath: string;
  isUsed: boolean;
  /** The balance the last sync stored. */
  balance: Credits;
  nonce: number;
  firstSeenHeight: number;
  lastSeenHeight: UInt64String;
  /** Milliseconds since 1970. */
  createdAtMs: UInt64String;
  /** Milliseconds since 1970. */
  lastUpdatedMs: UInt64String;
}

/** One P2PKH Platform address of the wallet with the balance its address wallet holds. */
export interface PlatformAddressBalance {
  /** 0 P2PKH. */
  addressType: number;
  /** The 20-byte address hash. */
  hash: Hex;
  credits: Credits;
}

/** The smallest input and output an address-funds transition may carry, at the wallet's platform version. */
export interface PlatformAddressMinAmounts {
  minInput: Credits;
  minOutput: Credits;
}

/** How one block changed an address's credits: set them to `credits`, or added `credits`. */
export type PlatformAddressBalanceChange =
  | { kind: 'set'; credits: Credits }
  | { kind: 'added'; credits: Credits };

/** One balance change of a wallet address in Platform's recent (not yet compacted) zone. */
export interface PlatformAddressBalanceHistoryEntry {
  blockHeight: UInt64String;
  /** 0 P2PKH, 1 P2SH, 2 P2PQKH, 3 P2PQSH. */
  addressType: number;
  /** The address hash: 20 bytes for P2PKH and P2SH, 32 for P2PQKH and P2PQSH. */
  hash: Hex;
  /** The bech32m form on the wallet's network, written by Rust. */
  address: string;
  change: PlatformAddressBalanceChange;
}

/** One addition inside a compacted range. */
export interface PlatformAddressCreditAddition {
  blockHeight: UInt64String;
  credits: Credits;
}

/**
 * How a compacted block range changed an address: it ended with the balance
 * set to `credits`, or it only added, `total` in all (computed in Rust) and
 * each addition, newest block first.
 */
export type PlatformAddressCompactedChange =
  | { kind: 'setFinal'; credits: Credits }
  | { kind: 'additions'; total: Credits; entries: PlatformAddressCreditAddition[] };

/** One compacted balance change of a wallet address: a block range merged into one change. */
export interface PlatformAddressCompactedHistoryEntry {
  startBlockHeight: UInt64String;
  endBlockHeight: UInt64String;
  /** 0 P2PKH, 1 P2SH, 2 P2PQKH, 3 P2PQSH. */
  addressType: number;
  /** The address hash: 20 bytes for P2PKH and P2SH, 32 for P2PQKH and P2PQSH. */
  hash: Hex;
  /** The bech32m form on the wallet's network, written by Rust. */
  address: string;
  change: PlatformAddressCompactedChange;
}

/** The result of {@link platformAddressBalanceHistory}. */
export interface PlatformAddressBalanceHistory {
  /** Changes in the recent zone, newest block first. */
  recent: PlatformAddressBalanceHistoryEntry[];
  /** Compacted ranges, newest first. Empty unless asked for; no block here is also in `recent`. */
  compacted: PlatformAddressCompactedHistoryEntry[];
  /** The height the read reached. Pass it as `minProvedHeight` of the next read of a history that shows this one. */
  provedHeight: UInt64String;
}

/**
 * A P2PKH address balance a transfer, withdrawal or funding changed, as
 * Rust's changeset reports it. A post-quantum address is never listed, so
 * the list of a call that changed only such addresses is empty: read
 * {@link postQuantumAddresses} after it. `nonce`, `accountIndex` and
 * `addressIndex` are reported by the Swift SDK only: `null` on Android, whose
 * `UpdatedBalance` carries the type, hash and balance alone.
 */
export interface PlatformAddressUpdatedBalance {
  addressType: number;
  /** The 20-byte address hash. */
  hash: Hex;
  balance: Credits;
  nonce: number | null;
  accountIndex: number | null;
  addressIndex: number | null;
}

/** One recipient of {@link transferPlatformCredits}: a P2PKH address by its hash, and the credits it receives. */
export interface PlatformAddressCreditOutput {
  /** 0 P2PKH. Which types are accepted is Rust's decision. */
  addressType: number;
  /** The 20-byte address hash. */
  hash: Hex;
  credits: Credits;
}

/** One recipient of a `…ToDestinations` transfer: an address of any type by its storage bytes, and its credits. */
export interface PlatformAddressDestinationCredit {
  /** The address's storage bytes (21 or 33). */
  destination: Hex;
  credits: Credits;
}

/**
 * The `credits` of the one recipient of an asset-lock funding that receives
 * what is left after the explicit amounts and the fee: the SDKs' `nil` /
 * `null` credits. It is a string, not `null`, because React Native drops a
 * `null` field of an object on iOS (unless the host turns on
 * `enableModuleArgumentNSNullConversionIOS`), so native could not tell an
 * intended remainder from a recipient whose amount was left out. Native
 * refuses a recipient without `credits`.
 */
export const FUNDING_REMAINDER = 'remainder';

/** A funding recipient's credits: an amount, or {@link FUNDING_REMAINDER}. */
export type FundingCredits = Credits | typeof FUNDING_REMAINDER;

/**
 * One recipient of an asset-lock funding: a P2PKH address by its hash, and
 * its credits, or {@link FUNDING_REMAINDER} for the one remainder recipient.
 */
export interface PlatformAddressFundingRecipient {
  /** 0 P2PKH. Which types are accepted is Rust's decision. */
  addressType: number;
  /** The 20-byte address hash. */
  hash: Hex;
  /** Required: an amount, or {@link FUNDING_REMAINDER}. */
  credits: FundingCredits;
}

/** One recipient of a `…ToDestinations` funding: an address of any type by its storage bytes, and its credits or {@link FUNDING_REMAINDER}. */
export interface PlatformAddressDestinationFunding {
  /** The address's storage bytes (21 or 33). */
  destination: Hex;
  /** Required: an amount, or {@link FUNDING_REMAINDER}. */
  credits: FundingCredits;
}

/**
 * Whether a withdrawal of the account can be made, as Rust planned it
 * without signing anything.
 */
export interface PlatformWithdrawalPreflight {
  /** Whether the withdrawal can be made now. The numbers are `"0"` when it cannot. */
  canWithdraw: boolean;
  /** Credits the withdrawal reserves for Core (the requested amount for an amount preflight). From protocol version 14 the Core fee comes out of it. */
  netWithdrawable: Credits;
  /** The Platform transition fee. */
  estimatedFee: Credits;
  /** Rust's explanation when `canWithdraw` is `false`, `null` otherwise. */
  reason: string | null;
  /** How many addresses the withdrawal draws from: {@link preflightPlatformWithdrawalAmount} only, `null` otherwise. */
  inputCount: number | null;
  /** The smallest amount a withdrawal may carry, as Rust computed it: {@link preflightPlatformWithdrawalAmount} only, and `null` when Rust could not tell. */
  minWithdrawable: Credits | null;
  /** The largest amount the account can withdraw in one transition: {@link preflightPlatformWithdrawalAmount} only, and `null` when Rust could not tell. */
  maxWithdrawable: Credits | null;
}

/** What a credit withdrawal pays out on Core, as {@link withdrawalPayout} answers it. */
export interface WithdrawalPayout {
  /** The Core fee taken out of the amount. `"0"` before protocol version 14, where the payout keeps the whole amount. */
  coreFee: Credits;
  /** What arrives at the Core address, a whole number of duffs. `"0"` when the amount does not cover `coreFee`. */
  payout: Credits;
  /** The smallest withdrawal Platform accepts at this rate, the Core fee included where it comes out of the amount. A smaller amount is refused even where `payout` is not `"0"`. */
  minimum: Credits;
}

/** Arguments of {@link withdrawPlatformCreditsAmount}. */
export interface WithdrawPlatformCreditsAmountArgs {
  /** The Platform payment account withdrawn from. */
  accountIndex: number;
  /** A base58 Core address on the wallet's network; Rust parses and network-checks it. */
  coreAddress: string;
  /** What leaves Platform. From protocol version 14 the Core fee comes out of it. */
  amount: Credits;
  /** The Core fee rate in duffs per byte, the one the preflight checked. Platform accepts only a non-zero Fibonacci rate; Rust reads `0` as the default rate. */
  coreFeePerByte: number;
}

/** Arguments of {@link fundPlatformAddressesFromAssetLock}. */
export interface FundPlatformAddressesArgs {
  /** The amount the asset lock locks, in Core duffs. */
  amountDuffs: UInt64String;
  /** The standard-family Core account the lock is funded from (see the SDKs for which accounts it pools). */
  fundingAccountIndex: number;
  /** The Platform payment account every recipient belongs to. */
  platformAccountIndex: number;
  /** Exactly one has `credits: FUNDING_REMAINDER`; Rust enforces it. */
  recipients: PlatformAddressFundingRecipient[];
  /**
   * The highest Core miner fee the lock may pay, in duffs. Omitted: no
   * ceiling. A selection that would pay more rejects before anything is
   * tracked or broadcast (wallet error `assetLockFeeAboveCeiling`).
   */
  maxFeeDuffs?: UInt64String;
}

/** Arguments of {@link fundPlatformAddressesFromAssetLockToDestinations}. */
export interface FundPlatformAddressesToDestinationsArgs {
  amountDuffs: UInt64String;
  fundingAccountIndex: number;
  platformAccountIndex: number;
  /** Exactly one has `credits: FUNDING_REMAINDER`; Rust enforces it. */
  destinations: PlatformAddressDestinationFunding[];
  /** As in {@link FundPlatformAddressesArgs}. */
  maxFeeDuffs?: UInt64String;
}

/** Arguments of {@link resumeFundPlatformAddressesFromAssetLock}. */
export interface ResumeFundPlatformAddressesArgs {
  /**
   * The tracked lock's txid in display order (see {@link Txid}): the txid
   * part of its {@link AssetLockRow.outPointHex}.
   */
  outPointTxid: Txid;
  outPointVout: number;
  platformAccountIndex: number;
  recipients: PlatformAddressFundingRecipient[];
}

/** Arguments of {@link resumeFundPlatformAddressesFromAssetLockToDestinations}. */
export interface ResumeFundPlatformAddressesToDestinationsArgs {
  /** As in {@link ResumeFundPlatformAddressesArgs}. */
  outPointTxid: Txid;
  outPointVout: number;
  platformAccountIndex: number;
  destinations: PlatformAddressDestinationFunding[];
}

/**
 * One asset lock the SDK tracks for a wallet, as it persists it: iOS
 * `PersistentAssetLock`, Android `AssetLockEntity`. Copied field for field
 * under the SDK's names; only the dates become milliseconds. A field one
 * SDK does not store is `null` on that platform.
 *
 * `fundingTypeRaw` and `statusRaw` are Rust's discriminants, as the SDKs
 * document them: funding type 0 identity registration, 1 identity top-up,
 * 2 identity top-up not bound, 3 identity invitation, 4 address top-up,
 * 5 shielded address top-up; status 0 built, 1 broadcast, 2 InstantSend
 * locked, 3 ChainLocked, 4 consumed, 5 recovered from chain, 6 drain
 * completed.
 */
export interface AssetLockRow {
  /** `<display-order txid hex>:<vout>`. */
  outPointHex: string;
  transactionBytes: Hex;
  fundingTypeRaw: number;
  identityIndexRaw: number;
  accountIndexRaw: number;
  amountDuffs: UInt64String;
  statusRaw: number;
  proofBytes: Hex | null;
  recipientPlatformAddressHash: Hex | null;
  recipientPlatformAddressType: number | null;
  /** iOS only; `null` on Android. */
  recipientIsExternal: boolean | null;
  operationId: Hex | null;
  shieldedRecipientRaw43: Hex | null;
  /** The 32-byte id of the identity the lock funds, when the SDK recorded one. */
  identityRecipientId: Hex | null;
  /** Milliseconds since 1970. */
  createdAtMs: UInt64String;
  /** Milliseconds since 1970. */
  updatedAtMs: UInt64String;
}

/** One of the wallet's post-quantum (P2PQKH) addresses, in each form it is used in; only Rust makes one. */
export interface PostQuantumAddress {
  /** The 32-byte hash. */
  hash: Hex;
  /** The storage bytes (33), as the `…ToDestinations` calls take a destination. */
  destination: Hex;
  /** The text to show or share, written by Rust (`tdash1q…`, `dash1q…`). */
  bech32m: string;
}

/** What the last proof the wallet has for a post-quantum address showed. */
export interface PostQuantumAddressFunds {
  balance: Credits;
  nonce: number;
  /** The Platform height the balance is current as of. */
  asOfHeight: UInt64String;
}

/** One of the wallet's post-quantum addresses: where its key is derived and what Platform is proven to hold for it. */
export interface PostQuantumAddressRecord {
  address: PostQuantumAddress;
  accountIndex: number;
  keyClass: number;
  /** The key type (`KeyType` raw value). */
  keyType: number;
  addressIndex: number;
  /** `null` until a proof has spoken for the address: not known, which is not zero. */
  funds: PostQuantumAddressFunds | null;
  isUsed: boolean;
}

/** The credits of the wallet's post-quantum addresses as far as proofs have spoken for them. */
export interface PostQuantumBalance {
  /** The sum of the balances last proven. */
  proven: Credits;
  /** How many addresses no proof has spoken for yet; they may hold credits `proven` leaves out. */
  unprovenAddresses: UInt64String;
}

/** Options of {@link postQuantumReceiveAddress}. Each omitted field takes the Swift SDK's default. */
export interface PostQuantumReceiveAddressOptions {
  accountIndex?: number;
  keyType?: number;
}

/** Options of {@link postQuantumAddressesToDerive} and {@link derivePostQuantumAddresses}. Omitted: the Swift SDK's default key type. */
export interface PostQuantumKeyTypeOptions {
  keyType?: number;
}

/** Options of {@link discoverPostQuantumAddresses}. */
export interface DiscoverPostQuantumAddressesOptions extends PostQuantumKeyTypeOptions {
  /** Ends the search early. Omitted: only closing the manager ends it. */
  stop?: PostQuantumDiscoveryStop;
}

/**
 * How a search for a wallet's post-quantum addresses ended, by the names of
 * the SDKs' `P2pqkhDiscoveryEnd`. Only `complete` says that every address was
 * found. Whether the balance may be short is
 * {@link PostQuantumDiscovery.showsEveryCredit}, never a list of ends.
 *
 * - `notEnded`: no end was reported, or one this version does not know.
 * - `complete`: the wallet holds every address up to Rust's gap limit past
 *   the highest used one in each account, and a balance pass of this session
 *   looked at every one.
 * - `networkWithoutAddressType`: the network does not have the address type
 *   yet. The addresses the wallet lacked were derived and stored, and no pass
 *   looked at them.
 * - `unresolved`: several passes in a row found no further address used and
 *   still left the state of an address unknown.
 * - `passLimit`: the search ran as many passes as one search may and was not
 *   done. The same call continues from there.
 * - `stopped`: the search was stopped, its wallet was locked, its manager
 *   closed, or the Platform address sync state was reset.
 * - `syncClosed`: the Platform address sync state was reset while the search
 *   ran, or the balance sync was shutting down.
 */
export type PostQuantumDiscoveryEnd =
  | 'notEnded'
  | 'complete'
  | 'networkWithoutAddressType'
  | 'unresolved'
  | 'passLimit'
  | 'stopped'
  | 'syncClosed';

/** What {@link discoverPostQuantumAddresses} did and how it ended. */
export interface PostQuantumDiscovery {
  end: PostQuantumDiscoveryEnd;
  /** How many addresses the search derived and stored. */
  derived: UInt64String;
  /** How many balance passes the search ran. */
  passes: number;
  /**
   * Whether the credits the wallet shows for its post-quantum addresses are
   * all it owns there, as far as the search can say. Rust's answer: true
   * after a complete search, and on a network without the address type, where
   * no credit can be at such an address. While it is false, and after a
   * rejection, tell the user that the balance may be missing credits. It
   * speaks for every key type a post-quantum address may use.
   */
  showsEveryCredit: boolean;
  /**
   * Whether every address was found and looked at (`end` is `complete`), of
   * every key type. When false, search again later.
   */
  isComplete: boolean;
}

/** A Platform address's balance and nonce, as Platform proves them. */
export interface PlatformAddressInfo {
  /** The storage bytes. */
  address: Hex;
  nonce: number;
  balance: Credits;
}

/** One address of {@link getAddressInfos}: `nonce` and `balance` are `null` when Platform has no such address. */
export interface PlatformAddressInfoEntry {
  /** The storage bytes. */
  address: Hex;
  found: boolean;
  nonce: number | null;
  balance: Credits | null;
}

/** A public key a Platform address has stored. */
export interface AddressStoredPublicKey {
  /** The key type (`KeyType` raw value). */
  keyType: number;
  data: Hex;
}

/** One address of {@link getAddressPublicKeys} and the key it stored, `null` for none. */
export interface AddressPublicKeyEntry {
  /** The storage bytes. */
  address: Hex;
  publicKey: AddressStoredPublicKey | null;
}

/** An address with a balance found in the address tree. */
export interface AddressTreeElement {
  key: Hex;
  nonce: number;
  balance: Credits;
}

/** A subtree of the address tree that needs a branch query ({@link getAddressBranchState}). */
export interface AddressLeafBoundary {
  key: Hex;
  /** The 32-byte subtree root hash, the branch query's `expectedHash`. */
  hash: Hex;
  estimatedCount: UInt64String;
}

/** The address tree's trunk state. */
export interface AddressTrunkState {
  /** The height the branch queries of this trunk pass as `checkpointHeight`. */
  checkpointHeight: UInt64String;
  elements: AddressTreeElement[];
  leafBoundaries: AddressLeafBoundary[];
}

/** One branch of the address tree. */
export interface AddressBranchState {
  elements: AddressTreeElement[];
  leafBoundaries: AddressLeafBoundary[];
}

/** Arguments of {@link getAddressBranchState}. */
export interface AddressBranchStateArgs {
  /** A leaf boundary's key. */
  key: Hex;
  depth: number;
  /** The leaf boundary's 32-byte hash. */
  expectedHash: Hex;
  /** The trunk's `checkpointHeight`. */
  checkpointHeight: UInt64String;
}

/** How one block changed one address: set its credits, or added to them. */
export interface AddressBalanceChange {
  /** The storage bytes. */
  address: Hex;
  operation: 'set' | 'add';
  credits: Credits;
}

/** The address balance changes of one block. */
export interface AddressBlockBalanceChanges {
  blockHeight: UInt64String;
  changes: AddressBalanceChange[];
}

/** How a compacted range changed one address: set its credits, or added in each listed block. */
export type AddressCompactedOperation =
  | { kind: 'set'; credits: Credits }
  | { kind: 'add'; entries: PlatformAddressCreditAddition[] };

/** One address of a compacted range. */
export interface AddressCompactedChange {
  /** The storage bytes. */
  address: Hex;
  operation: AddressCompactedOperation;
}

/** The compacted address balance changes of a block range. */
export interface AddressCompactedBlockRange {
  startBlockHeight: UInt64String;
  endBlockHeight: UInt64String;
  changes: AddressCompactedChange[];
}

// ---------------------------------------------------------------------------
// The wallet's Platform addresses
// ---------------------------------------------------------------------------

/**
 * The wallet's stored Platform addresses, in the order the store gives them.
 * Each row's balance is the one the last Platform address sync stored (see
 * the top of this file).
 * iOS: the wallet's `PersistentPlatformAddress` rows of the manager's
 * SwiftData container. Android: `DashDatabase.platformAddressDao().observeByWallet(walletId)`,
 * its current value.
 */
export function platformAddresses(managerId: ManagerId, walletId: WalletId): Promise<PlatformAddressRow[]> {
  return call(() => NativeDashSdkAddresses.platformAddresses(managerId, walletId));
}

/**
 * The wallet's P2PKH Platform addresses with the balances its address
 * wallet holds: what the last Platform address sync found, so run
 * `syncPlatformAddressNow` (sync area) first to see credits received
 * elsewhere. Post-quantum addresses are left out
 * ({@link postQuantumAddresses}). The two SDKs differ: the Kotlin SDK drops
 * every address whose balance is zero from what Rust lists; the Swift SDK
 * returns Rust's list as it is.
 * iOS: `platformAddressWallet().addressesWithBalances()`. Android:
 * `ManagedPlatformWallet.addressesWithBalances()`.
 */
export function platformAddressBalances(managerId: ManagerId, walletId: WalletId): Promise<PlatformAddressBalance[]> {
  return call(() => NativeDashSdkAddresses.platformAddressBalances(managerId, walletId));
}

/**
 * The wallet's total Platform credits, its post-quantum addresses included,
 * as of the last Platform address sync (`syncPlatformAddressNow`, sync area).
 * iOS: `platformAddressWallet().totalCredits()`.
 * Android: `ManagedPlatformWallet.totalCredits()`.
 */
export function platformAddressTotalCredits(managerId: ManagerId, walletId: WalletId): Promise<Credits> {
  return call(() => NativeDashSdkAddresses.platformAddressTotalCredits(managerId, walletId));
}

/**
 * The smallest input and output an address-funds transition may carry, at
 * the wallet's platform version. Gate a transfer or withdrawal form on
 * these rather than on a copy of the protocol constants.
 * iOS: `platformAddressWallet().minInputAmount()` and `minOutputAmount()`.
 * Android: `ManagedPlatformWallet.minAmounts()`.
 */
export function platformAddressMinAmounts(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<PlatformAddressMinAmounts> {
  return call(() => NativeDashSdkAddresses.platformAddressMinAmounts(managerId, walletId));
}

/**
 * The balance changes of the wallet's Platform addresses, its own
 * post-quantum (P2PQKH) ones included, every page proof-verified, so the
 * call goes through the network. `includeCompacted` reads the compacted zone
 * too. `minProvedHeight` is the `provedHeight` of the history already shown
 * (`"0"` for a first read). A read that cannot get a page at that height
 * rejects with wallet code 83.
 * iOS: `platformAddressWallet().balanceHistory(includeCompacted:minProvedHeight:)`.
 * Android: `ManagedPlatformWallet.platformAddressBalanceHistory(includeCompacted, minProvedHeight)`.
 */
export function platformAddressBalanceHistory(
  managerId: ManagerId,
  walletId: WalletId,
  includeCompacted: boolean,
  minProvedHeight: UInt64String,
): Promise<PlatformAddressBalanceHistory> {
  return call(() => NativeDashSdkAddresses.platformAddressBalanceHistory(
    managerId,
    walletId,
    includeCompacted,
    minProvedHeight,
  ) as Promise<PlatformAddressBalanceHistory>);
}

// ---------------------------------------------------------------------------
// Transfers between Platform addresses
// ---------------------------------------------------------------------------

/**
 * Sends credits from the account's addresses to `outputs`, P2PKH addresses
 * named by their hash. Rust selects the inputs, balances them, pays the fee
 * and signs with the manager's signer. Protocol version 16 credits no P2PKH
 * address: use {@link transferPlatformCreditsToDestinations} then. Resolves
 * with the balances the transfer changed.
 * iOS: `platformAddressWallet().transfer(accountIndex:outputs:signer:)`.
 * Android: `ManagedPlatformWallet.transferCredits(outputs, signerHandle, accountIndex)`.
 */
export function transferPlatformCredits(
  managerId: ManagerId,
  walletId: WalletId,
  accountIndex: number,
  outputs: PlatformAddressCreditOutput[],
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.transferPlatformCredits(managerId, walletId, accountIndex, outputs));
}

/**
 * Sends credits from the account's addresses, P2PKH and post-quantum, to
 * addresses of any type, each named by its storage bytes. Rust decodes every
 * destination, decides which types may be credited, picks the inputs, pays
 * the fee and signs. Resolves with the P2PKH balances the transfer changed:
 * an empty list when only post-quantum ones did
 * ({@link postQuantumAddresses} has those).
 * iOS: `platformAddressWallet().transferWithP2pqkh(accountIndex:destinations:signer:)`.
 * Android: `ManagedPlatformWallet.transferWithP2pqkh(accountIndex, null, destinations, signerHandle, mnemonicResolverHandle)`.
 */
export function transferPlatformCreditsToDestinations(
  managerId: ManagerId,
  walletId: WalletId,
  accountIndex: number,
  destinations: PlatformAddressDestinationCredit[],
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.transferPlatformCreditsToDestinations(
    managerId,
    walletId,
    accountIndex,
    destinations,
  ));
}

// ---------------------------------------------------------------------------
// Withdrawals to Core
// ---------------------------------------------------------------------------

/**
 * The Core fee rate, in duffs per byte, a credit withdrawal pays unless the
 * user picks another. Platform accepts only a non-zero Fibonacci rate.
 * `WithdrawalFees.defaultCoreFeePerByte` in both SDKs.
 */
export function defaultWithdrawalCoreFeePerByte(): Promise<number> {
  return call(() => NativeDashSdkAddresses.defaultWithdrawalCoreFeePerByte());
}

/**
 * What a withdrawal of `amountCredits` pays out on Core: the same for an
 * identity's credits, a masternode's, a Platform address's and the private
 * balance's. `coreFeePerByte` is in duffs per byte; omitted or `0`: the SDK's
 * default, which identity withdrawals and masternode claims always pay. Local.
 *
 * It names the smallest withdrawal but checks neither the balance, the largest
 * withdrawal nor the rate, and Platform's own fee is not part of it.
 * `withdrawalPayout` in both SDKs.
 */
export function withdrawalPayout(
  managerId: string,
  amountCredits: Credits,
  coreFeePerByte?: number,
): Promise<WithdrawalPayout> {
  return call(() => NativeDashSdkAddresses.withdrawalPayout(managerId, amountCredits, coreFeePerByte ?? null));
}

/**
 * The next unused receive address of the wallet's BIP-44 Core account, for
 * example to withdraw to the wallet's own Core funds. It advances the
 * account's receive pool: each call can return a new address.
 * iOS: `ManagedPlatformWallet.coreWallet().nextReceiveAddress(accountIndex:)`.
 * Android: `ManagedPlatformWallet.coreWallet().nextReceiveAddress(accountIndex)`.
 */
export function nextCoreReceiveAddress(
  managerId: ManagerId,
  walletId: WalletId,
  accountIndex: number,
): Promise<string> {
  return call(() => NativeDashSdkAddresses.nextCoreReceiveAddress(managerId, walletId, accountIndex));
}

/**
 * Plans a withdrawal of the account's whole withdrawable balance, its
 * post-quantum addresses included, without signing anything: one proof query
 * reads the on-chain balances. A balance that cannot fund one, and a failed
 * query, are results with `canWithdraw` `false`, not rejections. Pass the `coreFeePerByte` the withdrawal will use.
 * iOS: `platformAddressWallet().preflightWithdrawalWithP2pqkh(accountIndex:coreFeePerByte:signer:)`.
 * Android: `ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(accountIndex, coreFeePerByte, signerHandle)`.
 */
export function preflightPlatformWithdrawal(
  managerId: ManagerId,
  walletId: WalletId,
  accountIndex: number,
  coreFeePerByte: number,
): Promise<PlatformWithdrawalPreflight> {
  return call(() => NativeDashSdkAddresses.preflightPlatformWithdrawal(
    managerId,
    walletId,
    accountIndex,
    coreFeePerByte,
  ));
}

/**
 * Plans a withdrawal of exactly `amount` from the account, its post-quantum
 * addresses included, without signing anything, and reports the fee, the
 * number of inputs and the range Rust computed.
 * iOS: `platformAddressWallet().preflightWithdrawalWithP2pqkh(accountIndex:amountCredits:coreFeePerByte:signer:)`.
 * Android: `ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(accountIndex, amountCredits, coreFeePerByte, signerHandle)`.
 */
export function preflightPlatformWithdrawalAmount(
  managerId: ManagerId,
  walletId: WalletId,
  accountIndex: number,
  amount: Credits,
  coreFeePerByte: number,
): Promise<PlatformWithdrawalPreflight> {
  return call(() => NativeDashSdkAddresses.preflightPlatformWithdrawalAmount(
    managerId,
    walletId,
    accountIndex,
    amount,
    coreFeePerByte,
  ));
}

/**
 * Why the account cannot fund a withdrawal at `coreFeePerByte`, as Rust
 * says it; `null` when it can, or when no reason was recorded. The same text
 * as the `reason` of {@link preflightPlatformWithdrawal}.
 * iOS: not available, as the Swift SDK has no separate reason call. The call
 * rejects with a `bridge` error once its arguments are read.
 * Android: the `reason` of `ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(accountIndex, coreFeePerByte, signerHandle)`.
 */
export function preflightPlatformWithdrawalReason(
  managerId: ManagerId,
  walletId: WalletId,
  accountIndex: number,
  coreFeePerByte: number,
): Promise<string | null> {
  return call(() => NativeDashSdkAddresses.preflightPlatformWithdrawalReason(
    managerId,
    walletId,
    accountIndex,
    coreFeePerByte,
  ));
}

/**
 * Withdraws the account's whole withdrawable balance, that of its
 * post-quantum addresses included, less the transition fee, to the base58 Core
 * address `coreAddress`, which Rust parses and network-checks. `coreFeePerByte` is the rate the preflight checked.
 * Resolves with the P2PKH balances the withdrawal changed, as
 * {@link transferPlatformCreditsToDestinations} does.
 * iOS: `platformAddressWallet().withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:)`.
 * Android: `ManagedPlatformWallet.withdrawWithP2pqkh(accountIndex, coreAddress, coreFeePerByte, signerHandle, mnemonicResolverHandle)`.
 */
export function withdrawPlatformCredits(
  managerId: ManagerId,
  walletId: WalletId,
  accountIndex: number,
  coreAddress: string,
  coreFeePerByte: number,
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.withdrawPlatformCredits(
    managerId,
    walletId,
    accountIndex,
    coreAddress,
    coreFeePerByte,
  ));
}

/**
 * Withdraws exactly `args.amount` from the account to a Core address, Rust
 * choosing the inputs among its P2PKH and post-quantum addresses. An amount
 * the account cannot meet rejects before anything is signed. Resolves as
 * {@link withdrawPlatformCredits}.
 * iOS: `platformAddressWallet().withdrawWithP2pqkh(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:)`.
 * Android: `ManagedPlatformWallet.withdrawWithP2pqkh(accountIndex, coreAddress, amountCredits, coreFeePerByte, signerHandle, mnemonicResolverHandle)`.
 */
export function withdrawPlatformCreditsAmount(
  managerId: ManagerId,
  walletId: WalletId,
  args: WithdrawPlatformCreditsAmountArgs,
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.withdrawPlatformCreditsAmount(managerId, walletId, args));
}

// ---------------------------------------------------------------------------
// Funding from a Core asset lock
// ---------------------------------------------------------------------------

/**
 * Funds the wallet's own Platform addresses from a new Core asset lock built
 * from the wallet's Core funds: Rust builds and broadcasts the lock, waits
 * for its InstantSend or ChainLock proof, submits the funding transition and
 * marks the lock consumed. It can take minutes. Its progress usually shows
 * in the lock's stored row ({@link walletAssetLocks}, funding type 4), and
 * if the call fails after the lock was built,
 * {@link resumeFundPlatformAddressesFromAssetLock} resumes it from there. The
 * SDK stores that row on a best-effort basis, though: a broadcast lock can
 * be missing from the list (after a failed store and a restart), so a
 * missing row never shows that nothing was sent. A failure with `delivery`
 * `lockHeld` names the lock in the error's `heldAssetLock`: keep that
 * outpoint and resume from it.
 *
 * The lock is broadcast through the manager's SPV client, and the wallet's
 * Core funds are what SPV has synced: start it with `startSpv` (sync area)
 * and let it sync before this call, or it rejects before anything is sent.
 * iOS: `platformAddressWallet().fundFromAssetLock(amountDuffs:fundingAccountIndex:platformAccountIndex:recipients:signer:maxFeeDuffs:)`.
 * Android: `ManagedPlatformWallet.fundFromAssetLock(amountDuffs, fundingAccountIndex, platformAccountIndex, recipients, signerHandle, coreSignerHandle, maxFeeDuffs)`.
 */
export function fundPlatformAddressesFromAssetLock(
  managerId: ManagerId,
  walletId: WalletId,
  args: FundPlatformAddressesArgs,
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.fundPlatformAddressesFromAssetLock(managerId, walletId, args));
}

/**
 * {@link fundPlatformAddressesFromAssetLock} to recipients of any address
 * type, each named by its storage bytes. Which types the wallet funds is
 * Rust's decision.
 * iOS: `platformAddressWallet().fundFromAssetLock(amountDuffs:fundingAccountIndex:platformAccountIndex:destinations:signer:maxFeeDuffs:)`.
 * Android: `ManagedPlatformWallet.fundFromAssetLockToDestinations(...)`,
 * with `maxFeeDuffs`.
 */
export function fundPlatformAddressesFromAssetLockToDestinations(
  managerId: ManagerId,
  walletId: WalletId,
  args: FundPlatformAddressesToDestinationsArgs,
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.fundPlatformAddressesFromAssetLockToDestinations(managerId, walletId, args));
}

/**
 * {@link fundPlatformAddressesFromAssetLockToDestinations}, returning the
 * updated balances with the evidence of the funding's wait: one step,
 * `address_funding_from_asset_lock`, always `waited` (a funding succeeds only
 * once its wait returned). When the transition was submitted again with a
 * ChainLock proof, the evidence is that of the submission whose wait
 * returned. A rejection with `delivery: 'lockHeld'` names the lock in
 * `heldAssetLock`: resume from it with
 * {@link resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult}
 * rather than funding again; one with `maybeSent` may still execute.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `platformAddressWallet().fundFromAssetLockWithWaitResult(...destinations:...)`.
 * Android: `ManagedPlatformWallet.fundFromAssetLockToDestinationsWithWaitResult`.
 */
export function fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: FundPlatformAddressesToDestinationsArgs,
): Promise<WalletWriteResult<PlatformAddressUpdatedBalance[]>> {
  return call(
    () => NativeDashSdkAddresses.fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<PlatformAddressUpdatedBalance[]>>,
  );
}

/**
 * Finishes an address funding whose asset lock is already tracked (built,
 * broadcast or locked) but whose Platform transition never landed, from
 * whatever stage remains. A lock not yet locked is broadcast again and
 * waits for its proof through the manager's SPV client, so `startSpv`
 * (sync area) must have run, as for
 * {@link fundPlatformAddressesFromAssetLock}.
 * iOS: `platformAddressWallet().resumeFundFromAssetLock(outPointTxid:outPointVout:platformAccountIndex:recipients:signer:)`.
 * Android: `ManagedPlatformWallet.resumeFundFromAssetLock(outPointTxid, outPointVout, platformAccountIndex, recipients, signerHandle, coreSignerHandle)`.
 */
export function resumeFundPlatformAddressesFromAssetLock(
  managerId: ManagerId,
  walletId: WalletId,
  args: ResumeFundPlatformAddressesArgs,
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.resumeFundPlatformAddressesFromAssetLock(managerId, walletId, args));
}

/**
 * {@link resumeFundPlatformAddressesFromAssetLock} to recipients of any
 * address type.
 * iOS: `platformAddressWallet().resumeFundFromAssetLock(outPointTxid:outPointVout:platformAccountIndex:destinations:signer:)`.
 * Android: `ManagedPlatformWallet.resumeFundFromAssetLockToDestinations(...)`.
 */
export function resumeFundPlatformAddressesFromAssetLockToDestinations(
  managerId: ManagerId,
  walletId: WalletId,
  args: ResumeFundPlatformAddressesToDestinationsArgs,
): Promise<PlatformAddressUpdatedBalance[]> {
  return call(() => NativeDashSdkAddresses.resumeFundPlatformAddressesFromAssetLockToDestinations(
    managerId,
    walletId,
    args,
  ));
}

/**
 * {@link resumeFundPlatformAddressesFromAssetLockToDestinations}, returning
 * the updated balances with the evidence of the funding's wait: one step,
 * `address_funding_from_asset_lock`, always `waited`, as for
 * {@link fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult}.
 *
 * What a rejection asks for depends on its `delivery` and `retryable`, which
 * are Rust's; a rejection does not by itself mean the lock can be resumed
 * again. One with `delivery: 'lockHeld'` still holds the lock named in
 * `heldAssetLock`: resume that outpoint rather than building a new lock. The
 * wallet refuses a resume of a lock it does not track (wallet code 23,
 * `notSent`; after a restart this can also be a lock already used) and of a
 * lock that cannot be used again (wallet code 24, `maybeSent`): neither is
 * to be resumed again, and the second does not say whether the funding it
 * was built for went through, so treat that funding as possibly paid and do
 * not pay it again on this signal alone.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `platformAddressWallet().resumeFundFromAssetLockWithWaitResult(...destinations:...)`.
 * Android: `ManagedPlatformWallet.resumeFundFromAssetLockToDestinationsWithWaitResult`.
 */
export function resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ResumeFundPlatformAddressesToDestinationsArgs,
): Promise<WalletWriteResult<PlatformAddressUpdatedBalance[]>> {
  return call(
    () => NativeDashSdkAddresses.resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<PlatformAddressUpdatedBalance[]>>,
  );
}

/**
 * Every asset lock the SDK tracks for the wallet, of every funding type, in
 * the order the store gives them. Read it to follow a funding's progress
 * and to find the locks a funding can be resumed from. These are the rows
 * the SDK stored, which it writes on a best-effort basis: a lock that was
 * broadcast can be missing here (after a failed store and a restart), so a
 * missing row never shows that nothing was sent. Keep the outpoint a
 * rejection names (`DashSdkError.heldAssetLock`) as well.
 * iOS: the wallet's `PersistentAssetLock` rows of the manager's SwiftData
 * container. Android: `DashDatabase.assetLockDao().observeByWallet(walletId)`,
 * its current value.
 */
export function walletAssetLocks(managerId: ManagerId, walletId: WalletId): Promise<AssetLockRow[]> {
  return call(() => NativeDashSdkAddresses.walletAssetLocks(managerId, walletId));
}

// ---------------------------------------------------------------------------
// Post-quantum (P2PQKH) addresses
// ---------------------------------------------------------------------------
//
// Both SDKs store these addresses only on a manager built to (Swift
// `configure(sdk:modelContainer:storesP2pqkhAddresses:)`, Kotlin
// `PlatformWalletManager(..., storesP2pqkhAddresses)`): open the manager with
// `openManager`'s `storesPostQuantumAddresses: true`. Without it the lists
// are empty, the balance is zero and the calls that count, derive, search or
// offer an address reject with the SDK's error. Each Android call but the
// search, which is the manager's, is the `ManagedPlatformWallet` extension of
// the same name; a call that derives passes the manager's
// `mnemonicResolverHandle`.

/**
 * Every post-quantum address the wallet holds, with what Platform is proven
 * to hold for each. No network call and no mnemonic.
 * `p2pqkhAddresses()` in both SDKs (iOS on `platformAddressWallet()`).
 */
export function postQuantumAddresses(managerId: ManagerId, walletId: WalletId): Promise<PostQuantumAddressRecord[]> {
  return call(() => NativeDashSdkAddresses.postQuantumAddresses(managerId, walletId));
}

/**
 * The credits of the wallet's post-quantum addresses as far as proofs have
 * spoken for them. No network call and no mnemonic.
 * `p2pqkhBalance()` in both SDKs (iOS on `platformAddressWallet()`).
 */
export function postQuantumBalance(managerId: ManagerId, walletId: WalletId): Promise<PostQuantumBalance> {
  return call(() => NativeDashSdkAddresses.postQuantumBalance(managerId, walletId));
}

/**
 * The post-quantum addresses whose proven state the wallet holds and the
 * store does not, because a write failed; {@link refreshPostQuantumAddresses}
 * writes them again.
 * `p2pqkhAddressesAwaitingStorage()` in both SDKs (iOS on `platformAddressWallet()`).
 */
export function postQuantumAddressesAwaitingStorage(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<PostQuantumAddress[]> {
  return call(() => NativeDashSdkAddresses.postQuantumAddressesAwaitingStorage(managerId, walletId));
}

/**
 * The post-quantum address to receive at next: the lowest derived one not
 * known to have held credits. Rejects when the wallet holds no unused one
 * (derive more, then ask again) and on a network before protocol version 16.
 * iOS: `platformAddressWallet().p2pqkhReceiveAddress(accountIndex:keyType:)`.
 * Android: `ManagedPlatformWallet.p2pqkhReceiveAddress(accountIndex, keyType)`.
 */
export function postQuantumReceiveAddress(
  managerId: ManagerId,
  walletId: WalletId,
  options: PostQuantumReceiveAddressOptions = {},
): Promise<PostQuantumAddress> {
  return call(() => NativeDashSdkAddresses.postQuantumReceiveAddress(managerId, walletId, options));
}

/**
 * How many post-quantum addresses the wallet should hold and does not, as far
 * as it knows which are used. No mnemonic. For a screen that shows the count:
 * zero does not say that every used address was found. When a wallet is
 * restored or unlocked, call {@link discoverPostQuantumAddresses}, which
 * derives what is missing itself.
 * iOS: `platformAddressWallet().p2pqkhAddressesToDerive(keyType:)`.
 * Android: `ManagedPlatformWallet.p2pqkhAddressesToDerive(keyType)`.
 */
export function postQuantumAddressesToDerive(
  managerId: ManagerId,
  walletId: WalletId,
  options: PostQuantumKeyTypeOptions = {},
): Promise<UInt64String> {
  return call(() => NativeDashSdkAddresses.postQuantumAddressesToDerive(managerId, walletId, options));
}

/**
 * Derives the post-quantum addresses the wallet should hold and does not,
 * stores them, and returns the new ones. Reads the mnemonic (Keychain on
 * iOS, Keystore-wrapped storage on Android), so call it while the device is
 * unlocked.
 *
 * For a screen that needs an address now. When a wallet is restored or
 * unlocked, call {@link discoverPostQuantumAddresses} once instead, and never
 * loop over this call and a sync: a sync can find one of the new addresses
 * used, which makes more due, and when to derive those is Rust's to decide.
 * iOS: `platformAddressWallet().deriveP2pqkhAddresses(keyType:)`.
 * Android: `ManagedPlatformWallet.deriveP2pqkhAddresses(mnemonicResolverHandle, keyType)`.
 */
export function derivePostQuantumAddresses(
  managerId: ManagerId,
  walletId: WalletId,
  options: PostQuantumKeyTypeOptions = {},
): Promise<PostQuantumAddressRecord[]> {
  return call(() => NativeDashSdkAddresses.derivePostQuantumAddresses(managerId, walletId, options));
}

/**
 * Finds every post-quantum address of a wallet that holds or held credits:
 * Rust derives the addresses the wallet lacks, runs a balance pass, and does
 * both again until a pass finds no further address used. A balance sync
 * alone cannot: it can mark an address used, but the addresses after it
 * derive from the mnemonic, which the wallet does not keep.
 *
 * Call it once when a wallet is restored (after `createWallet` with an
 * existing mnemonic) and once each time it is unlocked: after `loadWallets`
 * at an app start, or after `unlockWalletWithMnemonic` for a `hostHeld`
 * wallet. Do not loop over it, or over {@link derivePostQuantumAddresses} and
 * a sync.
 *
 * A search covers every key type a post-quantum address may use, not only
 * `options.keyType`. Once per wallet Rust looks at the first addresses of the
 * key types the wallet does not hold, which reads the mnemonic, and keeps a
 * key type that was used.
 *
 * Only {@link PostQuantumDiscovery.isComplete} says that every address was
 * found, and {@link PostQuantumDiscovery.showsEveryCredit} whether the
 * balance may be short. After any other end, and after a rejection, the
 * wallet keeps what was derived and found, and the same call continues from
 * there.
 *
 * Rust reads the mnemonic at most once, when there first is an address to
 * derive, and holds the seed until the search ends. A wallet that lacks no
 * address, and whose addresses a pass of this session already looked at,
 * costs neither a read of the mnemonic nor a request.
 *
 * It takes several network round trips, and can take minutes. `options.stop`
 * ends it early, for a host that goes to the background; `lockWallet`,
 * closing the manager, a JavaScript reload and `resetPlatformAddressSyncState`
 * end it too, the last as `stopped` or `syncClosed`. On iOS `deleteWallet` and
 * `removeIdentityFromDevice` are refused while a search of the manager runs:
 * stop it and wait for it first. On Android `deleteWallet` stops the wallet's
 * search itself and waits for it, 30 seconds at most.
 *
 * Rejects on a manager opened without `storesPostQuantumAddresses: true`, and
 * when the wallet is not loaded, the mnemonic cannot be read or is another
 * wallet's, the store refuses what was derived or found, or a balance pass
 * fails.
 * iOS: `PlatformWalletManager.discoverP2pqkhAddresses(walletId:keyType:storage:stop:)`.
 * Android: `PlatformWalletManager.discoverP2pqkhAddresses(walletId, keyType, stop)`.
 */
export function discoverPostQuantumAddresses(
  managerId: ManagerId,
  walletId: WalletId,
  options: DiscoverPostQuantumAddressesOptions = {},
): Promise<PostQuantumDiscovery> {
  return runPostQuantumDiscovery(managerId, walletId, options);
}

/**
 * Asks Platform, with a proof, what `addresses` hold now, stores the
 * answer and returns the rows recorded, in no given order. Pass addresses
 * as this module returned them. The node asked learns that they belong
 * together.
 * iOS: `platformAddressWallet().refreshP2pqkhAddresses(_:)`.
 * Android: `ManagedPlatformWallet.refreshP2pqkhAddresses(addresses)`.
 */
export function refreshPostQuantumAddresses(
  managerId: ManagerId,
  walletId: WalletId,
  addresses: PostQuantumAddress[],
): Promise<PostQuantumAddressRecord[]> {
  return call(() => NativeDashSdkAddresses.refreshPostQuantumAddresses(managerId, walletId, addresses));
}

// ---------------------------------------------------------------------------
// Address queries
// ---------------------------------------------------------------------------

/**
 * The storage bytes of the Platform address `bech32m` spells, of any type.
 * Either HRP is accepted whatever the network; the string is passed as it
 * is. No network call.
 * iOS: `PlatformAddressText.storageBytes(fromBech32m:)`. Android:
 * `PlatformAddressText.storageBytes(bech32m)`.
 */
export function platformAddressStorageBytes(bech32m: string): Promise<Hex> {
  return call(() => NativeDashSdkAddresses.platformAddressStorageBytes(bech32m));
}

/**
 * The balance and nonce of one Platform address, given as its storage
 * bytes, as Platform proves them; `null` when Platform has no such address.
 * iOS: `SDK.addresses.getInfo(addressBytes:)`. Android:
 * `Sdk.addresses.fetchInfo(address)`, whose JSON is read here (an entry
 * with `found: false` is `null`, as on iOS).
 */
export function getAddressInfo(managerId: ManagerId, address: Hex): Promise<PlatformAddressInfo | null> {
  return call(() => NativeDashSdkAddresses.getAddressInfo(managerId, address));
}

/**
 * The balances and nonces of several Platform addresses (storage bytes,
 * types may be mixed). An empty list resolves an empty list. On iOS the
 * entries come in no given order (the Swift SDK keys them by address); on
 * Android in Rust's order.
 * iOS: `SDK.addresses.getInfos(addressesBytesList:)`. Android: `Sdk.addresses.fetchInfos(addresses)`.
 */
export function getAddressInfos(managerId: ManagerId, addresses: Hex[]): Promise<PlatformAddressInfoEntry[]> {
  return call(() => NativeDashSdkAddresses.getAddressInfos(managerId, addresses));
}

/**
 * The public keys Platform addresses (storage bytes) have stored, verified
 * against a proof: one entry per distinct address, in Rust's order. An
 * empty list rejects (a node refuses a proved request without addresses),
 * and so does a network before protocol version 16.
 * iOS: `SDK.addresses.getPublicKeys(addressesBytesList:)`. Android: `Sdk.addresses.fetchPublicKeys(addresses)`.
 */
export function getAddressPublicKeys(managerId: ManagerId, addresses: Hex[]): Promise<AddressPublicKeyEntry[]> {
  return call(() => NativeDashSdkAddresses.getAddressPublicKeys(managerId, addresses));
}

// ---------------------------------------------------------------------------
// Address sync queries
// ---------------------------------------------------------------------------

/**
 * The address tree's trunk state: the addresses found at its top levels and
 * the subtrees that need a branch query.
 * iOS: `SDK.addresses.getTrunkState()`. Android: `Sdk.addressSync.trunkState()`.
 */
export function getAddressTrunkState(managerId: ManagerId): Promise<AddressTrunkState> {
  return call(() => NativeDashSdkAddresses.getAddressTrunkState(managerId));
}

/**
 * One branch of the address tree under a leaf boundary of the trunk,
 * checked against its hash at the trunk's checkpoint height.
 * iOS: `SDK.addresses.getBranchState(key:depth:expectedHash:checkpointHeight:)`.
 * Android: `Sdk.addressSync.branchState(key, depth, expectedHash, checkpointHeight)`.
 */
export function getAddressBranchState(managerId: ManagerId, args: AddressBranchStateArgs): Promise<AddressBranchState> {
  return call(() => NativeDashSdkAddresses.getAddressBranchState(managerId, args));
}

/**
 * The depth to pass to {@link getAddressBranchState} for a leaf boundary of
 * about `estimatedCount` elements (`"0"` when unknown), as Rust decides it.
 * iOS: `SDK.addresses.branchQueryDepth(estimatedCount:)`. Android: `Sdk.addressSync.branchQueryDepth(estimatedCount)`.
 */
export function addressBranchQueryDepth(managerId: ManagerId, estimatedCount: UInt64String): Promise<number> {
  return call(() => NativeDashSdkAddresses.addressBranchQueryDepth(managerId, estimatedCount));
}

/**
 * The balance changes of every address from `startHeight` (one server page).
 * iOS: `SDK.addresses.getRecentBalanceChanges(startHeight:)`. Android:
 * `Sdk.addressSync.recentBalanceChanges(startHeight)`.
 */
export function getRecentAddressBalanceChanges(
  managerId: ManagerId,
  startHeight: UInt64String,
): Promise<AddressBlockBalanceChanges[]> {
  return call(() => NativeDashSdkAddresses.getRecentAddressBalanceChanges(managerId, startHeight) as Promise<
    AddressBlockBalanceChanges[]
  >);
}

/**
 * The compacted balance changes of every address from `startBlockHeight`
 * (at most one server page).
 * iOS: `SDK.addresses.getCompactedBalanceChanges(startBlockHeight:)`.
 * Android: `Sdk.addressSync.compactedBalanceChanges(startBlockHeight)`.
 */
export function getCompactedAddressBalanceChanges(
  managerId: ManagerId,
  startBlockHeight: UInt64String,
): Promise<AddressCompactedBlockRange[]> {
  return call(() => NativeDashSdkAddresses.getCompactedAddressBalanceChanges(managerId, startBlockHeight) as Promise<
    AddressCompactedBlockRange[]
  >);
}
