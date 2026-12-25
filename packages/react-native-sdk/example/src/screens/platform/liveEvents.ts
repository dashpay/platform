/**
 * App-only state and formatting of the Live events screen
 * (`LiveEventsScreen.tsx`), as the reference apps' `LiveEventsViewModel`
 * keeps it. No SDK call is made here.
 *
 * - The resume height saved per filter, so a later run can continue from it.
 *   Like this app's other settings it is kept in memory for the app's
 *   lifetime: the app stores nothing on the device (no native dependency
 *   beyond the package), so a relaunch or a JavaScript reload starts with
 *   none saved. The reference apps keep it in UserDefaults and DataStore.
 * - The rows the screen lists: the newest {@link MAX_ROWS} events.
 */
import { useSyncExternalStore } from 'react';
import type { SubscriptionEvent } from '@dashevo/react-native-sdk';

/** What a run watches: a contract's documents, or the platform addresses typed or filled in. */
export type LiveFilterKind = 'documents' | 'walletAddresses';

/** The DPNS contract, on every network: the screen's first contract id. */
export const DPNS_CONTRACT_ID = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';

/** The screen keeps the newest rows only; the subscription itself holds nothing back. */
export const MAX_ROWS = 200;

/**
 * The name a filter's resume height is saved under: the manager's network
 * and the filter (`testnet/documents/<contract>/<type or *>`,
 * `testnet/addresses/<the addresses, sorted>`). The reference apps key the
 * addresses filter by wallet, as they watch the wallet's addresses only; here
 * the list can be edited, and a height belongs to the exact list it was
 * saved for.
 */
export function filterKey(
  network: string,
  kind: LiveFilterKind,
  contractId: string,
  documentType: string,
  addresses: string[],
): string {
  return kind === 'documents'
    ? `${network}/documents/${contractId}/${
        documentType === '' ? '*' : documentType
      }`
    : `${network}/addresses/${[...new Set(addresses)].sort().join(',')}`;
}

type Listener = () => void;

let saved: Readonly<Record<string, string>> = {};
const listeners = new Set<Listener>();

function subscribe(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** The resume height saved for `key`, or `undefined`. */
export function useSavedHeight(key: string): string | undefined {
  return useSyncExternalStore(subscribe, () => saved)[key];
}

/** Saves `height` for `key`. A height is a decimal string; the later one replaces the earlier. */
export function saveHeight(key: string, height: string): void {
  saved = { ...saved, [key]: height };
  listeners.forEach(listener => listener());
}

/** Forgets every saved height: what a relaunch does. For tests. */
export function forgetSavedHeights(): void {
  saved = {};
  listeners.forEach(listener => listener());
}

/** One delivered event as the list shows it. */
export interface LiveRow {
  id: number;
  title: string;
  subtitle: string | undefined;
}

/** The row of `event`: its kind, and for a transition its height, hash and matched filters. */
export function rowOf(event: SubscriptionEvent, id: number): LiveRow {
  switch (event.type) {
    case 'stateTransition':
      return {
        id,
        title: 'State transition',
        subtitle:
          `height ${event.blockHeight}, hash ${event.stateTransitionHash}, ` +
          `matched filters: ${event.matchedFilters.join(', ')}`,
      };
    case 'checkpoint':
      return {
        id,
        title: 'Checkpoint',
        subtitle: `height ${event.blockHeight}`,
      };
    case 'interrupted':
      return { id, title: 'Interrupted', subtitle: undefined };
    default:
      return { id, title: 'Resumed', subtitle: undefined };
  }
}

/** The addresses typed, one per line or separated by commas, blanks dropped. */
export function addressList(text: string): string[] {
  return text
    .split(/[\s,]+/)
    .map(part => part.trim())
    .filter(part => part !== '');
}

/** What the fill-in found: how many addresses of each kind, and why there may be no post-quantum one. */
export function walletAddressesFound(
  stored: number,
  postQuantum: number,
): string {
  const found = `${stored} P2PKH and ${postQuantum} post-quantum platform addresses of the session's wallet`;
  return postQuantum > 0
    ? found
    : `${found}. Post-quantum ones, the only ones credited from protocol version 16, are stored only by a manager opened with storesPostQuantumAddresses true.`;
}
