/**
 * What the session identity was paid privately, as a tip or by a contact, and
 * the way to make it part of the wallet's shielded balance, as the identity's
 * page of the reference apps offers it (`PrivateBalanceSection`). Both are read
 * by a button, as this app makes no call by itself.
 *
 * testIDs: `identity.privateBalance`, `identity.privateBalance.reserved`,
 * `identity.privateBalance.belowFee`,
 * `privateBalance.move.amount`, `privateBalance.move.rest`, and the flows
 * `identity.privateBalance.read` and `identity.privateBalance.move`. While a move
 * runs: `identity.privateBalance.moving`. While one may have been sent:
 * `identity.privateBalance.held` with `identity.privateBalance.release-button`.
 */
import React, { useState } from 'react';
import {
  receivedShieldedPayments,
  shieldedBalance,
  shieldedIdentityBalance,
} from '@dashevo/react-native-sdk';
import type {
  ReceivedShieldedPayments,
  ShieldedIdentityBalance,
} from '@dashevo/react-native-sdk';
import { Button, Section } from '../../components/fields';
import { IdText } from '../../components/identified';
import { useScoped } from '../../scoped';
import { usePalette } from '../../theme';
import { Flow, Line } from '../wallet/parts';
import {
  balanceText,
  belowFeeText,
  creditsToDash,
  movePrivateBalance,
  releaseMove,
  reservedText,
  useMoves,
} from './receivedPayments';

interface Read {
  balance: ShieldedIdentityBalance;
  received: ReceivedShieldedPayments;
  /** What an unsettled payment holds of it, not in the balance, as text. */
  reserved: string | null;
}

export function PrivateBalance({
  managerId,
  walletId,
  identityId,
}: {
  managerId: string;
  walletId: string;
  identityId: string;
}) {
  const palette = usePalette();
  const { current: move, generation } = useMoves(walletId);
  // A move drops what was read before it, and so does a release: the next one
  // sends what the wallet says after it.
  const [read, setRead] = useScoped<Read>(
    `${managerId}\n${walletId}\n${identityId}\n${generation}`,
  );
  const [isReading, setIsReading] = useState(false);
  const balance = read?.balance ?? null;
  const received = read?.received ?? null;
  const reserved = read?.reserved ?? null;
  const belowFee = belowFeeText(balance, received);
  const movable =
    balance?.kind === 'available' && (received?.movableCredits ?? '0') !== '0'
      ? {
          account: balance.account,
          amount: received!.movableCredits,
          rest: (
            BigInt(balance.credits) - BigInt(received!.movableCredits)
          ).toString(),
        }
      : null;

  const readAll = async () => {
    const readBalance = () =>
      shieldedIdentityBalance(managerId, walletId, identityId);
    const before = await readBalance();
    const nextReceived = await receivedShieldedPayments(
      managerId,
      walletId,
      identityId,
    );
    const wallet = await shieldedBalance(managerId, walletId);
    const nextBalance = await readBalance();
    // Several reads: only of one moment do they say what stays and what the fee takes
    if (
      balanceText(before) !== balanceText(nextBalance) ||
      (nextBalance.kind === 'available' &&
        BigInt(nextReceived.movableCredits) > BigInt(nextBalance.credits))
    ) {
      throw new Error('The balance changed while it was read. Read it again.');
    }
    setRead({
      balance: nextBalance,
      received: nextReceived,
      reserved:
        nextBalance.kind === 'available'
          ? reservedText(wallet?.state, nextBalance.account)
          : null,
    });
    return nextBalance;
  };
  // One at a time, and nothing is offered from the last one meanwhile, nor after
  // one that failed
  const readAgain = async () => {
    setRead(null);
    setIsReading(true);
    try {
      return await readAll();
    } finally {
      setIsReading(false);
    }
  };

  return (
    <Section
      title="Private balance"
      note="What the session identity was paid privately, as a tip or by a contact. It is not part of the wallet's shielded balance."
    >
      <Line
        testID="identity.privateBalance"
        label="Private balance"
        value={balanceText(balance)}
      />
      {reserved === null ? null : (
        <Line
          testID="identity.privateBalance.reserved"
          label="Held by a payment that is not settled yet"
          value={reserved}
        />
      )}
      {belowFee === null ? null : (
        <Line
          testID="identity.privateBalance.belowFee"
          label="Move"
          value={belowFee}
        />
      )}
      {movable === null ? null : (
        <>
          <Line
            testID="privateBalance.move.amount"
            label="Arrives"
            value={creditsToDash(movable.amount)}
          />
          <Line
            testID="privateBalance.move.rest"
            label="Fee, and payments that stay here"
            value={creditsToDash(movable.rest)}
          />
        </>
      )}
      <Flow
        name="identity.privateBalance.read"
        title="Read"
        disabled={isReading}
        run={readAgain}
      />
      {move?.kind === 'running' ? (
        <IdText
          testID="identity.privateBalance.moving"
          style={{ color: palette.running }}
        >
          {`A private payment of ${creditsToDash(
            move.amount,
          )} to the wallet's shielded balance is being sent.`}
        </IdText>
      ) : null}
      {move?.kind === 'held' ? (
        <>
          <IdText
            testID="identity.privateBalance.held"
            style={{ color: palette.error }}
          >
            {`The private payment of ${creditsToDash(
              move.amount,
            )} to the wallet's shielded balance${
              move.refusal === null
                ? ' may have gone through.'
                : `: ${move.refusal}`
            } (${
              move.message
            }) Check the shielded activity after a sync: no other move starts until this one is released.`}
          </IdText>
          <Button
            testID="identity.privateBalance.release-button"
            title="Payment checked in history, release"
            onPress={() => releaseMove(walletId)}
          />
        </>
      ) : null}
      <Flow
        name="identity.privateBalance.move"
        title="Move to the wallet's shielded balance"
        pays
        disabled={movable === null || move !== null}
        run={async () => {
          if (movable === null) {
            throw new Error('Nothing to move was read.');
          }
          await movePrivateBalance({
            managerId,
            walletId,
            identityId,
            account: movable.account,
            amount: movable.amount,
          });
          return `${creditsToDash(
            movable.amount,
          )} moved. A shielded sync shows it in the wallet's shielded balance.`;
        }}
      />
    </Section>
  );
}
