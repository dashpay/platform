/**
 * What the reference apps show at the top of the DashPay tab
 * (`DashPayTabView`, `DashPayTabScreen`), under this tab's home list: the
 * wallet-locked banner with its Unlock, and what the session identity
 * received from contacts.
 *
 * Both are read by a button, as this app makes no call by itself; the apps
 * watch the SDK. The banner shows when the SDK reports a stored seed that is
 * not this wallet's, contact setup being finished, or DashPay setup that
 * waits for an unlock (`walletUnlockStatus`); only the last offers Unlock
 * (`unlockWallet`). What was read for one wallet or identity is not shown
 * for another.
 *
 * testIDs: the flows `dashpayStatus-read` and `dashpayStatus-unlock` (shown
 * with the banner that offers it), `dashpayStatus-banner`,
 * `dashpayStatus-received`, `dashpay.receivedPrivately` (with the `.note` and
 * the read of `UnnamedPayments`).
 */
import React from 'react';
import {
  accountBalances,
  receivedShieldedPayments,
  unlockWallet,
  walletUnlockStatus,
} from '@dashevo/react-native-sdk';
import type {
  AccountBalance,
  ReceivedShieldedPayments,
  WalletUnlockStatus,
} from '@dashevo/react-native-sdk';
import { Section } from '../../components/fields';
import { useScoped, useScopedRead } from '../../scoped';
import { useSession } from '../../session';
import { postQuantumSearches } from '../addresses/postQuantumSearches';
import { Flow, Line, rowsOf } from '../wallet/parts';
import {
  fromContactsText,
  leavesPaymentsOut,
} from '../shielded/receivedPayments';
import { duffsToDash } from '../wallet/walletLogic';
import { UnnamedPayments } from './UnnamedPayments';

/** The account type of the funds a contact's payments arrive in (`AccountTypeTagFFI`). */
const DASHPAY_RECEIVING_FUNDS = 12;

/**
 * What an identity received from contacts, in duffs: the confirmed and
 * unconfirmed balances of its DashPay receiving accounts, as both reference
 * apps add them up. These coins already count in the wallet's Core balance.
 */
export function receivedFromContacts(
  balances: readonly AccountBalance[],
  identityId: string,
): string {
  const own = identityId.toLowerCase();
  return balances
    .filter(
      row =>
        row.typeTag === DASHPAY_RECEIVING_FUNDS &&
        row.userIdentityId.toLowerCase() === own,
    )
    .reduce(
      (sum, row) => sum + BigInt(row.confirmed) + BigInt(row.unconfirmed),
      0n,
    )
    .toString();
}

/** The banner's text, worded as the reference apps word it; `null` for no banner. */
export function unlockBanner(status: WalletUnlockStatus | null): {
  text: string;
  offersUnlock: boolean;
} | null {
  if (status === null) {
    return null;
  }
  if (status.seedMismatch) {
    return {
      text: "Seed verification failed: this wallet's stored seed does not match. DashPay signing is disabled.",
      offersUnlock: false,
    };
  }
  if (status.draining) {
    return { text: 'Finishing contact setup…', offersUnlock: false };
  }
  // The SDK counts operations, not contacts, and does not say of which kind
  // they are: accounts of contacts to build, and requests made with a contact
  // code to check (one whose code ran out waits too). The text names both and
  // no number. Saved names and notes are not in the count, but the same Unlock
  // reads them.
  return status.pendingAccountBuilds > 0
    ? {
        text: 'DashPay setup is waiting: contact accounts to build, or requests from your contact code to check. Unlock finishes it and reads the saved names and notes of contacts.',
        offersUnlock: true,
      }
    : null;
}

export function DashPayStatus() {
  const { managerId, walletId, identityId } = useSession();
  const [status, setStatus] = useScoped<WalletUnlockStatus>(
    `${managerId}\n${walletId}`,
  );
  const [received, setReceived] = useScoped<string>(
    `${managerId}\n${walletId}\n${identityId}`,
  );
  const [receivedPrivately, startRead] = useScopedRead<
    ReceivedShieldedPayments | { failure: string }
  >(`${managerId}\n${walletId}\n${identityId}`);
  // A wallet with no shielded side still has the rest to show
  const readPrivately = () => {
    const setReceivedPrivately = startRead();
    return receivedShieldedPayments(managerId, walletId, identityId).then(
      payments => setReceivedPrivately(payments ?? null),
      (error: Error) => setReceivedPrivately({ failure: error.message }),
    );
  };
  const banner = unlockBanner(status);

  return (
    <Section
      title="DashPay status"
      note="Of the session's wallet and identity. Received privately from contacts: what is not spent of the payments to the private addresses this identity gave its contacts. That does not prove who paid."
      testID="dashpayStatus"
    >
      {banner === null ? null : (
        <Line
          testID="dashpayStatus-banner"
          label="wallet"
          value={banner.text}
        />
      )}
      {banner?.offersUnlock === true ? (
        <Flow
          name="dashpayStatus-unlock"
          title="Unlock"
          run={async () => {
            let unlocked: boolean;
            try {
              unlocked = await unlockWallet(managerId, walletId);
            } finally {
              // Also after a refusal: a seed that is not the wallet's then
              // shows as such in the banner.
              await walletUnlockStatus(managerId, walletId).then(
                after => setStatus(after ?? null),
                () => undefined,
              );
            }
            if (unlocked !== true) {
              throw new Error(
                "this wallet's mnemonic is not on this device, so contact setup cannot be finished here",
              );
            }
            postQuantumSearches.searchAgain(managerId, walletId);
            return unlocked;
          }}
        />
      ) : null}
      <Line
        testID="dashpayStatus-received"
        label="Received from contacts"
        value={received === null ? '-' : `${duffsToDash(received)} DASH`}
      />
      {/* Credits in the identity's own shielded account, never coins: not added
          to the line above. */}
      <Line
        testID="dashpay.receivedPrivately"
        label="Received privately from contacts"
        value={
          receivedPrivately === null
            ? '-'
            : 'failure' in receivedPrivately
            ? `Not known: ${receivedPrivately.failure}`
            : fromContactsText(receivedPrivately)
        }
      />
      {receivedPrivately !== null &&
      !('failure' in receivedPrivately) &&
      leavesPaymentsOut(receivedPrivately) ? (
        <UnnamedPayments
          name="dashpay.receivedPrivately"
          onRead={readPrivately}
        />
      ) : null}
      <Flow
        name="dashpayStatus-read"
        title="Read"
        run={async () => {
          const [unlock, balances] = await Promise.all([
            walletUnlockStatus(managerId, walletId),
            accountBalances(managerId, walletId),
            readPrivately(),
          ]);
          setStatus(unlock ?? null);
          setReceived(
            receivedFromContacts(rowsOf<AccountBalance>(balances), identityId),
          );
          return unlock ?? null;
        }}
      />
    </Section>
  );
}
