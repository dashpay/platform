/**
 * The wallet's tracked asset locks, read from the SDK's store: the address
 * top-ups with the stage each one's status shows (the reference apps'
 * funding progress), and those that can be resumed, each of which opens
 * the resume screen. Press the button again to follow a funding in flight.
 */
import React, { useState } from 'react';
import { walletAssetLocks } from '@dashevo/react-native-sdk';
import type { AssetLockRow } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { ADDRESS_TOP_UP, isResumableTopUp, Rows, SHIELDED_ADDRESS_TOP_UP, statusLabel, topUpStage } from './common';

export function AssetLockTopUpsScreen() {
  const { managerId, walletId } = useSession();
  const navigation = useNavigation();
  const [locks, setLocks] = useState<AssetLockRow[]>([]);

  const topUps = locks.filter(
    lock => lock.fundingTypeRaw === ADDRESS_TOP_UP || lock.fundingTypeRaw === SHIELDED_ADDRESS_TOP_UP,
  );

  return (
    <Action
      call="walletAssetLocks"
      note="Uses managerId and walletId. Every tracked lock; the address top-ups are listed below, resumable ones open the resume screen. A Built lock is offered too: resume it only when no top-up started here is still running."
      run={() => walletAssetLocks(managerId, walletId)}
      onSuccess={value => setLocks(value ?? [])}
    >
      <Rows
        testID="walletAssetLocks-rows"
        rows={topUps.map(lock => {
          const resumable = isResumableTopUp(lock);
          return {
            key: lock.outPointHex,
            title: lock.outPointHex,
            detail: `${lock.amountDuffs} duffs, ${statusLabel(lock.statusRaw)}: ${topUpStage(lock.statusRaw)}${
              lock.fundingTypeRaw === SHIELDED_ADDRESS_TOP_UP ? ' (shielded top-up)' : ''
            }${resumable ? '. Tap to resume.' : ''}`,
            onPress: resumable
              ? () =>
                  navigation.push('resumeFundPlatformAddresses', {
                    outPointHex: lock.outPointHex,
                    recipientHash: lock.recipientPlatformAddressHash ?? undefined,
                    recipientType:
                      lock.recipientPlatformAddressType === null ? undefined : String(lock.recipientPlatformAddressType),
                  })
              : undefined,
          };
        })}
      />
    </Action>
  );
}
