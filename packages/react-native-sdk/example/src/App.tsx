/**
 * Example app of `@dashevo/react-native-sdk`. Every button makes one SDK call
 * with what the form holds and shows what came back, unchanged. The app adds
 * no validation, defaults, retries or caching of its own: see the README.
 */
import React, { useState } from 'react';
import {
  Pressable,
  ScrollView,
  StatusBar,
  StyleSheet,
  Text,
  useColorScheme,
  View,
} from 'react-native';
import { SafeAreaProvider, SafeAreaView } from 'react-native-safe-area-context';
import { SessionBar } from './components/SessionBar';
import { InFlightProvider } from './inflight';
import { SCREENS } from './screens';
import { SessionProvider } from './session';
import { usePalette } from './theme';

export interface AppProps {
  /** The app's files folder, passed by the native side at launch (see `session.tsx`). */
  filesDirectory?: string;
}

function TabBar({
  active,
  onSelect,
}: {
  active: string;
  onSelect: (key: string) => void;
}) {
  const palette = usePalette();
  return (
    <View
      testID="tab-bar"
      accessibilityRole="tablist"
      style={[
        styles.tabBar,
        { backgroundColor: palette.surface, borderColor: palette.border },
      ]}
    >
      {SCREENS.map(({ key, title }) => {
        const selected = key === active;
        return (
          <Pressable
            key={key}
            testID={`tab-${key}`}
            accessibilityRole="tab"
            accessibilityState={{ selected }}
            onPress={() => onSelect(key)}
            style={[
              styles.tab,
              selected ? { borderBottomColor: palette.accent } : null,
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
  );
}

function Screens() {
  const palette = usePalette();
  const [active, setActive] = useState(SCREENS[0].key);
  return (
    <SafeAreaView
      style={[styles.fill, { backgroundColor: palette.background }]}
      edges={['top', 'left', 'right']}
    >
      <SessionBar />
      <TabBar active={active} onSelect={setActive} />
      {SCREENS.map(({ key, Component }) => (
        <ScrollView
          key={key}
          testID={`screen-${key}`}
          style={[styles.fill, key === active ? null : styles.hidden]}
          contentContainerStyle={styles.content}
          keyboardShouldPersistTaps="handled"
        >
          <Component />
        </ScrollView>
      ))}
    </SafeAreaView>
  );
}

export default function App({ filesDirectory = '' }: AppProps) {
  const isDarkMode = useColorScheme() === 'dark';
  return (
    <SafeAreaProvider>
      <StatusBar barStyle={isDarkMode ? 'light-content' : 'dark-content'} />
      <SessionProvider filesDirectory={filesDirectory}>
        <InFlightProvider>
          <Screens />
        </InFlightProvider>
      </SessionProvider>
    </SafeAreaProvider>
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
  tabBar: {
    flexDirection: 'row',
    borderBottomWidth: StyleSheet.hairlineWidth,
  },
  tab: {
    flex: 1,
    alignItems: 'center',
    paddingVertical: 10,
    borderBottomWidth: 2,
    borderBottomColor: 'transparent',
  },
  tabText: {
    fontWeight: '600',
  },
});
