/**
 * Pieces the tracked masternode screens share: a button that can be off or
 * busy, a switch, a note, an error line, an inline confirmation, and the
 * notice of a withdrawal that holds its masternode's form.
 *
 * These screens follow the reference apps' screens control for control, so
 * their testIDs are the reference apps' identifiers (`trackedMasternodes.…`,
 * `trackedMasternode.…`), not the `<call>-button` form of an `Action`.
 */
import React, { useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { IdText } from '../../components/identified';
import { usePalette } from '../../theme';
import {
  heldBalancesText,
  RELEASE_DIALOG_TEXT,
  RELEASE_DIALOG_TITLE,
  RELEASE_LABEL,
  withdrawalHolds,
} from './trackedMasternodeLogic';
import type { WithdrawalHold } from './trackedMasternodeLogic';

/**
 * A button of a flow. While `disabled` or `busy` it takes no press (and
 * says so to accessibility), as the reference apps' buttons are off.
 */
export function FlowButton({
  testID,
  title,
  onPress,
  disabled = false,
  busy = false,
  destructive = false,
  selected,
}: {
  testID: string;
  title: string;
  onPress: () => void;
  disabled?: boolean;
  /** The flow runs: the title gains "…" and the button is off. */
  busy?: boolean;
  destructive?: boolean;
  /** For one option of a choice: whether it is the one chosen. */
  selected?: boolean;
}) {
  const palette = usePalette();
  const off = disabled || busy;
  return (
    <Pressable
      testID={testID}
      accessibilityRole="button"
      accessibilityState={{ disabled: off, busy, selected }}
      disabled={off}
      onPress={off ? undefined : onPress}
      style={({ pressed }) => [
        styles.button,
        {
          backgroundColor: destructive ? palette.error : palette.accent,
          opacity: off ? 0.4 : pressed || selected === false ? 0.7 : 1,
        },
      ]}
    >
      <Text style={[styles.buttonText, { color: palette.accentText }]}>
        {busy ? `${title}…` : title}
      </Text>
    </Pressable>
  );
}

/** An on/off switch with its label; a press flips it. */
export function Toggle({
  testID,
  label,
  value,
  onChange,
  disabled = false,
}: {
  testID: string;
  label: string;
  value: boolean;
  onChange: (value: boolean) => void;
  disabled?: boolean;
}) {
  const palette = usePalette();
  return (
    <Pressable
      testID={testID}
      accessibilityRole="switch"
      accessibilityLabel={label}
      accessibilityState={{ checked: value, disabled }}
      disabled={disabled}
      onPress={disabled ? undefined : () => onChange(!value)}
      style={styles.toggle}
    >
      <Text style={[styles.toggleLabel, { color: palette.text }]}>{label}</Text>
      <Text
        style={[
          styles.toggleState,
          {
            color: value ? palette.accentText : palette.text,
            backgroundColor: value ? palette.accent : palette.inputBackground,
            borderColor: value ? palette.accent : palette.border,
          },
        ]}
      >
        {value ? 'On' : 'Off'}
      </Text>
    </Pressable>
  );
}

/** A secondary line; with a `testID` a test reads it. */
export function Note({ testID, text }: { testID?: string; text: string }) {
  const palette = usePalette();
  return (
    <IdText testID={testID} style={[styles.note, { color: palette.muted }]}>
      {text}
    </IdText>
  );
}

/** An error line under `testID`. */
export function ErrorText({ testID, text }: { testID: string; text: string }) {
  const palette = usePalette();
  return (
    <IdText
      testID={testID}
      selectable
      style={[styles.note, { color: palette.error }]}
    >
      {text}
    </IdText>
  );
}

/**
 * A question asked in place, before something that cannot be taken back:
 * its title, its text and the two answers. The reference apps ask in a
 * dialog; this app has none, and a system alert carries no testID.
 */
export function Confirmation({
  title,
  text,
  confirmTestID,
  confirmTitle,
  cancelTestID,
  onConfirm,
  onCancel,
  destructive = false,
}: {
  title: string;
  text: string;
  confirmTestID: string;
  confirmTitle: string;
  cancelTestID: string;
  onConfirm: () => void;
  onCancel: () => void;
  destructive?: boolean;
}) {
  const palette = usePalette();
  return (
    <View
      style={[
        styles.confirmation,
        { borderColor: palette.border, backgroundColor: palette.code },
      ]}
    >
      <Text style={[styles.confirmationTitle, { color: palette.text }]}>
        {title}
      </Text>
      <Text style={[styles.note, { color: palette.muted }]}>{text}</Text>
      <View style={styles.answers}>
        <FlowButton testID={cancelTestID} title="Cancel" onPress={onCancel} />
        <FlowButton
          testID={confirmTestID}
          title={confirmTitle}
          onPress={onConfirm}
          destructive={destructive}
        />
      </View>
    </View>
  );
}

/**
 * Under a held withdrawal's text: the balances that inform the user, and
 * the release, which asks first. Nothing when no withdrawal is held, and no
 * release while one still runs.
 *
 * A hold is never released by anything but this: no balance read ends it.
 * The release sends nothing; it only lets the form submit again.
 *
 * testIDs: `<prefix>.heldBalances`, `<prefix>.release`,
 * `<prefix>.release.confirm`, `<prefix>.release.cancel`.
 */
export function WithdrawalHoldNotice({
  prefix,
  holdKey,
  hold,
  balanceNow,
  onReleased,
}: {
  /** `trackedMasternode.withdraw` on the masternode's screen. */
  prefix: string;
  holdKey: string;
  hold: WithdrawalHold | undefined;
  /** The balance last read since the hold began, or `null`. */
  balanceNow: string | null;
  onReleased?: () => void;
}) {
  // The hold the question was asked about: one that came later is not
  // released by an answer to the earlier question.
  const [asking, setAsking] = useState<WithdrawalHold | null>(null);
  if (hold === undefined || hold.state !== 'held') {
    return null;
  }
  const balances = heldBalancesText(hold.submittedBalance, balanceNow);
  return (
    <>
      {balances === null ? null : (
        <Note testID={`${prefix}.heldBalances`} text={balances} />
      )}
      {asking === hold ? (
        <Confirmation
          title={RELEASE_DIALOG_TITLE}
          text={RELEASE_DIALOG_TEXT}
          confirmTestID={`${prefix}.release.confirm`}
          confirmTitle="Release"
          cancelTestID={`${prefix}.release.cancel`}
          onCancel={() => setAsking(null)}
          onConfirm={() => {
            setAsking(null);
            // Only the hold that was asked about, and only while it is
            // still the one held.
            if (withdrawalHolds.get(holdKey) === hold) {
              withdrawalHolds.clear(holdKey);
              onReleased?.();
            }
          }}
        />
      ) : (
        <FlowButton
          testID={`${prefix}.release`}
          title={RELEASE_LABEL}
          onPress={() => setAsking(hold)}
        />
      )}
    </>
  );
}

const styles = StyleSheet.create({
  button: {
    borderRadius: 6,
    paddingHorizontal: 14,
    paddingVertical: 8,
    alignSelf: 'flex-start',
    marginTop: 8,
  },
  buttonText: {
    fontWeight: '600',
  },
  toggle: {
    flexDirection: 'row',
    alignItems: 'center',
    marginTop: 8,
  },
  toggleLabel: {
    flex: 1,
    fontSize: 13,
  },
  toggleState: {
    borderWidth: 1,
    borderRadius: 14,
    paddingHorizontal: 12,
    paddingVertical: 4,
    overflow: 'hidden',
    fontWeight: '600',
  },
  note: {
    fontSize: 12,
    marginTop: 6,
  },
  confirmation: {
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 8,
    padding: 10,
    marginTop: 8,
  },
  confirmationTitle: {
    fontWeight: '600',
  },
  answers: {
    flexDirection: 'row',
    gap: 12,
  },
});
