import Foundation

/// A promise's resolve block, as the React Native module passes it.
public typealias DashSdkResolve = @Sendable (Any?) -> Void
/// A promise's reject block, as the React Native module passes it.
public typealias DashSdkReject = @Sendable (String, String, NSError) -> Void

/// The plumbing every module's Swift class shares (`DashSdkImpl`,
/// `DashSdkWalletImpl`, and each area's): reading the arguments, running the
/// SDK call on the main actor, and finding a manager and a wallet by id.
///
/// A method takes the values of one method of its spec (`src/Native*.ts`)
/// exactly as React Native passed them (`Any?`: React Native does not check
/// their types) and:
///
/// 1. reads and converts every one of them in `read` (`DashSdkArguments`,
///    then `DashSdkMarshal` or an area's own converters for the SDK's types).
///    A value that does not convert rejects as a `bridge` error there, before
///    any lookup or SDK call;
/// 2. in `run`, on the main actor, where `PlatformWalletManager` lives, looks
///    up the manager (`entry`) and wallet (`wallet`), makes exactly one SDK
///    call, and returns its result converted to plain values.
///
/// It decides nothing: no validation the SDK does, no defaults, no retries,
/// no caching.
enum DashSdkCalls {
    /// Reads a method's arguments; on a value that does not convert, rejects
    /// and returns `nil`.
    static func read<Input>(_ reject: DashSdkReject, _ body: () throws -> Input) -> Input? {
        do {
            return try body()
        } catch {
            DashSdkErrors.reject(error, with: reject)
            return nil
        }
    }

    /// Runs `body` on the main actor and settles the promise with its result
    /// (`nil` resolves `undefined`, `NSNull` resolves `null`) or its error.
    static func run(
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor () async throws -> Any?
    ) {
        Task { @MainActor in
            do {
                resolve(try await body())
            } catch {
                DashSdkErrors.reject(error, with: reject)
            }
        }
    }

    /// The manager id and wallet id most methods start with.
    static func managerAndWallet(_ managerId: Any?, _ walletId: Any?) throws -> (manager: String, wallet: Data) {
        (manager: try DashSdkArguments.string(managerId, "managerId"),
         wallet: try id(walletId, "walletId"))
    }

    /// A required 32-byte id argument, as hex.
    static func id(_ value: Any?, _ name: String) throws -> Data {
        try DashSdkArguments.id(try DashSdkArguments.string(value, name), name)
    }

    /// The open manager `managerId` names, whichever `DashSdk` instance
    /// opened it (`DashSdkProcess.entry`). Area modules find managers here;
    /// the instance that opened a manager still owns it and closes it.
    @MainActor
    static func entry(_ managerId: String) throws -> DashSdkManagerEntry {
        try DashSdkProcess.shared.entry(managerId)
    }

    /// The refusal of a call the Swift SDK cannot make. A call whose feature
    /// only the Kotlin SDK has is still declared in its spec, and on iOS
    /// rejects with this `bridge` error (once its arguments are read), so
    /// the React Native app matches SwiftExampleApp, which lacks it too.
    static func unavailableOnIOS(_ call: String, _ sdkCall: String) -> DashSdkBridgeError {
        DashSdkBridgeError("\(call) is not available on iOS: the Swift SDK has no \(sdkCall)")
    }

    /// The wallet `walletId` of the manager. The SDK's wallet calls are made
    /// on a loaded wallet; an id the manager has not loaded (`loadWallets`,
    /// `createWallet`) is refused here.
    @MainActor
    static func wallet(_ entry: DashSdkManagerEntry, _ walletId: Data) throws -> ManagedPlatformWallet {
        guard let wallet = entry.manager.wallet(for: walletId) else {
            throw DashSdkBridgeError("walletId names no wallet the manager has loaded")
        }
        return wallet
    }
}
