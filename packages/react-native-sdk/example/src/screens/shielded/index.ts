/**
 * Shielded pool (the package's `shielded.ts`, and the shielded calls of
 * `core.ts`).
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { ShieldedScreen } from './ShieldedScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shielded',
    title: 'Shielded pool',
    Component: ShieldedScreen,
  },
];
