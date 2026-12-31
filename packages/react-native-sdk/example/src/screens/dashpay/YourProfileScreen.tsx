/**
 * DashPay > Your profile: create or update the session identity's profile
 * with its payment addresses (keep, set or remove each), refresh the
 * wallet's cached profiles, and the identity's contact code, as the reference
 * apps' profile screens do.
 *
 * The address editor turns a typed address into the stored bytes with
 * `paymentAddressBytes` and puts them in the field of its kind; the profile
 * write sends each kind's action with those bytes. "Use this wallet's Core
 * address", as in both apps, takes the wallet's next receive address
 * (`nextCoreReceiveAddress`) and turns it into bytes the same way. That call
 * advances the receive pool, so the address is asked for once per identity
 * while the screen is open and used again for later presses. Changing the
 * session's manager, wallet or identity puts every address back to `keep`, so
 * an address set for one identity is never published for another. The identity's
 * shielded address comes from `prepareShieldedIdentityAddress` (Wallets >
 * Shielded); paste it here.
 */
import React, { useRef, useState } from 'react';
import {
  buildAutoAcceptQr,
  createProfile,
  createProfileWithWaitResult,
  nextCoreReceiveAddress,
  paymentAddressBytes,
  paymentAddressSupport,
  showContactCode,
  syncProfiles,
  updateProfile,
  updateProfileWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  DashPayPaymentAddressSupport,
  Network,
  PaymentAddressKind,
  PaymentAddressUpdate,
  ProfileUpdateArgs,
  ShownContactCode,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { optionalText, withoutOmitted } from '../../inputs';
import { useScoped } from '../../scoped';
import { NETWORKS } from '../../networks';
import { useSession } from '../../session';
import { Flow } from '../wallet/parts';
import { ShownCode } from './ShownCode';

const KINDS: readonly PaymentAddressKind[] = ['core', 'platform', 'shielded'];
const ACTIONS = ['keep', 'set', 'remove'] as const;
type AddressAction = (typeof ACTIONS)[number];

/** The update of one kind: its bytes go with `set` only. */
function addressUpdate(action: AddressAction, bytes: string): PaymentAddressUpdate {
  return action === 'set' ? { action, bytes } : { action };
}

const KEEP_ALL: Record<PaymentAddressKind, AddressAction> = {
  core: 'keep',
  platform: 'keep',
  shielded: 'keep',
};
const NO_BYTES: Record<PaymentAddressKind, string> = {
  core: '',
  platform: '',
  shielded: '',
};

export function YourProfileScreen() {
  const { managerId, walletId, identityId, managerNetworks } = useSession();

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
  const [actions, setActions] = useState(KEEP_ALL);
  const [bytes, setBytes] = useState(NO_BYTES);

  const [qrUsername, setQrUsername] = useState('');
  const handles = `${managerId}\n${walletId}\n${identityId}`;
  const [shownCode, setShownCode] = useScoped<ShownContactCode>(handles);

  // The addresses are for the profile of these handles only.
  const [addressesFor, setAddressesFor] = useState(handles);
  if (addressesFor !== handles) {
    setAddressesFor(handles);
    setActions(KEEP_ALL);
    setBytes(NO_BYTES);
    setBytesText('');
  }
  // The handles as of the last render, read when an address arrives.
  const currentHandles = useRef(handles);
  currentHandles.current = handles;

  // The Core address handed out per identity while this screen is open: each
  // `nextCoreReceiveAddress` gives another one.
  const coreAddresses = useRef<Record<string, Promise<string>>>({});

  const takeWalletCoreAddress = async () => {
    const network = managerNetworks[managerId] ?? bytesNetwork;
    const asked =
      coreAddresses.current[handles] ??
      nextCoreReceiveAddress(managerId, walletId, 0);
    coreAddresses.current[handles] = asked;
    const address = await asked.catch(error => {
      // A failed request gave no address: ask again on the next press.
      delete coreAddresses.current[handles];
      throw error;
    });
    const stored = await paymentAddressBytes('core', address, network);
    if (currentHandles.current !== handles) {
      throw new Error('the wallet or identity changed while the address was read: press again');
    }
    setBytesKind('core');
    setBytesText(address);
    setBytesNetwork(network);
    setBytes(current => ({ ...current, core: stored }));
    setActions(current => ({ ...current, core: 'set' }));
    return address;
  };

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
          if (typeof value === 'string' && currentHandles.current === handles) {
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
          options={NETWORKS}
          value={bytesNetwork}
          onChange={setBytesNetwork}
        />
      </Action>

      <Section
        title="This wallet's Core address"
        note="Uses managerId and walletId. Puts the next Core receive address in the core field below and sets its action to set. The SDK gives a new address each time it is asked, so one is taken per identity while this screen is open."
      >
        <Flow
          name="profile-walletCoreAddress"
          title="Use this wallet's Core address"
          run={takeWalletCoreAddress}
        />
      </Section>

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
        call="createProfileWithWaitResult"
        note="The same create with the profile above, returning it as value beside the evidence of its wait (one step, dashpay_profile_create). It writes again: press one of the two. A maybeSent rejection may have written the profile: sync profiles before writing it again."
        run={() => createProfileWithWaitResult(managerId, walletId, profileArgs())}
      />

      <Action
        call="updateProfile"
        note="Uses managerId, walletId and identityId. Replaces the published profile with the one above."
        run={() => updateProfile(managerId, walletId, profileArgs())}
      />

      <Action
        call="updateProfileWithWaitResult"
        note="The same update with the profile above, returning it as value beside the evidence of its wait (one step, dashpay_profile_replace). It writes again: press one of the two. A maybeSent rejection may have written the profile: sync profiles before writing it again."
        run={() => updateProfileWithWaitResult(managerId, walletId, profileArgs())}
      />

      <Action
        call="syncProfiles"
        note="Uses managerId and walletId. Refreshes the cached profile of every identity of the wallet; resolves how many have one."
        run={() => syncProfiles(managerId, walletId)}
      />

      <Action
        call="showContactCode"
        note="Uses managerId, walletId and identityId. The contact code this identity shows to be added as a contact, valid for an hour. Its QR code shows below."
        run={() => showContactCode(managerId, walletId, identityId, qrUsername)}
        onSuccess={setShownCode}
      >
        <TextField
          testID="showContactCode-username-input"
          label="username (the identity's DPNS label; empty: resolved on the network)"
          value={qrUsername}
          onChangeText={setQrUsername}
        />
      </Action>
      {shownCode === null ? null : <ShownCode shown={shownCode} />}
      <Action
        call="buildAutoAcceptQr"
        note="The same with the username above, but gives the text of the code alone."
        run={() => buildAutoAcceptQr(managerId, walletId, identityId, qrUsername)}
      />
    </>
  );
}
