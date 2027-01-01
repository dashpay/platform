/**
 * The app logic of the wallet screens, as the Swift and Kotlin example apps
 * have it in their own code (not in their SDKs): which stored mnemonics are
 * orphans, the next receive address, a wallet's transactions from its
 * outputs, the seed quiz, amounts in DASH, and `dash:` payment links. Pure
 * functions over the SDK's plain results, so tests can drive them.
 */
import type {
  AssetLockRow,
  Network,
  PendingOperation,
  PendingOperationKind,
  PendingOperationStatus,
  PlatformAddressRow,
  StoredAccountKey,
  StoredCoreAddress,
  StoredTransaction,
  StoredTxo,
  StoredWallet,
  WalletId,
} from '@dashevo/react-native-sdk';

/** Duffs per DASH. */
const DUFFS_PER_DASH = 100_000_000n;

/**
 * The stored mnemonics without a stored wallet row: what the reference apps
 * offer to recover or delete after a reinstall. Ids are compared in lower
 * case, as KotlinExampleApp does.
 */
export function orphanWalletIds(
  withMnemonic: readonly WalletId[],
  stored: readonly StoredWallet[],
): WalletId[] {
  const known = new Set(stored.map(row => row.walletId.toLowerCase()));
  return withMnemonic.filter(id => !known.has(id.toLowerCase()));
}

/**
 * The manager to recover an orphan on, as SwiftExampleApp routes it: the
 * first network its Keychain metadata names (wallet ids are per network, so
 * a wallet recovered on another network is another wallet), else the
 * session's manager (KotlinExampleApp, which stores no metadata, always uses
 * the active one). The manager must be one this app opened, so its network
 * is known: the session's own when it has that network, else another. With
 * none open for that network the recovery is refused (`refusal`), as
 * nothing here opens a manager behind the user's back.
 */
export function recoveryManager(
  sessionManagerId: string,
  managerNetworks: Readonly<Record<string, Network>>,
  storedNetworks: readonly string[] | null | undefined,
): { managerId: string } | { refusal: string } {
  const network = storedNetworks?.[0];
  if (network === undefined) {
    return { managerId: sessionManagerId };
  }
  if (managerNetworks[sessionManagerId] === network) {
    return { managerId: sessionManagerId };
  }
  const other = Object.keys(managerNetworks).find(
    id => managerNetworks[id] === network,
  );
  return other === undefined
    ? {
        refusal: `the wallet was stored for ${network}: open a manager for ${network} in this app first`,
      }
    : { managerId: other };
}

/** Whether two account keys name the same account. */
export function sameAccount(a: StoredAccountKey, b: StoredAccountKey): boolean {
  return (
    a.accountType === b.accountType &&
    a.accountIndex === b.accountIndex &&
    a.standardTag === b.standardTag &&
    a.registrationIndex === b.registrationIndex &&
    a.keyClass === b.keyClass &&
    a.userIdentityId === b.userIdentityId &&
    a.friendIdentityId === b.friendIdentityId
  );
}

/**
 * The next Core receive address: on the BIP44 account (account type 0,
 * standard tag 0) of the lowest index, or of `accountIndex` when given, the
 * external address (pool 0) of the lowest index that is not marked used and
 * has never received an output. KotlinExampleApp checks the used mark,
 * SwiftExampleApp the outputs; this checks both.
 */
export function nextReceiveAddress(
  addresses: readonly StoredCoreAddress[],
  txos: readonly StoredTxo[],
  accountIndex?: number,
): StoredCoreAddress | undefined {
  const bip44 = addresses.filter(
    row => row.account.accountType === 0 && row.account.standardTag === 0,
  );
  const indexes = bip44.map(row => row.account.accountIndex);
  if (indexes.length === 0) {
    return undefined;
  }
  const account = accountIndex ?? Math.min(...indexes);
  const received = new Set(txos.map(txo => txo.address));
  return bip44
    .filter(
      row =>
        row.account.accountIndex === account &&
        row.poolTypeTag === 0 &&
        !row.isUsed &&
        !received.has(row.address),
    )
    .sort((a, b) => a.addressIndex - b.addressIndex)[0];
}

/**
 * The Platform address to show for receiving: the stored one of the lowest
 * index that is not marked used, over every Platform payment account, as
 * both reference apps pick it (`nextPlatformReceiveAddress`). Of two
 * accounts' addresses with the same index, the lower account's.
 */
export function nextPlatformReceiveAddress(
  addresses: readonly PlatformAddressRow[],
): PlatformAddressRow | undefined {
  return addresses
    .filter(row => !row.isUsed)
    .sort(
      (a, b) =>
        a.addressIndex - b.addressIndex || a.accountIndex - b.accountIndex,
    )[0];
}

/** `StoredTransaction.transactionTypeKind` of an asset lock. */
const ASSET_LOCK_KIND = 6;

/** Whether a stored transaction is an asset lock (Core funds turned into credits). */
export function isAssetLock(
  row: Pick<StoredTransaction, 'transactionTypeKind'>,
): boolean {
  return row.transactionTypeKind === ASSET_LOCK_KIND;
}

