/**
 * The marketplace trade hold (`state.ts`), shown on the marketplace screens
 * while a trade whose outcome is unknown may still execute, with the button
 * that releases it. As everywhere in this app the trade buttons stay
 * pressable: the hold says what the reference apps would refuse.
 */
import React from 'react';
import { Text } from 'react-native';
import { Button, Section } from '../../components/fields';
import { usePalette } from '../../theme';
import { releaseTradeHold, useTradeHold } from './state';

export function TradeHoldNotice() {
  const palette = usePalette();
  const hold = useTradeHold();
  if (hold === undefined) {
    return null;
  }
  return (
    <Section title="Trades on hold" testID="tradeHold-section">
      <Text testID="tradeHold-text" style={{ color: palette.error }}>
        {`${hold.trade} may still execute (${hold.message}). Check the name's history before another trade; ` +
          'the reference apps start no trade until this is released.'}
      </Text>
      <Button testID="tradeHold-release-button" title="Release the hold" onPress={releaseTradeHold} />
    </Section>
  );
}
