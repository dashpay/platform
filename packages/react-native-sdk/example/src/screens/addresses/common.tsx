/**
 * What the Platform address screens share: a list of tappable rows, and the
 * small pieces of app logic the reference apps keep in their own code (not
 * in the SDKs): the Core fee rates a withdrawal may offer, the stages of an
 * address top-up, which tracked locks can be resumed, and the byte forms of
 * an outpoint and an address.
 */
import React from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import type { AssetLockRow } from '@dashevo/react-native-sdk';
import { monospace, usePalette } from '../../theme';
import { IdText, IdView } from '../../components/identified';

/** One row of a result list. A row with `onPress` pushes a detail screen. */
export interface ListRow {
  key: string;
  title: string;
  detail?: string;
  onPress?: () => void;
}

/**
 * The rows of a list result, under the call's output. Row testIDs are
 * `<testID>-<index>`, with its two lines `<testID>-<index>-title` and
 * `-detail`; the list itself is `<testID>` (empty when there are no rows).
 */
export function Rows({ testID, rows }: { testID: string; rows: readonly ListRow[] }) {
  const palette = usePalette();
  return (
    <View testID={testID}>
      {rows.map((row, index) => {
        const content = (
          <>
            <IdText testID={`${testID}-${index}-title`} style={[styles.title, { color: palette.text }]}>
              {row.title}
            </IdText>
            {row.detail === undefined ? null : (
              <IdText testID={`${testID}-${index}-detail`} style={[styles.detail, { color: palette.muted }]}>
                {row.detail}
              </IdText>
            )}
          </>
        );
        return row.onPress === undefined ? (
          <IdView
            key={row.key}
            testID={`${testID}-${index}`}
            style={[styles.row, { borderColor: palette.border }]}
          >
            {content}
          </IdView>
        ) : (
          <Pressable
            key={row.key}
            testID={`${testID}-${index}`}
            accessibilityRole="button"
            onPress={row.onPress}
            style={[styles.row, { borderColor: palette.border }]}
          >
            {content}
          </Pressable>
        );
      })}
    </View>
  );
}

/** A line of read-only text with a label, for values a screen was opened with. */
export function Field({ label, value, testID }: { label: string; value: string; testID?: string }) {
  const palette = usePalette();
  return (
    <View style={styles.field}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <IdText testID={testID} selectable style={[styles.value, { color: palette.text }]}>
        {value}
      </IdText>
    </View>
  );
}

/**
 * The Core fee rates, in duffs per byte, a Platform address withdrawal may
 * pay: the non-zero Fibonacci numbers up to `ceiling`, as Platform accepts
 * only those. The reference apps keep this in app code
 * (`WithdrawalCoreFeeRates` in SwiftExampleApp, `fibonacciFeeRates` in
 * KotlinExampleApp), with a ceiling of 10,000.
 */
export function fibonacciFeeRates(ceiling: number): number[] {
  const rates: number[] = [];
  let previous = 1;
  let current = 1;
  while (previous <= ceiling) {
    if (rates[rates.length - 1] !== previous) {
      rates.push(previous);
    }
    const next = previous + current;
    previous = current;
    current = next;
  }
  return rates;
}

/** The fee rate ceiling the reference apps offer. */
export const MAX_FEE_PER_BYTE = 10_000;

/**
 * What a screen that broadcasts an asset lock says first: the lock goes out
 * through the manager's SPV client, which the sync area's `startSpv` starts.
 */
export const SPV_FIRST =
  'The asset lock is broadcast through the SPV client and spends the Core funds SPV has synced. '
  + 'Start it first, below or on Sync tab > Core (SPV) > startSpv, and let it sync.';

/**
 * What a screen that shows the wallet's Platform balances says first: they
 * are what the last Platform address sync found.
 */
export const SYNC_FIRST =
  'These are the balances the last Platform address sync stored. To see credits received elsewhere, '
  + 'run Sync tab > Platform addresses > syncPlatformAddressNow (or startPlatformAddressSync) first.';

/** `AssetLockFundingType::AssetLockAddressTopUp`. */
export const ADDRESS_TOP_UP = 4;
/** `AssetLockFundingType::AssetLockShieldedAddressTopUp`. */
export const SHIELDED_ADDRESS_TOP_UP = 5;

/** The label of an `AssetLockStatus` discriminant, as SwiftExampleApp shows it. */
export function statusLabel(statusRaw: number): string {
  switch (statusRaw) {
    case 0:
      return 'Built';
    case 1:
      return 'Broadcast';
    case 2:
      return 'InstantSendLocked';
    case 3:
      return 'ChainLocked';
    case 4:
      return 'Consumed';
    case 5:
      return 'RecoveredFromChain';
    case 6:
      return 'DrainCompleted';
    case 7:
      return 'Refunded';
    default:
      return `Unknown(${statusRaw})`;
  }
}

/**
 * The stage of an address top-up its lock's status shows, as the reference
 * apps' funding progress screens step through them.
 */
export function topUpStage(statusRaw: number): string {
  switch (statusRaw) {
    case 0:
      return 'Building the asset-lock transaction';
    case 1:
      return 'Broadcast: waiting for an InstantSend or ChainLock proof';
    case 2:
    case 3:
      return 'Proof ready: funding the Platform address';
    case 4:
      return 'Done: the lock is consumed';
    case 5:
      return 'Recovered from chain: Platform has not confirmed it yet';
    case 7:
      return 'Refunded: the value went back to this wallet';
    default:
      return statusLabel(statusRaw);
  }
}

/**
 * Whether a tracked address top-up lock is offered for resume here: every
 * status but the terminal ones, consumed (4), drain completed (6) and refunded
 * (7). Rust
 * resumes a lock from any of them, a built one (0) included: it broadcasts
 * it again, waits for its proof and refuses a lock already consumed. The
 * reference apps hide a built lock (they offer 1 to 3 and 5); this app
 * offers it too, so a top-up cut off between building and broadcasting its
 * lock is not left without a way back. A built lock also shows while its
 * own funding call still runs: resume it only when no top-up started here
 * is running. Shielded top-ups (5) resume on the shielded screens.
 */
export function isResumableTopUp(lock: Pick<AssetLockRow, 'fundingTypeRaw' | 'statusRaw'>): boolean {
  return lock.fundingTypeRaw === ADDRESS_TOP_UP && ![4, 6, 7].includes(lock.statusRaw);
}

/**
 * The txid (display order, as the package takes every txid) and the output
 * index of an outpoint stored as `<display-order txid hex>:<vout>`, which
 * the resume calls take. `null` for text of another form.
 */
export function outPointOf(outPointHex: string): { txid: string; vout: number } | null {
  const match = /^([0-9a-fA-F]{64}):(\d+)$/.exec(outPointHex.trim());
  if (match === null) {
    return null;
  }
  return { txid: match[1].toLowerCase(), vout: Number(match[2]) };
}

/** The storage bytes of a P2PKH or P2SH address: its type byte, then its 20-byte hash. */
export function storageBytesOf(addressType: number, hash: string): string {
  return `${addressType.toString(16).padStart(2, '0')}${hash}`;
}

const styles = StyleSheet.create({
  row: {
    borderTopWidth: StyleSheet.hairlineWidth,
    paddingVertical: 8,
  },
  title: {
    fontFamily: monospace,
    fontSize: 13,
  },
  detail: {
    fontSize: 12,
    marginTop: 2,
  },
  field: {
    marginTop: 8,
  },
  label: {
    fontSize: 12,
  },
  value: {
    fontFamily: monospace,
    fontSize: 13,
  },
});
