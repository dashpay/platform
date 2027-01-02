/**
 * How the app shows what a call returned or threw: as JSON, unchanged.
 *
 * A success is `{"call": n, "ok": true, "value": ...}`, with the value as
 * native resolved it: left out for `undefined`, `null` for `null`. A call
 * that returns nothing (`Promise<void>`) differs by platform: the iOS module
 * resolves `nil`, which reaches JavaScript as `undefined`, and the Android
 * module resolves `null`. A failure is `{"call": n, "ok": false, "error": {...}}`.
 * `call` counts the presses of that one button, so a result can be told from
 * an earlier one. Either has a `note` where the raw answer could be misread alone.
 */
import {
  isDashSdkError,
  SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE,
} from '@dashevo/react-native-sdk';

/** Every field a `DashSdkError` carries, as the package set them. */
export interface DashSdkErrorJson {
  kind: 'DashSdkError';
  domain: unknown;
  code: unknown;
  consensusCode: unknown;
  consensusKind: unknown;
  documentActionNotPermitted?: unknown;
  delivery: unknown;
  /** Only when the error names a held asset lock (`delivery` `lockHeld`). */
  heldAssetLock?: unknown;
  /** Only when a new payment was refused beside unfinished asset locks (`code` 132). */
  unfinishedAssetLocks?: unknown;
  retryable: unknown;
  /**
   * Whether the package says to show the rejection as Platform's refusal
   * (`DashSdkError.platformRefusal`): `true` only for a `maybeSent` one
   * Platform's rules refused. Its hold stays.
   */
  platformRefusal: unknown;
  /** Only when the error carries a batch record. */
  batchIntent?: unknown;
  /** Only for a batch error. */
  batchMayStillExecute?: unknown;
  message: string;
}

/**
 * Anything else that was thrown: a plain JavaScript `Error` (for example the
 * one React Native throws on Android for a top-level argument of the wrong
 * type), or a native rejection without the module's error fields.
 */
export interface OtherErrorJson {
  kind: 'other';
  name: unknown;
  message: unknown;
  /** The rejection's `code`, when it has one (React Native puts the native code there). */
  code: unknown;
  /** The rejection's `userInfo`, when it has one. */
  userInfo: unknown;
  /** `String(error)`. */
  text: string;
}

export function errorToJson(error: unknown): DashSdkErrorJson | OtherErrorJson {
  if (isDashSdkError(error)) {
    return {
      kind: 'DashSdkError',
      domain: error.domain,
      code: error.code,
      consensusCode: error.consensusCode,
      consensusKind: error.consensusKind,
      ...(error.documentActionNotPermitted == null
        ? {}
        : { documentActionNotPermitted: error.documentActionNotPermitted }),
      delivery: error.delivery,
      ...(error.heldAssetLock === null
        ? {}
        : { heldAssetLock: error.heldAssetLock }),
      ...(error.unfinishedAssetLocks === null
        ? {}
        : { unfinishedAssetLocks: error.unfinishedAssetLocks }),
      retryable: error.retryable,
      platformRefusal: error.platformRefusal,
      ...(error.batchIntent === null ? {} : { batchIntent: error.batchIntent }),
      ...(error.batchMayStillExecute === null
        ? {}
        : { batchMayStillExecute: error.batchMayStillExecute }),
      message: error.message,
    };
  }
  const fields =
    typeof error === 'object' && error !== null
      ? (error as {
          name?: unknown;
          message?: unknown;
          code?: unknown;
          userInfo?: unknown;
        })
      : {};
  return {
    kind: 'other',
    name: fields.name ?? null,
    message: fields.message ?? null,
    code: fields.code ?? null,
    userInfo: fields.userInfo ?? null,
    text: String(error),
  };
}

/**
 * What a screen shows instead of its "may still execute" note when the
 * package marked the rejection as Platform's refusal
 * (`DashSdkError.platformRefusal`), with the consensus code when the error
 * carries one; `null` for every other error, which keeps the screen's own
 * note. Read from the error, never decided here, and the hold that goes with
 * a `maybeSent` rejection stays either way (← `PlatformRefusalText.swift`,
 * `PaymentRecovery.kt`).
 */
export function platformRefusalNote(error: unknown): string | null {
  if (!isDashSdkError(error) || !error.platformRefusal) {
    return null;
  }
  const code = error.consensusCode === null ? '' : ` (consensus error code ${error.consensusCode})`;
  return `Platform refused this${code}. Check before trying again.`;
}

/**
 * What stands beside the wallet's refusal of a payment for an earlier shielded transfer
 * that is not settled (code 133), on every screen; `null` for every other error. The
 * earlier transfer may have been sent. This payment was not.
 */
export function heldPaymentNote(error: unknown): string | null {
  return isDashSdkError(error) &&
    error.domain === 'wallet' &&
    error.code === SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE
    ? 'Not sent. An earlier shielded transfer from this wallet is not settled. Wallets > Shielded > Shielded pool shows it.'
    : null;
}

/** JSON text, two-space indented. Falls back to `String(value)` for what JSON cannot hold (a cycle). */
export function toJsonText(value: unknown): string {
  try {
    return JSON.stringify(value, null, 2) ?? String(value);
  } catch {
    return String(value);
  }
}

/** `note`: words beside a value that could be misread alone. */
export function successText(
  call: number,
  value: unknown,
  note: string | null = null,
): string {
  return toJsonText({
    call,
    ok: true,
    value,
    ...(note === null ? {} : { note }),
  });
}

/** `note`: words beside an error that could be misread alone. */
export function failureText(
  call: number,
  error: unknown,
  note: string | null = null,
): string {
  const shown = note ?? heldPaymentNote(error);
  return toJsonText({
    call,
    ok: false,
    error: errorToJson(error),
    ...(shown === null ? {} : { note: shown }),
  });
}
