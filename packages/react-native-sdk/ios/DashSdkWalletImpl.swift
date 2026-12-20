import Foundation

/// The Swift half of the React Native module `DashSdkWallet` (the wallet
/// area), for its Objective-C++ class only (`ios/DashSdkWallet.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkWallet.ts` first, then makes one SDK call on the main
/// actor. A call on a manager finds it with `DashSdkCalls.entry`, whichever
/// `DashSdk` instance opened it.
@objc(DashSdkWalletImpl)
public final class DashSdkWalletImpl: NSObject, Sendable {
    @objc public override init() {
        super.init()
    }

    /// The module is going away. This module holds nothing yet; a call that
    /// starts something per manager cancels it in the manager entry's
    /// `onClose` hook, and anything held per module instance is released
    /// here.
    @objc public func invalidate() {}

    // MARK: - Mnemonics

    @objc(generateMnemonic:resolve:reject:)
    public func generateMnemonic(_ wordCount: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let count = DashSdkCalls.read(reject, { try DashSdkArguments.number(wordCount, "wordCount") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Mnemonic.generate(wordCount: count)
        }
    }

    @objc(validateMnemonic:resolve:reject:)
    public func validateMnemonic(_ phrase: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let text = DashSdkCalls.read(reject, { try DashSdkArguments.string(phrase, "phrase") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            Mnemonic.validate(text)
        }
    }
}
