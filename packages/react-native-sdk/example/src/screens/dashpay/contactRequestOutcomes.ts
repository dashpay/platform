/**
 * What the contact screens say of a request through a key exchange that
 * failed, and whether it may have been paid for. The words are those of
 * SwiftExampleApp and KotlinExampleApp (`ContactRequestOutcomes`), but for the
 * controls they name, which are this app's.
 *
 * Whether a payment went out is Rust's to say (`delivery`). This only reads it:
 * where nothing says that a call sent nothing, it counts as possibly sent, and
 * the app then never offers a new one.
 */
import { Platform } from 'react-native';
import {
  isDashSdkError,
  KEY_EXCHANGE_ERROR_CODES,
} from '@dashevo/react-native-sdk';
import type { DashSdkError } from '@dashevo/react-native-sdk';
import { platformRefusalNote } from '../../format';
import { KEYS_CARD_TITLES } from '../identities/keysCardTitles';

/** The `wallet` codes the contact screens have words for (`PlatformWalletFFIResultCode`). */
export const WALLET_CODES = {
  invalidHandle: 1,
  invalidParameter: 2,
  signingKeyUnavailable: 31,
  protocolVersionNotActive: 70,
  privateContactRequestPending: 71,
  privateContactPaymentsNotRestored: 72,
  privateContactRecoveryUnsupported: 73,
  privateContactStoreNotRead: 74,
  sdkPinnedBelowProtocolVersion: 75,
  publicContactRequestUnconfirmed: 76,
} as const;

/** Rust's `wallet` code of `error`, or `null` when it carries none. */
export function walletCode(error: unknown): number | null {
  return isDashSdkError(error) && error.domain === 'wallet' ? error.code : null;
}

// ---------------------------------------------------------------------------
// Texts
// ---------------------------------------------------------------------------

export const PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE =
  'This may have gone through. It shows up once private requests are read: press Refresh on ' +
  'Contacts and requests, or Sync private requests on Add contact. Do not submit it again.';

export const PAID_NOT_READ_BACK_MESSAGE =
  'Your request is paid for, but it has not been read back yet. It shows up after the next sync ' +
  'of requests; do not send it again.';

/** Code 71 or 124 as not sent: another request to the contact, not this one. */
export const ANOTHER_REQUEST_MESSAGE =
  'Another private request to this contact is still being sent, or may already be paid for, so ' +
  'nothing new was sent. Sync requests before you try again.';

export const ALREADY_SENT_MESSAGE =
  'This contact already has your request. Nothing new was sent, and nothing was paid.';

export const PRIVATE_REQUEST_PENDING_MESSAGE =
  'A private request to this contact is pending. It clears once the request is read back from the ' +
  'private store, or once its payment can no longer land, which can take a while. Sync private ' +
  'requests to check.';

export const KEY_EXCHANGE_REQUEST_PENDING_MESSAGE =
  'Your private request to this contact is still settling. It clears once the request is read ' +
  'back. Sync requests to check.';

export const PUBLIC_REQUEST_UNCONFIRMED_MESSAGE =
  'This request may have gone through; it is being checked. The next sync settles it.';

export const HOLDS_UNAVAILABLE_MESSAGE =
  'Could not read whether a private request to this contact is pending. Sync private requests to ' +
  'check again.';

export const SETTING_UP_PRIVATE_PAYMENTS_MESSAGE =
  "Setting up this wallet's private payments. Contact requests wait until it finishes.";

export const PRIVATE_STORE_NOT_READ_MESSAGE =
  'Still reading private contact requests. Nothing was sent; try again in a moment.';

export const SDK_PINNED_MESSAGE =
  "This build's SDK is pinned below the protocol version private contact requests need. " +
  "Raise or remove the SDK's protocol version pin.";

/** The one error of a read that trying again never mends (code 31). */
export const MISSING_RECOVERY_PHRASE_MESSAGE =
  "This wallet's recovery phrase is not stored on this device, and the wallet needs it to tell " +
  'which requests it sent.';

export const WALLET_CLOSING_MESSAGE =
  'The wallet is being closed, so nothing was sent. Try again once it is open.';

export function restoreFailedMessage(reason: string): string {
  return (
    `Restoring this wallet's private payments failed: ${reason}. Contact requests wait until a ` +
    'restore succeeds.'
  );
}

