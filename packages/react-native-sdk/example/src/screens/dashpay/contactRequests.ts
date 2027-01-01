/**
 * The app's contact requests while they run, how they ended, and what the wallet said
 * of each pair: first requests, replies and rotations.
 *
 * One through a key exchange pays. It reads the network for up to half a minute and
 * then proves for about another, so a screen that is left meanwhile must neither stop
 * it, nor start a second one, nor lose how it ended. So this store lives outside
 * the React tree, as long as the JavaScript bundle, and every screen that offers one
 * reads here what is offered (`offersOf`). That a call of this session still runs is
 * the only thing the app holds a contact for. Everything else is the wallet's answer
 * (`contactStanding.ts`), and how the last call ended is kept as text alone.
 * ← SwiftExampleApp's `ContactRequestActivity`.
 *
 * Lost with the bundle (a reload, the end of the app): the wallet knows of a payment
 * that may still land.
 */
import { useSyncExternalStore } from 'react';
import type {
  KeyExchangeRequestFromCode,
  LatestContactRequests,
} from '@dashevo/react-native-sdk';
import {
  ALREADY_SENT_MESSAGE,
  EARLIER_SETTLED_MESSAGE,
  isUnsettledOutcome,
  mayHaveBeenSent,
  outcomeOf,
  PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
  reasonOf,
  ROTATION_SETTLED_MESSAGE,
  SENT_WITH_CODE_PROOF_MESSAGE,
  SENT_WITHOUT_CODE_PROOF_MESSAGE,
  textOf,
} from './contactRequestOutcomes';
import type { ContactRequestOutcome } from './contactRequestOutcomes';
import type { ContactPair, RouteRead } from './contactRequestRoutes';
import {
  askWallet,
  offersAccept,
  offersRotation,
  offersSubmission,
  standingFrom,
  waitOf,
} from './contactStanding';
import type { ContactStanding, WalletAnswer } from './contactStanding';

export type RequestKind = 'first' | 'reply' | 'rotation';

/** What was asked for. */
export interface ContactRequest {
  pair: ContactPair;
  kind: RequestKind;
  /** What a text calls the contact. */
  contactName: string;
}

/** A call of an older kind. What came of it is for its own button to say. */
export interface OlderCall {
  pair: ContactPair;
  kind: 'older';
}

/** What became of a request whose end was not known, or that was refused for an earlier one. */
export type Settled =
  /** It may have been sent, and the wallet has it. */
  | 'arrived'
  /** It was refused, and the wallet has the earlier one. */
  | 'arrivedBefore'
  /** It may have been sent, and nothing is on its way any more. */
  | 'notFound'
  /** It was refused for an earlier one that is over. */
  | 'free';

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
  /** The send or the accept was called and threw. */
  | {
      kind: 'failed';
      outcome: ContactRequestOutcome;
      /** Why, for a sentence that says itself that nothing was sent. */
      reason: string;
      /** The whole text of it. */
      text: string;
    }
  /**
   * It ended as `failed` with a text that a request may be on its way, and the wallet
   * said since that none is. What became of it takes the place of that text.
   */
  | { kind: 'settled'; as: Settled };

/** The last request of a pair that ended. `isTold`: the user has seen it. */
export interface EndedRequest {
  request: ContactRequest;
  end: RequestEnd;
  isTold: boolean;
}

export interface ContactRequestsState {
  running: Readonly<Record<string, ContactRequest | OlderCall>>;
  ended: Readonly<Record<string, EndedRequest>>;
  answers: Readonly<Record<string, WalletAnswer>>;
  /**
   * How often what a read that failed left to say was over since the app was
   * started, by wallet: the requests were read, or one of them arrived.
   */
  reads: Readonly<Record<string, number>>;
}

const initial: ContactRequestsState = {
  running: {},
  ended: {},
  answers: {},
  reads: {},
};

let state = initial;
/** Counts the calls of each pair as they begin and end. */
const calls = new Map<string, number>();
/** Counts the deletions of each wallet (`untilDeleted`). */
const deletions = new Map<string, number>();
/** The questions the wallet has not answered yet, by pair. */
const asking = new Map<
  string,
  { next: ContactPair | null; answered: Promise<void> }
>();
const listeners = new Set<() => void>();
const endListeners = new Set<() => void>();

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
 * An identity can be loaded in two wallets, and what one of them sends or answers
 * says nothing of the other. Not by its manager: that gets a new id each time it is
 * opened, and a call goes on then. Two that are open at once are of two networks,
 * which share no identity.
 */
export function pairKey(
  pair: Pick<ContactPair, 'walletId' | 'identityId' | 'contactId'>,
): string {
  return [pair.walletId, pair.identityId, pair.contactId]
    .map(id => id.trim().toLowerCase())
    .join('|');
}

