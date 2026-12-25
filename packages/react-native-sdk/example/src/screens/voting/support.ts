/**
 * App-side helpers of the voting screens: what the Swift and Kotlin example
 * apps do in their own code, not the SDK's. Encoding conversions for typed
 * input (an identity id is hex in this app, base58 in the voting calls), the
 * DPNS poll the contest screens vote on, and the wording of the emergency
 * switches. None of these throws: a value it cannot convert is passed on as
 * typed, so the call still reaches the native module, which refuses it.
 */

const ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

/** Hex of an even number of hex digits, either case. */
function isHex(text: string): boolean {
  return text.length % 2 === 0 && /^[0-9a-fA-F]*$/.test(text);
}

/**
 * The base58 form of the bytes `hex` writes, as the voting calls take an
 * identity id (KotlinExampleApp's `Base58.encode`, Swift's
 * `toBase58String`). Text that is not hex is returned as it is.
 */
export function base58FromHex(hex: string): string {
  if (hex === '' || !isHex(hex)) {
    return hex;
  }
  let value = BigInt(`0x${hex}`);
  let out = '';
  while (value > 0n) {
    out = ALPHABET[Number(value % 58n)] + out;
    value /= 58n;
  }
  const zeros = /^(00)*/.exec(hex)?.[0].length ?? 0;
  return '1'.repeat(zeros / 2) + out;
}

/**
 * A pro_tx_hash typed as Core displays it, in the wire order the masternode
 * calls take: its bytes reversed (Swift `MasternodeVoter.wireOrderProTxHash`).
 * Text that is not hex is returned as it is.
 */
export function reverseHexBytes(hex: string): string {
  if (!isHex(hex)) {
    return hex;
  }
  return (hex.match(/../g) ?? []).reverse().join('');
}

/** The DPNS vote poll of a contested name: `["dash", <normalized label>]` on `domain`. */
export const DPNS_POLL = {
  dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
  documentTypeName: 'domain',
  indexName: 'parentNameAndLabel',
  parentDomain: 'dash',
} as const;

/** Milliseconds since the Unix epoch, `days` from now, as a decimal string. */
export function daysFromNowMs(days: string): string {
  const count = Number(days);
  return String(
    Date.now() + Math.round((Number.isFinite(count) ? count : 0) * 86_400_000),
  );
}

/** Now, in milliseconds since the Unix epoch, as a decimal string. */
export function nowMs(): string {
  return String(Date.now());
}

/** A time in milliseconds since the Unix epoch, in the device's words; the text itself when it is not a number. */
export function dateText(ms: string | null | undefined): string {
  if (ms === null || ms === undefined) {
    return '';
  }
  const value = Number(ms);
  return Number.isFinite(value) ? new Date(value).toLocaleString() : ms;
}

/** A camelCase switch name in words: `stopTransfersToCore` as `Stop Transfers To Core`. */
export function switchTitle(name: string): string {
  const spaced = name.replace(/([a-z0-9])([A-Z])/g, '$1 $2');
  return spaced.charAt(0).toUpperCase() + spaced.slice(1);
}

/**
 * "Flipped by N of M evonodes (P%)", the share cut, never rounded up, as
 * both reference apps word it.
 */
export function flipShareText(flipped: number, total: number): string {
  if (total <= 0) {
    if (flipped === 0) {
      return 'No evonode has flipped it';
    }
    return flipped === 1
      ? 'Flipped by 1 evonode'
      : `Flipped by ${flipped} evonodes`;
  }
  const tenths = Math.floor((flipped * 1000) / total) / 10;
  return `Flipped by ${flipped} of ${total} ${
    total === 1 ? 'evonode' : 'evonodes'
  } (${tenths}%)`;
}
