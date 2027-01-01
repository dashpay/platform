import Foundation
import DashSDKFFI

/// What one native batch call returned, copied out of the C strings it
/// handed over (which the caller frees).
struct BatchNativeOutput: Sendable {
    /// Whether the call succeeded.
    var succeeded: Bool
    /// On success, the outcome's JSON, `nil` when the call wrote none.
    var resultJSON: String?
    /// On failure, the native error's message.
    var errorMessage: String
    /// On failure, the envelope `{"error", "intent"}` when the call wrote one.
    var errorJSON: String?
    /// On failure, whether the batch may have left the wallet, as Rust
    /// classified it; `nil` where the call gives no class
    /// (`dash_sdk_batch_execute`) or Rust classified none, which reads as
    /// possibly sent.
    var payment: PlatformPaymentClass? = nil
}

/// The one path both batch wrappers take: the items become one JSON list,
/// that list goes to exactly one native call, and its output becomes a
/// `BatchResult`, the reason a successful call handed out none
/// (``WaitEvidenceError``), or the `BatchError` of a failed one.
enum BatchExecution {
    /// The shape of a successful call's JSON.
    enum ResultShape {
        /// `dash_sdk_batch_execute`: the outcome alone.
        case outcome
        /// `platform_wallet_batch_execute`: `{"result", "intent"}`.
        case walletEnvelope
    }

    /// Throws only when the items could not be written or the call failed.
    /// Once the call succeeded nothing throws: its outcome is read by the one
    /// reader of a successful call's output.
    static func run(
        _ items: [BatchItem],
        shape: ResultShape,
        call: (String) -> BatchNativeOutput
    ) throws -> Result<BatchResult, WaitEvidenceError> {
        let itemsJSON: String
        do {
            itemsJSON = try BatchItem.wireJSON(items)
        } catch {
            throw BatchError.sdkError("the batch items could not be written as JSON: \(error)")
        }
        let output = call(itemsJSON)
        guard output.succeeded else {
            throw BatchError(nativeMessage: output.errorMessage, envelopeJSON: output.errorJSON, payment: output.payment)
        }
        return WaitEvidenceError.read(text: output.resultJSON) { json in
            switch shape {
            case .outcome: return try BatchResult.decode(sdkJSON: json)
            case .walletEnvelope: return try BatchResult.decode(walletJSON: json)
            }
        }
    }

    /// The text of an owned C string, or `nil` for a null pointer.
    static func text(_ pointer: UnsafeMutablePointer<CChar>?) -> String? {
        pointer.map { String(cString: $0) }
    }
}

// MARK: - SDK

