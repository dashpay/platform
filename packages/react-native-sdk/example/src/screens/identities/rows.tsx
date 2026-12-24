/**
 * List rows and screen links of the identities screens. A row list shows the
 * rows a call returned (testIDs `<list>-row-<index>`, its texts
 * `<list>-row-<index>-title` and `-detail`); a tappable row pushes a detail
 * screen. A link (`<testID>`) pushes another screen; neither makes a
 * native call.
 */
import React from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { Button, Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenParams } from '../../navigation/types';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export interface Row {
  title: string;
  detail?: string;
  onPress?: () => void;
}

export function RowList({
  list,
  title,
  rows,
  empty,
}: {
  /** The prefix of the rows' testIDs. */
  list: string;
  title: string;
  rows: readonly Row[];
  empty: string;
}) {
  const palette = usePalette();
  return (
    <Section title={title} testID={`${list}-list`}>
      {rows.length === 0 ? (
        <Text style={{ color: palette.muted }}>{empty}</Text>
      ) : null}
      {rows.map((row, index) => (
        <Pressable
          key={`${index}-${row.title}`}
          testID={`${list}-row-${index}`}
          accessibilityRole={row.onPress === undefined ? 'text' : 'button'}
          disabled={row.onPress === undefined}
          onPress={row.onPress}
          style={[styles.row, { borderColor: palette.border }]}
        >
          <View style={styles.rowText}>
            <IdText testID={`${list}-row-${index}-title`} style={{ color: palette.text }}>
              {row.title}
            </IdText>
            {row.detail === undefined ? null : (
              <IdText
                testID={`${list}-row-${index}-detail`}
                style={[styles.detail, { color: palette.muted }]}
              >
                {row.detail}
              </IdText>
            )}
          </View>
          {row.onPress === undefined ? null : (
            <Text style={{ color: palette.muted }}>{'>'}</Text>
          )}
        </Pressable>
      ))}
    </Section>
  );
}

/** A button that pushes the screen `screen` with `params`. */
export function Link({
  testID,
  title,
  screen,
  params,
}: {
  testID: string;
  title: string;
  screen: string;
  params?: ScreenParams;
}) {
  const { push } = useNavigation();
  return (
    <View style={styles.link}>
      <Button testID={testID} title={title} onPress={() => push(screen, params)} />
    </View>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    paddingVertical: 8,
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  rowText: {
    flex: 1,
  },
  detail: {
    fontFamily: monospace,
    fontSize: 12,
    marginTop: 2,
  },
  link: {
    marginTop: 8,
  },
});
