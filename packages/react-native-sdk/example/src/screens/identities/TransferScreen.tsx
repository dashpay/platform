/**
 * Transfer credits from an identity, as the reference apps' transfer
 * screens: to another identity (by hex id, or a DPNS name looked up first
 * with `resolveName`, as SwiftExampleApp's recipient picker does), or to
 * Platform addresses of any type by their storage bytes.
 *
 * A lookup's answer replaces the recipient only while it is the latest
 * lookup, the recipient still reads the name it was asked for, and the
 * manager and wallet are those it was asked with: an edit, a new lookup or a
 * session change makes an answer still on its way stale.
 */
import React, { useEffect, useRef, useState } from 'react';
import {
  resolveName,
  transferCredits,
  transferCreditsToAddresses,
  transferCreditsToAddressesWithWaitResult,
  transferCreditsWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { AddressDestinationCredits } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { errorToJson } from '../../format';
import { jsonArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export function TransferScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const [fromIdentityId, setFromIdentityId] = useState(params.identityId ?? session.identityId);
  const [recipient, setRecipient] = useState('');
  const [lookup, setLookup] = useState('');
  const [amount, setAmount] = useState('');
  const [destinations, setDestinations] = useState('');
  // The number of the latest lookup; a lookup applies its answer only while
  // it is still the latest.
  const latestLookup = useRef(0);
  // The recipient as typed now, for an answer that arrives later.
  const currentRecipient = useRef(recipient);

  useEffect(() => {
    latestLookup.current += 1;
    setLookup('');
  }, [managerId, walletId]);

  const editRecipient = (text: string) => {
    latestLookup.current += 1;
    currentRecipient.current = text;
    setRecipient(text);
    setLookup('');
  };

  const lookUpName = () => {
    latestLookup.current += 1;
    const request = latestLookup.current;
    const name = recipient;
    const isCurrent = () => request === latestLookup.current && currentRecipient.current === name;
    setLookup('looking up…');
    resolveName(managerId, walletId, name).then(
      id => {
        if (!isCurrent()) {
          return;
        }
        if (id === null) {
          setLookup(`no identity has the name ${name}`);
        } else {
          setLookup(`${name} is ${id}`);
          currentRecipient.current = id;
          setRecipient(id);
        }
      },
      error => {
        if (isCurrent()) {
          setLookup(JSON.stringify(errorToJson(error)));
        }
      },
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
          onChangeText={editRecipient}
        />
        <Button testID="transferCredits-lookup-button" title="Look up the name (resolveName)" onPress={lookUpName} />
        <IdText testID="transferCredits-lookup-status" style={{ color: palette.muted }}>
          {lookup}
        </IdText>
        <TextField testID="transferCredits-amount-input" label="amount (credits)" value={amount} onChangeText={setAmount} />
      </Action>

      <Action
        call="transferCreditsWithWaitResult"
        note="The same transfer with the recipient and amount above, returning the evidence of its wait alone (the transfer returns nothing). It is a transfer of its own: press one of the two."
        run={() => transferCreditsWithWaitResult(managerId, walletId, { fromIdentityId, toIdentityId: recipient, amount })}
      />

      <Action
        call="transferCreditsToAddresses"
        note="Uses managerId, walletId and fromIdentityId. Each recipient is a Platform address by its storage bytes: the type byte (02 P2PQKH, 03 P2PQSH; 00 P2PKH and 01 P2SH before protocol version 16), then its hash."
        run={() =>
          transferCreditsToAddresses(managerId, walletId, fromIdentityId, jsonArg(destinations) as AddressDestinationCredits[])
        }
      >
        <TextField
          testID="transferCreditsToAddresses-destinations-input"
          label="destinations (JSON array of AddressDestinationCredits)"
          value={destinations}
          onChangeText={setDestinations}
          placeholder='[{"destination":"02<64 hex>","credits":"100000"}]'
        />
      </Action>

      <Action
        call="transferCreditsToAddressesWithWaitResult"
        note="The same transfer to the destinations above, returning the remaining balance with the evidence of its wait. It is a transfer of its own: press one of the two."
        run={() =>
          transferCreditsToAddressesWithWaitResult(
            managerId,
            walletId,
            fromIdentityId,
            jsonArg(destinations) as AddressDestinationCredits[],
          )
        }
      />
    </>
  );
}
