/**
 * The wallet's masternodes, as SwiftExampleApp's Identities tab lists them:
 * "Evonode N" or "Masternode N", in the SDK's order, retired ones hidden
 * unless shown. A row opens the masternode's detail. iOS only: the Kotlin
 * SDK has no masternode calls, so on Android `masternodes` rejects.
 */
import React, { useState } from 'react';
import { Pressable, StyleSheet, Text } from 'react-native';
import { masternodes } from '@dashevo/react-native-sdk';
import type { Masternode } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { usePalette } from '../../theme';

const RETIRED = ['hide', 'show'] as const;

/** `status`, as SwiftExampleApp names it. */
export function masternodeStatus(status: number): string {
  return ['Active', 'Inactive', 'Retired'][status] ?? 'Unknown';
}

/** "Evonode N" or "Masternode N", with the masternode's label when it has one. */
export function masternodeTitle(node: Masternode): string {
  const title = `${node.isEvonode ? 'Evonode' : 'Masternode'} ${node.typeIndex}`;
  return node.label === null ? title : `${title} (${node.label})`;
}

export function MasternodesScreen() {
  const { managerId, walletId } = useSession();
  const { push } = useNavigation();
  const palette = usePalette();
  const [nodes, setNodes] = useState<Masternode[] | null>(null);
  const [retired, setRetired] = useState<(typeof RETIRED)[number]>('hide');

  const shown = (nodes ?? []).filter(node => retired === 'show' || node.status !== 2);
  const hidden = (nodes ?? []).length - shown.length;

  return (
    <>
      <Action
        call="masternodes"
        note="Uses managerId and walletId. iOS only. Empty also until the wallet's provider records are loaded (run SPV)."
        run={() => masternodes(managerId, walletId)}
        onSuccess={setNodes}
      />

      <Section
        title="Masternodes"
        testID="masternodes-list"
        note={hidden > 0 ? `${hidden} retired hidden` : undefined}
      >
        <ChoiceField
          testID="masternodes-retired"
          label="retired masternodes"
          options={RETIRED}
          value={retired}
          onChange={setRetired}
        />
        {shown.map((node, index) => (
          <Pressable
            key={node.proTxHash}
            testID={`masternodes-row-${index}`}
            accessibilityRole="button"
            onPress={() => push('masternodeDetail', { masternode: JSON.stringify(node) })}
            style={[styles.row, { borderColor: palette.border }]}
          >
            <Text testID={`masternodes-row-${index}-title`} style={{ color: palette.text }}>
              {masternodeTitle(node)}
            </Text>
            <Text style={{ color: palette.muted }}>
              {`${masternodeStatus(node.status)}${node.revoked ? ', revoked' : ''} · ${node.serviceAddress ?? 'no service address'}`}
            </Text>
          </Pressable>
        ))}
      </Section>
    </>
  );
}

const styles = StyleSheet.create({
  row: {
    borderTopWidth: StyleSheet.hairlineWidth,
    paddingVertical: 8,
  },
});
