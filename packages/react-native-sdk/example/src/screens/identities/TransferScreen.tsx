/**
 * Transfer credits from an identity, as the reference apps' transfer
 * screens: to another identity (by hex id, or a DPNS name looked up first
 * with `resolveName`, as SwiftExampleApp's recipient picker does), or to
 * Platform addresses.
 */
import React, { useState } from 'react';
import { Text } from 'react-native';
import {
  resolveName,
  transferCredits,
  transferCreditsToAddresses,
} from '@dashevo/react-native-sdk';
import type { AddressCredits } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { errorToJson } from '../../format';
import { jsonArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';

export function TransferScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const session = useSession();
  const { managerId } = session;
  const walletId = params.walletId ?? session.walletId;
  const [fromIdentityId, setFromIdentityId] = useState(params.identityId ?? session.identityId);
  const [recipient, setRecipient] = useState('');
  const [lookup, setLookup] = useState('');
  const [amount, setAmount] = useState('');
  const [outputs, setOutputs] = useState('');

  const lookUpName = () => {
    setLookup('looking up…');
    resolveName(managerId, walletId, recipient).then(
      id => {
        if (id === null) {
          setLookup(`no identity has the name ${recipient}`);
        } else {
          setLookup(`${recipient} is ${id}`);
          setRecipient(id);
        }
      },
      error => setLookup(JSON.stringify(errorToJson(error))),
    );
  };

  return (
    <>
      <Section title="From" note="The wallet's identity that pays; starts as the opened identity or the session's.">
        <TextField testID="identity-transfer-from-input" label="fromIdentityId" value={fromIdentityId} onChangeText={setFromIdentityId} />
      </Section>

      <Action
        call="transferCredits"
        note="Uses managerId, walletId and fromIdentityId. The recipient is a hex identity id; a name can be looked up first."
        run={() => transferCredits(managerId, walletId, { fromIdentityId, toIdentityId: recipient, amount })}
      >
        <TextField
          testID="transferCredits-toIdentityId-input"
          label="toIdentityId (hex), or a name to look up"
          value={recipient}
          onChangeText={setRecipient}
        />
        <Button testID="transferCredits-lookup-button" title="Look up the name (resolveName)" onPress={lookUpName} />
        <Text testID="transferCredits-lookup-status" style={{ color: palette.muted }}>
          {lookup}
        </Text>
        <TextField testID="transferCredits-amount-input" label="amount (credits)" value={amount} onChangeText={setAmount} />
      </Action>

      <Action
        call="transferCreditsToAddresses"
        note="Uses managerId, walletId and fromIdentityId. Recipients are P2PKH Platform addresses (type 0) by their 20-byte hash."
        run={() => transferCreditsToAddresses(managerId, walletId, fromIdentityId, jsonArg(outputs) as AddressCredits[])}
      >
        <TextField
          testID="transferCreditsToAddresses-outputs-input"
          label="outputs (JSON array of AddressCredits)"
          value={outputs}
          onChangeText={setOutputs}
          placeholder='[{"addressType":0,"hash":"<40 hex>","credits":"100000"}]'
        />
      </Action>
    </>
  );
}
