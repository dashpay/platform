/**
 * DashPay > Your profile: create or update the session identity's profile
 * with its payment addresses (keep, set or remove each), refresh the
 * wallet's cached profiles, and the "Add me" auto-accept link, as the
 * reference apps' profile screens do.
 *
 * The address editor turns a typed address into the stored bytes with
 * `paymentAddressBytes` and puts them in the field of its kind; the profile
 * write sends each kind's action with those bytes. The reference apps' "use
 * this wallet's address" takes the shielded address from
 * `prepareShieldedIdentityAddress` (Wallets > Shielded) and the Core address
 * from the Core wallet (Wallets); paste either here.
 */
import React, { useState } from 'react';
import {
  buildAutoAcceptQr,
  createProfile,
  paymentAddressBytes,
  paymentAddressSupport,
  syncProfiles,
  updateProfile,
} from '@dashevo/react-native-sdk';
import type {
  DashPayPaymentAddressSupport,
  Network,
  PaymentAddressKind,
  PaymentAddressUpdate,
  ProfileUpdateArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { optionalText, withoutOmitted } from '../../inputs';
import { useSession } from '../../session';

const KINDS: readonly PaymentAddressKind[] = ['core', 'platform', 'shielded'];
const ACTIONS = ['keep', 'set', 'remove'] as const;
type AddressAction = (typeof ACTIONS)[number];

/** The update of one kind: its bytes go with `set` only. */
function addressUpdate(action: AddressAction, bytes: string): PaymentAddressUpdate {
  return action === 'set' ? { action, bytes } : { action };
}

export function YourProfileScreen() {
  const { managerId, walletId, identityId } = useSession();

  const [support, setSupport] = useState<DashPayPaymentAddressSupport | null>(
    null,
  );

  const [bytesKind, setBytesKind] = useState<PaymentAddressKind>('core');
  const [bytesText, setBytesText] = useState('');
  const [bytesNetwork, setBytesNetwork] = useState<Network>('testnet');

  const [displayName, setDisplayName] = useState('');
  const [publicMessage, setPublicMessage] = useState('');
  const [avatarUrl, setAvatarUrl] = useState('');
  const [avatarBytes, setAvatarBytes] = useState('');
  const [actions, setActions] = useState<Record<PaymentAddressKind, AddressAction>>({
    core: 'keep',
    platform: 'keep',
    shielded: 'keep',
  });
  const [bytes, setBytes] = useState<Record<PaymentAddressKind, string>>({
    core: '',
    platform: '',
    shielded: '',
  });

  const [qrUsername, setQrUsername] = useState('');

  const profileArgs = (): ProfileUpdateArgs =>
    withoutOmitted<ProfileUpdateArgs>({
      identityId,
      displayName: optionalText(displayName),
      publicMessage: optionalText(publicMessage),
      avatarUrl: optionalText(avatarUrl),
      avatarBytes: optionalText(avatarBytes),
      corePaymentAddress: addressUpdate(actions.core, bytes.core),
      platformPaymentAddress: addressUpdate(actions.platform, bytes.platform),
      shieldedAddress: addressUpdate(actions.shielded, bytes.shielded),
    });

  return (
    <>
      <Section
        title="Payment addresses"
        note="Which addresses the network lets a profile set; removing needs no support. A typed address becomes the bytes a profile stores, put in the field of its kind below."
      />

      <Action
        call="paymentAddressSupport"
        note="Uses managerId and walletId. Fetches the network's DashPay contract."
        run={() => paymentAddressSupport(managerId, walletId)}
        onSuccess={value => setSupport(value ?? null)}
      />

      <Action
        call="paymentAddressBytes"
        note="Needs no manager. Puts the bytes in the field of the chosen kind and sets its action to set."
        run={() => paymentAddressBytes(bytesKind, bytesText, bytesNetwork)}
        onSuccess={value => {
          if (typeof value === 'string') {
            setBytes(current => ({ ...current, [bytesKind]: value }));
            setActions(current => ({ ...current, [bytesKind]: 'set' }));
          }
        }}
      >
        <ChoiceField
          testID="paymentAddressBytes-kind"
          label="kind"
          options={KINDS}
          value={bytesKind}
          onChange={setBytesKind}
        />
        <TextField
          testID="paymentAddressBytes-text-input"
          label="text (the address as people read it)"
          value={bytesText}
          onChangeText={setBytesText}
        />
        <ChoiceField
          testID="paymentAddressBytes-network"
          label="network"
          options={['testnet', 'mainnet'] as const}
          value={bytesNetwork}
          onChange={setBytesNetwork}
        />
      </Action>

      <Section
        title="Profile"
        note={`The session's identityId is the profile's identity. Supported now: ${
          support === null
            ? 'press paymentAddressSupport'
            : KINDS.filter(kind => support[kind]).join(', ') || 'none'
        }.`}
      >
        <TextField
          testID="profile-displayName-input"
          label="displayName (empty: left out)"
          value={displayName}
          onChangeText={setDisplayName}
        />
        <TextField
          testID="profile-publicMessage-input"
          label="publicMessage (empty: left out)"
          value={publicMessage}
          onChangeText={setPublicMessage}
        />
        <TextField
          testID="profile-avatarUrl-input"
          label="avatarUrl (empty: left out)"
          value={avatarUrl}
          onChangeText={setAvatarUrl}
        />
        <TextField
          testID="profile-avatarBytes-input"
          label="avatarBytes (hex of the downloaded image; empty: left out)"
          value={avatarBytes}
          onChangeText={setAvatarBytes}
        />
        {KINDS.map(kind => (
          <React.Fragment key={kind}>
            <ChoiceField
              testID={`profile-${kind}-action`}
              label={`${kind} address`}
              options={ACTIONS}
              value={actions[kind]}
              onChange={action =>
                setActions(current => ({ ...current, [kind]: action }))
              }
            />
            <TextField
              testID={`profile-${kind}-bytes-input`}
              label={`${kind} bytes (hex; sent with set only)`}
              value={bytes[kind]}
              onChangeText={text =>
                setBytes(current => ({ ...current, [kind]: text }))
              }
            />
          </React.Fragment>
        ))}
      </Section>

      <Action
        call="createProfile"
        note="Uses managerId, walletId and identityId. Publishes the profile above as a new document."
        run={() => createProfile(managerId, walletId, profileArgs())}
      />

      <Action
        call="updateProfile"
        note="Uses managerId, walletId and identityId. Replaces the published profile with the one above."
        run={() => updateProfile(managerId, walletId, profileArgs())}
      />

      <Action
        call="syncProfiles"
        note="Uses managerId and walletId. Refreshes the cached profile of every identity of the wallet; resolves how many have one."
        run={() => syncProfiles(managerId, walletId)}
      />

      <Action
        call="buildAutoAcceptQr"
        note={'Uses managerId, walletId and identityId. The "Add me" link, valid for an hour: a contact request sent from it is accepted automatically. Show it as a QR code or share it.'}
        run={() => buildAutoAcceptQr(managerId, walletId, identityId, qrUsername)}
      >
        <TextField
          testID="buildAutoAcceptQr-username-input"
          label="username (the identity's DPNS label; empty: resolved on the network)"
          value={qrUsername}
          onChangeText={setQrUsername}
        />
      </Action>
    </>
  );
}
