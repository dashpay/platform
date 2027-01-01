/**
 * The identities screens' own state, the part the reference apps keep in the
 * app rather than in the SDK: identity aliases (SwiftExampleApp's "Add
 * Alias"), the keys derived for a registration or an identity update and not
 * yet sent, the registrations started in this session with their progress
 * (both apps' registration coordinator), and the last rows read from the
 * SDK's stores, so a pushed screen can show them without another call.
 *
 * Every listed row, registration and derived key keeps the manager and
 * wallet it was read or made under (`ListedUnder`). A screen pushed from it
 * uses those, not the session's current ones, so switching the session's
 * manager never sends a row to a manager that did not list it.
 *
 * It lives in memory, as long as the JavaScript bundle; nothing here is
 * stored or sent anywhere. A store of its own, outside the React tree, so a
 * value set on one screen shows on every other screen at once.
 */
import { useSyncExternalStore } from 'react';
import type {
  IdentityKey,
  StoredIdentity,
  StoredIdentityKey,
} from '@dashevo/react-native-sdk';

/** The handles a row was read, or a registration or key made, under. */
export interface ListedUnder {
  managerId: string;
  walletId: string;
  /**
   * Whether this app had opened the manager (the session's open managers)
   * when the row was read. A manager this app opened and has closed since
   * is shown as closed; one typed in by hand is not checked.
   */
  managerOpenedHere: boolean;
}

/** A stored identity row, with what it was read under. */
export interface ListedIdentity extends ListedUnder {
  row: StoredIdentity;
}

/** A derived key to add, with the manager and wallet that derived it. */
export interface StagedKey {
  managerId: string;
  walletId: string;
  key: IdentityKey;
}

/** How a registration is funded. */
export type RegistrationFunding = 'core' | 'addresses' | 'resume';

/** A registration's progress, as both reference apps show it. */
export type RegistrationPhase = 'registering' | 'registered' | 'failed';

export interface Registration extends ListedUnder {
  /** The press of the register button that started it, `<call> #<n>` order. */
  number: number;
  identityIndex: number;
  funding: RegistrationFunding;
  phase: RegistrationPhase;
  identityId: string | null;
  message: string | null;
}

/** An identity update that is running, by the identity it changes. */
export interface RunningUpdate {
  identityId: string;
}

export interface IdentitiesState {
  aliases: Readonly<Record<string, string>>;
  stagedKeys: readonly StagedKey[];
  registrations: readonly Registration[];
  runningUpdates: readonly RunningUpdate[];
  identities: readonly ListedIdentity[];
  keys: Readonly<Record<string, readonly StoredIdentityKey[]>>;
}

const initial: IdentitiesState = {
  aliases: {},
  stagedKeys: [],
  registrations: [],
  runningUpdates: [],
  identities: [],
  keys: {},
};

let state = initial;
const listeners = new Set<() => void>();

