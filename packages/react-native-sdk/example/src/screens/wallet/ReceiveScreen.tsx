/**
 * Receive Core Dash (the Core tab of the reference apps' receive sheet): the
 * next unused external address of the BIP44 account, read from the stored
 * rows, with its QR code, and the testnet faucet.
 *
 * The next address is app logic (`nextReceiveAddress`), as in both apps
 * (`ReceiveAddressView.nextCoreReceiveAddress`, `ReceiveAddressSheet`): the
 * SDKs' `ManagedCoreWallet.nextReceiveAddress` is not what they use here,
 * as it advances the receive pool on each call (SwiftExampleApp calls it at
 * most once per withdrawal sheet for that reason), so reading it on every
 * visit would hand out a new address each time. Stored rows can lag the
 * wallet: with no unused row the screen says to sync, as the apps do. The
 * faucet: on iOS
 * the Swift SDK's `TestnetFaucet` (`requestTestnetFaucet`); the Kotlin SDK
 * has none (KotlinExampleApp has its own client), so on Android the screen
 * opens the faucet's web page, the fallback both apps use when a request
 * fails.
 *
 * testIDs: the flow `walletReceive-load`, `walletReceive-address`,
 * `walletReceive-path`, `walletReceive-qr`, `walletReceive-openFaucet-button`.
 */
import React, { useState } from 'react';
import { Linking, Platform } from 'react-native';
import {
  requestTestnetFaucet,
  walletCoreAddresses,
  walletTxos,
} from '@dashevo/react-native-sdk';
import type { StoredCoreAddress } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { numberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Flow, Line } from './parts';
import { QrCode } from './QrCode';
import { nextReceiveAddress } from './walletLogic';

/** The testnet faucet's web page (`TestnetFaucet.webURL` in the Swift SDK). */
const FAUCET_PAGE = 'https://faucet.thepasta.org/';

export function ReceiveScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [accountIndex, setAccountIndex] = useState('');
  const [next, setNext] = useState<StoredCoreAddress | null>(null);
  const [faucetAddress, setFaucetAddress] = useState<string | null>(null);
  const address = next?.address ?? '';

  return (
    <>
      <Section
        title="Core address"
        note="The lowest external address of the BIP44 account that is unused and never received an output."
      >
        <TextField
          testID="walletReceive-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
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
            setNext(found);
            return found?.address ?? null;
          }}
        />
        <Line
          testID="walletReceive-address"
          label="address"
          value={
            address === ''
              ? 'none yet: sync the wallet to extend the pool'
              : address
          }
        />
        <Line
          testID="walletReceive-path"
          label="derivation path"
          value={next?.derivationPath ?? ''}
        />
        {address === '' ? null : (
          <QrCode testID="walletReceive-qr" text={`dash:${address}`} />
        )}
      </Section>

      <Action
        call="requestTestnetFaucet"
        note="iOS: asks the testnet faucet for test Dash (solves its captcha on the device). Android rejects: use the web page below."
        run={() => requestTestnetFaucet(faucetAddress ?? address)}
      >
        <TextField
          testID="requestTestnetFaucet-address-input"
          label="address"
          value={faucetAddress ?? address}
          onChangeText={setFaucetAddress}
        />
      </Action>

      {Platform.OS === 'android' ? (
        <Section
          title="Testnet faucet (web)"
          note="Copy the address above, then paste it on the faucet's page."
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
  );
}
