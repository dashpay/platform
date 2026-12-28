/**
 * What the app makes of the private payments an identity received
 * (`receivedShieldedPayments`), and of moving them to the wallet's shielded
 * balance, as SwiftExampleApp and KotlinExampleApp do.
 */
import { useSyncExternalStore } from 'react';
import {
  isDashSdkError,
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

/**
 * Whose address a received activity entry was paid to, `null` for any other entry
 * and where the wallet does not say one for all of it: an older version put
 * several payments in one entry, beside the sum of them.
 */
export function originOfEntry(
  received: ReceivedShieldedPayments | null,
  entry: ShieldedActivityEntry,
): string | null {
  // 2: received
  if (entry.kind !== 2) {
    return null;
  }
  const origins = new Set(
    entry.noteCommitments.map(note => {
      const payment = received?.payments.find(
        ({ noteCommitment }) => noteCommitment === note,
      );
      return payment === undefined ? null : originText(payment.paidTo);
    }),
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
 * Credits of `account` that a payment holds which is not settled yet, `null` where
 * none are. The private balance leaves them out, and they are not gone.
 */
export function reservedOf(
  state: ShieldedBalanceState | undefined,
  account: number,
): string | null {
  const credits =
    state?.kind === 'ready'
      ? state.accounts.find(row => row.account === account)?.reservedCredits
      : undefined;
  return credits === undefined || credits === '0' ? null : credits;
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

/** A move of one wallet that runs, or that may have been sent. */
export type MoveState = { amount: string } & (
  | { kind: 'running' }
  | { kind: 'held'; message: string; refusal: string | null }
);

/** The moves of one wallet since the app started. */
interface WalletMoves {
  current: MoveState | null;
  /** How many were sent, or may have been. A balance read before one is out of date. */
  sent: number;
}

const NO_MOVES: WalletMoves = { current: null, sent: 0 };

let moves: ReadonlyMap<string, WalletMoves> = new Map();
const listeners = new Set<() => void>();

/** Either letter case names the same wallet, so a hold counts in both. */
const keyOf = (walletId: string) => walletId.toLowerCase();

const movesOf = (walletId: string) => moves.get(keyOf(walletId)) ?? NO_MOVES;

function update(walletId: string, change: Partial<WalletMoves>) {
  moves = new Map(moves).set(keyOf(walletId), {
    ...movesOf(walletId),
    ...change,
  });
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * The moves of the wallet. They outlive the screen: a second move is refused
 * until the user releases one that may have been sent. This app has no storage of
 * its own, so a restart or a reload forgets the hold. The wallet does not forget
 * the payment: `movableCredits` leaves its notes out until a sync settles it.
 */
export function useMoves(walletId: string): WalletMoves {
  return useSyncExternalStore(subscribe, () => movesOf(walletId));
}

/** The user checked the move that may have been sent. */
export function releaseMove(walletId: string) {
  if (movesOf(walletId).current?.kind === 'held') {
    update(walletId, { current: null });
  }
}

/**
 * Sends `amount`, the `movableCredits` the user was shown, from the identity's
 * `account` to the wallet's own shielded address: a shielded transfer, so that
 * neither the amount nor the destination becomes public. One that may have been
 * sent holds the wallet's next move.
 */
export async function movePrivateBalance({
  managerId,
  walletId,
  account,
  amount,
}: {
  managerId: string;
  walletId: string;
  account: number;
  amount: string;
}): Promise<void> {
  if (movesOf(walletId).current !== null) {
    throw new Error(
      'Another move of this wallet is running or on hold, so nothing was sent.',
    );
  }
  update(walletId, { current: { kind: 'running', amount } });
  let after: MoveState | null = null;
  let isSent = false;
  try {
    const recipient = await shieldedDefaultAddress(
      managerId,
      walletId,
      ORDINARY_ACCOUNT,
    );
    if (recipient === null) {
      throw new Error("The wallet's shielded balance is not set up yet.");
    }
    isSent = true;
    try {
      await shieldedTransfer(managerId, {
        walletId,
        account,
        recipient,
        amount,
      });
    } catch (error) {
      // Only what the wallet says was not sent leaves the way free
      if (isDashSdkError(error) && error.delivery === 'notSent') {
        isSent = false;
      } else {
        after = {
          kind: 'held',
          amount,
          message: error instanceof Error ? error.message : String(error),
          refusal: isDashSdkError(error) ? platformRefusalNote(error) : null,
        };
      }
      throw error;
    }
  } finally {
    update(walletId, {
      current: after,
      sent: movesOf(walletId).sent + (isSent ? 1 : 0),
    });
  }
}
