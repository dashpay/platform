/**
 * The two reads of private contact requests that the DashPay sync does not
 * make: the older private store, and the requests that came through a key
 * exchange. Each says why some requests may be left unread, with the reference
 * apps' words. `contactRequestReads.ts` runs them for the lists, and
 * `settleRequests` with the syncs that end what the wallet holds.
 */
import {
  dashPaySyncNow,
  isDashPaySyncing,
  isShieldedSyncing,
  lastShieldedSyncUnixSeconds,
  syncContactRequestsReporting,
  syncKeyExchangeContactRequests,
  syncPrivateContactRequests,
  syncShieldedNow,
} from '@dashevo/react-native-sdk';
import type {
  ContactRequestSyncReport,
  DashPaySyncSummary,
  KeyExchangeContactSyncReport,
  PrivateContactSyncReport,
} from '@dashevo/react-native-sdk';
import { errorToJson } from '../../format';
import { contactRequests, untilDeleted } from './contactRequests';
import type { ContactPair } from './contactRequestRoutes';
import { thenAskShown } from './contactRequestWatch';
import {
  errorText,
  MISSING_RECOVERY_PHRASE_MESSAGE,
  SDK_PINNED_MESSAGE,
  WALLET_CODES,
  walletCode,
} from './contactRequestOutcomes';

/** Rust left some for a later read, as when a node was behind. */
export const NOT_COMPLETE_MESSAGE =
  'Not every contact request could be read yet, so some may be missing. Try again in a moment.';

/** The same where another read would stop at the same place now. */
export const BLOCKED_MESSAGE =
  'Not every contact request could be read, so some may be missing. Reading again right now does ' +
  'not help. Try again later.';

export const SECRET_STORE_LOCKED_MESSAGE =
  "Some contact requests could not be opened because this device's secure storage was locked. " +
  'Unlock the device, then refresh again.';

/**
 * Why a read may have left some requests. `notice` says it where only that read
 * was asked for. `failure` is the wallet's own text for a read that failed, and
 * `null` where the app has better words, which `notice` then holds.
 */
export interface UnreadContactRequests {
  notice: string;
  failure: string | null;
}

const said = (notice: string | null): UnreadContactRequests | null =>
  notice === null ? null : { notice, failure: null };

/** What a read that failed leaves, or `null` on a network that has no such requests yet, which is expected. */
export function unreadAfterFailure(
  error: unknown,
  what: 'Contact requests' | 'Private requests',
): UnreadContactRequests | null {
  switch (walletCode(error)) {
    case WALLET_CODES.protocolVersionNotActive:
      return null;
    case WALLET_CODES.sdkPinnedBelowProtocolVersion:
      return said(SDK_PINNED_MESSAGE);
    case WALLET_CODES.signingKeyUnavailable:
      return said(
        `Contact requests could not be read: ${MISSING_RECOVERY_PHRASE_MESSAGE}`,
      );
    default: {
      const failure = errorText(error);
      return { notice: `${what} could not be read: ${failure}`, failure };
    }
  }
}

function unsavedNotice(kind: string, identities: number): string {
  return `${kind} for ${identities} ${
    identities === 1 ? 'identity were' : 'identities were'
  } read but not saved. Refresh again.`;
}

/** What one of the reads ended with. */
export type Outcome<T> = { report: T } | { error: unknown };

export async function outcomeOfRead<T>(
  run: () => Promise<T>,
): Promise<Outcome<T>> {
  try {
    return { report: await run() };
  } catch (error) {
    return { error };
  }
}

/** An outcome as the output shows it: the report, or the error's fields. */
export function shownRead(outcome: Outcome<unknown>): unknown {
  return 'error' in outcome
    ? { error: errorToJson(outcome.error) }
    : outcome.report;
}

/** What a read of the older private store left. */
export function unreadOlderPrivate(
  outcome: Outcome<PrivateContactSyncReport>,
): UnreadContactRequests | null {
  if ('error' in outcome) {
    return unreadAfterFailure(outcome.error, 'Private requests');
  }
  const { report } = outcome;
  if ((report?.unpersistedIdentityCount ?? 0) > 0) {
    return said(
      unsavedNotice('Private requests', report.unpersistedIdentityCount),
    );
  }
  return said(report?.complete === false ? NOT_COMPLETE_MESSAGE : null);
}

