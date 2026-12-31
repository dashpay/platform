/**
 * Top up one of the wallet's Platform addresses from a new Core asset lock,
 * as the reference apps' "Top up from Core" does: one recipient, which
 * receives what is left after the fee. The call runs until the funding
 * lands, which can take minutes; follow its lock on the "Asset-lock
 * top-ups" screen, which also resumes a lock whose funding did not land.
 * The lock goes out through the manager's SPV client, which the Sync tab
 * starts (the reference apps start it at launch), so the screen says so.
 */
import React, { useState } from 'react';
import {
  FUNDING_REMAINDER,
  fundPlatformAddressesFromAssetLock,
  fundPlatformAddressesFromAssetLockToDestinations,
  fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { FundPlatformAddressesArgs } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { StartSpv } from '../sync/StartSpv';
import { SPV_FIRST } from './common';

export function FundFromCoreScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const [amountDuffs, setAmountDuffs] = useState('');
  const [fundingAccountIndex, setFundingAccountIndex] = useState('0');
  const [platformAccountIndex, setPlatformAccountIndex] = useState(params.platformAccountIndex ?? '0');
  const [maxFeeDuffs, setMaxFeeDuffs] = useState('');
  const [recipientType, setRecipientType] = useState(params.recipientType ?? '0');
  const [recipientHash, setRecipientHash] = useState(params.recipientHash ?? '');
  const [destination, setDestination] = useState(params.destination ?? '');

  const common = () => ({
    amountDuffs,
    fundingAccountIndex: requiredNumberArg(fundingAccountIndex),
    platformAccountIndex: requiredNumberArg(platformAccountIndex),
    maxFeeDuffs: optionalText(maxFeeDuffs),
  });

  return (
    <>
      <Section title="Before you fund" note={SPV_FIRST} testID="fundPlatformAddresses-spv" />
      <StartSpv name="fundPlatformAddresses" managerId={managerId} />

      <Section title="Asset lock" testID="fundPlatformAddresses-form">
        <TextField
          testID="fundPlatformAddresses-amountDuffs-input"
          label="amountDuffs (locked from the wallet's Core funds)"
          value={amountDuffs}
          onChangeText={setAmountDuffs}
        />
        <TextField
          testID="fundPlatformAddresses-fundingAccountIndex-input"
          label="fundingAccountIndex (Core account)"
          value={fundingAccountIndex}
          onChangeText={setFundingAccountIndex}
        />
        <TextField
          testID="fundPlatformAddresses-platformAccountIndex-input"
          label="platformAccountIndex (the recipient's Platform payment account)"
          value={platformAccountIndex}
          onChangeText={setPlatformAccountIndex}
        />
        <TextField
          testID="fundPlatformAddresses-maxFeeDuffs-input"
          label="maxFeeDuffs (empty: no ceiling)"
          value={maxFeeDuffs}
          onChangeText={setMaxFeeDuffs}
        />
      </Section>

      <Action
        call="fundPlatformAddressesFromAssetLock"
        note="Uses managerId and walletId. The recipient, a P2PKH address of the account, receives the remainder."
        run={() =>
          fundPlatformAddressesFromAssetLock(
            managerId,
            walletId,
            withoutOmitted<FundPlatformAddressesArgs>({
              ...common(),
              recipients: [{ addressType: requiredNumberArg(recipientType), hash: recipientHash, credits: FUNDING_REMAINDER }],
            }),
          )
        }
      >
        <TextField
          testID="fundPlatformAddressesFromAssetLock-addressType-input"
          label="recipient addressType (0 P2PKH)"
          value={recipientType}
          onChangeText={setRecipientType}
        />
        <TextField
          testID="fundPlatformAddressesFromAssetLock-hash-input"
          label="recipient hash (20 bytes, hex)"
          value={recipientHash}
          onChangeText={setRecipientHash}
        />
      </Action>

      <Action
        call="fundPlatformAddressesFromAssetLockToDestinations"
        note="Uses managerId and walletId. The recipient, by its storage bytes, receives the remainder."
        run={() =>
          fundPlatformAddressesFromAssetLockToDestinations(
            managerId,
            walletId,
            withoutOmitted({ ...common(), destinations: [{ destination, credits: FUNDING_REMAINDER }] }),
          )
        }
      >
        <TextField
          testID="fundPlatformAddressesFromAssetLockToDestinations-destination-input"
          label="destination (storage bytes, hex)"
          value={destination}
          onChangeText={setDestination}
        />
      </Action>

      <Action
        call="fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult"
        note="The same funding with the fields above, returning the updated balances with the evidence of its wait (one step, address_funding_from_asset_lock). It builds and pays for a new asset lock: press one of the two. A lockHeld rejection names the lock to resume from."
        run={() =>
          fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
            managerId,
            walletId,
            withoutOmitted({ ...common(), destinations: [{ destination, credits: FUNDING_REMAINDER }] }),
          )
        }
      />
    </>
  );
}
