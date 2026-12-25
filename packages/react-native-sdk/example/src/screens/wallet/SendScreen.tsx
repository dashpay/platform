/**
 * Send Core Dash to one or more recipients (the reference apps' send
 * screen). Amounts are typed in DASH and sent in duffs; a recipient can be
 * pasted as an address or a `dash:` payment link, which is how the apps'
 * QR scanners read one (no camera here: a camera library would be a new
 * native dependency). The SDK selects the inputs, signs and checks the
 * addresses; `validateCoreAddress` checks one beforehand, as
 * SwiftExampleApp does while typing.
 *
 * testIDs: `walletSend-address-<n>-input` and `walletSend-amount-<n>-input`
 * per recipient, `walletSend-add-button`, `walletSend-remove-button`,
 * `walletSend-paste-input` and `walletSend-paste-button`,
 * `walletSend-accountType-<type>`, `walletSend-accountIndex-input`.
 */
import React, { useState } from 'react';
import {
  sendCoreTransaction,
  validateCoreAddress,
} from '@dashevo/react-native-sdk';
import type { CoreAccountType, Network } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { numberArg, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { StartSpv } from '../sync/StartSpv';
import { dashToDuffs, parsePaymentLink } from './walletLogic';

const ACCOUNT_TYPES = [
  'omitted',
  'allSpendable',
  'bip44',
  'bip32',
  'coinJoin',
] as const;
const NETWORKS: readonly Network[] = ['testnet', 'mainnet'];

interface Draft {
  address: string;
  /** In DASH, as typed. */
  amount: string;
}

export function SendScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [recipients, setRecipients] = useState<Draft[]>([
    { address: params.address ?? '', amount: '' },
  ]);
  const [paste, setPaste] = useState('');
  const [accountType, setAccountType] =
    useState<(typeof ACCOUNT_TYPES)[number]>('omitted');
  const [accountIndex, setAccountIndex] = useState('');
  const [network, setNetwork] = useState<Network>('testnet');
  const [checkAddress, setCheckAddress] = useState<string | null>(null);

  const update = (index: number, change: Partial<Draft>) =>
    setRecipients(list =>
      list.map((draft, at) => (at === index ? { ...draft, ...change } : draft)),
    );

  return (
    <>
      <Section title="Recipients">
        <TextField
          testID="walletSend-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
        {recipients.map((draft, index) => (
          <React.Fragment key={index}>
            <TextField
              testID={`walletSend-address-${index}-input`}
              label={`address ${index + 1}`}
              value={draft.address}
              onChangeText={text => update(index, { address: text })}
            />
            <TextField
              testID={`walletSend-amount-${index}-input`}
              label={`amount ${index + 1} (DASH)`}
              value={draft.amount}
              onChangeText={text => update(index, { amount: text })}
            />
          </React.Fragment>
        ))}
        <Button
          testID="walletSend-add-button"
          title="Add recipient"
          onPress={() =>
            setRecipients(list => [...list, { address: '', amount: '' }])
          }
        />
        <Button
          testID="walletSend-remove-button"
          title="Remove last"
          onPress={() =>
            setRecipients(list => (list.length > 1 ? list.slice(0, -1) : list))
          }
        />
        <TextField
          testID="walletSend-paste-input"
          label="paste an address or dash: link"
          value={paste}
          onChangeText={setPaste}
        />
        <Button
          testID="walletSend-paste-button"
          title="Add pasted recipient"
          onPress={() => {
            const link = parsePaymentLink(paste);
            if (link !== undefined) {
              setRecipients(list => [
                ...list.filter(
                  draft => draft.address !== '' || draft.amount !== '',
                ),
                { address: link.address, amount: link.amount ?? '' },
              ]);
              setPaste('');
            }
          }}
        />
      </Section>

      <Action
        call="validateCoreAddress"
        note="Whether an address is valid on a network."
        run={() =>
          validateCoreAddress(
            checkAddress ?? recipients[0]?.address ?? '',
            network,
          )
        }
      >
        <TextField
          testID="validateCoreAddress-address-input"
          label="address"
          value={checkAddress ?? recipients[0]?.address ?? ''}
          onChangeText={setCheckAddress}
        />
        <ChoiceField
          testID="validateCoreAddress-network"
          label="network"
          options={NETWORKS}
          value={network}
          onChange={setNetwork}
        />
      </Action>

      <StartSpv name="walletSend" managerId={managerId} />

      <Action
        call="sendCoreTransaction"
        note="Builds, signs and broadcasts one payment to every recipient, through the manager's SPV client: start it above or on the Sync tab first (the SDK refuses a broadcast while it is not running). An amount that is not DASH with at most 8 decimals is sent as typed, for the SDK to refuse."
        run={() =>
          sendCoreTransaction(
            managerId,
            walletId,
            withoutOmitted({
              recipients: recipients.map(draft => ({
                address: draft.address,
                amount: dashToDuffs(draft.amount) ?? draft.amount,
              })),
              accountType:
                accountType === 'omitted'
                  ? undefined
                  : (accountType as CoreAccountType),
              accountIndex: numberArg(accountIndex),
            }),
          )
        }
      >
        <ChoiceField
          testID="walletSend-accountType"
          label="accountType"
          options={ACCOUNT_TYPES}
          value={accountType}
          onChange={setAccountType}
        />
        <TextField
          testID="walletSend-accountIndex-input"
          label="accountIndex"
          value={accountIndex}
          onChangeText={setAccountIndex}
        />
      </Action>
    </>
  );
}
