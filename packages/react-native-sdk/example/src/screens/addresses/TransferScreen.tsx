/**
 * Transfer credits between Platform addresses: to a P2PKH address by its
 * hash, or to an address of any type by its storage bytes (from protocol
 * version 16 only the second credits anything). The minimum amounts gate
 * the form as in the reference apps: the screen says when the amount is
 * below the minimum output; the buttons still make the call.
 */
import React, { useState } from 'react';
import {
  platformAddressMinAmounts,
  transferPlatformCredits,
  transferPlatformCreditsToDestinations,
} from '@dashevo/react-native-sdk';
import type { PlatformAddressMinAmounts } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Field } from './common';

/** What the form says about the amount, against the minimum output read last. */
export function amountWarning(credits: string, minAmounts: PlatformAddressMinAmounts | null): string {
  if (minAmounts === null || !/^\d+$/.test(credits)) {
    return '';
  }
  return BigInt(credits) < BigInt(minAmounts.minOutput)
    ? `below the minimum output of ${minAmounts.minOutput} credits: Platform refuses it`
    : '';
}

export function TransferScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const [minAmounts, setMinAmounts] = useState<PlatformAddressMinAmounts | null>(null);
  const [accountIndex, setAccountIndex] = useState(params.accountIndex ?? '0');
  const [recipientType, setRecipientType] = useState(params.recipientType ?? '0');
  const [recipientHash, setRecipientHash] = useState(params.recipientHash ?? '');
  const [credits, setCredits] = useState('');
  const [destination, setDestination] = useState(params.destination ?? '');
  const [destinationCredits, setDestinationCredits] = useState('');

  return (
    <>
      <Action
        call="platformAddressMinAmounts"
        note="Uses managerId and walletId. The smallest input and output Platform accepts."
        run={() => platformAddressMinAmounts(managerId, walletId)}
        onSuccess={setMinAmounts}
      />

      <Action
        call="transferPlatformCredits"
        note="Uses managerId and walletId. One P2PKH recipient by its 20-byte hash; Rust picks the inputs."
        run={() =>
          transferPlatformCredits(managerId, walletId, requiredNumberArg(accountIndex), [
            { addressType: requiredNumberArg(recipientType), hash: recipientHash, credits },
          ])
        }
      >
        <TextField
          testID="transferPlatformCredits-accountIndex-input"
          label="accountIndex (the source Platform payment account)"
          value={accountIndex}
          onChangeText={setAccountIndex}
        />
        <TextField
          testID="transferPlatformCredits-addressType-input"
          label="recipient addressType (0 P2PKH)"
          value={recipientType}
          onChangeText={setRecipientType}
        />
        <TextField
          testID="transferPlatformCredits-hash-input"
          label="recipient hash (20 bytes, hex)"
          value={recipientHash}
          onChangeText={setRecipientHash}
        />
        <TextField
          testID="transferPlatformCredits-credits-input"
          label="credits"
          value={credits}
          onChangeText={setCredits}
        />
        <Field label="amount check" value={amountWarning(credits, minAmounts)} testID="transferPlatformCredits-warning" />
      </Action>

      <Action
        call="transferPlatformCreditsToDestinations"
        note="Uses managerId, walletId and the accountIndex above. One recipient of any type by its storage bytes; Rust picks the inputs, post-quantum addresses included."
        run={() =>
          transferPlatformCreditsToDestinations(managerId, walletId, requiredNumberArg(accountIndex), [
            { destination, credits: destinationCredits },
          ])
        }
      >
        <TextField
          testID="transferPlatformCreditsToDestinations-destination-input"
          label="destination (storage bytes, hex: 21 or 33 bytes)"
          value={destination}
          onChangeText={setDestination}
        />
        <TextField
          testID="transferPlatformCreditsToDestinations-credits-input"
          label="credits"
          value={destinationCredits}
          onChangeText={setDestinationCredits}
        />
        <Field
          label="amount check"
          value={amountWarning(destinationCredits, minAmounts)}
          testID="transferPlatformCreditsToDestinations-warning"
        />
      </Action>
    </>
  );
}
