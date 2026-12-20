/**
 * Pieces the platform area's screens share: tappable rows over a call's
 * result, label/value lines, and the category lists of Settings > Platform
 * queries and Settings > State transitions.
 *
 * The category lists read the registry: a screen any area registers with
 * `tab: 'settings'`, no `section`, and a key starting with `query-` is a row
 * of Platform queries; one whose key starts with `transition-` is a row of
 * State transitions. Each row is `open-<key>`, as a home row is.
 */
import React from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { useNavigation } from '../../navigation/Navigator';
import { SCREENS } from '../../navigation/registry';
import type { ScreenEntry } from '../../navigation/types';
import { monospace, usePalette } from '../../theme';
import { Section } from '../../components/fields';

/** One tappable row: a title, an optional subtitle, and `onPress`. */
export interface RowItem {
  /** The row's testID; its texts are `<testID>-title` and `<testID>-subtitle`. */
  testID: string;
  title: string;
  subtitle?: string;
  onPress?: () => void;
}

/** Rows under a title, with `empty` shown when there are none. */
export function Rows({
  title,
  rows,
  empty,
  testID,
}: {
  title: string;
  rows: readonly RowItem[];
  empty: string;
  testID: string;
}) {
  const palette = usePalette();
  return (
    <Section title={title} testID={testID}>
      {rows.length === 0 ? (
        <Text style={[styles.empty, { color: palette.muted }]}>{empty}</Text>
      ) : (
        rows.map(row => (
          <Pressable
            key={row.testID}
            testID={row.testID}
            accessibilityRole={row.onPress === undefined ? 'text' : 'button'}
            disabled={row.onPress === undefined}
            onPress={row.onPress}
            style={[styles.row, { borderColor: palette.border }]}
          >
            <Text
              testID={`${row.testID}-title`}
              style={[styles.rowTitle, { color: palette.text }]}
            >
              {row.title}
            </Text>
            {row.subtitle === undefined ? null : (
              <Text
                testID={`${row.testID}-subtitle`}
                style={[styles.rowSubtitle, { color: palette.muted }]}
              >
                {row.subtitle}
              </Text>
            )}
          </Pressable>
        ))
      )}
    </Section>
  );
}

/** Label/value lines; a `null` or `undefined` value reads "none". */
export function Fields({
  title,
  values,
  testID,
}: {
  title: string;
  values: readonly (readonly [string, unknown])[];
  testID: string;
}) {
  const palette = usePalette();
  return (
    <Section title={title} testID={testID}>
      {values.map(([label, value]) => (
        <View key={label} style={styles.field}>
          <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
          <Text
            testID={`${testID}-${label}`}
            selectable
            style={[styles.value, { color: palette.text }]}
          >
            {value === null || value === undefined ? 'none' : String(value)}
          </Text>
        </View>
      ))}
    </Section>
  );
}

/** Milliseconds since the Unix epoch, as a decimal string, in ISO 8601; the text itself when it is no date. */
export function isoTime(milliseconds: string | null): string {
  if (milliseconds === null) {
    return 'none';
  }
  const date = new Date(Number(milliseconds));
  return Number.isNaN(date.getTime()) ? milliseconds : date.toISOString();
}

/** The value parsed from a screen param holding JSON, or `undefined`. */
export function jsonParam<T>(text: string | undefined): T | undefined {
  if (text === undefined || text === '') {
    return undefined;
  }
  try {
    return JSON.parse(text) as T;
  } catch {
    return undefined;
  }
}

/** The screens of the category list `prefix` names: on Settings, without a section. */
export function categoryEntries(prefix: string): ScreenEntry[] {
  return SCREENS.filter(
    entry =>
      entry.tab === 'settings' &&
      entry.section === undefined &&
      entry.key.startsWith(prefix),
  );
}

/** A category list: one row per screen of `prefix`, in registry order. */
export function CategoryList({
  prefix,
  title,
  empty,
}: {
  prefix: string;
  title: string;
  empty: string;
}) {
  const navigation = useNavigation();
  const rows = categoryEntries(prefix).map(entry => ({
    testID: `open-${entry.key}`,
    title: entry.title,
    onPress: () => navigation.push(entry.key),
  }));
  return (
    <Rows title={title} rows={rows} empty={empty} testID={`${prefix}list`} />
  );
}

const styles = StyleSheet.create({
  empty: {
    fontSize: 13,
    marginVertical: 6,
  },
  row: {
    paddingVertical: 10,
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  rowTitle: {
    fontSize: 14,
  },
  rowSubtitle: {
    fontFamily: monospace,
    fontSize: 12,
    marginTop: 2,
  },
  field: {
    marginTop: 6,
  },
  label: {
    fontSize: 12,
  },
  value: {
    fontFamily: monospace,
    fontSize: 13,
  },
});
