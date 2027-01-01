/**
 * `@dashevo/react-native-sdk`: a React Native module over the Dash Platform
 * Swift SDK (`SwiftDashSDK`) on iOS and Kotlin SDK
 * (`org.dashj:dash-sdk-android`) on Android.
 *
 * Every function forwards its arguments unchanged to a native module and
 * returns what native returns. Nothing is validated, defaulted, retried or
 * cached here: the SDKs do that, and their errors reach the caller as
 * {@link DashSdkError}. Encodings are described in `types.ts`: bytes are
 * lowercase hex, 64-bit quantities are decimal strings.
 *
 * The calls are grouped by area, one file and one native Turbo Module per
 * area (see "Package layout" in the README). This file only re-exports them:
 * an area's calls and types are added in its own file, never here.
 */
export * from './types';
export {
  DashSdkError, isDashSdkError, KEY_EXCHANGE_ERROR_CODES, NATIVE_ERROR_CODE,
  SHIELDED_BALANCE_HELD_ERROR_CODE, SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE,
  UNFINISHED_ASSET_LOCKS_ERROR_CODE,
} from './errors';
export type { KeyExchangeErrorCode } from './errors';

// The first module: the manager's life cycle, names, profiles, the shielded
// pool, DashPay sync, contacts and addListener.
export * from './core';

// One file per area, each over its own native module. An area's file is
// empty (`export {};`) until its first call; TypeScript still refuses a name
// two files export.
/* eslint-disable import-x/export */
export * from './wallet';
export * from './sync';
export * from './addresses';
export * from './identities';
export * from './names';
export * from './voting';
export * from './dashpay';
export * from './shielded';
export * from './contracts';
export * from './tokens';
export * from './platform';
/* eslint-enable import-x/export */
