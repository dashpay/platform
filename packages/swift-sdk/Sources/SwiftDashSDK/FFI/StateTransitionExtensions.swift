import Foundation
import DashSDKFFI

// MARK: - Sendable wrappers
private final class SendableOpaque: @unchecked Sendable { let p: OpaquePointer; init(_ p: OpaquePointer) { self.p = p } }

// MARK: - Key Selection Helpers

/// Ask the SUPPLIED signer — not `KeychainManager.shared` — whether it holds
/// signable private material for `key`. Pure marshalling: it ships the key's
/// raw public-key bytes + `KeyType` discriminant byte across the FFI and
/// returns the signer's own verdict via `dash_sdk_signer_can_sign`. The
/// availability *decision* lives entirely in Rust / the signer; Swift only
/// converts the bytes. Never pulls private-key material across the boundary.
///
/// `key.keyType.rawValue` is the dpp `KeyType` discriminant (0–13) the Rust
/// side expects; identity keys only.
func signerCanSign(_ signer: OpaquePointer, _ key: IdentityPublicKey) -> Bool {
    key.data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> Bool in
        dash_sdk_signer_can_sign(
            signer,
            raw.bindMemory(to: UInt8.self).baseAddress,
            UInt(key.data.count),
            key.keyType.rawValue
        )
    }
}

/// Calls `body` with the creation options of a document write, or with null when it states
/// none of them.
///
/// `signerIdentityId` is the identity whose key signs: the document's owner, or an identity the
/// document type's permissions grant the action on a document it does not own. `contestFund` is
/// the most a contested create pays into the contest it joins, and `actionFeeAgreement` what
/// the signer agrees to pay in action fees. The options and what they point at are only valid
/// while `body` runs.
func withDocumentCreationOptions<T>(
    signerIdentityId: Identifier? = nil,
    contestFund: UInt64? = nil,
    actionFeeAgreement: DocumentActionFeeAgreement?,
    _ body: (UnsafePointer<DashSDKStateTransitionCreationOptions>?) -> T
) -> T {
    guard signerIdentityId != nil || contestFund != nil || actionFeeAgreement != nil else {
        return body(nil)
    }
    return actionFeeAgreement.withFFIPointer { agreement -> T in
        var options = DashSDKStateTransitionCreationOptions()
        options.contest_fund = contestFund ?? 0
        options.action_fee_agreement = agreement
        guard let signerIdentityId else {
            return withUnsafePointer(to: &options) { body($0) }
        }
        return signerIdentityId.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> T in
            options.signer_identity_id = raw.bindMemory(to: UInt8.self).baseAddress
            return withUnsafePointer(to: &options) { body($0) }
        }
    }
}

/// The AUTHENTICATION key a document operation signs with: one the supplied
/// `signer` can sign with (`KeyManager.findDocumentSigningKey`), CRITICAL keys
/// first, at a level that may sign for a document type requiring
/// `minimumSecurityLevel`, or for one requiring MEDIUM, the weakest
/// requirement, when it is not given. No document type can require MASTER (its
/// schema takes 1 to 3), so leaving out MASTER keys then loses no valid key.
///
/// The order of the keys is Swift's own. The wallet's document calls
/// (`ManagedPlatformWallet.createDocument` and its siblings) leave the whole
/// choice to Rust; moving these calls there is dashpay/platform#6505.
@MainActor
func selectSigningKey(
    from identity: DPPIdentity,
    operation: String,
    signer: OpaquePointer,
    minimumSecurityLevel: SecurityLevel? = nil
) -> IdentityPublicKey? {
    print("🔑 [\(operation)] Selecting public key for identity \(identity.id.toBase58String())")
    guard let key = KeyManager.withSharedKeychain().findDocumentSigningKey(
        for: identity,
        requirement: minimumSecurityLevel ?? .medium,
        signer: signer
    ) else {
        print("❌ [\(operation)] No AUTHENTICATION key the signer can sign with")
        return nil
    }
    print("📝 [\(operation)] Selected AUTHENTICATION key #\(key.id) (security \(key.securityLevel.name))")
    return key
}

/// Why ``selectSigningKey(from:operation:signer:minimumSecurityLevel:)`` found no key.
private func noSigningKey(atLeast level: SecurityLevel?) -> SDKError {
    let required = level.map { " with security \($0.name) or higher" } ?? ""
    return .invalidParameter("No authentication key\(required) that the signer can sign with")
}

/// Helper to create a public key handle from an IdentityPublicKey
private func createPublicKeyHandle(from key: IdentityPublicKey, operation: String) -> OpaquePointer? {
    let keyData = key.data
    let keyType = key.keyType.ffiValue
    let purpose = key.purpose.ffiValue
    let securityLevel = key.securityLevel.ffiValue

    let keyResult = keyData.withUnsafeBytes { dataPtr in
        dash_sdk_identity_public_key_create_from_data(
            UInt32(key.id),
            keyType,
            purpose,
            securityLevel,
            dataPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
            UInt(keyData.count),
            key.readOnly,
            key.disabledAt ?? 0
        )
    }

    guard keyResult.error == nil else {
        let errorString = keyResult.error?.pointee.message != nil ?
            String(cString: keyResult.error!.pointee.message) : "Failed to create public key handle"
        print("❌ [\(operation)] Key handle creation failed: \(errorString)")
        dash_sdk_error_free(keyResult.error)
        return nil
    }

    guard let keyHandle = keyResult.data else {
        print("❌ [\(operation)] Invalid public key handle")
        return nil
    }

    print("✅ [\(operation)] Public key handle created from local data")
    return OpaquePointer(keyHandle)
}

// MARK: - State Transition Extensions

@MainActor
extension SDK {

    // MARK: - Helpers (nonisolated)

    /// JSON-encode a contract sub-payload off-actor for FFI hand-off.
    /// Used by `dataContractCreate` to serialize document schemas,
    /// token schemas, groups, keywords, and config — every payload
    /// the FFI accepts as a JSON string. `allowEmpty: false` returns
    /// `nil` for empty containers so callers can drop the parameter
    /// entirely (the FFI treats a missing pointer as "field absent",
    /// which lets the V1 deserializer fall back to its serde default).
    nonisolated fileprivate static func encodeContractField(
        _ value: Any,
        fieldName: String,
        allowEmpty: Bool
    ) throws -> String? {
        if !allowEmpty {
            if let dict = value as? [String: Any], dict.isEmpty { return nil }
            if let arr = value as? [Any], arr.isEmpty { return nil }
        }
        guard JSONSerialization.isValidJSONObject(value) else {
            throw SDKError.serializationError("\(fieldName) is not JSON-serializable")
        }
        guard let data = try? JSONSerialization.data(withJSONObject: value),
              let str = String(data: data, encoding: .utf8) else {
            throw SDKError.serializationError("Failed to serialize \(fieldName)")
        }
        return str
    }

    /// Run `body` with parallel C-string pointers for each input,
    /// where `nil` Swift entries map to NULL pointers. The caller
    /// receives an array `ptrs` whose `ptrs[i]` is either a valid
    /// `UnsafePointer<CChar>` for the duration of the call or
    /// `nil`. Implemented recursively over `inputs.indices` so
    /// every backing `String`'s lifetime extends through the
    /// entire body — six nested `withCString` calls in source form
    /// without the visual nesting.
    nonisolated fileprivate static func withOptionalCStrings<R>(
        _ inputs: [String?],
        _ body: ([UnsafePointer<CChar>?]) -> R
    ) -> R {
        var collected: [UnsafePointer<CChar>?] = Array(repeating: nil, count: inputs.count)
        func step(_ index: Int) -> R {
            if index == inputs.count {
                return body(collected)
            }
            switch inputs[index] {
            case .some(let s):
                return s.withCString { ptr in
                    collected[index] = ptr
                    let result = step(index + 1)
                    collected[index] = nil
                    return result
                }
            case .none:
                return step(index + 1)
            }
        }
        return step(0)
    }

    // MARK: - Identity Handle Management

    /// Convert a DPPIdentity to an identity handle
    /// The returned handle must be freed with dash_sdk_identity_destroy when done
    nonisolated public func identityToHandle(_ identity: DPPIdentity) throws -> OpaquePointer {
        // Convert identity ID to 32-byte array
        let idBytes = identity.id // identity.id is already Data
        guard idBytes.count == 32 else {
            throw SDKError.invalidParameter("Identity ID must be 32 bytes")
        }

        // Convert public keys to C structs
        let publicKeyData = try identity.publicKeys.values.compactMap { key throws -> DashSDKPublicKeyData? in
            let keyData = key.data
            let keyId: UInt8 = try Self.narrowedFFIArgument(key.id, "identity key id")

            // Map Swift enums to C values
            let purpose = key.purpose.ffiValue
            let securityLevel = key.securityLevel.ffiValue
            let keyType = key.keyType.ffiValue

            return DashSDKPublicKeyData(
                id: keyId,
                purpose: purpose,
                security_level: securityLevel,
                key_type: keyType,
                read_only: key.readOnly,
                data: keyData.withUnsafeBytes { $0.baseAddress?.assumingMemoryBound(to: UInt8.self) } ?? nil,
                data_len: UInt(keyData.count),
                disabled_at: key.disabledAt ?? 0
            )
        }

        // Call the FFI function
        let result = idBytes.withUnsafeBytes { idPtr in
            publicKeyData.withUnsafeBufferPointer { keysPtr in
                dash_sdk_identity_create_from_components(
                    idPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
                    keysPtr.baseAddress,
                    UInt(keysPtr.count),
                    identity.balance,
                    UInt64(identity.revision)
                )
            }
        }

        if let error = result.error {
            let errorString = String(cString: error.pointee.message)
            dash_sdk_error_free(error)
            throw SDKError.internalError(errorString)
        }

        guard let handle = result.data else {
            throw SDKError.internalError("No identity handle returned")
        }

        return OpaquePointer(handle)!
    }

    // MARK: - Identity State Transitions

