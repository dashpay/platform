/**
 * Wallets: mnemonics, wallets, accounts, balances, transactions and Core
 * payments (the Wallets tab of the reference apps). The wallet calls that
 * came first (`createWallet`, `loadWallets`, `deleteWallet`, ...) stay in
 * `core.ts`.
 *
 * This area's calls go here, over the native module `DashSdkWallet`
 * (`NativeDashSdkWallet.ts`), with its public types; `index.ts` re-exports
 * this file. See "Package layout" in the README for the checklist of a new
 * call.
 */
import NativeDashSdkWallet from './NativeDashSdkWallet';
import { call } from './internal/call';

// ---------------------------------------------------------------------------
// Mnemonics
// ---------------------------------------------------------------------------

/**
 * Generates a new English BIP-39 mnemonic of `wordCount` words. Both SDKs
 * take 12, 15, 18, 21 or 24 and refuse any other count; there is no default
 * here, as the SDKs' own defaults differ (24 on iOS, 12 on Android).
 *
 * The phrase is the wallet's secret. Show it only to the user who is backing
 * it up, behind the host's own authentication, and never log it or send it
 * anywhere. Pass it to {@link createWallet}, which keeps the SDK's encrypted
 * copy, and drop it from memory afterwards.
 *
 * iOS: `Mnemonic.generate(wordCount:)`. Android: `Mnemonic.generate(wordCount)`.
 */
export function generateMnemonic(wordCount: number): Promise<string> {
  return call(() => NativeDashSdkWallet.generateMnemonic(wordCount));
}

/**
 * Whether `phrase` is a valid BIP-39 mnemonic in any language the SDK
 * supports. The phrase is the wallet's secret: never log it.
 *
 * iOS: `Mnemonic.validate(_:)`. Android: not available, as the Kotlin SDK
 * has no mnemonic validation: once the argument has been read, the call
 * rejects with a `bridge` error and checks nothing.
 */
export function validateMnemonic(phrase: string): Promise<boolean> {
  return call(() => NativeDashSdkWallet.validateMnemonic(phrase));
}
