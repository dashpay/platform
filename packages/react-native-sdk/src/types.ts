/**
 * Public types of `@dashevo/react-native-sdk`.
 *
 * Encoding rules for every value that crosses the bridge:
 *
 * - **Bytes** (ids, addresses, hashes, proofs) are lowercase hexadecimal
 *   strings with no `0x` prefix.
 * - **Every 64-bit quantity** (credits, revisions, block heights, note counts,
 *   store positions, durations and timestamps) is a decimal string, because a
 *   JavaScript number is exact only up to 2^53 - 1. One DASH is 10^11 credits,
 *   so an amount above about 90,072 DASH would not survive as a number.
 * - Account numbers, indexes, limits and page counts, which the SDKs hold in
 *   32 bits, are numbers.
 *
 * This package does not check lengths, ranges or formats. The Swift and Kotlin
 * SDKs do, and their errors reach JavaScript as {@link DashSdkErrorInfo}.
 */

import type { BatchStateBeforeBlock } from './tokens';

/**
 * The networks this version supports. Which devnet a manager opens is said by
 * {@link OpenManagerOptions.devnet}; the calls that take a network for an
 * address format need no more than `devnet`. Regtest is left out.
 */
export type Network = 'mainnet' | 'testnet' | 'devnet';

/**
 * Bytes as a hexadecimal string, two characters per byte. Native always
 * returns lowercase, and accepts either letter case as an argument.
 */
export type Hex = string;

/** An unsigned 64-bit integer as a decimal string, for example `"100000000000"`. */
export type UInt64String = string;

/** An amount of credits as a decimal string. 1,000 credits are one duff; 10^11 credits are one DASH. */
export type Credits = UInt64String;

/** An opaque handle to an open wallet manager, issued by {@link openManager}. */
export type ManagerId = string;

/** A 32-byte wallet id, as hex. */
export type WalletId = Hex;

/** A 32-byte identity id, as hex. */
export type IdentityId = Hex;

/**
 * A 32-byte Core transaction id as hex in display order: the order block
 * explorers, Dash Core and the DashPay payments list show, which is the
 * reverse of the bytes on the wire. Every txid the package returns is in
 * this order, and every call that takes a txid expects it. A Core block
 * hash (`StoredTransaction.blockHash`) is written the same way. A
 * masternode's `proTxHash` is not: it is its key on Platform and keeps the
 * wire order the voting calls take.
 */
export type Txid = Hex;

/** A raw 43-byte Orchard address (11-byte diversifier, 32-byte transmission key), as hex. */
export type ShieldedAddress = Hex;

/**
 * Where the SDK takes the quorum keys it verifies proofs with. Both SDKs
 * accept these two at construction.
 *
 * - `trusted`: the trusted quorum service only.
 * - `adaptive`: the trusted service until the manager's own SPV client has
 *   synced, then SPV, and the trusted service for any key SPV cannot serve.
 */
export type ContextProvider = 'trusted' | 'adaptive';

/**
 * Android only: how the Kotlin SDK's `WalletStorage` wraps identity private
 * keys (Kotlin `KeySecurityPolicy`). Choose it once per install: keys stored
 * under one policy cannot be read under the other. The module refuses another
 * policy only within one process: after a restart it does not check, and the
 * keys stored under the earlier policy can no longer be decrypted. See the
 * README before choosing.
 *
 * - `authGated` (`AUTH_GATED`): every signing decrypt needs device
 *   authentication within 30 seconds.
 * - `deviceBound` (`DEVICE_BOUND`): device-bound, non-exportable, no
 *   authentication prompt; the host gates access itself.
 */
export type AndroidKeySecurityPolicy = 'authGated' | 'deviceBound';

/**
 * The devnet {@link openManager} opens. The SDKs keep their stored rows by
 * network, and every devnet is the one network `devnet` there: rows of one
 * devnet show up when another is opened over the same store. So before
 * opening another devnet, delete this one's wallets and clear the app's data.
 * Give each devnet its own shielded store (`configureShielded`) and SPV folder
 * (`startSpv`).
 *
 * A separate `iosStorePath` per devnet does not separate the Keychain. A
 * phrase has the same wallet id on every devnet, so deleting the wallet on one
 * deletes its mnemonic and keys for the others: never use one phrase on two
 * devnets in the same app.
 */
export interface DevnetOptions {
  /**
   * The devnet's name, for example `mezcal` (dashd's `-devnet=<name>`). SPV
   * announces it to the devnet's peers, which refuse a client without it. The
   * SDK refuses a name that cannot be one, such as `mainnet`.
   */
  name: string;
  /**
   * The base URL of the devnet's quorum service, without a trailing slash. The
   * SDK reads the quorum keys and the DAPI nodes from it. Omitted: the SDK's
   * own URL for the name, `https://quorums.<name>.networks.dash.org`.
   */
  quorumUrl?: string;
}

/** Options for {@link openManager}. */
export interface OpenManagerOptions {
  /** The network the manager is locked to. */
  network: Network;
  /**
   * Which devnet to open. Required with `network: 'devnet'`, refused with a
   * `bridge` error on the other networks.
   */
  devnet?: DevnetOptions;
  /** Omitted: the SDK's own default, `adaptive` in both SDKs. */
  contextProvider?: ContextProvider;
  /**
   * iOS only: the file path of the SwiftData store
   * (`DashModelContainer.create(url:)`). Omitted: the store at the SDK's
   * default location (`DashModelContainer.create()`). Android ignores it: the
   * Kotlin SDK's Room database has a fixed name in the app's database folder.
   */
  iosStorePath?: string;
  /**
   * Whether the manager stores the wallets' own post-quantum (P2PQKH)
   * Platform addresses. iOS: passed to
   * `PlatformWalletManager.configure(sdk:modelContainer:storesP2pqkhAddresses:)`;
   * Android: to `PlatformWalletManager(..., storesP2pqkhAddresses)`.
   * Omitted: the SDK's own default, which stores none, so the post-quantum
   * address calls of `addresses.ts` find no addresses and derive none.
   */
  storesPostQuantumAddresses?: boolean;
  /**
   * Android only, passed to `WalletStorage(context, policy)`. Omitted: the
   * Kotlin SDK's default, `authGated`. iOS ignores it. The module passes the
   * Kotlin manager no `BiometricGate`, so it never shows a prompt: under
   * `authGated`, signing outside the 30 seconds after a device unlock or
   * authentication rejects.
   */
  androidKeySecurityPolicy?: AndroidKeySecurityPolicy;
}

