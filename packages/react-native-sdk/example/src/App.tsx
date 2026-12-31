/**
 * Example app of `@dashevo/react-native-sdk`. Every button makes one SDK call
 * with what the form holds and shows what came back, unchanged. The app adds
 * no validation, defaults, retries or caching of its own: see the README.
 *
 * Laid out like the Swift and Kotlin example apps: five bottom tabs, each a
 * home list of screens (`navigation/`), filled from one registry per area
 * (`screens/<area>/index.ts`). The session bar above every screen holds the
 * handles each call uses and the calls still running; the event log is on
 * the Sync tab's home.
 */
import React from 'react';
import { StatusBar, StyleSheet, useColorScheme } from 'react-native';
import { SafeAreaProvider, SafeAreaView } from 'react-native-safe-area-context';
import { EventLog } from './components/EventLog';
import { SessionBar } from './components/SessionBar';
import { InFlightProvider } from './inflight';
import { Navigator } from './navigation/Navigator';
import { PostQuantumSearchesWatcher } from './screens/addresses/PostQuantumSearchesWatcher';
import { StreamPlatformAddressesApplier } from './screens/sync/PlatformAddressStreaming';
import { RequestLines } from './screens/dashpay/ContactRequestParts';
import { DashPayStatus } from './screens/dashpay/DashPayStatus';
import { SyncIndicator } from './screens/sync/SyncIndicator';
import { SessionProvider } from './session';
import { usePalette } from './theme';

export interface AppProps {
  /** The app's files folder, passed by the native side at launch (see `session.tsx`). */
  filesDirectory?: string;
}

function Shell() {
  const palette = usePalette();
  return (
    <SafeAreaView
      style={[styles.fill, { backgroundColor: palette.background }]}
      edges={['top', 'left', 'right', 'bottom']}
    >
      <SessionBar />
      <SyncIndicator />
      <StreamPlatformAddressesApplier />
      <PostQuantumSearchesWatcher />
      <Navigator
        homeHeaders={{ dashpay: <RequestLines /> }}
        homeFooters={{ sync: <EventLog />, dashpay: <DashPayStatus /> }}
      />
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
          <Shell />
        </InFlightProvider>
      </SessionProvider>
    </SafeAreaProvider>
  );
}

const styles = StyleSheet.create({
  fill: {
    flex: 1,
  },
});
