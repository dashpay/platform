/**
 * Form pieces. Every one takes a `testID` and passes it to the element a test
 * drives: the text input itself, and for a choice one button per option
 * (`<testID>-<option>`).
 */
import React, { ReactNode } from 'react';
import { Pressable, StyleSheet, Text, TextInput, View } from 'react-native';
import { monospace, usePalette } from '../theme';

export function Section({
  title,
  note,
  children,
  testID,
}: {
  title: string;
  note?: string;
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
        <Text style={[styles.note, { color: palette.muted }]}>{note}</Text>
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
   * Masks the text (`secureTextEntry`, single line) and keeps it out of the
   * keyboard's and the system's autofill, for a recovery phrase.
   */
  secret?: boolean;
}) {
  const palette = usePalette();
  return (
    <View style={styles.field}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <TextInput
        testID={testID}
        accessibilityLabel={label}
        value={value}
        onChangeText={onChangeText}
        placeholder={placeholder}
        placeholderTextColor={palette.idle}
        secureTextEntry={secret}
        textContentType={secret ? 'none' : undefined}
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
}: {
  testID: string;
  title: string;
  onPress: () => void;
}) {
  const palette = usePalette();
  return (
    <Pressable
      testID={testID}
      accessibilityRole="button"
      onPress={onPress}
      style={({ pressed }) => [
        styles.button,
        { backgroundColor: palette.accent, opacity: pressed ? 0.7 : 1 },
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
