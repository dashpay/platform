/**
 * Form pieces. Every one takes a `testID` and passes it to the element a test
 * drives: the text input itself, and for a choice one button per option
 * (`<testID>-<option>`).
 */
import React, { ReactNode, useLayoutEffect, useRef } from 'react';
import {
  Platform,
  Pressable,
  StyleSheet,
  Text,
  TextInput,
  TextInputChangeEvent,
  View,
} from 'react-native';
import { maskedText, unmaskEdit } from '../masking';
import { monospace, usePalette } from '../theme';

export function Section({
  title,
  note,
  noteColor,
  children,
  testID,
}: {
  title: string;
  note?: string;
  noteColor?: string;
  children?: ReactNode;
  testID?: string;
}) {
  const palette = usePalette();
  return (
    <View
      testID={testID}
      style={[
        styles.section,
        { backgroundColor: palette.surface, borderColor: palette.border },
      ]}
    >
      <Text style={[styles.sectionTitle, { color: palette.text }]}>
        {title}
      </Text>
      {note === undefined ? null : (
        <Text style={[styles.note, { color: noteColor ?? palette.muted }]}>
          {note}
        </Text>
      )}
      {children}
    </View>
  );
}

export function TextField({
  testID,
  label,
  value,
  onChangeText,
  placeholder,
  secret = false,
}: {
  testID: string;
  label: string;
  value: string;
  onChangeText: (text: string) => void;
  placeholder?: string;
  /**
   * Masks the text (single line) and keeps it out of the keyboard's and the
   * system's autofill, for a recovery phrase or a private key.
   *
   * On Android the field is a password field (`secureTextEntry`). On iOS the
   * app masks it instead: the native field only ever holds bullets, and each
   * edit is turned back into the value (`masking.ts`). iOS takes a secure
   * field for a password: focusing one opens the strong password sheet, which
   * `textContentType` does not prevent on every iOS version, and once that
   * sheet has been dismissed the field can show its text in clear, typed or
   * set by the app.
   */
  secret?: boolean;
}) {
  const palette = usePalette();
  const maskedByApp = secret && Platform.OS === 'ios';
  const unmasked = useUnmaskedEdits(value, onChangeText);
  return (
    <View style={styles.field}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <TextInput
        testID={testID}
        accessibilityLabel={label}
        value={maskedByApp ? maskedText(value) : value}
        onChange={maskedByApp ? unmasked.onChange : undefined}
        onChangeText={maskedByApp ? unmasked.onChangeText : onChangeText}
        placeholder={placeholder}
        placeholderTextColor={palette.idle}
        secureTextEntry={secret && !maskedByApp}
        textContentType={secret ? 'none' : undefined}
        smartInsertDelete={maskedByApp ? false : undefined}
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

/**
 * The handlers of a field the app masks: each edit the field reports is
 * turned back into the value before `onChangeText` gets it.
 */
function useUnmaskedEdits(value: string, onChangeText: (text: string) => void) {
  // Where the selection ended after the edit: iOS reports it in `onChange`,
  // which React Native calls just before `onChangeText`.
  const caret = useRef<number | undefined>(undefined);
  // The value last passed on and not rendered back yet, so that an edit
  // reported before the next render builds on it rather than on `value`.
  const unrendered = useRef<string | null>(null);
  useLayoutEffect(() => {
    unrendered.current = null;
  });
  return {
    onChange: (event: TextInputChangeEvent) => {
      const { selection } = event.nativeEvent as {
        selection?: { start: number; end: number };
      };
      caret.current = selection?.end;
    },
    onChangeText: (shown: string) => {
      const next = unmaskEdit(
        unrendered.current ?? value,
        shown,
        caret.current,
      );
      caret.current = undefined;
      unrendered.current = next;
      onChangeText(next);
    },
  };
}

export function ChoiceField<Option extends string>({
  testID,
  label,
  options,
  value,
  onChange,
}: {
  testID: string;
  label: string;
  options: readonly Option[];
  value: Option;
  onChange: (option: Option) => void;
}) {
  const palette = usePalette();
  return (
    <View style={styles.field}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <View style={styles.choices}>
        {options.map(option => {
          const selected = option === value;
          return (
            <Pressable
              key={option}
              testID={`${testID}-${option}`}
              accessibilityRole="button"
              accessibilityState={{ selected }}
              onPress={() => onChange(option)}
              style={[
                styles.choice,
                {
                  borderColor: selected ? palette.accent : palette.border,
                  backgroundColor: selected
                    ? palette.accent
                    : palette.inputBackground,
                },
              ]}
            >
              <Text
                style={{ color: selected ? palette.accentText : palette.text }}
              >
                {option}
              </Text>
            </Pressable>
          );
        })}
      </View>
    </View>
  );
}

export function Button({
  testID,
  title,
  onPress,
  disabled = false,
}: {
  testID: string;
  title: string;
  onPress: () => void;
  disabled?: boolean;
}) {
  const palette = usePalette();
  return (
    <Pressable
      testID={testID}
      accessibilityRole="button"
      accessibilityState={{ disabled }}
      disabled={disabled}
      onPress={onPress}
      style={({ pressed }) => [
        styles.button,
        { backgroundColor: disabled ? palette.idle : palette.accent, opacity: pressed ? 0.7 : 1 },
      ]}
    >
      <Text style={[styles.buttonText, { color: palette.accentText }]}>
        {title}
      </Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  section: {
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 10,
    padding: 12,
    marginBottom: 12,
  },
  sectionTitle: {
    fontFamily: monospace,
    fontSize: 15,
    fontWeight: '600',
    marginBottom: 4,
  },
  note: {
    fontSize: 12,
    marginBottom: 6,
  },
  field: {
    marginTop: 6,
  },
  label: {
    fontSize: 12,
    marginBottom: 2,
  },
  input: {
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 6,
    paddingHorizontal: 8,
    paddingVertical: 6,
    fontFamily: monospace,
    fontSize: 13,
  },
  choices: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: 6,
  },
  choice: {
    borderWidth: 1,
    borderRadius: 14,
    paddingHorizontal: 10,
    paddingVertical: 4,
  },
  button: {
    borderRadius: 6,
    paddingHorizontal: 14,
    paddingVertical: 8,
    alignSelf: 'flex-start',
  },
  buttonText: {
    fontWeight: '600',
  },
});
