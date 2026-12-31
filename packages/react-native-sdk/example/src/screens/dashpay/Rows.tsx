/**
 * A titled list of tappable rows, for the lists the reference apps show
 * (contacts, requests, payments, invitations). Each row is
 * `<testID>-row-<index>`, its title `<testID>-row-<index>-title`; the list is
 * `<testID>-rows`, and says so when it is empty. A row press calls the
 * screen back; it makes no SDK call itself.
 */
import React from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export interface RowItem {
  key: string;
  title: string;
  detail?: string;
  /** What sets the row apart from the others. */
  mark?: { testID: string; text: string };
}

export function Rows({
  testID,
  title,
  rows,
  empty,
  onPress,
}: {
  testID: string;
  title: string;
  rows: readonly RowItem[];
  /** Shown when there are no rows; `null` while it is not known that there are none, which the title does not count then. */
  empty: string | null;
  /** A tap on the row at `index`; rows are not tappable without it. */
  onPress?: (index: number) => void;
}) {
  const palette = usePalette();
  return (
    <View testID={`${testID}-rows`} style={styles.list}>
      <Text style={[styles.title, { color: palette.muted }]}>
        {rows.length === 0 && empty === null
          ? title
          : `${title} (${rows.length})`}
      </Text>
      {rows.length === 0 && empty !== null ? (
        <Text style={[styles.empty, { color: palette.idle }]}>{empty}</Text>
      ) : null}
      {rows.map((row, index) => (
        <Pressable
          key={row.key}
          testID={`${testID}-row-${index}`}
          accessibilityRole={onPress === undefined ? undefined : 'button'}
          disabled={onPress === undefined}
          onPress={() => onPress?.(index)}
          style={[
            styles.row,
            {
              borderColor: palette.border,
              backgroundColor: palette.inputBackground,
            },
          ]}
        >
          <IdText
            testID={`${testID}-row-${index}-title`}
            style={[styles.rowTitle, { color: palette.text }]}
          >
            {row.title}
          </IdText>
          {row.mark === undefined ? null : (
            <IdText
              testID={row.mark.testID}
              style={[styles.rowMark, { color: palette.accent }]}
            >
              {row.mark.text}
            </IdText>
          )}
          {row.detail === undefined ? null : (
            <Text style={[styles.rowDetail, { color: palette.muted }]}>
              {row.detail}
            </Text>
          )}
        </Pressable>
      ))}
    </View>
  );
}

const styles = StyleSheet.create({
  list: {
    marginTop: 10,
  },
  title: {
    fontSize: 12,
    fontWeight: '600',
    marginBottom: 4,
  },
  empty: {
    fontSize: 12,
  },
  row: {
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 6,
    paddingHorizontal: 8,
    paddingVertical: 6,
    marginTop: 4,
  },
  rowTitle: {
    fontSize: 13,
  },
  rowMark: {
    fontSize: 12,
    fontWeight: '600',
    marginTop: 2,
  },
  rowDetail: {
    fontFamily: monospace,
    fontSize: 11,
    marginTop: 2,
  },
});
