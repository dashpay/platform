/**
 * What the tracked masternode screens decide by themselves, as the reference
 * apps' screens do (`MasternodeDisplay` and `MasternodeCredits` in
 * SwiftExampleApp and KotlinExampleApp): how a record reads, which amount a
 * withdrawal form starts from, how a failed withdrawal reads, and whether it
 * holds the form. Nothing here knows what a key is, which roles can sign or
 * what a withdrawal may be: the SDK answers those.
 *
 * It also keeps, in memory for the app's lifetime (nothing is stored on the
 * device), the withdrawals that run or whose outcome is not known. No private
 * key ever reaches this file.
 */
import { useSyncExternalStore } from 'react';
import { isDashSdkError } from '@dashevo/react-native-sdk';
import type { MasternodeKeyRole } from '@dashevo/react-native-sdk';
import { platformRefusalNote } from '../../format';
import { base58OfHex } from '../identities/format';
import { creditsAsDash } from '../names/Rows';
import { reversedHex } from './syncShared';

// ---------------------------------------------------------------------------
// Display
// ---------------------------------------------------------------------------

/**
 * A wire-order proTxHash as explorers print it, shortened to its first and
 * last six characters: the `<short>` of the screens' testIDs.
 */
export function proTxHashShort(proTxHash: string): string {
  const hex = reversedHex(proTxHash);
  return hex.length < 12 ? hex : `${hex.slice(0, 6)}…${hex.slice(-6)}`;
}

export function typeName(isEvonode: boolean): string {
  return isEvonode ? 'Evonode' : 'Masternode';
}

const ROLE_NAMES: Readonly<Record<MasternodeKeyRole, string>> = {
  owner: 'Owner',
  voting: 'Voting',
  operator: 'Operator',
  platformNode: 'Platform node',
  ownerPayout: 'Payout address',
  operatorPayout: 'Operator payout address',
};

/** Every key role, in the SDK's order: what the capabilities are asked for. */
export const KEY_ROLES = Object.keys(ROLE_NAMES) as MasternodeKeyRole[];

export function roleName(role: MasternodeKeyRole): string {
  return ROLE_NAMES[role] ?? role;
}

/** The name of a role as the withdrawal form's key picker offers it. */
export function withdrawalKeyName(role: MasternodeKeyRole): string {
  return `${roleName(role)} key`;
}

/**
 * The Platform identity id of a masternode as the balance query takes it:
 * its proTxHash in display order (the records carry wire order), in Base58.
 */
export function masternodeIdentityId(proTxHash: string): string {
  return base58OfHex(reversedHex(proTxHash));
}

/**
 * An error in words: the SDK's own message, then Platform's consensus code
 * when the error carries one. The SDK never puts a key or a search text in a
 * message.
 */
export function describeError(error: unknown): string {
  const message =
    error instanceof Error && error.message !== ''
      ? error.message
      : String(error);
  if (isDashSdkError(error) && error.consensusCode !== null) {
    return `${message}\n\nConsensus error code: ${error.consensusCode}`;
  }
  return message;
}

// ---------------------------------------------------------------------------
// Withdrawal
// ---------------------------------------------------------------------------

/** About 0.005 DASH of fee headroom kept back from a full withdrawal, in credits. */
export const FEE_HEADROOM_CREDITS = 500_000_000n;

/** The wallet's code of a masternode withdrawal whose outcome is not known. */
export const WITHDRAWAL_UNCONFIRMED = 42;

/** A balance as the SDK returns it, or `null` for anything else. */
function creditsOf(text: string | null | undefined): bigint | null {
  return typeof text === 'string' && /^\d+$/.test(text) ? BigInt(text) : null;
}

/** Whether `balance` is a balance above zero: only then is a withdrawal offered. */
export function hasCredits(balance: string | null): boolean {
  return (creditsOf(balance) ?? 0n) > 0n;
}

/** The amount the form starts from, in credits: the balance less the fee headroom. */
export function defaultWithdrawal(balance: string | null): string {
  const credits = creditsOf(balance) ?? 0n;
  return credits > FEE_HEADROOM_CREDITS
    ? (credits - FEE_HEADROOM_CREDITS).toString()
    : '0';
}

/**
 * The credits `amountText` stands for, or `null` when it is not a whole
 * number of credits, is zero or is above `balance`. Only what keeps the
 * form's Withdraw button off: Platform decides what a withdrawal may be.
 */
export function withdrawalAmount(
  amountText: string,
  balance: string | null,
): string | null {
  const amount = creditsOf(amountText.trim());
  const available = creditsOf(balance);
  if (amount === null || available === null) {
    return null;
  }
  return amount === 0n || amount > available ? null : amount.toString();
}