    /// Create a new identity (returns a dictionary for now)
    public func identityCreate() async throws -> [String: Any] {
        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                let result = dash_sdk_identity_create(handle)

                if result.error == nil {
                    if result.data_type.rawValue == 3, // ResultIdentityHandle
                       let identityHandle = result.data {
                        // Get identity info from the handle
                        let idPtr = OpaquePointer(identityHandle)
                        let infoPtr = dash_sdk_identity_get_info(idPtr)

                        if let info = infoPtr {
                            // Convert the C struct to a Swift dictionary
                            let idString = String(cString: info.pointee.id)
                            let balance = info.pointee.balance
                            let revision = info.pointee.revision
                            let publicKeysCount = info.pointee.public_keys_count

                            let identityDict: [String: Any] = [
                                "id": idString,
                                "balance": balance,
                                "revision": revision,
                                "publicKeysCount": publicKeysCount
                            ]

                            // Free the identity info structure
                            dash_sdk_identity_info_free(info)

                            // Destroy the identity handle
                            dash_sdk_identity_destroy(idPtr)

                            continuation.resume(returning: identityDict)
                        } else {
                            // Destroy the identity handle
                            dash_sdk_identity_destroy(idPtr)
                            continuation.resume(throwing: SDKError.internalError("Failed to get identity info"))
                        }
                    } else {
                        continuation.resume(throwing: SDKError.internalError("Invalid result type"))
                    }
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                }
            }
        }
    }

    /// Transfer credits between identities
    public func identityTransferCredits(
        fromIdentity: OpaquePointer,
        toIdentityId: String,
        amount: UInt64,
        publicKeyId: UInt32 = 0,
        signer: OpaquePointer
    ) async throws -> (senderBalance: UInt64, receiverBalance: UInt64) {
        try await identityTransferCredits(
            fromIdentity: fromIdentity, toIdentityId: toIdentityId, amount: amount,
            publicKeyId: publicKeyId, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``identityTransferCredits(fromIdentity:toIdentityId:amount:publicKeyId:signer:)``
    /// with the evidence of its wait: what Rust verified beside the two balances.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func identityTransferCreditsWithWaitResult(
        fromIdentity: OpaquePointer,
        toIdentityId: String,
        amount: UInt64,
        publicKeyId: UInt32 = 0,
        signer: OpaquePointer
    ) async throws -> TypedWaitResult<(senderBalance: UInt64, receiverBalance: UInt64)> {
        let (value, evidence) = try await identityTransferCredits(
            fromIdentity: fromIdentity, toIdentityId: toIdentityId, amount: amount,
            publicKeyId: publicKeyId, signer: signer, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func identityTransferCredits<Evidence>(
        fromIdentity: OpaquePointer,
        toIdentityId: String,
        amount: UInt64,
        publicKeyId: UInt32,
        signer: OpaquePointer,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (senderBalance: UInt64, receiverBalance: UInt64), evidence: Evidence) {
        let fromBox = SendableOpaque(fromIdentity)
        let signerBox = SendableOpaque(signer)
        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Transfer credits
                let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    toIdentityId.withCString { toIdCStr in
                        dash_sdk_identity_transfer_credits_with_wait_result(
                            handle,
                            fromBox.p,
                            toIdCStr,
                            amount,
                            publicKeyId,
                            signerBox.p,
                            nil,  // Default put settings
                            waitResultOut
                        )
                    }
                }

                if result.error == nil {
                    if let transferResultPtr = result.data {
                        let transferResult = transferResultPtr.assumingMemoryBound(to: DashSDKTransferCreditsResult.self).pointee
                        let senderBalance = transferResult.sender_balance
                        let receiverBalance = transferResult.receiver_balance

                        // Free the transfer result
                        dash_sdk_transfer_credits_result_free(transferResultPtr.assumingMemoryBound(to: DashSDKTransferCreditsResult.self))

                        continuation.resume(returning: waitEvidence.result(
                            (senderBalance: senderBalance, receiverBalance: receiverBalance), waitEvidenceJSON))
                    } else {
                        continuation.resume(throwing: SDKError.internalError("No data returned"))
                    }
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        errorString, ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Withdraw credits from identity
    public func identityWithdraw(
        identity: OpaquePointer,
        amount: UInt64,
        toAddress: String,
        coreFeePerByte: UInt32 = 0,
        publicKeyId: UInt32 = 0,
        signer: OpaquePointer
    ) async throws -> UInt64 {
        try await identityWithdraw(
            identity: identity, amount: amount, toAddress: toAddress, coreFeePerByte: coreFeePerByte,
            publicKeyId: publicKeyId, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``identityWithdraw(identity:amount:toAddress:coreFeePerByte:publicKeyId:signer:)``
    /// with the evidence of its wait: what Rust verified beside the new balance.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func identityWithdrawWithWaitResult(
        identity: OpaquePointer,
        amount: UInt64,
        toAddress: String,
        coreFeePerByte: UInt32 = 0,
        publicKeyId: UInt32 = 0,
        signer: OpaquePointer
    ) async throws -> TypedWaitResult<UInt64> {
        let (value, evidence) = try await identityWithdraw(
            identity: identity, amount: amount, toAddress: toAddress, coreFeePerByte: coreFeePerByte,
            publicKeyId: publicKeyId, signer: signer, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func identityWithdraw<Evidence>(
        identity: OpaquePointer,
        amount: UInt64,
        toAddress: String,
        coreFeePerByte: UInt32,
        publicKeyId: UInt32,
        signer: OpaquePointer,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        let idBox = SendableOpaque(identity)
        let signerBox = SendableOpaque(signer)
        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Withdraw credits
                let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    toAddress.withCString { addressCStr in
                        dash_sdk_identity_withdraw_with_wait_result(
                            handle,
                            idBox.p,
                            addressCStr,
                            amount,
                            coreFeePerByte,
                            publicKeyId,
                            signerBox.p,
                            nil,  // Default put settings
                            waitResultOut
                        )
                    }
                }


                if result.error == nil {
                    if let dataPtr = result.data {
                        // The result is a string containing the new balance
                        let balanceString = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
                        // Free the C string
                        dash_sdk_string_free(dataPtr.assumingMemoryBound(to: CChar.self))

                        if let newBalance = UInt64(balanceString) {
                            continuation.resume(returning: waitEvidence.result(newBalance, waitEvidenceJSON))
                        } else {
                            continuation.resume(throwing: SDKError.serializationError("Failed to parse balance"))
                        }
                    } else {
                        continuation.resume(throwing: SDKError.internalError("No data returned"))
                    }
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        errorString, ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    // MARK: - Document State Transitions

    /// Create a new document
    ///
    /// `maxContestFund` is the most, in credits, the owner pays into the
    /// contest a contested document joins, and the owner must hold it;
    /// `nil` states the current fund to join, read just before signing. A
    /// document that joins no contest ignores it.
    ///
    /// `minimumSecurityLevel` is the document type's signature security level:
    /// Platform refuses a key below it. `nil` takes an authentication key of any
    /// level but MASTER, which signs no document.
    ///
    /// `actionFeeAgreement` is what the owner agrees to pay in action fees,
    /// from `documentActionFeeQuote(serializedContract:documentType:action:feeMultiplier:)`
    /// over the contract the user was shown. `nil` agrees to nothing, and
    /// Platform then refuses the write where the document type charges for it
    /// (see ``DocumentActionFeeAgreement``).
    public func documentCreate(
        contractId: String,
        documentType: String,
        ownerIdentity: DPPIdentity,
        properties: [String: Any],
        signer: OpaquePointer,
        maxContestFund: UInt64? = nil,
        minimumSecurityLevel: SecurityLevel? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> [String: Any] {
        try await documentCreate(
            contractId: contractId, documentType: documentType, ownerIdentity: ownerIdentity,
            properties: properties, signer: signer, maxContestFund: maxContestFund,
            minimumSecurityLevel: minimumSecurityLevel,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``documentCreate(contractId:documentType:ownerIdentity:properties:signer:maxContestFund:minimumSecurityLevel:actionFeeAgreement:)``
    /// with the evidence of its wait: what Rust verified beside the created document.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func documentCreateWithWaitResult(
        contractId: String,
        documentType: String,
        ownerIdentity: DPPIdentity,
        properties: [String: Any],
        signer: OpaquePointer,
        maxContestFund: UInt64? = nil,
        minimumSecurityLevel: SecurityLevel? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await documentCreate(
            contractId: contractId, documentType: documentType, ownerIdentity: ownerIdentity,
            properties: properties, signer: signer, maxContestFund: maxContestFund,
            minimumSecurityLevel: minimumSecurityLevel,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func documentCreate<Evidence>(
        contractId: String,
        documentType: String,
        ownerIdentity: DPPIdentity,
        properties: [String: Any],
        signer: OpaquePointer,
        maxContestFund: UInt64?,
        minimumSecurityLevel: SecurityLevel?,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let startTime = Date()
        print("📝 [DOCUMENT CREATE] Starting at \(startTime)")
        print("📝 [DOCUMENT CREATE] Contract ID: \(contractId)")
        print("📝 [DOCUMENT CREATE] Document Type: \(documentType)")
        print("📝 [DOCUMENT CREATE] Owner ID: \(ownerIdentity.idString)")
        // Pre-serialize properties to avoid capturing non-Sendable dictionary in concurrent closure
        guard let propertiesDataPre = try? JSONSerialization.data(withJSONObject: properties),
              let propertiesJsonPre = String(data: propertiesDataPre, encoding: .utf8) else {
            throw SDKError.invalidParameter("Failed to serialize properties to JSON")
        }

        // Select the signing key on the MainActor (KeyManager is @MainActor)
        // before dispatching the FFI work off-actor.
        guard let signingKey = selectSigningKey(
            from: ownerIdentity, operation: "DOCUMENT CREATE", signer: signer,
            minimumSecurityLevel: minimumSecurityLevel
        ) else {
            throw noSigningKey(atLeast: minimumSecurityLevel)
        }

        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    print("❌ [DOCUMENT CREATE] SDK not initialized")
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                print("📝 [DOCUMENT CREATE] Converting properties to JSON...")
                let propertiesJson = propertiesJsonPre
                print("✅ [DOCUMENT CREATE] Properties JSON created: \(propertiesJson.prefix(100))...")

                // 1. Create document using contract from trusted context (no network fetches needed)
                print("📝 [DOCUMENT CREATE] Creating document with contract from trusted context...")
                let identityIdString = ownerIdentity.id.toBase58String()
                print("📝 [DOCUMENT CREATE] Identity ID (base58): \(identityIdString)")

                let createStart = Date()
                let createResult = contractId.withCString { contractIdCStr in
                    documentType.withCString { docTypeCStr in
                        identityIdString.withCString { identityIdCStr in
                            propertiesJson.withCString { propsCStr in
                                var createParams = DashSDKDocumentCreateParams(
                                    data_contract_id: contractIdCStr,
                                    document_type: docTypeCStr,
                                    owner_identity_id: identityIdCStr,
                                    properties_json: propsCStr
                                )
                                return withUnsafePointer(to: &createParams) { paramsPtr in
                                    dash_sdk_document_create(handle, paramsPtr)
                                }
                            }
                        }
                    }
                }
                let createTime = Date().timeIntervalSince(createStart)
                print("⏱️ [DOCUMENT CREATE] Document creation took \(createTime) seconds")

                guard createResult.error == nil else {
                    let errorString = createResult.error?.pointee.message != nil ?
                        String(cString: createResult.error!.pointee.message) : "Failed to create document"
                    print("❌ [DOCUMENT CREATE] Document creation failed: \(errorString)")
                    print("⏱️ [DOCUMENT CREATE] Total time before failure: \(Date().timeIntervalSince(startTime)) seconds")
                    dash_sdk_error_free(createResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                // Extract the document handle and entropy from the result
                guard let resultData = createResult.data else {
                    print("❌ [DOCUMENT CREATE] Invalid document result type")
                    continuation.resume(throwing: SDKError.internalError("Invalid document result type"))
                    return
                }

                // Cast the result data to DashSDKDocumentCreateResult pointer
                let createResultPtr = resultData.assumingMemoryBound(to: DashSDKDocumentCreateResult.self)
                let createResultStruct = createResultPtr.pointee
                let documentHandle = createResultStruct.document_handle
                let entropy = createResultStruct.entropy

                // Free the create result structure (but keep the document handle)
                dash_sdk_document_create_result_free(createResultPtr)

                print("✅ [DOCUMENT CREATE] Document handle created with entropy")

                defer {
                    // Clean up document handle when done
                    dash_sdk_document_free(documentHandle)
                }

                // 2. Create identity public key handle directly from our local data (no network fetch)
                print("📝 [DOCUMENT CREATE] Getting public key handle...")

                // Key selection happened on the MainActor before dispatch.
                let keyToUse = signingKey

                // Create public key handle
                guard let keyHandle = createPublicKeyHandle(from: keyToUse, operation: "DOCUMENT CREATE") else {
                    print("⏱️ [DOCUMENT CREATE] Total time before failure: \(Date().timeIntervalSince(startTime)) seconds")
                    continuation.resume(throwing: SDKError.internalError("Failed to create public key handle"))
                    return
                }

                defer {
                    // Clean up key handle
                    dash_sdk_identity_public_key_destroy(keyHandle)
                }

                // 4. Create put settings (null for defaults)
                let putSettings: UnsafePointer<DashSDKPutSettings>? = nil
                let tokenPaymentInfo: UnsafePointer<DashSDKTokenPaymentInfo>? = nil

                // Use the entropy from document creation (already generated)

                // 5. Put document to platform and wait (using contract ID from trusted context)
                print("🚀 [DOCUMENT CREATE] Submitting document to platform...")
                print("🚀 [DOCUMENT CREATE] This is the NETWORK CALL - using contract from trusted context...")
                let putStart = Date()
                var mutableEntropy = entropy  // Create mutable copy for withUnsafePointer
                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }
                let putResult = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    // Without a stated `maxContestFund` rs-sdk states the current fund to join.
                    withDocumentCreationOptions(
                        contestFund: maxContestFund, actionFeeAgreement: actionFeeAgreement
                    ) { optionsPtr in
                        withUnsafePointer(to: &mutableEntropy) { entropyPtr in
                            contractId.withCString { contractIdCStr in
                                documentType.withCString { docTypeCStr in
                                    dash_sdk_document_put_to_platform_and_wait_with_wait_result(
                                        handle,
                                        documentHandle,
                                        contractIdCStr,
                                        docTypeCStr,
                                        entropyPtr,
                                        keyHandle,
                                        signerBox.p,
                                        tokenPaymentInfo,
                                        putSettings,
                                        optionsPtr,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
                let putTime = Date().timeIntervalSince(putStart)
                print("⏱️ [DOCUMENT CREATE] Platform submission took \(putTime) seconds")
                print("✅ [DOCUMENT CREATE] Received response from platform (no timeout!)")

                if let error = putResult.error {
                    let errorString = error.pointee.message != nil ?
                        String(cString: error.pointee.message) : "Failed to put document to platform"
                    print("❌ [DOCUMENT CREATE] Platform submission failed: \(errorString)")
                    print("⏱️ [DOCUMENT CREATE] Total operation time: \(Date().timeIntervalSince(startTime)) seconds")
                    let failure = SDKError.stateTransitionFailure(errorString, ffiError: error.pointee)
                    dash_sdk_error_free(error)
                    continuation.resume(throwing: failure)
                } else if putResult.data_type == DashSDKFFI.String,
                          let jsonData = putResult.data {
                    // Parse the returned JSON
                    let jsonPtr = jsonData.assumingMemoryBound(to: CChar.self)
                    let jsonString = String(cString: jsonPtr)
                    dash_sdk_string_free(jsonPtr)

                    print("✅ [DOCUMENT CREATE] Success! Total operation time: \(Date().timeIntervalSince(startTime)) seconds")
                    print("📝 [DOCUMENT CREATE] Response: \(jsonString.prefix(200))...")

                    if let data = jsonString.data(using: .utf8),
                       let jsonObject = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                        continuation.resume(returning: waitEvidence.result(jsonObject, waitEvidenceJSON))
                    } else {
                        continuation.resume(returning: waitEvidence.result(
                            ["status": "success", "raw": jsonString], waitEvidenceJSON))
                    }
                } else {
                    if putResult.data_type == DashSDKFFI.ResultDocumentHandle,
                       let createdHandle = putResult.data {
                        dash_sdk_document_free(OpaquePointer(createdHandle))
                    }
                    print("✅ [DOCUMENT CREATE] Success! Total operation time: \(Date().timeIntervalSince(startTime)) seconds")
                    continuation.resume(returning: waitEvidence.result(
                        ["status": "success", "message": "Document created successfully"], waitEvidenceJSON))
                }
            }
        }
    }

    /// Replace an existing document
    ///
    /// `ownerIdentity` is the identity that signs: the document's owner, or an identity the
    /// document type's permissions grant the replace (protocol version 16), whose key and
    /// identity contract nonce then sign it while the document keeps its owner.
    ///
    /// `minimumSecurityLevel` is the document type's signature security level:
    /// Platform refuses a key below it. `nil` takes an authentication key of any
    /// level but MASTER, which signs no document.
    ///
    /// `actionFeeAgreement` is what the signing identity agrees to pay for
    /// the replace, as `documentCreate` takes it.
    public func documentReplace(
        contractId: String,
        documentType: String,
        documentId: String,
        ownerIdentity: DPPIdentity,
        properties: [String: Any],
        signer: OpaquePointer,
        minimumSecurityLevel: SecurityLevel? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> [String: Any] {
        try await documentReplace(
            contractId: contractId, documentType: documentType, documentId: documentId,
            ownerIdentity: ownerIdentity, properties: properties, signer: signer,
            minimumSecurityLevel: minimumSecurityLevel,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``documentReplace(contractId:documentType:documentId:ownerIdentity:properties:signer:minimumSecurityLevel:actionFeeAgreement:)``
    /// with the evidence of its wait: what Rust verified beside the replaced document.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func documentReplaceWithWaitResult(
        contractId: String,
        documentType: String,
        documentId: String,
        ownerIdentity: DPPIdentity,
        properties: [String: Any],
        signer: OpaquePointer,
        minimumSecurityLevel: SecurityLevel? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await documentReplace(
            contractId: contractId, documentType: documentType, documentId: documentId,
            ownerIdentity: ownerIdentity, properties: properties, signer: signer,
            minimumSecurityLevel: minimumSecurityLevel,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func documentReplace<Evidence>(
        contractId: String,
        documentType: String,
        documentId: String,
        ownerIdentity: DPPIdentity,
        properties: [String: Any],
        signer: OpaquePointer,
        minimumSecurityLevel: SecurityLevel?,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        // Pre-serialize properties to avoid capturing non-Sendable dictionary in concurrent closure
        guard let propertiesDataPre = try? JSONSerialization.data(withJSONObject: properties),
              let propertiesJsonPre = String(data: propertiesDataPre, encoding: .utf8) else {
            throw SDKError.invalidParameter("Failed to serialize properties to JSON")
        }
        let startTime = Date()
        print("📝 [DOCUMENT REPLACE] Starting at \(startTime)")
        print("📝 [DOCUMENT REPLACE] Contract: \(contractId), Type: \(documentType), Doc: \(documentId)")

        // Select the signing key on the MainActor (KeyManager is @MainActor)
        // before dispatching the FFI work off-actor.
        guard let signingKey = selectSigningKey(
            from: ownerIdentity, operation: "DOCUMENT REPLACE", signer: signer,
            minimumSecurityLevel: minimumSecurityLevel
        ) else {
            throw noSigningKey(atLeast: minimumSecurityLevel)
        }
        guard ownerIdentity.id.count == 32 else {
            throw SDKError.invalidParameter("The signing identity's id is not 32 bytes")
        }
        let signerIdentityId = ownerIdentity.id

        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // MARK: - Document Replace
                print("📝 [DOCUMENT REPLACE] Starting at \(Date())...")
                let startTime = Date()

                // 1. Fetch the existing document using the new function
                print("📝 [DOCUMENT REPLACE] Fetching existing document...")
                let fetchStart = Date()

                // First fetch the data contract
                let contractResult = contractId.withCString { contractIdCStr in
                    dash_sdk_data_contract_fetch(handle, contractIdCStr)
                }

                guard contractResult.error == nil,
                      let contractHandle = contractResult.data else {
                    if let error = contractResult.error {
                        let errorMsg = String(cString: error.pointee.message)
                        dash_sdk_error_free(error)
                        print("❌ [DOCUMENT REPLACE] Failed to fetch contract: \(errorMsg)")
                        continuation.resume(throwing: SDKError.protocolError(errorMsg))
                    } else {
                        continuation.resume(throwing: SDKError.notFound("Contract not found"))
                    }
                    return
                }

                defer {
                    let dcPtr = OpaquePointer(contractHandle)
                    dash_sdk_data_contract_destroy(dcPtr)
                }

                // Now fetch the document using the contract handle
                let fetchResult = documentType.withCString { docTypeCStr in
                    documentId.withCString { docIdCStr in
                        dash_sdk_document_fetch(
                            handle,
                            OpaquePointer(contractHandle),
                            docTypeCStr,
                            docIdCStr
                        )
                    }
                }

                let fetchTime = Date().timeIntervalSince(fetchStart)
                print("⏱️ [DOCUMENT REPLACE] Document fetch took \(fetchTime) seconds")

                guard fetchResult.error == nil else {
                    let errorString = fetchResult.error?.pointee.message != nil ?
                        String(cString: fetchResult.error!.pointee.message) : "Failed to fetch document"
                    dash_sdk_error_free(fetchResult.error)
                    print("❌ [DOCUMENT REPLACE] Failed to fetch document: \(errorString)")
                    continuation.resume(throwing: SDKError.internalError("Failed to fetch document: \(errorString)"))
                    return
                }

                guard let documentHandle = fetchResult.data else {
                    print("❌ [DOCUMENT REPLACE] Document not found")
                    continuation.resume(throwing: SDKError.notFound("Document not found"))
                    return
                }

                defer {
                    dash_sdk_document_free(OpaquePointer(documentHandle))
                }

                print("✅ [DOCUMENT REPLACE] Document fetched successfully")

                // 2. Update the document properties
                // Use pre-serialized JSON to avoid capturing non-Sendable value types
                // The FFI decodes base58 identifiers and hex/base64 bytes against the document type.
                let propertiesJson = propertiesJsonPre
                let setPropertiesError = contractId.withCString { contractIdCStr in
                    documentType.withCString { docTypeCStr in
                        propertiesJson.withCString { propsCStr in
                            dash_sdk_document_set_properties(
                                handle,
                                OpaquePointer(documentHandle),
                                contractIdCStr,
                                docTypeCStr,
                                propsCStr
                            )
                        }
                    }
                }

                if let error = setPropertiesError {
                    let errorString = String(cString: error.pointee.message)
                    dash_sdk_error_free(error)
                    print("❌ [DOCUMENT REPLACE] Failed to set document properties: \(errorString)")
                    continuation.resume(throwing: SDKError.internalError("Failed to set document properties: \(errorString)"))
                    return
                }

                // 3. Get appropriate key for signing
                print("📝 [DOCUMENT REPLACE] Getting public key handle...")

                // Key selection happened on the MainActor before dispatch.
                let keyToUse = signingKey

                // Create public key handle
                guard let keyHandle = createPublicKeyHandle(from: keyToUse, operation: "DOCUMENT REPLACE") else {
                    continuation.resume(throwing: SDKError.internalError("Failed to create public key handle"))
                    return
                }

                defer {
                    dash_sdk_identity_public_key_destroy(keyHandle)
                }

                // 5. Replace document on platform
                print("🚀 [DOCUMENT REPLACE] Submitting document replace to platform...")
                let replaceStart = Date()

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }
                let replaceResult = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    withDocumentCreationOptions(
                        signerIdentityId: signerIdentityId, actionFeeAgreement: actionFeeAgreement
                    ) { optionsPtr in
                        contractId.withCString { contractIdCStr in
                            documentType.withCString { docTypeCStr in
                                dash_sdk_document_replace_on_platform_and_wait_with_wait_result(
                                    handle,
                                    OpaquePointer(documentHandle),
                                    contractIdCStr,
                                    docTypeCStr,
                                    keyHandle,
                                    signerBox.p,
                                    nil, // token payment info
                                    nil, // put settings
                                    optionsPtr,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }

                let replaceTime = Date().timeIntervalSince(replaceStart)
                print("⏱️ [DOCUMENT REPLACE] Platform submission took \(replaceTime) seconds")

                if let error = replaceResult.error {
                    print("❌ [DOCUMENT REPLACE] Replace failed after \(replaceTime) seconds")
                    let errorString = String(cString: error.pointee.message)
                    let failure = SDKError.stateTransitionFailure(errorString, ffiError: error.pointee)
                    dash_sdk_error_free(error)
                    continuation.resume(throwing: failure)
                } else if replaceResult.data_type == DashSDKFFI.ResultDocumentHandle,
                          let resultHandle = replaceResult.data {
                    // Document was successfully replaced
                    dash_sdk_document_free(OpaquePointer(resultHandle))

                    let totalTime = Date().timeIntervalSince(startTime)
                    print("✅ [DOCUMENT REPLACE] Document replaced successfully")
                    print("✅ [DOCUMENT REPLACE] Total operation time: \(totalTime) seconds")
                    continuation.resume(returning: waitEvidence.result(
                        ["status": "success", "message": "Document replaced successfully"], waitEvidenceJSON))
                } else {
                    let totalTime = Date().timeIntervalSince(startTime)
                    print("✅ [DOCUMENT REPLACE] Document replaced successfully")
                    print("✅ [DOCUMENT REPLACE] Total operation time: \(totalTime) seconds")
                    continuation.resume(returning: waitEvidence.result(
                        ["status": "success", "message": "Document replaced successfully"], waitEvidenceJSON))
                }
            }
        }
    }

    /// Delete a document
    ///
    /// `ownerIdentity` is the identity that signs: the document's owner, or an identity the
    /// document type's permissions grant the delete (protocol version 16). A delete names the
    /// document by its id alone, so the batch is signed as this identity whoever owns it.
    ///
    /// `actionFeeAgreement` is what the signing identity agrees to pay for
    /// the delete, as `documentCreate` takes it.
    public func documentDelete(
        contractId: String,
        documentType: String,
        documentId: String,
        ownerIdentity: DPPIdentity,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws {
        try await documentDelete(
            contractId: contractId, documentType: documentType, documentId: documentId,
            ownerIdentity: ownerIdentity, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard)
    }

    /// ``documentDelete(contractId:documentType:documentId:ownerIdentity:signer:actionFeeAgreement:)``
    /// with the evidence of its wait: what Rust verified about the deletion.
    ///
    /// - Returns: The evidence of its wait (`.success`), or the reason there
    ///   is none: `.notWritten` when the call wrote none, `.unreadable` when
    ///   this SDK could not read it. Either way the write succeeded.
    /// - Throws: What the plain method throws.
    public func documentDeleteWithWaitResult(
        contractId: String,
        documentType: String,
        documentId: String,
        ownerIdentity: DPPIdentity,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> Result<WaitEvidence, WaitEvidenceError> {
        try await documentDelete(
            contractId: contractId, documentType: documentType, documentId: documentId,
            ownerIdentity: ownerIdentity, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keep)
    }

    private func documentDelete<Evidence>(
        contractId: String,
        documentType: String,
        documentId: String,
        ownerIdentity: DPPIdentity,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let signerBox = SendableOpaque(signer)
        let startTime = Date()
        print("🗑️ [DOCUMENT DELETE] Starting at \(startTime)")
        print("🗑️ [DOCUMENT DELETE] Contract: \(contractId), Type: \(documentType), Doc: \(documentId)")

        // Select the signing key on the MainActor (KeyManager is @MainActor)
        // before dispatching the FFI work off-actor.
        guard let signingKey = selectSigningKey(from: ownerIdentity, operation: "DOCUMENT DELETE", signer: signer) else {
            throw SDKError.protocolError("No suitable key found for signing")
        }

        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Evidence, Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                do {
                    // Prepare C strings
                    guard let documentIdCString = documentId.cString(using: .utf8),
                          let ownerIdCString = ownerIdentity.id.toBase58String().cString(using: .utf8),
                          let contractIdCString = contractId.cString(using: .utf8),
                          let documentTypeCString = documentType.cString(using: .utf8) else {
                        throw SDKError.serializationError("Failed to encode strings to C strings")
                    }

                    // Key selection happened on the MainActor before dispatch.
                    let keyToUse = signingKey

                    // Create public key handle
                    guard let keyHandle = createPublicKeyHandle(from: keyToUse, operation: "DOCUMENT DELETE") else {
                        throw SDKError.protocolError("Failed to create public key handle")
                    }

                    defer {
                        dash_sdk_identity_public_key_destroy(keyHandle)
                    }

                    // Call the FFI function with network timing
                    let networkStartTime = Date()
                    print("🗑️ [DOCUMENT DELETE] Calling dash_sdk_document_delete_and_wait...")
                    print("🗑️ [DOCUMENT DELETE] Document ID: \(documentId)")
                    print("🗑️ [DOCUMENT DELETE] Owner ID: \(ownerIdentity.id.toBase58String())")

                    let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                        withDocumentCreationOptions(actionFeeAgreement: actionFeeAgreement) { optionsPtr in
                            dash_sdk_document_delete_and_wait_with_wait_result(
                                handle,
                                documentIdCString,
                                ownerIdCString,
                                contractIdCString,
                                documentTypeCString,
                                keyHandle,
                                signerBox.p,
                                nil,  // token_payment_info
                                nil,  // put_settings
                                optionsPtr,
                                waitResultOut
                            )
                        }
                    }

                    let networkTime = Date().timeIntervalSince(networkStartTime)
                    print("🗑️ [DOCUMENT DELETE] Network call completed in \(networkTime) seconds")

                    if let error = result.error {
                        let errorMessage = String(cString: error.pointee.message)
                        let failure = SDKError.stateTransitionFailure(
                            errorMessage, ffiError: error.pointee, otherwise: SDKError.protocolError)
                        dash_sdk_error_free(error)
                        throw failure
                    }

                    let evidence = waitEvidence.read(waitEvidenceJSON)
                    let totalTime = Date().timeIntervalSince(startTime)
                    print("✅ [DOCUMENT DELETE] Success! Total time: \(totalTime) seconds")

                    continuation.resume(returning: evidence)
                } catch {
                    let totalTime = Date().timeIntervalSince(startTime)
                    print("❌ [DOCUMENT DELETE] Failed after \(totalTime) seconds: \(error)")
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    /// Transfer a document to another identity
    ///
    /// `fromIdentity` is the identity that signs: the document's owner, or an identity the
    /// document type's permissions grant the transfer (protocol version 16), whose key and
    /// identity contract nonce then sign it.
    ///
    /// A failure is Rust's classification of the outcome, as for every other write. A
    /// broadcast the node answers with "already exists" is followed by the wait in Rust,
    /// which returns the transfer's result or an unconfirmed error. Before, this method
    /// matched the text "already in chain" or "AlreadyExists" in the error and returned
    /// `["success": true, "message": "Document transfer already processed", ...]`; it now
    /// throws that error.
    ///
    /// `actionFeeAgreement` is what the signing identity agrees to pay for
    /// the transfer, as `documentCreate` takes it.
    public func documentTransfer(
        contractId: String,
        documentType: String,
        documentId: String,
        fromIdentity: DPPIdentity,
        toIdentityId: String,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> [String: Any] {
        try await documentTransfer(
            contractId: contractId, documentType: documentType, documentId: documentId,
            fromIdentity: fromIdentity, toIdentityId: toIdentityId, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``documentTransfer(contractId:documentType:documentId:fromIdentity:toIdentityId:signer:actionFeeAgreement:)``
    /// with the evidence of its wait: what Rust verified beside the transferred document.
    /// It succeeds and fails exactly as the plain method does.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func documentTransferWithWaitResult(
        contractId: String,
        documentType: String,
        documentId: String,
        fromIdentity: DPPIdentity,
        toIdentityId: String,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await documentTransfer(
            contractId: contractId, documentType: documentType, documentId: documentId,
            fromIdentity: fromIdentity, toIdentityId: toIdentityId, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func documentTransfer<Evidence>(
        contractId: String,
        documentType: String,
        documentId: String,
        fromIdentity: DPPIdentity,
        toIdentityId: String,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let startTime = Date()
        print("🔁 [DOCUMENT TRANSFER] Starting at \(startTime)")
        print("🔁 [DOCUMENT TRANSFER] Contract: \(contractId), Type: \(documentType), Doc: \(documentId)")
        print("🔁 [DOCUMENT TRANSFER] From: \(fromIdentity.id.toBase58String()), To: \(toIdentityId)")

        // Select the signing key on the MainActor (KeyManager is @MainActor)
        // before dispatching the FFI work off-actor.
        guard let signingKey = selectSigningKey(from: fromIdentity, operation: "DOCUMENT TRANSFER", signer: signer) else {
            throw SDKError.invalidParameter("No suitable key found for signing")
        }
        guard fromIdentity.id.count == 32 else {
            throw SDKError.invalidParameter("The signing identity's id is not 32 bytes")
        }
        let signerIdentityId = fromIdentity.id

        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert strings to C strings
                guard let contractIdCString = contractId.cString(using: .utf8),
                      let documentTypeCString = documentType.cString(using: .utf8),
                      let documentIdCString = documentId.cString(using: .utf8),
                      let toIdentityCString = toIdentityId.cString(using: .utf8) else {
                    continuation.resume(throwing: SDKError.serializationError("Failed to convert strings to C strings"))
                    return
                }

                // Key selection happened on the MainActor before dispatch.
                let keyToUse = signingKey

                // Create public key handle
                guard let keyHandle = createPublicKeyHandle(from: keyToUse, operation: "DOCUMENT TRANSFER") else {
                    continuation.resume(throwing: SDKError.internalError("Failed to create key handle"))
                    return
                }

                defer {
                    dash_sdk_identity_public_key_destroy(keyHandle)
                }

                print("📝 [DOCUMENT TRANSFER] Step 1: Fetching contract...")
                let contractFetchStartTime = Date()

                // First fetch the data contract
                let contractResult = dash_sdk_data_contract_fetch(handle, contractIdCString)

                guard contractResult.error == nil,
                      let contractHandle = contractResult.data else {
                    if let error = contractResult.error {
                        let errorMsg = String(cString: error.pointee.message)
                        dash_sdk_error_free(error)
                        print("❌ [DOCUMENT TRANSFER] Failed to fetch contract: \(errorMsg)")
                        continuation.resume(throwing: SDKError.protocolError(errorMsg))
                    } else {
                        continuation.resume(throwing: SDKError.notFound("Contract not found"))
                    }
                    return
                }

                defer {
                    let dcPtr2 = OpaquePointer(contractHandle)
                    dash_sdk_data_contract_destroy(dcPtr2)
                }

                let contractFetchTime = Date().timeIntervalSince(contractFetchStartTime)
                print("✅ [DOCUMENT TRANSFER] Contract fetched in \(contractFetchTime) seconds")

                print("📝 [DOCUMENT TRANSFER] Step 2: Fetching document...")
                let docFetchStartTime = Date()

                // Now fetch the document using the contract handle
                let fetchResult = dash_sdk_document_fetch(
                    handle,
                    OpaquePointer(contractHandle),
                    documentTypeCString,
                    documentIdCString
                )

                let docFetchTime = Date().timeIntervalSince(docFetchStartTime)
                print("📝 [DOCUMENT TRANSFER] Document fetch took \(docFetchTime) seconds")

                guard fetchResult.error == nil else {
                    let error = fetchResult.error.pointee
                    let errorMsg = String(cString: error.message)
                    dash_sdk_error_free(fetchResult.error)
                    print("❌ [DOCUMENT TRANSFER] Failed to fetch document: \(errorMsg)")
                    continuation.resume(throwing: SDKError.protocolError(errorMsg))
                    return
                }

                guard let documentHandle = fetchResult.data else {
                    print("❌ [DOCUMENT TRANSFER] Document not found")
                    continuation.resume(throwing: SDKError.notFound("Document not found"))
                    return
                }

                defer {
                    dash_sdk_document_free(OpaquePointer(documentHandle))
                }

                print("✅ [DOCUMENT TRANSFER] Document fetched successfully")
                print("🔄 [DOCUMENT TRANSFER] Step 3: Signing, broadcasting and waiting for confirmation...")

                let transferStartTime = Date()

                // Signs the transfer once, broadcasts it and waits for the result.
                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }
                let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    withDocumentCreationOptions(
                        signerIdentityId: signerIdentityId, actionFeeAgreement: actionFeeAgreement
                    ) { optionsPtr in
                        dash_sdk_document_transfer_to_identity_and_wait_with_wait_result(
                            handle,
                            OpaquePointer(documentHandle),
                            toIdentityCString,
                            contractIdCString,
                            documentTypeCString,
                            keyHandle,
                            signerBox.p,
                            nil,  // token_payment_info
                            nil,  // put_settings
                            optionsPtr,
                            waitResultOut
                        )
                    }
                }

                let transferTime = Date().timeIntervalSince(transferStartTime)
                print("🔄 [DOCUMENT TRANSFER] Transfer operation took \(transferTime) seconds")

                if let ffiError = result.error {
                    let errorMsg = String(cString: ffiError.pointee.message)
                    let failure = SDKError.stateTransitionFailure(
                        errorMsg, ffiError: ffiError.pointee, otherwise: SDKError.protocolError)
                    dash_sdk_error_free(ffiError)
                    print("❌ [DOCUMENT TRANSFER] Broadcast failed: \(errorMsg)")
                    continuation.resume(throwing: failure)
                    return
                }

                if result.data_type == DashSDKFFI.ResultDocumentHandle,
                   let transferredHandle = result.data {
                    dash_sdk_document_free(OpaquePointer(transferredHandle))
                }

                // Document transfer was successful
                let totalTime = Date().timeIntervalSince(startTime)
                print("✅ [DOCUMENT TRANSFER] Successfully transferred in \(totalTime) seconds")

                // Return a success message
                continuation.resume(returning: waitEvidence.result([
                    "success": true,
                    "message": "Document successfully transferred",
                    "documentId": documentId,
                    "toIdentity": toIdentityId
                ], waitEvidenceJSON))
            }
        }
    }

    /// Update document price
    ///
    /// `ownerIdentity` is the identity that signs: the document's owner, or an identity the
    /// document type's permissions grant the price update (protocol version 16), whose key and
    /// identity contract nonce then sign it.
    ///
    /// `actionFeeAgreement` is what the signing identity agrees to pay for
    /// the price update, as `documentCreate` takes it.
    public func documentUpdatePrice(
        contractId: String,
        documentType: String,
        documentId: String,
        newPrice: UInt64,
        ownerIdentity: DPPIdentity,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> [String: Any] {
        try await documentUpdatePrice(
            contractId: contractId, documentType: documentType, documentId: documentId,
            newPrice: newPrice, ownerIdentity: ownerIdentity, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``documentUpdatePrice(contractId:documentType:documentId:newPrice:ownerIdentity:signer:actionFeeAgreement:)``
    /// with the evidence of its wait: what Rust verified beside the repriced document.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func documentUpdatePriceWithWaitResult(
        contractId: String,
        documentType: String,
        documentId: String,
        newPrice: UInt64,
        ownerIdentity: DPPIdentity,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await documentUpdatePrice(
            contractId: contractId, documentType: documentType, documentId: documentId,
            newPrice: newPrice, ownerIdentity: ownerIdentity, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func documentUpdatePrice<Evidence>(
        contractId: String,
        documentType: String,
        documentId: String,
        newPrice: UInt64,
        ownerIdentity: DPPIdentity,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let startTime = Date()
        print("💰 [DOCUMENT UPDATE PRICE] Starting...")
        print("💰 [DOCUMENT UPDATE PRICE] Contract: \(contractId), Type: \(documentType)")
        print("💰 [DOCUMENT UPDATE PRICE] Document: \(documentId), New Price: \(newPrice)")

        // Select the signing key on the MainActor (KeyManager is @MainActor)
        // before dispatching the FFI work off-actor.
        guard let signingKey = selectSigningKey(from: ownerIdentity, operation: "UPDATE_PRICE", signer: signer) else {
            throw SDKError.invalidParameter("No suitable signing key found")
        }
        guard ownerIdentity.id.count == 32 else {
            throw SDKError.invalidParameter("The signing identity's id is not 32 bytes")
        }
        let signerIdentityId = ownerIdentity.id

        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Step 1: Fetch the contract
                print("💰 [DOCUMENT UPDATE PRICE] Step 1: Fetching contract...")
                let contractResult = contractId.withCString { contractIdCStr in
                    dash_sdk_data_contract_fetch(handle, contractIdCStr)
                }

                guard contractResult.error == nil else {
                    let error = contractResult.error.pointee
                    let errorMsg = String(cString: error.message)
                    dash_sdk_error_free(contractResult.error)
                    print("❌ [DOCUMENT UPDATE PRICE] Failed to fetch contract: \(errorMsg)")
                    continuation.resume(throwing: SDKError.protocolError(errorMsg))
                    return
                }

                guard let contractHandle = contractResult.data else {
                    print("❌ [DOCUMENT UPDATE PRICE] No contract handle returned")
                    continuation.resume(throwing: SDKError.protocolError("No contract handle returned"))
                    return
                }

                defer {
                    let dcPtr3 = OpaquePointer(contractHandle)
                    dash_sdk_data_contract_destroy(dcPtr3)
                }

                // Step 2: Fetch the document
                print("💰 [DOCUMENT UPDATE PRICE] Step 2: Fetching document...")
                let fetchResult = documentType.withCString { docTypeCStr in
                    documentId.withCString { docIdCStr in
                        dash_sdk_document_fetch(
                            handle,
                            OpaquePointer(contractHandle),
                            docTypeCStr,
                            docIdCStr
                        )
                    }
                }

                guard fetchResult.error == nil else {
                    let error = fetchResult.error.pointee
                    let errorMsg = String(cString: error.message)
                    dash_sdk_error_free(fetchResult.error)
                    print("❌ [DOCUMENT UPDATE PRICE] Failed to fetch document: \(errorMsg)")
                    continuation.resume(throwing: SDKError.protocolError(errorMsg))
                    return
                }

                guard let documentHandle = fetchResult.data else {
                    print("❌ [DOCUMENT UPDATE PRICE] No document handle returned")
                    continuation.resume(throwing: SDKError.protocolError("No document handle returned"))
                    return
                }

                defer {
                    dash_sdk_document_free(OpaquePointer(documentHandle))
                }

                print("✅ [DOCUMENT UPDATE PRICE] Document fetched successfully")

                // Step 3: Key selection happened on the MainActor before dispatch.
                let keyToUse = signingKey

                guard let keyHandle = createPublicKeyHandle(from: keyToUse, operation: "UPDATE_PRICE") else {
                    continuation.resume(throwing: SDKError.serializationError("Failed to create key handle"))
                    return
                }

                defer {
                    dash_sdk_identity_public_key_destroy(keyHandle)
                }

                // Step 4: Update price and wait
                print("💰 [DOCUMENT UPDATE PRICE] Step 4: Updating price...")
                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }
                let updateResult = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    withDocumentCreationOptions(
                        signerIdentityId: signerIdentityId, actionFeeAgreement: actionFeeAgreement
                    ) { optionsPtr in
                        contractId.withCString { contractIdCStr in
                            documentType.withCString { documentTypeCStr in
                                dash_sdk_document_update_price_of_document_and_wait_with_wait_result(
                                    handle,
                                    OpaquePointer(documentHandle),
                                    contractIdCStr,
                                    documentTypeCStr,
                                    newPrice,
                                    keyHandle,
                                    signerBox.p,
                                    nil,  // token_payment_info
                                    nil,  // put_settings
                                    optionsPtr,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }

                if let ffiError = updateResult.error {
                    let errorMsg = String(cString: ffiError.pointee.message)
                    let failure = SDKError.stateTransitionFailure(
                        errorMsg, ffiError: ffiError.pointee, otherwise: SDKError.protocolError)
                    dash_sdk_error_free(ffiError)
                    print("❌ [DOCUMENT UPDATE PRICE] Failed: \(errorMsg)")
                    continuation.resume(throwing: failure)
                    return
                }

                if updateResult.data_type == DashSDKFFI.ResultDocumentHandle,
                   let updatedHandle = updateResult.data {
                    dash_sdk_document_free(OpaquePointer(updatedHandle))
                }

                let totalTime = Date().timeIntervalSince(startTime)
                print("✅ [DOCUMENT UPDATE PRICE] Successfully updated in \(totalTime) seconds")

                continuation.resume(returning: waitEvidence.result([
                    "success": true,
                    "message": "Document price updated successfully",
                    "documentId": documentId,
                    "newPrice": newPrice
                ], waitEvidenceJSON))
            }
        }
    }

    /// Purchase a document
    ///
    /// `actionFeeAgreement` is what the purchaser agrees to pay for
    /// the purchase, as `documentCreate` takes it.
    public func documentPurchase(
        contractId: String,
        documentType: String,
        documentId: String,
        purchaserIdentity: DPPIdentity,
        price: UInt64,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> [String: Any] {
        try await documentPurchase(
            contractId: contractId, documentType: documentType, documentId: documentId,
            purchaserIdentity: purchaserIdentity, price: price, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``documentPurchase(contractId:documentType:documentId:purchaserIdentity:price:signer:actionFeeAgreement:)``
    /// with the evidence of its wait: what Rust verified beside the purchased document.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func documentPurchaseWithWaitResult(
        contractId: String,
        documentType: String,
        documentId: String,
        purchaserIdentity: DPPIdentity,
        price: UInt64,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await documentPurchase(
            contractId: contractId, documentType: documentType, documentId: documentId,
            purchaserIdentity: purchaserIdentity, price: price, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func documentPurchase<Evidence>(
        contractId: String,
        documentType: String,
        documentId: String,
        purchaserIdentity: DPPIdentity,
        price: UInt64,
        signer: OpaquePointer,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let startTime = Date()
        print("🛍️ [DOCUMENT PURCHASE] Starting at \(startTime)")
        print("🛍️ [DOCUMENT PURCHASE] Contract: \(contractId), Type: \(documentType), Doc: \(documentId)")
        print("🛍️ [DOCUMENT PURCHASE] Purchaser: \(purchaserIdentity.id.toBase58String()), Price: \(price)")

        guard let handle = self.handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Select the signing key on the MainActor (KeyManager is @MainActor)
        // before entering the continuation, for consistency with the other ops.
        guard let signingKey = selectSigningKey(from: purchaserIdentity, operation: "DOCUMENT PURCHASE", signer: signer) else {
            throw SDKError.invalidParameter("No suitable key found for signing")
        }

        return try await withCheckedThrowingContinuation { continuation in
                // Convert strings to C strings
                guard let contractIdCString = contractId.cString(using: .utf8),
                      let documentTypeCString = documentType.cString(using: .utf8),
                      let documentIdCString = documentId.cString(using: .utf8),
                      let purchaserIdCString = purchaserIdentity.id.toBase58String().cString(using: .utf8) else {
                    continuation.resume(throwing: SDKError.serializationError("Failed to convert strings to C strings"))
                    return
                }

                // Key selection happened on the MainActor before the continuation.
                let keyToUse = signingKey

                // Create public key handle
                guard let keyHandle = createPublicKeyHandle(from: keyToUse, operation: "DOCUMENT PURCHASE") else {
                    continuation.resume(throwing: SDKError.internalError("Failed to create key handle"))
                    return
                }

                defer {
                    dash_sdk_identity_public_key_destroy(keyHandle)
                }

                print("📝 [DOCUMENT PURCHASE] Step 1: Fetching contract...")
                let contractFetchStartTime = Date()

                // First fetch the data contract
                let contractResult = dash_sdk_data_contract_fetch(handle, contractIdCString)

                if let error = contractResult.error {
                    let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
                    dash_sdk_error_free(error)
                    continuation.resume(throwing: SDKError.internalError("Failed to fetch contract: \(errorMessage)"))
                    return
                }

                guard let contractHandle = contractResult.data else {
                    continuation.resume(throwing: SDKError.notFound("Data contract not found"))
                    return
                }

                defer {
                    dash_sdk_data_contract_destroy(OpaquePointer(contractHandle))
                }

                print("📝 [DOCUMENT PURCHASE] Contract fetched in \(Date().timeIntervalSince(contractFetchStartTime)) seconds")

                // Fetch the document to purchase
                print("📝 [DOCUMENT PURCHASE] Step 2: Fetching document...")
                let documentFetchStart = Date()

                let documentResult = dash_sdk_document_fetch(handle, OpaquePointer(contractHandle), documentTypeCString, documentIdCString)

                if let error = documentResult.error {
                    let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
                    dash_sdk_error_free(error)
                    continuation.resume(throwing: SDKError.internalError("Failed to fetch document: \(errorMessage)"))
                    return
                }

                guard let documentHandle = documentResult.data else {
                    continuation.resume(throwing: SDKError.notFound("Document not found"))
                    return
                }

                defer {
                    dash_sdk_document_free(OpaquePointer(documentHandle))
                }

                print("📝 [DOCUMENT PURCHASE] Document fetched in \(Date().timeIntervalSince(documentFetchStart)) seconds")

                // Call the document purchase function and broadcast
                print("📝 [DOCUMENT PURCHASE] Step 3: Executing purchase and broadcasting...")
                print("🚀 [DOCUMENT PURCHASE] This will broadcast the state transition to the network")
                let purchaseStartTime = Date()

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }
                let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    withDocumentCreationOptions(actionFeeAgreement: actionFeeAgreement) { optionsPtr in
                        dash_sdk_document_purchase_and_wait_with_wait_result(
                            handle,
                            OpaquePointer(documentHandle),
                            contractIdCString,
                            documentTypeCString,
                            price,
                            purchaserIdCString,
                            keyHandle,
                            signerBox.p,
                            nil,  // token_payment_info - null for now
                            nil,  // put_settings - null for now
                            optionsPtr,
                            waitResultOut
                        )
                    }
                }

                print("📝 [DOCUMENT PURCHASE] Purchase executed in \(Date().timeIntervalSince(purchaseStartTime)) seconds")
                print("📝 [DOCUMENT PURCHASE] Result data type: \(result.data_type)")

                if let error = result.error {
                    let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Document purchase failed: \(errorMessage)", ffiError: error.pointee)
                    dash_sdk_error_free(error)

                    print("❌ [DOCUMENT PURCHASE] Failed: \(errorMessage)")
                    let totalTime = Date().timeIntervalSince(startTime)
                    print("❌ [DOCUMENT PURCHASE] Total time: \(totalTime) seconds")

                    continuation.resume(throwing: failure)
                    return
                }

                // The result should contain the purchased document
                if let documentData = result.data {
                    // We received the purchased document back
                    let purchasedDocHandle = OpaquePointer(documentData)

                    // Get info about the purchased document (extract Sendable primitives)
                    var purchasedId: String? = nil
                    var purchasedOwner: String? = nil
                    var purchasedRevision: UInt64 = 0
                    if let info = dash_sdk_document_get_info(purchasedDocHandle) {
                        let docInfo = info.pointee
                        if let idPtr = docInfo.id { purchasedId = String(cString: idPtr) }
                        if let ownerPtr = docInfo.owner_id { purchasedOwner = String(cString: ownerPtr) }
                        purchasedRevision = docInfo.revision
                        dash_sdk_document_info_free(info)
                    }

                    // Clean up the purchased document handle
                    dash_sdk_document_free(purchasedDocHandle)

                    let totalTime = Date().timeIntervalSince(startTime)
                    print("✅ [DOCUMENT PURCHASE] Purchase completed and confirmed in \(totalTime) seconds")
                    print("📦 [DOCUMENT PURCHASE] Document successfully purchased and ownership transferred")
                    print("📄 [DOCUMENT PURCHASE] New owner: \(purchasedOwner ?? "unknown")")

                    // Read the evidence now: its string is freed when this
                    // closure returns, before the hop below runs.
                    let evidence = waitEvidence.read(waitEvidenceJSON)

                    // Return success with the purchased document info on main actor to avoid sending non-Sendable values
                    DispatchQueue.main.async {
                        let purchasedDocInfo: [String: Any] = [
                            "id": purchasedId as Any,
                            "owner_id": purchasedOwner as Any,
                            "revision": purchasedRevision
                        ]
                        continuation.resume(returning: ([
                            "success": true,
                            "message": "Document purchased successfully",
                            "transitionType": "documentPurchase",
                            "contractId": contractId,
                            "documentType": documentType,
                            "documentId": documentId,
                            "price": price,
                            "purchasedDocument": purchasedDocInfo
                        ], evidence))
                    }
                } else {
                    print("❌ [DOCUMENT PURCHASE] No data returned from purchase")
                    continuation.resume(throwing: SDKError.internalError("No data returned from document purchase"))
                    return
                }
        }
    }

    // MARK: - Token State Transitions

    /// Transfer tokens between identities
    public func tokenTransfer(
        tokenId: String,
        fromIdentityId: String,
        toIdentityId: String,
        amount: UInt64
    ) async throws -> (senderBalance: UInt64, receiverBalance: UInt64) {
        // TODO: Implement when FFI binding is available
        throw SDKError.notImplemented("Token transfer not yet implemented")
    }

    /// Mint new tokens
    public func tokenMint(
        contractId: String,
        tokenPosition: UInt16,
        recipientId: String?,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenMint(
            contractId: contractId, tokenPosition: tokenPosition, recipientId: recipientId, amount: amount,
            ownerIdentity: ownerIdentity, keyId: keyId, signer: signer, note: note,
            waitEvidence: .discard
        ).value
    }

    /// ``tokenMint(contractId:tokenPosition:recipientId:amount:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the mint.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenMintWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        recipientId: String?,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenMint(
            contractId: contractId, tokenPosition: tokenPosition, recipientId: recipientId, amount: amount,
            ownerIdentity: ownerIdentity, keyId: keyId, signer: signer, note: note,
            waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenMint<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        recipientId: String?,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let keyIdByte: UInt8 = try Self.narrowedFFIArgument(keyId, "keyId")
        print("🟦 TOKEN MINT: Starting token mint operation")
        print("🟦 TOKEN MINT: Contract ID: \(contractId)")
        print("🟦 TOKEN MINT: Recipient ID: \(recipientId ?? "owner (default)")")
        print("🟦 TOKEN MINT: Amount: \(amount)")
        print("🟦 TOKEN MINT: Owner Identity ID: \(ownerIdentity.idString)")
        print("🟦 TOKEN MINT: Note: \(note ?? "none")")

        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    print("❌ TOKEN MINT: SDK not initialized")
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                print("🟦 TOKEN MINT: Converting owner identity to handle")
                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                    print("✅ TOKEN MINT: Successfully converted identity to handle")
                } catch {
                    print("❌ TOKEN MINT: Failed to convert identity to handle: \(error)")
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    print("🟦 TOKEN MINT: Cleaning up identity handle")
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id
                print("🟦 TOKEN MINT: Owner ID (hex): \(ownerId.toHexString())")

                // Convert recipient ID to bytes (or use owner ID if not specified)
                let recipientIdData: Data
                if let recipientId = recipientId {
                    // Normalize the recipient identity ID to base58
                    let normalizedRecipientId = self.normalizeIdentityId(recipientId)
                    print("🟦 TOKEN MINT: Normalized recipient ID: \(normalizedRecipientId)")

                    print("🟦 TOKEN MINT: Converting recipient ID from base58 to bytes")
                    guard let data = Data.identifier(fromBase58: normalizedRecipientId),
                          data.count == 32 else {
                        print("❌ TOKEN MINT: Invalid recipient identity ID - failed to convert from base58 or wrong size")
                        continuation.resume(throwing: SDKError.invalidParameter("Invalid recipient identity ID"))
                        return
                    }
                    recipientIdData = data
                    print("✅ TOKEN MINT: Recipient ID converted to bytes (hex): \(recipientIdData.toHexString())")
                } else {
                    // Use owner ID as recipient if not specified
                    recipientIdData = ownerId
                    print("🟦 TOKEN MINT: No recipient specified, using owner ID as recipient")
                }

                // TODO: We need to get the minting key from the owner identity
                // Use the specified key ID
                print("🟦 TOKEN MINT: Using specified minting key ID: \(keyId)")

                // Get the public key handle for the minting key
                print("🟦 TOKEN MINT: Getting public key handle for key ID: \(keyId)")
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    keyIdByte
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    print("❌ TOKEN MINT: Failed to get public key handle: \(errorString)")
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                print("✅ TOKEN MINT: Successfully got public key handle")
                defer {
                    print("🟦 TOKEN MINT: Cleaning up public key handle")
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                print("🟦 TOKEN MINT: Preparing to call FFI function dash_sdk_token_mint")
                let result = contractId.withCString { contractIdCStr in
                    recipientIdData.withUnsafeBytes { recipientIdBytes in
                        ownerId.withUnsafeBytes { ownerIdBytes in
                            var params = DashSDKTokenMintParams()
                            params.token_contract_id = contractIdCStr
                            params.serialized_contract = nil
                            params.serialized_contract_len = 0
                            params.token_position = tokenPosition
                            params.recipient_id = recipientIdBytes.bindMemory(to: UInt8.self).baseAddress
                            params.amount = amount

                            print("🟦 TOKEN MINT: Parameters prepared:")
                            print("  - Contract ID C String: \(String(cString: contractIdCStr))")
                            print("  - Token position: 0")
                            print("  - Amount: \(amount)")
                            print("  - Recipient ID bytes: \(recipientIdData.toHexString())")
                            print("  - Owner ID bytes: \(ownerId.toHexString())")

                            // Handle note
                            if let note = note {
                                print("🟦 TOKEN MINT: Adding note: \(note)")
                                return note.withCString { noteCStr in
                                    params.public_note = noteCStr

                                    print("🚀 [TOKEN MINT] Submitting to platform WITH note...")
                                    print("🚀 [TOKEN MINT] This is the NETWORK CALL - monitoring for timeout...")
                                    let mintStart = Date()
                                    let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                        dash_sdk_token_mint_with_wait_result(
                                            handle,
                                            ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                            &params,
                                            publicKeyHandle,
                                            signerBox.p,
                                            nil,  // Default put settings
                                            nil,  // Default state transition options
                                            waitResultOut
                                        )
                                    }
                                    let mintTime = Date().timeIntervalSince(mintStart)
                                    print("⏱️ [TOKEN MINT] Network call took \(mintTime) seconds")
                                    print("✅ [TOKEN MINT] Received response from platform (no timeout!)")
                                    return result
                                }
                            } else {
                                params.public_note = nil

                                print("🟦 TOKEN MINT: Calling dash_sdk_token_mint WITHOUT note")
                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_mint_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }

                print("🟦 TOKEN MINT: FFI call completed, checking result")
                if result.error == nil {
                    print("✅ TOKEN MINT: Success! Token minted successfully")
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Token minted successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let errorCode = result.error?.pointee.code.rawValue ?? 0
                    print("❌ TOKEN MINT: Failed with error code \(errorCode): \(errorString)")
                    let failure = SDKError.stateTransitionFailure(
                        "Token mint failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Freeze tokens for a target identity
    public func tokenFreeze(
        contractId: String,
        tokenPosition: UInt16,
        targetIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenFreeze(
            contractId: contractId, tokenPosition: tokenPosition, targetIdentityId: targetIdentityId, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .discard
        ).value
    }

    /// ``tokenFreeze(contractId:tokenPosition:targetIdentityId:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the freeze.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenFreezeWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        targetIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenFreeze(
            contractId: contractId, tokenPosition: tokenPosition, targetIdentityId: targetIdentityId, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenFreeze<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        targetIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                } catch {
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id

                // Normalize the target identity ID to base58
                let normalizedTargetId = self.normalizeIdentityId(targetIdentityId)

                // Convert target ID to bytes
                guard let targetIdData = Data.identifier(fromBase58: normalizedTargetId),
                      targetIdData.count == 32 else {
                    continuation.resume(throwing: SDKError.invalidParameter("Invalid target identity ID"))
                    return
                }

                // TODO: We need to get the freezing key from the owner identity
                // For now, we'll assume the first key is the freezing key
                guard let freezingKey = ownerIdentity.publicKeys.values.first else {
                    continuation.resume(throwing: SDKError.invalidParameter("No public keys found in owner identity"))
                    return
                }

                // Get the public key handle for the freezing key
                let freezingKeyId: UInt8
                do {
                    freezingKeyId = try Self.narrowedFFIArgument(freezingKey.id, "the freezing key's id")
                } catch {
                    continuation.resume(throwing: error)
                    return
                }
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    freezingKeyId
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                defer {
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                let result = contractId.withCString { contractIdCStr in
                    targetIdData.withUnsafeBytes { targetIdBytes in
                        ownerId.withUnsafeBytes { ownerIdBytes in
                            var params = DashSDKTokenFreezeParams()
                            params.token_contract_id = contractIdCStr
                            params.serialized_contract = nil
                            params.serialized_contract_len = 0
                            params.token_position = tokenPosition
                            params.target_identity_id = targetIdBytes.bindMemory(to: UInt8.self).baseAddress

                            // Handle note
                            if let note = note {
                                return note.withCString { noteCStr in
                                    params.public_note = noteCStr

                                    return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                        dash_sdk_token_freeze_with_wait_result(
                                            handle,
                                            ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                            &params,
                                            publicKeyHandle,
                                            signerBox.p,
                                            nil,  // Default put settings
                                            nil,  // Default state transition options
                                            waitResultOut
                                        )
                                    }
                                }
                            } else {
                                params.public_note = nil

                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_freeze_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }

                if result.error == nil {
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Token frozen successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Token freeze failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Unfreeze tokens for a target identity
    public func tokenUnfreeze(
        contractId: String,
        tokenPosition: UInt16,
        targetIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenUnfreeze(
            contractId: contractId, tokenPosition: tokenPosition, targetIdentityId: targetIdentityId, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .discard
        ).value
    }

    /// ``tokenUnfreeze(contractId:tokenPosition:targetIdentityId:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the unfreeze.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenUnfreezeWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        targetIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenUnfreeze(
            contractId: contractId, tokenPosition: tokenPosition, targetIdentityId: targetIdentityId, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenUnfreeze<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        targetIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                } catch {
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id

                // Normalize the target identity ID to base58
                let normalizedTargetId = self.normalizeIdentityId(targetIdentityId)

                // Convert target ID to bytes
                guard let targetIdData = Data.identifier(fromBase58: normalizedTargetId),
                      targetIdData.count == 32 else {
                    continuation.resume(throwing: SDKError.invalidParameter("Invalid target identity ID"))
                    return
                }

                // TODO: We need to get the unfreezing key from the owner identity
                // For now, we'll assume the first key is the unfreezing key
                guard let unfreezingKey = ownerIdentity.publicKeys.values.first else {
                    continuation.resume(throwing: SDKError.invalidParameter("No public keys found in owner identity"))
                    return
                }

                // Get the public key handle for the unfreezing key
                let unfreezingKeyId: UInt8
                do {
                    unfreezingKeyId = try Self.narrowedFFIArgument(unfreezingKey.id, "the unfreezing key's id")
                } catch {
                    continuation.resume(throwing: error)
                    return
                }
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    unfreezingKeyId
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                defer {
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                let result = contractId.withCString { contractIdCStr in
                    targetIdData.withUnsafeBytes { targetIdBytes in
                        ownerId.withUnsafeBytes { ownerIdBytes in
                            var params = DashSDKTokenFreezeParams()
                            params.token_contract_id = contractIdCStr
                            params.serialized_contract = nil
                            params.serialized_contract_len = 0
                            params.token_position = tokenPosition
                            params.target_identity_id = targetIdBytes.bindMemory(to: UInt8.self).baseAddress

                            // Handle note
                            if let note = note {
                                return note.withCString { noteCStr in
                                    params.public_note = noteCStr

                                    return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                        dash_sdk_token_unfreeze_with_wait_result(
                                            handle,
                                            ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                            &params,
                                            publicKeyHandle,
                                            signerBox.p,
                                            nil,  // Default put settings
                                            nil,  // Default state transition options
                                            waitResultOut
                                        )
                                    }
                                }
                            } else {
                                params.public_note = nil

                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_unfreeze_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }

                if result.error == nil {
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Token unfrozen successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Token unfreeze failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Burn tokens
    public func tokenBurn(
        contractId: String,
        tokenPosition: UInt16,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenBurn(
            contractId: contractId, tokenPosition: tokenPosition, amount: amount, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .discard
        ).value
    }

    /// ``tokenBurn(contractId:tokenPosition:amount:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the burn.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenBurnWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenBurn(
            contractId: contractId, tokenPosition: tokenPosition, amount: amount, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenBurn<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                } catch {
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id

                // TODO: We need to get the burning key from the owner identity
                // For now, we'll assume the first key is the burning key
                guard let burningKey = ownerIdentity.publicKeys.values.first else {
                    continuation.resume(throwing: SDKError.invalidParameter("No public keys found in owner identity"))
                    return
                }

                // Get the public key handle for the burning key
                let burningKeyId: UInt8
                do {
                    burningKeyId = try Self.narrowedFFIArgument(burningKey.id, "the burning key's id")
                } catch {
                    continuation.resume(throwing: error)
                    return
                }
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    burningKeyId
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                defer {
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                let result = contractId.withCString { contractIdCStr in
                    ownerId.withUnsafeBytes { ownerIdBytes in
                        var params = DashSDKTokenBurnParams()
                        params.token_contract_id = contractIdCStr
                        params.serialized_contract = nil
                        params.serialized_contract_len = 0
                        params.token_position = tokenPosition
                        params.amount = amount

                        // Handle note
                        if let note = note {
                            return note.withCString { noteCStr in
                                params.public_note = noteCStr

                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_burn_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
                            }
                        } else {
                            params.public_note = nil

                            return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                dash_sdk_token_burn_with_wait_result(
                                    handle,
                                    ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                    &params,
                                    publicKeyHandle,
                                    signerBox.p,
                                    nil,  // Default put settings
                                    nil,  // Default state transition options
                                    waitResultOut
                                )
                            }
                        }
                    }
                }

                if result.error == nil {
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Tokens burned successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Token burn failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Destroy frozen funds for a frozen identity
    public func tokenDestroyFrozenFunds(
        contractId: String,
        tokenPosition: UInt16,
        frozenIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenDestroyFrozenFunds(
            contractId: contractId, tokenPosition: tokenPosition, frozenIdentityId: frozenIdentityId, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .discard
        ).value
    }

    /// ``tokenDestroyFrozenFunds(contractId:tokenPosition:frozenIdentityId:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the destruction.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenDestroyFrozenFundsWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        frozenIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenDestroyFrozenFunds(
            contractId: contractId, tokenPosition: tokenPosition, frozenIdentityId: frozenIdentityId, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenDestroyFrozenFunds<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        frozenIdentityId: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                } catch {
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id

                // Normalize the frozen identity ID to base58
                let normalizedFrozenId = self.normalizeIdentityId(frozenIdentityId)

                // Convert frozen ID to bytes
                guard let frozenIdData = Data.identifier(fromBase58: normalizedFrozenId),
                      frozenIdData.count == 32 else {
                    continuation.resume(throwing: SDKError.invalidParameter("Invalid frozen identity ID"))
                    return
                }

                // TODO: We need to get the destroy frozen funds key from the owner identity
                // For now, we'll assume the first key is the destroy frozen funds key
                guard let destroyKey = ownerIdentity.publicKeys.values.first else {
                    continuation.resume(throwing: SDKError.invalidParameter("No public keys found in owner identity"))
                    return
                }

                // Get the public key handle for the destroy key
                let destroyKeyId: UInt8
                do {
                    destroyKeyId = try Self.narrowedFFIArgument(destroyKey.id, "the destroy key's id")
                } catch {
                    continuation.resume(throwing: error)
                    return
                }
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    destroyKeyId
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                defer {
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                let result = contractId.withCString { contractIdCStr in
                    frozenIdData.withUnsafeBytes { frozenIdBytes in
                        ownerId.withUnsafeBytes { ownerIdBytes in
                            var params = DashSDKTokenDestroyFrozenFundsParams()
                            params.token_contract_id = contractIdCStr
                            params.serialized_contract = nil
                            params.serialized_contract_len = 0
                            params.token_position = tokenPosition
                            params.frozen_identity_id = frozenIdBytes.bindMemory(to: UInt8.self).baseAddress

                            // Handle note
                            if let note = note {
                                return note.withCString { noteCStr in
                                    params.public_note = noteCStr

                                    return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                        dash_sdk_token_destroy_frozen_funds_with_wait_result(
                                            handle,
                                            ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                            &params,
                                            publicKeyHandle,
                                            signerBox.p,
                                            nil,  // Default put settings
                                            nil,  // Default state transition options
                                            waitResultOut
                                        )
                                    }
                                }
                            } else {
                                params.public_note = nil

                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_destroy_frozen_funds_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }

                if result.error == nil {
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Frozen funds destroyed successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Token destroy frozen funds failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Claim tokens from a distribution
    public func tokenClaim(
        contractId: String,
        tokenPosition: UInt16,
        distributionType: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenClaim(
            contractId: contractId, tokenPosition: tokenPosition, distributionType: distributionType, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .discard
        ).value
    }

    /// ``tokenClaim(contractId:tokenPosition:distributionType:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the claim.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenClaimWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        distributionType: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenClaim(
            contractId: contractId, tokenPosition: tokenPosition, distributionType: distributionType, ownerIdentity: ownerIdentity,
            keyId: keyId, signer: signer, note: note, waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenClaim<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        distributionType: String,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let keyIdByte: UInt8 = try Self.narrowedFFIArgument(keyId, "keyId")
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                } catch {
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id

                // Get the public key handle for the claiming key
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    keyIdByte
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                defer {
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                // Map distribution type string to enum
                let distributionTypeEnum: DashSDKTokenDistributionType
                switch distributionType.lowercased() {
                case "perpetual":
                    distributionTypeEnum = DashSDKTokenDistributionType(1) // Perpetual = 1
                case "preprogrammed":
                    distributionTypeEnum = DashSDKTokenDistributionType(0) // PreProgrammed = 0
                case "onceperidentity":
                    distributionTypeEnum = DashSDKTokenDistributionType(2) // OncePerIdentity = 2
                default:
                    continuation.resume(throwing: SDKError.invalidParameter("Invalid distribution type: \(distributionType)"))
                    return
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                let result = contractId.withCString { contractIdCStr in
                    ownerId.withUnsafeBytes { ownerIdBytes in
                        var params = DashSDKTokenClaimParams()
                        params.token_contract_id = contractIdCStr
                        params.serialized_contract = nil
                        params.serialized_contract_len = 0
                        params.token_position = tokenPosition
                        params.distribution_type = distributionTypeEnum

                        // Handle note
                        if let note = note {
                            return note.withCString { noteCStr in
                                params.public_note = noteCStr

                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_claim_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
                            }
                        } else {
                            params.public_note = nil

                            return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                dash_sdk_token_claim_with_wait_result(
                                    handle,
                                    ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                    &params,
                                    publicKeyHandle,
                                    signerBox.p,
                                    nil,  // Default put settings
                                    nil,  // Default state transition options
                                    waitResultOut
                                )
                            }
                        }
                    }
                }

                if result.error == nil {
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Tokens claimed successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Token claim failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Transfer tokens to another identity
    public func tokenTransfer(
        contractId: String,
        tokenPosition: UInt16,
        recipientId: String,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenTransfer(
            contractId: contractId, tokenPosition: tokenPosition, recipientId: recipientId, amount: amount,
            ownerIdentity: ownerIdentity, keyId: keyId, signer: signer, note: note,
            waitEvidence: .discard
        ).value
    }

    /// ``tokenTransfer(contractId:tokenPosition:recipientId:amount:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the transfer.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenTransferWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        recipientId: String,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenTransfer(
            contractId: contractId, tokenPosition: tokenPosition, recipientId: recipientId, amount: amount,
            ownerIdentity: ownerIdentity, keyId: keyId, signer: signer, note: note,
            waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenTransfer<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        recipientId: String,
        amount: UInt64,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let keyIdByte: UInt8 = try Self.narrowedFFIArgument(keyId, "keyId")
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                } catch {
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id

                // Normalize the recipient identity ID to base58
                let normalizedRecipientId = self.normalizeIdentityId(recipientId)

                // Convert recipient ID to bytes
                guard let recipientIdData = Data.identifier(fromBase58: normalizedRecipientId),
                      recipientIdData.count == 32 else {
                    continuation.resume(throwing: SDKError.invalidParameter("Invalid recipient identity ID"))
                    return
                }

                // Get the public key handle for the transfer key
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    keyIdByte
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                defer {
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                let result = contractId.withCString { contractIdCStr in
                    recipientIdData.withUnsafeBytes { recipientIdBytes in
                        ownerId.withUnsafeBytes { ownerIdBytes in
                            var params = DashSDKTokenTransferParams()
                            params.token_contract_id = contractIdCStr
                            params.serialized_contract = nil
                            params.serialized_contract_len = 0
                            params.token_position = tokenPosition
                            params.recipient_id = recipientIdBytes.bindMemory(to: UInt8.self).baseAddress
                            params.amount = amount
                            params.private_encrypted_note = nil
                            params.shared_encrypted_note = nil

                            // Handle note
                            if let note = note {
                                return note.withCString { noteCStr in
                                    params.public_note = noteCStr

                                    return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                        dash_sdk_token_transfer_with_wait_result(
                                            handle,
                                            ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                            &params,
                                            publicKeyHandle,
                                            signerBox.p,
                                            nil,  // Default put settings
                                            nil,  // Default state transition options
                                            waitResultOut
                                        )
                                    }
                                }
                            } else {
                                params.public_note = nil

                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_transfer_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
            }
        }
    }
                }

                if result.error == nil {
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Tokens transferred successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Token transfer failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

    /// Set token price for direct purchase
    public func tokenSetPrice(
        contractId: String,
        tokenPosition: UInt16,
        pricingType: String,
        priceData: String?,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> [String: Any] {
        try await tokenSetPrice(
            contractId: contractId, tokenPosition: tokenPosition, pricingType: pricingType, priceData: priceData,
            ownerIdentity: ownerIdentity, keyId: keyId, signer: signer, note: note,
            waitEvidence: .discard
        ).value
    }

    /// ``tokenSetPrice(contractId:tokenPosition:pricingType:priceData:ownerIdentity:keyId:signer:note:)``
    /// with the evidence of its wait: what Rust verified about the new price.
    ///
    /// - Returns: The plain method's value and, beside it, the evidence of
    ///   its wait (`.success`) or the reason there is none: `.notWritten`
    ///   when the call wrote none, `.unreadable` when this SDK could not read
    ///   it. The value is there in every case: the write succeeded.
    /// - Throws: What the plain method throws.
    public func tokenSetPriceWithWaitResult(
        contractId: String,
        tokenPosition: UInt16,
        pricingType: String,
        priceData: String?,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String? = nil
    ) async throws -> TypedWaitResult<[String: Any]> {
        let (value, evidence) = try await tokenSetPrice(
            contractId: contractId, tokenPosition: tokenPosition, pricingType: pricingType, priceData: priceData,
            ownerIdentity: ownerIdentity, keyId: keyId, signer: signer, note: note,
            waitEvidence: .keep)
        return TypedWaitResult(value: value, evidence: evidence)
    }

    private func tokenSetPrice<Evidence>(
        contractId: String,
        tokenPosition: UInt16,
        pricingType: String,
        priceData: String?,
        ownerIdentity: DPPIdentity,
        keyId: KeyID,
        signer: OpaquePointer,
        note: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [String: Any], evidence: Evidence) {
        let signerBox = SendableOpaque(signer)
        let keyIdByte: UInt8 = try Self.narrowedFFIArgument(keyId, "keyId")
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(value: [String: Any], evidence: Evidence), Error>) in
            DispatchQueue.global().async { [weak self] in
                guard let self = self, let handle = self.handle else {
                    continuation.resume(throwing: SDKError.invalidState("SDK not initialized"))
                    return
                }

                // Convert owner identity to handle
                let ownerIdentityHandle: OpaquePointer
                do {
                    ownerIdentityHandle = try self.identityToHandle(ownerIdentity)
                } catch {
                    continuation.resume(throwing: error)
                    return
                }

                defer {
                    // Clean up the identity handle when done
                    dash_sdk_identity_destroy(ownerIdentityHandle)
                }

                // Get the owner ID from the identity
                let ownerId = ownerIdentity.id

                // Get the public key handle for the pricing key
                let keyHandleResult = dash_sdk_identity_get_public_key_by_id(
                    ownerIdentityHandle,
                    keyIdByte
                )

                guard keyHandleResult.error == nil,
                      let keyHandleData = keyHandleResult.data else {
                    let errorString = keyHandleResult.error?.pointee.message != nil ?
                        String(cString: keyHandleResult.error!.pointee.message) : "Failed to get public key"
                    dash_sdk_error_free(keyHandleResult.error)
                    continuation.resume(throwing: SDKError.internalError(errorString))
                    return
                }

                let publicKeyHandle = OpaquePointer(keyHandleData)
                defer {
                    // Clean up the public key handle when done
                    dash_sdk_identity_public_key_destroy(publicKeyHandle)
                }

                // Map pricing type string to enum
                let pricingTypeEnum: DashSDKTokenPricingType
                switch pricingType.lowercased() {
                case "single":
                    pricingTypeEnum = DashSDKTokenPricingType(0) // SinglePrice = 0
                case "tiered":
                    pricingTypeEnum = DashSDKTokenPricingType(1) // SetPrices = 1
                default:
                    continuation.resume(throwing: SDKError.invalidParameter("Invalid pricing type: \(pricingType)"))
                    return
                }

                var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
                defer { dash_sdk_string_free(waitEvidenceJSON) }

                // Call the FFI function with proper parameters
                let result = contractId.withCString { contractIdCStr in
                    ownerId.withUnsafeBytes { ownerIdBytes in
                        var params = DashSDKTokenSetPriceParams()
                        params.token_contract_id = contractIdCStr
                        params.serialized_contract = nil
                        params.serialized_contract_len = 0
                        params.token_position = tokenPosition
                        params.pricing_type = pricingTypeEnum
                        params.price_entries = nil
                        params.price_entries_count = 0

                        // Handle pricing data based on type
                        if pricingTypeEnum.rawValue == 0 { // SinglePrice
                            if let priceData = priceData, !priceData.isEmpty {
                                params.single_price = UInt64(priceData) ?? 0
                            } else {
                                params.single_price = 0 // Remove pricing
                            }
                        } else { // SetPrices - for now, we'll leave this as TODO
                            params.single_price = 0
                            // TODO: Parse price data as JSON for tiered pricing
                        }

                        // Handle note
                        if let note = note {
                            return note.withCString { noteCStr in
                                params.public_note = noteCStr

                                return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                    dash_sdk_token_set_price_with_wait_result(
                                        handle,
                                        ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        &params,
                                        publicKeyHandle,
                                        signerBox.p,
                                        nil,  // Default put settings
                                        nil,  // Default state transition options
                                        waitResultOut
                                    )
                                }
                            }
                        } else {
                            params.public_note = nil

                            return waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                                dash_sdk_token_set_price_with_wait_result(
                                    handle,
                                    ownerIdBytes.bindMemory(to: UInt8.self).baseAddress!,
                                    &params,
                                    publicKeyHandle,
                                    signerBox.p,
                                    nil,  // Default put settings
                                    nil,  // Default state transition options
                                    waitResultOut
                                )
                            }
                        }
                    }
                }

                if result.error == nil {
                    // Parse the result
                    // TODO: Parse actual result structure
                    continuation.resume(returning: waitEvidence.result([
                        "success": true,
                        "message": "Token price set successfully"
                    ], waitEvidenceJSON))
                } else {
                    let errorString = result.error?.pointee.message != nil ?
                        String(cString: result.error!.pointee.message) : "Unknown error"
                    let failure = SDKError.stateTransitionFailure(
                        "Token set price failed: \(errorString)", ffiError: result.error?.pointee)
                    dash_sdk_error_free(result.error)
                    continuation.resume(throwing: failure)
                }
            }
        }
    }

}

// MARK: - Helper Types

// For now, we'll use the existing SDK types and create type aliases when needed

// MARK: - Convenience Methods with DPPIdentity

@MainActor
extension SDK {
    /// Transfer credits between identities (convenience method with DPPIdentity)
    ///
    /// `publicKeyId` is the TRANSFER key to sign with; with 0 Rust takes the
    /// identity's first one, whether or not `signer` holds it.
    public func transferCredits(
        from identity: DPPIdentity,
        toIdentityId: String,
        amount: UInt64,
        publicKeyId: KeyID = 0,
        signer: OpaquePointer
    ) async throws -> (senderBalance: UInt64, receiverBalance: UInt64) {
        // Convert DPPIdentity to handle
        let identityHandle = try identityToHandle(identity)
        defer {
            // Clean up the handle when done
            dash_sdk_identity_destroy(identityHandle)
        }

        // Call the lower-level method
        return try await identityTransferCredits(
            fromIdentity: identityHandle,
            toIdentityId: toIdentityId,
            amount: amount,
            publicKeyId: publicKeyId,
            signer: signer
        )
    }

    /// Withdraw credits from identity (convenience method with DPPIdentity)
    public func withdrawFromIdentity(
        _ identity: DPPIdentity,
        amount: UInt64,
        toAddress: String,
        coreFeePerByte: UInt32 = 0,
        signer: OpaquePointer
    ) async throws -> UInt64 {
        // Convert DPPIdentity to handle
        let identityHandle = try identityToHandle(identity)
        defer {
            // Clean up the handle when done
            dash_sdk_identity_destroy(identityHandle)
        }

        // Call the lower-level method
        return try await identityWithdraw(
            identity: identityHandle,
            amount: amount,
            toAddress: toAddress,
            coreFeePerByte: coreFeePerByte,
            publicKeyId: 0, // Auto-select TRANSFER key
            signer: signer
        )
    }

    // MARK: - Helper Methods

    nonisolated private func normalizeIdentityId(_ identityId: String) -> String {
        // Remove any prefix
        let cleanId = identityId
            .replacingOccurrences(of: "id:", with: "")
            .replacingOccurrences(of: "0x", with: "")
            .trimmingCharacters(in: .whitespacesAndNewlines)

        // If it's hex (64 chars), convert to base58
        if cleanId.count == 64, let data = Data(hexString: cleanId) {
            return data.toBase58String()
        }

        // Otherwise assume it's already base58
        return cleanId
    }
}
