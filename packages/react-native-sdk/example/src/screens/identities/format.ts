/**
 * Display helpers of the identities screens: DPP key enum names, Base58 for
 * the identity queries (which take Base58 ids), and the reference apps' own
 * list filters. Presentation only: no SDK rule is decided here.
 */
import type { TrackedAssetLock, UnfinishedAssetLock } from '@dashevo/react-native-sdk';

const KEY_TYPES = [
  'ECDSA_SECP256K1',
  'BLS12_381',
  'ECDSA_HASH160',
  'BIP13_SCRIPT_HASH',
  'EDDSA_25519_HASH160',
];
const PURPOSES = [
  'AUTHENTICATION',
  'ENCRYPTION',
  'DECRYPTION',
  'TRANSFER',
  'SYSTEM',
  'VOTING',
  'OWNER',
];
const SECURITY_LEVELS = ['MASTER', 'CRITICAL', 'HIGH', 'MEDIUM'];

function named(table: readonly string[], value: number | string): string {
  const index = typeof value === 'string' ? Number(value) : value;
  return table[index] ?? `#${value}`;
}

export const keyTypeName = (value: number | string) => named(KEY_TYPES, value);
export const purposeName = (value: number | string) => named(PURPOSES, value);
export const securityLevelName = (value: number | string) =>
  named(SECURITY_LEVELS, value);

const ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

/**
 * Base58 (Bitcoin alphabet) of hex bytes, or the text unchanged when it is
 * not hex: the identity queries take Base58 ids, the session holds hex.
 */
export function base58OfHex(hex: string): string {
  if (hex === '' || hex.length % 2 !== 0 || !/^[0-9a-fA-F]+$/.test(hex)) {
    return hex;
  }
  const bytes: number[] = [];
  for (let index = 0; index < hex.length; index += 2) {
    bytes.push(parseInt(hex.slice(index, index + 2), 16));
  }
  const digits: number[] = [];
  for (const byte of bytes) {
    let carry = byte;
    for (let index = 0; index < digits.length; index++) {
      carry += digits[index] * 256;
      digits[index] = carry % 58;
      carry = Math.floor(carry / 58);
    }
    while (carry > 0) {
      digits.push(carry % 58);
      carry = Math.floor(carry / 58);
    }
  }
  let zeros = '';
  for (const byte of bytes) {
    if (byte !== 0) {
      break;
    }
    zeros += ALPHABET[0];
  }
  return (
    zeros +
    digits
      .reverse()
      .map(digit => ALPHABET[digit])
      .join('')
  );
}

const STATUSES: Record<number, string> = {
  0: 'built',
  1: 'broadcast',
  2: 'InstantSend locked',
  3: 'ChainLocked',
  4: 'consumed',
  5: 'recovered from chain',
  6: 'drain completed',
};
const FUNDING_TYPES: Record<number, string> = {
  0: 'registration',
  1: 'top-up',
  2: 'top-up, no identity bound',
};

export function lockLabel(lock: TrackedAssetLock): string {
  const funding = FUNDING_TYPES[lock.fundingType] ?? `type ${lock.fundingType}`;
  const status = STATUSES[lock.status] ?? `status ${lock.status}`;
  return `${funding}, ${status}, slot ${lock.registrationIndex}, ${lock.outPointTxid.slice(0, 12)}…:${lock.outPointVout}`;
}

export function unfinishedLockLabel(lock: UnfinishedAssetLock): string {
  const funding = FUNDING_TYPES[lock.fundingType] ?? `type ${lock.fundingType}`;
  const status = STATUSES[lock.status] ?? `status ${lock.status}`;
  return `${funding}, ${status}, ${lock.amountDuffs} duffs, ${lock.outPointTxid.slice(0, 12)}…:${lock.outPointVout}`;
}

/** What Rust says takes the lock further, in words. */
export function unfinishedLockStep(lock: UnfinishedAssetLock): string {
  const { kind, identityIndex, identityId } = lock.action;
  const steps: Record<UnfinishedAssetLock['action']['kind'], string> = {
    registerIdentity: `resume the registration at slot ${identityIndex}`,
    registrationSlotTaken: `cannot be resumed: slot ${identityIndex} holds another identity`,
    topUpIdentity: `resume the top-up of ${shortId(identityId ?? '')}`,
    loadIdentity: `load the identity at slot ${identityIndex} first (discoverIdentities, startIndex ${identityIndex})`,
    assignRecipient: 'assign the identity it tops up first',
  };
  return `${steps[kind] ?? kind}${lock.acknowledged ? ' · payment beside it agreed' : ''}`;
}

/**
 * Whether a lock can resume what it funds, as the reference apps list them:
 * the identity recovery funding types (0 to 2) at a live status. The Kotlin
 * SDK lists only such locks; the Swift SDK lists every tracked lock.
 */
export function isResumable(lock: TrackedAssetLock): boolean {
  return (
    lock.fundingType >= 0 &&
    lock.fundingType <= 2 &&
    [0, 1, 2, 3, 5].includes(lock.status)
  );
}

/** A short id for a row: its first and last characters. */
export function shortId(id: string): string {
  return id.length <= 16 ? id : `${id.slice(0, 8)}…${id.slice(-6)}`;
}
