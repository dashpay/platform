/**
 * The list pieces of the contracts screens: a titled list of rows, each
 * tappable when it has `onPress` (testID `<testID>-row-<index>`), and a
 * key/value line. A list a call returned is rendered with these beside the
 * call's raw output.
 */
import React, { ReactNode } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { Section } from '../../components/fields';
import { monospace, usePalette } from '../../theme';
import { IdText, IdView } from '../../components/identified';

export interface RowItem {
  key: string;
  title: string;
  subtitle?: string;
  onPress?: () => void;
  /** A second control at the end of the row (a remove button). */
  accessory?: ReactNode;
}

export function Rows({
  testID,
  title,
  rows,
  empty = 'Nothing yet.',
  note,
}: {
  testID: string;
  title: string;
  rows: readonly RowItem[];
  empty?: string;
  note?: string;
}) {
  const palette = usePalette();
  return (
    <Section title={title} note={note} testID={testID}>
      {rows.length === 0 ? (
        <IdText testID={`${testID}-empty`} style={{ color: palette.muted }}>
          {empty}
        </IdText>
      ) : null}
      {rows.map((row, index) => {
        const body = (
          <View style={styles.body}>
            <Text style={[styles.title, { color: palette.text }]}>
              {row.title}
            </Text>
            {row.subtitle === undefined ? null : (
              <Text style={[styles.subtitle, { color: palette.muted }]}>
                {row.subtitle}
              </Text>
            )}
          </View>
        );
        return (
          <View
            key={row.key}
            style={[styles.row, { borderColor: palette.border }]}
          >
            {row.onPress === undefined ? (
              <IdView testID={`${testID}-row-${index}`} style={styles.press}>
                {body}
              </IdView>
            ) : (
              <Pressable
                testID={`${testID}-row-${index}`}
                accessibilityRole="button"
                onPress={row.onPress}
                style={styles.press}
              >
                {body}
                <Text style={{ color: palette.muted }}>{'>'}</Text>
              </Pressable>
            )}
            {row.accessory}
          </View>
        );
      })}
    </Section>
  );
}

/** One labelled value, selectable. */
export function Field({
  label,
  value,
  testID,
}: {
  label: string;
  value: string;
  testID?: string;
}) {
  const palette = usePalette();
  return (
    <View style={styles.field}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <IdText
        testID={testID}
        selectable
        style={[styles.value, { color: palette.text }]}
      >
        {value}
      </IdText>
    </View>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  press: {
    flex: 1,
    flexDirection: 'row',
    alignItems: 'center',
    paddingVertical: 8,
  },
  body: {
    flex: 1,
  },
  title: {
    fontSize: 14,
  },
  subtitle: {
    fontFamily: monospace,
    fontSize: 11,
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
    fontSize: 12,
  },
});
