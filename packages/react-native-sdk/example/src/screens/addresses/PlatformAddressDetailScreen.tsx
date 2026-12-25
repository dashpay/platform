/**
 * One stored Platform address, as the list row carried it, and where to go
 * from it: a transfer to it, a withdrawal from its account, a top-up of it
 * from Core, and the wallet's balance history. SwiftExampleApp's
 * `PlatformAddressDetailView`.
 */
import React from 'react';
import { Button, Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { Field, storageBytesOf } from './common';

const FIELDS = [
  'address',
  'addressType',
  'addressHash',
  'publicKey',
  'accountIndex',
  'addressIndex',
  'derivationPath',
  'isUsed',
  'balance',
  'nonce',
  'firstSeenHeight',
  'lastSeenHeight',
] as const;

export function PlatformAddressDetailScreen({ params }: ScreenProps) {
  const navigation = useNavigation();
  const addressType = params.addressType ?? '0';
  const hash = params.addressHash ?? '';
  const destination = hash === '' ? '' : storageBytesOf(Number(addressType), hash);

  return (
    <>
      <Section title="Platform address" testID="platformAddressDetail-section">
        {FIELDS.map(field => (
          <Field
            key={field}
            label={field}
            value={params[field] ?? ''}
            testID={`platformAddressDetail-${field}`}
          />
        ))}
        <Field label="storage bytes" value={destination} testID="platformAddressDetail-storageBytes" />
      </Section>
      <Section title="Use this address">
        <Button
          testID="platformAddressDetail-transfer-button"
          title="Transfer to this address"
          onPress={() =>
            navigation.push('transferPlatformCredits', {
              recipientType: addressType,
              recipientHash: hash,
              destination,
            })
          }
        />
        <Button
          testID="platformAddressDetail-withdraw-button"
          title="Withdraw from its account"
          onPress={() => navigation.push('withdrawPlatformCredits', { accountIndex: params.accountIndex })}
        />
        <Button
          testID="platformAddressDetail-fund-button"
          title="Top up from Core"
          onPress={() =>
            navigation.push('fundPlatformAddresses', {
              platformAccountIndex: params.accountIndex,
              recipientType: addressType,
              recipientHash: hash,
              destination,
            })
          }
        />
        <Button
          testID="platformAddressDetail-history-button"
          title="Balance history"
          onPress={() => navigation.push('platformAddressBalanceHistory')}
        />
      </Section>
    </>
  );
}
