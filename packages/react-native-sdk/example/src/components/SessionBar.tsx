/**
 * The active handles, above every screen: plain text inputs, never checked.
 * Also the development reload button: `DevSettings.reload()` reloads the
 * JavaScript bundle, which tears the native module down (each SDK closes its
 * managers), so a fresh `openManager` can be tried after it. Next to it, the
 * calls still running (`inflight.tsx`): what a reload would drop. The package
 * has no cancel call.
 *
 * testIDs: `session-<handle>-input`, `dev-reload-button`, `inflight-status`
 * (`in flight: <n>`) and `inflight-output` (the running calls as a JSON list,
 * oldest first; empty when none runs).
 */
import React from 'react';
import {
  DevSettings,
  Pressable,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import { useInFlight } from '../inflight';
import { useSession } from '../session';
import { monospace, usePalette } from '../theme';
import { IdText } from './identified';

function HandleInput({
  testID,
  label,
  value,
  onChangeText,
}: {
  testID: string;
  label: string;
  value: string;
  onChangeText: (text: string) => void;
}) {
  const palette = usePalette();
  return (
    <View style={styles.row}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <TextInput
        testID={testID}
        accessibilityLabel={label}
        value={value}
        onChangeText={onChangeText}
        placeholder="(empty)"
        placeholderTextColor={palette.idle}
        autoCapitalize="none"
        autoCorrect={false}
        spellCheck={false}
        autoComplete="off"
        importantForAutofill="no"
        style={[
          styles.input,
          {
            color: palette.text,
            backgroundColor: palette.inputBackground,
            borderColor: palette.border,
          },
        ]}
      />
    </View>
  );
}

function InFlight() {
  const palette = usePalette();
  const running = useInFlight();
  return (
    <View style={styles.inFlight}>
      <IdText
        testID="inflight-status"
        style={[styles.inFlightText, { color: palette.muted }]}
      >
        {`in flight: ${running.length}`}
      </IdText>
      <IdText
        testID="inflight-output"
        selectable
        style={[
          styles.inFlightText,
          styles.inFlightList,
          { color: palette.text },
        ]}
      >
        {running.length === 0 ? '' : JSON.stringify(running)}
      </IdText>
    </View>
  );
}

export function SessionBar() {
  const palette = usePalette();
  const session = useSession();
  return (
    <View
      testID="session-bar"
      style={[
        styles.bar,
        { backgroundColor: palette.surface, borderColor: palette.border },
      ]}
    >
      <HandleInput
        testID="session-managerId-input"
        label="managerId"
        value={session.managerId}
        onChangeText={session.setManagerId}
      />
      <HandleInput
        testID="session-walletId-input"
        label="walletId"
        value={session.walletId}
        onChangeText={session.setWalletId}
      />
      <HandleInput
        testID="session-identityId-input"
        label="identityId"
        value={session.identityId}
        onChangeText={session.setIdentityId}
      />
      <View style={styles.footer}>
        <InFlight />
        <Pressable
          testID="dev-reload-button"
          accessibilityRole="button"
          onPress={() => DevSettings.reload('reload button of the example app')}
          style={[styles.reload, { borderColor: palette.border }]}
        >
          <Text style={{ color: palette.accent }}>
            Reload JS (DevSettings.reload)
          </Text>
        </Pressable>
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  bar: {
    borderBottomWidth: StyleSheet.hairlineWidth,
    paddingHorizontal: 12,
    paddingVertical: 6,
  },
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    marginVertical: 2,
  },
  label: {
    width: 78,
    fontFamily: monospace,
    fontSize: 12,
  },
  input: {
    flex: 1,
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 6,
    paddingHorizontal: 6,
    paddingVertical: 4,
    fontFamily: monospace,
    fontSize: 11,
  },
  footer: {
    flexDirection: 'row',
    alignItems: 'center',
    marginTop: 4,
  },
  inFlight: {
    flex: 1,
    marginRight: 8,
  },
  inFlightText: {
    fontFamily: monospace,
    fontSize: 11,
  },
  inFlightList: {
    marginTop: 1,
  },
  reload: {
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 6,
    paddingHorizontal: 8,
    paddingVertical: 3,
  },
});