/** What a read of the requests through key exchanges left. */
export function unreadThroughKeyExchanges(
  outcome: Outcome<KeyExchangeContactSyncReport>,
): UnreadContactRequests | null {
  if ('error' in outcome) {
    return unreadAfterFailure(outcome.error, 'Contact requests');
  }
  const { report } = outcome;
  if (report?.disposition === 'complete') {
    return null;
  }
  // Something is left. What the report says of it is only the better words.
  if (report?.wrappingKeyUnavailable === true) {
    return said(SECRET_STORE_LOCKED_MESSAGE);
  }
  if ((report?.unpersistedIdentityCount ?? 0) > 0) {
    return said(
      unsavedNotice('Contact requests', report.unpersistedIdentityCount),
    );
  }
  return said(
    report?.disposition === 'blocked' ? BLOCKED_MESSAGE : NOT_COMPLETE_MESSAGE,
  );
}

/** What a read of the public requests left. */
export interface UnreadPublicRequests {
  /** For every identity of the wallet: the read did not run, or Platform answered for none. */
  all: UnreadContactRequests | null;
  /** By identity (lowercase), for those the read did not cover. */
  byIdentity: Readonly<Record<string, readonly UnreadContactRequests[]>>;
}

const unanswered = (why: string): UnreadContactRequests => {
  const failure = `${why} Try again in a moment.`;
  return { notice: `Contact requests could not be read: ${failure}`, failure };
};

export function unreadPublic(
  outcome: Outcome<ContactRequestSyncReport>,
): UnreadPublicRequests {
  if ('error' in outcome) {
    return {
      all: unreadAfterFailure(outcome.error, 'Contact requests'),
      byIdentity: {},
    };
  }
  const { report } = outcome;
  if (report?.reachedNone !== false) {
    return {
      all: unanswered(
        "Platform answered for none of this wallet's identities.",
      ),
      byIdentity: {},
    };
  }
  const byIdentity: Record<string, UnreadContactRequests[]> = {};
  const add = (ids: readonly string[], left: UnreadContactRequests) =>
    ids.forEach(id => {
      const key = id.toLowerCase();
      byIdentity[key] = [...(byIdentity[key] ?? []), left];
    });
  add(
    report.failedIdentityIds,
    unanswered('Platform did not answer for this identity.'),
  );
  add(report.degradedIdentityIds, {
    notice: NOT_COMPLETE_MESSAGE,
    failure: null,
  });
  add(report.unpersistedIdentityIds, {
    notice: unsavedNotice('Contact requests', 1),
    failure: null,
  });
  return { all: null, byIdentity };
}

export async function readOlderPrivateRequests(
  managerId: string,
  walletId: string,
) {
  const outcome = await outcomeOfRead(() =>
    thenAskShown(() => syncPrivateContactRequests(managerId, walletId)),
  );
  return { outcome, unread: unreadOlderPrivate(outcome) };
}

/**
 * Reads the requests through key exchanges, once: the wallet reads again itself
 * where that helps. A read that got everything ends what one that failed left to
 * say.
 */
export async function readRequestsThroughKeyExchanges(
  managerId: string,
  walletId: string,
) {
  const isSameWallet = untilDeleted(walletId);
  const outcome = await outcomeOfRead(() =>
    thenAskShown(() => syncKeyExchangeContactRequests(managerId, walletId)),
  );
  if (
    'report' in outcome &&
    outcome.report?.disposition === 'complete' &&
    isSameWallet()
  ) {
    contactRequests.wereRead(managerId, walletId);
  }
  return { outcome, unread: unreadThroughKeyExchanges(outcome) };
}

/** How often a pass that runs is asked about, and how long it is waited for. */
const PASS_POLL_MS = 500;
const PASS_WAIT_MS = 60_000;

/**
 * How a pass ended, as far as the package tells: `notRun` where the call started none, or it
 * was cut short, `failed` also where that cannot be read.
 */
type PassEnd = 'ran' | 'failed' | 'notRun';

/** How the DashPay sync went that answered with `summary`. */
function dashPayPassEnd(summary: DashPaySyncSummary | undefined): PassEnd {
  if (
    summary?.syncUnixSeconds === undefined ||
    summary.syncUnixSeconds === '0'
  ) {
    return 'notRun';
  }
  return summary.errors === 0 ? 'ran' : 'failed';
}

const wait = (ms: number) =>
  new Promise<void>(resolve => {
    setTimeout(resolve, ms);
  });

/**
 * The call says nothing of the pass, but only one that went to its end sets the time
 * of the last one. That is in whole seconds, so the call waits for the next one where
 * the last pass ended in this one.
 */
