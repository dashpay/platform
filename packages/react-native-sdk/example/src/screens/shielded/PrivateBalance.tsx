/**
 * What the session identity was paid privately, as a tip or by a contact, and
 * the way to make it part of the wallet's shielded balance, as the identity's
 * page of the reference apps offers it (`PrivateBalanceSection`). Both are read
 * by a button, as this app makes no call by itself.
 *
 * testIDs: `identity.privateBalance`, `identity.privateBalance.belowFee`,
 * `privateBalance.move.amount`, `privateBalance.move.rest`, and the flows
 * `identity.privateBalance.read` and `identity.privateBalance.move`. While a move
 * may have been sent: `identity.privateBalance.held` with
 * `identity.privateBalance.release-button`.
 */
import React from 'react';
import {
  receivedShieldedPayments,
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
  useMove,
} from './receivedPayments';

interface Read {
  balance: ShieldedIdentityBalance;
  received: ReceivedShieldedPayments;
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
  const [read, setRead] = useScoped<Read>(
    `${managerId}\n${walletId}\n${identityId}`,
  );
  const move = useMove(walletId);
  const balance = read?.balance ?? null;
  const received = read?.received ?? null;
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

  const readAgain = async () => {
    const [nextBalance, nextReceived] = await Promise.all([
      shieldedIdentityBalance(managerId, walletId, identityId),
      receivedShieldedPayments(managerId, walletId, identityId),
    ]);
    setRead({ balance: nextBalance, received: nextReceived });
    return nextBalance;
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
            label="Fee, and payments not worth moving"
            value={creditsToDash(movable.rest)}
          />
        </>
      )}
      <Flow name="identity.privateBalance.read" title="Read" run={readAgain} />
      {move?.kind === 'held' ? (
        <>
          <IdText
            testID="identity.privateBalance.held"
            style={{ color: palette.error }}
          >
            {`${
              move.refusal ?? 'The private payment may have gone through.'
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
        disabled={movable === null || move !== undefined}
        run={async () => {
          if (movable === null) {
            throw new Error('Nothing to move was read.');
          }
          await movePrivateBalance({
            managerId,
            walletId,
            account: movable.account,
            amount: movable.amount,
          });
          setRead(null);
          return `${creditsToDash(
            movable.amount,
          )} moved. A shielded sync shows it in the wallet's shielded balance.`;
        }}
      />
    </Section>
  );
}
