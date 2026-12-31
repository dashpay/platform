/**
 * What holds the wallet's shielded transfers, as the wallet says, with the
 * user's release of it. Nothing where nothing holds the wallet.
 * ← SwiftExampleApp's `ShieldedTransferHoldRows`.
 *
 * testIDs, with `name` the place it stands in: `<name>.held-<n>`, one for each
 * transfer, and `<name>.unreadable`, each with `.release-button`, and once that is
 * pressed `.release.confirm` and `.release.cancel`. `<name>.notRead` with
 * `<name>.readAgain-button`, and `<name>.releaseFailed`.
 */
import React, { useState } from 'react';
import {
  releaseShieldedTransferHold,
  releaseUnreadableShieldedTransferHold,
} from '@dashevo/react-native-sdk';
import type { UnresolvedShieldedTransfer } from '@dashevo/react-native-sdk';
import { Button } from '../../components/fields';
import { IdText } from '../../components/identified';
import { usePalette } from '../../theme';
import { msTime } from '../dashpay/dashpayRows';
import { Confirmation } from '../sync/trackedMasternodeParts';
import { creditsToDash } from './receivedPayments';
import { readHold, thenReadHold } from './shieldedTransferHolds';
import type { WalletHold } from './shieldedTransferHolds';

export const RELEASE_TEXT =
  'Run a shielded sync first, then check the shielded activity: the sync may settle the earlier transfer, and then nothing is left to release. A release cancels nothing. That transfer may have gone through, or may still, so a new payment may pay twice.';

/** For what the wallet cannot read, which no sync settles. */
export const RELEASE_UNREADABLE_TEXT =
  'Run a shielded sync first, then check the shielded activity for a payment that is not settled. A release cancels nothing. What cannot be read may be a payment that went through, or that still may, so a new payment may pay twice.';

export const UNREADABLE_TEXT =
  'A saved shielded spend of this wallet cannot be read, so what it pays is not known. No sync can settle it. Until it is released, this wallet sends no other shielded transfer, and no payment into the pool for anyone but itself. A release covers what cannot be read now: a saved spend that stops reading later holds the wallet again.';

/** What the wallet says of a transfer, each value where it can read it, and what it refuses for it. */
export function heldText(transfer: UnresolvedShieldedTransfer): string {
  const { amount, recipient, startedAtMs, fee, rebroadcasts } = transfer;
  return [
    `Shielded transfer not settled: ${
      amount === null
        ? 'an amount the wallet cannot read'
        : creditsToDash(amount)
    } to ${recipient ?? 'a recipient the wallet cannot read'}.`,
    ...(startedAtMs === null ? [] : [`Started ${msTime(startedAtMs)}.`]),
    ...(fee === null ? [] : [`Fee ${creditsToDash(fee)}.`]),
    // Not a number of sendings, so none is shown
    ...(rebroadcasts === 0
      ? []
      : ['A shielded sync has tried to send it again.']),
    'It is being sent, or it may have gone through and the wallet has no proof of that yet. A shielded sync settles it, and it then leaves this list by itself. Until then this wallet sends no other shielded transfer, and no payment into the pool for',
    recipient === null
      ? 'anyone but itself.'
      : 'the same recipient, unless that is this wallet itself.',
  ].join(' ');
}

/** One thing that holds the wallet, and its release once the user confirmed it. */
function Held({
  testID,
  text,
  releaseText,
  onRelease,
}: {
  testID: string;
  text: string;
  /** What the user confirms. */
  releaseText: string;
  onRelease: () => void;
}) {
  const palette = usePalette();
  const [isAsking, setIsAsking] = useState(false);
  return (
    <>
      <IdText testID={testID} selectable style={{ color: palette.running }}>
        {text}
      </IdText>
      {isAsking ? (
        <Confirmation
          title="Release this hold?"
          text={releaseText}
          confirmTestID={`${testID}.release.confirm`}
          confirmTitle="Release"
          cancelTestID={`${testID}.release.cancel`}
          destructive
          onCancel={() => setIsAsking(false)}
          onConfirm={() => {
            setIsAsking(false);
            onRelease();
          }}
        />
      ) : (
        <Button
          testID={`${testID}.release-button`}
          title="Release this hold"
          onPress={() => setIsAsking(true)}
        />
      )}
    </>
  );
}

export function ShieldedTransferHoldNotice({
  name,
  managerId,
  walletId,
  walletHold: { hold, readFailure },
}: {
  name: string;
  managerId: string;
  walletId: string;
  walletHold: WalletHold;
}) {
  const palette = usePalette();
  const [failure, setFailure] = useState<{
    managerId: string;
    walletId: string;
    text: string;
  } | null>(null);

  const release = (call: () => Promise<void>) => {
    setFailure(null);
    thenReadHold(managerId, walletId, call).catch(error =>
      setFailure({
        managerId,
        walletId,
        text: error instanceof Error ? error.message : String(error),
      }),
    );
  };

  return (
    <>
      {(hold?.transfers ?? []).map((transfer, index) => (
        <Held
          // A question that is open is about this transfer, of this manager, alone
          key={`${managerId} ${walletId} ${transfer.account} ${transfer.activityId}`}
          testID={`${name}.held-${index}`}
          text={heldText(transfer)}
          releaseText={RELEASE_TEXT}
          onRelease={() =>
            release(() =>
              releaseShieldedTransferHold(managerId, {
                walletId,
                account: transfer.account,
                activityId: transfer.activityId,
                acknowledgePossibleExecution: true,
              }),
            )
          }
        />
      ))}
      {hold?.unreadable ? (
        <Held
          key={`${managerId} ${walletId} unreadable`}
          testID={`${name}.unreadable`}
          text={UNREADABLE_TEXT}
          releaseText={RELEASE_UNREADABLE_TEXT}
          onRelease={() =>
            release(() =>
              releaseUnreadableShieldedTransferHold(managerId, {
                walletId,
                acknowledgePossibleExecution: true,
              }),
            )
          }
        />
      ) : null}
      {readFailure === null ? null : (
        <>
          <IdText testID={`${name}.notRead`} style={{ color: palette.muted }}>
            {`Whether an earlier shielded transfer holds this wallet could not be read: ${readFailure}`}
          </IdText>
          <Button
            testID={`${name}.readAgain-button`}
            title="Read again"
            onPress={() => readHold(managerId, walletId)}
          />
        </>
      )}
      {failure?.managerId !== managerId ||
      failure.walletId !== walletId ? null : (
        <IdText
          testID={`${name}.releaseFailed`}
          style={{ color: palette.error }}
        >
          {`It was not released: ${failure.text}`}
        </IdText>
      )}
    </>
  );
}