function update(change: (current: IdentitiesState) => IdentitiesState): void {
  state = change(state);
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** The identities screens' state; re-renders on every change. */
export function useIdentitiesState(): IdentitiesState {
  return useSyncExternalStore(
    subscribe,
    () => state,
    () => state,
  );
}

export const identitiesStore = {
  setAlias(identityId: string, alias: string): void {
    update(current => {
      const aliases = { ...current.aliases };
      if (alias === '') {
        delete aliases[identityId];
      } else {
        aliases[identityId] = alias;
      }
      return { ...current, aliases };
    });
  },

  /** A key derived and stored, to be added by a registration or an update. */
  stageKey(staged: StagedKey): void {
    update(current => ({
      ...current,
      stagedKeys: [...current.stagedKeys, staged],
    }));
  },

  /**
   * Takes out the staged keys the manager and wallet derived, and returns
   * them; keys of any other wallet stay staged.
   */
  takeStagedKeys(managerId: string, walletId: string): IdentityKey[] {
    const taken = stagedKeysOf(state.stagedKeys, managerId, walletId);
    update(current => ({
      ...current,
      stagedKeys: current.stagedKeys.filter(
        staged => staged.managerId !== managerId || staged.walletId !== walletId,
      ),
    }));
    return taken;
  },

  clearStagedKeys(): void {
    update(current => ({ ...current, stagedKeys: [] }));
  },

  /** The rows `storedIdentities` returned, kept with what they were read under. */
  setIdentities(under: ListedUnder, rows: readonly StoredIdentity[]): void {
    update(current => ({
      ...current,
      identities: rows.map(row => ({ ...under, row })),
    }));
  },

  setKeys(identityId: string, rows: readonly StoredIdentityKey[]): void {
    update(current => ({
      ...current,
      keys: { ...current.keys, [identityId]: rows },
    }));
  },

  /**
   * Runs one registration call and records its progress: `registering` while
   * it runs, then `registered` with the new identity's id or `failed` with
   * the error's message. Returns the call's own promise, so the screen shows
   * its result as usual.
   */
  track<T extends string>(
    funding: RegistrationFunding,
    under: ListedUnder,
    identityIndex: number,
    promise: Promise<T>,
  ): Promise<T> {
    const number = state.registrations.length + 1;
    const settle = (change: Partial<Registration>) =>
      update(current => ({
        ...current,
        registrations: current.registrations.map(entry =>
          entry.number === number ? { ...entry, ...change } : entry,
        ),
      }));
    update(current => ({
      ...current,
      registrations: [
        ...current.registrations,
        {
          ...under,
          number,
          identityIndex,
          funding,
          phase: 'registering',
          identityId: null,
          message: null,
        },
      ],
    }));
    promise.then(
      identityId => settle({ phase: 'registered', identityId }),
      (error: unknown) =>
        settle({
          phase: 'failed',
          message: error instanceof Error ? error.message : String(error),
        }),
    );
    return promise;
  },

  /**
   * Runs `run`, an update of the identity's keys, as the only one of that
   * identity: rejects without running it while another runs. Every screen that
   * sends such an update goes through here, as two at once would be given the
   * same key ids. The update is in `runningUpdates` until it settles, so a
   * screen opened again still knows of one it started before.
   */
  runUpdate<T>(identityId: string, run: () => Promise<T>): Promise<T> {
    if (isUpdating(state.runningUpdates, identityId)) {
      return Promise.reject(
        new Error(
          'Another update of this identity is still running. Try again once it has ended.',
        ),
      );
    }
    const running: RunningUpdate = { identityId };
    const settle = () =>
      update(current => ({
        ...current,
        runningUpdates: current.runningUpdates.filter(entry => entry !== running),
      }));
    update(current => ({
      ...current,
      runningUpdates: [...current.runningUpdates, running],
    }));
    const promise = (async () => run())();
    promise.then(settle, settle);
    return promise;
  },

  /** Back to the empty state, for tests. */
  reset(): void {
    update(() => initial);
  },
};

/** Whether `running` holds an update of the identity; its id may be typed in either letter case. */
export function isUpdating(
  running: readonly RunningUpdate[],
  identityId: string,
): boolean {
  const id = identityId.toLowerCase();
  return running.some(entry => entry.identityId.toLowerCase() === id);
}

/** The staged keys the manager and wallet derived, in the order derived. */
export function stagedKeysOf(
  staged: readonly StagedKey[],
  managerId: string,
  walletId: string,
): IdentityKey[] {
  return staged
    .filter(entry => entry.managerId === managerId && entry.walletId === walletId)
    .map(entry => entry.key);
}

/**
 * What a row read now, or a registration started now, is under: the
 * session's manager and wallet, and whether this app opened that manager.
 */
export function listedUnder(
  managerId: string,
  walletId: string,
  managerNetworks: Readonly<Record<string, unknown>>,
): ListedUnder {
  return { managerId, walletId, managerOpenedHere: isOpenManager(managerNetworks, managerId) };
}

/** The params a screen pushed from a listed row is opened with. */
export function listedParams(under: ListedUnder): {
  managerId: string;
  walletId: string;
  managerOpenedHere: string | undefined;
} {
  return {
    managerId: under.managerId,
    walletId: under.walletId,
    managerOpenedHere: under.managerOpenedHere ? 'true' : undefined,
  };
}

/** Whether `managerId` is among the session's open managers (`managerNetworks`). */
export function isOpenManager(
  managerNetworks: Readonly<Record<string, unknown>>,
  managerId: string,
): boolean {
  return Object.prototype.hasOwnProperty.call(managerNetworks, managerId);
}
