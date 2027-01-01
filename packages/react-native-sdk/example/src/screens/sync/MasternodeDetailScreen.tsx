/**
 * One masternode, as SwiftExampleApp's masternode detail shows it: its
 * fields, the withdrawal keys the wallet holds for it, the masternodes that
 * vote with its voting key, its claimable balance (the credits of its
 * Platform identity), and the claim (withdrawal) of them.
 *
 * Opened from the masternode list with the masternode as JSON
 * (`params.masternode`); every field stays editable without it.
 *
 * The claim's signing key starts as the one the SDK prefers in the last
 * `masternodeWithdrawalKeys` result, and its destination starts empty (the
 * SDK then pays the registered payout address, which the keys only show).
 * Changing `managerId`, `walletId`, `proTxHash` or `ownerKeyIndexHint`
 * drops the loaded keys, the chosen key and the typed destination, and a
 * keys lookup still in flight for the earlier values is dropped when it
 * ends: a claim never carries what was loaded or typed for another
 * masternode.
 *
 * The voters shown are those of the latest voting-key lookup for the current
 * `managerId` and voting key: a new lookup, or a change of either, drops them,
 * and an earlier lookup that ends later never shows its voters.
 */
import React, { useRef, useState } from 'react';
import {
  getIdentityBalance,
  isDashSdkError,
  masternodeProTxHashes,
  masternodeWithdraw,
  masternodeWithdrawWithWaitResult,
  masternodeWithdrawalKeys,
} from '@dashevo/react-native-sdk';
import type {
  Masternode,
  MasternodeWithdrawArgs,
  MasternodeWithdrawalKeys,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { platformRefusalNote } from '../../format';
import { numberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { base58OfHex } from '../identities/format';
import { creditsAsDash } from '../names/Rows';
import { Flow } from '../wallet/parts';
import { masternodeStatus, masternodeTitle } from './MasternodesScreen';
import { reversedHex, StatusRow } from './syncShared';

/** `omitted` sends no key, which the native module refuses: load the keys or pick one. */
const SIGNING_KEYS = ['omitted', 'transfer', 'owner'] as const;
type SigningKeyChoice = (typeof SIGNING_KEYS)[number];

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

export function MasternodeDetailScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const node = masternodeOf(params.masternode);
  const [proTxHash, setProTxHash] = useState(node?.proTxHash ?? '');
  const [hint, setHint] = useState('');
  const [votingKeyId, setVotingKeyId] = useState(node?.votingKeyHash ?? '');
  const [keys, setKeys] = useState<MasternodeWithdrawalKeys | null>(null);
  const [voters, setVoters] = useState<string[] | null>(null);
  const [amount, setAmount] = useState('');
  const [signingKey, setSigningKey] = useState<SigningKeyChoice>('omitted');
  const [destination, setDestination] = useState('');
  const [unconfirmed, setUnconfirmed] = useState(false);
  // `platformRefusalNote` of the last not-confirmed withdrawal: shown instead
  // of "may have gone through" when the package marked it as Platform's
  // refusal. The warning is held the same way either way.
  const [unconfirmedRefusal, setUnconfirmedRefusal] = useState<string | null>(null);
  // Counts the not-confirmed withdrawals, so a balance read ends the warning
  // only of one that came before the read began.
  const unconfirmedCount = useRef(0);
  const [claimable, setClaimable] = useScoped<string>(
    `${managerId}\n${proTxHash}`,
  );

  // What the keys, the key choice and the destination were loaded or typed
  // for; `generation` counts the changes and clears the keys lookup.
  const selection = [managerId, walletId, proTxHash, hint].join('\n');
  const [selectedFor, setSelectedFor] = useState(selection);
  const [generation, setGeneration] = useState(0);
  // The selection as of the last render, read when a withdrawal settles.
  const currentSelection = useRef(selection);
  currentSelection.current = selection;
  if (selectedFor !== selection) {
    setSelectedFor(selection);
    // A maybe-sent warning belongs to the masternode it was raised for.
    setUnconfirmed(false);
    setGeneration(count => count + 1);
    setKeys(null);
    setSigningKey('omitted');
    setDestination('');
  }

  // What the voters were looked up for; `lookupGeneration` counts the changes
  // and clears the voting-key lookup.
  const lookupFor = [managerId, votingKeyId].join('\n');
  const [votersFor, setVotersFor] = useState(lookupFor);
  const [lookupGeneration, setLookupGeneration] = useState(0);
  // The manager and key as of the last render, read when a lookup ends.
  const currentLookupFor = useRef(lookupFor);
  currentLookupFor.current = lookupFor;
  // Counts lookups and selection changes: only a lookup started after the
  // latest of both shows its voters, so restoring an earlier key brings none
  // back.
  const lookups = useRef(0);
  if (votersFor !== lookupFor) {
    lookups.current += 1;
    setVotersFor(lookupFor);
    setLookupGeneration(count => count + 1);
    setVoters(null);
  }

  const showKeys = (found: MasternodeWithdrawalKeys) => {
    setKeys(found);
    setSigningKey(found.preferredSigningKey ?? 'omitted');
  };

  /**
   * Sends the withdrawal the fields describe with `send` (the plain form or
   * its `...WithWaitResult` twin) and, for the masternode still selected,
   * warns when the answer was `maybeSent`. A withdrawal that succeeds ends
   * the warning only of a withdrawal that was not confirmed before it began.
   */
  const withdraw = <T,>(send: (args: MasternodeWithdrawArgs) => Promise<T>): Promise<T> => {
    const sentFor = selection;
    const seen = unconfirmedCount.current;
    return send({
      amount,
      ...(signingKey === 'omitted' ? {} : { signingKey }),
      ...(signingKey === 'transfer' && destination !== ''
        ? { destinationAddress: destination }
        : {}),
      ...(hint === '' ? {} : { ownerKeyIndexHint: numberArg(hint) }),
      // Without a key the native module refuses the call (`bridge`),
      // which is what this app is meant to show.
    } as MasternodeWithdrawArgs).then(
      value => {
        // Not for another masternode, and not for a withdrawal that was not
        // confirmed after this one began: its warning is still true.
        if (currentSelection.current === sentFor && unconfirmedCount.current === seen) {
          setUnconfirmed(false);
        }
        return value;
      },
      (error: unknown) => {
        // Only for the masternode still selected: a warning raised for
        // another one would describe the wrong withdrawal.
        if (
          isDashSdkError(error) &&
          error.delivery === 'maybeSent' &&
          currentSelection.current === sentFor
        ) {
          unconfirmedCount.current += 1;
          setUnconfirmedRefusal(platformRefusalNote(error));
          setUnconfirmed(true);
        }
        throw error;
      },
    );
  };

  return (
    <>
      <Section
        title={node === null ? 'Masternode' : masternodeTitle(node)}
        testID="masternodeDetail-fields"
      >
        {node === null ? null : (
          <>
            <StatusRow
              testID="masternodeDetail-status"
              label="Status"
              value={`${masternodeStatus(node.status)}${
                node.revoked ? ', revoked' : ''
              }`}
            />
            <StatusRow
              testID="masternodeDetail-displayHash"
              label="proTxHash"
              value={reversedHex(node.proTxHash)}
            />
            <StatusRow
              testID="masternodeDetail-registration"
              label="Registered at"
              value={
                node.hasRegistration ? String(node.registrationHeight) : '-'
              }
            />
            <StatusRow
              testID="masternodeDetail-service"
              label="Service"
              value={node.serviceAddress ?? '-'}
            />
            <StatusRow
              testID="masternodeDetail-platformPort"
              label="Platform port"
              value={
                node.platformHTTPPort === null
                  ? '-'
                  : String(node.platformHTTPPort)
              }
            />
            <StatusRow
              testID="masternodeDetail-owner"
              label="Owner address"
              value={node.ownerAddress ?? '-'}
            />
            <StatusRow
              testID="masternodeDetail-voting"
              label="Voting address"
              value={node.votingAddress ?? '-'}
            />
            <StatusRow
              testID="masternodeDetail-payout"
              label="Payout address"
              value={node.payoutAddress ?? '-'}
            />
            <StatusRow
              testID="masternodeDetail-operator"
              label="Operator key"
              value={
                node.operatorInWallet
                  ? `in wallet (type ${node.operatorAccountType}, index ${node.operatorKeyIndex})`
                  : 'not in wallet'
              }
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
        note="Uses managerId, walletId, proTxHash and ownerKeyIndexHint. Local: no network, no seed. Sets the claim's signingKey to the one the SDK prefers."
        run={() =>
          masternodeWithdrawalKeys(
            managerId,
            walletId,
            proTxHash,
            numberArg(hint),
          )
        }
        onSuccess={showKeys}
        clearKey={generation}
      />
      {keys === null ? null : (
        <Section title="Withdrawal keys" testID="masternodeDetail-keys">
          <StatusRow
            testID="masternodeDetail-keys-owner"
            label="Owner key"
            value={
              keys.ownerKeyIndex === null
                ? 'not in wallet'
                : `index ${keys.ownerKeyIndex}`
            }
          />
          <StatusRow
            testID="masternodeDetail-keys-transfer"
            label="Payout key"
            value={keys.transferKeyInWallet ? 'in wallet' : 'not in wallet'}
          />
          <StatusRow
            testID="masternodeDetail-keys-payout"
            label="Payout address"
            value={keys.payoutAddress ?? '-'}
          />
          <StatusRow
            testID="masternodeDetail-keys-canWithdraw"
            label="Can claim"
            value={keys.canWithdraw ? 'yes' : 'no'}
          />
          <StatusRow
            testID="masternodeDetail-keys-destination"
            label="Destination"
            value={
              keys.canChooseDestination ? 'any address' : 'payout address only'
            }
          />
          <StatusRow
            testID="masternodeDetail-keys-preferred"
            label="Signs with"
            value={keys.preferredSigningKey ?? '-'}
          />
        </Section>
      )}

      <Action
        call="masternodeProTxHashes"
        note="Uses managerId. Lists masternodes that vote with this key. The lookup fails if SPV cannot provide a current list."
        run={() => {
          lookups.current += 1;
          const lookup = lookups.current;
          setVoters(null);
          return masternodeProTxHashes(managerId, votingKeyId).then(found => {
            if (
              lookup === lookups.current &&
              lookupFor === currentLookupFor.current
            ) {
              setVoters(found);
            }
            return found;
          });
        }}
        clearKey={lookupGeneration}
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
            <StatusRow
              key={hash}
              testID={`masternodeDetail-voter-${index}`}
              label={`#${index + 1}`}
              value={reversedHex(hash)}
            />
          ))}
        </Section>
      )}

      <Section
        title="Claimable balance"
        note="Uses managerId and proTxHash: the credit balance of the masternode's identity, as Platform proves it. A read made after a withdrawal that was not confirmed ends its warning."
      >
        <StatusRow
          testID="masternodeDetail-claimable"
          label="Claimable"
          value={
            claimable === null
              ? '-'
              : `${claimable} credits (${creditsAsDash(claimable)})`
          }
        />
        <Flow
          name="masternodeDetail-claimable-read"
          title="Read the balance"
          run={async () => {
            const seen = unconfirmed ? unconfirmedCount.current : null;
            setClaimable(null);
            const balance = await getIdentityBalance(
              managerId,
              base58OfHex(reversedHex(proTxHash)),
            );
            if (typeof balance !== 'string') {
              throw new Error('this masternode has no Platform identity yet');
            }
            setClaimable(balance);
            if (seen !== null && seen === unconfirmedCount.current) {
              setUnconfirmed(false);
            }
            return balance;
          }}
        />
      </Section>

      <Action
        call="masternodeWithdraw"
        note="Uses managerId, walletId, proTxHash and ownerKeyIndexHint. Pays: the destination is sent only with the transfer key, as SwiftExampleApp does; left empty, the SDK pays the registered payout address. From protocol version 14 the Core fee comes out of the amount (withdrawalPayout on Withdraw to Core says how much)."
        run={() => withdraw(args => masternodeWithdraw(managerId, walletId, proTxHash, args))}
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

      <Action
        call="masternodeWithdrawWithWaitResult"
        note="The same withdrawal with the fields above, returning the remaining balance with the evidence of its wait (one step, identity_credit_withdrawal). It pays again: press one of the two."
        run={() => withdraw(args => masternodeWithdrawWithWaitResult(managerId, walletId, proTxHash, args))}
      />
      {unconfirmed ? (
        <Section
          title="Withdrawal not confirmed"
          testID="masternodeDetail-unconfirmed"
          note={
            unconfirmedRefusal ??
            "The last withdrawal may have reached the network and may have gone through. Read the identity's balance again before withdrawing again."
          }
        />
      ) : null}
    </>
  );
}
