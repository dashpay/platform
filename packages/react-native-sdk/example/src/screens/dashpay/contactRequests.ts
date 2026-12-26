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
 * wallet's to say. ← KotlinExampleApp's `KeyExchangeRequestCoordinator`,
 * SwiftExampleApp's `ContactRequestActivity`.
 *
 * Lost with the bundle (a reload, the end of the app): Rust's saved payment
 * decides then.
 */
import { useSyncExternalStore } from 'react';
import {
  allowsSubmission,
  holdsMessage,
  isKnownToHold,
  NO_HOLDS_READ,
  offersKeyExchangeRetry,
  readPairHolds,
  withOutcome,
} from './contactRequestHolds';
import type { PairHolds } from './contactRequestHolds';
import {
  mayHaveBeenSent,
  outcomeOf,
  PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
  reasonOf,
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
  /** The user asked the wallet again about one that is held. Never for a rotation. */
  isRetry: boolean;
}

export type RequestEnd =
  /** The contact has it. For a reply the wallet does not say whether it was sent just now. */
  | { kind: 'sent' }
  /** The contact had it before, or was answered before. Nothing was sent. */
  | { kind: 'alreadySent' }
  /** It stopped before anything was sent. `route` is what the read before the send gave, when that stopped it. */
  | { kind: 'notSent'; reason: string; route: RouteRead | null }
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
   * The pairs whose first request or reply may be paid for, until one ended as
   * arrived or the wallet has the request. Only asking the wallet again is
   * offered meanwhile, however often that fails: an attempt that sent nothing
   * says nothing about the payment before it, and the wallet drops its hold for
   * such an attempt too. No sync ends it either.
   */
  unsettled: ReadonlySet<string>;
  /**
   * The pairs whose rotation may be paid for while the wallet holds nothing for
   * it. A repeated one pays again, so none starts there until the app is started
   * again.
   */
  unsettledRotations: ReadonlySet<string>;
}

const initial: ContactRequestsState = {
  running: {},
  ended: {},
  holds: {},
  unsettled: new Set(),
  unsettledRotations: new Set(),
};

let state = initial;
/** Counts the starts and ends of each pair: a read of its holds made across one says nothing. */
const changes = new Map<string, number>();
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

/** A pair by its two ids. They may be typed in either letter case. */
export function pairKey(
  pair: Pick<ContactPair, 'identityId' | 'contactId'>,
): string {
  return `${pair.identityId.trim().toLowerCase()}|${pair.contactId
    .trim()
    .toLowerCase()}`;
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
const withoutKey = (keys: ReadonlySet<string>, key: string) =>
  new Set([...keys].filter(kept => kept !== key));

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

const isDelivered = (end: RequestEnd) =>
  end.kind === 'sent' || end.kind === 'alreadySent';

/**
 * Whether it was refused because another request to the contact may be in flight.
 * The screens say so, and offer nothing that sends beside it (`offersOf`).
 */
const isRefusedAsPending = (ended: EndedRequest | undefined) =>
  ended?.end.kind === 'failed' &&
  ended.end.outcome.kind === 'anotherRequestPending';

/**
 * What is left to say of a pair after a read of what the wallet holds for it, so
 * that no text says that a request may be in flight once the wallet knows better:
 *
 * - The wallet has our request. There is nothing left to wait for, and what may
 *   have gone through, or stood in the way of another one, was sent.
 * - It ended the hold that a refusal was about.
 */
function settledByRead(
  { ended, unsettled }: Pick<ContactRequestsState, 'ended' | 'unsettled'>,
  key: string,
  holds: PairHolds,
): Pick<ContactRequestsState, 'ended' | 'unsettled'> {
  const last = ended[key];
  const isRefused = isRefusedAsPending(last);
  if (holds.sentThroughKeyExchange === true) {
    const left = withoutKey(unsettled, key);
    const waited =
      last !== undefined &&
      last.request.kind !== 'rotation' &&
      !isDelivered(last.end) &&
      (isRefused || unsettled.has(key));
    if (waited) {
      const arrived: EndedRequest = {
        request: last.request,
        end: { kind: 'sent' },
        isTold: false,
      };
      return { ended: { ...ended, [key]: arrived }, unsettled: left };
    }
    unsettled = left;
  }
  if (last?.end.kind !== 'failed' || !isRefused) {
    return { ended, unsettled };
  }
  if (isKnownToHold(holds) && !last.end.isHeld) {
    const held = { ...last, end: { ...last.end, isHeld: true } };
    return { ended: { ...ended, [key]: held }, unsettled };
  }
  const isOver =
    last.end.isHeld && holds.read === 'read' && !isKnownToHold(holds);
  return { ended: isOver ? without(ended, key) : ended, unsettled };
}

export interface RequestOffers {
  /** A first request or an accept. */
  submit: boolean;
  /** Asking the wallet again about a first request or a reply that may be paid for. */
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
  const waits = isUnsettled(current, key);
  const last = current.ended[key];
  const refused = isRefusedAsPending(last) ? last.request.kind : null;
  return {
    submit: isFree && !waits && (refused === null || refused === 'rotation'),
    retry:
      offersKeyExchangeRetry(holds) ||
      (waits && isFree && holds.sentThroughKeyExchange === false),
    rotation:
      isFree &&
      refused !== 'rotation' &&
      holds.sentThroughKeyExchange === true &&
      !current.unsettledRotations.has(key),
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

/** The whole of how a request ended, for a place that shows nothing else about the contact. */
export function endMessage({ request, end }: EndedRequest): string {
  const subject = `Your ${noun(request)} to ${request.contactName}`;
  switch (end.kind) {
    case 'sent':
      return `${subject} was sent.`;
    case 'alreadySent':
      return `${subject} had arrived before. Nothing new was sent, and nothing was paid.`;
    case 'notSent':
      return `${subject} was not sent. ${end.reason}`;
    case 'failed':
      if (mayHaveBeenSent(end.outcome)) {
        return `${subject}: ${end.text}`;
      }
      return end.outcome.kind === 'publicRequestUnconfirmed'
        ? `${subject} was not sent, because an earlier one may have gone through and is being checked. The next sync settles it.`
        : `${subject} was not sent. ${end.reason}`;
  }
}

/** Why nothing may be sent to the contact now, or `null` when something may. */
function whyBusy(key: string): string | null {
  const running = state.running[key];
  if (running !== undefined) {
    return `${runningMessage(running)} Nothing new was sent.`;
  }
  return isUnsettled(state, key)
    ? 'A private request to this contact may already be paid for, so nothing new was sent. Check the ' +
        'contact on DashPay > Add contact, and ask the wallet again there.'
    : null;
}

/** The same for a request through a key exchange, which pays. */
function whyNoPayment(key: string, kind: RequestKind): string | null {
  const busy = whyBusy(key);
  if (busy !== null) {
    return busy;
  }
  if (kind === 'rotation' && state.unsettledRotations.has(key)) {
    return (
      'A new private address for this contact may already be paid for, so nothing new was sent. ' +
      'Another one can be sent once the app was started again.'
    );
  }
  // What the wallet was last seen to hold is asked about again only where the
  // user confirms it.
  return isKnownToHold(holdsOf(state, key))
    ? `${holdsMessage(holdsOf(state, key))} Nothing new was sent.`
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
      ? withKey(current.unsettled, key)
      : current.unsettled,
  }));
}

