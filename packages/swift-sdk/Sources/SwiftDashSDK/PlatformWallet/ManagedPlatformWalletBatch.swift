import Foundation
import DashSDKFFI

// MARK: - Atomic batches

extension ManagedPlatformWallet {
    /// Sign, send and wait for one atomic batch of document and token items,
    /// signed by `identityId`, an identity this wallet holds.
    ///
    /// All of `items` go to Rust as one list, in order, in one call
    /// (`platform_wallet_batch_execute`). The wallet chooses the signing key
    /// (an `AUTHENTICATION` key at the highest level any item demands, whose
    /// bounds cover every item), reserves the nonces, checks the balance
    /// floor, signs once, sends, verifies the outcome and keeps a record of
    /// the batch until a proof resolves it. The batch executes all or
    /// nothing. It takes at least two items: one item keeps the typed result
    /// of its own call.
    ///
    /// The result's `intent` is the wallet's record. On failure the error's
    /// `intent` is that record whenever the batch was signed; while
    /// `mayStillExecute` holds, the wallet keeps every attempt and its nonces
    /// reserved, and the items must not be signed again, together or one by
    /// one.
    ///
    /// Lifetime contract: the wallet and `signer` are pinned with
    /// `withExtendedLifetime` across the synchronous FFI call (Rust holds a
    /// `passUnretained` ctx pointer to the signer).
    ///
    /// - Parameters:
    ///   - items: The batch, in wire order.
    ///   - identityId: The signing identity's 32-byte id.
    ///   - userFeeIncrease: The fee increase for the whole batch; 0 for none.
    ///   - signer: Holds the identity's private keys.
    /// - Returns: The outcome in its two parts, with the wallet's record.
    /// - Throws: `BatchError`.
    public func executeBatch(
        _ items: [BatchItem],
        identityId: Identifier,
        userFeeIncrease: UInt16 = 0,
        signer: KeychainSigner
    ) async throws -> BatchResult {
        // The FFI reads exactly 32 bytes of the identity id.
        guard identityId.count == 32 else {
            throw BatchError.sdkError("identityId must be exactly 32 bytes")
        }
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] in
            try BatchExecution.run(items, shape: .walletEnvelope) { itemsJSON in
                // Both are owned C strings; each is freed once with
                // `platform_wallet_string_free`.
                var resultJSON: UnsafeMutablePointer<CChar>? = nil
                var errorJSON: UnsafeMutablePointer<CChar>? = nil
                defer {
                    if let resultJSON { platform_wallet_string_free(resultJSON) }
                    if let errorJSON { platform_wallet_string_free(errorJSON) }
                }

                let result = withExtendedLifetime((self, signer)) {
                    identityId.withUnsafeBytes { identity in
                        itemsJSON.withCString { itemsText in
                            platform_wallet_batch_execute(
                                handle,
                                identity.bindMemory(to: UInt8.self).baseAddress,
                                itemsText,
                                userFeeIncrease,
                                signer.handle,
                                &resultJSON,
                                &errorJSON
                            )
                        }
                    }
                }
                // Owns the result's message and frees it once.
                let wrapped = PlatformWalletResult(result)
                guard wrapped.isSuccess else {
                    return BatchNativeOutput(
                        succeeded: false,
                        resultJSON: nil,
                        errorMessage: PlatformWalletError(result: wrapped).localizedDescription,
                        errorJSON: BatchExecution.text(errorJSON))
                }
                return BatchNativeOutput(
                    succeeded: true,
                    resultJSON: BatchExecution.text(resultJSON),
                    errorMessage: "",
                    errorJSON: nil)
            }
        }.value
    }
}