/** Names the card that adds the keys a request waits for. Says nothing of whether anything was sent. */
export function addKeysFirstMessage(
  keys: keyof typeof KEYS_CARD_TITLES,
): string {
  return (
    'This identity needs new keys for this contact request. Add them with ' +
    `"${KEYS_CARD_TITLES[keys]}" on Identities > Identity > Keys > Add or disable keys, then try again.`
  );
}

/** What a key exchange refusal says instead of the wallet's own text, by code. */
function refusalMessage(error: DashSdkError): string | null {
  switch (error.code) {
    case WALLET_CODES.privateContactRecoveryUnsupported:
      return "This storage backend can't protect private payments, so private contact requests are off.";
    case WALLET_CODES.sdkPinnedBelowProtocolVersion:
      return SDK_PINNED_MESSAGE;
    case KEY_EXCHANGE_ERROR_CODES.noShieldedFunds:
      return (
        'This wallet has no shielded funds to pay with. Shield some funds, or wait until pending ' +
        'ones settle, then try again.'
      );
    case KEY_EXCHANGE_ERROR_CODES.shieldedBalanceNotKnown:
      return (
        "This wallet's shielded balance has not been read yet. Let the shielded sync finish, then " +
        'try again.'
      );
    case KEY_EXCHANGE_ERROR_CODES.signingKeyMissing:
      return addKeysFirstMessage('keyExchangeKeys');
    case KEY_EXCHANGE_ERROR_CODES.recipientUnavailable:
      return (
        'This contact cannot be reached through a key exchange yet: their identity has no key for ' +
        'one. They have to add it first.'
      );
    case KEY_EXCHANGE_ERROR_CODES.readNotSettled:
      return (
        'The wallet could not finish checking its key exchanges with the network.' +
        (error.retryable ? ' Try again in a moment.' : '')
      );
    case KEY_EXCHANGE_ERROR_CODES.signingTurnedOff:
      return (
        'The network has turned off the signatures key exchanges need, so no private request can ' +
        'be sent through one.'
      );
    case KEY_EXCHANGE_ERROR_CODES.requestsUsedUp:
      return (
        'This identity has used up its private requests to this contact, so no more can be sent. ' +
        'The contact stays as it is.'
      );
    default:
      return null;
  }
}

/** The error's own text, with Platform's refusal first when Rust marked it, and the consensus code. */
export function errorText(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error);
  const refusal = platformRefusalNote(error);
  if (refusal !== null) {
    return [refusal, message].filter(line => line !== '').join('\n');
  }
  const consensus =
    isDashSdkError(error) && error.consensusCode !== null
      ? `Consensus error code: ${error.consensusCode}`
      : '';
  return (
    [message, consensus].filter(line => line !== '').join('\n\n') ||
    'unknown error'
  );
}

const SAYS_NOTHING_WAS_SENT = [
  'nothing was sent',
  'nothing new was sent',
  'nothing was signed or sent',
];

/**
 * `reason` after the plain words that nothing was sent, unless it says so
 * itself: the wallet's own text, which can be a bare transport error, never
 * stands alone.
 */
export function nothingSent(reason: string): string {
  const lower = reason.toLowerCase();
  return SAYS_NOTHING_WAS_SENT.some(words => lower.includes(words))
    ? reason
    : `Nothing was sent. ${reason}`;
}

// ---------------------------------------------------------------------------
// Outcomes
// ---------------------------------------------------------------------------

/** How a send, an accept or a read before one that failed ended. */
export type ContactRequestOutcome =
  /** The payment may be on chain: do not submit again. */
  | { kind: 'mayHaveGoneThrough' }
  /** Paid for and not read back yet: do not submit again. */
  | { kind: 'paidNotReadBack' }
  /** Another private request to the contact is not settled; nothing new was sent. */
  | { kind: 'anotherRequestPending' }
  /** A public request to the contact awaits its outcome; nothing was signed. */
  | { kind: 'publicRequestUnconfirmed' }
  /** The wallet's private payments are not restored; nothing was sent. */
  | { kind: 'privatePaymentsNotRestored' }
  /** Nothing was sent, for the reason in `message`. */
  | { kind: 'failed'; message: string };