/**
 * Where a wallet's mnemonic lives once {@link createWallet} has returned.
 *
 * - `stored`: the SDK keeps its own encrypted copy (Keychain on iOS,
 *   Keystore-wrapped storage on Android). Calls that derive or sign from the
 *   mnemonic work after every app start with no step from the host.
 * - `hostHeld`: the SDK writes no mnemonic. The native module holds the phrase
 *   in memory, for this process only. After an app start, {@link loadWallets}
 *   lists the wallet without a mnemonic, and every call that derives or signs
 *   from it rejects as for a wallet that has none until
 *   {@link unlockWalletWithMnemonic} hands the phrase over again. For a host that keeps
 *   the mnemonic in its own encrypted store and does not want a second copy.
 *
 * Identity private keys are not covered: the SDKs store those in the Keychain
 * and in Keystore-wrapped storage under either value.
 */
export type MnemonicStorage = 'stored' | 'hostHeld';

/** Options for {@link createWallet}. */
export interface CreateWalletOptions {
  /** The BIP-39 mnemonic. Where it lives afterwards is {@link CreateWalletOptions.mnemonicStorage}. */
  mnemonic: string;
  /** Omitted: `stored`. */
  mnemonicStorage?: MnemonicStorage;
  /** A label stored with the wallet. */
  name?: string;
  /**
   * The SPV scan start height. Omitted: the current chain tip, for a newly
   * generated mnemonic. `0`: scan from genesis, for a restored mnemonic.
   */
  birthHeight?: number;
}

/** Options for {@link discoverIdentities}. Each omitted field takes the SDK's default. */
export interface DiscoverIdentitiesOptions {
  /** The first identity slot to probe. */
  startIndex?: number;
  /** How many empty slots in a row end the scan. */
  gapLimit?: number;
}

/** One result of {@link searchNames}. */
export interface DpnsSearchResult {
  /** The full name, with its domain: `alice.dash`. */
  fullName: string;
  identityId: IdentityId;
}

/**
 * A DashPay profile. Every field is optional on the network; a field the
 * profile does not publish is `null`. Addresses are in their stored form;
 * {@link paymentAddressString} renders them.
 */
export interface DashPayProfile {
  /** Up to 25 characters. Free text, not unique: never use it in place of the name. */
  displayName: string | null;
  /** Up to 140 characters. */
  publicMessage: string | null;
  /** Up to 2,048 characters. */
  avatarUrl: string | null;
  /** 32 bytes: SHA-256 of the avatar image. */
  avatarHash: Hex | null;
  /** 8 bytes: perceptual hash (dHash) of the avatar. */
  avatarFingerprint: Hex | null;
  /** 21 bytes: type byte and HASH160 of a Core address. */
  corePaymentAddress: Hex | null;
  /**
   * A Platform address: 21 bytes for P2PKH or P2SH, 33 for a post-quantum
   * address. A profile that publishes both carries the post-quantum one here.
   */
  platformPaymentAddress: Hex | null;
  /** 43 bytes: a raw Orchard address. */
  shieldedAddress: ShieldedAddress | null;
}

/** Which of a profile's payment addresses a value is. */
export type PaymentAddressKind = 'core' | 'platform' | 'shielded';

/** What backs one account's shielded balance. For diagnostics only; read `established`. */
export type ShieldedBalanceSource = 'noHistory' | 'restored' | 'scannedThisSession';

/** One bound shielded account in a {@link ShieldedBalanceState} of kind `ready`. */
export interface ShieldedAccountBalance {
  /** The ZIP-32 account number. */
  account: number;
  /** Credits a send from this account can select now. A balance only when `established`. */
  spendableCredits: Credits;
  /**
   * Credits of the account's unspent notes held by payments that are not settled yet: one in
   * progress, or one that may have been sent and is sent again by later syncs. Not in
   * `spendableCredits`, and not gone: a shielded sync spends them or makes them spendable again.
   * Show them next to the balance when not zero.
   */
  reservedCredits: Credits;
  /** Whether `spendableCredits` is a known amount. Rust decides it. */
  established: boolean;
  /** The account's scan coverage; `null` when no completed scan is known. */
  lastScannedIndex: UInt64String | null;
  source: ShieldedBalanceSource;
}

/**
 * A wallet's shielded balance state as Rust last emitted it.
 *
 * - `unbound`: no shielded accounts are bound. Not a known zero.
 * - `restoreIncomplete`: accounts are bound but their ledger is not available yet.
 * - `ready`: the balance. `ordinarySpendableCredits` is the wallet's balance
 *   only when `ordinaryBalanceEstablished` is true; otherwise there is no
 *   balance to show yet.
 */
export type ShieldedBalanceState =
  | { kind: 'unbound' }
  | { kind: 'restoreIncomplete' }
  | {
    kind: 'ready';
    /** Spendable credits of the ordinary accounts; identity accounts are not included. */
    ordinarySpendableCredits: Credits;
    /** Credits of the ordinary accounts held by payments that are not settled yet; not in the spendable credits. */
    ordinaryReservedCredits: Credits;
    ordinaryBalanceEstablished: boolean;
    /** Every bound account, identity accounts included. */
    accounts: ShieldedAccountBalance[];
  };

/** The latest shielded balance update Rust emitted for one wallet. */
export interface ShieldedBalanceUpdate {
  walletId: WalletId;
  /** Starts at 1 per wallet and increases for the life of the native manager. A higher revision was emitted later. */
  revision: UInt64String;
  state: ShieldedBalanceState;
}

/** The recipient of a shielded tip: the identity a name resolved to and the shielded address its profile publishes. */
export interface ShieldedTipRecipient {
  identityId: IdentityId;
  address: ShieldedAddress;
}

/**
 * How the recipient {@link reviewShieldedTip} found compares with the one this
 * wallet last confirmed for the name from the same payer.
 *
 * - `new`: none was confirmed before, and no earlier tip to it may have been paid.
 * - `unchanged`: the same identity and address.
 * - `changed`: the name now resolves to another identity, or its profile
 *   publishes another address. `previous` is the one confirmed before, or the
 *   one an earlier tip may have been paid to when the wallet cannot tell
 *   whether it was; do not call it confirmed.
 * - `maybePaid`: an earlier tip from this payer may have been paid to
 *   `recipient`, the one the name pays now, and the wallet can no longer tell
 *   whether it was. Show that it may have gone, and send again only on the
 *   user's confirmation.
 */
export type ShieldedTipRecipientChange =
  | { kind: 'new' }
  | { kind: 'unchanged' }
  | { kind: 'changed'; previous: ShieldedTipRecipient }
  | { kind: 'maybePaid'; recipient: ShieldedTipRecipient };

