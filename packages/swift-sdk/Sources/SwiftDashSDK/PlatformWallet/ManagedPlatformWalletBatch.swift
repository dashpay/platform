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
    /// The wallet keeps that record in the shielded store its manager opens:
    /// call `PlatformWalletManager.configureShielded(dbPath:)` once per
    /// manager, in every process. Every wallet of the manager then has the
    /// store, with no `bindShielded` and no seed. Before that call the wallet
    /// signs nothing and this throws with the wallet's
    /// `.pendingBatchStoreUnavailable` (code 110).
    ///
    /// A returned value means the batch was sent, its wait came back with a
    /// verified outcome, and nothing refused it. The result's `intent` is the
    /// wallet's record. `.failure` says only that the outcome, or the wallet's
    /// record beside it, could not be read here (``WaitEvidenceError``), not
    /// whether the batch executed: never sign its items again, together or one
    /// by one. The record is not handed out with it, so read
    /// `listPendingBatches(identityId:)` for whether the wallet still holds
    /// the batch as unresolved, as it does after an outcome without a receipt.
    ///
    /// A thrown error's `intent` is the wallet's record whenever it could be
    /// read, and the error's `mayStillExecute`, not whether it has an intent,
    /// says whether the batch may still execute. While it holds, the wallet
    /// keeps every attempt and its nonces reserved, and the items must not be
    /// signed again either.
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
    /// - Returns: The outcome in its two parts, with the wallet's record
    ///   (`.success`), or the reason there is none: `.notWritten` when the
    ///   call wrote none, `.unreadable` when this SDK could not read it, a
    ///   missing or incomplete wallet record included.
    /// - Throws: `BatchError`, only for a call that failed or an input refused
    ///   before it.
    public func executeBatch(
        _ items: [BatchItem],
        identityId: Identifier,
        userFeeIncrease: UInt16 = 0,
        signer: KeychainSigner
    ) async throws -> Result<BatchResult, WaitEvidenceError> {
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

    /// The batches `identityId` signed that no proof has resolved yet, oldest
    /// first, read from the wallet's durable store
    /// (`platform_wallet_batch_list_pending`). They outlive the process: after
    /// a restart, a wallet of a manager on which
    /// `PlatformWalletManager.configureShielded(dbPath:)` has run with the
    /// same file lists the same records, with no `bindShielded`.
    ///
    /// A listed batch is one no proof has resolved: it may still execute, its
    /// nonces stay reserved, and its items must not be signed again until
    /// `resolvePendingBatch(identityId:intentId:)` settles it. Reading the
    /// list signs and sends nothing.
    ///
    /// Lifetime contract: the wallet is pinned with `withExtendedLifetime`
    /// across the synchronous FFI call.
    ///
    /// - Parameter identityId: The signing identity's 32-byte id.
    /// - Returns: The wallet's records, each with its `wallet` fields.
    /// - Throws: `PlatformWalletError.invalidParameter` for an id that is not
    ///   32 bytes; `.pendingBatchStoreUnavailable` when the wallet has no
    ///   durable store (`configureShielded` has not run on its manager in
    ///   this process); `.pendingBatchLookup` when the store could not be
    ///   read; `.notFound` when the wallet is not loaded;
    ///   `.deserialization` when the list could not be read.
    public func listPendingBatches(identityId: Identifier) async throws -> [BatchIntent] {
        // The FFI reads exactly 32 bytes of the identity id.
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be exactly 32 bytes")
        }
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] in
            // An owned C string, freed once with `platform_wallet_string_free`.
            var listJSON: UnsafeMutablePointer<CChar>? = nil
            defer { if let listJSON { platform_wallet_string_free(listJSON) } }

            let result = withExtendedLifetime(self) {
                identityId.withUnsafeBytes { identity in
                    platform_wallet_batch_list_pending(
                        handle,
                        identity.bindMemory(to: UInt8.self).baseAddress,
                        &listJSON
                    )
                }
            }
            try result.check()
            // Listing is a read: an output that cannot be read carries no
            // payment class.
            guard let json = BatchExecution.text(listJSON) else {
                throw PlatformWalletError.deserialization("the pending batch list call succeeded but returned no list")
            }
            do {
                return try BatchIntent.decode(pendingJSON: json)
            } catch {
                throw PlatformWalletError.deserialization("the pending batch list could not be read: \(error)")
            }
        }.value
    }

    /// Reconcile one stored batch by proof (`platform_wallet_batch_resolve_pending`),
    /// without signing or sending anything. Call it only after the call that
    /// submitted the batch has returned.
    ///
    /// Rust looks up the batch's attempts by their ids, reconciles its
    /// reserved nonces against what Platform proves, and keeps the result.
    /// The returned record's state says what was proved:
    ///
    /// - `.included`: a block holds one attempt, with the receipt that proves
    ///   its result code;
    /// - `.firstNonceConsumed`: the batch's first nonce on at least one of its
    ///   contracts is proved consumed, so no attempt can be included any more,
    ///   though which transition consumed it is not proved;
    /// - `.unresolved`: nothing was proved yet. The batch may still execute
    ///   and its nonces stay reserved; resolve it again later.
    ///
    /// A resolved record leaves the store, so it is no longer listed by
    /// `listPendingBatches(identityId:)`.
    ///
    /// Lifetime contract: the wallet is pinned with `withExtendedLifetime`
    /// across the synchronous FFI call.
    ///
    /// - Parameters:
    ///   - identityId: The signing identity's 32-byte id.
    ///   - intentId: The record's 32-byte `intentId`.
    /// - Returns: The updated record, with its `wallet` fields.
    /// - Throws: `BatchError.resolutionFailed` with the wallet's typed error
    ///   (an id that is not 32 bytes, no durable store, no such batch, a
    ///   store that could not be read, a wallet that is not loaded, a failed
    ///   proof lookup or reconciliation) and, when Rust returned it, the
    ///   stored record as its `intent`; `.unreadableOutcome` for output that
    ///   could not be read. Rust classes every failed resolution
    ///   `.maybeSent`: read `mayStillExecute`, never the absence of a record,
    ///   before signing the items again.
    public func resolvePendingBatch(identityId: Identifier, intentId: Data) async throws -> BatchIntent {
        try await recoverBatch(identityId: identityId, intentId: intentId, call: platform_wallet_batch_resolve_pending)
    }

    /// Resend the stored attempt without signing again. The returned record may still be unresolved.
    public func retryPendingBatch(identityId: Identifier, intentId: Data) async throws -> BatchIntent {
        try await recoverBatch(identityId: identityId, intentId: intentId) { wallet, identity, intent, output, _ in
            platform_wallet_batch_retry_pending(wallet, identity, intent, output)
        }
    }

    private func recoverBatch(
        identityId: Identifier,
        intentId: Data,
        call: @escaping @Sendable (
            UInt64, UnsafePointer<UInt8>?, UnsafePointer<UInt8>?,
            UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?, UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
        ) -> PlatformWalletFFIResult
    ) async throws -> BatchIntent {
        // The FFI reads exactly 32 bytes of each id. Refused here, before
        // Rust can class the failure, so the error has no class and reads as
        // possibly sent.
        guard identityId.count == 32 else {
            throw BatchError.resolutionFailed(.invalidParameter("identityId must be exactly 32 bytes"), intent: nil)
        }
        guard intentId.count == 32 else {
            throw BatchError.resolutionFailed(.invalidParameter("intentId must be exactly 32 bytes"), intent: nil)
        }
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Both are owned C strings; each is freed once with
            // `platform_wallet_string_free`.
            var recordJSON: UnsafeMutablePointer<CChar>? = nil
            var errorJSON: UnsafeMutablePointer<CChar>? = nil
            defer {
                if let recordJSON { platform_wallet_string_free(recordJSON) }
                if let errorJSON { platform_wallet_string_free(errorJSON) }
            }

            let result = withExtendedLifetime(self) {
                identityId.withUnsafeBytes { identity in
                    intentId.withUnsafeBytes { intent in
                        call(
                            handle,
                            identity.bindMemory(to: UInt8.self).baseAddress,
                            intent.bindMemory(to: UInt8.self).baseAddress,
                            &recordJSON,
                            &errorJSON
                        )
                    }
                }
            }
            // Owns the result's message and frees it once.
            return try BatchIntent.resolved(
                PlatformWalletResult(result),
                recordJSON: BatchExecution.text(recordJSON),
                errorJSON: BatchExecution.text(errorJSON))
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