/**
 * Whether an error of the withdraw call holds the form, so that no second
 * withdrawal is offered until the user released the hold.
 *
 * Only a failure the wallet classed as not sent (`delivery` `notSent`: a key
 * that is not the chosen role's, a destination of another network) is an
 * ordinary error: nothing left the wallet, so a new attempt with the
 * corrected input can be made at once (repeating the same one is no use).
 * Everything else holds: the
 * withdrawal-unconfirmed error (wallet code 42), any failure classed as
 * possibly sent or as holding a lock, a failure with no class at all, which
 * is how the result of a paid call arrives when it could not be handed back,
 * and anything thrown that is not an SDK error. Read from the error's
 * class, never from its text.
 *
 * Text that is not a key never gets here: the form runs the SDK's local key
 * check first ({@link keyCheckFailedText}).
 */
export function mayHaveBeenSent(error: unknown): boolean {
  if (!isDashSdkError(error)) {
    return true;
  }
  // The unconfirmed error holds whatever class it came with.
  if (error.domain === 'wallet' && error.code === WITHDRAWAL_UNCONFIRMED) {
    return true;
  }
  return error.delivery !== 'notSent';
}

/**
 * What the form shows when the SDK's local key check throws, for example on
 * text that is not a key or a WIF of another network. The check runs before
 * the withdrawal is submitted, so nothing was sent and the form is not held.
 */
export function keyCheckFailedText(error: unknown): string {
  return `Nothing was sent. ${describeError(error)}`;
}

export const UNCONFIRMED_NOTE =
  "The withdrawal may have reached the network, but its result couldn't be confirmed: " +
  'it may have gone through. Check whether it went through before trying again.';

/** The text of a withdrawal whose outcome is not known, shown while it holds the form. */
export function unconfirmedText(error: unknown): string {
  return `${platformRefusalNote(error) ?? UNCONFIRMED_NOTE}\n\n${describeError(
    error,
  )}`;
}

/**
 * The balances shown under a held withdrawal's text: the one the withdrawal
 * was submitted on and, once a read since then returned one, the one last
 * read. Shown to inform: it releases nothing. `null` without a balance at
 * submission.
 */
export function heldBalancesText(
  submitted: string | null,
  now: string | null,
): string | null {
  if (submitted === null) {
    return null;
  }
  const submittedPart = `Balance when submitted: ${creditsAsDash(submitted)}.`;
  return now === null
    ? submittedPart
    : `${submittedPart} Balance now: ${creditsAsDash(now)}.`;
}

export const RELEASE_LABEL = 'Withdrawal checked: release';
export const RELEASE_DIALOG_TITLE = 'Release this withdrawal?';
// A balance is not offered as evidence: it cannot attribute a change to this
// withdrawal.
export const RELEASE_DIALOG_TEXT =
  'Release only after checking whether the withdrawal went through, for example by ' +
  'confirming the payout on Core. A balance change alone does not prove the outcome. ' +
  'A new withdrawal may otherwise pay twice.';

// ---------------------------------------------------------------------------
// Scope
// ---------------------------------------------------------------------------

/**
 * What a tracked masternode screen's state belongs to: the session's manager
 * and the network it was opened for. When it changes the screen starts over,
 * and an answer to a call made under another scope is dropped.
 */
export function managerScope(
  managerId: string,
  managerStoreNames: Readonly<Record<string, string>>,
): string {
  return `${managerId}\n${managerStoreNames[managerId] ?? ''}`;
}

/**
 * The key of a masternode's withdrawal hold: the network (a manager whose
 * network this app does not know is its own) and the masternode. A hold
 * belongs to the network the withdrawal was submitted on, whichever manager
 * is open for it later.
 */
export function withdrawalHoldKey(
  managerId: string,
  managerStoreNames: Readonly<Record<string, string>>,
  proTxHash: string,
): string {
  const network = managerStoreNames[managerId];
  return `${
    network === undefined ? `manager ${managerId}` : `network ${network}`
  }\n${proTxHash.toLowerCase()}`;
}

// ---------------------------------------------------------------------------
// Withdrawal holds
// ---------------------------------------------------------------------------

/**
 * A withdrawal that keeps its masternode's form from submitting another.
 *
 * - `running`: an attempt was started and has not ended, whichever screen
 *   started it. Its end decides.
 * - `held`: its outcome is not known, so it may have executed. It is never
 *   released automatically: no balance read settles it, since a balance
 *   changes for other reasons too (credits the evonode earns, another
 *   withdrawal or a transfer from the same identity). The user checks
 *   whether the withdrawal went through and releases it.
 */
export interface WithdrawalHold {
  state: 'running' | 'held';
  /** What the screen shows of a held withdrawal; `null` while it runs. */
  text: string | null;
  /** The balance the form held when the withdrawal was submitted. */
  submittedBalance: string | null;
}

type Listener = () => void;

let holds: Readonly<Record<string, WithdrawalHold>> = {};
const holdListeners = new Set<Listener>();
// How many times each key's hold changed, and how many times all were dropped.
let holdChanges: Readonly<Record<string, number>> = {};
let holdResets = 0;

/** Publishes `next`, in which the hold of `key` changed (`null`: every key's). */
function publishHolds(
  next: Readonly<Record<string, WithdrawalHold>>,
  key: string | null,
): void {
  holds = next;
  if (key === null) {
    holdResets += 1;
  } else {
    holdChanges = { ...holdChanges, [key]: (holdChanges[key] ?? 0) + 1 };
  }
  holdListeners.forEach(listener => listener());
}