/** The result of {@link reviewShieldedTip}. */
export interface ShieldedTipReview {
  recipient: ShieldedTipRecipient;
  change: ShieldedTipRecipientChange;
  /**
   * A saved payment to this recipient may still execute, so a send now would
   * be refused. `false` does not mean an earlier payment failed, and it does
   * not report a tip that is still being sent, so a send can still be refused
   * with wallet code 85 after a review that said `false`.
   */
  unresolved: boolean;
}

/**
 * The shielded account that pays a tip.
 *
 * - `identity`: the identity's own shielded account.
 * - `account`: an account by number.
 */
export type ShieldedTipSource =
  | { kind: 'identity'; identityId: IdentityId }
  | { kind: 'account'; account: number };

/**
 * What an identity's own shielded account can pay.
 *
 * - `unverified`: the seed has not proved in this session which account is
 *   the identity's; {@link prepareShieldedIdentityAddress} proves it.
 * - `unavailable`: the account is proved but its ledger is not established
 *   yet. Not a known zero.
 * - `available`: the account and its spendable credits, without the notes
 *   pending spends reserve.
 */
export type ShieldedIdentityBalance =
  | { kind: 'unverified' }
  | { kind: 'unavailable'; account: number }
  | { kind: 'available'; account: number; credits: Credits };

/**
 * Whom an identity gave the address a payment was paid to. It names who was
 * given the address, not who paid: anyone who has learned an address can pay it.
 *
 * - `other`: no contact request carried it, as the address the identity's
 *   profile publishes: a tip.
 * - `contact`: the identity gave it this contact.
 * - `unknownContact`: the identity gave it a contact, which the wallet cannot
 *   name: the requests the identity sent were not all read since the app
 *   started, or a newer request took the place of the one that carried it.
 */
export type PaidShieldedAddress =
  | { kind: 'other' }
  | { kind: 'contact'; contactId: IdentityId }
  | { kind: 'unknownContact' };

/** One payment an identity received in its own shielded account. */
export interface ReceivedShieldedPayment {
  /** 32 bytes: one of the `noteCommitments` of its {@link ShieldedActivityEntry}. */
  noteCommitment: Hex;
  /** Whom the address it was paid to was given to. */
  paidTo: PaidShieldedAddress;
  credits: Credits;
  /**
   * The height the scan had reached when it found the payment. The payment is in
   * that block or an earlier one: not the height it was made at.
   */
  seenAtHeight: UInt64String;
  /**
   * When the wallet first saw it, in milliseconds since the Unix epoch, or
   * `null` when it does not know, as for what a restored wallet's first scan
   * finds.
   */
  firstSeenMs: UInt64String | null;
  /** Whether the scan saw it spent. */
  isSpent: boolean;
  /**
   * Whether it cannot be spent on its own: a shielded transfer of it alone would
   * cost at least what it holds.
   */
  needsOthersToSpend: boolean;
}

/** The result of {@link receivedShieldedPayments}. */
export interface ReceivedShieldedPayments {
  /**
   * Whether the account was scanned or restored. Until it was, an empty list does
   * not mean that nothing was received.
   */
  isEstablished: boolean;
  /**
   * Whether the seed proved in this session that the account is the identity's
   * ({@link prepareShieldedIdentityAddress}). Until it did, only the payments to a
   * known contact's address are listed.
   */
  isAccountProved: boolean;
  /**
   * Whether the wallet can name the contact of every payment it found to an
   * address given to one. While it cannot, a contact may have paid more than the
   * payments listed as theirs: the others are listed as `unknownContact`, and
   * left out while the account is not proved. So do not say then that a contact
   * paid nothing. `syncKeyExchangeContactRequests` reads the requests that can
   * tell.
   */
  isEveryContactKnown: boolean;
  /**
   * The fee of a shielded transfer that spends one payment: what
   * `needsOthersToSpend` compares with.
   */
  loneTransferFee: Credits;
  /**
   * What a shielded transfer of all the account can send now would deliver, its
   * fee taken: `"0"` when the fee takes all of it, when pending spends hold the
   * notes, and while the account is not proved.
   *
   * Priced, as `loneTransferFee` is, at the protocol version the SDK builds at.
   * While the network is verified to run another one (a pinned SDK, or a network
   * newer than this SDK), a transfer of it is refused with nothing sent.
   */
  movableCredits: Credits;
  /** The listed payments to an address given to a contact that are not spent. */
  unspentFromContacts: Credits;
  /** The one found last in the note tree first. */
  payments: ReceivedShieldedPayment[];
}

/**
 * One entry of a wallet's shielded activity: the record both SDKs keep of a
 * shielded operation (a shield, a payment sent or received, a tip, a private
 * contact request). The numbers are the ones Rust writes; this package does
 * not rename them.
 *
 * A payment is recorded before it is broadcast, as pending, and the same
 * entry (same `account` and `entryId`) later becomes confirmed, failed or
 * unknown, so this is where the outcome of an earlier payment is read.
 */
export interface ShieldedActivityEntry {
  /** The shielded account the entry belongs to. */
  account: number;
  /**
   * 32 bytes. Unique per account, not per wallet: a transfer between two
   * accounts of one wallet is one entry on each with the same id.
   */
  entryId: Hex;
  /**
   * Rust's `ShieldedActivityKind` tag: 0 shield, 1 shield from an asset lock,
   * 2 received, 3 sent, 4 unshield, 5 withdrawal, 6 identity create,
   * 7 shielded spend of a kind not known, 8 shield from an identity,
   * 9 identity top-up, 10 token purchase, 11 token shielded transfer,
   * 12 token unshield, 13 private document create, 14 private contact request.
   */
  kind: number;
  /** 0 in, 1 out, 2 to the wallet itself. */
  direction: number;
  /** 0 pending, 1 confirmed, 2 failed, 3 unknown. */
  status: number;
  /**
   * The principal, in credits. For kinds 11 and 12 it is in the token's
   * smallest unit; for kinds 13 and 14 it is the fee, the same number as `fee`.
   */
  amount: UInt64String;
  /** The fee in credits, or `null` when it is not known. */
  fee: Credits | null;
  /** `null` while pending, and for every entry rebuilt from a scan on a restored wallet. */
  blockHeight: UInt64String | null;
  /** When it was recorded, in milliseconds since the Unix epoch. `"0"` means unknown, never the epoch. */
  createdAtMs: UInt64String;
  /** The identity the kind concerns (created, debited or credited), or `null`. */
  identityId: IdentityId | null;
  /**
   * The other party, or `null`: a 43-byte shielded address, a Platform
   * address, a Core script, or a 32-byte id (the token for kinds 10 to 12, the
   * data contract for 13, the recipient identity for 14).
   */
  counterparty: Hex | null;
  /**
   * The 36-byte memo as stored, or `null` when the entry has none. Show
   * `memoText` instead when it is not `null`.
   */
  memo: Hex | null;
  /**
   * The memo's text, read by the wallet: the text of a text memo, or of a
   * payment reference that is text; `null` when there is none, and `memo`
   * then holds its bytes.
   */
  memoText: string | null;
  /**
   * The commitments of the notes the entry made that the wallet can see. A
   * received payment's says which entry a {@link ReceivedShieldedPayment} is.
   */
  noteCommitments: Hex[];
}

