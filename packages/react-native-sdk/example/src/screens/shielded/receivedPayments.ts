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

/** Shown with a payment that its receiver cannot use alone. */
export const NEEDS_OTHERS_NOTE =
  'This is not more than the fee of a private payment, so it cannot be spent on its own.';

/**
 * Shown on a contact's page while the wallet cannot name the contact of every
 * payment: one of them can be to an earlier address of this contact.
 */
export const UNKNOWN_CONTACT_NOTE =
  'Private payments may be missing here: at least one arrived at an address this identity gave a contact, and the contact requests read so far do not say which.';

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

/** The payment a received activity entry stands for, `undefined` for any other entry. */
export function paymentOfEntry(
  received: ReceivedShieldedPayments | null,
  entry: ShieldedActivityEntry,
): ReceivedShieldedPayment | undefined {
  // 2: received
  return entry.kind === 2
    ? received?.payments.find(payment =>
        entry.noteCommitments.includes(payment.noteCommitment),
      )
    : undefined;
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

/** Why nothing can be moved although there is a balance, `null` where that is not so. */
export function belowFeeText(
  balance: ShieldedIdentityBalance | null,
  received: ReceivedShieldedPayments | null,
): string | null {
  const isTaken =
    balance?.kind === 'available' &&
    balance.credits !== '0' &&
    received?.movableCredits === '0';
  return isTaken
    ? `This cannot be moved: a private payment costs at least ${creditsToDash(
        received.loneTransferFee,
      )}, which takes all of it. It can be moved once more has arrived.`
    : null;
}

/** A move of one wallet that runs, or that may have been sent. */
export type MoveState =
  | { kind: 'running' }
  | { kind: 'held'; message: string; refusal: string | null };

let states: ReadonlyMap<string, MoveState> = new Map();
const listeners = new Set<() => void>();

function setState(wallet: string, state: MoveState | null) {
  const next = new Map(states);
  if (state === null) {
    next.delete(wallet);
  } else {
    next.set(wallet, state);
  }
  states = next;
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * The move of `wallet` that runs or may have been sent. It outlives the screen:
 * a second one is refused until the user releases the first, or the app ends.
 */
export function useMove(wallet: string): MoveState | undefined {
  return useSyncExternalStore(subscribe, () => states.get(wallet));
}

/** The user checked the move that may have been sent. */
export function releaseMove(wallet: string) {
  if (states.get(wallet)?.kind === 'held') {
    setState(wallet, null);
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
  if (states.has(walletId)) {
    throw new Error(
      'Another move of this wallet is running or on hold, so nothing was sent.',
    );
  }
  setState(walletId, { kind: 'running' });
  let after: MoveState | null = null;
  try {
    const recipient = await shieldedDefaultAddress(
      managerId,
      walletId,
      ORDINARY_ACCOUNT,
    );
    if (recipient === null) {
      throw new Error("The wallet's shielded balance is not set up yet.");
    }
    try {
      await shieldedTransfer(managerId, {
        walletId,
        account,
        recipient,
        amount,
      });
    } catch (error) {
      // Only what the wallet says was not sent leaves the way free
      if (!(isDashSdkError(error) && error.delivery === 'notSent')) {
        after = {
          kind: 'held',
          message: error instanceof Error ? error.message : String(error),
          refusal: isDashSdkError(error) ? platformRefusalNote(error) : null,
        };
      }
      throw error;
    }
  } finally {
    setState(walletId, after);
  }
}
