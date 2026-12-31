/**
 * Resume an address top-up from its tracked asset lock: the stored outpoint
 * (`<display-order txid>:<vout>`) becomes the txid and output index the
 * resume calls take, as the reference apps' `parseOutPoint` does, and the
 * recipient receives what the lock holds after the fee.
 */
import React, { useState } from 'react';
import {
  FUNDING_REMAINDER,
  resumeFundPlatformAddressesFromAssetLock,
  resumeFundPlatformAddressesFromAssetLockToDestinations,
  resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { StartSpv } from '../sync/StartSpv';
import { Field, outPointOf, SPV_FIRST, storageBytesOf } from './common';

export function ResumeTopUpScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const [outPointHex, setOutPointHex] = useState(params.outPointHex ?? '');
  const [platformAccountIndex, setPlatformAccountIndex] = useState('0');
  const [recipientType, setRecipientType] = useState(params.recipientType ?? '0');
  const [recipientHash, setRecipientHash] = useState(params.recipientHash ?? '');
  const [destination, setDestination] = useState(
    params.recipientHash === undefined ? '' : storageBytesOf(Number(params.recipientType ?? '0'), params.recipientHash),
  );

  const outPoint = outPointOf(outPointHex);
  // A malformed outpoint is passed as typed, so the native module refuses it.
  const txid = outPoint?.txid ?? outPointHex;
  const vout = outPoint?.vout ?? (undefined as unknown as number);

  return (
    <>
      <Section title="Before you resume" note={SPV_FIRST} testID="resumeFundPlatformAddresses-spv" />
      <StartSpv name="resumeFundPlatformAddresses" managerId={managerId} />

      <Section title="Tracked lock" testID="resumeFundPlatformAddresses-form">
        <TextField
          testID="resumeFundPlatformAddresses-outPointHex-input"
          label="outPointHex (<display-order txid>:<vout>)"
          value={outPointHex}
          onChangeText={setOutPointHex}
        />
        <Field
          label="outPointTxid and outPointVout"
          value={outPoint === null ? 'not an outpoint' : `${outPoint.txid} ${outPoint.vout}`}
          testID="resumeFundPlatformAddresses-outPoint"
        />
        <TextField
          testID="resumeFundPlatformAddresses-platformAccountIndex-input"
          label="platformAccountIndex"
          value={platformAccountIndex}
          onChangeText={setPlatformAccountIndex}
        />
      </Section>

      <Action
        call="resumeFundPlatformAddressesFromAssetLock"
        note="Uses managerId and walletId. The P2PKH recipient receives the remainder."
        run={() =>
          resumeFundPlatformAddressesFromAssetLock(managerId, walletId, {
            outPointTxid: txid,
            outPointVout: vout,
            platformAccountIndex: requiredNumberArg(platformAccountIndex),
            recipients: [{ addressType: requiredNumberArg(recipientType), hash: recipientHash, credits: FUNDING_REMAINDER }],
          })
        }
      >
        <TextField
          testID="resumeFundPlatformAddressesFromAssetLock-addressType-input"
          label="recipient addressType (0 P2PKH)"
          value={recipientType}
          onChangeText={setRecipientType}
        />
        <TextField
          testID="resumeFundPlatformAddressesFromAssetLock-hash-input"
          label="recipient hash (20 bytes, hex)"
          value={recipientHash}
          onChangeText={setRecipientHash}
        />
      </Action>

      <Action
        call="resumeFundPlatformAddressesFromAssetLockToDestinations"
        note="Uses managerId and walletId. The recipient, by its storage bytes, receives the remainder."
        run={() =>
          resumeFundPlatformAddressesFromAssetLockToDestinations(managerId, walletId, {
            outPointTxid: txid,
            outPointVout: vout,
            platformAccountIndex: requiredNumberArg(platformAccountIndex),
            destinations: [{ destination, credits: FUNDING_REMAINDER }],
          })
        }
      >
        <TextField
          testID="resumeFundPlatformAddressesFromAssetLockToDestinations-destination-input"
          label="destination (storage bytes, hex)"
          value={destination}
          onChangeText={setDestination}
        />
      </Action>

      <Action
        call="resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult"
        note="The same resume with the fields above, returning the updated balances with the evidence of its wait (one step, address_funding_from_asset_lock). Press one of the two."
        run={() =>
          resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(managerId, walletId, {
            outPointTxid: txid,
            outPointVout: vout,
            platformAccountIndex: requiredNumberArg(platformAccountIndex),
            destinations: [{ destination, credits: FUNDING_REMAINDER }],
          })
        }
      />
    </>
  );
}
