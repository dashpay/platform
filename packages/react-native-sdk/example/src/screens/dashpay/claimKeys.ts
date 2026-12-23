/**
 * The keys a new identity registers when this app claims an invitation,
 * reclaims one as a new identity, or creates one from the shielded pool,
 * prepared as both reference apps prepare
 * them before their SDK call (SwiftExampleApp `ClaimInvitationSheet` and
 * `ReclaimInvitationSheet` with `IdentityRegistrationKeys`; KotlinExampleApp
 * `ClaimInvitationSheet` and `ReclaimInvitationSheet` with
 * `DashpayKeyProvisioning`), over the identities calls:
 *
 * 1. The slot: the one typed, or the wallet's next unused one, one past the
 *    highest identity index the SDK stored for the wallet
 *    (`storedIdentities`), the slot of every registration lock the SDK still
 *    tracks and has not consumed (`trackedAssetLocks`: a funded registration
 *    that did not finish, which only that slot can resume, even after a
 *    restart) and the slots registrations, claims and reclaims of this
 *    session still hold, else 0. A failed read fails the preparation; it is
 *    never taken as an empty list.
 * 2. The identity's own keys, as Rust decides them for the network's
 *    protocol version, each private key stored by the SDK:
 *    `prepareNewIdentityKeys`, its rows kept unchanged.
 * 3. For a claim or a creation from the pool, and only where that key set's `takesClassicalDashPayKeys`
 *    is `true` (before protocol version 16): the classical DashPay pair at
 *    the two key ids after the own keys, each derived and stored with
 *    `deriveAndStoreIdentityKey` and its row built here. A reclaim adds no
 *    pair, as in both reference apps: it recovers funds and sends no contact
 *    request.
 *
 * The pair's layout is app logic in both reference apps (the Swift app's
 * `makeDashpayKeyPair`, the Kotlin SDK's `RegistrationKeys`), so it lives
 * here, not in the package. No private key reaches JavaScript.
 */
import {
  deriveAndStoreIdentityKey,
  isDashSdkError,
  prepareNewIdentityKeys,
  storedIdentities,
  trackedAssetLocks,
} from '@dashevo/react-native-sdk';
import type { IdentityKey, TrackedAssetLock } from '@dashevo/react-native-sdk';
import {
  DASHPAY_CONTRACT_ID,
  DASHPAY_DOCUMENT_TYPE,
} from '../identities/CreateIdentityScreen';
import { isResumable } from '../identities/format';
import { useIdentitiesState } from '../identities/state';

/** What the prepare steps do, the part they share. */
export const PREPARE_NOTE =
  "This app's step, not a package call: it takes the typed slot or the wallet's next unused one, past its stored identities (storedIdentities) and its unconsumed registration locks (trackedAssetLocks), then the identity's own keys as Rust decides them, each private key stored by the SDK (prepareNewIdentityKeys). No private key reaches JavaScript.";

/** DPP numbers of the classical DashPay pair's keys. */
const ECDSA_SECP256K1 = 0;
const ENCRYPTION = 1;
const DECRYPTION = 2;
const MEDIUM = 3;

/** The pair's purposes, in key id order after the own keys. */
const DASHPAY_PAIR_PURPOSES = [ENCRYPTION, DECRYPTION] as const;

/** The keys of one slot, prepared under one manager and wallet. */
export interface PreparedIdentityKeys {
  managerId: string;
  walletId: string;
  /** The slot the keys were derived at, as `prepareNewIdentityKeys` gave it. */
  identityIndex: number;
  /** The own keys unchanged, then the DashPay pair when it was added. */
  keys: IdentityKey[];
  /** The key set's answer: whether the network takes the classical pair. */
  takesClassicalDashPayKeys: boolean;
  /** Whether the pair follows the own keys in `keys`. */
  dashPayPair: boolean;
}

/** One past the highest used slot, else 0. */
export function nextUnusedSlot(used: readonly number[]): number {
  return used.length === 0 ? 0 : Math.max(...used) + 1;
}

/** The lock's funding type for an identity registration. */
const REGISTRATION_FUNDING = 0;

/**
 * The slots the wallet's tracked registration locks hold: a registration
 * lock not yet consumed (a live status, or recovered from chain) still funds
 * the identity at its `registrationIndex`, and a resume takes only that
 * slot. The Kotlin SDK lists only such live locks; the Swift SDK lists every
 * lock, so the funding type and status are read on both. A read that fails
 * rejects on both platforms, so an empty list is no locks.
 */
export function registrationLockSlots(locks: readonly TrackedAssetLock[]): number[] {
  return locks
    .filter(lock => lock.fundingType === REGISTRATION_FUNDING && isResumable(lock))
    .map(lock => lock.registrationIndex);
}

