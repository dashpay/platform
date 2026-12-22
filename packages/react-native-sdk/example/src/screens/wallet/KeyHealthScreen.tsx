/**
 * Wallet key health (the reference apps' key-health sheet): for each stored
 * key of each identity the wallet holds, whether its private key is usable
 * on this device, and a repair.
 *
 * A key is healthy when the SDK finds its stored private key usable
 * (`probeIdentityKeyRecoverability`: on iOS the Keychain copy the signer
 * reads, checked by Rust as the key's; on Android a decrypt, or the stored
 * key fingerprint while the authentication window is closed). One that
 * is not gets a repair (`repairIdentityKey`: Rust derives the key again from
 * the recovery phrase at the slot its stored row records, and the SDK stores
 * it only when it is that key), as both reference apps offer.
 *
 * testIDs: the flow `walletKeyHealth-check`, the rows
 * `walletKeyHealth-key-<identityId>-<keyId>` and the repair flows
 * `walletKeyHealth-repair-<identityId>-<keyId>`.
 */
import React, { useState } from 'react';
import {
  deriveIdentityKeyAtSlot,
  probeIdentityKeyRecoverability,
  repairIdentityKey,
  walletIdentityKeys,
} from '@dashevo/react-native-sdk';
import type { WalletIdentityKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import {
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Flow, Row, rowsOf, short } from './parts';

/** `healthy`, `unrecoverable`, or what a check or repair said. */
type Health = string;

/** The stored key type as a number, or `undefined` when the row's text is not one. */
function keyTypeOf(key: WalletIdentityKey): number | undefined {
  return /^\d+$/.test(key.keyType) ? Number(key.keyType) : undefined;
}

export function KeyHealthScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [keys, setKeys] = useState<WalletIdentityKey[]>([]);
  const [health, setHealth] = useState<Record<string, Health>>({});
  const [identityIndex, setIdentityIndex] = useState('0');
  const [keyId, setKeyId] = useState('0');
  const [keyType, setKeyType] = useState('');
  const [publicKeyData, setPublicKeyData] = useState('');
  const [identityId, setIdentityId] = useState(session.identityId);

  const name = (key: WalletIdentityKey) => `${key.identityId}-${key.keyId}`;

  const check = async (key: WalletIdentityKey): Promise<Health> => {
    try {
      return (await probeIdentityKeyRecoverability(
        managerId,
        key.publicKeyData,
        keyTypeOf(key),
      ))
        ? 'healthy'
        : 'unrecoverable';
    } catch (error) {
      return `error: ${error instanceof Error ? error.message : String(error)}`;
    }
  };

  return (
    <>
      <Section title="Wallet">
        <TextField
          testID="walletKeyHealth-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
      </Section>

      <Action
        call="walletIdentityKeys"
        note="The stored keys of every identity of the wallet. Then check them all."
        run={() => walletIdentityKeys(managerId, walletId)}
        onSuccess={value => {
          setKeys(rowsOf<WalletIdentityKey>(value));
          setHealth({});
        }}
      >
        <Flow
          name="walletKeyHealth-check"
          title="Check every key"
          run={async () => {
            const next: Record<string, Health> = {};
            for (const key of keys) {
              next[name(key)] = await check(key);
            }
            setHealth(next);
            return next;
          }}
        />
        {keys.map(key => (
          <React.Fragment key={name(key)}>
            <Row
              testID={`walletKeyHealth-key-${name(key)}`}
              title={`${short(key.identityId, 6)} key ${key.keyId}`}
              detail={`purpose ${key.purpose}, level ${
                key.securityLevel
              }, type ${key.keyType}: ${health[name(key)] ?? 'not checked'}`}
            />
            {health[name(key)] === 'unrecoverable' ? (
              <Flow
                name={`walletKeyHealth-repair-${name(key)}`}
                title="Repair"
                run={async () => {
                  const stored = await repairIdentityKey(
                    managerId,
                    walletId,
                    key.identityId,
                    key.keyId,
                  );
                  setHealth(all => ({
                    ...all,
                    [name(key)]: 'repaired: check again',
                  }));
                  return stored;
                }}
              />
            ) : null}
          </React.Fragment>
        ))}
      </Action>

      <Action
        call="deriveIdentityKeyAtSlot"
        note="Derives one key at its slot and returns its public half."
        run={() =>
          deriveIdentityKeyAtSlot(
            managerId,
            walletId,
            withoutOmitted({
              identityIndex: requiredNumberArg(identityIndex),
              keyId: requiredNumberArg(keyId),
              keyType: numberArg(keyType),
              expectedPublicKeyData: optionalText(publicKeyData),
            }),
          )
        }
      >
        <TextField
          testID="deriveIdentityKeyAtSlot-identityIndex-input"
          label="identityIndex"
          value={identityIndex}
          onChangeText={setIdentityIndex}
        />
        <TextField
          testID="deriveIdentityKeyAtSlot-keyId-input"
          label="keyId"
          value={keyId}
          onChangeText={setKeyId}
        />
      </Action>

      <Action
        call="probeIdentityKeyRecoverability"
        note="Whether a key's stored private key can be recovered: on iOS the Keychain copy, checked by Rust (a locked Keychain rejects); on Android a decrypt, or with the authentication window closed the stored key fingerprint, so true there can still need an authentication to sign."
        run={() =>
          probeIdentityKeyRecoverability(
            managerId,
            publicKeyData,
            numberArg(keyType),
          )
        }
      >
        <TextField
          testID="probeIdentityKeyRecoverability-publicKeyData-input"
          label="publicKeyData (hex)"
          value={publicKeyData}
          onChangeText={setPublicKeyData}
        />
        <TextField
          testID="probeIdentityKeyRecoverability-keyType-input"
          label="keyType (empty: any)"
          value={keyType}
          onChangeText={setKeyType}
        />
      </Action>

      <Action
        call="repairIdentityKey"
        note="Derives the key again and stores its private key."
        run={() =>
          repairIdentityKey(
            managerId,
            walletId,
            identityId,
            requiredNumberArg(keyId),
          )
        }
      >
        <TextField
          testID="repairIdentityKey-identityId-input"
          label="identityId"
          value={identityId}
          onChangeText={setIdentityId}
        />
      </Action>
    </>
  );
}
