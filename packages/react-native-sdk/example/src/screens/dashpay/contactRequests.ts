/**
 * The app's requests through a key exchange while they run, how they ended, and
 * what the wallet holds for each pair: first requests, replies and rotations.
 *
 * Each one pays. It reads the network for up to half a minute and then proves
 * for about another, so a screen that is left meanwhile must neither stop it,
 * nor start a second one, nor lose how it ended. So this store lives outside
 * the React tree, as long as the JavaScript bundle: one request runs at a time
 * for a pair, whatever its kind, and every screen that offers one reads what is
 * offered here (`offersOf`). Whether a request may be sent at all stays the
 * wallet's to say. ← KotlinExampleApp's `ContactRequestCoordinator`,
 * SwiftExampleApp's `ContactRequestActivity`.
 *
 * Lost with the bundle (a reload, the end of the app): Rust's saved payment
 * decides then.
 */
import { useSyncExternalStore } from 'react';
import type { KeyExchangeRequestFromCode } from '@dashevo/react-native-sdk';
import {
  allowsSubmission,
  canRotate,
  hasOurRequest,
  holdsMessage,
  isAwaitingOutcome,
  isKnownToHold,
  isPending,
  isSettled,
  NO_HOLDS_READ,
  allowsKeyExchangeRetry,
  readPairHolds,
  withOutcome,
} from './contactRequestHolds';
import type { PairHolds } from './contactRequestHolds';
import {
  mayHaveBeenSent,
  outcomeOf,
  PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
  reasonOf,
  SENT_WITH_CODE_PROOF_MESSAGE,
  SENT_WITHOUT_CODE_PROOF_MESSAGE,
  textOf,
} from './contactRequestOutcomes';
import type { ContactRequestOutcome } from './contactRequestOutcomes';
import type { ContactPair, RouteRead } from './contactRequestRoutes';

export type RequestKind = 'first' | 'reply' | 'rotation';

/** What was asked for. */
export interface ContactRequest {
  pair: ContactPair;
  kind: RequestKind;
  /** What a text calls the contact. */
  contactName: string;
  /** The shielded account that pays. */
  account: number;
  /** The label that goes out with a first request or a rotation. */
  accountLabel?: string;
  /**
   * The contact code that a first request is sent from, which takes no label. It has a
   * key in it, so it is for the call alone: never shown or logged.
   */
  code?: string;
  /** The user asked the wallet again about one that is held. Never for a rotation. */
  isRetry: boolean;
}

export type RequestEnd =
  /**
   * The contact has it. For a reply the wallet does not say whether it was sent just now.
   * `hasCodeProof`: whether it carries the proof that it came from the contact code it was
   * sent from, as the wallet says, and left out for every other.
   */
  | { kind: 'sent'; hasCodeProof?: boolean }
  /** The contact had it before, or was answered before. Nothing was sent. */
  | { kind: 'alreadySent'; hasCodeProof?: boolean }
  /**
   * It stopped before anything was sent. `route` is what the read before the
   * send gave, when that stopped it. `reason` is `null` once it is over: that
   * read had failed, and a later one did not.
   */
  | { kind: 'notSent'; reason: string | null; route: RouteRead | null }
  /**
   * The send or the accept was called and threw. `isHeld`: the wallet's read
   * made since holds the pair, so that hold says how the payment stands.
   */
  | {
      kind: 'failed';
      outcome: ContactRequestOutcome;
      /** Why, for a sentence that says itself that nothing was sent. */
      reason: string;
      /** The whole text of it. */
      text: string;
      isHeld: boolean;
    };

/** The last request of a pair that ended. `isTold`: the user has seen it. */
export interface EndedRequest {
  request: ContactRequest;
  end: RequestEnd;
  isTold: boolean;
}