/**
 * The result of {@link dashPaySyncNow}. All three fields zero means no pass
 * ran because one was already running.
 */
export interface DashPaySyncSummary {
  /** Wallets whose DashPay sync succeeded in this pass. */
  success: number;
  /** Wallets whose DashPay sync failed in this pass. */
  errors: number;
  /** When the pass ended, in seconds since the Unix epoch; `"0"` when no pass ran. */
  syncUnixSeconds: UInt64String;
}

/** Arguments of {@link sendShieldedTip}. */
export interface SendShieldedTipArgs {
  walletId: WalletId;
  source: ShieldedTipSource;
  /** `alice` or `alice.dash`. */
  username: string;
  /** The recipient {@link reviewShieldedTip} returned, unchanged. */
  expectedRecipient: ShieldedTipRecipient;
  /** When the tip starts from a saved contact, the contact's identity id. */
  contactIdentityId?: IdentityId;
  /** The amount {@link parseShieldedTipAmount} returned. */
  amount: Credits;
  /** Up to 32 bytes of UTF-8. */
  memo?: string;
}

/** Arguments of {@link shieldedTransfer}. */
export interface ShieldedTransferArgs {
  walletId: WalletId;
  /** The shielded account that pays. */
  account: number;
  recipient: ShieldedAddress;
  amount: Credits;
  /** Up to 32 bytes of UTF-8. */
  memo?: string;
}

/** Arguments of {@link shieldFromPlatformAddress}. */
export interface ShieldFromPlatformAddressArgs {
  walletId: WalletId;
  /** The shielded account credited. */
  shieldedAccount: number;
  /** The Platform payment account debited. */
  paymentAccount: number;
  amount: Credits;
}

/** Arguments of {@link shieldFromIdentity}. */
export interface ShieldFromIdentityArgs {
  walletId: WalletId;
  /** The shielded account credited. */
  shieldedAccount: number;
  /** The identity whose credits are debited. */
  identityId: IdentityId;
  amount: Credits;
}

/**
 * Which contact request of DashPay's older types is wanted: the user's to say.
 *
 * - `first`: the first one to the contact. One already sent, of any type and from any
 *   device with this wallet's phrase, is the answer, and nothing is published or paid.
 * - `again`: another one, the repair for a contact whose payments do not arrive. It is
 *   published or paid again: send it only on the user's explicit wish, and never as a
 *   retry. It carries the same Core key as the one before it; only the shielded address in
 *   it is new. One sent meanwhile, by another device or by a call whose answer was lost, is
 *   the answer, and nothing is published or paid.
 *
 * Swift and Kotlin `ContactRequestIntent`.
 */
export type ContactRequestIntent = 'first' | 'again';

/**
 * How a send of one of DashPay's older contact requests ended.
 *
 * - `sent`: this call sent the request.
 * - `alreadySent`: a request was sent before, which can be of another type. Nothing was
 *   published or paid.
 *
 * Swift and Kotlin `ContactRequestOutcome`.
 */
export type ContactRequestOutcome = 'sent' | 'alreadySent';

/**
 * Why a contact request of DashPay's older types went out without the sender's
 * shielded address ({@link MissingShieldedAddress}).
 *
 * - `networkDoesNotCarryIt`: the network's contact requests do not carry one yet.
 * - `builtWithoutShielded`: the native library was built without shielded support.
 * - `shieldedNotSetUp`: the wallet's shielded side was not set up when the request was
 *   sent (`bindShielded`). Another request sent once it is can carry the address.
 * - `identityNotProved`: the wallet could not prove that the identity is its own. Finding
 *   the identity again helps where the wallet holds it at a wrong index, and then another
 *   request carries the address.
 * - `identityChanged`: the identity moved to another index in the wallet while the address was derived.
 *   Another request carries it.
 * - `noShieldedAccount`: the identity's index is past the ones that have a shielded account.
 * - `notWanted`: the user chose not to give one ({@link ShieldedAddressChoice}).
 *
 * Swift and Kotlin `MissingShieldedAddress.Reason`.
 */
export type MissingShieldedAddressReason =
  | 'networkDoesNotCarryIt'
  | 'builtWithoutShielded'
  | 'shieldedNotSetUp'
  | 'identityNotProved'
  | 'identityChanged'
  | 'noShieldedAccount'
  | 'notWanted';

/**
 * Whether a contact request of DashPay's older types, a reply included, gives the contact a
 * shielded address of the sender to pay them at privately. For that one request: a contact
 * can still pay an address that an earlier request gave them, or one on the sender's
 * profile. A request through a key exchange always gives one, so its calls take no choice.
 *
 * - `give`: the request carries one wherever the wallet can. The default.
 * - `leaveOut`: it carries none, and says so with the reason `notWanted`.
 *
 * Swift and Kotlin `ShieldedAddressChoice`.
 */
export type ShieldedAddressChoice = 'give' | 'leaveOut';

/**
 * Why a contact request of DashPay's older types, a reply included, went out without the
 * sender's shielded address, so that the contact has none of theirs to pay them at
 * privately. The request was sent all the same. One through a key exchange is never sent
 * without the address. Swift and Kotlin `MissingShieldedAddress`.
 */
export interface MissingShieldedAddress {
  reason: MissingShieldedAddressReason;
  /**
   * Whether there is nothing to tell the user: that is so for every request this wallet
   * sends, on this network and with this library, or the user asked for it. Rust decides:
   * do not derive it from `reason`.
   */
  isExpected: boolean;
}

/** What a send of one of DashPay's older contact requests came to. Kotlin `ContactRequestResult`. */
export interface ContactRequestResult {
  outcome: ContactRequestOutcome;
  /**
   * Why the request this call sent carries no shielded address of the sender. `null` where
   * it carries one, and with `alreadySent`.
   */
  missingShieldedAddress: MissingShieldedAddress | null;
}

