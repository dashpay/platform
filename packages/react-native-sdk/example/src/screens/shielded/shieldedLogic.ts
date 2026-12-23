/**
 * The app logic of the shielded screens: the parts the reference apps
 * (SwiftExampleApp, KotlinExampleApp) keep in their own code rather than in
 * the SDKs. Every rule the SDKs own is asked of them through the package
 * (`walletDrainRecoveryAction`, `walletDrainKeepsStoredId`, ...); what is
 * here only parses, lists and remembers.
 */
import { useSyncExternalStore } from 'react';
import type { IdentityKey, ShieldedIdentityKey } from '@dashevo/react-native-sdk';

/**
 * A key row as the identities calls give it, in the form a creation from the
 * pool takes: the same key, with its unset fields left out and the bounds'
 * fields under that call's names.
 */
export function shieldedIdentityKey(key: IdentityKey): ShieldedIdentityKey {
  const { contractBounds: bounds, totalBudget, expiresAt, ...own } = key;
  const row: ShieldedIdentityKey = { ...own };
  if (bounds !== null) {
    if (bounds.kind === 'singleContract') {
      row.contractBounds = { kind: bounds.kind, contractId: bounds.id };
    } else if (bounds.kind === 'singleContractDocumentType') {
      row.contractBounds = {
        kind: bounds.kind,
        contractId: bounds.id,
        documentType: bounds.documentTypeName,
      };
    } else {
      row.contractBounds = { kind: bounds.kind, contractGroupId: bounds.id };
    }
  }
  if (totalBudget !== null) {
    row.totalBudget = totalBudget;
  }
  if (expiresAt !== null) {
    row.expiresAt = expiresAt;
  }
  return row;
}

/**
 * A stored asset lock's key, `<txid in display order>:<vout>`, as the resume
 * call takes it: the txid (display order, as the package takes every txid)
 * and the output index. `null` when the text is not of that form. The
 * reference apps parse it the same way (`parseOutPoint` in
 * `ShieldedFundFromAssetLockView.swift`), and reverse the txid there because
 * the Swift SDK takes wire order; the package does that itself.
 */
export function parseOutPoint(
  outPoint: string,
): { txid: string; vout: number } | null {
  const match = /^([0-9a-fA-F]{64}):(\d+)$/.exec(outPoint);
  if (match === null) {
    return null;
  }
  return { txid: match[1].toLowerCase(), vout: Number(match[2]) };
}

/**
 * Whether a stored lock is listed as resumable: broadcast, InstantSend-locked,
 * chain-locked or recovered from chain (statuses 1 to 3 and 5). Built (0) was
 * never sent; consumed (4) and drain-completed (6) are finished. The rule of
 * the reference apps' `isVisibleAsResumable` (`PersistentAssetLockDisplay.swift`)
 * and `AssetLockDao.observeResumableTopUpsByFundingType`.
 */
export function isVisibleAsResumable(status: number): boolean {
  return (status >= 1 && status <= 3) || status === 5;
}

/** A new random (version 4) UUID, as a drain operation id. */
export function newOperationId(): string {
  const hex = Array.from({ length: 32 }, () =>
    Math.floor(Math.random() * 16).toString(16),
  );
  hex[12] = '4';
  // The variant: binary 10xx.
  hex[16] = '89ab'[Math.floor(Math.random() * 4)];
  const text = hex.join('');
  return [
    text.slice(0, 8),
    text.slice(8, 12),
    text.slice(12, 16),
    text.slice(16, 20),
    text.slice(20),
  ].join('-');
}

/**
 * The 16-byte operation id a stored asset lock carries (hex) in its UUID text
 * form, or `null` when it is not 16 bytes. The SDKs store it most significant
 * byte first (`UUID.toWalletDrainOperationIdBytes`, Swift's `uuid` tuple).
 */
export function operationIdFromHex(hex: string | null): string | null {
  if (hex === null || !/^[0-9a-fA-F]{32}$/.test(hex)) {
    return null;
  }
  const text = hex.toLowerCase();
  return [
    text.slice(0, 8),
    text.slice(8, 12),
    text.slice(12, 16),
    text.slice(16, 20),
    text.slice(20),
  ].join('-');
}

/**
 * The exit denominations, in credits, an identity created from the shielded
 * pool can be funded with, by protocol version, as the reference apps list
 * them (`CreateIdentityView.swift`; `shielded_identity_create_denominations`
 * in rs-platform-version). Platform refuses any other value.
 */
export const SHIELDED_IDENTITY_DENOMINATIONS: Readonly<
  Record<string, readonly string[]>
> = {
  'up to 12': ['10000000000', '30000000000', '50000000000', '100000000000'],
  'from 13': [
    '3000000000',
    '10000000000',
    '25000000000',
    '50000000000',
    '100000000000',
  ],
};

// ---------------------------------------------------------------------------
// Stored drain operation ids
// ---------------------------------------------------------------------------

/** A wallet drain ("Max") this app started, by the id it stored first. */
export interface DrainRecord {
  operationId: string;
  walletId: string;
  fundingAccount: number;
  recipient: string;
  /** The last status read: its state, or `failed`; `null` before any. */
  lastRead: 'notSent' | 'pending' | 'completed' | 'failed' | null;
  /** The asset lock that read named (display-order txid and output index). */
  outpoint: { txid: string; vout: number } | null;
  /** What the drain rules offer for it after that read. */
  action: 'inProgress' | 'resume' | 'checkAgain' | null;
}

/**
 * The drain operation ids this app holds. The reference apps store them
 * durably (UserDefaults, SharedPreferences) before calling, so a drain is
 * found again after a restart. This app has no storage of its own (no native
 * dependency beyond the package), so it keeps them in memory, and after a
 * restart finds a drain again by the operation id its stored asset lock
 * carries (`shieldedAssetLocks`, the Pending fundings screen).
 */
let drains: readonly DrainRecord[] = [];
const listeners = new Set<() => void>();

function publish(next: readonly DrainRecord[]): void {
  drains = next;
  listeners.forEach(listener => listener());
}

export const drainStore = {
  /** Every held id, oldest first. */
  all(): readonly DrainRecord[] {
    return drains;
  },
  /** Holds `record`'s id, unless it is held already. */
  add(record: Omit<DrainRecord, 'lastRead' | 'outpoint' | 'action'>): void {
    if (drains.some(held => held.operationId === record.operationId)) {
      return;
    }
    publish([
      ...drains,
      { ...record, lastRead: null, outpoint: null, action: null },
    ]);
  },
  /** Records what a status read and the rules said about `operationId`. */
  update(operationId: string, changes: Partial<DrainRecord>): void {
    publish(
      drains.map(held =>
        held.operationId === operationId ? { ...held, ...changes } : held,
      ),
    );
  },
  /** Forgets `operationId`: only when the drain rules say not to keep it. */
  remove(operationId: string): void {
    publish(drains.filter(held => held.operationId !== operationId));
  },
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  /** Empties the store; for tests. */
  reset(): void {
    publish([]);
  },
};

/** The held drain ids, re-rendering on every change. */
export function useDrains(): readonly DrainRecord[] {
  return useSyncExternalStore(drainStore.subscribe, drainStore.all);
}