export interface ContactRequestsState {
  running: Readonly<Record<string, ContactRequest>>;
  ended: Readonly<Record<string, EndedRequest>>;
  holds: Readonly<Record<string, PairHolds>>;
  /**
   * How often what a read that failed left to say was over since the app was
   * started, by wallet: the requests were read, or one of them arrived.
   */
  reads: Readonly<Record<string, number>>;
  /**
   * The pairs whose first request or reply may be paid for, until one ended as
   * arrived, or the wallet has the request or, asked again, says that nothing is
   * on its way (`endedByWallet`). Only asking the wallet again is offered
   * meanwhile, however often that fails: an attempt that sent nothing says nothing
   * about the payment before it, and neither does a hold that is gone. Each with
   * all that went out with it: that same request is what the wallet is asked about
   * again.
   */
  unsettled: ReadonlyMap<string, ContactRequest>;
  /**
   * The pairs whose rotation may be paid for while the wallet holds nothing for
   * it. A repeated one pays again, so none starts there until the wallet, asked
   * again, says that nothing is on its way (`endedByWallet`).
   */
  unsettledRotations: ReadonlySet<string>;
}

const initial: ContactRequestsState = {
  running: {},
  ended: {},
  holds: {},
  reads: {},
  unsettled: new Map(),
  unsettledRotations: new Set(),
};

let state = initial;
/** Counts the starts and ends of each pair: a read of its holds made across one says nothing. */
const changes = new Map<string, number>();
/** Counts the reads of holds: one that began before another whose answer is shown says nothing new. */
let readCount = 0;
/** The last read whose answer counts, by pair. */
const lastReads = new Map<string, number>();
/** Counts the deletions of each wallet (`untilDeleted`). */
const deletions = new Map<string, number>();
const listeners = new Set<() => void>();

