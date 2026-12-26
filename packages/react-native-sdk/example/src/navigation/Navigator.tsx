/**
 * The app's navigation, with no native dependency: five bottom tabs, each a
 * home list (`home-<tab>`) and a stack of pushed screens over it.
 *
 * - Every tab keeps its stack while another tab is shown, and every screen of
 *   a stack stays mounted while deeper screens are pushed over it, so fields,
 *   outputs and subscriptions survive both. A screen that is popped (the
 *   back control) is unmounted.
 * - Only the top of the active tab's stack is shown; the others are hidden
 *   (`display: 'none'`). A screen reads whether it is the one shown with
 *   `useScreenShown`.
 *
 * testIDs: `tab-<tab>` (the bottom tab buttons), `home-<tab>` (a tab's home
 * list), `open-<screenKey>` (a home row), `screen-<screenKey>` (a pushed
 * screen), `back-button` and `header-title` (the bar above the content).
 */
import React, {
  createContext,
  ReactNode,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import { usePalette } from '../theme';
import { homeOf, screenOf } from './registry';
import { TABS } from './tabs';
import type { ScreenParams, TabKey } from './types';
import { IdText } from '../components/identified';

export interface Navigation {
  /** The tab shown. */
  tab: TabKey;
  /** Pushes the screen `key` over the shown tab's stack, whatever tab lists it. */
  push(key: string, params?: ScreenParams): void;
  /** Pops the top screen of the shown tab's stack, back towards its home. */
  pop(): void;
  selectTab(tab: TabKey): void;
  /**
   * Shows the screen `key` on the tab that lists it: pops back to it when it
   * is in that tab's stack, pushes it otherwise. For deep links and tests.
   */
  open(key: string, params?: ScreenParams): void;
}

interface StackEntry {
  id: number;
  key: string;
  params: ScreenParams;
}

interface State {
  tab: TabKey;
  stacks: Record<TabKey, StackEntry[]>;
}

const NavigationContext = createContext<Navigation | null>(null);

const ShownContext = createContext(true);

/**
 * Whether the screen this is called from is the one shown: the top of the
 * shown tab's stack. A screen stays mounted while another is pushed over it
 * or another tab is shown; one that holds a secret in a field uses this to
 * drop it when it is no longer shown, and to read again when it is back.
 */
export function useScreenShown(): boolean {
  return useContext(ShownContext);
}

/** The navigation, from any screen. */
export function useNavigation(): Navigation {
  const navigation = useContext(NavigationContext);
  if (navigation === null) {
    throw new Error('useNavigation outside Navigator');
  }
  return navigation;
}

/** The mounted navigator's {@link Navigation}, for code outside the tree (tests). */
export const navigationRef: { current: Navigation | null } = { current: null };

function emptyStacks(): Record<TabKey, StackEntry[]> {
  return Object.fromEntries(
    TABS.map(({ key }) => [key, []]),
  ) as unknown as Record<TabKey, StackEntry[]>;
}

function entryOf(key: string) {
  const entry = screenOf(key);
  if (entry === undefined) {
    throw new Error(`no screen ${key}`);
  }
  return entry;
}

function TabHome({ tab, footer }: { tab: TabKey; footer?: ReactNode }) {
  const palette = usePalette();
  const { push } = useNavigation();
  const sections = homeOf(tab);
  return (
    <>
      {sections.map(({ section, entries }) => (
        <View
          key={section}
          style={[
            styles.section,
            { backgroundColor: palette.surface, borderColor: palette.border },
          ]}
        >
          <Text style={[styles.sectionTitle, { color: palette.muted }]}>
            {section}
          </Text>
          {entries.map(entry => (
            <Pressable
              key={entry.key}
              testID={`open-${entry.key}`}
              accessibilityRole="button"
              onPress={() => push(entry.key)}
              style={[styles.row, { borderColor: palette.border }]}
            >
              <Text style={[styles.rowText, { color: palette.text }]}>
                {entry.title}
              </Text>
              <Text style={{ color: palette.muted }}>{'>'}</Text>
            </Pressable>
          ))}
        </View>
      ))}
      {sections.length === 0 ? (
        <Text style={[styles.empty, { color: palette.muted }]}>
          No screens on this tab yet.
        </Text>
      ) : null}
      {footer}
    </>
  );
}

export function Navigator({
  homeFooters = {},
}: {
  /** Shown below a tab's home list, for example the event log on Sync. */
  homeFooters?: Partial<Record<TabKey, ReactNode>>;
}) {
  const palette = usePalette();
  const nextId = useRef(1);
  const [state, setState] = useState<State>(() => ({
    tab: TABS[0].key,
    stacks: emptyStacks(),
  }));

  const navigation = useMemo<Navigation>(() => {
    const newEntry = (key: string, params: ScreenParams = {}): StackEntry => {
      entryOf(key);
      const id = nextId.current;
      nextId.current += 1;
      return { id, key, params };
    };
    return {
      tab: state.tab,
      push(key, params) {
        const pushed = newEntry(key, params);
        setState(current => ({
          ...current,
          stacks: {
            ...current.stacks,
            [current.tab]: [...current.stacks[current.tab], pushed],
          },
        }));
      },
      pop() {
        setState(current => ({
          ...current,
          stacks: {
            ...current.stacks,
            [current.tab]: current.stacks[current.tab].slice(0, -1),
          },
        }));
      },
      selectTab(tab) {
        setState(current => ({ ...current, tab }));
      },
      open(key, params) {
        const { tab } = entryOf(key);
        const pushed = newEntry(key, params);
        setState(current => {
          const stack = current.stacks[tab];
          const at = stack.findIndex(entry => entry.key === key);
          return {
            tab,
            stacks: {
              ...current.stacks,
              [tab]: at >= 0 ? stack.slice(0, at + 1) : [...stack, pushed],
            },
          };
        });
      },
    };
  }, [state.tab]);

  useEffect(() => {
    navigationRef.current = navigation;
    return () => {
      if (navigationRef.current === navigation) {
        navigationRef.current = null;
      }
    };
  }, [navigation]);

  const shownStack = state.stacks[state.tab];
  const top = shownStack[shownStack.length - 1];
  const tabTitle = TABS.find(({ key }) => key === state.tab)?.title ?? '';

  return (
    <NavigationContext.Provider value={navigation}>
      <View
        style={[
          styles.header,
          { backgroundColor: palette.surface, borderColor: palette.border },
        ]}
      >
        {top === undefined ? null : (
          <Pressable
            testID="back-button"
            accessibilityRole="button"
            accessibilityLabel="Back"
            onPress={navigation.pop}
            style={styles.back}
          >
            <Text style={{ color: palette.accent }}>{'< Back'}</Text>
          </Pressable>
        )}
        <IdText
          testID="header-title"
          style={[styles.headerTitle, { color: palette.text }]}
        >
          {top === undefined ? tabTitle : entryOf(top.key).title}
        </IdText>
      </View>
      {TABS.map(({ key: tab }) => {
        const stack = state.stacks[tab];
        const shown = tab === state.tab;
        return (
          <View key={tab} style={[styles.fill, shown ? null : styles.hidden]}>
            <ScrollView
              testID={`home-${tab}`}
              style={[styles.fill, stack.length === 0 ? null : styles.hidden]}
              contentContainerStyle={styles.content}
              keyboardShouldPersistTaps="handled"
            >
              <TabHome tab={tab} footer={homeFooters[tab]} />
            </ScrollView>
            {stack.map((entry, index) => {
              const { Component } = entryOf(entry.key);
              return (
                <ScrollView
                  key={entry.id}
                  testID={`screen-${entry.key}`}
                  style={[
                    styles.fill,
                    index === stack.length - 1 ? null : styles.hidden,
                  ]}
                  contentContainerStyle={styles.content}
                  keyboardShouldPersistTaps="handled"
                >
                  <ShownContext.Provider
                    value={shown && index === stack.length - 1}
                  >
                    <Component params={entry.params} />
                  </ShownContext.Provider>
                </ScrollView>
              );
            })}
          </View>
        );
      })}
      <View
        testID="tab-bar"
        accessibilityRole="tablist"
        style={[
          styles.tabBar,
          { backgroundColor: palette.surface, borderColor: palette.border },
        ]}
      >
        {TABS.map(({ key, title }) => {
          const selected = key === state.tab;
          return (
            <Pressable
              key={key}
              testID={`tab-${key}`}
              accessibilityRole="tab"
              accessibilityState={{ selected }}
              onPress={() => navigation.selectTab(key)}
              style={[
                styles.tab,
                selected ? { borderTopColor: palette.accent } : null,
              ]}
            >
              <Text
                style={[
                  styles.tabText,
                  { color: selected ? palette.accent : palette.muted },
                ]}
              >
                {title}
              </Text>
            </Pressable>
          );
        })}
      </View>
    </NavigationContext.Provider>
  );
}

const styles = StyleSheet.create({
  fill: {
    flex: 1,
  },
  hidden: {
    display: 'none',
  },
  content: {
    padding: 12,
    paddingBottom: 48,
  },
  header: {
    flexDirection: 'row',
    alignItems: 'center',
    minHeight: 40,
    paddingHorizontal: 12,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },
  back: {
    paddingVertical: 8,
    paddingRight: 12,
  },
  headerTitle: {
    flex: 1,
    fontWeight: '600',
  },
  section: {
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 8,
    marginBottom: 12,
    overflow: 'hidden',
  },
  sectionTitle: {
    fontSize: 12,
    fontWeight: '600',
    textTransform: 'uppercase',
    paddingHorizontal: 12,
    paddingTop: 10,
    paddingBottom: 4,
  },
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    paddingHorizontal: 12,
    paddingVertical: 12,
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  rowText: {
    flex: 1,
  },
  empty: {
    textAlign: 'center',
    marginVertical: 24,
  },
  tabBar: {
    flexDirection: 'row',
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  tab: {
    flex: 1,
    alignItems: 'center',
    paddingVertical: 12,
    borderTopWidth: 2,
    borderTopColor: 'transparent',
  },
  tabText: {
    fontWeight: '600',
    fontSize: 12,
  },
});
