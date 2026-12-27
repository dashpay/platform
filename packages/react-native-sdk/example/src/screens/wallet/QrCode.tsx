/**
 * A QR code drawn with plain views, from the pure-JavaScript encoder
 * `qrcode-generator`: no native dependency. Each row of modules is one view
 * holding a view per run of equal modules, so a Core address (a 29 by 29
 * code) needs a few hundred views at most. A text longer than a QR code holds
 * (about 2,300 characters) says so instead.
 */
import React, { useMemo } from 'react';
import { StyleSheet, View } from 'react-native';
import qrcode from 'qrcode-generator';
import { IdText, IdView } from '../../components/identified';
import { usePalette } from '../../theme';

/** The dark/light runs of each row of the QR code of `text`, error correction level M. */
export function qrRows(text: string): { dark: boolean; length: number }[][] {
  const code = qrcode(0, 'M');
  code.addData(text);
  code.make();
  const size = code.getModuleCount();
  const rows: { dark: boolean; length: number }[][] = [];
  for (let row = 0; row < size; row += 1) {
    const runs: { dark: boolean; length: number }[] = [];
    for (let column = 0; column < size; column += 1) {
      const dark = code.isDark(row, column);
      const last = runs[runs.length - 1];
      if (last !== undefined && last.dark === dark) {
        last.length += 1;
      } else {
        runs.push({ dark, length: 1 });
      }
    }
    rows.push(runs);
  }
  return rows;
}

export function QrCode({
  text,
  size = 220,
  testID,
  label = `QR code of ${text}`,
}: {
  text: string;
  /** The side in points, quiet zone included. */
  size?: number;
  testID: string;
  /** What a screen reader says; name no secret here when `text` is one. */
  label?: string;
}) {
  const palette = usePalette();
  const rows = useMemo(() => {
    try {
      return qrRows(text);
    } catch {
      return null;
    }
  }, [text]);
  if (rows === null) {
    return (
      <IdText testID={testID} style={{ color: palette.muted }}>
        too long for a QR code: share the text
      </IdText>
    );
  }
  // Four modules of quiet zone on each side, as the QR standard asks.
  const module = size / (rows.length + 8);
  return (
    <IdView
      testID={testID}
      accessibilityLabel={label}
      style={[styles.frame, { width: size, height: size, padding: module * 4 }]}
    >
      {rows.map((runs, row) => (
        <View key={row} style={[styles.row, { height: module }]}>
          {runs.map((run, index) => (
            <View
              key={index}
              style={[
                run.dark ? styles.dark : styles.light,
                { width: module * run.length, height: module },
              ]}
            />
          ))}
        </View>
      ))}
    </IdView>
  );
}

const styles = StyleSheet.create({
  frame: {
    backgroundColor: '#ffffff',
    alignSelf: 'center',
  },
  row: {
    flexDirection: 'row',
  },
  dark: {
    backgroundColor: '#000000',
  },
  light: {
    backgroundColor: '#ffffff',
  },
});
