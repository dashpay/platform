import Combine
import Foundation

/// The sync events one `DashSdkSync` instance forwards (`SyncEvent` in
/// `src/sync.ts`), per manager.
///
/// No hook runs when a manager opens, so a manager is observed from the
/// first call of this module that names it, until its close begins (the
/// entry's `onClose`) or this module instance is invalidated. Each publisher
/// replays its current value on subscription; that replay is a state, not a
/// signal, and is dropped, as `DashSdkRegistry` does for the `DashSdk`
/// events.
@MainActor
final class DashSdkSyncObservers {
    /// Delivers one `NativeSyncEvent` to this instance's JavaScript.
    private let emit: @Sendable (NSDictionary) -> Void

    /// The subscriptions of each observed manager, by id.
    private var subscriptions: [String: [AnyCancellable]] = [:]

    /// Set by `invalidate`: nothing is observed any more.
    private var invalidated = false

    nonisolated init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        self.emit = emit
    }

    /// Starts forwarding the events of `entry`'s manager, once.
    func observe(_ entry: DashSdkManagerEntry) {
        let managerId = entry.id
        guard !invalidated, subscriptions[managerId] == nil else { return }
        subscriptions[managerId] = subscribe(managerId: managerId, manager: entry.manager)
        entry.onClose { [weak self] in
            self?.forget(managerId)
        }
    }

    /// Cancels every subscription; later `observe` calls do nothing.
    func invalidate() {
        invalidated = true
        for cancellables in subscriptions.values {
            cancellables.forEach { $0.cancel() }
        }
        subscriptions.removeAll()
    }

    private func forget(_ managerId: String) {
        subscriptions.removeValue(forKey: managerId)?.forEach { $0.cancel() }
    }

    private func send(_ event: [String: Any]) {
        emit(event as NSDictionary)
    }

    private func subscribe(managerId: String, manager: PlatformWalletManager) -> [AnyCancellable] {
        var subscriptions: [AnyCancellable] = []

        // The Swift SDK's once-a-second read of the SPV client; it publishes
        // a value only when it differs from the last.
        subscriptions.append(
            manager.$spvProgress.dropFirst().sink { [weak self] progress in
                var event = DashSdkSyncMarshal.spvProgress(progress)
                event["type"] = "spvProgress"
                event["managerId"] = managerId
                self?.send(event)
            })

        subscriptions.append(
            manager.$spvTipBlockTime.dropFirst().sink { [weak self] tip in
                self?.send([
                    "type": "spvTip",
                    "managerId": managerId,
                    "unixSeconds": DashSdkSyncMarshal.unixSeconds(tip),
                ])
            })

        // One completed pass: each wallet's result, then the pass. A `nil`
        // is the SDK clearing the value on a reset, not a pass.
        subscriptions.append(
            manager.$lastPlatformAddressSyncEvent.dropFirst().sink { [weak self] pass in
                guard let pass else { return }
                for result in pass.walletResults {
                    var event = DashSdkSyncMarshal.walletSyncResult(result)
                    event["type"] = "platformAddressSyncWalletResult"
                    event["managerId"] = managerId
                    event["passId"] = DashSdkMarshal.decimal(pass.passId)
                    self?.send(event)
                }
                self?.send([
                    "type": "platformAddressSyncCompleted",
                    "managerId": managerId,
                    "passId": DashSdkMarshal.decimal(pass.passId),
                    "syncUnixSeconds": DashSdkMarshal.decimal(pass.syncUnixSeconds),
                    "walletCount": NSNumber(value: pass.walletResults.count),
                ])
            })

        return subscriptions
    }
}
