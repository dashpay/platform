/**
 * The marketplace trade hold (`state.ts`), shown on the marketplace screens
 * while a trade whose outcome is unknown may still execute, with the button
 * that releases it. While it is shown, every trade button of the screens
 * refuses without calling the SDK, as the reference apps start no trade.
 */
import React from 'react';
import { Button, Section } from '../../components/fields';
import { usePalette } from '../../theme';
import { releaseTradeHold } from './state';
import type { TradeHold } from './state';
import { IdText } from '../../components/identified';

/** `hold` is the screen's `useTradeHold()`. */
export function TradeHoldNotice({ hold }: { hold: TradeHold | undefined }) {
  const palette = usePalette();
  if (hold === undefined) {
    return null;
  }
  return (
    <Section title="Trades on hold" testID="tradeHold-section">
      <IdText testID="tradeHold-text" style={{ color: palette.error }}>
        {hold.refusal === null
          ? `${hold.trade} may still execute (${hold.message}). Check the name's history before another trade: ` +
            'until the hold is released, every trade is refused.'
          : `${hold.trade}: ${hold.refusal} (${hold.message}) ` +
            'Until the hold is released, every trade is refused.'}
      </IdText>
      <Button testID="tradeHold-release-button" title="Release the hold" onPress={releaseTradeHold} />
    </Section>
  );
}
