import Foundation

/// How the platform address wallet's async calls take part in their
/// manager's shutdown: each holds the manager's native-operation admission
/// (`PlatformWalletManager.admitNativeOp(_:)` / `finishNativeOp()`), the
/// count `shutdown()` waits on before it destroys the native manager, so a
/// transfer or withdrawal cannot still be running, and persisting, after
/// `shutdown()` returned. The asset-lock fundings, fresh or resumed, are not
/// admitted (#6003): see `ManagedPlatformAddressWallet.fundFromAssetLock`.
extension ManagedPlatformAddressWallet {
    /// Run `body` holding the native-operation admission of `manager`.
    ///
    /// Admits on the main actor before `body` starts, and finishes on the
    /// main actor after it returned or threw, on every path. Throws the
    /// manager's refusal (`PlatformWalletError.invalidHandle`, "manager
    /// shutdown is in progress") without running `body` once that manager's
    /// shutdown has begun. With no manager (a wallet no manager made, or a
    /// manager already released) `body` runs unadmitted.
    ///
    /// `body` must not return before its native work and result conversion
    /// have: every caller awaits a detached task's `value` or a continuation
    /// its queue block resumes, and neither returns early when the calling
    /// task is cancelled, so cancellation does not end the admission early.
    func withManagerAdmission<T: Sendable>(
        _ name: String,
        _ body: () async throws -> T
    ) async throws -> T {
        // Held strongly for the call, so the manager outlives the finish.
        guard let manager else { return try await body() }
        try await manager.admitNativeOp(name)
        let outcome: Result<T, any Error>
        do {
            outcome = .success(try await body())
        } catch {
            outcome = .failure(error)
        }
        await manager.finishNativeOp()
        return try outcome.get()
    }

    /// Run `body` on a detached task, holding the manager's admission from
    /// before the task starts until it finished, with the same refusal and
    /// cancellation behaviour as `withManagerAdmission(_:_:)`. The admitted
    /// form of `Task.detached(priority: .userInitiated) { ... }.value`, and
    /// like it takes a `sending` closure, so `body` may capture the raw FFI
    /// handles the callers marshal before it starts.
    func runAdmittedDetached<T: Sendable>(
        _ name: String,
        _ body: sending @escaping () throws -> T
    ) async throws -> T {
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp(name)
        // `result` waits for the task however the caller is cancelled.
        let outcome = await Task.detached(priority: .userInitiated, operation: body).result
        await manager?.finishNativeOp()
        return try outcome.get()
    }
}