/**
 * What an accept with a reply of DashPay's older types came to. The contact is the pair of
 * ids the caller passed. Swift and Kotlin `AcceptedContactRequest`.
 */
export interface AcceptedContactRequest {
  /**
   * Why the reply this call sent carries no shielded address of the accepting identity.
   * `null` where it carries one, and where the call sent no reply but found the one sent
   * before.
   */
  missingShieldedAddress: MissingShieldedAddress | null;
}

/** Arguments of {@link sendContactRequest}. */
export interface SendContactRequestArgs {
  senderId: IdentityId;
  recipientId: IdentityId;
  intent: ContactRequestIntent;
  /** Encrypted by the SDK. */
  accountLabel?: string;
  /** From the recipient's auto-accept QR code. */
  autoAcceptProof?: Hex;
  /** Whether the request gives the recipient a shielded address. Omitted: `give`. */
  shieldedAddress?: ShieldedAddressChoice;
}

/** Arguments of {@link sendPrivateContactRequest}. */
export interface SendPrivateContactRequestArgs extends SendContactRequestArgs {
  /** The shielded account that pays for the request. */
  account: number;
}

/** An identity's contact lists, read from the wallet's local state. */
export interface ContactLists {
  /** Senders of incoming requests. */
  incoming: IdentityId[];
  /** Recipients of sent requests. */
  outgoing: IdentityId[];
  /** Established contacts. */
  established: IdentityId[];
}

/** How an identity and one contact exchanged private contact requests. */
export interface PrivateContactInfo {
  /** The contact's request came privately, so accepting it replies privately. */
  receivedPrivately: boolean;
  /** This identity's request to the contact went privately. */
  sentPrivately: boolean;
  /** The 43-byte address the contact asked to be paid at privately, once a private sync has read it. */
  shieldedAddress: ShieldedAddress | null;
}

/** What one pass over DashPay's private contact request store did. */
export interface PrivateContactSyncReport {
  /** Requests the pass ingested, received and sent, including ones already held. */
  requestCount: number;
  pagesRead: number;
  /** Entries that opened for one of the wallet's identities but were refused. */
  rejectedCount: number;
  /** The store position the pass stopped at. */
  nextPosition: UInt64String;
  /** Whether the pass read to the store's last entry. When false, sync again. */
  complete: boolean;
  /** Identities whose ingest did not reach disk; the next pass reads their entries again. */
  unpersistedIdentityCount: number;
}

/**
 * What a {@link PendingOperation} does. Branch on `kind`, with a default: a
 * later version can name kinds that are `unknown` here.
 *
 * `unknown` is a kind the SDK has no case for, by the number `tag` the wallet
 * keeps it under. On both platforms that is an identity registration paid by an
 * asset lock (3), and a kind a newer version of the wallet recorded.
 *
 * On Android it is more: the Kotlin SDK has a case for the first two kinds
 * only, so the others arrive there as `unknown` with the `tag` 16
 * (`identityCreditTransfer`), 17 (`identityCreditTransferToAddresses`), 19
 * (`platformAddressTransfer`), 20 (`platformAddressWithdrawal`), 21
 * (`shieldFromAddresses`) or 23 (`shieldFromIdentity`), and without their
 * identities. Everything else in the row is the same.
 *
 * With `tag` 0 and the status `unreadable`, the wallet cannot read the record at
 * all, on both platforms: see {@link PendingOperationStatus}.
 */
export type PendingOperationKind =
  /** A top-up of `identityId` from Platform addresses. */
  | { kind: 'identityTopUpFromAddresses'; identityId: IdentityId }
  /** A withdrawal of the credits of `identityId` to a Core address. */
  | { kind: 'identityCreditWithdrawal'; identityId: IdentityId }
  /** A transfer of the credits of `identityId` to the identity `recipientId`. */
  | { kind: 'identityCreditTransfer'; identityId: IdentityId; recipientId: IdentityId }
  /** A transfer of the credits of `identityId` to Platform addresses. */
  | { kind: 'identityCreditTransferToAddresses'; identityId: IdentityId }
  /** A transfer from Platform addresses of the wallet to other ones. */
  | { kind: 'platformAddressTransfer' }
  /** A withdrawal from Platform addresses of the wallet to Core. */
  | { kind: 'platformAddressWithdrawal' }
  /** A shield from Platform addresses of the wallet. */
  | { kind: 'shieldFromAddresses' }
  /** A shield of the credits of `identityId`. */
  | { kind: 'shieldFromIdentity'; identityId: IdentityId }
  | { kind: 'unknown'; tag: number };

/**
 * Where a {@link PendingOperation} stands. Branch on `kind`, with a default.
 * `unknown` is a status the Kotlin SDK has no case for, by its number `raw`;
 * iOS never sends it.
 */
export type PendingOperationStatus =
  /** Recorded, and nothing was sent: it is being signed now. */
  | { kind: 'recorded' }
  /** Sent, or possibly sent, and its outcome is not known yet. */
  | { kind: 'dispatched' }
  /** It executed, by `height`. */
  | { kind: 'landed'; height: UInt64String }
  /**
   * It failed in a block, by `height`, with the error `code`, and paid for it.
   * With a `code` of 0 the error is not known, and `height` can be that of a
   * later block.
   */
  | { kind: 'failedPaid'; height: UInt64String; code: number }
  /** It did not execute and never will. */
  | { kind: 'cannotLand' }
  /**
   * Its inputs were used up by `height`, and the wallet could not tell whether
   * this operation was the one that used them.
   */
  | { kind: 'unattributed'; height: UInt64String }
  /** The user gave up on it. It may have executed, or may still execute. */
  | { kind: 'abandoned' }
  /**
   * This version of the wallet cannot read the record, or where it stands. It
   * does not look for the outcome. When the record cannot be read at all, its
   * `kind` is `unknown` with `tag` 0, `createdAtUnixSeconds` is `"0"`,
   * `lastAttemptAtUnixSeconds` is `null` and `rebroadcasts` is 0: these say
   * nothing about when or whether it was sent. Given up, such a record is
   * removed from the list.
   */
  | { kind: 'unreadable' }
  | { kind: 'unknown'; raw: number };

/**
 * One operation the wallet sent, or possibly sent, without seeing its outcome,
 * or one it closed lately. Every field is the wallet's own. Swift and Kotlin
 * `PendingOperation`.
 */
