/**
 * The keys a new identity registers when this app claims an invitation,
 * reclaims one as a new identity, or creates one from the shielded pool, as
 * both reference apps prepare them before their SDK call: one
 * `provisionNewIdentity` call. The wallet picks the slot and holds it,
 * decides the keys and stores each private key. A claim and a creation from
 * the pool ask for the classical DashPay pair, which the wallet adds only
 * where the network takes it (before protocol version 16). A reclaim asks for
 * none, as in both reference apps: it recovers funds and sends no contact
 * request.
 *
 * This file keeps the result with the manager and wallet it was made under;
 * it picks no slot and holds none. A screen's new preparation replaces its
 * keys: when no claim, reclaim or creation was sent with the replaced ones,
 * their slot is given back first (`releaseProvisionedIdentitySlot`), so the
 * new preparation can take it again and no slot is left unused. No private
 * key reaches JavaScript.
 */
import {
  provisionNewIdentity,
  releaseProvisionedIdentitySlot,
} from '@dashevo/react-native-sdk';
import type { ProvisionedIdentity } from '@dashevo/react-native-sdk';

/** What the prepare steps do, the part they share. */
export const PREPARE_NOTE =
  "This app's step, one package call: provisionNewIdentity. The wallet picks the next slot and holds it, decides the identity's keys and stores each private key. No private key reaches JavaScript.";

/** A provisioned identity, with the manager and wallet it was provisioned under. */
export interface PreparedIdentityKeys extends ProvisionedIdentity {
  managerId: string;
  walletId: string;
}

/**
 * Keys whose slot this app no longer gives back: a claim, reclaim or creation
 * was sent with them (its flow ends the wallet's hold itself when nothing
 * was sent), or the slot was given back already (it may be another
 * provisioning's by now).
 */
const settled = new WeakSet<PreparedIdentityKeys>();

/** Marks the keys as sent: a claim, reclaim or creation at their slot starts now. */
export function markSent(prepared: PreparedIdentityKeys): void {
  settled.add(prepared);
}

/**
 * Gives back the slot of `replaced`, keys a new preparation replaces, when
 * nothing was sent with them; resolves whether it asked the wallet to.
 */
export async function releaseUnsent(replaced: PreparedIdentityKeys | null): Promise<boolean> {
  if (replaced === null || settled.has(replaced)) {
    return false;
  }
  settled.add(replaced);
  await releaseProvisionedIdentitySlot(replaced.managerId, replaced.walletId, replaced.identityIndex);
  return true;
}

/**
 * Provisions a new identity of the wallet, with the classical DashPay pair
 * when `withDashPayPair` and the network takes it, after giving back the
 * slot of the keys it replaces (`replacing`) if they were never sent.
 */
export async function prepareIdentityKeys(
  managerId: string,
  walletId: string,
  options: { withDashPayPair: boolean; replacing: PreparedIdentityKeys | null },
): Promise<PreparedIdentityKeys> {
  await releaseUnsent(options.replacing);
  const provisioned = await provisionNewIdentity(managerId, walletId, {
    withClassicalDashPayKeys: options.withDashPayPair,
  });
  return { ...provisioned, managerId, walletId };
}

/** The prepared keys when they were prepared under the manager and wallet, else `null`. */
export function preparedUnder(
  prepared: PreparedIdentityKeys | null,
  managerId: string,
  walletId: string,
): PreparedIdentityKeys | null {
  return prepared !== null && prepared.managerId === managerId && prepared.walletId === walletId
    ? prepared
    : null;
}
