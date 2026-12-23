/**
 * The rows of a list a call returned, as the reference apps show them: one
 * line per row, tappable to push its detail (`shieldedRowDetail`, every field
 * of the row), and optional actions, for example filling another call's
 * fields from the row.
 *
 * testIDs, with `list` the list's name:
 *
 * - `<list>-rows`: the list, holding `<list>-count` (`rows: <n>`).
 * - `<list>-row-<index>`: one row; a tap pushes its detail.
 * - `<list>-row-<index>-<action>-button`: each of the row's actions.
 */
import React from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { Button } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export function Rows<Row>({
  list,
  title,
  rows,
  label,
  actions = [],
}: {
  list: string;
  /** The detail screen's heading for a row. */
  title: string;
  rows: readonly Row[];
  /** The row's line. */
  label: (row: Row) => string;
  /** Buttons on each row, for example to fill a call's fields from it. */
  actions?: readonly { name: string; title: string; onPress: (row: Row) => void }[];
}) {
  const palette = usePalette();
  const navigation = useNavigation();
  return (
    <View testID={`${list}-rows`} style={styles.list}>
      <IdText testID={`${list}-count`} style={[styles.count, { color: palette.muted }]}>
        {`rows: ${rows.length}`}
      </IdText>
      {rows.map((row, index) => (
        <View
          key={index}
          style={[styles.row, { borderColor: palette.border }]}
        >
          <Pressable
            testID={`${list}-row-${index}`}
            accessibilityRole="button"
            onPress={() =>
              navigation.push('shieldedRowDetail', {
                title: `${title} ${index + 1}`,
                json: JSON.stringify(row, null, 2),
              })
            }
          >
            <Text style={[styles.label, { color: palette.text }]}>
              {label(row)}
            </Text>
          </Pressable>
          {actions.map(action => (
            <Button
              key={action.name}
              testID={`${list}-row-${index}-${action.name}-button`}
              title={action.title}
              onPress={() => action.onPress(row)}
            />
          ))}
        </View>
      ))}
    </View>
  );
}

/** The value of `value` when it is an array, and no rows otherwise (a call that resolved `null`). */
export function rowsOf<Row>(value: unknown): Row[] {
  return Array.isArray(value) ? (value as Row[]) : [];
}

/** The first characters of a hex value, for a row's line. */
export function short(hex: string | null | undefined): string {
  if (!hex) {
    return '-';
  }
  return hex.length > 16 ? `${hex.slice(0, 16)}...` : hex;
}

const styles = StyleSheet.create({
  list: {
    marginBottom: 12,
  },
  count: {
    fontSize: 12,
    marginBottom: 4,
  },
  row: {
    borderTopWidth: StyleSheet.hairlineWidth,
    paddingVertical: 6,
  },
  label: {
    fontFamily: monospace,
    fontSize: 12,
  },
});
