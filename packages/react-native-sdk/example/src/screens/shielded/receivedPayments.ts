/**
 * What the app makes of the private payments an identity received
 * (`receivedShieldedPayments`), and of moving them to the wallet's shielded
 * balance, as SwiftExampleApp and KotlinExampleApp do.
 */
import { useSyncExternalStore } from 'react';
import {
  isDashSdkError,
  receivedShieldedPayments,
  shieldedDefaultAddress,
  shieldedTransfer,
} from '@dashevo/react-native-sdk';
import type {
  PaidShieldedAddress,
  ReceivedShieldedPayment,
  ReceivedShieldedPayments,
  ShieldedActivityEntry,
  ShieldedBalanceState,
  ShieldedIdentityBalance,
} from '@dashevo/react-native-sdk';
import { platformRefusalNote } from '../../format';
import { thenReadHold } from './shieldedTransferHolds';

/** The wallet's ordinary shielded account, which holds its shielded balance. */
const ORDINARY_ACCOUNT = 0;

const CREDITS_PER_DASH = 100_000_000_000n;

/** Credits in DASH, exact. */
export function creditsToDash(credits: string): string {
  const value = BigInt(credits);
  const fraction = (value % CREDITS_PER_DASH)
    .toString()
    .padStart(11, '0')
    .replace(/0+$/, '');
  const whole = (value / CREDITS_PER_DASH).toString();
  return `${fraction === '' ? whole : `${whole}.${fraction}`} DASH`;
}

/**
 * Whose address was paid. That is not who paid: anyone who knows the address
 * can. This app shows ids, where the others show names.
 */
export function originText(paidTo: PaidShieldedAddress): string {
  switch (paidTo.kind) {
    case 'contact':
      return `at the private address given to ${paidTo.contactId}`;
    case 'unknownContact':
      return 'at a private address given to a contact; the contact requests read so far do not say which';
    default:
      return "at the identity's own private address";
  }
}

/**
 * Follows a payment that is known to be spent. The other case is not said: one that
 * a move holds which may have been sent is not known to be spent, nor to be there.
 */
export function spentText(payment: ReceivedShieldedPayment): string {
  return payment.isSpent ? ', spent' : '';
}

/** Shown with a payment that its receiver cannot use alone. */
export const NEEDS_OTHERS_NOTE =
  'This is not more than the fee of a private payment, so it cannot be spent on its own.';

/**
 * Shown on a contact's page while the wallet cannot name the contact of every
 * payment: one of them can be to an earlier address of this contact.
 */
export const UNKNOWN_CONTACT_NOTE =
  'Private payments may be missing here: at least one arrived at an address this identity gave a contact, and the contact requests read so far do not say which.';

/** Shown on a contact's page before the account was scanned or restored. */
export const NOT_KNOWN_YET_NOTE =
  'Private payments are not known yet. A shielded sync reads them.';

/**
 * Whether the wallet left a payment out, of the list and of the sum of what
 * contacts paid: it cannot name its contact, and without the proof of the account
 * nothing else says that it is the identity's.
 */
export function leavesPaymentsOut(received: ReceivedShieldedPayments): boolean {
  return (
    received.isEstablished &&
    !received.isAccountProved &&
    !received.isEveryContactKnown
  );
}

/** What contacts paid privately and is not spent. Never less than it is without saying so. */
export function fromContactsText(received: ReceivedShieldedPayments): string {
  const credits = received.unspentFromContacts;
  const isPart = leavesPaymentsOut(received);
  if (!received.isEstablished || (isPart && credits === '0')) {
    return 'Not known yet';
  }
  return isPart ? `At least ${creditsToDash(credits)}` : creditsToDash(credits);
}

/** The payments to the address `contactId` was given. */
export function paymentsOfContact(
  received: ReceivedShieldedPayments | null,
  contactId: string,
): ReceivedShieldedPayment[] {
  const contact = contactId.trim().toLowerCase();
  return (received?.payments ?? []).filter(
    ({ paidTo }) => paidTo.kind === 'contact' && paidTo.contactId === contact,
  );
}

/** Whose address each payment was paid to, by its note commitment. */
export function originsOf(
  received: ReceivedShieldedPayments | null,
): ReadonlyMap<string, string> {
  return new Map(
    received?.payments.map(({ noteCommitment, paidTo }) => [
      noteCommitment,
      originText(paidTo),
    ]),
  );
}

/**
 * Whose address a received activity entry was paid to, by `byNote`
 * ({@link originsOf}). `null` for any other entry and where the wallet does not
 * say one for all of it: an older version put several payments in one entry,
 * beside the sum of them.
 */
export function originOfEntry(
  byNote: ReadonlyMap<string, string>,
  entry: ShieldedActivityEntry,
): string | null {
  // 2: received
  if (entry.kind !== 2) {
    return null;
  }
  const origins = new Set(
    entry.noteCommitments.map(note => byNote.get(note) ?? null),
  );
  const [origin = null] = origins;
  return origins.size === 1 ? origin : null;
}

