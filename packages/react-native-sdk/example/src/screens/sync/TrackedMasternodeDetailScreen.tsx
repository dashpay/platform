/**
 * One tracked masternode: its record, its label, and for an evonode the
 * claimable balance of its Platform identity and a withdrawal of it signed
 * with a key the user types. The reference apps' tracked masternode screen
 * (`TrackedMasternodeDetailView.swift`, `TrackedMasternodeDetailScreen.kt`),
 * over `refreshTrackedMasternode`, `setTrackedMasternodeLabel`,
 * `untrackMasternode`, `masternodeCapabilities`, `verifyMasternodeKey` and
 * `trackedMasternodeWithdraw`.
 *
 * Opened from the tracked list with the masternode's proTxHash in wire
 * order (`params.proTxHash`). Like the list, it follows the reference apps'
 * screen: it reads the record, refreshes it once and reads the balance when
 * it opens, and its testIDs are the reference apps' identifiers.
 *
 * Everything here belongs to the session's manager and its network. When
 * either changes, the screen starts over (the typed key included) and an
 * answer to a call made before the change is dropped; a masternode the new
 * network does not track says so. With no manager it calls nothing.
 *
 * The typed key lives in this component's state only: never in navigation
 * params, a store, a log or the clipboard. It is cleared when the one
 * attempt it was typed for ends, whatever the outcome and also when the
 * SDK's local key check stopped it, when the form closes, when the manager
 * or network changes, and when the screen is no longer the one shown. A
 * call that runs keeps its own copy until it returns; JavaScript cannot
 * zero a string.
 *
 * A withdrawal whose outcome is not known holds the form
 * (`trackedMasternodeLogic.ts`): nothing is submitted again until the user
 * checked whether it went through and released the hold, after a
 * confirmation. A balance read only informs; it never releases the hold.
 * Whether a withdrawal may start, and what its end may change, is decided by
 * the hold store (`withdrawalHolds`), never from what this screen rendered.
 */
import React, { useEffect, useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import {
  getIdentityBalance,
  masternodeCapabilities,
  refreshTrackedMasternode,
  setTrackedMasternodeLabel,
  trackedMasternodes,
  trackedMasternodeWithdraw,
  untrackMasternode,
  verifyMasternodeKey,
} from '@dashevo/react-native-sdk';
import type { Masternode, MasternodeKeyRole } from '@dashevo/react-native-sdk';
import { Section, TextField } from '../../components/fields';
import { useNavigation, useScreenShown } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  CORE_FEE_NOTE,
  submittedText,
  useWithdrawalPayout,
  WithdrawalPayoutRows,
} from '../identities/withdrawalPayout';
import { creditsAsDash } from '../names/Rows';
import { rowsOf } from '../wallet/parts';
import { masternodeStatus } from './MasternodesScreen';
import { reversedHex, StatusRow } from './syncShared';
import {
  defaultWithdrawal,
  describeError,
  hasCredits,
  KEY_ROLES,
  keyCheckFailedText,
  managerScope,
  masternodeIdentityId,
  mayHaveBeenSent,
  newWithdrawalAttempt,
  typeName,
  unconfirmedText,
  useWithdrawalHold,
  withdrawalAmount,
  withdrawalHoldKey,
  withdrawalHolds,
  withdrawalKeyName,
} from './trackedMasternodeLogic';
import type { WithdrawalHold } from './trackedMasternodeLogic';
import {
  Confirmation,
  ErrorText,
  FlowButton,
  Note,
  WithdrawalHoldNotice,
} from './trackedMasternodeParts';

export function TrackedMasternodeDetailScreen({ params }: ScreenProps) {
  const { managerId, managerStoreNames } = useSession();
  const proTxHash = params.proTxHash ?? '';
  // A new manager or network gives a new instance: the record, the balance,
  // the form and the typed key of the earlier one are gone with it.
  return (
    <TrackedMasternodeDetail
      key={`${managerScope(managerId, managerStoreNames)}\n${proTxHash}`}
      managerId={managerId}
      proTxHash={proTxHash}
      holdKey={withdrawalHoldKey(managerId, managerStoreNames, proTxHash)}
    />
  );
}

