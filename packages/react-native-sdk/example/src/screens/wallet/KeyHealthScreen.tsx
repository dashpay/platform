/**
 * Wallet key health (the reference apps' key-health sheet): for each stored
 * key of each identity the wallet holds, whether its private key is usable
 * on this device, and a repair where the SDK has one.
 *
 * The SDKs split this differently, so the check is app logic here, as in
 * both apps:
 * - iOS: a key is healthy when the wallet derives it again at its slot
 *   (`deriveIdentityKeyAtSlot` with the stored public key data, which Rust
 *   refuses on a mismatch). The Swift SDK has no repair call (SwiftExampleApp
 *   repairs in its own code by writing the Keychain and its stored rows,
 *   which this module never does), so there is no repair on iOS.
 * - Android: a key is healthy when its stored private key opens
 *   (`probeIdentityKeyRecoverability`); one that does not gets a repair
 *   (`repairIdentityKey`), as KotlinExampleApp offers.
 *
 * testIDs: the flow `walletKeyHealth-check`, the rows
 * `walletKeyHealth-key-<identityId>-<keyId>` and the repair flows
 * `walletKeyHealth-repair-<identityId>-<keyId>`.
 */
import React, { useState } from 'react';
import { Platform } from 'react-native';
import {
  deriveIdentityKeyAtSlot,
  probeIdentityKeyRecoverability,
  repairIdentityKey,
  walletIdentityKeys,
} from '@dashevo/react-native-sdk';
import type { StoredIdentityKey } from '@dashevo/react-native-sdk';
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
function keyTypeOf(key: StoredIdentityKey): number | undefined {
  return /^\d+$/.test(key.keyType) ? Number(key.keyType) : undefined;
}

export function KeyHealthScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [keys, setKeys] = useState<StoredIdentityKey[]>([]);
  const [health, setHealth] = useState<Record<string, Health>>({});
  const [identityIndex, setIdentityIndex] = useState('0');
  const [keyId, setKeyId] = useState('0');
  const [keyType, setKeyType] = useState('');
  const [publicKeyData, setPublicKeyData] = useState('');
  const [identityId, setIdentityId] = useState(session.identityId);

  const name = (key: StoredIdentityKey) => `${key.identityId}-${key.keyId}`;

  const check = async (key: StoredIdentityKey): Promise<Health> => {
    try {
      if (Platform.OS === 'ios') {
        await deriveIdentityKeyAtSlot(
          managerId,
          walletId,
          withoutOmitted({
            identityIndex: key.identityIndex,
            keyId: key.keyId,
            keyType: keyTypeOf(key),
            expectedPublicKeyData: key.publicKeyData,
          }),
        );
        return 'healthy';
      }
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
          setKeys(rowsOf<StoredIdentityKey>(value));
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
            {Platform.OS === 'android' &&
            health[name(key)] === 'unrecoverable' ? (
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
        note="iOS: derives one key at its slot and returns its public half. Android rejects."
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
        note="Android: whether a key's stored private key opens. iOS rejects."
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
        note="Android: derives the key again and stores its private key. iOS rejects."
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