/** What the keys of the pairs of a wallet start with. */
const keysOfWallet = (walletId: string) => `${walletId.trim().toLowerCase()}|`;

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
const namesPair = (pair: ContactPair) =>
  pair.identityId.trim() !== '' && pair.contactId.trim() !== '';

function without<T>(
  entries: Readonly<Record<string, T>>,
  isLeftOut: (key: string) => boolean,
): Readonly<Record<string, T>> {
  return Object.fromEntries(
    Object.entries(entries).filter(([key]) => !isLeftOut(key)),
  );
}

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

/** How the wallet says that the requests of the pair stand. */
export const standingOf = (
  current: ContactRequestsState,
  key: string,
): ContactStanding => standingFrom(current.answers[key]);

/** How the latest requests of the pair went, as the wallet last said. For what a page shows of the past, never for a control. */
export const lastKnownOf = (
  current: ContactRequestsState,
  key: string,
): LatestContactRequests | null => current.answers[key]?.known ?? null;

/** Whether how it ended says of this request, or of the one it was refused for, that it may be on its way. */
export const isUnsettled = ({ end }: EndedRequest): boolean =>
  end.kind === 'failed' && isUnsettledOutcome(end.outcome);

/** Whether it was refused as the contact code it was sent from names somebody else now. */
export const saysThatCodeIsOver = (ended: EndedRequest | undefined) =>
  ended?.end.kind === 'failed' &&
  ended.end.outcome.kind === 'failed' &&
  ended.end.outcome.isCodeOver === true;

/**
 * The wallet, asked since the last call for the pair ended, answered `latest`: nothing is on
 * its way any more, so no text may go on saying that something is.
 * ← SwiftExampleApp's `UnsettledAttempt.ending`.
 */
function settledBy(
  current: ContactRequestsState,
  key: string,
  latest: LatestContactRequests,
): ContactRequestsState {
  const last = current.ended[key];
  if (last?.end.kind !== 'failed' || !isUnsettled(last)) {
    return current;
  }
  const { request, end } = last;
  // That the contact has one says nothing of another, nor an older one of one through a
  // key exchange.
  const arrived = request.kind !== 'rotation' && latest.sent === 'keyExchange';
  const as: Settled = mayHaveBeenSent(end.outcome)
    ? arrived
      ? 'arrived'
      : 'notFound'
    : arrived
    ? 'arrivedBefore'
    : 'free';
  const { managerId, walletId } = request.pair;
  return {
    ...current,
    ended: {
      ...current.ended,
      [key]: { request, end: { kind: 'settled', as }, isTold: false },
    },
    reads: arrived ? oneMoreRead(current, managerId, walletId) : current.reads,
  };
}

export interface RequestOffers {
  /** A first request, or a reply that was agreed to. It finds one of ours and pays nothing then. */
  submit: boolean;
  /** To accept the contact's request. */
  accept: boolean;
  rotation: boolean;
}

/**
 * What may be offered for a pair: what the wallet's answer allows. Nothing while a call of
 * the app for it runs: the wallet waits for that one too, and cannot tell the two apart.
 */
export function offersOf(
  current: ContactRequestsState,
  key: string,
): RequestOffers {
  const standing = standingOf(current, key);
  const isIdle = current.running[key] === undefined;
  return {
    submit: isIdle && offersSubmission(standing),
    accept: isIdle && offersAccept(standing),
    rotation: isIdle && offersRotation(standing),
  };
}

const noun = (request: ContactRequest) =>
  request.kind === 'reply' ? 'private reply' : 'private request';

/** What a request that runs says. */
export function runningMessage(request: ContactRequest | OlderCall): string {
  return request.kind === 'older'
    ? 'A request to this contact is being sent.'
    : `Sending your ${noun(request)} to ${request.contactName}. This takes a ` +
        'minute or two, and goes on if you leave this page.';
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

const subjectOf = (request: ContactRequest) =>
  `Your ${noun(request)} to ${request.contactName}`;

/** What became of `request`, on a screen about its contact. */
export function settledMessage(request: ContactRequest, as: Settled): string {
  switch (as) {
    case 'arrived':
      return `${subjectOf(request)} was sent.`;
    case 'arrivedBefore':
      return ALREADY_SENT_MESSAGE;
    case 'notFound':
      return request.kind === 'rotation'
        ? ROTATION_SETTLED_MESSAGE
        : `${subjectOf(
            request,
          )} did not arrive, and nothing is on its way any more. You can send it again.`;
    case 'free':
      return EARLIER_SETTLED_MESSAGE;
  }
}

/** The whole of how a request ended, for a place that shows nothing else about the contact. */
export function endMessage({ request, end }: EndedRequest): string {
  const subject = subjectOf(request);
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
    case 'settled':
      switch (end.as) {
        case 'arrivedBefore':
          return `${subject} had arrived before. Nothing new was sent, and nothing was paid.`;
        case 'free':
          return `${subject} was not sent, because an earlier one was not settled. It is now, so you can try again.`;
        default:
          return settledMessage(request, end.as);
      }
  }
}

