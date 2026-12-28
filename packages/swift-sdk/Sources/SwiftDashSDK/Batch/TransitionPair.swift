import Foundation
import DashSDKFFI

/// Exact bytes and id returned by Rust. The witness can be absent for a legacy or pruned transaction.
public struct TransitionPair: Sendable, Equatable {
    public let transaction: Data
    public let witness: Data?
    public let id: Data
    public let receipt: VerifiedTransactionReceipt?

    /// Copy the pair and ask DPP for its id without validating or sending it.
    public init(transaction: Data, witness: Data? = nil) throws {
        self = try Self.read(transaction, witness, call: dash_sdk_transition_pair)
    }

    private init(_ object: BatchJSONObject) throws {
        transaction = try object.hex("transaction")
        witness = object.isNull("witness") ? nil : try object.hex("witness")
        id = try object.hex("id")
        receipt = try object.optionalObject("receipt").map(VerifiedTransactionReceipt.init)
    }

    fileprivate static func read(
        _ transaction: Data,
        _ witness: Data?,
        call: (UnsafePointer<UInt8>?, UInt, UnsafePointer<UInt8>?, UInt) -> DashSDKResult
    ) throws -> Self {
        var result = transaction.withUnsafeBytes { tx in
            (witness ?? Data()).withUnsafeBytes { bytes in
                call(tx.bindMemory(to: UInt8.self).baseAddress, UInt(tx.count),
                     bytes.bindMemory(to: UInt8.self).baseAddress, UInt(bytes.count))
            }
        }
        defer { dash_sdk_result_free(&result) }
        if let error = result.error { throw SDKError.fromDashSDKError(error.pointee) }
        guard let data = result.data else { throw SDKError.serializationError("Missing transition pair") }
        let json = String(cString: data.assumingMemoryBound(to: CChar.self))
        return try Self(BatchJSONObject(BatchJSONValue(json: json), path: "transition"))
    }
}

extension SDK {
    /// Send signed bytes unchanged. Broadcast success does not prove inclusion.
    public func broadcastTransition(transaction: Data, witness: Data? = nil) async throws -> TransitionPair {
        try await Task.detached(priority: .userInitiated) { [self] in
            guard let handle else { throw SDKError.invalidState("SDK not initialized") }
            return try withExtendedLifetime(self) {
                try TransitionPair.read(transaction, witness) { tx, len, bytes, count in
                    dash_sdk_transition_broadcast(handle, tx, len, bytes, count)
                }
            }
        }.value
    }

    /// A missing receipt means the SDK has not proved inclusion. A pruned witness may be omitted.
    public func verifiedTransitionReceipt(
        transaction: Data, witness: Data? = nil
    ) async throws -> VerifiedTransactionReceipt? {
        try await Task.detached(priority: .userInitiated) { [self] in
            guard let handle else { throw SDKError.invalidState("SDK not initialized") }
            return try withExtendedLifetime(self) {
                try TransitionPair.read(transaction, witness) { tx, len, bytes, count in
                    dash_sdk_verified_transition_receipt(handle, tx, len, bytes, count)
                }.receipt
            }
        }.value
    }
}
