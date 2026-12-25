/**
 * A shortcut that starts SPV from a screen whose call needs it: a Core
 * payment or an asset lock goes out through the manager's SPV client. The
 * reference apps start SPV at launch; this app starts nothing by itself, so
 * these screens offer the start where it is missed.
 *
 * It starts SPV as the Core (SPV) screen suggests it for the open manager:
 * the same data folder, the network's own seeds. Peers, a user agent or a
 * start height are typed on that screen. SPV that already runs is left
 * alone. A started client still has to sync before a payment can go out.
 *
 * testIDs: the flow `<name>-startSpv`.
 */
import React from 'react';
import { isSpvRunning, startSpv } from '@dashevo/react-native-sdk';
import { Section } from '../../components/fields';
import { useSession } from '../../session';
import { Flow } from '../wallet/parts';
import { suggestedSpvDataDir } from './CoreSyncScreen';

export function StartSpv({
  name,
  managerId,
}: {
  /** The prefix of the flow's testIDs, one per screen. */
  name: string;
  /** The manager the screen's calls use. */
  managerId: string;
}) {
  const { filesDirectory, managerNetworks } = useSession();
  return (
    <Section
      title="SPV"
      note="The calls here that spend Core funds need SPV running and synced. Starts it with the suggested folder and the network's seeds, or leaves it when it runs; progress and other settings are on Sync tab > Core (SPV)."
    >
      <Flow
        name={`${name}-startSpv`}
        title="Start SPV"
        run={async () => {
          const network = managerNetworks[managerId];
          if (network === undefined || filesDirectory === '') {
            throw new Error(
              'the SPV folder for this manager is not known: start SPV on Sync tab > Core (SPV)',
            );
          }
          if ((await isSpvRunning(managerId)) === true) {
            return 'already running';
          }
          await startSpv(managerId, {
            dataDir: suggestedSpvDataDir(filesDirectory, network),
            peers: [],
            restrictToConfiguredPeers: false,
          });
          return 'started';
        }}
      />
    </Section>
  );
}