function update(
  change: (current: ContactRequestsState) => ContactRequestsState,
): void {
  state = change(state);
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** The store's state; re-renders on every change. */
export function useContactRequests(): ContactRequestsState {
  return useSyncExternalStore(
    subscribe,
    () => state,
    () => state,
  );
}

/**
 * A pair by its wallet and its two ids, which may be typed in either letter case.
 * An identity can be loaded in two wallets, and what one of them sends or holds
 * says nothing of the other. Not by its manager: that gets a new id each time it is
 * opened, and what may be paid for must not be forgotten then. Two that are open at
 * once are of two networks, which share no identity.
 */
export function pairKey(
  pair: Pick<ContactPair, 'walletId' | 'identityId' | 'contactId'>,
): string {
  return [pair.walletId, pair.identityId, pair.contactId]
    .map(id => id.trim().toLowerCase())
    .join('|');
}

/**
 * To be called before something is asked of a wallet over several calls. What it
 * returns says whether the wallet is still the same one: one restored from the same
 * phrase has the id of the deleted one, and what that one was asked or read says
 * nothing of it.
 */
export function untilDeleted(walletId: string): () => boolean {
  const wallet = walletId.trim().toLowerCase();
  const before = deletions.get(wallet);
  return () => deletions.get(wallet) === before;
}

/** An id left empty names no pair. The module refuses such a call before it asks the wallet. */
const namesPair = (pair: Pick<ContactPair, 'identityId' | 'contactId'>) =>
  pair.identityId.trim() !== '' && pair.contactId.trim() !== '';

function without<T>(
  entries: Readonly<Record<string, T>>,
  key: string,
): Readonly<Record<string, T>> {
  const rest = { ...entries };
  delete rest[key];
  return rest;
}

const withKey = (keys: ReadonlySet<string>, key: string) =>
  new Set([...keys, key]);

const withoutUnsettled = (
  unsettled: ReadonlyMap<string, ContactRequest>,
  key: string,
) => new Map([...unsettled].filter(([kept]) => kept !== key));

const walletKey = (managerId: string, walletId: string) =>
  `${managerId}\n${walletId.toLowerCase()}`;

/** Changes when what a read of the wallet's requests that failed left to say is over. */
export const readsOf = (
  current: ContactRequestsState,
  managerId: string,
  walletId: string,
): number => current.reads[walletKey(managerId, walletId)] ?? 0;

const oneMoreRead = (
  current: ContactRequestsState,
  managerId: string,
  walletId: string,
) => ({
  ...current.reads,
  [walletKey(managerId, walletId)]: readsOf(current, managerId, walletId) + 1,
});

export function holdsOf(current: ContactRequestsState, key: string): PairHolds {
  return current.holds[key] ?? NO_HOLDS_READ;
}

/** Whether a first request or a reply of the pair may be paid for. */
export function isUnsettled(
  current: ContactRequestsState,
  key: string,
): boolean {
  return current.unsettled.has(key);
}

/**
 * The first request or the reply of the pair that this app sent and that may be
 * paid for, as it went out, or `null` where it knows of none, as after a restart
 * or for one that the wallet refused. Only this one is asked about again: one
 * built anew from a form or a list could be another one than the wallet holds.
 */
export function heldRequest(
  current: ContactRequestsState,
  key: string,
): ContactRequest | null {
  return current.unsettled.get(key) ?? null;
}

const isDelivered = (end: RequestEnd) =>
  end.kind === 'sent' || end.kind === 'alreadySent';

/**
 * Whether it was refused because another request to the contact may be in flight.
 * The screens say so, and offer nothing that sends beside it (`offersOf`).
 */
const isRefusedAsPending = (ended: EndedRequest | undefined) =>
  ended?.end.kind === 'failed' &&
  ended.end.outcome.kind === 'anotherRequestPending';

/** Whether how it ended says of this request, or of the one it was refused for, that it may be on its way. */
export const saysThatOneMayBeSent = ({ end }: EndedRequest) =>
  end.kind === 'failed' &&
  (mayHaveBeenSent(end.outcome) ||
    end.outcome.kind === 'anotherRequestPending' ||
    end.outcome.kind === 'publicRequestUnconfirmed');

/** Whether it was refused as the contact code it was sent from names somebody else now. */
export const saysThatCodeIsOver = (ended: EndedRequest | undefined) =>
  ended?.end.kind === 'failed' &&
  ended.end.outcome.kind === 'failed' &&
  ended.end.outcome.isCodeOver === true;

/** Whether it was refused for another request, of any kind, that may be on its way. */
export const isRefusedForAnother = (ended: EndedRequest | undefined) =>
  isRefusedAsPending(ended) ||
  (ended?.end.kind === 'failed' &&
    ended.end.outcome.kind === 'publicRequestUnconfirmed');

/**
 * After the wallet was asked again since the last request of the pair ended: once
 * it says that nothing to the contact is on its way, that one is not either,
 * whatever was told when it ended. The read made as it ended does not count: what
 * was told is the answer to a tap that can pay, and has to be seen first. One that
 * landed is told by `settledByRead`, which comes before this.
 */
function endedByWallet(
  current: ContactRequestsState,
  key: string,
  holds: PairHolds,
): ContactRequestsState {
  if (!isSettled(holds)) {
    return current;
  }
  const last = current.ended[key];
  const isOver = last !== undefined && saysThatOneMayBeSent(last);
  return {
    ...current,
    unsettled: withoutUnsettled(current.unsettled, key),
    ended: isOver ? without(current.ended, key) : current.ended,
    unsettledRotations: new Set(
      [...current.unsettledRotations].filter(kept => kept !== key),
    ),
  };
}

/**
 * What is left to say of a pair after a read of what the wallet holds for it, so
 * that no text says that a request may be in flight once the wallet knows better:
 *
 * - The wallet has our request. There is nothing left to wait for. One that may
 *   have been paid for, or that the wallet held, was sent. One it did not hold was
 *   there before, and the send that was refused for it paid nothing.
 * - It ended the hold that a refusal was about. Only where the wallet was asked
 *   (`isAsked`, see `readHolds`).
 */
function settledByRead(
  current: ContactRequestsState,
  key: string,
  holds: PairHolds,
  isAsked: boolean,
): ContactRequestsState {
  const last = current.ended[key];
  const isRefused = isRefusedAsPending(last);
  if (hasOurRequest(holds)) {
    const waited = current.unsettled.get(key);
    const refused =
      isRefused && last?.request.kind !== 'rotation' ? last : undefined;
    const request = waited ?? refused?.request;
    current = {
      ...current,
      unsettled: withoutUnsettled(current.unsettled, key),
    };
    if (request !== undefined) {
      const wasHeld =
        waited !== undefined ||
        (refused?.end.kind === 'failed' && refused.end.isHeld);
      const { managerId, walletId } = request.pair;
      const end = { kind: wasHeld ? 'sent' : 'alreadySent' } as const;
      return {
        ...current,
        ended: { ...current.ended, [key]: { request, end, isTold: false } },
        reads: oneMoreRead(current, managerId, walletId),
      };
    }
  }
  if (last?.end.kind !== 'failed' || !isRefusedForAnother(last)) {
    return current;
  }
  if (isKnownToHold(holds) && !last.end.isHeld) {
    const held = { ...last, end: { ...last.end, isHeld: true } };
    return { ...current, ended: { ...current.ended, [key]: held } };
  }
  return isAsked &&
    last.end.isHeld &&
    holds.read === 'read' &&
    !isKnownToHold(holds)
    ? { ...current, ended: without(current.ended, key) }
    : current;
}

/** Whether a rotation may be paid for, or was refused for another request that may be on its way. */
function isRotationUnsettled(
  current: ContactRequestsState,
  key: string,
): boolean {
  const last = current.ended[key];
  return (
    current.unsettledRotations.has(key) ||
    (last?.request.kind === 'rotation' && saysThatOneMayBeSent(last))
  );
}

export interface RequestOffers {
  /** A first request or an accept. */
  submit: boolean;
  /** Asking the wallet again about the request that may be paid for (`heldRequest`). */
  retry: boolean;
  rotation: boolean;
}

/**
 * What may be offered for a pair, by what the wallet holds and this app's own
 * requests. Nothing while one runs: the wallet holds that pair too, so its hold
 * alone cannot tell the two apart. Nor what was refused last for another request
 * that may be in flight, also where the wallet shows no hold: the screen says so,
 * until the requests were read (`forget`).
 */
export function offersOf(
  current: ContactRequestsState,
  key: string,
): RequestOffers {
  if (current.running[key] !== undefined) {
    return { submit: false, retry: false, rotation: false };
  }
  const holds = holdsOf(current, key);
  const isFree = allowsSubmission(holds);
  const held = heldRequest(current, key);
  const last = current.ended[key];
  const refused = isRefusedForAnother(last) ? last?.request.kind : null;
  return {
    submit:
      isFree && held === null && (refused === null || refused === 'rotation'),
    retry: held !== null && allowsKeyExchangeRetry(holds),
    rotation: isFree && canRotate(holds) && !isRotationUnsettled(current, key),
  };
}

const noun = (request: ContactRequest) =>
  request.kind === 'reply' ? 'private reply' : 'private request';

/** What a request that runs says. */
export function runningMessage(request: ContactRequest): string {
  return (
    `Sending your ${noun(request)} to ${
      request.contactName
    }. This takes a minute or two, and ` + 'goes on if you leave this page.'
  );
}

/** How a request that was sent from a contact code went out, or `null` for every other. */
export function sentFromCodeMessage(
  end: Extract<RequestEnd, { kind: 'sent' }>,
): string | null {
  if (end.hasCodeProof === undefined) {
    return null;
  }
  return end.hasCodeProof
    ? SENT_WITH_CODE_PROOF_MESSAGE
    : SENT_WITHOUT_CODE_PROOF_MESSAGE;
}

/** The whole of how a request ended, for a place that shows nothing else about the contact. */
export function endMessage({ request, end }: EndedRequest): string {
  const subject = `Your ${noun(request)} to ${request.contactName}`;
  switch (end.kind) {
    case 'sent': {
      const how = sentFromCodeMessage(end);
      return how === null
        ? `${subject} was sent.`
        : `${subject} was ${how[0].toLowerCase()}${how.slice(1)}`;
    }
    case 'alreadySent':
      return `${subject} had arrived before. Nothing new was sent, and nothing was paid.`;
    case 'notSent':
      return [`${subject} was not sent.`, end.reason].filter(Boolean).join(' ');
    case 'failed':
      if (mayHaveBeenSent(end.outcome)) {
        return `${subject}: ${end.text}`;
      }
      return end.outcome.kind === 'publicRequestUnconfirmed'
        ? `${subject} was not sent, because an earlier one may have gone through and is being checked. The next sync settles it.`
        : `${subject} was not sent. ${end.reason}`;
  }
}

/**
 * Why nothing may be sent to the contact now, or `null` when something may. Not where
 * the private payments of the wallet are not restored: the wallet refuses each call
 * then before it pays, and tries again to restore them.
 */
function whyBusy(key: string): string | null {
  const running = state.running[key];
  if (running !== undefined) {
    return `${runningMessage(running)} Nothing new was sent.`;
  }
  if (isUnsettled(state, key)) {
    return (
      'A private request to this contact may already be paid for, so nothing new was sent. Check the ' +
      'contact on DashPay > Add contact, and ask the wallet again there.'
    );
  }
  const last = state.ended[key];
  if (last?.end.kind === 'failed' && isRefusedForAnother(last)) {
    return last.end.text;
  }
  if (isRotationUnsettled(state, key)) {
    return (
      'A new private address for this contact may already be paid for, so nothing new was sent. ' +
      "Another one can be sent once the wallet says so: press Check on the contact's page."
    );
  }
  // What the wallet was last seen to hold is asked about again only where the
  // user confirms it. It stands after a read that failed, as on the screens.
  const holds = holdsOf(state, key);
  return isPending(holds) || isAwaitingOutcome(holds)
    ? `${holdsMessage(holds)} Nothing new was sent.`
    : null;
}

function changed(key: string): void {
  changes.set(key, (changes.get(key) ?? 0) + 1);
}

function begin(key: string, request: ContactRequest): void {
  changed(key);
  update(current => ({
    ...current,
    running: { ...current.running, [key]: request },
    ended: without(current.ended, key),
    // Asked again is only what may be paid for already.
    unsettled: request.isRetry
      ? new Map(current.unsettled).set(key, request)
      : current.unsettled,
  }));
}

function finish(
  key: string,
  request: ContactRequest,
  answer: RequestEnd,
  holds: PairHolds,
): void {
  changed(key);
  // What is asked for again was held: this wallet may have paid for it.
  const end: RequestEnd =
    request.isRetry && answer.kind === 'alreadySent'
      ? { ...answer, kind: 'sent' }
      : answer;
  const mayBePaid = end.kind === 'failed' && mayHaveBeenSent(end.outcome);
  const isHeld = end.kind === 'failed' && end.isHeld;
  const isRotation = request.kind === 'rotation';
  const { managerId, walletId } = request.pair;
  update(current => {
    let { unsettled, reads } = current;
    if (!isRotation && mayBePaid) {
      unsettled = new Map(unsettled).set(key, request);
    } else if (isDelivered(end)) {
      unsettled = withoutUnsettled(unsettled, key);
      reads = oneMoreRead(current, managerId, walletId);
    }
    const next: ContactRequestsState = {
      running: without(current.running, key),
      ended: { ...current.ended, [key]: { request, end, isTold: false } },
      holds: { ...current.holds, [key]: holds },
      reads,
      unsettled,
      unsettledRotations:
        isRotation && mayBePaid && !isHeld
          ? withKey(current.unsettledRotations, key)
          : current.unsettledRotations,
    };
    return settledByRead(next, key, holds, true);
  });
}

/** How `error` ended a request. `wasCalled`: whether the call that pays was made. */
function endOfFailure(
  error: unknown,
  wasCalled: boolean,
  isHeld: boolean,
): RequestEnd {
  const outcome = outcomeOf(error, wasCalled);
  return wasCalled
    ? {
        kind: 'failed',
        outcome,
        reason: reasonOf(outcome, error),
        text: textOf(outcome, error),
        isHeld,
      }
    : { kind: 'notSent', reason: reasonOf(outcome, error), route: null };
}

/** What a send answered. An answer that is neither says nothing about the payment. */
export function endOfSend(outcome: unknown): RequestEnd {
  if (outcome === 'sent' || outcome === 'alreadySent') {
    return { kind: outcome };
  }
  return {
    kind: 'failed',
    outcome: { kind: 'mayHaveGoneThrough' },
    reason: PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
    text: PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
    isHeld: false,
  };
}

/** The same for a send from a contact code. That its proof could not be read says nothing of the send. */
export function endOfSendFromCode(
  sent: KeyExchangeRequestFromCode | null | undefined,
): RequestEnd {
  const end = endOfSend(sent?.outcome);
  return (end.kind === 'sent' || end.kind === 'alreadySent') &&
    typeof sent?.hasContactCodeProof === 'boolean'
    ? { ...end, hasCodeProof: sent.hasContactCodeProof }
    : end;
}

export const contactRequests = {
  current: (): ContactRequestsState => state,

  /**
   * Starts `send` for the request's pair, unless what is known now offers none
   * of its kind. Returns the promise of its end, or `null` when it did not
   * start. `send` calls its argument right before the call that can pay: only
   * from then on may a failure mean that something was sent.
   */
  start(
    request: ContactRequest,
    send: (called: () => void) => Promise<RequestEnd>,
  ): Promise<RequestEnd> | null {
    const key = pairKey(request.pair);
    const offers = offersOf(state, key);
    const isOffered = {
      first: request.isRetry ? offers.retry : offers.submit,
      reply: request.isRetry ? offers.retry : offers.submit,
      rotation: offers.rotation && !request.isRetry,
    }[request.kind];
    if (!isOffered) {
      return null;
    }
    begin(key, request);
    return (async () => {
      let wasCalled = false;
      let end: RequestEnd;
      try {
        end = await send(() => {
          wasCalled = true;
        });
      } catch (error) {
        end = endOfFailure(error, wasCalled, false);
      }
      // Read before it counts as ended: whether the wallet holds the pair
      // decides what is offered next.
      const before = holdsOf(state, key);
      const isSameWallet = untilDeleted(request.pair.walletId);
      const read = await readPairHolds(
        request.pair,
        end.kind === 'failed' ? withOutcome(before, end.outcome) : before,
      );
      const holds = isSameWallet() ? read : NO_HOLDS_READ;
      if (end.kind === 'failed') {
        end = { ...end, isHeld: isKnownToHold(holds) };
      }
      finish(key, request, end, holds);
      return end;
    })();
  },

  /**
   * Makes the one paying `call` of an Action and records it as the request of
   * its pair, so that no other one starts meanwhile. Rejects without calling
   * where one runs, or may be paid for already. What the wallet holds is not
   * read after it, so no screen offers anything for the pair until it is
   * checked there.
   */
  track<T>(
    request: ContactRequest,
    call: () => Promise<T>,
    endOf: (value: T) => RequestEnd,
  ): Promise<T> {
    if (!namesPair(request.pair)) {
      return call();
    }
    const key = pairKey(request.pair);
    const refusal = whyBusy(key);
    if (refusal !== null) {
      return Promise.reject(new Error(refusal));
    }
    begin(key, request);
    const settle = (end: RequestEnd) =>
      finish(key, request, end, {
        ...(end.kind === 'failed'
          ? withOutcome(holdsOf(state, key), end.outcome)
          : holdsOf(state, key)),
        read: 'notRead',
      });
    const promise = (async () => call())();
    promise.then(
      value => settle(endOf(value)),
      error => settle(endOfFailure(error, true, false)),
    );
    return promise;
  },

  /**
   * Makes `call`, another one that sends to the contact or answers it, unless a
   * request through a key exchange of the pair runs or may be paid for, or another
   * one to the contact is known not to be settled.
   */
  unlessBusy<T>(
    pair: Pick<ContactPair, 'walletId' | 'identityId' | 'contactId'>,
    call: () => Promise<T>,
  ): Promise<T> {
    const refusal = namesPair(pair) ? whyBusy(pairKey(pair)) : null;
    return refusal === null ? call() : Promise.reject(new Error(refusal));
  },

  /**
   * Reads what the wallet holds for the pair. A read made across a start or an end,
   * or across the deletion of the wallet, is dropped, and one that ends after a later
   * one did. `isAsked`: nothing that was to bring the wallet up to date before
   * this failed. Else it only shows what the wallet knew before, and what the last
   * request was told stands, with nothing offered beside it that sends. That our
   * request arrived is true either way.
   */
  async readHolds(pair: ContactPair, isAsked = true): Promise<PairHolds> {
    const key = pairKey(pair);
    const at = changes.get(key);
    readCount += 1;
    const read = readCount;
    const isSameWallet = untilDeleted(pair.walletId);
    const holds = await readPairHolds(pair, holdsOf(state, key));
    if (
      read > (lastReads.get(key) ?? 0) &&
      changes.get(key) === at &&
      isSameWallet()
    ) {
      lastReads.set(key, read);
      update(current => {
        const next = settledByRead(
          { ...current, holds: { ...current.holds, [key]: holds } },
          key,
          holds,
          isAsked,
        );
        return isAsked ? endedByWallet(next, key, holds) : next;
      });
    }
    return holdsOf(state, key);
  },

  /**
   * The requests of the wallet were read. So nothing is left to say of a read of
   * them that had failed, on any screen, but that a request was not sent.
   */
  wereRead(managerId: string, walletId: string): void {
    const wallet = walletKey(managerId, walletId);
    const isOver = ({ request: { pair }, end }: EndedRequest) =>
      end.kind === 'notSent' &&
      end.route?.kind === 'failed' &&
      walletKey(pair.managerId, pair.walletId) === wallet;
    update(current => ({
      ...current,
      ended: Object.fromEntries(
        Object.entries(current.ended).map(([key, ended]) => [
          key,
          isOver(ended)
            ? {
                ...ended,
                end: { kind: 'notSent', reason: null, route: null } as const,
              }
            : ended,
        ]),
      ),
      reads: oneMoreRead(current, managerId, walletId),
    }));
  },

  /**
   * After a refresh for the identity: reads again what the wallet holds for the
   * pairs it was read for. What a refusal said of another request is over where
   * the refresh read all requests (`readAll`). `isAsked` as for `readHolds`, asked
   * at each step.
   */
  async refreshed(
    ours: Omit<ContactPair, 'contactId'>,
    readAll: boolean,
    isAsked: () => boolean,
  ): Promise<void> {
    const prefix = pairKey({ ...ours, contactId: '' });
    const known = Object.keys(state.holds).filter(key =>
      key.startsWith(prefix),
    );
    for (const key of known) {
      const before = state.ended[key];
      // First what the wallet holds: it may have the request by now.
      await contactRequests.readHolds(
        { ...ours, contactId: key.slice(prefix.length) },
        isAsked(),
      );
      if (readAll && isAsked() && isRefusedAsPending(before)) {
        contactRequests.forget(key, before);
      }
    }
  },

  /** The user has seen how the last request of the pair ended. */
  told(key: string): void {
    update(current => {
      const ended = current.ended[key];
      return ended === undefined
        ? current
        : {
            ...current,
            ended: { ...current.ended, [key]: { ...ended, isTold: true } },
          };
    });
  },

  /**
   * Forgets how the last request of the pair ended, as the requests were read
   * since, or the user starts anew. One that may still be paid for stays: that
   * read says nothing about it. With `only`, nothing is forgotten once another
   * request ended.
   */
  forget(key: string, only?: EndedRequest): void {
    update(current => {
      const ended = current.ended[key];
      if (ended === undefined || (only !== undefined && ended !== only)) {
        return current;
      }
      const { request, end } = ended;
      const isUncertain =
        end.kind === 'failed' &&
        mayHaveBeenSent(end.outcome) &&
        (request.kind === 'rotation' ? !end.isHeld : isUnsettled(current, key));
      return isUncertain
        ? current
        : { ...current, ended: without(current.ended, key) };
    });
  },

  /**
   * Forgets what was read of a wallet that was deleted: one restored from the same
   * phrase has its id. What a request was told stays, as it may still be paid for.
   */
  forgetWallet(walletId: string): void {
    const prefix = pairKey({ walletId, identityId: '', contactId: '' }).slice(
      0,
      -1,
    );
    const wallet = walletId.trim().toLowerCase();
    deletions.set(wallet, (deletions.get(wallet) ?? 0) + 1);
    update(current => ({
      ...current,
      holds: Object.fromEntries(
        Object.entries(current.holds).filter(
          ([key]) => !key.startsWith(prefix),
        ),
      ),
    }));
  },

  /** Back to the state of an app just started, for tests. */
  reset(): void {
    changes.clear();
    lastReads.clear();
    deletions.clear();
    update(() => initial);
  },
};
