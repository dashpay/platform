/**
 * The detail of one row of a shielded list (activity, stored asset locks,
 * debit recovery records, unfinished drains, token pools): every field of the
 * row as it came, under the heading the list gave it. Pushed by `Rows`; it
 * makes no call. The iOS app's activity detail sheet
 * (`ShieldedActivityView.swift`) shows the same fields.
 *
 * testIDs: `shieldedRowDetail-title`, `shieldedRowDetail-output`.
 */
import React from 'react';
import { StyleSheet } from 'react-native';
import { Section } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export function ShieldedRowDetailScreen({ params }: ScreenProps) {
  const palette = usePalette();
  return (
    <Section title={params.title ?? 'Row'} testID="shieldedRowDetail-title">
      <IdText
        testID="shieldedRowDetail-output"
        selectable
        style={[styles.json, { color: palette.text, backgroundColor: palette.code }]}
      >
        {params.json ?? ''}
      </IdText>
    </Section>
  );
}

const styles = StyleSheet.create({
  json: {
    fontFamily: monospace,
    fontSize: 12,
    padding: 8,
    borderRadius: 6,
  },
});