function subscribeHolds(listener: Listener): () => void {
  holdListeners.add(listener);
  return () => {
    holdListeners.delete(listener);
  };
}

/** A withdrawal attempt about to start, for {@link withdrawalHolds.acquire}. */
export function newWithdrawalAttempt(
  submittedBalance: string | null,
): WithdrawalHold {
  return { state: 'running', text: null, submittedBalance };
}

/**
 * The withdrawal holds, by {@link withdrawalHoldKey}, and the only place
 * that decides whether a withdrawal may start and what its end may change.
 * A screen never decides either from what it rendered:
 *
 * - an attempt starts only through {@link withdrawalHolds.acquire}, which
 *   refuses while the key has any hold, running or held, so of two submits
 *   in one tick one sends nothing;
 * - an attempt's end ({@link withdrawalHolds.settle}, or
 *   {@link withdrawalHolds.markHeld}) changes the key's hold only while it
 *   is still that attempt's own, so a completion never clears or replaces
 *   another attempt's hold;
 * - {@link withdrawalHolds.release} ends only the held withdrawal the user
 *   was shown.
 *
 * A hold is its attempt: holds are compared by identity. Only the three
 * fields of {@link WithdrawalHold} are ever kept: never a key, an amount or
 * a destination.
 *
 * In JavaScript memory only: a JavaScript reload, the app being killed and a
 * crash all drop every hold, a withdrawal that was still running included.
 * After any of those the user must check the last withdrawal before
 * submitting another; nothing here remembers it.
 *
 * Unlike the marketplace trade hold (`names/state.ts`), a hold does not end
 * when its screens close: it stays until the user releases it, on the
 * masternode's screen or on Tracked masternode calls.
 */
export const withdrawalHolds = {
  get(key: string): WithdrawalHold | undefined {
    return holds[key];
  },
  /**
   * A token that differs after any change to the hold of `key`: a
   * withdrawal started, ended or was released. What was read of the
   * masternode's balance across such a change says nothing about now.
   */
  changes(key: string): string {
    return `${holdResets}:${holdChanges[key] ?? 0}`;
  },
  /**
   * Starts `attempt` (from {@link newWithdrawalAttempt}) for `key`. `false`,
   * with nothing changed, while the key has a hold of any state: the caller
   * then makes no SDK call.
   */
  acquire(key: string, attempt: WithdrawalHold): boolean {
    if (holds[key] !== undefined || attempt.state !== 'running') {
      return false;
    }
    publishHolds({ ...holds, [key]: attempt }, key);
    return true;
  },
  /**
   * `attempt` ended with nothing left open (it succeeded, or nothing was
   * sent): its hold is removed. `false`, with nothing changed, when the
   * key's hold is not this attempt.
   */
  settle(key: string, attempt: WithdrawalHold): boolean {
    if (holds[key] !== attempt) {
      return false;
    }
    const rest = { ...holds };
    delete rest[key];
    publishHolds(rest, key);
    return true;
  },
  /**
   * `attempt` ended with an outcome that is not known: its running hold
   * becomes a held one, which is returned. `null`, with nothing changed,
   * when the key's hold is not this attempt.
   */
  markHeld(
    key: string,
    attempt: WithdrawalHold,
    text: string,
  ): WithdrawalHold | null {
    if (holds[key] !== attempt) {
      return null;
    }
    const held: WithdrawalHold = {
      state: 'held',
      text,
      submittedBalance: attempt.submittedBalance,
    };
    publishHolds({ ...holds, [key]: held }, key);
    return held;
  },
  /**
   * The user checked the held withdrawal `shown` and releases it. `false`,
   * with nothing changed, when the key's hold is not that one any more, or
   * when it still runs.
   */
  release(key: string, shown: WithdrawalHold): boolean {
    if (shown.state !== 'held' || holds[key] !== shown) {
      return false;
    }
    const rest = { ...holds };
    delete rest[key];
    publishHolds(rest, key);
    return true;
  },
  /** Drops every hold. For tests. */
  reset(): void {
    publishHolds({}, null);
  },
};

/** The hold of `key`, re-rendering when it changes. */
export function useWithdrawalHold(key: string): WithdrawalHold | undefined {
  return useSyncExternalStore(subscribeHolds, () => holds[key]);
}

/**
 * Why no withdrawal of the masternode can be submitted now, or `null`: the
 * words for a refused {@link withdrawalHolds.acquire}. The raw
 * `trackedMasternodeWithdraw` call rejects with it, as the form's Withdraw
 * button is off.
 */
export function withdrawalRefusal(
  hold: WithdrawalHold | undefined,
): string | null {
  if (hold === undefined) {
    return null;
  }
  return hold.state === 'running'
    ? 'a withdrawal of this masternode is still running'
    : 'a withdrawal of this masternode may have gone through: check it, then release it';
}
