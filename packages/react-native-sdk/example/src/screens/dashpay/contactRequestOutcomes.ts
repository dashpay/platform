/**
 * What the contact screens say of a request through a key exchange that
 * failed, and whether it may have been paid for. The words are those of
 * SwiftExampleApp and KotlinExampleApp (`ContactRequestOutcomes`), but for the
 * controls they name, which are this app's.
 *
 * Whether a payment went out is Rust's to say (`delivery`). This only reads it:
 * where nothing says that a call sent nothing, it counts as possibly sent. That
 * is text alone: what is offered next is the wallet's to say (`contactStanding.ts`).
 */
import {
  isDashSdkError,
  KEY_EXCHANGE_ERROR_CODES,
  SHIELDED_BALANCE_HELD_ERROR_CODE,
} from '@dashevo/react-native-sdk';
import type { DashSdkError } from '@dashevo/react-native-sdk';
import { platformRefusalNote } from '../../format';
import { KEYS_CARD_TITLES } from '../identities/keysCardTitles';

/** The `wallet` codes the contact screens have words for (`PlatformWalletFFIResultCode`). */
export const WALLET_CODES = {
  signingKeyUnavailable: 31,
  protocolVersionNotActive: 70,
  privateContactRequestPending: 71,
  privateContactPaymentsNotRestored: 72,
  privateContactRecoveryUnsupported: 73,
  privateContactStoreNotRead: 74,
  sdkPinnedBelowProtocolVersion: 75,
  publicContactRequestUnconfirmed: 76,
  /** Of a contact request only where it is sent from a contact code. */
  shieldedTipRecipientMismatch: 86,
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

export const CODE_OWNER_CHANGED_MESSAGE =
  'The username of this code belongs to somebody else now. Scan the code again to see whom a ' +
  'request would go to.';

/** Said of a request that went out from a contact code. How its owner sees it, only their device knows. */
export const SENT_WITH_CODE_PROOF_MESSAGE =
  'Sent, with the proof that it came from their code. They have to accept it.';
export const SENT_WITHOUT_CODE_PROOF_MESSAGE =
  'Sent. They will see it as an ordinary request.';

export const PRIVATE_REQUEST_PENDING_MESSAGE =
  'A private request to this contact is pending. It clears once the request is read back from the ' +
  'private store, or once its payment can no longer land, which can take a while. Sync private ' +
  'requests to check.';

export const KEY_EXCHANGE_REQUEST_PENDING_MESSAGE =
  'Your private request to this contact is still settling. It clears once the request is read ' +
  'back. Sync requests to check.';

export const PUBLIC_REQUEST_UNCONFIRMED_MESSAGE =
  'This request may have gone through; it is being checked. The next sync settles it.';

/** Where the wallet could not say how the requests to a contact stand. */
export const STANDING_UNKNOWN_MESSAGE =
  'Could not read whether a private request to this contact is pending. Sync private requests to ' +
  'check again.';

/** Where the wallet does not name the request it waits for. */
export const EARLIER_UNSETTLED_MESSAGE =
  'An earlier request to this contact is not settled yet. Sync private requests to check.';

export const NOT_READ_YET_MESSAGE =
  'The wallet has not read all requests to this contact yet. Sync private requests first.';

/** The same on the page of the contact's request, where Accept stays on and reads them itself. */
export const REPLY_NOT_READ_YET_MESSAGE =
  'The wallet has not read all requests to this contact yet, so it may not know of a reply that ' +
  'you sent. Accept reads them first.';

/** Said where nobody tapped anything yet. */
export const HAS_OUR_REQUEST_MESSAGE =
  'This contact already has a request from you.';

/** Of a rotation that may have been sent, once nothing is on its way. The page says when the last one was sent. */
export const ROTATION_SETTLED_MESSAGE =
  'Nothing is on its way to this contact any more. Check when the last private address was sent ' +
  'before you send another: each one sent is paid for.';

/** Of a request that was refused for an earlier one, once that is settled. */
export const EARLIER_SETTLED_MESSAGE =
  'Nothing new was sent, because an earlier request to this contact was not settled. It is now, ' +
  'so you can try again.';

export const SETTING_UP_PRIVATE_PAYMENTS_MESSAGE =
  "Setting up this wallet's private payments. Contact requests wait until it finishes.";

export const PRIVATE_STORE_NOT_READ_MESSAGE =
  'Still reading private contact requests. Nothing was sent; try again in a moment.';

export const SDK_PINNED_MESSAGE =
  "This build's SDK is pinned below the protocol version private contact requests need. " +
  "Raise or remove the SDK's protocol version pin.";

export const REQUESTS_USED_UP_MESSAGE =
  'This identity has used up its private requests to this contact, so no more can be sent. The ' +
  'contact stays as it is.';

/** The one error of a read that trying again never mends (code 31). */
export const MISSING_RECOVERY_PHRASE_MESSAGE =
  "This wallet's recovery phrase is not stored on this device, and the wallet needs it to tell " +
  'which requests it sent.';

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
    case SHIELDED_BALANCE_HELD_ERROR_CODE:
      return (
        'Your free shielded funds do not cover this payment. Others are held by an earlier ' +
        'payment that is not settled yet. Let the shielded sync settle it, then try again.'
      );
    case KEY_EXCHANGE_ERROR_CODES.noShieldedFunds:
      return 'This wallet has no shielded funds to pay with. Shield some funds, then try again.';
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
      return REQUESTS_USED_UP_MESSAGE;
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

/** `text` for a contact another request may be in flight to: that nothing new was sent. */
export function nothingNewSent(text: string): string {
  return text.replace(/([Nn])othing was sent/g, '$1othing new was sent');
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
  /**
   * Nothing was sent, for the reason in `message`. `isCodeOver`: the contact code it was
   * sent from names somebody else now, so it has to be read again first.
   */
  | { kind: 'failed'; message: string; isCodeOver?: true };

/** Whether the contact may have the request. */
export function mayHaveBeenSent(outcome: ContactRequestOutcome): boolean {
  return (
    outcome.kind === 'mayHaveGoneThrough' || outcome.kind === 'paidNotReadBack'
  );
}

/** Whether it says that a request, this one or an earlier one, may be on its way. */
export const isUnsettledOutcome = (outcome: ContactRequestOutcome): boolean =>
  mayHaveBeenSent(outcome) ||
  outcome.kind === 'anotherRequestPending' ||
  outcome.kind === 'publicRequestUnconfirmed';

/** The outcome of an attempt that sent nothing. */
function refusalOf(error: unknown): ContactRequestOutcome {
  if (isDashSdkError(error) && error.domain === 'wallet') {
    switch (error.code) {
      case WALLET_CODES.privateContactRequestPending:
      case KEY_EXCHANGE_ERROR_CODES.pending:
        return { kind: 'anotherRequestPending' };
      case WALLET_CODES.publicContactRequestUnconfirmed:
        return { kind: 'publicRequestUnconfirmed' };
      case WALLET_CODES.privateContactPaymentsNotRestored:
        return { kind: 'privatePaymentsNotRestored' };
      case WALLET_CODES.privateContactStoreNotRead:
        return { kind: 'failed', message: PRIVATE_STORE_NOT_READ_MESSAGE };
      case WALLET_CODES.shieldedTipRecipientMismatch:
        return {
          kind: 'failed',
          message: CODE_OWNER_CHANGED_MESSAGE,
          isCodeOver: true,
        };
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
 * carries. From then on only the wallet's own class says so (`notSent`): an
 * error without one, from the module or an SDK, can come from after the payment,
 * and counts as possibly paid.
 */
export function outcomeOf(
  error: unknown,
  wasCalled: boolean,
): ContactRequestOutcome {
  if (!wasCalled || (isDashSdkError(error) && error.delivery === 'notSent')) {
    return refusalOf(error);
  }
  return isDashSdkError(error) &&
    error.delivery === 'maybeSent' &&
    walletCode(error) === WALLET_CODES.privateContactRequestPending
    ? { kind: 'paidNotReadBack' }
    : { kind: 'mayHaveGoneThrough' };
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
