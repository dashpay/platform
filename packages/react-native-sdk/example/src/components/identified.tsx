/**
 * A text or a view that a test reads by its `testID`, the same id on both
 * platforms: Android's resource id, iOS's accessibility identifier.
 *
 * On Android a `testID` on any element is its resource id, so these render
 * the plain element with the same props.
 *
 * On iOS a `testID` reaches automation (XCTest, Maestro, idb) only on an
 * element that is itself an accessibility element. A `Text` is not one there:
 * React Native's paragraph view gives the accessibility tree an element of
 * its own with the text as its label but not the view's identifier, so a
 * `<Text testID>` has no identifier on iOS. `IdText` therefore puts the
 * `testID` on an accessible view around the text, whose label is the text
 * (as a button's is). A plain `View` is no accessibility element either;
 * `IdView` makes one that holds no other element a test drives (a list row,
 * a QR code) into one, with the texts inside as its label.
 *
 * iOS shows no element inside another one: the testIDs inside an `IdView`,
 * a button or a tappable row are part of its label there, not elements of
 * their own.
 */
import React, { ComponentProps } from 'react';
import {
  Platform,
  StyleProp,
  StyleSheet,
  Text,
  TextStyle,
  View,
  ViewStyle,
} from 'react-native';

/**
 * The style keys that place a box in its parent. On iOS they move to the
 * view around the text, so the text lays out where it did without one.
 */
const PLACEMENT = new Set<string>([
  'display',
  'position',
  'top',
  'right',
  'bottom',
  'left',
  'start',
  'end',
  'inset',
  'insetBlock',
  'insetBlockEnd',
  'insetBlockStart',
  'insetInline',
  'insetInlineEnd',
  'insetInlineStart',
  'zIndex',
  'flex',
  'flexGrow',
  'flexShrink',
  'flexBasis',
  'alignSelf',
  'margin',
  'marginTop',
  'marginRight',
  'marginBottom',
  'marginLeft',
  'marginStart',
  'marginEnd',
  'marginHorizontal',
  'marginVertical',
  'marginBlock',
  'marginBlockEnd',
  'marginBlockStart',
  'marginInline',
  'marginInlineEnd',
  'marginInlineStart',
]);

function splitPlacement(style: StyleProp<TextStyle>): {
  placement: ViewStyle;
  text: TextStyle;
} {
  const placement: Record<string, unknown> = {};
  const text: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(StyleSheet.flatten(style) ?? {})) {
    (PLACEMENT.has(key) ? placement : text)[key] = value;
  }
  return { placement: placement as ViewStyle, text: text as TextStyle };
}

export type IdTextProps = ComponentProps<typeof Text>;

/**
 * A `Text` whose `testID` is reachable on both platforms. Without a `testID`
 * it is a plain `Text`.
 */
export function IdText({ testID, style, ...props }: IdTextProps) {
  if (Platform.OS !== 'ios' || testID === undefined) {
    return <Text testID={testID} style={style} {...props} />;
  }
  const { placement, text } = splitPlacement(style);
  return (
    <View testID={testID} accessible accessibilityRole="text" style={placement}>
      <Text style={text} {...props} />
    </View>
  );
}

export type IdViewProps = ComponentProps<typeof View> & { testID: string };

/**
 * A `View` a test reads as one element, its texts included: one
 * accessibility element on iOS, unchanged on Android.
 */
export function IdView(props: IdViewProps) {
  return Platform.OS === 'ios' ? (
    <View {...props} accessible />
  ) : (
    <View {...props} />
  );
}
