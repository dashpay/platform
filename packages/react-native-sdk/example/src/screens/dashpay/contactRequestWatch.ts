/**
 * When the wallet is asked how the requests to a contact stand
 * (`contactRequests.ask`): as a screen about the contact is shown, and while it is,
 * whenever a sync or a call of the app ended that can change the answer, whoever started
 * it.
 *
 * - A shielded pass and a DashPay pass tell by their events (`addListener`).
 * - The package sends no event for a DashPay pass that took less than about a second,
 *   nor for a private store that was read. So every sync that this app starts says itself
 *   that it ended (`thenAskShown`), and the time of the last DashPay pass is read every few
 *   seconds, for the recurring one and one that ran already when the app asked for its own.
 * - A restoration of the private payments that the wallet put off ends with no event at
 *   all: while a contact waits for one, the wallet is asked every few seconds too.
 */
import { useEffect } from 'react';
import {
  addListener,
  dashPayLastSyncUnixSeconds,
} from '@dashevo/react-native-sdk';
import { useScreenShown } from '../../navigation/ScreenView';
import { contactRequests, pairKey, standingOf } from './contactRequests';
import type { ContactPair } from './contactRequestRoutes';

const POLL_MS = 5_000;

/** The contacts of the screens that are shown, one entry for each that shows one. */
const shown = new Map<symbol, ContactPair>();
/** When the last DashPay pass ended, by manager, as last read. */
const lastPasses = new Map<string, string>();
let stopListening: (() => void) | null = null;
let isReadingPasses = false;

/**
 * Asks the wallet again about every contact that is shown, those of `managerId` alone
 * where given, and about `also`. Resolves once it answered. Never rejects.
 */
export async function askShown({
  managerId,
  also,
}: { managerId?: string; also?: ContactPair } = {}): Promise<void> {
  const pairs = [...shown.values()].filter(
    pair => managerId === undefined || pair.managerId === managerId,
  );
  const byKey = new Map(
    [...pairs, ...(also === undefined ? [] : [also])].map(pair => [
      pairKey(pair),
      pair,
    ]),
  );
  await Promise.all([...byKey.values()].map(contactRequests.ask));
}

/** Makes `call`, which can change what the wallet answers, and asks it again once that ended. */
export async function thenAskShown<T>(call: () => Promise<T>): Promise<T> {
  try {
    return await call();
  } finally {
    askShown();
  }
}

/** Asks about `pair` where it waits for a restoration, unless a question about it is under way: the next poll is soon enough. */
function pollRestoration(pair: ContactPair): void {
  const { kind } = standingOf(contactRequests.current(), pairKey(pair));
  if (kind === 'restoring' && !contactRequests.isAsking(pair)) {
    contactRequests.ask(pair);
  }
}

/** Looks whether a DashPay pass ended since the last look, unless that one is still under way. */
async function pollPasses(managerIds: ReadonlySet<string>): Promise<void> {
  if (isReadingPasses) {
    return;
  }
  isReadingPasses = true;
  for (const managerId of managerIds) {
    const last = await dashPayLastSyncUnixSeconds(managerId).catch(() => null);
    if (typeof last === 'string' && last !== lastPasses.get(managerId)) {
      lastPasses.set(managerId, last);
      askShown({ managerId });
    }
  }
  isReadingPasses = false;
}

function poll(): void {
  const pairs = [...shown.values()];
  pairs.forEach(pollRestoration);
  pollPasses(new Set(pairs.map(pair => pair.managerId)));
}

function listen(): () => void {
  const subscription = addListener(event => {
    if (
      event.type === 'shieldedSyncCompleted' ||
      (event.type === 'dashPaySyncing' && !event.syncing)
    ) {
      askShown({ managerId: event.managerId });
    }
  });
  const stopEnds = contactRequests.onEnd(() => {
    askShown();
  });
  const timer = setInterval(poll, POLL_MS);
  return () => {
    subscription.remove();
    stopEnds();
    clearInterval(timer);
  };
}

function show(pair: ContactPair): () => void {
  const entry = Symbol(pair.contactId);
  shown.set(entry, pair);
  stopListening = stopListening ?? listen();
  contactRequests.ask(pair);
  return () => {
    shown.delete(entry);
    if (shown.size === 0) {
      stopListening?.();
      stopListening = null;
    }
  };
}

const isId = (text: string) => /^[0-9a-f]{64}$/i.test(text.trim());

/**
 * Keeps the wallet's answer about `pair` up to date for as long as the screen this is
 * called from is shown. Only whole ids are asked about, as one can be typed.
 */
export function useAsksWallet(pair: ContactPair): void {
  const { managerId, walletId, identityId, contactId } = pair;
  const isShown = useScreenShown() && isId(identityId) && isId(contactId);
  useEffect(
    () =>
      isShown
        ? show({ managerId, walletId, identityId, contactId })
        : undefined,
    [isShown, managerId, walletId, identityId, contactId],
  );
}
