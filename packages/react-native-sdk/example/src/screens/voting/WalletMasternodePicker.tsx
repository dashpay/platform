/**
 * The wallet's own masternodes, to pick the one that votes, as
 * SwiftExampleApp's `WalletMasternodeVoteSheet` lists them: those with a
 * voting key on record, in registration order. Whether that key is the
 * wallet's own is for Rust to decide when the vote is cast. A tap hands on
 * the masternode's proTxHash in the wire order the vote takes; the row shows
 * the start of it as Core displays it.
 *
 * testIDs: the flow `walletMasternodes-load`, the rows
 * `walletMasternodes-row-<n>`, `walletMasternodes-empty`.
 */
import React from 'react';
import { masternodes } from '@dashevo/react-native-sdk';
import type { Masternode } from '@dashevo/react-native-sdk';
import { IdText } from '../../components/identified';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { masternodeTitle } from '../sync/MasternodesScreen';
import { Flow, rowsOf } from '../wallet/parts';
import { Rows } from './Rows';
import { reverseHexBytes } from './support';

/** The masternodes that can be picked: a voting key on record, oldest registration first. */
export function votingMasternodes(nodes: readonly Masternode[]): Masternode[] {
  return nodes
    .filter(node => node.votingKeyHash !== null)
    .sort((a, b) => a.orderIndex - b.orderIndex);
}

export function WalletMasternodePicker({
  onPick,
}: {
  onPick: (proTxHash: string) => void;
}) {
  const palette = usePalette();
  const { managerId, walletId } = useSession();
  const [nodes, setNodes] = useScoped<Masternode[]>(
    `${managerId}\n${walletId}`,
  );
  return (
    <>
      <Flow
        name="walletMasternodes-load"
        title="List the wallet's masternodes"
        run={async () => {
          const found = votingMasternodes(
            rowsOf<Masternode>(await masternodes(managerId, walletId)),
          );
          setNodes(found);
          return found.length;
        }}
      />
      {nodes === null ? null : nodes.length === 0 ? (
        <IdText
          testID="walletMasternodes-empty"
          style={{ color: palette.muted }}
        >
          This wallet has no masternode with a registered voting key. The list
          is also empty until SPV has loaded its provider records.
        </IdText>
      ) : (
        <Rows
          testID="walletMasternodes"
          rows={nodes.map(node => ({
            title: masternodeTitle(node),
            detail: `${reverseHexBytes(node.proTxHash).slice(0, 8)}…`,
          }))}
          onPress={index => onPick(nodes[index].proTxHash)}
        />
      )}
    </>
  );
}
