/**
 * Derive one identity key at a slot and store its private key, for a key to
 * add: the classical DashPay pair of a registration, or a key of an identity
 * update. The derived key is kept as a key to add (its public key, with the
 * purpose, security level and bounds of the fields), which the create and
 * update screens take in. Opened from them with the slot filled in, and
 * with their `managerId` and `walletId` (each missing one is the session's):
 * a derived key is kept with the manager and wallet that derived it, and a
 * screen takes in only the keys of its own.
 */
import React, { useState } from 'react';
import { deriveAndStoreIdentityKey } from '@dashevo/react-native-sdk';
import type {
  ContractBounds,
  DeriveIdentityKeyArgs,
  DerivedIdentityKey,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, ChoiceField, TextField } from '../../components/fields';
import { optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { keyTypeName, purposeName, securityLevelName, shortId } from './format';
import { RowList } from './rows';
import { identitiesStore, useIdentitiesState } from './state';

const BOUNDS = ['none', 'singleContract', 'singleContractDocumentType', 'contractGroup'] as const;
type BoundsKind = (typeof BOUNDS)[number];

function boundsOf(kind: BoundsKind, id: string, documentTypeName: string): ContractBounds | null {
  switch (kind) {
    case 'singleContract':
      return { kind, id };
    case 'singleContractDocumentType':
      return { kind, id, documentTypeName };
    case 'contractGroup':
      return { kind, id };
    default:
      return null;
  }
}

export function KeyDeriveScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const { stagedKeys } = useIdentitiesState();
  const [identityIndex, setIdentityIndex] = useState(params.identityIndex ?? '');
  const [keyId, setKeyId] = useState(params.keyId ?? '');
  const [keyType, setKeyType] = useState(params.keyType ?? '0');
  const [purpose, setPurpose] = useState(params.purpose ?? '0');
  const [securityLevel, setSecurityLevel] = useState(params.securityLevel ?? '2');
  const [identityId, setIdentityId] = useState(params.identityId ?? '');
  const [boundsKind, setBoundsKind] = useState<BoundsKind>(
    (BOUNDS as readonly string[]).includes(params.boundsKind ?? '')
      ? (params.boundsKind as BoundsKind)
      : 'none',
  );
  const [boundsId, setBoundsId] = useState(params.boundsId ?? '');
  const [documentTypeName, setDocumentTypeName] = useState(params.documentTypeName ?? '');

  return (
    <>
      <Action
        call="deriveAndStoreIdentityKey"
        note={`Uses manager ${managerId} and wallet ${walletId}, those of the screen that opened this one. The private key is stored by the SDK and never reaches JavaScript; the key is kept below as a key to add, with that manager and wallet.`}
        run={() =>
          deriveAndStoreIdentityKey(
            managerId,
            walletId,
            withoutOmitted<DeriveIdentityKeyArgs>({
              identityIndex: requiredNumberArg(identityIndex),
              keyId: requiredNumberArg(keyId),
              keyType: requiredNumberArg(keyType),
              purpose: requiredNumberArg(purpose),
              securityLevel: requiredNumberArg(securityLevel),
              identityId: optionalText(identityId),
            }),
          )
        }
        onSuccess={(derived: DerivedIdentityKey | null) => {
          if (derived === null || typeof derived?.publicKey !== 'string') {
            return;
          }
          identitiesStore.stageKey({
            managerId,
            walletId,
            key: {
              keyId: Number(keyId),
              keyType: Number(keyType),
              purpose: Number(purpose),
              securityLevel: Number(securityLevel),
              publicKey: derived.publicKey,
              readOnly: false,
              contractBounds: boundsOf(boundsKind, boundsId, documentTypeName),
              totalBudget: null,
              expiresAt: null,
            },
          });
        }}
      >
        <TextField
          testID="deriveAndStoreIdentityKey-identityIndex-input"
          label="identityIndex"
          value={identityIndex}
          onChangeText={setIdentityIndex}
        />
        <TextField
          testID="deriveAndStoreIdentityKey-keyId-input"
          label="keyId"
          value={keyId}
          onChangeText={setKeyId}
        />
        <TextField
          testID="deriveAndStoreIdentityKey-keyType-input"
          label={`keyType (${keyTypeName(keyType)})`}
          value={keyType}
          onChangeText={setKeyType}
        />
        <TextField
          testID="deriveAndStoreIdentityKey-purpose-input"
          label={`purpose (${purposeName(purpose)})`}
          value={purpose}
          onChangeText={setPurpose}
        />
        <TextField
          testID="deriveAndStoreIdentityKey-securityLevel-input"
          label={`securityLevel (${securityLevelName(securityLevel)})`}
          value={securityLevel}
          onChangeText={setSecurityLevel}
        />
        <TextField
          testID="deriveAndStoreIdentityKey-identityId-input"
          label="identityId (empty for a registration)"
          value={identityId}
          onChangeText={setIdentityId}
        />
        <ChoiceField
          testID="deriveAndStoreIdentityKey-bounds"
          label="contract bounds of the key to add"
          options={BOUNDS}
          value={boundsKind}
          onChange={setBoundsKind}
        />
        <TextField
          testID="deriveAndStoreIdentityKey-boundsId-input"
          label="bounds id (contract or group, hex)"
          value={boundsId}
          onChangeText={setBoundsId}
        />
        <TextField
          testID="deriveAndStoreIdentityKey-documentTypeName-input"
          label="bounds document type"
          value={documentTypeName}
          onChangeText={setDocumentTypeName}
        />
      </Action>

      <RowList
        list="stagedKeys"
        title="Keys to add"
        empty="No key derived yet."
        rows={stagedKeys.map(({ key, ...under }) => ({
          title: `key ${key.keyId}: ${keyTypeName(key.keyType)}, ${purposeName(key.purpose)}, ${securityLevelName(key.securityLevel)}`,
          detail: `${shortId(key.publicKey)} · manager ${under.managerId} · wallet ${shortId(under.walletId)}`,
        }))}
      />
      <Button
        testID="stagedKeys-clear-button"
        title="Clear the keys to add"
        onPress={identitiesStore.clearStagedKeys}
      />
    </>
  );
}
