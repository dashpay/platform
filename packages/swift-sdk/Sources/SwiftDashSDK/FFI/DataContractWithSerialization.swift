import Foundation
import DashSDKFFI

/// A data contract as ``SDK/dataContractGetWithSerialization(id:)`` fetched
/// it: its JSON text and its versioned platform serialization, from one
/// round trip.
public struct DataContractWithSerialization: Sendable, Equatable {
    /// The contract as JSON text, written at the SDK's protocol version (the
    /// same text ``SDK/dataContractGetOffMain(id:)`` parses).
    public let json: String
    /// The contract's versioned platform serialization: what
    /// ``SDK/loadKnownContracts(_:)`` and
    /// ``SDK/addContractToContext(contractId:binaryData:)`` take. `nil` when
    /// the response carries none.
    public let binarySerialization: Data?

    public init(json: String, binarySerialization: Data?) {
        self.json = json
        self.binarySerialization = binarySerialization
    }
}

extension SDK {
    /// Fetch the data contract `id` (base58) with both its JSON text and its
    /// serialized bytes, in one round trip. The Kotlin SDK's
    /// `Contracts.fetchWithSerialization`.
    ///
    /// `nonisolated`: the fetch blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor. The native result is copied and
    /// released before this returns, on every path.
    ///
    /// - Returns: The contract's JSON text and serialization.
    /// - Throws: `SDKError.notFound` when Platform holds no contract with this
    ///   id; `SDKError.invalidParameter` for an id that is not a base58
    ///   32-byte identifier, or that holds a NUL character (C would read only
    ///   the part before it); otherwise the error the FFI reports, typed
    ///   (`.networkError`, `.timeout`, ...).
    public nonisolated func dataContractGetWithSerialization(
        id: String
    ) async throws -> DataContractWithSerialization {
        try await performBlockingQuery { handle in
            try Self.fetchDataContractWithSerialization(handle: handle, id: id)
        }
    }

    /// The blocking half of ``dataContractGetWithSerialization(id:)``.
    ///
    /// `dash_sdk_data_contract_fetch_result_free` releases every field the
    /// result owns (contract handle, JSON string, serialized bytes and the
    /// error), so one `defer` covers all exits and the error must NOT also be
    /// freed with `dash_sdk_error_free`.
    private nonisolated static func fetchDataContractWithSerialization(
        handle: OpaquePointer,
        id: String
    ) throws -> DataContractWithSerialization {
        guard !id.utf8.contains(0) else {
            throw SDKError.invalidParameter("id contains a NUL character, which a C string cannot carry")
        }

        var result = id.withCString { idCStr in
            dash_sdk_data_contract_fetch_with_serialization(handle, idCStr, true, true)
        }
        defer { dash_sdk_data_contract_fetch_result_free(&result) }

        if let error = result.error {
            // Built while the result is still alive; the `defer` frees it.
            throw SDKError.fromDashSDKError(error.pointee)
        }

        guard let json = result.json_string else {
            throw SDKError.internalError("No JSON data returned from contract fetch")
        }

        let serialization: Data?
        if let bytes = result.serialized_data {
            guard let count = Int(exactly: result.serialized_data_len) else {
                throw SDKError.serializationError(
                    "Contract serialization length \(result.serialized_data_len) does not fit in memory")
            }
            serialization = Data(bytes: bytes, count: count)
        } else {
            serialization = nil
        }

        return DataContractWithSerialization(
            json: String(cString: json),
            binarySerialization: serialization)
    }
}
