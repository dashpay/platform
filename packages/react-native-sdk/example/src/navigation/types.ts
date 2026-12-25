/**
 * The shapes of the app's navigation: five bottom tabs, each with a home list
 * of sections and rows, and a stack of screens pushed over it.
 */
import type { ComponentType } from 'react';

/** The bottom tabs, as the Swift and Kotlin example apps have them. */
export type TabKey = 'sync' | 'wallets' | 'identities' | 'dashpay' | 'settings';

/**
 * What a screen is opened with: plain strings (ids are hex), so a screen can
 * be pushed from anywhere. A screen renders with any params, missing ones
 * included: it starts its fields from them, and they stay editable.
 */
export type ScreenParams = Readonly<Record<string, string | undefined>>;

export interface ScreenProps {
  params: ScreenParams;
}

/** One screen of the registry (`screens/<area>/index.ts`). */
export interface ScreenEntry {
  /** The tab whose home lists it. A screen can be pushed from any tab. */
  tab: TabKey;
  /**
   * The home list section its row is in (`open-<key>`). Omitted for a detail
   * screen, which only other screens push (`useNavigation().push`).
   */
  section?: string;
  /** Unique across the app: the screen is `screen-<key>`, its row `open-<key>`. */
  key: string;
  title: string;
  Component: ComponentType<ScreenProps>;
}
