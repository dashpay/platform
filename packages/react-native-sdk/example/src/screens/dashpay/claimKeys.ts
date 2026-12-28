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
 * it picks no slot and holds none. A slot nothing will be sent at is given
 * back (`releaseProvisionedIdentitySlot`), so the next provisioning takes it
 * again: when a screen's next preparation replaces its keys, when a press is
 * overtaken by a later one, and when the screen goes away. A release that
 * fails is tried again at the screen's next preparation and when it goes
 * away. Keys a claim, reclaim or creation was sent with are never given back:
 * that flow ends the wallet's hold itself when nothing was sent. No private
 * key reaches JavaScript.
 */
import { useCallback, useEffect, useRef } from 'react';
import {
  provisionNewIdentity,
  releaseProvisionedIdentitySlot,
} from '@dashevo/react-native-sdk';
import type { ProvisionedIdentity } from '@dashevo/react-native-sdk';

/** What the prepare steps do, the part they share. */
export const PREPARE_NOTE =
  "This app's step, one package call: provisionNewIdentity. The wallet picks the lowest free slot and holds it, decides the identity's keys and stores each private key. No private key reaches JavaScript.";

/** A provisioned identity, with the manager and wallet it was provisioned under. */
export interface PreparedIdentityKeys extends ProvisionedIdentity {
  managerId: string;
  walletId: string;
}

/** Keys a claim, reclaim or creation was sent with. */
const sent = new WeakSet<PreparedIdentityKeys>();

/**
 * Keys whose slot the wallet gave back: it may be another provisioning's by
 * now, so it is never released again for them. Added only once the release
 * succeeded.
 */
const givenBack = new WeakSet<PreparedIdentityKeys>();

/** The release in flight for keys, which a second request for them waits on instead of releasing again. */
const releasing = new WeakMap<PreparedIdentityKeys, Promise<boolean>>();

/** Keys this app no longer offers: their slot was given back, or is to be. */
const withdrawn = new WeakSet<PreparedIdentityKeys>();

/**
 * Marks the keys as sent: a claim, reclaim or creation at their slot starts
 * now. Call it once the call's arguments are built, right before the call,
 * so an argument this app cannot build leaves the keys unsent and their slot
 * to give back.
 */
export function markSent(prepared: PreparedIdentityKeys): void {
  sent.add(prepared);
}

/**
 * Withdraws keys a flow at their slot used up: it succeeded, or it sent
 * nothing and the wallet gave the slot back. A retry needs a new preparation.
 */
export function markSpent(prepared: PreparedIdentityKeys): void {
  withdrawn.add(prepared);
}

/** Whether the keys are withdrawn, their slot used up, given back or to be: they are not offered again. */
export function isWithdrawn(prepared: PreparedIdentityKeys): boolean {
  return withdrawn.has(prepared);
}

/**
 * Gives back the slot of `prepared` when nothing was sent with them and the
 * wallet did not give it back already; resolves whether the wallet was asked
 * to. A release that rejects leaves the keys unreleased, to try again; one in
 * flight is waited on, never repeated.
 */
export function releaseUnsent(prepared: PreparedIdentityKeys | null): Promise<boolean> {
  if (prepared === null || sent.has(prepared) || givenBack.has(prepared)) {
    return Promise.resolve(false);
  }
  withdrawn.add(prepared);
  const running = releasing.get(prepared);
  if (running !== undefined) {
    return running;
  }
  const release = releaseProvisionedIdentitySlot(
    prepared.managerId,
    prepared.walletId,
    prepared.identityIndex,
  )
    .then(() => {
      givenBack.add(prepared);
      return true;
    })
    .finally(() => releasing.delete(prepared));
  releasing.set(prepared, release);
  return release;
}

/**
 * Provisions a new identity of the wallet, with the classical DashPay pair
 * when `withDashPayPair` and the network takes it.
 */
export async function prepareIdentityKeys(
  managerId: string,
  walletId: string,
  options: { withDashPayPair: boolean },
): Promise<PreparedIdentityKeys> {
  const provisioned = await provisionNewIdentity(managerId, walletId, {
    withClassicalDashPayKeys: options.withDashPayPair,
  });
  return { ...provisioned, managerId, walletId };
}

/**
 * The presses of one screen's prepare step. Each press gives back the slot
 * of the screen's last keys when nothing was sent with them, then provisions
 * anew. Only the last press's keys are kept: keys of an earlier press that
 * ends after a later one started, and keys that arrive after the screen went
 * away, are withdrawn at once (see {@link isWithdrawn}) and their slot given
 * back. When the screen goes away, the slot of its last unsent keys is given
 * back too.
 *
 * A release that fails does not stop the press: the keys stay owed, and every
 * later press and the screen's going away try again, until the release
 * succeeds or the keys turn out sent or given back.
 */
export function usePrepareIdentityKeys(): (
  managerId: string,
  walletId: string,
  options: { withDashPayPair: boolean },
) => Promise<PreparedIdentityKeys> {
  const presses = useRef(0);
  const last = useRef<PreparedIdentityKeys | null>(null);
  const owed = useRef(new Set<PreparedIdentityKeys>());
  const mounted = useRef(false);

  // Gives back the owed slots and `more`; those whose release fails stay owed.
  const giveBack = useCallback(async (more: PreparedIdentityKeys | null) => {
    if (more !== null) {
      owed.current.add(more);
    }
    for (const keys of [...owed.current]) {
      try {
        await releaseUnsent(keys);
        owed.current.delete(keys);
      } catch {
        // Still held: tried again by the next press or when the screen goes.
      }
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      const left = last.current;
      last.current = null;
      giveBack(left);
    };
  }, [giveBack]);

  return useCallback(
    async (managerId, walletId, options) => {
      presses.current += 1;
      const press = presses.current;
      const replaced = last.current;
      last.current = null;
      await giveBack(replaced);
      const prepared = await prepareIdentityKeys(managerId, walletId, options);
      if (mounted.current && press === presses.current) {
        last.current = prepared;
      } else {
        withdrawn.add(prepared);
        await giveBack(prepared);
      }
      return prepared;
    },
    [giveBack],
  );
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