export interface PendingOperation {
  /**
   * The operation's id, 16 bytes. The message of wallet codes 101 and 102
   * names it.
   */
  id: Hex;
  walletId: WalletId;
  kind: PendingOperationKind;
  status: PendingOperationStatus;
  /**
   * Whether it still holds what it reserved: while it does, the same operation
   * and any spend from its inputs are refused.
   */
  isOpen: boolean;
  /** Whether its outcome is written to the wallet's state. */
  outcomeApplied: boolean;
  /**
   * Whether the wallet stopped sending it again. The wallet still looks for its
   * outcome, and the operation still holds what it reserved.
   */
  isStalled: boolean;
  /** Whether {@link abandonPendingOperation} takes it. */
  canAbandon: boolean;
  /** When it was recorded. */
  createdAtUnixSeconds: UInt64String;
  /** When it was last handed to the network; `null` if it never was. */
  lastAttemptAtUnixSeconds: UInt64String | null;
  /** When it was closed; `null` while it is open. */
  closedAtUnixSeconds: UInt64String | null;
  /** How many times it was sent again after the first send. */
  rebroadcasts: number;
}

/**
 * An event of the native module `DashSdk`, delivered to {@link addListener}.
 * Every event names the manager it came from.
 *
 * - `shieldedBalance`: the latest balance state of a wallet. A revision can be
 *   skipped: when Rust emits two in quick succession, Android delivers the
 *   later one only.
 * - `shieldedSyncProgress`: notes downloaded so far in the running pass, and the chain height.
 * - `shieldedTreeProgress`: note commitments added to the local tree in the
 *   running pass; `total` is `"0"` when it is not known.
 * - `shieldedSyncCompleted`: a shielded sync pass over every wallet ended.
 * - `dashPaySyncing`: a DashPay sync pass started or ended. Both SDKs read
 *   this flag about once a second, so a pass shorter than that can go
 *   unreported. It only changes once {@link startDashPaySync} or
 *   {@link dashPaySyncNow} has been called. On Android the once-a-second
 *   read starts only with {@link startDashPaySync}, or with
 *   {@link loadWallets} when it restores at least one stored wallet: before
 *   either, a {@link dashPaySyncNow} pass sends no event.
 * - `pendingOperationResolved`: the wallet closed a pending operation, in any
 *   wallet of the manager. Read `operation.status` for what that means: after
 *   `abandoned` and `unattributed` it is still not known whether the payment
 *   executed. A signal to read {@link pendingOperations} again, not a history: an
 *   operation closed while no manager was open sends none, one the user gave up
 *   on may send none, and of two closed in quick succession Android can deliver
 *   the later one only.
 */
export type DashSdkCoreEvent =
  | ({ type: 'shieldedBalance'; managerId: ManagerId } & ShieldedBalanceUpdate)
  | { type: 'shieldedSyncProgress'; managerId: ManagerId; scanned: UInt64String; blockHeight: UInt64String }
  | { type: 'shieldedTreeProgress'; managerId: ManagerId; committed: UInt64String; total: UInt64String }
  | { type: 'shieldedSyncCompleted'; managerId: ManagerId; syncUnixSeconds: UInt64String; walletCount: number }
  | { type: 'dashPaySyncing'; managerId: ManagerId; syncing: boolean }
  | { type: 'pendingOperationResolved'; managerId: ManagerId; operation: PendingOperation };

/**
 * The events of the area modules, by area. Empty here: an area whose native
 * module sends events adds its event type from its own file, so no shared
 * line changes:
 *
 * ```ts
 * declare module './types' {
 *   interface DashSdkAreaEvents {
 *     sync: SyncEvent;
 *   }
 * }
 * ```
 *
 * Each `type` must be unique across every module's events.
 */
// eslint-disable-next-line @typescript-eslint/no-empty-object-type
export interface DashSdkAreaEvents {}

/**
 * An event from native, delivered to {@link addListener}: an event of
 * `DashSdk` ({@link DashSdkCoreEvent}) or of an area module
 * ({@link DashSdkAreaEvents}). Branch on `type`.
 */
export type DashSdkEvent = DashSdkCoreEvent | DashSdkAreaEvents[keyof DashSdkAreaEvents];

/**
 * Where an error came from.
 *
 * - `wallet`: a Rust `PlatformWalletFFIResultCode` (Swift `PlatformWalletError`,
 *   Kotlin `DashSdkError.PlatformWallet`).
 * - `sdk`: a Rust `DashSDKErrorCode` (Swift `SDKError`, Kotlin `DashSdkError`).
 * - `keystore`: the platform's secret store (Swift `WalletStorageError` and
 *   Keychain signer errors; on Android any `GeneralSecurityException`, which
 *   includes `KeystoreDeviceLockedException`, and
 *   `KeySecurityPolicyUnavailableException`).
 * - `bridge`: this module's native glue, for example an unknown manager id, a
 *   network that already has an open manager, an `androidKeySecurityPolicy`
 *   other than the one this process already uses, an argument of the wrong
 *   JavaScript type, or a value that is not valid hex of the right length or
 *   a valid decimal string.
 *
 * An argument an SDK refuses before it calls Rust has no single domain: the
 * Kotlin SDK raises it as a plain argument error, which is `bridge` here, and
 * the Swift SDK as a `wallet` error. For example a sync interval of `"0"` is
 * a `bridge` error on Android, while on iOS it reaches Rust. Do not rely on
 * the domain of such a refusal being the same on both platforms.
 */
export type DashSdkErrorDomain = 'wallet' | 'sdk' | 'keystore' | 'bridge';

/**
 * Whether a failed payment may still execute, as Rust classified it.
 *
 * - `notSent`: nothing was sent.
 * - `maybeSent`: it may execute or already has. Never send it again.
 * - `lockHeld`: an asset lock was built and is held; the payment goes on only
 *   by resuming it.
 */
export type PaymentDelivery = 'notSent' | 'maybeSent' | 'lockHeld';

/**
 * The family of a consensus rejection, as rs-dpp groups its codes. `unknown`
 * is a family this version of the Kotlin SDK does not name; the Swift SDK
 * reports such a rejection without its consensus code, so iOS never sends it.
 */
export type ConsensusErrorKind = 'basic' | 'signature' | 'fee' | 'state' | 'unknown';

/**
 * An asset lock an error names by its outpoint. The one a `lockHeld` failure
 * holds: iOS `PlatformPaymentDelivery.lockHeld(AssetLockBuiltOutPoint)`,
 * Android `DashSdkError.heldAssetLock`. Or one that refused a new payment:
 * iOS `PlatformWalletError.unfinishedAssetLocks`, Android
 * `DashSdkError.PlatformWallet.UnfinishedAssetLocks`.
 */
