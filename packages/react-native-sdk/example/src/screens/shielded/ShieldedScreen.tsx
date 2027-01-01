/**
 * The shielded pool: binding accounts and the sync loop, balances,
 * activity (rows with their detail, as the reference apps list it) and
 * addresses, shielded tips, transfers and shielding.
 */
import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  bindShielded,
  parseShieldedTipAmount,
  prepareShieldedIdentityAddress,
  receivedShieldedPayments,
  reviewShieldedTip,
  sendShieldedTip,
  sendShieldedTipWithWaitResult,
  setShieldedSyncInterval,
  shieldedActivity,
  shieldedBalance,
  shieldedDefaultAddress,
  shieldedIdentityBalance,
  shieldedTransfer,
  shieldedTransferWithWaitResult,
  shieldFromIdentity,
  shieldFromIdentityWithWaitResult,
  shieldFromPlatformAddress,
  startShieldedSync,
  stopShieldedSync,
  syncShieldedNow,
} from '@dashevo/react-native-sdk';
import type {
  ReceivedShieldedPayments,
  SendShieldedTipArgs,
  ShieldedActivityEntry,
  ShieldedTipRecipient,
  ShieldedTipSource,
  ShieldedTransferArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import {
  jsonArg,
  numberListArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useScopedRead } from '../../scoped';
import { useSession } from '../../session';
import { thenAskShown } from '../dashpay/contactRequestWatch';
import { PrivateBalance } from './PrivateBalance';
import {
  NEEDS_OTHERS_NOTE,
  originOfEntry,
  originsOf,
  originText,
  spentText,
} from './receivedPayments';
import { Rows, rowsOf, short } from './Rows';
import { ShieldedTransferHoldNotice } from './ShieldedTransferHoldNotice';
import { isHeld, thenReadHold, useWalletHold } from './shieldedTransferHolds';

/**
 * An activity entry's line: status, direction and kind as the SDK numbers them,
 * and for a private payment the session identity received whose address was paid.
 */
function activityLabel(
  entry: ShieldedActivityEntry,
  origins: ReadonlyMap<string, string>,
): string {
  const origin = originOfEntry(origins, entry);
  return [
    `#${entry.account} ${entry.amount} credits, status ${entry.status}, kind ${
      entry.kind
    }, direction ${entry.direction}, ${short(entry.entryId)}`,
    ...(origin === null ? [] : [origin]),
  ].join(', ');
}

const SOURCE_KINDS = ['account', 'identity'] as const;

export function ShieldedScreen() {
  const { managerId, walletId, identityId } = useSession();
  const walletHold = useWalletHold(managerId, walletId);
  /** Makes a call that can change what holds the wallet, or what the wallet can say of it. */
  const thenRead = <T,>(call: () => Promise<T>) =>
    thenReadHold(managerId, walletId, call);

  const [bindAccounts, setBindAccounts] = useState('');
  const [syncSeconds, setSyncSeconds] = useState('');
  const [defaultAddressAccount, setDefaultAddressAccount] = useState('');
  const [activity, setActivity] = useState<ShieldedActivityEntry[]>([]);
  const [received, startRead] = useScopedRead<ReceivedShieldedPayments>(
    `${managerId}\n${walletId}\n${identityId}`,
  );
  const origins = useMemo(() => originsOf(received), [received]);
  const readReceived = async () => {
    const setReceived = startRead();
    const answer = await receivedShieldedPayments(
      managerId,
      walletId,
      identityId,
    );
    setReceived(answer);
    return answer;
  };

  const [amountText, setAmountText] = useState('');
  const [reviewUsername, setReviewUsername] = useState('');
  const [reviewContactIdentityId, setReviewContactIdentityId] = useState('');

  const [tipSourceKind, setTipSourceKind] =
    useState<ShieldedTipSource['kind']>('account');
  const [tipSourceAccount, setTipSourceAccount] = useState('');
  const [tipUsername, setTipUsername] = useState('');
  const [tipExpectedRecipient, setTipExpectedRecipient] = useState('');
  const [tipContactIdentityId, setTipContactIdentityId] = useState('');
  const [tipAmount, setTipAmount] = useState('');
  const [tipMemo, setTipMemo] = useState('');

  const [transferAccount, setTransferAccount] = useState('');
  const [transferRecipient, setTransferRecipient] = useState('');
  const [transferAmount, setTransferAmount] = useState('');
  const [transferMemo, setTransferMemo] = useState('');

  const [platformShieldedAccount, setPlatformShieldedAccount] = useState('');
  const [platformPaymentAccount, setPlatformPaymentAccount] = useState('');
  const [platformAmount, setPlatformAmount] = useState('');

  const [identityShieldedAccount, setIdentityShieldedAccount] = useState('');
  const [identityAmount, setIdentityAmount] = useState('');

  const tipSource: ShieldedTipSource =
    tipSourceKind === 'identity'
      ? { kind: 'identity', identityId }
      : withoutOmitted({
          kind: 'account',
          account: requiredNumberArg(tipSourceAccount),
        });

  // A review answers for the payer it was read for: another payer drops it,
  // the recipient it filled and a review still running.
  const payer = JSON.stringify(tipSource);
  const reviewPayer = useRef(payer);
  const [reviewClears, setReviewClears] = useState(0);
  const reviewEpoch = useRef(0);
  useEffect(() => {
    if (reviewPayer.current === payer) {
      return;
    }
    reviewPayer.current = payer;
    // At once: a review that settles before `clearKey` renders is dropped too.
    reviewEpoch.current += 1;
    setReviewClears(clears => clears + 1);
    setTipExpectedRecipient('');
  }, [payer]);

  // What the fields describe, for a call and its `...WithWaitResult` form.
  const tipArgs = () =>
    withoutOmitted<SendShieldedTipArgs>({
      walletId,
      source: tipSource,
      username: tipUsername,
      expectedRecipient: jsonArg(tipExpectedRecipient) as ShieldedTipRecipient,
      contactIdentityId: optionalText(tipContactIdentityId),
      amount: tipAmount,
      memo: optionalText(tipMemo),
    });
  const transferArgs = () =>
    withoutOmitted<ShieldedTransferArgs>({
      walletId,
      account: requiredNumberArg(transferAccount),
      recipient: transferRecipient,
      amount: transferAmount,
      memo: optionalText(transferMemo),
    });
  const shieldFromIdentityArgs = () =>
    withoutOmitted({
      walletId,
      shieldedAccount: requiredNumberArg(identityShieldedAccount),
      identityId,
      amount: identityAmount,
    });

  return (
    <>
      <Section
        title="Accounts and sync"
        note="configureShielded (Wallet tab) opens the shielded store first. The sync's events show in addListener on the Wallet tab."
      />

      <Action
        call="bindShielded"
        note="Uses managerId and walletId. Reads the stored mnemonic."
        run={() =>
          thenRead(() =>
            bindShielded(managerId, walletId, numberListArg(bindAccounts)),
          )
        }
      >
        <TextField
          testID="bindShielded-accounts-input"
          label="accounts (0, 1 or a JSON array such as [0]; empty: passed as undefined)"
          value={bindAccounts}
          onChangeText={setBindAccounts}
        />
      </Action>

      <Action
        call="startShieldedSync"
        note="Uses managerId."
        run={() => startShieldedSync(managerId)}
      />

      <Action
        call="stopShieldedSync"
        note="Uses managerId."
        run={() => stopShieldedSync(managerId)}
      />

      <Action
        call="setShieldedSyncInterval"
        note="Uses managerId."
        run={() => setShieldedSyncInterval(managerId, syncSeconds)}
      >
        <TextField
          testID="setShieldedSyncInterval-seconds-input"
          label="seconds (a decimal string, passed as typed)"
          value={syncSeconds}
          onChangeText={setSyncSeconds}
        />
      </Action>

      <Action
        call="syncShieldedNow"
        note="Uses managerId. Resolves when the pass ends."
        run={() =>
          thenRead(() => thenAskShown(() => syncShieldedNow(managerId)))
        }
      />

      <Section
        title="Balances, activity and addresses"
        note="Local reads, except prepareShieldedIdentityAddress, which derives keys and adds the account to the scan."
      />

      <Action
        call="shieldedBalance"
        note="Uses managerId and walletId. null until Rust has emitted an update."
        run={() => shieldedBalance(managerId, walletId)}
      />

      <Action
        call="shieldedActivity"
        note="Uses managerId and walletId. Where the outcome of an earlier payment is read. Status 0 pending, 1 confirmed, 2 failed. A row opens its detail."
        run={() => shieldedActivity(managerId, walletId)}
        onSuccess={value => setActivity(rowsOf<ShieldedActivityEntry>(value))}
      />
      <Rows
        list="shieldedActivity"
        title="Activity entry"
        rows={activity}
        label={entry => activityLabel(entry, origins)}
      />

      <Action
        call="shieldedDefaultAddress"
        note="Uses managerId and walletId. null when the account is not bound."
        run={() =>
          shieldedDefaultAddress(
            managerId,
            walletId,
            requiredNumberArg(defaultAddressAccount),
          )
        }
      >
        <TextField
          testID="shieldedDefaultAddress-account-input"
          label="account (empty: passed as undefined)"
          value={defaultAddressAccount}
          onChangeText={setDefaultAddressAccount}
        />
      </Action>

      <Action
        call="prepareShieldedIdentityAddress"
        note="Uses managerId, walletId and identityId. Reads the stored mnemonic."
        run={() =>
          prepareShieldedIdentityAddress(managerId, walletId, identityId)
        }
      />

      <Action
        call="shieldedIdentityBalance"
        note="Uses managerId, walletId and identityId."
        run={() => shieldedIdentityBalance(managerId, walletId, identityId)}
      />

      <Action
        call="receivedShieldedPayments"
        note="Uses managerId, walletId and identityId. What the identity was paid in its own shielded account. The activity entries above then say whose address was paid, which does not prove who paid."
        run={readReceived}
      />
      <Rows
        list="receivedShieldedPayments"
        title="Private payment"
        rows={received?.payments ?? []}
        label={payment =>
          `${payment.credits} credits ${originText(payment.paidTo)}${spentText(
            payment,
          )}${
            payment.needsOthersToSpend && !payment.isSpent
              ? `. ${NEEDS_OTHERS_NOTE}`
              : ''
          }`
        }
      />

      <PrivateBalance
        managerId={managerId}
        walletId={walletId}
        identityId={identityId}
        walletHold={walletHold}
      />

      <Section
        title="Shielded tips"
        note="parseShieldedTipAmount fills sendShieldedTip's amount, and reviewShieldedTip its expectedRecipient. Both stay editable."
      />

      <Action
        call="parseShieldedTipAmount"
        note="Uses managerId (Android only; iOS ignores it). Fills sendShieldedTip's amount."
        run={() => parseShieldedTipAmount(managerId, amountText)}
        onSuccess={setTipAmount}
      >
        <TextField
          testID="parseShieldedTipAmount-text-input"
          label="text (in DASH, passed as typed)"
          value={amountText}
          onChangeText={setAmountText}
          placeholder="0.5"
        />
      </Action>

      <Action
        call="reviewShieldedTip"
        note="Uses managerId and walletId, and sendShieldedTip's source (the payer whose history is read). Moves no funds. Fills sendShieldedTip's expectedRecipient with the recipient returned. Changing the source clears both."
        clearKey={reviewClears}
        clearEpoch={reviewEpoch}
        run={() =>
          reviewShieldedTip(
            managerId,
            walletId,
            tipSource,
            reviewUsername,
            optionalText(reviewContactIdentityId),
          )
        }
        onSuccess={review => {
          if (review?.recipient) {
            // One line: the field is a single-line input.
            setTipExpectedRecipient(JSON.stringify(review.recipient));
          }
        }}
      >
        <TextField
          testID="reviewShieldedTip-username-input"
          label="username"
          value={reviewUsername}
          onChangeText={setReviewUsername}
          placeholder="alice or alice.dash"
        />
        <TextField
          testID="reviewShieldedTip-contactIdentityId-input"
          label="contactIdentityId (empty: left out)"
          value={reviewContactIdentityId}
          onChangeText={setReviewContactIdentityId}
        />
      </Action>

      <Action
        call="sendShieldedTip"
        note="Uses managerId and walletId, and identityId for the source identity. Reads the stored mnemonic. A maybeSent rejection may still execute: do not send it again. Wallet code 85 sent nothing."
        run={() =>
          thenRead(() => sendShieldedTip(managerId, tipArgs()))
        }
      >
        <ChoiceField
          testID="sendShieldedTip-sourceKind"
          label="source.kind (identity: { kind, identityId } with identityId)"
          options={SOURCE_KINDS}
          value={tipSourceKind}
          onChange={setTipSourceKind}
        />
        <TextField
          testID="sendShieldedTip-sourceAccount-input"
          label="source.account (used when source.kind is account; empty: left out)"
          value={tipSourceAccount}
          onChangeText={setTipSourceAccount}
        />
        <TextField
          testID="sendShieldedTip-username-input"
          label="username"
          value={tipUsername}
          onChangeText={setTipUsername}
          placeholder="alice or alice.dash"
        />
        <TextField
          testID="sendShieldedTip-expectedRecipient-input"
          label="expectedRecipient (required; JSON; text that is not JSON is passed as text; empty: left out, which the module refuses)"
          value={tipExpectedRecipient}
          onChangeText={setTipExpectedRecipient}
          placeholder='{"identityId": "…", "address": "…"}'
        />
        <TextField
          testID="sendShieldedTip-contactIdentityId-input"
          label="contactIdentityId (empty: left out)"
          value={tipContactIdentityId}
          onChangeText={setTipContactIdentityId}
        />
        <TextField
          testID="sendShieldedTip-amount-input"
          label="amount (credits, a decimal string, passed as typed)"
          value={tipAmount}
          onChangeText={setTipAmount}
        />
        <TextField
          testID="sendShieldedTip-memo-input"
          label="memo (empty: left out)"
          value={tipMemo}
          onChangeText={setTipMemo}
        />
      </Action>

      <Action
        call="sendShieldedTipWithWaitResult"
        note="The same tip with the fields above, returning the evidence of its wait (one step, shielded_transfer). It is a tip of its own and pays again: press one of the two. A maybeSent rejection may still execute and keeps its notes reserved: never send it again."
        run={() =>
          thenRead(() => sendShieldedTipWithWaitResult(managerId, tipArgs()))
        }
      />

      <Section
        title="Transfers and shielding"
        note="Amounts are credits as decimal strings: 10^11 credits are one DASH. While an earlier shielded transfer holds the wallet, it stands here, and the two buttons of a shielded transfer are off. Press syncShieldedNow to settle it."
      >
        <ShieldedTransferHoldNotice
          name="shieldedTransfer"
          managerId={managerId}
          walletId={walletId}
          walletHold={walletHold}
        />
      </Section>

      <Action
        call="shieldedTransfer"
        note="Uses managerId and walletId. Reads the stored mnemonic."
        disabled={isHeld(walletHold)}
        run={() => thenRead(() => shieldedTransfer(managerId, transferArgs()))}
      >
        <TextField
          testID="shieldedTransfer-account-input"
          label="account (empty: left out)"
          value={transferAccount}
          onChangeText={setTransferAccount}
        />
        <TextField
          testID="shieldedTransfer-recipient-input"
          label="recipient (raw 43-byte shielded address, hex)"
          value={transferRecipient}
          onChangeText={setTransferRecipient}
        />
        <TextField
          testID="shieldedTransfer-amount-input"
          label="amount (credits, passed as typed)"
          value={transferAmount}
          onChangeText={setTransferAmount}
        />
        <TextField
          testID="shieldedTransfer-memo-input"
          label="memo (empty: left out)"
          value={transferMemo}
          onChangeText={setTransferMemo}
        />
      </Action>

      <Action
        call="shieldedTransferWithWaitResult"
        note="The same transfer with the fields above, returning the evidence of its wait (one step, shielded_transfer). It is a transfer of its own: press one of the two."
        disabled={isHeld(walletHold)}
        run={() =>
          thenRead(() => shieldedTransferWithWaitResult(managerId, transferArgs()))
        }
      />

      <Action
        call="shieldFromPlatformAddress"
        note="Uses managerId and walletId. Rust picks the account's Platform addresses, post-quantum ones included."
        run={() =>
          thenRead(() =>
            shieldFromPlatformAddress(
              managerId,
              withoutOmitted({
                walletId,
                shieldedAccount: requiredNumberArg(platformShieldedAccount),
                paymentAccount: requiredNumberArg(platformPaymentAccount),
                amount: platformAmount,
              }),
            ),
          )
        }
      >
        <TextField
          testID="shieldFromPlatformAddress-shieldedAccount-input"
          label="shieldedAccount (empty: left out)"
          value={platformShieldedAccount}
          onChangeText={setPlatformShieldedAccount}
        />
        <TextField
          testID="shieldFromPlatformAddress-paymentAccount-input"
          label="paymentAccount (empty: left out)"
          value={platformPaymentAccount}
          onChangeText={setPlatformPaymentAccount}
        />
        <TextField
          testID="shieldFromPlatformAddress-amount-input"
          label="amount (credits, passed as typed)"
          value={platformAmount}
          onChangeText={setPlatformAmount}
        />
      </Action>

      <Action
        call="shieldFromIdentity"
        note="Uses managerId, walletId and identityId (the identity debited)."
        run={() =>
          thenRead(() => shieldFromIdentity(managerId, shieldFromIdentityArgs()))
        }
      >
        <TextField
          testID="shieldFromIdentity-shieldedAccount-input"
          label="shieldedAccount (empty: left out)"
          value={identityShieldedAccount}
          onChangeText={setIdentityShieldedAccount}
        />
        <TextField
          testID="shieldFromIdentity-amount-input"
          label="amount (credits, passed as typed)"
          value={identityAmount}
          onChangeText={setIdentityAmount}
        />
      </Action>

      <Action
        call="shieldFromIdentityWithWaitResult"
        note="The same shield with the fields above, returning the identity's balance with the evidence of its wait (one step, shield_from_identity: waited, or absent with provedByLaterRead or effectProvedByLaterRead when its wait returned nothing and a proved block holds the shield, or only its nonce and nullifiers show it). It debits the identity again: press one of the two. One that may have been sent is a pending operation (Wallets > Pending operations) until its outcome is known."
        run={() =>
          thenRead(() =>
            shieldFromIdentityWithWaitResult(managerId, shieldFromIdentityArgs()),
          )
        }
      />
    </>
  );
}
