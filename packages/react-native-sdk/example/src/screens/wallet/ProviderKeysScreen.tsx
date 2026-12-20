/**
 * The wallet's provider (masternode) keys, as SwiftExampleApp's account
 * detail derives them for the provider accounts: a family and an index, with
 * the private key on request (a secret, masked until revealed). iOS only:
 * Android rejects, the Kotlin SDK has no provider key derivation.
 */
import React, { useState } from 'react';
import { providerKey } from '@dashevo/react-native-sdk';
import type { ProviderKeyKind } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';

const KINDS: readonly ProviderKeyKind[] = [
  'votingECDSA',
  'ownerECDSA',
  'operatorBLS',
  'platformNodeEdDSA',
];
const PRIVATE = ['no', 'yes'] as const;

export function ProviderKeysScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [kind, setKind] = useState<ProviderKeyKind>('votingECDSA');
  const [index, setIndex] = useState('0');
  const [includePrivate, setIncludePrivate] =
    useState<(typeof PRIVATE)[number]>('no');

  return (
    <Action
      call="providerKey"
      secret
      note="iOS only. With includePrivate the output holds the private key, so every result is masked until revealed (whatever the option is now)."
      run={() =>
        providerKey(managerId, walletId, {
          kind,
          index: requiredNumberArg(index),
          includePrivate: includePrivate === 'yes',
        })
      }
    >
      <TextField
        testID="providerKey-walletId-input"
        label="walletId"
        value={walletId}
        onChangeText={setWalletId}
      />
      <ChoiceField
        testID="providerKey-kind"
        label="kind"
        options={KINDS}
        value={kind}
        onChange={setKind}
      />
      <TextField
        testID="providerKey-index-input"
        label="index"
        value={index}
        onChangeText={setIndex}
      />
      <ChoiceField
        testID="providerKey-includePrivate"
        label="includePrivate"
        options={PRIVATE}
        value={includePrivate}
        onChange={setIncludePrivate}
      />
    </Action>
  );
}
