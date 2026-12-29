/**
 * Receive Dash (the reference apps' receive sheet), one tab per kind of
 * address, each with its QR code, and the testnet faucet:
 *
 * - Core: the next unused external address of the BIP44 account, read from
 *   the stored rows.
 * - Platform: the next unused stored Platform address.
 * - Shielded: the default address of the wallet's shielded account 0, which
 *   the SDK gives as bytes and writes as text for the manager's network.
 *
 * The next address is app logic (`nextReceiveAddress`,
 * `nextPlatformReceiveAddress`), as in both apps (`ReceiveAddressView`,
 * `ReceiveAddressSheet`): the SDKs' `ManagedCoreWallet.nextReceiveAddress`
 * is not what they use here, as it advances the receive pool on each call,
 * so reading it on every visit would hand out a new address each time.
 * Stored rows can lag the wallet: with no unused row the screen says to
 * sync, as the apps do. The faucet: each SDK's `TestnetFaucet`
 * (`requestTestnetFaucet`); on Android the screen also opens the faucet's
 * web page, the fallback both apps use when a request fails.
 *
 * An address read for one manager and wallet is not shown for another.
 *
 * testIDs: `walletReceive-tab-<core|platform|shielded>`. Core: the flow
 * `walletReceive-load`, `walletReceive-address`, `walletReceive-path`,
 * `walletReceive-qr`. The other two: the flow `walletReceive-<tab>-load`,
 * `walletReceive-<tab>-address`, `walletReceive-<tab>-qr`, and
 * `walletReceive-platform-path`. `walletReceive-openFaucet-button`.
 */
