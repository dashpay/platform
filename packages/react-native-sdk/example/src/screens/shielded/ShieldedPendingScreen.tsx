/**
 * Shield fundings that did not finish, as the reference apps list them on
 * the wallet screen (`PendingPlatformFundFromAssetLocksList.swift`,
 * `UnfinishedWalletDrainsList.swift`; `ResumableTopUps.kt`,
 * `UnfinishedWalletDrainsList.kt`):
 *
 * - the wallet's stored shielded asset locks, the resumable ones marked, and
 *   the resume of one by its outpoint;
 * - the wallet drains this app holds an id for, each read again with the
 *   drain status, and what Rust's drain rules offer for it: keep or forget
 *   the id, resume its lock, or read again.
 */
import React, { useState } from 'react';
import {
  shieldedAssetLocks,
  shieldedResumeFundFromAssetLock,
  shieldedResumeFundFromAssetLockWithWaitResult,
  shieldedWalletDrainStatus,
  walletDrainAttemptFinished,
  walletDrainKeepsStoredId,
  walletDrainLockListing,
  walletDrainRecoveryAction,
} from '@dashevo/react-native-sdk';
import type {
  ShieldedAssetLock,
  ShieldedResumeFundFromAssetLockArgs,
  WalletDrainKeepsStoredIdArgs,
  WalletDrainLockListingArgs,
  WalletDrainRecoveryActionArgs,
  WalletDrainState,
  WalletDrainStatusRead,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import {
  jsonArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useSession } from '../../session';
import { StartSpv } from '../sync/StartSpv';
import { Rows, rowsOf, short } from './Rows';
import {
  drainStore,
  isVisibleAsResumable,
  operationIdFromHex,
  parseOutPoint,
  useDrains,
} from './shieldedLogic';
import type { DrainRecord } from './shieldedLogic';

const STATES: readonly WalletDrainState[] = ['notSent', 'pending', 'completed'];

function lockLabel(lock: ShieldedAssetLock): string {
  const resumable = isVisibleAsResumable(lock.status) ? 'resumable' : 'not resumable';
  const drain = lock.operationId ? `, drain ${operationIdFromHex(lock.operationId)}` : '';
  return `${short(lock.outPoint)} status ${lock.status} (${resumable}), ${lock.amountDuffs} duffs${drain}`;
}

function drainLabel(record: DrainRecord): string {
  return `${record.operationId}: ${record.lastRead ?? 'not read'}, ${record.action ?? 'no action yet'}`;
}

/**
 * Reads the drain `record` again and does what Rust's rules say, as the
 * reference apps' `WalletDrainCoordinator.reconcile` does: keep the id or
 * forget it, and the action to offer. Makes three calls; the actions above
 * make each one alone.
 */
async function reconcile(managerId: string, record: DrainRecord): Promise<void> {
  let read: WalletDrainStatusRead;
  let outpoint: DrainRecord['outpoint'] = null;
  try {
    const outcome = await shieldedWalletDrainStatus(managerId, record.walletId, record.operationId);
    read = { kind: 'reported', state: outcome.state };
    outpoint = outcome.outpoint;
  } catch {
    read = { kind: 'failed' };
  }
  const keep = await walletDrainKeepsStoredId({ read, attemptOverlappedRead: false });
  if (!keep) {
    drainStore.remove(record.operationId);
    return;
  }
  const action = await walletDrainRecoveryAction({
    attemptInFlight: false,
    lastRead: read,
    readNamedAssetLock: outpoint !== null,
  });
  drainStore.update(record.operationId, {
    lastRead: read.kind === 'failed' ? 'failed' : read.state,
    outpoint,
    action,
  });
}

export function ShieldedPendingScreen() {
  const { managerId, walletId } = useSession();
  const drains = useDrains();

  const [locks, setLocks] = useState<ShieldedAssetLock[]>([]);

  const [resumeTxid, setResumeTxid] = useState('');
  const [resumeVout, setResumeVout] = useState('');
  const [resumeRecipient, setResumeRecipient] = useState('');
  const [resumeSurplus, setResumeSurplus] = useState('');

  const [listing, setListing] = useState(
    '{"fundingType":5,"status":0,"hasOperationId":true,"hostHoldsStoredId":true}',
  );

  const [statusOperationId, setStatusOperationId] = useState('');
  const [finishedState, setFinishedState] = useState<WalletDrainState>('pending');
  const [recovery, setRecovery] = useState(
    '{"attemptInFlight":false,"lastRead":{"kind":"reported","state":"pending"},"readNamedAssetLock":true}',
  );
  const [keeps, setKeeps] = useState(
    '{"read":{"kind":"reported","state":"completed"},"attemptOverlappedRead":false}',
  );

  /** The resume's arguments, from the fields below. */
  const resumeArgs = () =>
    withoutOmitted<ShieldedResumeFundFromAssetLockArgs>({
      walletId,
      txid: resumeTxid,
      vout: requiredNumberArg(resumeVout),
      recipient: resumeRecipient,
      surplusOutput: optionalText(resumeSurplus),
    });

  const useLock = (lock: ShieldedAssetLock) => {
    const parsed = parseOutPoint(lock.outPoint);
    setResumeTxid(parsed?.txid ?? '');
    setResumeVout(parsed ? String(parsed.vout) : '');
    setResumeRecipient(lock.recipient ?? '');
    const drainId = operationIdFromHex(lock.operationId);
    if (drainId !== null) {
      // A lock built by a drain names it: hold its id again, so the drain
      // is found after a restart (this app keeps its ids in memory).
      drainStore.add({
        operationId: drainId,
        walletId,
        fundingAccount: lock.account,
        recipient: lock.recipient ?? '',
      });
    }
  };

  return (
    <>
      <StartSpv name="shieldedPending" managerId={managerId} />

      <Section
        title="Stored shielded asset locks"
        note="Every lock the SDK stored for the wallet's shield fundings, drains and seeding. Statuses 1 to 3 and 5 are resumable. A row opens its detail; 'use' fills the resume below."
      />
      <Action
        call="shieldedAssetLocks"
        note="Uses managerId and walletId. A local read of the SDK's store."
        run={() => shieldedAssetLocks(managerId, walletId)}
        onSuccess={value => setLocks(rowsOf<ShieldedAssetLock>(value))}
      />
      <Rows
        list="shieldedAssetLocks"
        title="Asset lock"
        rows={locks}
        label={lockLabel}
        actions={[{ name: 'use', title: 'use for resume', onPress: useLock }]}
      />
      <Action
        call="shieldedResumeFundFromAssetLock"
        note="Uses managerId and walletId. A lock that recorded its recipient pays only that one. Reads the stored mnemonic."
        run={() => shieldedResumeFundFromAssetLock(managerId, resumeArgs())}
      >
        <TextField
          testID="shieldedResumeFundFromAssetLock-txid-input"
          label="txid (hex, as explorers show it)"
          value={resumeTxid}
          onChangeText={setResumeTxid}
        />
        <TextField
          testID="shieldedResumeFundFromAssetLock-vout-input"
          label="vout"
          value={resumeVout}
          onChangeText={setResumeVout}
        />
        <TextField
          testID="shieldedResumeFundFromAssetLock-recipient-input"
          label="recipient (43-byte shielded address, hex)"
          value={resumeRecipient}
          onChangeText={setResumeRecipient}
        />
        <TextField
          testID="shieldedResumeFundFromAssetLock-surplusOutput-input"
          label="surplusOutput (hex; empty: left out)"
          value={resumeSurplus}
          onChangeText={setResumeSurplus}
        />
      </Action>
      <Action
        call="shieldedResumeFundFromAssetLockWithWaitResult"
        note="The same resume with the fields above, returning the evidence of its wait (one step, shield_from_asset_lock). For a drain's lock the step can be absent: earlierResultAdopted (an earlier attempt consumed the lock; nothing sent) or effectProvedByLaterRead (refused as spending a consumed lock, which a read then proved; which submission consumed it is not shown). Press one of the two."
        run={() => shieldedResumeFundFromAssetLockWithWaitResult(managerId, resumeArgs())}
      />
      <Action
        call="walletDrainLockListing"
        note="Rust's rule: where a stored lock is listed as far as drains go. null for a type or status Rust does not know."
        run={() =>
          walletDrainLockListing(jsonArg(listing) as WalletDrainLockListingArgs)
        }
      >
        <TextField
          testID="walletDrainLockListing-args-input"
          label="args (JSON)"
          value={listing}
          onChangeText={setListing}
        />
      </Action>

      <Section
        title="Unfinished Max transfers"
        note="The drain ids this app holds (in memory; a stored lock's 'use' holds its drain again after a restart). 'reconcile' reads one and applies the rules; 'use' fills the status read."
      />
      <Rows
        list="walletDrains"
        title="Max transfer"
        rows={drains}
        label={drainLabel}
        actions={[
          {
            name: 'reconcile',
            title: 'reconcile (status, then the rules)',
            onPress: record => {
              reconcile(managerId, record).catch(() => undefined);
            },
          },
          {
            name: 'use',
            title: 'use for the status read and resume',
            onPress: record => {
              setStatusOperationId(record.operationId);
              if (record.outpoint) {
                setResumeTxid(record.outpoint.txid);
                setResumeVout(String(record.outpoint.vout));
                setResumeRecipient(record.recipient);
              }
            },
          },
        ]}
      />
      <Action
        call="shieldedWalletDrainStatus"
        note="Uses managerId and walletId. Sends nothing; a pending state or a failed read is no proof nothing was sent."
        run={() => shieldedWalletDrainStatus(managerId, walletId, statusOperationId)}
      >
        <TextField
          testID="shieldedWalletDrainStatus-operationId-input"
          label="operationId (UUID)"
          value={statusOperationId}
          onChangeText={setStatusOperationId}
        />
      </Action>
      <Action
        call="walletDrainAttemptFinished"
        note="Rust's rule: whether a returned attempt in this state needs nothing more."
        run={() => walletDrainAttemptFinished(finishedState)}
      >
        <ChoiceField
          testID="walletDrainAttemptFinished-state"
          label="state"
          options={STATES}
          value={finishedState}
          onChange={setFinishedState}
        />
      </Action>
      <Action
        call="walletDrainRecoveryAction"
        note="Rust's rule: what to offer for a stored id (inProgress, resume, checkAgain)."
        run={() =>
          walletDrainRecoveryAction(jsonArg(recovery) as WalletDrainRecoveryActionArgs)
        }
      >
        <TextField
          testID="walletDrainRecoveryAction-args-input"
          label="args (JSON)"
          value={recovery}
          onChangeText={setRecovery}
        />
      </Action>
      <Action
        call="walletDrainKeepsStoredId"
        note="Rust's rule: whether to keep a stored id after a status read."
        run={() => walletDrainKeepsStoredId(jsonArg(keeps) as WalletDrainKeepsStoredIdArgs)}
      >
        <TextField
          testID="walletDrainKeepsStoredId-args-input"
          label="args (JSON)"
          value={keeps}
          onChangeText={setKeeps}
        />
      </Action>
    </>
  );
}