/**
 * Why nothing may be sent to the contact now, or `null` where the wallet is to say: a call of
 * the app runs, or the wallet's answer is that an earlier request is not settled. Not where it
 * was not asked, could not say, or has to restore its private payments: it decides again on
 * each call, and refuses before it pays.
 */
function whyBusy(key: string): string | null {
  const running = state.running[key];
  if (running !== undefined) {
    return `${runningMessage(running)} Nothing new was sent.`;
  }
  const standing = standingOf(state, key);
  return standing.kind === 'unsettled'
    ? `${waitOf(standing)?.text} Nothing new was sent.`
    : null;
}

const count = (counts: Map<string, number>, key: string) =>
  counts.set(key, (counts.get(key) ?? 0) + 1);

/** `answers` with what the wallet said of the pair no longer counted. */
function outdated(
  answers: ContactRequestsState['answers'],
  key: string,
): ContactRequestsState['answers'] {
  const answer = answers[key];
  return answer?.isCurrent
    ? { ...answers, [key]: { ...answer, isCurrent: false } }
    : answers;
}

/**
 * A call for the pair began. What it returns is to be called once it ended: with how, for
 * one that this store tells of.
 */
function begin(
  key: string,
  call: ContactRequest | OlderCall,
): (ended?: EndedRequest) => void {
  const isSameWallet = untilDeleted(call.pair.walletId);
  count(calls, key);
  update(current => ({
    ...current,
    running: { ...current.running, [key]: call },
    ended:
      call.kind === 'older'
        ? current.ended
        : without(current.ended, other => other === key),
    answers: outdated(current.answers, key),
  }));
  return ended => {
    count(calls, key);
    const { managerId, walletId } = call.pair;
    update(current => {
      // Only its own entry: another call may stand in its place by now.
      const isOwn = current.running[key] === call;
      // What a deleted wallet sent is nothing to tell of one restored in its place.
      const told = isOwn && isSameWallet() ? ended : undefined;
      return {
        running: isOwn
          ? without(current.running, other => other === key)
          : current.running,
        ended:
          told === undefined
            ? current.ended
            : { ...current.ended, [key]: told },
        answers: outdated(current.answers, key),
        reads:
          told?.end.kind === 'sent' || told?.end.kind === 'alreadySent'
            ? oneMoreRead(current, managerId, walletId)
            : current.reads,
      };
    });
    endListeners.forEach(listener => listener());
  };
}

const untold = (request: ContactRequest, end: RequestEnd): EndedRequest => ({
  request,
  end,
  isTold: false,
});