import React, { useState } from 'react';
import { Linking, Platform } from 'react-native';
import {
  paymentAddressString,
  platformAddresses,
  requestTestnetFaucet,
  shieldedDefaultAddress,
  walletCoreAddresses,
  walletTxos,
} from '@dashevo/react-native-sdk';
import type {
  PlatformAddressRow,
  StoredCoreAddress,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { numberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { Flow, Line, rowsOf } from './parts';
import { QrCode } from './QrCode';
import { nextPlatformReceiveAddress, nextReceiveAddress } from './walletLogic';

/** The testnet faucet's web page (`TestnetFaucet.webURL` in the Swift SDK). */
const FAUCET_PAGE = 'https://faucet.thepasta.org/';

const TABS = ['core', 'platform', 'shielded'] as const;

export function ReceiveScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId, managerNetworks } = session;
  const [tab, setTab] = useState<(typeof TABS)[number]>('core');
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [accountIndex, setAccountIndex] = useState('');
  const scope = `${managerId}\n${walletId}`;
  const [core, setCore] = useScoped<StoredCoreAddress>(scope);
  const [platform, setPlatform] = useScoped<PlatformAddressRow>(scope);
  const [shielded, setShielded] = useScoped<string>(scope);
  const [faucetAddress, setFaucetAddress] = useState<string | null>(null);
  const coreAddress = core?.address ?? '';
  // A devnet address looks like a testnet one, so the faucet would pay it, on
  // testnet. A manager not opened here keeps the faucet: its network is not known.
  const offersFaucet = (managerNetworks[managerId] ?? 'testnet') === 'testnet';

  return (
    <>
      <Section title="Receive">
        <ChoiceField
          testID="walletReceive-tab"
          label="address"
          options={TABS}
          value={tab}
          onChange={setTab}
        />
        <TextField
          testID="walletReceive-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
      </Section>

      {tab === 'core' ? (
        <Section
          title="Core address"
          note="The lowest external address of the BIP44 account that is unused and never received an output."
        >
          <TextField
            testID="walletReceive-accountIndex-input"
            label="BIP44 account (empty: the lowest)"
            value={accountIndex}
            onChangeText={setAccountIndex}
          />
          <Flow
            name="walletReceive-load"
            title="Find next address"
            run={async () => {
              const [addresses, txos] = await Promise.all([
                walletCoreAddresses(managerId, walletId),
                walletTxos(managerId, walletId),
              ]);
              const found =
                nextReceiveAddress(addresses, txos, numberArg(accountIndex)) ??
                null;
              setCore(found);
              return found?.address ?? null;
            }}
          />
          <Line
            testID="walletReceive-address"
            label="address"
            value={
              coreAddress === ''
                ? 'none yet: sync the wallet to extend the pool'
                : coreAddress
            }
          />
          <Line
            testID="walletReceive-path"
            label="derivation path"
            value={core?.derivationPath ?? ''}
          />
          {coreAddress === '' ? null : (
            <QrCode testID="walletReceive-qr" text={`dash:${coreAddress}`} />
          )}
        </Section>
      ) : null}

      {tab === 'platform' ? (
        <Section
          title="Platform address"
          note="The lowest stored Platform address that is unused. From protocol version 16 Platform credits only post-quantum addresses: take one on Wallets > Platform addresses > Post-quantum addresses there."
        >
          <Flow
            name="walletReceive-platform-load"
            title="Find next address"
            run={async () => {
              const found =
                nextPlatformReceiveAddress(
                  rowsOf<PlatformAddressRow>(
                    await platformAddresses(managerId, walletId),
                  ),
                ) ?? null;
              setPlatform(found);
              return found?.address ?? null;
            }}
          />
          <Line
            testID="walletReceive-platform-address"
            label="address"
            value={
              platform?.address ?? 'none yet: no unused Platform address stored'
            }
          />
          <Line
            testID="walletReceive-platform-path"
            label="derivation path"
            value={platform?.derivationPath ?? ''}
          />
          {platform === null ? null : (
            <QrCode
              testID="walletReceive-platform-qr"
              text={platform.address}
            />
          )}
        </Section>
      ) : null}

      {tab === 'shielded' ? (
        <Section
          title="Shielded address"
          note="The default address of the wallet's shielded account 0; bind the account first (Wallets > Shielded > Shielded pool)."
        >
          <Flow
            name="walletReceive-shielded-load"
            title="Read the address"
            run={async () => {
              const network = managerNetworks[managerId];
              if (network === undefined) {
                throw new Error(
                  "the manager's network is not known: open the manager in this app first",
                );
              }
              const bytes = await shieldedDefaultAddress(
                managerId,
                walletId,
                0,
              );
              const found =
                typeof bytes === 'string'
                  ? await paymentAddressString('shielded', bytes, network)
                  : null;
              setShielded(found);
              return found;
            }}
          />
          <Line
            testID="walletReceive-shielded-address"
            label="address"
            value={shielded ?? 'none yet: bind the shielded account first'}
          />
          {shielded === null ? null : (
            <QrCode testID="walletReceive-shielded-qr" text={shielded} />
          )}
        </Section>
      ) : null}

      {offersFaucet ? (
        <>
          <Action
            call="requestTestnetFaucet"
            note="Asks the testnet faucet for test Dash on a Core address (solves its captcha on the device)."
            run={() => requestTestnetFaucet(faucetAddress ?? coreAddress)}
          >
            <TextField
              testID="requestTestnetFaucet-address-input"
              label="address"
              value={faucetAddress ?? coreAddress}
              onChangeText={setFaucetAddress}
            />
          </Action>

          {Platform.OS === 'android' ? (
            <Section
              title="Testnet faucet (web)"
              note="Copy the Core address above, then paste it on the faucet's page."
            >
              <Button
                testID="walletReceive-openFaucet-button"
                title="Open faucet page"
                onPress={() => {
                  Linking.openURL(FAUCET_PAGE).catch(() => undefined);
                }}
              />
            </Section>
          ) : null}
        </>
      ) : (
        <Section
          title="Testnet faucet"
          testID="walletReceive-noFaucet"
          note="The faucet sends testnet coins only, and this manager is not on testnet."
        />
      )}
    </>
  );
}