/** The private balance as the wallet vouches for it. Unknown is never shown as 0. */
export function balanceText(balance: ShieldedIdentityBalance | null): string {
  switch (balance?.kind) {
    case 'unverified':
      return "Not known until this identity's shielded account is prepared in this session (prepareShieldedIdentityAddress)";
    case 'unavailable':
      return `Not known until a shielded sync restores account ${balance.account}`;
    case 'available':
      return creditsToDash(balance.credits);
    default:
      return 'Not read yet';
  }
}

/**
 * What a payment that is not settled yet holds of `account`, `null` where none
 * does. The private balance leaves it out, and it is not gone. Without a balance of
 * the account in `state` it is not known, which is not none.
 */
export function reservedText(
  state: ShieldedBalanceState | undefined,
  account: number,
): string | null {
  const known =
    state?.kind === 'ready'
      ? state.accounts.find(row => row.account === account && row.established)
      : undefined;
  if (known === undefined) {
    return 'Not known yet';
  }
  return known.reservedCredits === '0'
    ? null
    : creditsToDash(known.reservedCredits);
}

/** Why nothing can be moved although there is a balance, `null` where that is not so. */
export function belowFeeText(
  balance: ShieldedIdentityBalance | null,
  received: ReceivedShieldedPayments | null,
): string | null {
  const isTaken =
    balance?.kind === 'available' &&
    balance.credits !== '0' &&
    // Without the proof it is 0 whatever the account has
    received?.isAccountProved === true &&
    received.movableCredits === '0';
  return isTaken
    ? `This cannot be moved: a private payment costs at least ${creditsToDash(
        received.loneTransferFee,
      )}, which takes all of it. It can be moved once more has arrived.`
    : null;
}

/** The moves of one wallet since the app started. */
interface WalletMoves {
  /** What a move that runs sends, in credits, `null` while none does. */
  running: string | null;
  /**
   * Another number once what was read before is out of date: a move was sent, or may
   * have been, or the check before one failed.
   */
  generation: number;
}

const NO_MOVES: WalletMoves = { running: null, generation: 0 };

let moves: ReadonlyMap<string, WalletMoves> = new Map();
const listeners = new Set<() => void>();

/** Either letter case names the same wallet, so a move that runs counts in both. */
const keyOf = (walletId: string) => walletId.toLowerCase();

const movesOf = (walletId: string) => moves.get(keyOf(walletId)) ?? NO_MOVES;

function update(walletId: string, next: WalletMoves) {
  moves = new Map(moves).set(keyOf(walletId), next);
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * The moves of the wallet. They outlive the screen, so that a second press starts no
 * other move while one runs. What became of a move that ended is the wallet's to say
 * (`useWalletHold`): this app keeps nothing of it.
 */
export function useMoves(walletId: string): WalletMoves {
  return useSyncExternalStore(subscribe, () => movesOf(walletId));
}

/**
 * Words beside a move that failed, where the raw error does not say it: one that may
 * have been sent is held by the wallet, whose hold stands above the button.
 */
export function moveFailureNote(error: unknown): string | null {
  return isDashSdkError(error) && error.delivery === 'maybeSent'
    ? platformRefusalNote(error) ??
        'This may have gone through. A shielded sync settles it.'
    : null;
}

/**
 * Sends `amount`, the `movableCredits` the user was shown, from the identity's
 * `account` to the wallet's own shielded address: a shielded transfer, so that
 * neither the amount nor the destination becomes public. Nothing is sent when the
 * wallet says another amount by now. Once it ended, the wallet is asked what holds it.
 */
export async function movePrivateBalance({
  managerId,
  walletId,
  identityId,
  account,
  amount,
}: {
  managerId: string;
  walletId: string;
  identityId: string;
  account: number;
  amount: string;
}): Promise<void> {
  const { running, generation } = movesOf(walletId);
  if (running !== null) {
    throw new Error(
      'Another move of this wallet is running, so nothing was sent.',
    );
  }
  update(walletId, { running: amount, generation });
  // Unless the wallet says that nothing was sent, the amount has to be read again
  let isOutdated = true;
  try {
    const recipient = await shieldedDefaultAddress(
      managerId,
      walletId,
      ORDINARY_ACCOUNT,
    );
    if (recipient === null) {
      throw new Error("The wallet's shielded balance is not set up yet.");
    }
    const { movableCredits } = await receivedShieldedPayments(
      managerId,
      walletId,
      identityId,
    );
    if (movableCredits !== amount) {
      throw new Error(
        'What can be moved changed since it was read, so nothing was sent. Read it again.',
      );
    }
    try {
      await thenReadHold(managerId, walletId, () =>
        shieldedTransfer(managerId, { walletId, account, recipient, amount }),
      );
    } catch (error) {
      isOutdated = !(isDashSdkError(error) && error.delivery === 'notSent');
      throw error;
    }
  } finally {
    update(walletId, {
      running: null,
      generation: isOutdated ? generation + 1 : generation,
    });
  }
}