export interface HeldAssetLock {
  /** The lock's txid in display order (see {@link Txid}), as the resume calls take it. */
  txid: Txid;
  /** The output index of the lock's credit output. */
  vout: number;
  /** `<display-order txid hex>:<vout>`, the key of the lock's stored row. */
  outPointHex: string;
}

/**
 * The verified receipt of a refusal Platform charged for, as the SDK error
 * carries it: a quorum-signed block at `blockHeight` holds the exact
 * transition the SDK sent, refused with the nonzero `code`, and `gasUsed` is
 * the fee in credits that block's result records for it (storage, processing
 * and archive fee, before storage refunds; any part of the processing fee the
 * payer's balance could not cover is left out). iOS `SDKError.refusalReceipt`
 * (or a batch error's receipt), Android `DashSdkError.refusalReceipt` (or a
 * batch error's receipt).
 */
export interface RefusalReceipt {
  /** The height of the block that holds the refused transition. */
  blockHeight: UInt64String;
  /** The consensus error code Platform refused it with (never 0). */
  code: number;
  /** The fee in credits the block charged for it, as a decimal string. */
  gasUsed: string;
}

/**
 * The verified state of a refused transition's keys around the block that
 * refused it, as the SDK error carries it beside its `RefusalReceipt`:
 * `before` is what those keys held at the block before the receipt's block,
 * `after` what they held at the receipt's block, each one of the verified
 * shapes of `BatchStateBeforeBlock` with its own block's `metadata`. The pair
 * shows what the block changed in those keys, the other transitions of that
 * block included; the cost of the refusal alone is the receipt's `gasUsed`.
 * iOS `SDKError.refusalStateAroundBlock` (or a batch error's), Android
 * `DashSdkError.refusalStateAroundBlock` (or a batch error's).
 */
export interface RefusalStateAroundBlock {
  before: BatchStateBeforeBlock;
  after: BatchStateBeforeBlock;
}

export type DocumentActionRefusal = 'FieldsNotGranted' | 'NotPermitted';

/** The document permission refusal behind consensus code 40156. Both ids are lowercase hex. */
export interface DocumentActionNotPermitted {
  documentId: Hex;
  documentTypeName: string;
  action: string;
  actorId: IdentityId;
  reason: DocumentActionRefusal;
}

/** The fields native puts on every rejection, taken unchanged from the SDK error. */
export interface DashSdkErrorInfo {
  domain: DashSdkErrorDomain;
  /**
   * The Rust result code for `wallet` and `sdk` errors, as Rust numbers it
   * (not the Kotlin SDK's offset form). `null` for `keystore` and `bridge`
   * errors. For a `wallet` or `sdk` error an SDK raised itself before calling
   * Rust, Android reports `null` and iOS the code of the error's kind: the
   * Swift SDK's errors do not record whether Rust or Swift raised them.
   */
  code: number | null;
  /**
   * The consensus error code when Platform refused a state transition (rs-dpp
   * numbering, for example 40722), `null` for every other error. Branch on
   * this, never on `message`.
   */
  consensusCode: number | null;
  /** The family of `consensusCode`; `null` when `consensusCode` is. */
  consensusKind: ConsensusErrorKind | null;
  /** Optional for callers constructing errors. DashSdkError reads a missing detail as null. */
  documentActionNotPermitted?: DocumentActionNotPermitted | null;
  /**
   * The payment delivery class, forwarded unchanged from the SDK error. A
   * wallet error Rust classified carries one whether or not the call pays,
   * so a call that moves no money can carry `notSent` or `maybeSent` too.
   * Read it only for a call that pays; on any other call it means nothing
   * and is ignored. `null` when the error carries no class: every `keystore`
   * and `bridge` error, a `wallet` error that nothing classified, and `sdk`
   * errors on both platforms (on iOS every one, as `SDKError` has no class;
   * on Android those the native layer reported no class for). The modules give
   * one for every rejection of the calls that pay for a contact request
   * through a key exchange.
   */
  delivery: PaymentDelivery | null;
  /**
   * The tracked asset lock the failed payment holds, as the SDK error names
   * it, when `delivery` is `lockHeld`; `null` otherwise. Resume the funding
   * from this lock instead of paying again. Both native modules always set
   * it; it is optional here only so that an error object built without it
   * (code written before the field existed) still type-checks: read a
   * missing value as `null`. `DashSdkError.heldAssetLock` is never missing.
   */
  heldAssetLock?: HeldAssetLock | null;
  /**
   * The earlier asset locks a new Core-funded registration or top-up was
   * refused beside, as the SDK error names them, every one: set for `wallet`
   * code 132 (`UNFINISHED_ASSET_LOCKS_ERROR_CODE`), `null` for every other
   * error. Nothing was sent. `unfinishedAssetLocks` says what takes each one
   * further, and `acknowledgeUnfinishedAssetLock` records that the user agreed
   * to pay beside one. Both native modules always set it; it is optional here
   * only so that an error object built without it (code written before the
   * field existed) still type-checks: read a missing value as `null`.
   * `DashSdkError.unfinishedAssetLocks` is never missing.
   */
  unfinishedAssetLocks?: HeldAssetLock[] | null;
  /** Whether the SDK says the same call may be retried. Always `false` for `keystore` and `bridge` errors. */
  retryable: boolean;
  /**
   * Whether to show this rejection as Platform's refusal, forwarded unchanged
   * from the SDK error (iOS `PlatformWalletError.isPlatformRefusal`, Android
   * `DashSdkError.isPlatformRefusal`); Rust's wallet decides it. `true` only
   * when Platform's consensus rules refused the call (`consensusCode` says
   * which, when the error carries it) and `delivery` is `maybeSent`. The
   * `maybeSent` stays, and so does every hold that goes with it: nothing
   * proves the signed transition never reached the network (a node's refusal
   * as it was sent is that node's word only; a refusal Platform made in a
   * block was proved and paid its fee). Show "Platform refused this" with the
   * code, and ask the user to check before trying again. An outcome nothing
   * settled (`wallet` code 20) is never marked, and the SDK's own checks of
   * the same rules before sending read as a refusal too. `false` for every
   * other error, `sdk`, `keystore` and `bridge` errors included. Both native
   * modules always set it; it is optional here only so that an error object
   * built without it (code written before the field existed) still
   * type-checks: read a missing value as `false`.
   * `DashSdkError.platformRefusal` is never missing.
   */
  platformRefusal?: boolean;
  /**
   * The verified receipt of the refusal, forwarded unchanged from the SDK
   * error, `null` when it carries none. It settles nothing on its own: on a
   * settled refusal it comes with `consensusCode`, and on an unconfirmed
   * outcome (`sdk` code 11) the outcome stays unconfirmed, receipt or not, and
   * the original operation has to be reconciled. `sdk` errors of calls the
   * Rust SDK sends itself carry one, and so does a refused batch (a `wallet`
   * error with `batchIntent`, from the batch's own receipt); other wallet
   * calls do not yet. Optional here only so that an error object built
   * without it still type-checks: read a missing value as `null`.
   * `DashSdkError.refusalReceipt` is never missing.
   */
  refusalReceipt?: RefusalReceipt | null;
  /**
   * The verified state around the refusal's block, forwarded unchanged from
   * the SDK error, `null` when it carries none. It comes only with
   * `refusalReceipt`, and settles nothing either: an unconfirmed outcome
   * (`sdk` code 11) stays unconfirmed, pair or not. A refused batch (a
   * `wallet` error with `batchIntent`) carries its own beside its receipt.
   * `null` when the node sent no pair, which is an ordinary answer. Optional
   * here only so that an error object built without it still type-checks:
   * read a missing value as `null`. `DashSdkError.refusalStateAroundBlock` is
   * never missing.
   */
  refusalStateAroundBlock?: RefusalStateAroundBlock | null;
  message: string;
  /**
   * The signed batch a failed batch call names (`executeBatch`,
   * `resolvePendingBatch` of `tokens.ts`), as the SDK error carries it: iOS
   * `BatchError.intent`, Android `BatchException.error.intent`. `null` for
   * every other error, and for a batch error that carries no intent. A
   * `null` here never shows that nothing was signed: read
   * `batchMayStillExecute`. Both native modules always set it; it is
   * optional here only so that an error object built without it (code
   * written before the field existed) still type-checks: read a missing
   * value as `null`. `DashSdkError.batchIntent` is never missing.
   */
  batchIntent?: BatchIntent | null;
  /**
   * For a batch error, whether the batch may still execute, as the SDK
   * error says: iOS `BatchError.mayStillExecute`, Android
   * `BatchException.mayStillExecute`. While it is `true`, the batch must
   * never be signed again, its items neither together nor one by one, until
   * `resolvePendingBatch` proves what became of it.
   *
   * `false` means that no attempt can be included any more: a proof settled
   * the batch (also a refusal in a block, which charged for it), or nothing
   * was sent. Never read it from `delivery`, which stays `maybeSent` for a
   * batch refused in a block. A failed resolution is `true` even when the
   * record in `batchIntent` looks settled. Rust gives the answer, so both
   * platforms say the same.
   *
   * `null` for an error that is not a batch error; after a batch call such an
   * error does not show that nothing was sent either (see `executeBatch`).
   * Optional in this type for the same reason as `batchIntent`;
   * `DashSdkError` always has it.
   */
  batchMayStillExecute?: boolean | null;
}