/** Whether the contact may have the request, so that no new one may be offered. */
export function mayHaveBeenSent(outcome: ContactRequestOutcome): boolean {
  return (
    outcome.kind === 'mayHaveGoneThrough' || outcome.kind === 'paidNotReadBack'
  );
}

/**
 * Whether an error with no class was raised before Rust was asked. Rust classes
 * every failure of the calls that pay, so what the module or an SDK checks itself
 * is all that is left: `bridge` and `keystore`, and an SDK's own refusal, which
 * has no code on Android. On iOS every wallet error has the code of its case, and
 * the Swift SDK refuses with two: a manager that shuts down, and an argument.
 */
function wasRefusedBeforeRust(error: DashSdkError): boolean {
  if (error.domain === 'bridge' || error.domain === 'keystore') {
    return true;
  }
  return Platform.OS === 'ios'
    ? error.domain === 'wallet' &&
        (error.code === WALLET_CODES.invalidHandle ||
          error.code === WALLET_CODES.invalidParameter)
    : error.code === null;
}

/** The outcome of an attempt that sent nothing. */
function refusalOf(error: unknown): ContactRequestOutcome {
  if (isDashSdkError(error) && error.domain === 'wallet') {
    switch (error.code) {
      case WALLET_CODES.privateContactRequestPending:
      case KEY_EXCHANGE_ERROR_CODES.pending:
        return { kind: 'anotherRequestPending' };
      case WALLET_CODES.privateContactPaymentsNotRestored:
        return { kind: 'privatePaymentsNotRestored' };
      case WALLET_CODES.privateContactStoreNotRead:
        return { kind: 'failed', message: PRIVATE_STORE_NOT_READ_MESSAGE };
      default: {
        const message = refusalMessage(error);
        if (message !== null) {
          return { kind: 'failed', message };
        }
      }
    }
  }
  return { kind: 'failed', message: errorText(error) };
}

/**
 * How an attempt that threw `error` ended. `wasCalled`: whether the send or the
 * accept was called. Until then nothing was sent, whatever class the error
 * carries: Rust gives every wallet failure one, and that of a failed name
 * lookup is `maybeSent`.
 */
export function outcomeOf(
  error: unknown,
  wasCalled: boolean,
): ContactRequestOutcome {
  if (!wasCalled) {
    return refusalOf(error);
  }
  if (!isDashSdkError(error)) {
    // Not from the module: nothing says that the call sent nothing.
    return { kind: 'mayHaveGoneThrough' };
  }
  const code = walletCode(error);
  if (code === WALLET_CODES.privateContactRequestPending) {
    return {
      kind:
        error.delivery === 'maybeSent'
          ? 'paidNotReadBack'
          : 'anotherRequestPending',
    };
  }
  if (code === WALLET_CODES.publicContactRequestUnconfirmed) {
    return { kind: 'publicRequestUnconfirmed' };
  }
  if (error.delivery === 'notSent') {
    return refusalOf(error);
  }
  if (error.delivery === null && wasRefusedBeforeRust(error)) {
    return code === WALLET_CODES.invalidHandle
      ? { kind: 'failed', message: WALLET_CLOSING_MESSAGE }
      : refusalOf(error);
  }
  return { kind: 'mayHaveGoneThrough' };
}

/** Why it ended so, for a sentence that says itself that nothing was sent. */
export function reasonOf(
  outcome: ContactRequestOutcome,
  error: unknown,
): string {
  switch (outcome.kind) {
    case 'mayHaveGoneThrough':
      // One marked as Platform's refusal says so instead, and holds the same way.
      return platformRefusalNote(error) === null
        ? PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
        : errorText(error);
    case 'paidNotReadBack':
      return PAID_NOT_READ_BACK_MESSAGE;
    case 'anotherRequestPending':
      return ANOTHER_REQUEST_MESSAGE;
    case 'publicRequestUnconfirmed':
      return PUBLIC_REQUEST_UNCONFIRMED_MESSAGE;
    case 'privatePaymentsNotRestored':
      return SETTING_UP_PRIVATE_PAYMENTS_MESSAGE;
    case 'failed':
      return outcome.message;
  }
}

/** The whole text of it, for a place that says nothing else. */
export function textOf(outcome: ContactRequestOutcome, error: unknown): string {
  const reason = reasonOf(outcome, error);
  return outcome.kind === 'failed' ? nothingSent(reason) : reason;
}
