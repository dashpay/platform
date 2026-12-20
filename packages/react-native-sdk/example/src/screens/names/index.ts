/**
 * Names and voting: DPNS names and masternode voting (the package's
 * `names.ts`, and `resolveName` and `searchNames` of `core.ts`).
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { NamesScreen } from './NamesScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'identities',
    section: 'Names',
    key: 'names',
    title: 'DPNS names',
    Component: NamesScreen,
  },
];
