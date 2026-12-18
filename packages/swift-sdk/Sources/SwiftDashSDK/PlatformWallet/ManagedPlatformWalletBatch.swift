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
    /// `intent` is that record whenever it could be read, and the error's
    /// `mayStillExecute`, not whether it has an intent, says whether the
    /// batch may still execute. While it holds, the wallet keeps every
    /// attempt and its nonces reserved, and the items must not be signed
    /// again, together or one by one.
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
                return BatchNativeOutput(
                    wallet: PlatformWalletResult(result),
                    resultJSON: BatchExecution.text(resultJSON),
                    errorJSON: BatchExecution.text(errorJSON))
            }
        }.value
    }
}

extension BatchNativeOutput {
    /// What `platform_wallet_batch_execute` returned: its result, with the
    /// class Rust gave a failure, and the JSON it wrote.
    init(wallet result: PlatformWalletResult, resultJSON: String?, errorJSON: String?) {
        guard result.isSuccess else {
            self.init(
                succeeded: false,
                resultJSON: nil,
                errorMessage: PlatformWalletError(result: result).localizedDescription,
                errorJSON: errorJSON,
                payment: result.paymentClass)
            return
        }
        self.init(succeeded: true, resultJSON: resultJSON, errorMessage: "", errorJSON: nil)
    }
}
