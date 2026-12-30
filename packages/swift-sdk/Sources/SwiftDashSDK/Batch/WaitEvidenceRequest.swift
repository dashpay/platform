import Foundation
import DashSDKFFI

/// What one typed write's shared body does with the evidence of its wait.
///
/// Each typed write over a waiting `dash_sdk_*` function has one private body,
/// which calls the function's `dash_sdk_*_with_wait_result` form, and two
/// public methods over it. The plain method passes ``discard``, which hands
/// the C function a null `wait_result_json_out` and so gets the plain form's
/// behaviour; the `...WithWaitResult` method passes ``keep``, which reads the
/// evidence the call wrote.
///
/// The body owns the C string the call writes. It declares the slot and its
/// free before the call, so the string is freed exactly once on every path,
/// throws included:
///
/// ```swift
/// var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
/// defer { dash_sdk_string_free(waitEvidenceJSON) }
/// let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
///     dash_sdk_x_with_wait_result(..., waitResultOut)
/// }
/// ```
///
/// and reads it (``read(_:)``, ``result(_:_:)``) only after the call
/// succeeded, before the `defer` runs.
///
/// A wallet write over a `platform_wallet_*_with_wait_result` function does the
/// same through ``walletCall(_:value:freeString:)``, which frees the string
/// with `platform_wallet_string_free`; its `.keepWalletWrite` reads a
/// `WalletWriteEvidence` and never fails the write.
struct WaitEvidenceRequest<Evidence: Sendable>: Sendable {
    /// Whether the call gets a slot to write the evidence to.
    let wanted: Bool
    private let decode: @Sendable (UnsafeMutablePointer<CChar>?) throws -> Evidence

    init(
        wanted: Bool,
        decode: @escaping @Sendable (UnsafeMutablePointer<CChar>?) throws -> Evidence
    ) {
        self.wanted = wanted
        self.decode = decode
    }

    /// Runs `call` with the `wait_result_json_out` to pass to the C function:
    /// null when the evidence is not wanted, otherwise the address of `json`,
    /// which the C function sets on success. `json` must start null and its
    /// owner frees it with `dash_sdk_string_free`.
    func passing<R>(
        _ json: inout UnsafeMutablePointer<CChar>?,
        _ call: (UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) throws -> R
    ) rethrows -> R {
        guard wanted else { return try call(nil) }
        return try withUnsafeMutablePointer(to: &json) { try call($0) }
    }

    /// The evidence a successful call wrote to `json`; `json` is not freed.
    func read(_ json: UnsafeMutablePointer<CChar>?) throws -> Evidence {
        try decode(json)
    }

    /// `value` with the evidence a successful call wrote to `json`, or the
    /// error of reading it, ready for a continuation. The result holds only
    /// `value` and the decoded (`Sendable`) evidence, never `json`, so it can
    /// be sent although `json` shares the call's region.
    func result<Value>(
        _ value: sending Value,
        _ json: UnsafeMutablePointer<CChar>?
    ) -> sending Result<(value: Value, evidence: Evidence), Error> {
        let evidence: Evidence
        do {
            evidence = try decode(json)
        } catch {
            return .failure(error)
        }
        return .success((value, evidence))
    }
}

extension WaitEvidenceRequest where Evidence == Void {
    /// For a plain method: the C function gets a null `wait_result_json_out`.
    static var discard: WaitEvidenceRequest<Void> {
        WaitEvidenceRequest(wanted: false) { _ in }
    }
}

extension WaitEvidenceRequest where Evidence == WaitEvidence {
    /// For a `...WithWaitResult` method: the evidence the call wrote is read.
    static var keep: WaitEvidenceRequest<WaitEvidence> {
        WaitEvidenceRequest(wanted: true) { try WaitEvidence.read($0) }
    }
}
