/**
 * Settings > Platform queries and Settings > State transitions: the category
 * lists of the reference apps (`PlatformQueriesView`, `StateTransitionsView`;
 * `QueriesListScreen`, `StateTransitionsScreen`). Each lists the screens
 * every area registers for it (see `parts.tsx`).
 */
import React from 'react';
import { Text } from 'react-native';
import { Section } from '../../components/fields';
import { usePalette } from '../../theme';
import { CategoryList } from './parts';

export function PlatformQueriesHome() {
  return (
    <CategoryList
      prefix="query-"
      title="Query categories"
      empty="No query screen is registered."
    />
  );
}

export function StateTransitionsHome() {
  const palette = usePalette();
  return (
    <>
      <Section title="State transitions">
        <Text style={{ color: palette.muted }}>
          Every transition the areas expose, by category. Each one signs with
          the session's wallet and identity and broadcasts.
        </Text>
      </Section>
      <CategoryList
        prefix="transition-"
        title="Transition categories"
        empty="No state transition screen is registered yet."
      />
    </>
  );
}