function finish(
  key: string,
  request: ContactRequest,
  end: RequestEnd,
  holds: PairHolds,
): void {
  changed(key);
  const mayBePaid = end.kind === 'failed' && mayHaveBeenSent(end.outcome);
  const isHeld = end.kind === 'failed' && end.isHeld;
  const isRotation = request.kind === 'rotation';
  update(current => {
    let { unsettled } = current;
    if (!isRotation && mayBePaid) {
      unsettled = withKey(unsettled, key);
    } else if (isDelivered(end)) {
      unsettled = withoutKey(unsettled, key);
    }
    return {
      running: without(current.running, key),
      holds: { ...current.holds, [key]: holds },
      ...settledByRead(
        {
          ended: { ...current.ended, [key]: { request, end, isTold: false } },
          unsettled,
        },
        key,
        holds,
      ),
      unsettledRotations:
        isRotation && mayBePaid && !isHeld
          ? withKey(current.unsettledRotations, key)
          : current.unsettledRotations,
    };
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
      const holds = await readPairHolds(
        request.pair,
        end.kind === 'failed' ? withOutcome(before, end.outcome) : before,
      );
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
    const refusal = whyNoPayment(key, request.kind);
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
   * request through a key exchange of the pair runs or may be paid for.
   */
  unlessBusy<T>(
    pair: Pick<ContactPair, 'identityId' | 'contactId'>,
    call: () => Promise<T>,
  ): Promise<T> {
    const refusal = namesPair(pair) ? whyBusy(pairKey(pair)) : null;
    return refusal === null ? call() : Promise.reject(new Error(refusal));
  },

  /** Reads what the wallet holds for the pair. A read made across a start or an end is dropped. */
  async readHolds(pair: ContactPair): Promise<PairHolds> {
    const key = pairKey(pair);
    const at = changes.get(key);
    const holds = await readPairHolds(pair, holdsOf(state, key));
    if (changes.get(key) === at) {
      update(current => ({
        ...current,
        ...settledByRead(current, key, holds),
        holds: { ...current.holds, [key]: holds },
      }));
    }
    return holdsOf(state, key);
  },

  /**
   * After a refresh for the identity: reads again what the wallet holds for the
   * pairs it was read for. What a refusal said of another request is over where
   * the refresh read all requests (`readAll`).
   */
  async refreshed(
    ours: Omit<ContactPair, 'contactId'>,
    readAll: boolean,
  ): Promise<void> {
    const prefix = pairKey({ identityId: ours.identityId, contactId: '' });
    const known = Object.keys(state.holds).filter(key =>
      key.startsWith(prefix),
    );
    for (const key of known) {
      const before = state.ended[key];
      // First what the wallet holds: it may have the request by now.
      await contactRequests.readHolds({
        ...ours,
        contactId: key.slice(prefix.length),
      });
      if (readAll && isRefusedAsPending(before)) {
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

  /** Back to the state of an app just started, for tests. */
  reset(): void {
    changes.clear();
    update(() => initial);
  },
};