/** `rows` when the read gave a list; a read that gave none fails the preparation. */
function listed<T>(call: string, rows: T[]): T[] {
  if (!Array.isArray(rows)) {
    throw new Error(`${call} gave no list, so the next unused slot is not known; type a slot`);
  }
  return rows;
}

/**
 * The row of a classical DashPay pair key: secp256k1, MEDIUM, bound to
 * DashPay's `contactRequest` documents.
 */
export function dashPayPairRow(keyId: number, purpose: number, publicKey: string): IdentityKey {
  return {
    keyId,
    keyType: ECDSA_SECP256K1,
    purpose,
    securityLevel: MEDIUM,
    publicKey,
    readOnly: false,
    contractBounds: {
      kind: 'singleContractDocumentType',
      id: DASHPAY_CONTRACT_ID,
      documentTypeName: DASHPAY_DOCUMENT_TYPE,
    },
    totalBudget: null,
    expiresAt: null,
  };
}

/**
 * Prepares the keys of a new identity of the wallet (steps 1 to 3 above).
 * `slot` is the typed slot, `undefined` for the next unused one; `held` are
 * the slots the screen knows to be held besides this module's own.
 */
export async function prepareIdentityKeys(
  managerId: string,
  walletId: string,
  options: {
    slot: number | undefined;
    withDashPayPair: boolean;
    held: readonly number[];
  },
): Promise<PreparedIdentityKeys> {
  let slot = options.slot;
  if (slot === undefined) {
    const [rows, locks] = await Promise.all([
      storedIdentities(managerId, walletId),
      trackedAssetLocks(managerId, walletId),
    ]);
    slot = nextUnusedSlot([
      ...listed('storedIdentities', rows).map(row => row.identityIndex),
      ...registrationLockSlots(listed('trackedAssetLocks', locks)),
      ...options.held,
      ...heldSlots(managerId, walletId),
    ]);
  }
  const keySet = await prepareNewIdentityKeys(managerId, walletId, slot);
  const keys = [...keySet.keys];
  const dashPayPair = options.withDashPayPair && keySet.takesClassicalDashPayKeys;
  if (dashPayPair) {
    // Rust numbers the own keys from 0, so the pair starts at their count.
    const firstKeyId = keySet.keys.length;
    for (const [offset, purpose] of DASHPAY_PAIR_PURPOSES.entries()) {
      const keyId = firstKeyId + offset;
      const derived = await deriveAndStoreIdentityKey(managerId, walletId, {
        identityIndex: keySet.identityIndex,
        keyId,
        keyType: ECDSA_SECP256K1,
        purpose,
        securityLevel: MEDIUM,
      });
      keys.push(dashPayPairRow(keyId, purpose, derived.publicKey));
    }
  }
  return {
    managerId,
    walletId,
    identityIndex: keySet.identityIndex,
    keys,
    takesClassicalDashPayKeys: keySet.takesClassicalDashPayKeys,
    dashPayPair,
  };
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

/**
 * The slots registrations started on the Identities screens still hold for
 * the wallet: a registration's identity is stored only once Platform
 * accepts it.
 */
export function useRegisteringSlots(managerId: string, walletId: string): number[] {
  const { registrations } = useIdentitiesState();
  return registrations
    .filter(
      entry =>
        entry.phase === 'registering' &&
        entry.managerId === managerId &&
        entry.walletId === walletId,
    )
    .map(entry => entry.identityIndex);
}

/** Slots claims, reclaims and creations from the pool of this session hold while they run. */
const held: { managerId: string; walletId: string; identityIndex: number }[] = [];

/** The slots of the wallet that those calls still running hold. */
export function heldSlots(managerId: string, walletId: string): number[] {
  return held
    .filter(entry => entry.managerId === managerId && entry.walletId === walletId)
    .map(entry => entry.identityIndex);
}

/**
 * Runs a call that registers an identity at the slot, holding
 * the slot until it settles, so another preparation does not pick it before
 * the SDK stores the identity. Returns or rethrows what the call did.
 *
 * With `keepIfMaybeSent`, a call that may have been sent (`delivery`
 * `maybeSent`) keeps its slot for the rest of the session: its identity may
 * exist already, and registering the same keys again would be refused at a
 * cost. KotlinExampleApp holds the slot of an unconfirmed creation the same way.
 */
export async function holdingSlot<T>(
  managerId: string,
  walletId: string,
  identityIndex: number,
  run: () => Promise<T>,
  { keepIfMaybeSent = false }: { keepIfMaybeSent?: boolean } = {},
): Promise<T> {
  const entry = { managerId, walletId, identityIndex };
  held.push(entry);
  let keep = false;
  try {
    return await run();
  } catch (error) {
    keep = keepIfMaybeSent && isDashSdkError(error) && error.delivery === 'maybeSent';
    throw error;
  } finally {
    if (!keep) {
      held.splice(held.indexOf(entry), 1);
    }
  }
}
