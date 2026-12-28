/**
 * A list a voting screen renders from a result, beside its raw output: one
 * row per entry (`<testID>-row-<n>`, its title `<testID>-row-<n>-title`),
 * tappable when `onPress` is given (to push a detail screen or fill fields).
 * Nothing when there are no rows.
 */
import React from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export interface Row {
  title: string;
  detail?: string;
}

export function Rows({
  testID,
  rows,
  onPress,
}: {
  testID: string;
  rows: readonly Row[];
  onPress?: (index: number) => void;
}) {
  const palette = usePalette();
  if (rows.length === 0) {
    return null;
  }
  return (
    <View testID={testID} style={styles.list}>
      {rows.map((row, index) => (
        <Pressable
          // Rows come from one result and are replaced whole, so the index is a stable key.
          // eslint-disable-next-line react/no-array-index-key
          key={index}
          testID={`${testID}-row-${index}`}
          accessibilityRole={onPress === undefined ? undefined : 'button'}
          disabled={onPress === undefined}
          onPress={() => onPress?.(index)}
          style={({ pressed }) => [
            styles.row,
            { borderColor: palette.border, opacity: pressed ? 0.7 : 1 },
          ]}
        >
          <IdText
            testID={`${testID}-row-${index}-title`}
            style={{ color: palette.text }}
          >
            {row.title}
          </IdText>
          {row.detail === undefined ? null : (
            <Text style={[styles.detail, { color: palette.muted }]}>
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
    marginTop: 8,
  },
  row: {
    paddingVertical: 8,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },
  detail: {
    marginTop: 2,
    fontFamily: monospace,
    fontSize: 11,
  },
});
