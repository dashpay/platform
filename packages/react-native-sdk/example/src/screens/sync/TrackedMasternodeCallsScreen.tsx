/**
 * The tracked masternode calls of the package, one `Action` each: every
 * press makes one call with what the fields hold and shows what came back,
 * unchanged. The reference apps' flow over the same calls (search, track,
 * the masternode's screen and its withdrawal form) is Tracked masternodes.
 *
 * `locateMasternode`'s query and the key of `verifyMasternodeKey` and
 * `trackedMasternodeWithdraw` can be private keys. Their fields are masked,
 * and the text is kept in this component's state only: the query is cleared
 * once a search returned a result, the key after every withdrawal attempt
 * (one refused because a withdrawal runs or is held included), and both when the screen is no longer the one shown. No output shows
 * either: a result holds none, and the SDK puts none in an error.
 *
 * Everything typed and shown here belongs to the session's manager and its
 * network, as on the other two tracked masternode screens. When either
 * changes while the screen is open, it starts over: the query, the key and
 * every other field are dropped, so a key typed for one manager is never
 * sent with another, and the result of a call made before the change is not
 * shown. A withdrawal made before the change still settles its own hold.
 *
 * `trackedMasternodeWithdraw` pays. It refuses, without calling the SDK,
 * while a withdrawal of the same masternode on the manager's network runs
 * or is held, as the masternode's own screen does: the hold store decides
 * (`withdrawalHolds` in `trackedMasternodeLogic.ts`), and a failure that may
 * have been sent turns this attempt's own hold into a held one. Unlike the masternode's screen it does not check the key
 * text first, so text that is not a key holds too: the SDK refuses it
 * without saying that nothing was sent.
 */
import React, { useEffect, useState } from 'react';
import {
  locateMasternode,
  masternodeCapabilities,
  refreshTrackedMasternode,
  setTrackedMasternodeLabel,
  trackedMasternodes,
  trackedMasternodesAreDurable,
  trackedMasternodeWithdraw,
  trackedMasternodeWithdrawWithWaitResult,
  trackMasternode,
  untrackMasternode,
  verifyMasternodeKey,
} from '@dashevo/react-native-sdk';
import type {
  MasternodeKeyRole,
  TrackedMasternodeWithdrawArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { optionalText } from '../../inputs';
import { useScreenShown } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  KEY_ROLES,
  managerScope,
  mayHaveBeenSent,
  newWithdrawalAttempt,
  unconfirmedText,
  useWithdrawalHold,
  withdrawalHoldKey,
  withdrawalHolds,
  withdrawalRefusal,
} from './trackedMasternodeLogic';
import { ErrorText, WithdrawalHoldNotice } from './trackedMasternodeParts';

const SEARCH_PLATFORM = ['false', 'true'] as const;
const LABELS = ['null', 'text'] as const;

/** The roles a comma-separated field names, as typed: the SDK refuses what is not a role. */
export function rolesOf(text: string): MasternodeKeyRole[] {
  return text
    .split(',')
    .map(part => part.trim())
    .filter(part => part !== '') as MasternodeKeyRole[];
}

export function TrackedMasternodeCallsScreen({ params }: ScreenProps) {
  const { managerId, managerStoreNames } = useSession();
  // A new manager or network gives a new instance: the query, the key, the
  // other fields and the outputs of the earlier one are gone with it, and a
  // call still in flight for it lands on nothing.
  return (
    <TrackedMasternodeCalls
      key={managerScope(managerId, managerStoreNames)}
      managerId={managerId}
      managerStoreNames={managerStoreNames}
      initialProTxHash={params.proTxHash ?? ''}
    />
  );
}

