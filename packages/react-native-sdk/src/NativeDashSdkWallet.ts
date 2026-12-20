/**
 * Turbo Module spec of the native module `DashSdkWallet`: the wallet area
 * (`wallet.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkWalletSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkWalletSpec`, which
 * `ios/DashSdkWallet.mm` and `DashSdkWalletModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply to every spec of this package: object
 * arguments are `UnsafeObject`, required numbers are nullable (native refuses
 * `null`), results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. A method name is
 * unique across all the specs, and the function `wallet.ts` exports for it
 * has the same name.
 */
import type { TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

export interface Spec extends TurboModule {
  // Mnemonics
  generateMnemonic(wordCount: number | null): Promise<string>;
  validateMnemonic(phrase: string): Promise<boolean>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkWallet');
