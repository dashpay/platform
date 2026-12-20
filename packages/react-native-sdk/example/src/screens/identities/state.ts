/**
 * The identities screens' own state, the part the reference apps keep in the
 * app rather than in the SDK: identity aliases (SwiftExampleApp's "Add
 * Alias"), the keys derived for a registration or an identity update and not
 * yet sent, the registrations started in this session with their progress
 * (both apps' registration coordinator), and the last rows read from the
 * SDK's stores, so a pushed screen can show them without another call.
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

/** How a registration is funded. */
export type RegistrationFunding = 'core' | 'addresses' | 'resume';

/** A registration's progress, as both reference apps show it. */
export type RegistrationPhase = 'registering' | 'registered' | 'failed';

export interface Registration {
  /** The press of the register button that started it, `<call> #<n>` order. */
  number: number;
  walletId: string;
  identityIndex: number;
  funding: RegistrationFunding;
  phase: RegistrationPhase;
  identityId: string | null;
  message: string | null;
}

export interface IdentitiesState {
  aliases: Readonly<Record<string, string>>;
  stagedKeys: readonly IdentityKey[];
  registrations: readonly Registration[];
  identities: readonly StoredIdentity[];
  keys: Readonly<Record<string, readonly StoredIdentityKey[]>>;
}

const initial: IdentitiesState = {
  aliases: {},
  stagedKeys: [],
  registrations: [],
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
  stageKey(key: IdentityKey): void {
    update(current => ({
      ...current,
      stagedKeys: [...current.stagedKeys, key],
    }));
  },

  clearStagedKeys(): void {
    update(current => ({ ...current, stagedKeys: [] }));
  },

  setIdentities(rows: readonly StoredIdentity[]): void {
    update(current => ({ ...current, identities: rows }));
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
    walletId: string,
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
          number,
          walletId,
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

  /** Back to the empty state, for tests. */
  reset(): void {
    update(() => initial);
  },
};
