/**
 * The three requests through a key exchange the contact screens send, each with
 * the same steps: read the requests, ask for the route once more, then the call
 * that pays. They run in `contactRequests`, past the screen that started them.
 * ← KotlinExampleApp's `KeyExchangeRequests.kt`.
 *
 * Nothing here is repeated by itself: one tap is at most one paying call.
 */
import {
  acceptContactRequestThroughKeyExchange,
  dashPaySyncNow,
  sendKeyExchangeContactRequest,
} from '@dashevo/react-native-sdk';
import type { KeyExchangeRequestIntent } from '@dashevo/react-native-sdk';
import { hexToBase58 } from '../contracts/model';
import { contactRequestReads, rowsOfIdentity } from './contactRequestReads';
import type { ContactRequestReadsState } from './contactRequestReads';
import { contactRequests, endOfSend } from './contactRequests';
import type { ContactRequest, RequestEnd } from './contactRequests';
import {
  nextStep,
  readContactRequestRoute,
  requestFrom,
  ROUTE_CHANGED_MESSAGE,
} from './contactRequestRoutes';
import type { ContactPair } from './contactRequestRoutes';

/** The shielded account that pays, the default of both SDKs. */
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
  accountLabel?: string,
): boolean {
  const { managerId, walletId, identityId, contactId } = request.pair;
  return run(request, async called => {
    called();
    return endOfSend(
      await sendKeyExchangeContactRequest(managerId, walletId, {
        account: PAYING_ACCOUNT,
        senderId: identityId,
        recipientId: contactId,
        intent,
        ...(accountLabel === undefined ? {} : { accountLabel }),
      }),
    );
  });
}

/**
 * Sends the first request to the contact. One already sent is found and not
 * paid for again, so this is also what asks the wallet again (`isRetry`).
 * Returns whether it started.
 */
export function sendFirstRequest(
  pair: ContactPair,
  contactName: string,
  {
    accountLabel,
    isRetry = false,
  }: { accountLabel?: string; isRetry?: boolean } = {},
): boolean {
  return send(
    { pair, kind: 'first', contactName, isRetry },
    'first',
    accountLabel,
  );
}

/**
 * Sends another request, which gives the contact a new shielded address. Each
 * one can be paid for, so it starts only from the user's own confirmation, and
 * it cannot be asked for as a retry. Returns whether it started.
 */
export function sendRotation(pair: ContactPair, contactName: string): boolean {
  return send(
    { pair, kind: 'rotation', contactName, isRetry: false },
    'rotation',
  );
}

/** Accepts the contact's request with a reply. Returns whether it started. */
export function sendReply(
  pair: ContactPair,
  contactName: string,
  { isRetry = false }: { isRetry?: boolean } = {},
): boolean {
  return run({ pair, kind: 'reply', contactName, isRetry }, async called => {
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
      PAYING_ACCOUNT,
    );
    return { kind: 'sent' };
  });
}