function TrackedMasternodeDetail({
  managerId,
  proTxHash,
  holdKey,
}: {
  managerId: string;
  /** Wire order, as the records carry it. */
  proTxHash: string;
  holdKey: string;
}) {
  const { pop } = useNavigation();
  const shown = useScreenShown();
  const hasManager = managerId !== '' && proTxHash !== '';

  // False until the tracked list was read once, and while there is no manager.
  const [loaded, setLoaded] = useState(false);
  // `null` when the manager's network does not track this masternode.
  const [record, setRecord] = useState<Masternode | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshError, setRefreshError] = useState<string | null>(null);

  const [labelText, setLabelText] = useState('');
  const [renaming, setRenaming] = useState(false);
  const [renameError, setRenameError] = useState<string | null>(null);

  const [confirmingStop, setConfirmingStop] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState<string | null>(null);

  // The identity's credits as last read, or as the last withdrawal returned them.
  const [balance, setBalance] = useState<string | null>(null);
  const [balanceLoading, setBalanceLoading] = useState(false);
  const [balanceError, setBalanceError] = useState<string | null>(null);
  // The held withdrawal the balance shown was read for: one whose read
  // began while that withdrawal was already held. Only then is there a "now"
  // to show beside the balance the withdrawal was submitted on.
  const [balanceReadFor, setBalanceReadFor] = useState<WithdrawalHold | null>(
    null,
  );

  const [formOpen, setFormOpen] = useState(false);
  const [withdrawError, setWithdrawError] = useState<string | null>(null);
  const [withdrawResult, setWithdrawResult] = useState<string | null>(null);
  // The key roles the SDK says can sign a withdrawal; empty until read.
  const [roles, setRoles] = useState<MasternodeKeyRole[]>([]);
  const [amountText, setAmountText] = useState('');
  const [role, setRole] = useState<MasternodeKeyRole>('owner');
  const [destinationText, setDestinationText] = useState('');
  const [keyText, setKeyText] = useState('');

  // The withdrawal that runs or is held for this masternode on this
  // network, whichever screen started it. It outlives this instance.
  const hold = useWithdrawalHold(holdKey);
  const withdrawing = hold?.state === 'running';
  const outcomeUnconfirmed = hold?.state === 'held';

  // False once this instance is gone (the manager or network changed, or
  // the screen was closed): an answer that arrives then is dropped.
  const alive = useRef(true);
  const shownNow = useRef(shown);
  shownNow.current = shown;
  // The latest values, for the steps of a flow that began before a render.
  const state = useRef({ record, refreshing, balanceLoading });
  state.current = { record, refreshing, balanceLoading };

  /** The record as the tracked set holds it now; a failed read keeps the one shown. */
  const readRecord = async (): Promise<Masternode | null> => {
    try {
      const read =
        rowsOf<Masternode>(await trackedMasternodes(managerId)).find(
          node => node.proTxHash === proTxHash,
        ) ?? null;
      if (alive.current) {
        setRecord(read);
        state.current.record = read;
      }
      return read;
    } catch (error) {
      if (alive.current) {
        setRefreshError(describeError(error));
      }
      return state.current.record;
    }
  };

  const refreshRecord = async () => {
    if (state.current.record === null || state.current.refreshing) {
      return;
    }
    state.current.refreshing = true;
    setRefreshing(true);
    setRefreshError(null);
    try {
      const refreshed = await refreshTrackedMasternode(managerId, proTxHash);
      if (alive.current && refreshed !== null && refreshed !== undefined) {
        setRecord(refreshed);
        state.current.record = refreshed;
      }
    } catch (error) {
      if (alive.current) {
        setRefreshError(describeError(error));
        // The SDK keeps what a refresh learned before it failed.
        await readRecord();
      }
    } finally {
      state.current.refreshing = false;
      if (alive.current) {
        setRefreshing(false);
      }
    }
  };

  // A balance read was dropped while a withdrawal ran, so one is owed when
  // that withdrawal ends.
  const readOwed = useRef(false);

  /** The withdrawal held for this masternode now, or `null`. */
  const heldNow = (): WithdrawalHold | null => {
    const current = withdrawalHolds.get(holdKey);
    return current?.state === 'held' ? current : null;
  };

  const readBalance = async () => {
    const now = state.current;
    // Only evonodes take part in Platform and hold credits. No balance is
    // read while a withdrawal runs: its own answer is the balance. Whether
    // one runs is read from the hold store, not from the last render.
    if (
      now.record?.isEvonode !== true ||
      now.balanceLoading ||
      withdrawalHolds.get(holdKey)?.state === 'running'
    ) {
      return;
    }
    now.balanceLoading = true;
    setBalanceLoading(true);
    setBalanceError(null);
    // The masternode's hold as this read begins. When a withdrawal started,
    // ended or was released while the read ran, what it read may be from
    // before that: it is not shown, as the balance or as a held
    // withdrawal's "Balance now", and another read follows it.
    const changesAtStart = withdrawalHolds.changes(holdKey);
    const overtaken = () => withdrawalHolds.changes(holdKey) !== changesAtStart;
    try {
      const credits = await getIdentityBalance(
        managerId,
        masternodeIdentityId(proTxHash),
      );
      if (!alive.current || overtaken()) {
        return;
      }
      if (typeof credits !== 'string') {
        setBalance(null);
        setBalanceError('This masternode has no Platform identity yet.');
        return;
      }
      setBalance(credits);
      // A held withdrawal is not settled by a balance: the read only
      // informs. The hold was there when the read began and is unchanged,
      // so the read is from after it.
      setBalanceReadFor(heldNow());
    } catch (error) {
      if (!alive.current || overtaken()) {
        return;
      }
      setBalance(null);
      setBalanceError(
        `Couldn't read the balance. Try Refresh Balance.\n\n${describeError(
          error,
        )}`,
      );
    } finally {
      state.current.balanceLoading = false;
      if (alive.current) {
        setBalanceLoading(false);
        if (overtaken()) {
          if (withdrawalHolds.get(holdKey)?.state === 'running') {
            // No balance is read while a withdrawal runs: read when it ends.
            readOwed.current = true;
          } else {
            readBalance();
          }
        }
      }
    }
  };

  // Once, when the screen opens for this manager, network and masternode:
  // the record, one refresh (the SDK refuses an owner-key withdrawal until a
  // refresh learned the owner key hash), then the balance.
  useEffect(() => {
    alive.current = true;
    if (hasManager) {
      (async () => {
        const read = await readRecord();
        if (!alive.current) {
          return;
        }
        setLoaded(true);
        setLabelText(read?.label ?? '');
        await refreshRecord();
        await readBalance();
      })();
    }
    return () => {
      alive.current = false;
    };
    // This instance's manager, network and masternode never change (`key`).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // A withdrawal this instance did not start has ended (the screen was
  // opened while it ran, or it was made on Tracked masternode calls): no
  // balance was read meanwhile, so read it now. This instance's own attempt
  // sets the balance it returned; a read is made after it only when one was
  // dropped while it ran.
  const ownAttempt = useRef<WithdrawalHold | null>(null);
  const lastRunning = useRef<WithdrawalHold | null>(null);
  useEffect(() => {
    if (hold?.state === 'running') {
      lastRunning.current = hold;
      return;
    }
    const ended = lastRunning.current;
    lastRunning.current = null;
    if (ended === null) {
      return;
    }
    if (ended !== ownAttempt.current || readOwed.current) {
      readOwed.current = false;
      readBalance();
    }
    // `readBalance` reads this instance's manager and masternode, which never change.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hold]);

  // The typed key does not outlive the screen being shown.
  useEffect(() => {
    if (!shown) {
      setKeyText('');
    }
  }, [shown]);

  const rename = async () => {
    if (!hasManager || renaming) {
      return;
    }
    const label = labelText;
    setRenaming(true);
    try {
      await setTrackedMasternodeLabel(managerId, proTxHash, label);
      if (!alive.current) {
        return;
      }
      setRenameError(null);
      const read = await readRecord();
      if (alive.current) {
        setLabelText(read?.label ?? '');
      }
    } catch (error) {
      if (alive.current) {
        setRenameError(describeError(error));
      }
    } finally {
      if (alive.current) {
        setRenaming(false);
      }
    }
  };

  const stopTracking = async () => {
    if (!hasManager || stopping || withdrawing) {
      return;
    }
    setStopping(true);
    try {
      await untrackMasternode(managerId, proTxHash);
      if (!alive.current) {
        return;
      }
      setRecord(null);
      state.current.record = null;
      // Back to the list, unless another screen is shown by now.
      if (shownNow.current) {
        pop();
      }
    } catch (error) {
      if (alive.current) {
        setStopError(describeError(error));
      }
    } finally {
      if (alive.current) {
        setStopping(false);
      }
    }
  };

  const openWithdrawForm = async () => {
    if (!hasManager) {
      return;
    }
    // An unknown outcome keeps its hold and its text: opening the form
    // again does not settle it.
    setWithdrawError(null);
    setWithdrawResult(null);
    setKeyText('');
    setDestinationText('');
    setAmountText(defaultWithdrawal(balance));
    setFormOpen(true);
    if (roles.length > 0) {
      return;
    }
    try {
      // The SDK says which roles can sign a withdrawal; none is assumed here.
      const answers = await Promise.all(
        KEY_ROLES.map(async candidate => ({
          role: candidate,
          capabilities: await masternodeCapabilities([candidate]),
        })),
      );
      if (!alive.current) {
        return;
      }
      const able = answers
        .filter(answer => answer.capabilities?.canWithdraw === true)
        .map(answer => answer.role);
      setRoles(able);
      setRole(current =>
        able.includes(current) ? current : able[0] ?? current,
      );
    } catch (error) {
      if (alive.current) {
        setWithdrawError(describeError(error));
      }
    }
  };

  /** Closes the form, unless a withdrawal runs: its outcome must land on a form that is there. */
  const closeWithdrawForm = () => {
    if (withdrawing) {
      return;
    }
    setKeyText('');
    setFormOpen(false);
  };

  const amountCredits = withdrawalAmount(amountText, balance);
  const payout = useWithdrawalPayout(
    managerId,
    formOpen ? amountCredits : null,
  );
  const withdrawalBlocked = outcomeUnconfirmed || balanceLoading || withdrawing;
  const canSubmit =
    hasManager &&
    !withdrawalBlocked &&
    amountCredits !== null &&
    keyText !== '' &&
    roles.includes(role);

  const withdraw = async () => {
    if (!canSubmit || amountCredits === null) {
      return;
    }
    const signingRole = role;
    const key = keyText;
    // The owner key pays the registered payout address: the form offers no
    // destination for it.
    const destination =
      signingRole === 'ownerPayout' && destinationText.trim() !== ''
        ? destinationText.trim()
        : undefined;
    // The balance is shown beside later balance reads, should the outcome
    // stay unknown.
    const attempt = newWithdrawalAttempt(balance);
    // The store decides, not what this screen rendered: while the
    // masternode has any hold (another submit of this same tick included)
    // nothing is sent. The key is dropped on that path too: every attempt,
    // a refused one included, needs it typed again.
    if (!withdrawalHolds.acquire(holdKey, attempt)) {
      setKeyText('');
      return;
    }
    ownAttempt.current = attempt;
    setWithdrawError(null);
    try {
      // Only for reading the key text: the withdraw call refuses text that
      // is not a key without a class, which holds the form like an unknown
      // outcome. This check is local, so its failure never holds. Its
      // verdict is not used: it prefers a loaded wallet's record, which can
      // be out of date, while the withdraw call checks the key against the
      // tracked record and reports a mismatch as not sent.
      try {
        await verifyMasternodeKey(managerId, proTxHash, signingRole, key);
      } catch (error) {
        withdrawalHolds.settle(holdKey, attempt);
        if (alive.current) {
          setWithdrawError(keyCheckFailedText(error));
        }
        return;
      }
      if (!alive.current) {
        // The manager or network changed during the check: nothing was sent.
        withdrawalHolds.settle(holdKey, attempt);
        return;
      }
      const newBalance = await trackedMasternodeWithdraw(managerId, {
        proTxHash,
        amountCredits,
        role: signingRole,
        key,
        ...(destination === undefined
          ? {}
          : { destinationAddress: destination }),
      });
      // Before the hold ends: until then no second withdrawal can start.
      const submitted = await submittedText(managerId, amountCredits);
      withdrawalHolds.settle(holdKey, attempt);
      if (!alive.current) {
        return;
      }
      setBalance(newBalance);
      setBalanceError(null);
      setWithdrawResult(
        `${submitted} New balance: ${creditsAsDash(newBalance)}`,
      );
      setFormOpen(false);
    } catch (error) {
      if (mayHaveBeenSent(error)) {
        // Kept for its network also when this screen is gone by now.
        withdrawalHolds.markHeld(holdKey, attempt, unconfirmedText(error));
      } else {
        withdrawalHolds.settle(holdKey, attempt);
        if (alive.current) {
          setWithdrawError(describeError(error));
        }
      }
    } finally {
      // After every attempt, whatever its outcome.
      if (alive.current) {
        setKeyText('');
      }
    }
  };

  // A held withdrawal's text takes the place of the last error.
  const shownError = outcomeUnconfirmed ? hold?.text ?? null : withdrawError;
  const holdNotice = (
    <WithdrawalHoldNotice
      prefix="trackedMasternode.withdraw"
      holdKey={holdKey}
      hold={hold}
      balanceNow={
        hold !== undefined && balanceReadFor === hold ? balance : null
      }
      onReleased={() => setWithdrawError(null)}
    />
  );

  if (!hasManager) {
    return (
      <Section title="Tracked Masternode">
        <Note
          testID="trackedMasternode.noManager"
          text="Open a manager first (Wallets > Manager and wallets), then open a masternode from Tracked Masternodes."
        />
      </Section>
    );
  }
  if (record === null) {
    return (
      <Section title="Tracked Masternode">
        {loaded ? (
          <Note
            testID="trackedMasternode.notTracked"
            text="This masternode is not tracked on the active network."
          />
        ) : (
          <Note text="Reading…" />
        )}
        {refreshError === null ? null : (
          <ErrorText
            testID="trackedMasternode.refreshError"
            text={refreshError}
          />
        )}
      </Section>
    );
  }

  const keys: [id: string, label: string, value: string | null][] = [
    ['ownerAddress', 'Owner Address', record.ownerAddress],
    ['votingAddress', 'Voting Address', record.votingAddress],
    ['operatorPublicKey', 'Operator Key (BLS)', record.operatorPublicKey],
    ['platformNodeId', 'Platform Node ID', record.platformNodeId],
    ['payoutAddress', 'Payout Address', record.payoutAddress],
  ];
  const shownKeys = keys.filter(([, , value]) => value !== null);

  return (
    <>
      <Section title={record.label ?? 'No label'}>
        <StatusRow
          testID="trackedMasternode.status"
          label={typeName(record.isEvonode)}
          value={masternodeStatus(record.status)}
        />
        <StatusRow
          testID="trackedMasternode.service"
          label="Service"
          value={record.serviceAddress ?? 'Unknown'}
        />
        <FlowButton
          testID="trackedMasternode.refresh"
          title="Refresh"
          busy={refreshing}
          onPress={refreshRecord}
        />
        {refreshError === null ? null : (
          <ErrorText
            testID="trackedMasternode.refreshError"
            text={refreshError}
          />
        )}
      </Section>

      <Section title="Label">
        <TextField
          testID="trackedMasternode.labelField"
          label="No label"
          value={labelText}
          onChangeText={text => {
            if (!renaming) {
              setLabelText(text);
            }
          }}
        />
        <FlowButton
          testID="trackedMasternode.rename"
          title="Rename"
          busy={renaming}
          disabled={labelText === (record.label ?? '')}
          onPress={rename}
        />
        {renameError === null ? null : (
          <ErrorText
            testID="trackedMasternode.renameError"
            text={renameError}
          />
        )}
      </Section>

      <Section title="Identity">
        <StatusRow
          testID="trackedMasternode.proTxHash"
          label="proTxHash"
          value={reversedHex(record.proTxHash)}
        />
        <StatusRow
          testID="trackedMasternode.registration"
          label="Registration"
          value={
            record.hasRegistration
              ? `Height ${record.registrationHeight}`
              : 'Not fetched'
          }
        />
        {record.platformHTTPPort === null ? null : (
          <StatusRow
            testID="trackedMasternode.platformPort"
            label="Platform HTTP Port"
            value={String(record.platformHTTPPort)}
          />
        )}
      </Section>

      {shownKeys.length === 0 ? null : (
        // Public values only: addresses and public keys of the masternode.
        <Section title="Keys">
          {shownKeys.map(([id, label, value]) => (
            <StatusRow
              key={id}
              testID={`trackedMasternode.${id}`}
              label={label}
              value={value ?? ''}
            />
          ))}
        </Section>
      )}

      {/* Only evonodes take part in Platform and hold credits. */}
      {record.isEvonode ? (
        <Section title="Claimable Balance">
          {balanceLoading ? (
            <Note text="Fetching…" />
          ) : balance === null ? null : (
            <>
              <StatusRow
                testID="trackedMasternode.balance"
                label="Claimable"
                value={`${balance} credits`}
              />
              <StatusRow
                testID="trackedMasternode.balanceDash"
                label="≈ DASH"
                value={creditsAsDash(balance)}
              />
            </>
          )}
          {balanceLoading || balanceError === null ? null : (
            <Note testID="trackedMasternode.balanceError" text={balanceError} />
          )}
          <FlowButton
            testID="trackedMasternode.refreshBalance"
            title="Refresh Balance"
            disabled={balanceLoading || withdrawing}
            onPress={readBalance}
          />
          {hasCredits(balance) ? (
            <FlowButton
              testID="trackedMasternode.withdrawButton"
              title="Withdraw"
              busy={withdrawing}
              onPress={openWithdrawForm}
            />
          ) : null}
          {withdrawResult === null ? null : (
            <Note
              testID="trackedMasternode.withdraw.result"
              text={withdrawResult}
            />
          )}
          {/* Here too: an outcome that is not known outlives the form. */}
          {formOpen ? null : (
            <>
              {shownError === null ? null : (
                <ErrorText
                  testID="trackedMasternode.withdraw.lastError"
                  text={shownError}
                />
              )}
              {holdNotice}
            </>
          )}
        </Section>
      ) : null}

      {record.isEvonode && formOpen ? (
        <Section title="Withdraw Credits">
          <TextField
            testID="trackedMasternode.withdraw.amountField"
            label="Amount (credits)"
            value={amountText}
            onChangeText={text => {
              if (!withdrawing) {
                setAmountText(text);
              }
            }}
          />
          <Note
            text={
              amountCredits === null
                ? 'Enter an amount up to the claimable balance.'
                : `≈ ${creditsAsDash(amountCredits)}`
            }
          />
          <WithdrawalPayoutRows
            amount={amountCredits}
            payout={payout}
            prefix="trackedMasternode.withdraw."
          />
          <Note text={CORE_FEE_NOTE} />

          {roles.length === 0 ? null : (
            <View
              testID="trackedMasternode.withdraw.rolePicker"
              style={styles.roles}
            >
              {roles.map(option => (
                <FlowButton
                  key={option}
                  testID={`trackedMasternode.withdraw.rolePicker.${option}`}
                  title={`${option === role ? '● ' : '○ '}${withdrawalKeyName(
                    option,
                  )}`}
                  selected={option === role}
                  disabled={withdrawing}
                  onPress={() => setRole(option)}
                />
              ))}
            </View>
          )}
          <TextField
            testID="trackedMasternode.withdraw.keyField"
            label="Private key (WIF or 64 hex characters)"
            value={keyText}
            // Not while an attempt runs: its end clears the field.
            onChangeText={text => {
              if (!withdrawing) {
                setKeyText(text);
              }
            }}
            secret
          />
          <Note text="The key is used for this one withdrawal and is never stored." />

          {role === 'ownerPayout' ? (
            <>
              <TextField
                testID="trackedMasternode.withdraw.destinationField"
                label="Dash address (optional)"
                value={destinationText}
                onChangeText={text => {
                  if (!withdrawing) {
                    setDestinationText(text);
                  }
                }}
              />
              <Note text="Leave empty to pay the payout address." />
            </>
          ) : (
            <>
              <StatusRow
                testID="trackedMasternode.withdraw.payoutAddress"
                label="Payout Address"
                value={record.payoutAddress ?? 'Registered payout address'}
              />
              <Note text="The owner key can only pay the registered payout address." />
            </>
          )}

          {shownError === null ? null : (
            <ErrorText
              testID="trackedMasternode.withdraw.error"
              text={shownError}
            />
          )}
          {holdNotice}

          <View style={styles.roles}>
            <FlowButton
              testID="trackedMasternode.withdraw.cancel"
              title="Cancel"
              disabled={withdrawing}
              onPress={closeWithdrawForm}
            />
            <FlowButton
              testID="trackedMasternode.withdraw.submit"
              title="Withdraw"
              busy={withdrawing}
              disabled={!canSubmit}
              onPress={withdraw}
            />
          </View>
        </Section>
      ) : null}

      <Section title="Stop Tracking">
        {confirmingStop ? (
          <Confirmation
            title="Stop tracking this masternode?"
            text="It is removed from this device only. The masternode itself is not changed."
            confirmTestID="trackedMasternode.stopTracking.confirm"
            confirmTitle="Stop Tracking"
            cancelTestID="trackedMasternode.stopTracking.cancel"
            destructive
            onCancel={() => setConfirmingStop(false)}
            onConfirm={() => {
              setConfirmingStop(false);
              stopTracking();
            }}
          />
        ) : (
          <FlowButton
            testID="trackedMasternode.stopTracking"
            title="Stop Tracking"
            destructive
            busy={stopping}
            disabled={withdrawing}
            onPress={() => setConfirmingStop(true)}
          />
        )}
        {stopError === null ? null : (
          <ErrorText
            testID="trackedMasternode.stopTrackingError"
            text={stopError}
          />
        )}
      </Section>
    </>
  );
}

const styles = StyleSheet.create({
  roles: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: 12,
  },
});