/**
 * The duffs each transaction locked, by txid, from the wallet's stored asset
 * locks, as both reference apps sum them: one transaction can hold several
 * credit outputs, each stored as its own `<display-order txid>:<vout>` row.
 */
export function lockedDuffsByTxid(
  locks: readonly AssetLockRow[],
): Record<string, string> {
  const amounts: Record<string, string> = {};
  for (const lock of locks) {
    const txid = lock.outPointHex.split(':')[0].toLowerCase();
    amounts[txid] = (
      BigInt(amounts[txid] ?? '0') + BigInt(lock.amountDuffs)
    ).toString();
  }
  return amounts;
}

/**
 * A transaction's line in the list. An asset lock shows what it locked, as
 * both reference apps show it: its net amount is not that figure, as it can
 * include the fee or leave the wallet's own credit output out. A lock with
 * no stored asset-lock row says that its amount is not available.
 */
export function transactionTitle(
  row: StoredTransaction,
  lockedDuffs: string | undefined,
): string {
  if (!isAssetLock(row)) {
    return `${directionName(row.direction)} ${netAmountText(row.netAmount)}`;
  }
  return lockedDuffs === undefined
    ? 'Asset lock (amount unavailable)'
    : `Asset lock -${duffsToDash(lockedDuffs)} DASH`;
}

/** The txids of a wallet's transactions: those that created or spent its outputs, each once, in output order. */
export function walletTxids(txos: readonly StoredTxo[]): string[] {
  const ids = new Set<string>();
  for (const txo of txos) {
    if (txo.txid !== null) {
      ids.add(txo.txid);
    }
    if (txo.spendingTxid !== null) {
      ids.add(txo.spendingTxid);
    }
  }
  return [...ids];
}

/** Mempool transactions first, then the newest first, as both reference apps sort them. */
export function sortTransactions(
  rows: readonly StoredTransaction[],
): StoredTransaction[] {
  return [...rows].sort((a, b) => {
    const mempoolA = a.context === 0 ? 0 : 1;
    const mempoolB = b.context === 0 ? 0 : 1;
    if (mempoolA !== mempoolB) {
      return mempoolA - mempoolB;
    }
    const seenA = BigInt(a.firstSeen);
    const seenB = BigInt(b.firstSeen);
    return seenA === seenB ? 0 : seenA > seenB ? -1 : 1;
  });
}

/**
 * The names of `StoredTransaction.direction`, the wallet's side of the
 * transaction; `null` while the SDK has not yet worked it out.
 */
export function directionName(direction: number | null): string {
  if (direction === null) {
    return 'Direction unavailable';
  }
  return (
    ['Incoming', 'Outgoing', 'Internal', 'CoinJoin'][direction] ??
    `Unknown (${direction})`
  );
}

/**
 * `StoredTransaction.netAmount` as signed DASH, or that it is not known yet
 * (`null`), never a zero in its place.
 */
export function netAmountText(netAmount: string | null): string {
  return netAmount === null
    ? 'Amount unavailable'
    : `${duffsToDash(netAmount)} DASH`;
}

/** The names of `StoredTransaction.context`. */
export function contextName(context: number): string {
  return (
    ['Mempool', 'InstantSend', 'In block', 'Chain locked'][context] ??
    `Unknown (${context})`
  );
}

/** A whole number of duffs (decimal, optionally negative) as DASH with eight decimals. */
export function duffsToDash(duffs: string): string {
  const value = BigInt(duffs);
  const negative = value < 0n;
  const magnitude = negative ? -value : value;
  const whole = magnitude / DUFFS_PER_DASH;
  const fraction = (magnitude % DUFFS_PER_DASH).toString().padStart(8, '0');
  return `${negative ? '-' : ''}${whole}.${fraction}`;
}

/**
 * An amount typed in DASH (`1`, `0.5`, `.25`, at most eight decimals) as a
 * decimal string of duffs, or `undefined` when it is not such an amount.
 * Exact: no floating point.
 */
export function dashToDuffs(text: string): string | undefined {
  const match = /^(\d*)(?:\.(\d{0,8}))?$/.exec(text.trim());
  if (match === null || (match[1] === '' && (match[2] ?? '') === '')) {
    return undefined;
  }
  const whole = BigInt(match[1] === '' ? '0' : match[1]);
  const fraction = BigInt((match[2] ?? '').padEnd(8, '0'));
  return (whole * DUFFS_PER_DASH + fraction).toString();
}

/** A recipient read from a scanned or pasted payment link. */
export interface PaymentLink {
  address: string;
  /** In DASH, as the link writes it. */
  amount?: string;
}

/**
 * Reads a scanned or pasted recipient, as both reference apps' QR parsers
 * do (`QRPayloadParser.parse`, `ScannedPayment.parse`): a bare address,
 * `dash:<address>`, `dash://<address>` or `dash:<address>?amount=<DASH>`.
 * The scheme is matched in any case, the address kept as written. A
 * candidate with white space in it is refused (`undefined`), and only a
 * positive amount is kept. The address itself is not checked here: the SDK
 * does that when it sends.
 */