async function shieldedPass(managerId: string): Promise<PassEnd> {
  const lastEnd = () =>
    lastShieldedSyncUnixSeconds(managerId).catch(() => null);
  const before = await lastEnd();
  while (before === String(Math.floor(Date.now() / 1000))) {
    await wait(PASS_POLL_MS);
  }
  await thenAskShown(() => syncShieldedNow(managerId));
  const after = await lastEnd();
  if (before === null || after === null) {
    return 'failed';
  }
  return after === before ? 'notRun' : 'ran';
}

/**
 * Runs one pass of a sync that also recurs by itself: while a pass runs, `pass`
 * starts none and returns at once. So it waits for that one first, and tries once
 * more where another one began before its own could. What its own pass came to counts
 * first, whatever began after it. `stillRuns`: it did not run, and another one does after
 * all that waiting. Never rejects.
 */
async function runPass(
  isSyncing: () => Promise<boolean>,
  pass: () => Promise<PassEnd>,
): Promise<Outcome<PassEnd | 'stillRuns'>> {
  const until = Date.now() + PASS_WAIT_MS;
  /** Whether none runs any more. */
  const isFree = async (): Promise<boolean> => {
    while ((await isSyncing().catch(() => false)) === true) {
      if (Date.now() >= until) {
        return false;
      }
      await wait(PASS_POLL_MS);
    }
    return true;
  };
  const hasNotRun = (end: Outcome<PassEnd>) =>
    'report' in end && end.report === 'notRun';
  await isFree();
  let end = await outcomeOfRead(pass);
  if (hasNotRun(end) && (await isFree())) {
    end = await outcomeOfRead(pass);
  }
  return hasNotRun(end) && !(await isFree()) ? { report: 'stillRuns' } : end;
}

/**
 * The shielded pass that settles a request which was read back: the wallet drops the
 * record of its payment as a pass begins, so one that began before that read is of no
 * use. Returns why it did not run to its end, or `null`. Never rejects.
 */
export async function runSettlingShieldedPass(
  managerId: string,
): Promise<string | null> {
  const end = await runPass(
    () => isShieldedSyncing(managerId),
    () => shieldedPass(managerId),
  );
  if ('error' in end) {
    return `The shielded sync failed: ${errorText(end.error)}`;
  }
  switch (end.report) {
    case 'stillRuns':
      return 'The shielded sync is still running. What this contact waits for can only clear once it has ended.';
    case 'notRun':
      return 'The shielded sync did not run to its end. What this contact waits for can only clear once it has.';
    case 'failed':
      return 'It could not be checked whether the shielded sync ended. Sync private requests to check again.';
    case 'ran':
      return null;
  }
}

/**
 * Runs every sync that can settle a request to a contact, of any kind. Ask the
 * wallet how the requests stand after this, not before it ended. The order matters:
 *
 * 1. The DashPay sync settles a public request.
 * 2. The read of the older private store finds one of those that landed, which the
 *    shielded sync then settles.
 * 3. The shielded sync also gives up a payment that can no longer land, of either
 *    private kind. No read does.
 * 4. The read of the requests through key exchanges has to reach the block of the
 *    last payment that the shielded sync found.
 *
 * Returns what the reads left that the user should know, else why the shielded sync did
 * not end, or `null`. `isPublic`: the contact waits for a public request. Only then the
 * public ones are read once more, as the DashPay sync does not say why it did not reach
 * them; beside a private one that needs no word.
 */
export async function settleRequests(
  { managerId, walletId, identityId }: ContactPair,
  isPublic: boolean,
): Promise<string | null> {
  await runPass(
    () => isDashPaySyncing(managerId),
    async () => dashPayPassEnd(await thenAskShown(() => dashPaySyncNow(managerId))),
  );
  const older = await readOlderPrivateRequests(managerId, walletId);
  const shieldedFailure = await runSettlingShieldedPass(managerId);
  const throughKeyExchanges = await readRequestsThroughKeyExchanges(
    managerId,
    walletId,
  );
  const publicOnes = isPublic
    ? unreadPublic(
        await outcomeOfRead(() =>
          thenAskShown(() => syncContactRequestsReporting(managerId, walletId)),
        ),
      )
    : null;
  const notices = [
    publicOnes?.all ?? null,
    ...(publicOnes?.byIdentity[identityId.toLowerCase()] ?? []),
    older.unread,
    throughKeyExchanges.unread,
  ]
    .filter(entry => entry !== null)
    .map(entry => entry.notice);
  return notices.length === 0
    ? shieldedFailure
    : [...new Set(notices)].join('\n');
}
