/**
 * Every screen of the app, read from the area registries
 * (`screens/<area>/index.ts`). An area adds a screen to its own registry
 * only; nothing here changes.
 *
 * A tab's home lists its screens by section, sections in the order they
 * first appear below (areas in this order, then each area's own order), and
 * rows in registry order within a section.
 */
import { screens as addresses } from '../screens/addresses';
import { screens as contracts } from '../screens/contracts';
import { screens as dashpay } from '../screens/dashpay';
import { screens as identities } from '../screens/identities';
import { screens as names } from '../screens/names';
import { screens as voting } from '../screens/voting';
import { screens as platform } from '../screens/platform';
import { screens as shielded } from '../screens/shielded';
import { screens as sync } from '../screens/sync';
import { screens as tokens } from '../screens/tokens';
import { screens as wallet } from '../screens/wallet';
import type { ScreenEntry, TabKey } from './types';

export const SCREENS: readonly ScreenEntry[] = [
  ...sync,
  ...wallet,
  ...shielded,
  ...addresses,
  ...identities,
  ...names,
  ...voting,
  ...dashpay,
  ...contracts,
  ...tokens,
  ...platform,
];

const byKey = new Map<string, ScreenEntry>();
for (const entry of SCREENS) {
  if (byKey.has(entry.key)) {
    throw new Error(`two screens have the key ${entry.key}`);
  }
  byKey.set(entry.key, entry);
}

/** The screen `key` names, or `undefined`. */
export function screenOf(key: string): ScreenEntry | undefined {
  return byKey.get(key);
}

/** A tab's home: its sections in order, each with its listed screens. */
export function homeOf(
  tab: TabKey,
): { section: string; entries: ScreenEntry[] }[] {
  const sections: { section: string; entries: ScreenEntry[] }[] = [];
  for (const entry of SCREENS) {
    if (entry.tab !== tab || entry.section === undefined) {
      continue;
    }
    let group = sections.find(({ section }) => section === entry.section);
    if (group === undefined) {
      group = { section: entry.section, entries: [] };
      sections.push(group);
    }
    group.entries.push(entry);
  }
  return sections;
}