export function parsePaymentLink(text: string): PaymentLink | undefined {
  let remainder = text.trim();
  if (remainder.slice(0, 5).toLowerCase() === 'dash:') {
    remainder = remainder.slice(5);
    if (remainder.startsWith('//')) {
      remainder = remainder.slice(2);
    }
  }
  const mark = remainder.indexOf('?');
  const address = (mark < 0 ? remainder : remainder.slice(0, mark)).trim();
  if (address === '' || /\s/.test(address)) {
    return undefined;
  }
  const query = mark < 0 ? '' : remainder.slice(mark + 1);
  for (const pair of query.split('&')) {
    const equals = pair.indexOf('=');
    if (equals < 0 || pair.slice(0, equals).toLowerCase() !== 'amount') {
      continue;
    }
    const amount = decodeURIComponent(pair.slice(equals + 1));
    return Number(amount) > 0 ? { address, amount } : { address };
  }
  return { address };
}

/** The indexes `0..count-1` in a random order, for the quiz's word chips. */
export function shuffledIndexes(
  count: number,
  random: () => number = Math.random,
): number[] {
  const order = Array.from({ length: count }, (_, index) => index);
  for (let index = count - 1; index > 0; index -= 1) {
    const other = Math.floor(random() * (index + 1));
    [order[index], order[other]] = [order[other], order[index]];
  }
  return order;
}

/**
 * One tap of the seed quiz (KotlinExampleApp's `QuizStep`): the words must be
 * tapped in phrase order. A tap of the word expected next (any chip with the
 * same text counts, for a phrase with a repeated word) advances; any other
 * tap starts over. Returns how many words are now confirmed and whether the
 * tap was a mistake.
 */
export function quizTap(
  words: readonly string[],
  confirmed: number,
  tapped: string,
): { confirmed: number; mistake: boolean } {
  if (confirmed < words.length && words[confirmed] === tapped) {
    return { confirmed: confirmed + 1, mistake: false };
  }
  return { confirmed: 0, mistake: true };
}

const shortId = (id: string) => `${id.slice(0, 8)}...`;

/** What a pending operation does, in the reference apps' words (`PendingOperationsView.kindLabel`). */
function pendingOperationKindLabel(kind: PendingOperationKind): string {
  switch (kind.kind) {
    case 'identityTopUpFromAddresses':
      return `Identity top-up from addresses to ${shortId(kind.identityId)}`;
    case 'identityCreditWithdrawal':
      return `Identity credit withdrawal from ${shortId(kind.identityId)}`;
    case 'identityCreditTransfer':
      return `Identity credit transfer to ${shortId(
        kind.recipientId,
      )} from ${shortId(kind.identityId)}`;
    case 'identityCreditTransferToAddresses':
      return `Identity credit transfer to Platform addresses from ${shortId(
        kind.identityId,
      )}`;
    case 'platformAddressTransfer':
      return 'Platform address transfer';
    case 'platformAddressWithdrawal':
      return 'Platform address withdrawal to Core';
    case 'shieldFromAddresses':
      return 'Shield from Platform addresses';
    case 'shieldFromIdentity':
      return `Shield from identity ${shortId(kind.identityId)}`;
    case 'unknown':
      return `Unknown operation (kind ${kind.tag})`;
    default:
      // A package newer than this app.
      return `Unknown operation (${(kind as { kind: string }).kind})`;
  }
}

/** Where a pending operation stands, in the reference apps' words (`PendingOperationsView.statusLabel`). */
function pendingOperationStatusLabel(
  status: PendingOperationStatus,
  isStalled: boolean,
): string {
  switch (status.kind) {
    case 'recorded':
      return 'Signing';
    case 'dispatched':
      return isStalled
        ? 'Sent, outcome unknown (stalled)'
        : 'Sent, outcome unknown';
    case 'landed':
      return `Executed by block ${status.height}`;
    case 'failedPaid':
      return `Failed (code ${status.code}) at block ${status.height}`;
    case 'cannotLand':
      return 'Did not execute';
    case 'unattributed':
      return `Inputs used by block ${status.height}`;
    case 'abandoned':
      return 'Stopped by you';
    case 'unreadable':
      return 'Unreadable by this version';
    case 'unknown':
      return `Unknown status (${status.raw})`;
    default:
      return `Unknown status (${(status as { kind: string }).kind})`;
  }
}

/**
 * A pending operation's line in the list. Whether it is open and can be given
 * up is the wallet's answer, never worked out from its status.
 */
export function pendingOperationLabel(operation: PendingOperation): string {
  return [
    pendingOperationKindLabel(operation.kind),
    pendingOperationStatusLabel(operation.status, operation.isStalled),
    operation.isOpen ? 'open' : 'closed',
    ...(operation.canAbandon ? ['can be given up'] : []),
  ].join(', ');
}