extension SDK {
    /// Build, sign, send and wait for one atomic batch of document and token
    /// items, signed by `ownerId` with `signingKey`.
    ///
    /// All of `items` go to Rust as one list, in order, in one call
    /// (`dash_sdk_batch_execute`). Rust reserves the nonces, checks the
    /// balance floor, signs the batch once, sends it, and verifies the
    /// outcome; it executes all or nothing. A batch takes at least two items:
    /// one item keeps the typed result of its own call.
    ///
    /// A returned value means the batch was sent, its wait came back with a
    /// verified outcome, and nothing refused it. `.failure` says only that the
    /// outcome could not be read here (``WaitEvidenceError``), not whether the
    /// batch executed: never sign its items again, together or one by one.
    ///
    /// The SDK keeps no record of a signed batch, and a `.failure` names none.
    /// When the call fails after signing, the thrown error's `intent` names
    /// the batch, and while `mayStillExecute` holds the items must not be
    /// signed again either. `ManagedPlatformWallet.executeBatch` keeps that
    /// record.
    ///
    /// - Parameters:
    ///   - items: The batch, in wire order.
    ///   - ownerId: The 32-byte id of the identity that signs and pays.
    ///   - signingKey: The `AUTHENTICATION` key that signs, at the highest
    ///     level any item demands (`CRITICAL` with a token item). It is
    ///     passed by id, type, purpose, security level and bytes.
    ///   - signer: Holds the key's private material; kept alive for the call.
    ///   - putSettings: Optional request settings; its `user_fee_increase`
    ///     applies to the whole batch, and `skip_state_before_block` set to
    ///     true asks the node for no state before the batch's block (the
    ///     result's `stateBeforeBlock` is then `.notInResponse`). A zeroed
    ///     `DashSDKPutSettings()` asks for it, as `nil` does.
    /// - Returns: The outcome in its two parts, with the state before its
    ///   block (`.success`), or the reason there is none: `.notWritten` when
    ///   the call wrote none, `.unreadable` when this SDK could not read it.
    /// - Throws: `BatchError`, only for a call that failed or an input refused
    ///   before it.
    public func executeBatch(
        _ items: [BatchItem],
        ownerId: Identifier,
        signingKey: IdentityPublicKey,
        signer: KeychainSigner,
        putSettings: DashSDKPutSettings? = nil
    ) async throws -> Result<BatchResult, WaitEvidenceError> {
        try await Task.detached(priority: .userInitiated) { [self] in
            guard let handle = self.handle else {
                throw BatchError.sdkError("SDK not initialized")
            }
            // The FFI reads exactly 32 bytes of the owner id.
            guard ownerId.count == 32 else {
                throw BatchError.sdkError("ownerId must be exactly 32 bytes")
            }
            let key = try Self.batchKeyHandle(signingKey)
            defer { dash_sdk_identity_public_key_destroy(key) }

            return try BatchExecution.run(items, shape: .outcome) { itemsJSON in
                var errorJSON: UnsafeMutablePointer<CChar>? = nil
                defer { if let errorJSON { dash_sdk_string_free(errorJSON) } }

                // Pin the SDK and the signer for the whole call: Rust holds an
                // unretained pointer to the signer while it signs.
                var result = withExtendedLifetime((self, signer)) {
                    ownerId.withUnsafeBytes { owner in
                        itemsJSON.withCString { itemsText in
                            withOptionalPointer(to: putSettings) { settings in
                                dash_sdk_batch_execute(
                                    handle,
                                    owner.bindMemory(to: UInt8.self).baseAddress,
                                    itemsText,
                                    key,
                                    signer.handle,
                                    settings,
                                    &errorJSON
                                )
                            }
                        }
                    }
                }
                // Frees the outcome string or the error, whichever the call set.
                defer { dash_sdk_result_free(&result) }

                if let error = result.error {
                    return BatchNativeOutput(
                        succeeded: false,
                        resultJSON: nil,
                        errorMessage: SDKError.fromDashSDKError(error.pointee).localizedDescription,
                        errorJSON: BatchExecution.text(errorJSON))
                }
                return BatchNativeOutput(
                    succeeded: true,
                    resultJSON: result.data.map { String(cString: $0.assumingMemoryBound(to: CChar.self)) },
                    errorMessage: "",
                    errorJSON: nil)
            }
        }.value
    }

    /// A native handle of `key`, destroyed by the caller with
    /// `dash_sdk_identity_public_key_destroy`.
    private static func batchKeyHandle(_ key: IdentityPublicKey) throws -> OpaquePointer {
        var result = key.data.withUnsafeBytes { bytes in
            dash_sdk_identity_public_key_create_from_data(
                UInt32(key.id),
                key.keyType.ffiValue,
                key.purpose.ffiValue,
                key.securityLevel.ffiValue,
                bytes.bindMemory(to: UInt8.self).baseAddress,
                UInt(key.data.count),
                key.readOnly,
                key.disabledAt ?? 0
            )
        }
        if let error = result.error {
            let message = SDKError.fromDashSDKError(error.pointee).localizedDescription
            dash_sdk_result_free(&result)
            throw BatchError.sdkError("the signing key could not be read: \(message)")
        }
        guard let handle = result.data else {
            throw BatchError.sdkError("the signing key could not be read")
        }
        return OpaquePointer(handle)
    }
}

/// Calls `body` with a pointer to `value` while it runs, or with `nil`.
private func withOptionalPointer<T, R>(to value: T?, _ body: (UnsafePointer<T>?) -> R) -> R {
    guard var value else { return body(nil) }
    return withUnsafePointer(to: &value) { body($0) }
}
