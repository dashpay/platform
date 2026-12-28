import Foundation
import ObjectiveC
import SwiftDashSDK

/// Per-manager `UnfinishedAssetLocksModel` and `IdentityTopUpCoordinator`,
/// held in associated objects like `registrationCoordinator`: app-only state
/// that keeps the SDK module untouched.
@MainActor
extension PlatformWalletManager {
    private static var unfinishedAssetLocksKey: UInt8 = 0
    private static var identityTopUpCoordinatorKey: UInt8 = 0

    var unfinishedAssetLocks: UnfinishedAssetLocksModel {
        associated(&PlatformWalletManager.unfinishedAssetLocksKey) { UnfinishedAssetLocksModel() }
    }

    var identityTopUpCoordinator: IdentityTopUpCoordinator {
        associated(&PlatformWalletManager.identityTopUpCoordinatorKey) { IdentityTopUpCoordinator() }
    }

    /// The loaded wallets in a fixed order, which the list of unfinished
    /// locks keeps.
    var walletsInFixedOrder: [ManagedPlatformWallet] {
        wallets.values.sorted { $0.walletId.lexicographicallyPrecedes($1.walletId) }
    }

    private func associated<Object: AnyObject>(
        _ key: UnsafeRawPointer,
        make: () -> Object
    ) -> Object {
        if let existing = objc_getAssociatedObject(self, key) as? Object { return existing }
        let fresh = make()
        objc_setAssociatedObject(self, key, fresh, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        return fresh
    }
}