/** The result of a block that holds a transaction, as its proof shows it (`VerifiedTransactionReceipt`). */
export interface BatchReceipt {
  blockHeight: UInt64String;
  /** 0: the batch executed, every item of it. Any other code: a refusal the signer paid for. */
  code: number;
  /** The fee, a signed 64-bit integer in decimal. */
  gasUsed: string;
}

/**
 * A value of a result enum that this version of the SDK, or of this package,
 * has no typed case for: Rust's own `other` (tag 255) or a type a newer
 * Rust added. `json` is the whole value as it came, its own `type` and `tag`
 * included, as JSON text (64-bit numbers inside keep every digit).
 */
export interface BatchOtherValue {
  type: 'other';
  tag: number;
  json: string;
}

/**
 * What proofs established about a signed batch (`BatchIntent.State`).
 *
 * - `unresolved`: nothing proves what became of it: it may still execute.
 * - `included`: a block holds the attempt `attemptId`, with the receipt that
 *   proves its result code.
 * - `firstNonceConsumed`: no attempt can be included any more; whether this
 *   batch or another transition of the signer consumed the nonce is not
 *   proved.
 */
export type BatchIntentState =
  | { type: 'unresolved' }
  | { type: 'included'; attemptId: Hex; receipt: BatchReceipt }
  | { type: 'firstNonceConsumed' }
  | BatchOtherValue;

/** One signed attempt of a batch. */
export interface BatchAttempt {
  /** The transition id: the SHA-256 of the transaction bytes. */
  id: Hex;
  /** `split`, `legacy`, or the name of a form this SDK version does not know. */
  form: string;
}

/** The consecutive nonces `first` to `last` of one contract. */
export interface BatchNonceRange {
  contractId: Hex;
  first: UInt64String;
  last: UInt64String;
}

/** A nonce proved consumed. */
export interface BatchConsumedNonce {
  contractId: Hex;
  nonce: UInt64String;
}

/** The wallet's own record beside a signed batch (Swift `BatchIntent.WalletRecord`). */
export interface BatchWalletRecord {
  /** The identity that signed the batch. */
  identityId: IdentityId;
  /** The contract of the batch's first item; any inclusion consumes its first reserved nonce. */
  firstContract: Hex;
  /** Every nonce range the batch reserved. */
  nonces: BatchNonceRange[];
  /** The ranges the wallet still holds for it. */
  heldNonces: BatchNonceRange[];
  consumedNonces: BatchConsumedNonce[];
  /** Notes of the batch's bundle proved spent by another transaction. */
  notesSpentElsewhere: Hex[];
}

/**
 * A batch that was signed: its attempts and what proofs established about
 * it (iOS `BatchIntent`, Android `org.dashfoundation.dashsdk.batch.BatchIntent`).
 *
 * While `mayStillExecute` is `true` the batch may still execute, after a
 * timeout or a lost connection as much as after a refusal: its nonces stay
 * reserved, and its items must never be signed again, together or one by
 * one, until a proof resolves it (`resolvePendingBatch`).
 */
export interface BatchIntent {
  /** The id of the first attempt, which names the intent. */
  intentId: Hex;
  /** Every attempt signed for this intent, in signing order. */
  attempts: BatchAttempt[];
  state: BatchIntentState;
  /**
   * The SDK's `BatchIntent.mayStillExecute`, which Rust decides: while it is
   * `true`, never sign the items again. Beside a failure it is the answer on
   * that failure, so it can be `true` over a state that looks settled.
   */
  mayStillExecute: boolean;
  /**
   * The SDK's `BatchIntent.neverSent`: whether Rust established that no
   * attempt ever left the wallet, so that the batch cannot execute.
   */
  neverSent: boolean;
  /** The wallet's record; `null` when the SDK read none. */
  wallet: BatchWalletRecord | null;
}