/** How `error` ended a request. `wasCalled`: whether the call that pays was made. */
function endOfFailure(error: unknown, wasCalled: boolean): RequestEnd {
  const outcome = outcomeOf(error, wasCalled);
  return wasCalled
    ? {
        kind: 'failed',
        outcome,
        reason: reasonOf(outcome, error),
        text: textOf(outcome, error),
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

/**
 * One question about the pair. An answer counts only if no call for it began or ended since,
 * and the wallet was not deleted.
 */
async function askOnce(key: string, pair: ContactPair): Promise<void> {
  if (state.running[key] !== undefined) {
    // It is asked once that ended.
    return;
  }
  const at = calls.get(key);
  const isSameWallet = untilDeleted(pair.walletId);
  const answer = await askWallet(pair, state.answers[key]);
  if (calls.get(key) !== at || !isSameWallet()) {
    return;
  }
  update(current => {
    const next = { ...current, answers: { ...current.answers, [key]: answer } };
    // Not by an answer that does not count, as private payments are being restored.
    const standing = standingFrom(answer);
    return standing.kind === 'settled'
      ? settledBy(next, key, standing.latest)
      : next;
  });
}

export const contactRequests = {
  current: (): ContactRequestsState => state,

  /** Calls `listener` whenever a call ended. It can have read what changes the answer about any contact. */
  onEnd(listener: () => void): () => void {
    endListeners.add(listener);
    return () => {
      endListeners.delete(listener);
    };
  },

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
    if (request.kind === 'rotation' ? !offers.rotation : !offers.submit) {
      return null;
    }
    const finish = begin(key, request);
    return (async () => {
      let wasCalled = false;
      let end: RequestEnd;
      try {
        end = await send(() => {
          wasCalled = true;
        });
      } catch (error) {
        end = endOfFailure(error, wasCalled);
      }
      finish(untold(request, end));
      return end;
    })();
  },

  /**
   * Makes `call`, one of an Action, and records it as the call that runs for its pair, so
   * that no other one starts meanwhile. How it ended is told by its own output, and with
   * `endOf` on the screens about the contact too. Rejects without calling where `whyBusy`
   * says so.
   */
  track<T>(
    request: ContactRequest | OlderCall,
    call: () => Promise<T>,
    endOf?: (value: T) => RequestEnd,
  ): Promise<T> {
    const { pair } = request;
    return contactRequests.unlessBusy(pair, () => {
      if (!namesPair(pair)) {
        return call();
      }
      const finish = begin(pairKey(pair), request);
      const end = (how: () => RequestEnd | undefined) => {
        const ended = how();
        finish(
          ended === undefined || request.kind === 'older'
            ? undefined
            : untold(request, ended),
        );
      };
      const promise = (async () => call())();
      promise.then(
        value => end(() => endOf?.(value)),
        error => end(() => endOfFailure(error, true)),
      );
      return promise;
    });
  },

  /**
   * Makes `call` unless `whyBusy` says why not. No screen may have asked the wallet since it
   * said that a request is not settled, so it is asked again before the call is refused.
   */
  unlessBusy<T>(pair: ContactPair, call: () => Promise<T>): Promise<T> {
    if (!namesPair(pair)) {
      return call();
    }
    const key = pairKey(pair);
    const go = () => {
      const refusal = whyBusy(key);
      return refusal === null ? call() : Promise.reject(new Error(refusal));
    };
    return state.running[key] === undefined &&
      standingOf(state, key).kind === 'unsettled'
      ? contactRequests.ask(pair).then(go)
      : go();
  },

  /**
   * Asks the wallet how the requests of the pair stand, and resolves once it answered. A
   * question that comes while one is under way is asked once that is answered: the wallet
   * may wait for its shielded store, which a scan can hold, and syncs end every few
   * seconds. Never rejects.
   */
  ask(pair: ContactPair): Promise<void> {
    if (!namesPair(pair)) {
      return Promise.resolve();
    }
    const key = pairKey(pair);
    const last = state.answers[key];
    if (last?.isCurrent && last.managerId !== pair.managerId) {
      update(current => ({
        ...current,
        answers: outdated(current.answers, key),
      }));
    }
    const before = asking.get(key);
    if (before !== undefined) {
      before.next = pair;
      return before.answered;
    }
    const question = {
      next: pair as ContactPair | null,
      answered: Promise.resolve(),
    };
    asking.set(key, question);
    question.answered = (async () => {
      while (question.next !== null) {
        const now = question.next;
        question.next = null;
        await askOnce(key, now);
      }
      if (asking.get(key) === question) {
        asking.delete(key);
      }
    })();
    return question.answered;
  },

  /** Whether a question about the pair is under way. */
  isAsking: (pair: ContactPair): boolean => asking.has(pairKey(pair)),

  /**
   * Whether a request of this wallet may still be on its way, as far as the wallet said to a
   * screen, or the last call was told. It only says whether a refresh runs one more sync.
   */
  waitsForOne(walletId: string): boolean {
    const ofIt = (entries: object) =>
      Object.keys(entries).filter(key =>
        key.startsWith(keysOfWallet(walletId)),
      );
    return (
      ofIt(state.ended).some(key => isUnsettled(state.ended[key])) ||
      ofIt(state.answers).some(
        key => standingOf(state, key).kind === 'unsettled',
      )
    );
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
   * Forgets how the last request of the pair ended, as the user starts anew or had the
   * requests synced: `only` that one where given. Not where one may be on its way: what
   * became of it is still to be told.
   */
  forget(key: string, only = state.ended[key]): void {
    update(current => {
      const ended = current.ended[key];
      return ended === undefined || ended !== only || isUnsettled(ended)
        ? current
        : { ...current, ended: without(current.ended, other => other === key) };
    });
  },

  /**
   * Forgets a wallet that was deleted. One restored from the same phrase has its id and
   * knows nothing of what this one was told: what became of a request of it, only this
   * one could say.
   */
  forgetWallet(walletId: string): void {
    const wallet = walletId.trim().toLowerCase();
    deletions.set(wallet, (deletions.get(wallet) ?? 0) + 1);
    const isOfIt = (key: string) => key.startsWith(keysOfWallet(walletId));
    update(current => ({
      ...current,
      ended: without(current.ended, isOfIt),
      answers: without(current.answers, isOfIt),
    }));
  },

  /** Back to the state of an app just started, for tests. */
  reset(): void {
    calls.clear();
    deletions.clear();
    asking.clear();
    update(() => initial);
  },
};
