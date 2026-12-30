/**
 * The three requests through a key exchange the contact screens send, each with
 * the same steps: read the requests, ask for the route once more, then the call
 * that pays. They run in `contactRequests`, past the screen that started them.
 * ← KotlinExampleApp's `ContactRequestRuns.kt`.
 *
 * Nothing here is repeated by itself: one tap is at most one paying call.
 */
import {
  acceptContactRequestThroughKeyExchange,
  dashPaySyncNow,
  sendKeyExchangeContactRequest,
  sendKeyExchangeContactRequestFromCode,
} from '@dashevo/react-native-sdk';
import type { KeyExchangeRequestIntent } from '@dashevo/react-native-sdk';
import { hexToBase58 } from '../contracts/model';
import { contactRequestReads, rowsOfIdentity } from './contactRequestReads';
import type { ContactRequestReadsState } from './contactRequestReads';
import {
  contactRequests,
  endOfSend,
  endOfSendFromCode,
  heldRequest,
  pairKey,
} from './contactRequests';
import type {
  ContactRequest,
  RequestEnd,
  RequestKind,
} from './contactRequests';
import {
  nextStep,
  readContactRequestRoute,
  requestFrom,
  ROUTE_CHANGED_MESSAGE,
} from './contactRequestRoutes';
import type { ContactPair } from './contactRequestRoutes';

/** The shielded account that pays for what the contact screens send, the default of both SDKs. */
const PAYING_ACCOUNT = 0;

export const REQUEST_MISSING_MESSAGE =
  'Request not in local state. Press Refresh on Contacts and requests, then try again.';

/** The stored rows between the pair's two identities. */
export function rowsOfPair(reads: ContactRequestReadsState, pair: ContactPair) {
  const contact = pair.contactId.trim().toLowerCase();
  return (
    rowsOfIdentity(reads, pair.managerId, pair.walletId, pair.identityId) ?? []
  ).filter(row => row.contactIdentityId.toLowerCase() === contact);
}

/** What a sentence calls the contact: its alias, or the start of its base58 id. */
export function contactNameInText(
  reads: ContactRequestReadsState,
  pair: ContactPair,
): string {
  const alias = rowsOfPair(reads, pair)
    .map(row => row.contactAlias?.trim())
    .find(name => name !== undefined && name !== '');
  return alias ?? idInText(pair.contactId);
}

/** What a sentence calls an identity: the start of its base58 id. */
export function idInText(identityId: string): string {
  const id = identityId.trim();
  return `${(hexToBase58(id) ?? id).slice(0, 12)}…`;
}

/** Shows what a request changed: the stored rows now, and again after a DashPay sync. */
async function showWhatChanged(pair: ContactPair): Promise<void> {
  const load = () =>
    contactRequestReads
      .loadRows(pair.managerId, pair.walletId, pair.identityId)
      .catch(() => undefined);
  await load();
  await dashPaySyncNow(pair.managerId).catch(() => undefined);
  await load();
}

/** Reads the route once more, then makes `pay` where it is still a key exchange. */
function run(
  request: ContactRequest,
  pay: (called: () => void) => Promise<RequestEnd>,
): boolean {
  const running = contactRequests.start(request, async called => {
    const route = await readContactRequestRoute(request.pair);
    const step = nextStep(route, 'keyExchange');
    if (step.kind !== 'go') {
      const reason =
        step.kind === 'stop' ? step.message : ROUTE_CHANGED_MESSAGE;
      return { kind: 'notSent', reason, route };
    }
    return pay(called);
  });
  running?.then(end => {
    if (end.kind !== 'notSent') {
      showWhatChanged(request.pair);
    }
  });
  return running !== null;
}

function send(
  request: ContactRequest,
  intent: KeyExchangeRequestIntent,
): boolean {
  const { account, accountLabel, code } = request;
  const { managerId, walletId, identityId, contactId } = request.pair;
  return run(request, async called => {
    called();
    if (code !== undefined) {
      return endOfSendFromCode(
        await sendKeyExchangeContactRequestFromCode(managerId, walletId, {
          account,
          senderId: identityId,
          recipientId: contactId,
          code,
        }),
      );
    }
    return endOfSend(
      await sendKeyExchangeContactRequest(managerId, walletId, {
        account,
        senderId: identityId,
        recipientId: contactId,
        intent,
        ...(accountLabel === undefined ? {} : { accountLabel }),
      }),
    );
  });
}

/** Accepts with the reply `request`. */
function reply(request: ContactRequest): boolean {
  const { pair } = request;
  return run(request, async called => {
    const theirs = await requestFrom(pair);
    if (theirs === 'answered') {
      return { kind: 'alreadySent' };
    }
    if (theirs === 'missing') {
      return { kind: 'notSent', reason: REQUEST_MISSING_MESSAGE, route: null };
    }
    called();
    await acceptContactRequestThroughKeyExchange(
      pair.managerId,
      pair.walletId,
      pair.identityId,
      pair.contactId,
      request.account,
    );
    return { kind: 'sent' };
  });
}

/** A request of the contact screens, not sent yet. */
const newRequest = (
  pair: ContactPair,
  kind: RequestKind,
  contactName: string,
): ContactRequest => ({
  pair,
  kind,
  contactName,
  account: PAYING_ACCOUNT,
  isRetry: false,
});

/**
 * Sends the first request through a key exchange to the contact. One already sent
 * that way is found and not paid for again. With `code`, the contact code the
 * contact was found by, it is sent from that, so that it can carry the code's proof.
 * Returns whether it started.
 */
export function sendFirstRequest(
  pair: ContactPair,
  contactName: string,
  { accountLabel, code }: { accountLabel?: string; code?: string } = {},
): boolean {
  return send(
    { ...newRequest(pair, 'first', contactName), accountLabel, code },
    'first',
  );
}

/**
 * Sends another request, which gives the contact a new shielded address. Each
 * one can be paid for, so it starts only from the user's own confirmation, and
 * it cannot be asked for as a retry. Returns whether it started.
 */
export function sendRotation(pair: ContactPair, contactName: string): boolean {
  return send(newRequest(pair, 'rotation', contactName), 'rotation');
}

/** Accepts the contact's request with a reply. Returns whether it started. */
export function sendReply(pair: ContactPair, contactName: string): boolean {
  return reply(newRequest(pair, 'reply', contactName));
}

/**
 * Asks the wallet again about the request of the pair that may be paid for: the
 * same one, with its kind, its account, its label and the code it was sent from,
 * whatever a form or a list shows now. The wallet decides whether anything is sent. Returns whether it
 * started: not where this app does not know what it sent.
 */
export function askWalletAgain(pair: ContactPair): boolean {
  const held = heldRequest(contactRequests.current(), pairKey(pair));
  if (held === null) {
    return false;
  }
  // The handles of now: the manager may have been opened again.
  const again = { ...held, pair, isRetry: true };
  return again.kind === 'reply' ? reply(again) : send(again, 'first');
}