function TrackedMasternodeCalls({
  managerId,
  managerStoreNames,
  initialProTxHash,
}: {
  managerId: string;
  managerStoreNames: Readonly<Record<string, string>>;
  initialProTxHash: string;
}) {
  const shown = useScreenShown();
  const [proTxHash, setProTxHash] = useState(initialProTxHash);
  const [query, setQuery] = useState('');
  const [searchPlatform, setSearchPlatform] =
    useState<(typeof SEARCH_PLATFORM)[number]>('false');
  const [label, setLabel] = useState('');
  const [newLabel, setNewLabel] = useState('');
  const [newLabelKind, setNewLabelKind] =
    useState<(typeof LABELS)[number]>('null');
  const [role, setRole] = useState<MasternodeKeyRole>('owner');
  const [key, setKey] = useState('');
  const [amount, setAmount] = useState('');
  const [destination, setDestination] = useState('');
  const [held, setHeld] = useState('owner, ownerPayout');

  const holdKey = withdrawalHoldKey(managerId, managerStoreNames, proTxHash);
  const hold = useWithdrawalHold(holdKey);

  /**
   * One withdrawal of the masternode with the fields above, sent with `send`
   * (the plain form or its `...WithWaitResult` twin) under the masternode's
   * hold: refused while it has one, settled or held by the answer, and the key
   * cleared after every attempt.
   */
  const withdraw = <T,>(send: (args: TrackedMasternodeWithdrawArgs) => Promise<T>): Promise<T> => {
    // The masternode's key as of this press: the attempt settles its
    // own hold there, whatever the fields or the session name later.
    const heldFor = holdKey;
    const attempt = newWithdrawalAttempt(null);
    // The store decides: while the masternode has any hold, running
    // or held, nothing is sent.
    if (!withdrawalHolds.acquire(heldFor, attempt)) {
      // The key is cleared after every attempt, this one included.
      setKey('');
      return Promise.reject(
        new Error(
          withdrawalRefusal(withdrawalHolds.get(heldFor)) ??
            'a withdrawal of this masternode cannot start now',
        ),
      );
    }
    return send({
      proTxHash,
      amountCredits: amount,
      role,
      key,
      ...(destination === '' ? {} : { destinationAddress: destination }),
    } as TrackedMasternodeWithdrawArgs)
      .then(
        result => {
          withdrawalHolds.settle(heldFor, attempt);
          return result;
        },
        (error: unknown) => {
          if (mayHaveBeenSent(error)) {
            withdrawalHolds.markHeld(
              heldFor,
              attempt,
              unconfirmedText(error),
            );
          } else {
            withdrawalHolds.settle(heldFor, attempt);
          }
          throw error;
        },
      )
      .finally(() => setKey(''));
  };

  // Neither secret outlives the screen being shown.
  useEffect(() => {
    if (!shown) {
      setQuery('');
      setKey('');
    }
  }, [shown]);

  return (
    <>
      <Action
        call="trackedMasternodesAreDurable"
        note="Uses managerId. Whether tracked masternodes are still tracked after the app restarts."
        run={() => trackedMasternodesAreDurable(managerId)}
      />

      <Action
        call="locateMasternode"
        note="Uses managerId. The query is an IP, a proTxHash as explorers print it, or a private key, so it is masked; it is cleared once a search returned a result. searchPlatform true shows the key's hash to a node."
        run={() =>
          locateMasternode(managerId, query, searchPlatform === 'true').then(
            found => {
              setQuery('');
              return found;
            },
          )
        }
      >
        <TextField
          testID="locateMasternode-query-input"
          label="query (IP, proTxHash in display order, or a private key)"
          value={query}
          onChangeText={setQuery}
          secret
        />
        <ChoiceField
          testID="locateMasternode-searchPlatform"
          label="searchPlatform"
          options={SEARCH_PLATFORM}
          value={searchPlatform}
          onChange={setSearchPlatform}
        />
      </Action>

      <Section
        title="Masternode"
        note="proTxHash in its stored (wire) order, as a match and a record give it: the reverse of the hex explorers print."
      >
        <TextField
          testID="trackedMasternodeCalls-proTxHash-input"
          label="proTxHash (wire order)"
          value={proTxHash}
          onChangeText={setProTxHash}
        />
      </Section>

      <Action
        call="trackMasternode"
        note="Uses managerId and proTxHash. Local: the record is seeded from the masternode list. Rejects when it is tracked already."
        run={() => trackMasternode(managerId, proTxHash, optionalText(label))}
      >
        <TextField
          testID="trackMasternode-label-input"
          label="label (optional)"
          value={label}
          onChangeText={setLabel}
        />
      </Action>

      <Action
        call="trackedMasternodes"
        note="Uses managerId. Every tracked masternode, in the order they were tracked. A failed read: iOS returns [], Android rejects."
        run={() => trackedMasternodes(managerId)}
      />

      <Action
        call="refreshTrackedMasternode"
        note="Uses managerId and proTxHash. Asks the network for the list entry, the Platform identities and, once, the registration. What a step learned is kept when a later one fails."
        run={() => refreshTrackedMasternode(managerId, proTxHash)}
      />

      <Action
        call="setTrackedMasternodeLabel"
        note="Uses managerId and proTxHash. null, or a blank text, clears the label."
        run={() =>
          setTrackedMasternodeLabel(
            managerId,
            proTxHash,
            newLabelKind === 'null' ? null : newLabel,
          )
        }
      >
        <ChoiceField
          testID="setTrackedMasternodeLabel-label"
          label="label"
          options={LABELS}
          value={newLabelKind}
          onChange={setNewLabelKind}
        />
        <TextField
          testID="setTrackedMasternodeLabel-label-input"
          label="label (with text)"
          value={newLabel}
          onChangeText={setNewLabel}
        />
      </Action>

      <Action
        call="untrackMasternode"
        note="Uses managerId and proTxHash. Resolves whether a record existed. The masternode itself is not changed."
        run={() => untrackMasternode(managerId, proTxHash)}
      />

      <Action
        call="masternodeCapabilities"
        note="No manager, no network. What a host that holds the keys of these roles can do, as Rust decides it."
        run={() => masternodeCapabilities(rolesOf(held))}
      >
        <TextField
          testID="masternodeCapabilities-roles-input"
          label={`roles, comma-separated (${KEY_ROLES.join(', ')})`}
          value={held}
          onChangeText={setHeld}
        />
      </Action>

      <Section
        title="Key"
        note="The role and the private key (WIF or 64 hex characters) the two calls below use. The key is masked, used for one call at a time and never stored; a withdrawal attempt clears it."
      >
        <ChoiceField
          testID="trackedMasternodeCalls-role"
          label="role"
          options={KEY_ROLES}
          value={role}
          onChange={setRole}
        />
        <TextField
          testID="trackedMasternodeCalls-key-input"
          label="key"
          value={key}
          onChangeText={setKey}
          secret
        />
      </Section>

      <Action
        call="verifyMasternodeKey"
        note="Uses managerId, proTxHash, the role and the key. Local: nothing is sent or stored. unverifiable is not a pass. Rejects for text that is not a key of the role's curve, or a WIF of another network."
        run={() => verifyMasternodeKey(managerId, proTxHash, role, key)}
      />

      <Action
        call="trackedMasternodeWithdraw"
        note="Uses managerId, proTxHash, the role and the key. Pays; from protocol version 14 the Core fee comes out of the amount. owner pays the registered payout address; ownerPayout pays the destination, or the payout address without one. Only after a rejection with delivery notSent may another withdrawal be submitted without a check: wallet code 42, delivery maybeSent and a rejection without a delivery may have executed, and hold further withdrawals of this masternode until released below. The hold is in memory only: a reload or a restart drops it. The key is cleared after every press."
        run={() => withdraw(args => trackedMasternodeWithdraw(managerId, args))}
      >
        <TextField
          testID="trackedMasternodeWithdraw-amountCredits-input"
          label="amountCredits (a decimal string)"
          value={amount}
          onChangeText={setAmount}
        />
        <TextField
          testID="trackedMasternodeWithdraw-destinationAddress-input"
          label="destinationAddress (ownerPayout only; empty: the payout address)"
          value={destination}
          onChangeText={setDestination}
        />
        {hold?.state === 'held' && hold.text !== null ? (
          <ErrorText testID="trackedMasternodeCalls.hold" text={hold.text} />
        ) : null}
        <WithdrawalHoldNotice
          prefix="trackedMasternodeCalls.hold"
          holdKey={holdKey}
          hold={hold}
          balanceNow={null}
        />
      </Action>

      <Action
        call="trackedMasternodeWithdrawWithWaitResult"
        note="The same withdrawal with the role, key and fields above, under the same hold, returning the remaining balance with the evidence of its wait (one step, identity_credit_withdrawal). It pays again: press one of the two. The key is cleared after every press."
        run={() => withdraw(args => trackedMasternodeWithdrawWithWaitResult(managerId, args))}
      />
    </>
  );
}
