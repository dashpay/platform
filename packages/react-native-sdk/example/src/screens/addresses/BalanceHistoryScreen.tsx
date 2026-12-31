/**
 * The balance history of the wallet's Platform addresses, its own
 * post-quantum (P2PQKH) ones included: recent changes, and compacted ranges
 * when asked for. After a read, the minimum proved height follows the read's
 * `provedHeight`, so the next read never uses an older page, as the
 * reference apps do.
 */
import React, { useState } from 'react';
import { platformAddressBalanceHistory } from '@dashevo/react-native-sdk';
import type { PlatformAddressBalanceHistory } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import { useSession } from '../../session';
import { Rows } from './common';

const YES_NO = ['yes', 'no'] as const;

export function BalanceHistoryScreen() {
  const { managerId, walletId } = useSession();
  const [includeCompacted, setIncludeCompacted] = useState<(typeof YES_NO)[number]>('yes');
  const [minProvedHeight, setMinProvedHeight] = useState('0');
  const [history, setHistory] = useState<PlatformAddressBalanceHistory | null>(null);

  return (
    <Action
      call="platformAddressBalanceHistory"
      note="Uses managerId and walletId. Every page is proof-verified."
      run={() => platformAddressBalanceHistory(managerId, walletId, includeCompacted === 'yes', minProvedHeight)}
      onSuccess={value => {
        setHistory(value);
        if (value !== null && value !== undefined) {
          setMinProvedHeight(value.provedHeight);
        }
      }}
    >
      <ChoiceField
        testID="platformAddressBalanceHistory-includeCompacted"
        label="includeCompacted"
        options={YES_NO}
        value={includeCompacted}
        onChange={setIncludeCompacted}
      />
      <TextField
        testID="platformAddressBalanceHistory-minProvedHeight-input"
        label="minProvedHeight (the last read's provedHeight; 0 for a first read)"
        value={minProvedHeight}
        onChangeText={setMinProvedHeight}
      />
      <Rows
        testID="platformAddressBalanceHistory-recent"
        rows={(history?.recent ?? []).map((entry, index) => ({
          key: `${entry.blockHeight}-${entry.hash}-${index}`,
          title: `${entry.blockHeight} ${entry.address}`,
          detail: `${entry.change.kind === 'set' ? 'set to' : 'added'} ${entry.change.credits} credits`,
        }))}
      />
      <Rows
        testID="platformAddressBalanceHistory-compacted"
        rows={(history?.compacted ?? []).map((entry, index) => ({
          key: `${entry.startBlockHeight}-${entry.hash}-${index}`,
          title: `${entry.startBlockHeight}..${entry.endBlockHeight} ${entry.address}`,
          detail:
            entry.change.kind === 'setFinal'
              ? `ended at ${entry.change.credits} credits`
              : `added ${entry.change.total} credits in ${entry.change.entries.length} blocks`,
        }))}
      />
    </Action>
  );
}
