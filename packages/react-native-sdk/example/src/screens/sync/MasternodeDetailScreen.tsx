/**
 * One masternode, as SwiftExampleApp's masternode detail shows it: its
 * fields, the withdrawal keys the wallet holds for it, the masternodes that
 * vote with its voting key, and the claim (withdrawal) of its Platform
 * credits. iOS only: on Android every call here rejects.
 *
 * Opened from the masternode list with the masternode as JSON
 * (`params.masternode`); every field stays editable without it.
 */
import React, { useState } from 'react';
import {
  isDashSdkError,
  masternodeProTxHashes,
  masternodeWithdraw,
  masternodeWithdrawalKeys,
} from '@dashevo/react-native-sdk';
import type {
  Masternode,
  MasternodeWithdrawalKeys,
  MasternodeWithdrawalSigningKey,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { numberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { masternodeStatus, masternodeTitle } from './MasternodesScreen';
import { reversedHex, StatusRow } from './syncShared';

const SIGNING_KEYS = ['transfer', 'owner'] as const;

/** The masternode a row passed, or `null` when there is none or it does not parse. */
export function masternodeOf(json: string | undefined): Masternode | null {
  if (json === undefined) {
    return null;
  }
  try {
    return JSON.parse(json) as Masternode;
  } catch {
    return null;
  }
}

/**
 * The key a claim signs with, as the Swift SDK's `preferredSigningKey`
 * picks it: the payout address key when the wallet holds it (any
 * destination), else the owner key.
 */
export function preferredSigningKey(keys: MasternodeWithdrawalKeys): MasternodeWithdrawalSigningKey | null {
  if (keys.transferKeyInWallet) {
    return 'transfer';
  }
  return keys.ownerKeyIndex === null ? null : 'owner';
}

export function MasternodeDetailScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const node = masternodeOf(params.masternode);
  const [proTxHash, setProTxHash] = useState(node?.proTxHash ?? '');
  const [hint, setHint] = useState('');
  const [votingKeyId, setVotingKeyId] = useState(node?.votingKeyHash ?? '');
  const [keys, setKeys] = useState<MasternodeWithdrawalKeys | null>(null);
  const [voters, setVoters] = useState<string[] | null>(null);
  const [amount, setAmount] = useState('');
  const [signingKey, setSigningKey] = useState<MasternodeWithdrawalSigningKey>('transfer');
  const [destination, setDestination] = useState('');
  const [unconfirmed, setUnconfirmed] = useState(false);

  const showKeys = (found: MasternodeWithdrawalKeys) => {
    setKeys(found);
    setDestination(found.payoutAddress ?? '');
    const preferred = preferredSigningKey(found);
    if (preferred !== null) {
      setSigningKey(preferred);
    }
  };

  return (
    <>
      <Section title={node === null ? 'Masternode' : masternodeTitle(node)} testID="masternodeDetail-fields">
        {node === null ? null : (
          <>
            <StatusRow testID="masternodeDetail-status" label="Status" value={`${masternodeStatus(node.status)}${node.revoked ? ', revoked' : ''}`} />
            <StatusRow testID="masternodeDetail-displayHash" label="proTxHash" value={reversedHex(node.proTxHash)} />
            <StatusRow testID="masternodeDetail-registration" label="Registered at" value={node.hasRegistration ? String(node.registrationHeight) : '-'} />
            <StatusRow testID="masternodeDetail-service" label="Service" value={node.serviceAddress ?? '-'} />
            <StatusRow testID="masternodeDetail-platformPort" label="Platform port" value={node.platformHTTPPort === null ? '-' : String(node.platformHTTPPort)} />
            <StatusRow testID="masternodeDetail-owner" label="Owner address" value={node.ownerAddress ?? '-'} />
            <StatusRow testID="masternodeDetail-voting" label="Voting address" value={node.votingAddress ?? '-'} />
            <StatusRow testID="masternodeDetail-payout" label="Payout address" value={node.payoutAddress ?? '-'} />
            <StatusRow
              testID="masternodeDetail-operator"
              label="Operator key"
              value={node.operatorInWallet ? `in wallet (type ${node.operatorAccountType}, index ${node.operatorKeyIndex})` : 'not in wallet'}
            />
            <StatusRow
              testID="masternodeDetail-platformKey"
              label="Platform node key"
              value={
                !node.platformOwnershipChecked
                  ? 'not checked'
                  : node.platformInWallet
                    ? `in wallet (type ${node.platformAccountType}, index ${node.platformKeyIndex})`
                    : 'not in wallet'
              }
            />
          </>
        )}
        <StatusRow
          testID="masternodeDetail-identityId"
          label="Identity id"
          value={proTxHash === '' ? '-' : reversedHex(proTxHash)}
        />
      </Section>

      <Section
        title="Masternode"
        note="proTxHash in its stored (wire) order, as the list gives it. The masternode's identity id is the reverse; its claimable balance is that identity's balance."
      >
        <TextField
          testID="masternodeDetail-proTxHash-input"
          label="proTxHash (wire order)"
          value={proTxHash}
          onChangeText={setProTxHash}
        />
        <TextField
          testID="masternodeDetail-ownerKeyIndexHint-input"
          label="ownerKeyIndexHint (optional)"
          value={hint}
          onChangeText={setHint}
        />
      </Section>

      <Action
        call="masternodeWithdrawalKeys"
        note="Uses managerId, walletId, proTxHash and ownerKeyIndexHint. Local: no network, no seed."
        run={() => masternodeWithdrawalKeys(managerId, walletId, proTxHash, numberArg(hint))}
        onSuccess={showKeys}
      />
      {keys === null ? null : (
        <Section title="Withdrawal keys" testID="masternodeDetail-keys">
          <StatusRow testID="masternodeDetail-keys-owner" label="Owner key" value={keys.ownerKeyIndex === null ? 'not in wallet' : `index ${keys.ownerKeyIndex}`} />
          <StatusRow testID="masternodeDetail-keys-transfer" label="Payout key" value={keys.transferKeyInWallet ? 'in wallet' : 'not in wallet'} />
          <StatusRow testID="masternodeDetail-keys-payout" label="Payout address" value={keys.payoutAddress ?? '-'} />
        </Section>
      )}

      <Action
        call="masternodeProTxHashes"
        note="Uses managerId. The masternodes on the current list that vote with this voting key; empty also while the list is not synced."
        run={() => masternodeProTxHashes(managerId, votingKeyId)}
        onSuccess={setVoters}
      >
        <TextField
          testID="masternodeProTxHashes-votingKeyId-input"
          label="votingKeyId (20 bytes, hex)"
          value={votingKeyId}
          onChangeText={setVotingKeyId}
        />
      </Action>
      {voters === null ? null : (
        <Section title="Voting with this key" testID="masternodeDetail-voters">
          {voters.map((hash, index) => (
            <StatusRow key={hash} testID={`masternodeDetail-voter-${index}`} label={`#${index + 1}`} value={reversedHex(hash)} />
          ))}
        </Section>
      )}

      <Action
        call="masternodeWithdraw"
        note="Uses managerId, walletId, proTxHash and ownerKeyIndexHint. Pays: the destination is sent only with the transfer key, as SwiftExampleApp does."
        run={() =>
          masternodeWithdraw(managerId, walletId, proTxHash, {
            amount,
            signingKey,
            ...(signingKey === 'transfer' && destination !== ''
              ? { destinationAddress: destination }
              : {}),
            ...(hint === '' ? {} : { ownerKeyIndexHint: numberArg(hint) }),
          }).catch((error: unknown) => {
            if (isDashSdkError(error) && error.delivery === 'maybeSent') {
              setUnconfirmed(true);
            }
            throw error;
          })
        }
        onSuccess={() => setUnconfirmed(false)}
      >
        <TextField
          testID="masternodeWithdraw-amount-input"
          label="amount (credits, a decimal string)"
          value={amount}
          onChangeText={setAmount}
        />
        <ChoiceField
          testID="masternodeWithdraw-signingKey"
          label="signingKey"
          options={SIGNING_KEYS}
          value={signingKey}
          onChange={setSigningKey}
        />
        <TextField
          testID="masternodeWithdraw-destinationAddress-input"
          label="destinationAddress (transfer key only; empty: the payout address)"
          value={destination}
          onChangeText={setDestination}
        />
      </Action>
      {unconfirmed ? (
        <Section
          title="Withdrawal not confirmed"
          testID="masternodeDetail-unconfirmed"
          note="The last withdrawal may have reached the network and may have gone through. Read the identity's balance again before withdrawing again."
        />
      ) : null}
    </>
  );
}
