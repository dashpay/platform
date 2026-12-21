/**
 * Pick an identity's main name among the names it owns, or none, as the
 * reference apps' Main Name screens do. The choice is the app's own setting
 * (`state.ts`): no SDK call, no transition. The names come from the
 * screen that pushed this one (`names`, a JSON list of labels, from its last
 * `identityDpnsNames` result).
 */
import React from 'react';
import { Section } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { usePalette } from '../../theme';
import { Rows } from './Rows';
import { isMainName, setMainName, useMainName } from './state';
import { IdText } from '../../components/identified';

/** The labels the pushing screen passed; none when absent or not a JSON list of strings. */
function labelsOf(text: string | undefined): string[] {
  try {
    const parsed: unknown = JSON.parse(text ?? '[]');
    return Array.isArray(parsed) ? parsed.filter((item): item is string => typeof item === 'string') : [];
  } catch {
    return [];
  }
}

export function SelectMainNameScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const identityId = params.identityId ?? '';
  const labels = labelsOf(params.names);
  const mainName = useMainName(identityId);

  return (
    <Section
      title="Main name"
      note="Kept by this app only, in memory: the SDKs do not store it. List the names with identityDpnsNames first."
    >
      <IdText testID="selectMainName-current" style={{ color: palette.text }}>
        Main name: {mainName === undefined ? 'none' : `${mainName}.dash`}
      </IdText>
      <Rows
        testID="selectMainName"
        empty="No names to choose from: register one first."
        rows={
          labels.length === 0
            ? []
            : [
                {
                  title: `${mainName === undefined ? '(selected) ' : ''}None`,
                  onPress: () => setMainName(identityId, undefined),
                },
                ...labels.map(label => ({
                  title: `${isMainName(label, mainName) ? '(selected) ' : ''}${label}.dash`,
                  onPress: () => setMainName(identityId, label),
                })),
              ]
        }
      />
    </Section>
  );
}
