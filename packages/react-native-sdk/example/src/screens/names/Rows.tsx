/**
 * The rows of a list result, under the call that returned it, as the
 * reference apps list them: one line per row, a second line of detail, and a
 * tap that opens the row's own screen when there is one. The raw result stays
 * in the call's output above.
 *
 * testIDs: `<testID>-row-<index>` for each row, `<testID>-empty` when the
 * list is empty.
 */
import React from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export interface Row {
  title: string;
  detail?: string;
  /** Opens the row's screen; a row without it is not tappable. */
  onPress?: () => void;
}

export function Rows({
  testID,
  rows,
  empty,
}: {
  testID: string;
  /** `undefined` until the call has returned a list: nothing is shown. */
  rows: readonly Row[] | undefined;
  empty: string;
}) {
  const palette = usePalette();
  if (rows === undefined) {
    return null;
  }
  if (rows.length === 0) {
    return (
      <IdText testID={`${testID}-empty`} style={[styles.empty, { color: palette.muted }]}>
        {empty}
      </IdText>
    );
  }
  return (
    <View style={styles.list}>
      {rows.map((row, index) => (
        <Pressable
          // Rows are a snapshot of one result, so their index is stable.
          // eslint-disable-next-line react/no-array-index-key
          key={index}
          testID={`${testID}-row-${index}`}
          accessibilityRole={row.onPress === undefined ? undefined : 'button'}
          disabled={row.onPress === undefined}
          onPress={row.onPress}
          style={[styles.row, { borderColor: palette.border }]}
        >
          <View style={styles.text}>
            <Text style={{ color: palette.text }}>{row.title}</Text>
            {row.detail === undefined ? null : (
              <Text style={[styles.detail, { color: palette.muted }]}>{row.detail}</Text>
            )}
          </View>
          {row.onPress === undefined ? null : <Text style={{ color: palette.muted }}>{'>'}</Text>}
        </Pressable>
      ))}
    </View>
  );
}

/** A short form of a long id for a row's detail line: its first and last 6 characters. */
export function shortId(id: string | null | undefined): string {
  if (id === null || id === undefined) {
    return 'none';
  }
  return id.length <= 14 ? id : `${id.slice(0, 6)}...${id.slice(-6)}`;
}

/** Credits as DASH for display (10^11 credits are one DASH), from the decimal string. */
export function creditsAsDash(credits: string | null | undefined): string {
  if (credits === null || credits === undefined || !/^\d+$/.test(credits)) {
    return 'not listed';
  }
  const padded = credits.padStart(12, '0');
  const whole = padded.slice(0, -11).replace(/^0+(?=\d)/, '');
  const fraction = padded.slice(-11).replace(/0+$/, '');
  return `${whole}${fraction === '' ? '' : `.${fraction}`} DASH`;
}

const styles = StyleSheet.create({
  list: {
    marginTop: 8,
  },
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    paddingVertical: 8,
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  text: {
    flex: 1,
  },
  detail: {
    fontFamily: monospace,
    fontSize: 12,
    marginTop: 2,
  },
  empty: {
    marginTop: 8,
  },
});
