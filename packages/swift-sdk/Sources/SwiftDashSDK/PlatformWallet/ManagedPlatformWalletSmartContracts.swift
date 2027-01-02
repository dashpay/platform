import Foundation
import DashSDKFFI

// MARK: - Acting on contracts with code (protocol version 17)
//
// `platform_wallet_smart_contract_call` and
// `platform_wallet_smart_contract_act`. rs-sdk, the wallet and Platform decide
// everything: the signing key, whether the action is allowed and what it
// costs. These wrappers marshal the arguments in and the JSON out; the signing
// key never crosses into Swift logic, the `KeychainSigner` trampoline services
// the signature on demand.

extension ManagedPlatformWallet {
    /// Call a method of `contractId`, signed and paid for by `identityId`, an
    /// identity this wallet holds, and return what the call left, as its proof
    /// shows it.
    ///
    /// Rust signs with the weakest authentication key that may sign the call
    /// and that `signer` holds: a HIGH one for a call that hands the contract
    /// nothing, a CRITICAL one for any other. One bound to the contract signs
    /// only a call that hands over no token.
    ///
    /// Lifetime contract: the wallet and the `signer` are pinned with
    /// `withExtendedLifetime` across the synchronous FFI call (Rust holds a
    /// `passUnretained` ctx pointer to the signer).
    ///
    /// - Parameters:
    ///   - identityId: The caller's 32-byte identity id.
    ///   - contractId: The contract's 32-byte id.
    ///   - call: The method, its arguments and the most it may cost.
    ///   - signer: Signs the call.
    /// - Throws: `PlatformWalletError.invalidParameter` for an id that is not
    ///   32 bytes; `PlatformWalletError.identityNotFound` when this wallet
    ///   holds no such signing identity; a refusal by Platform as
    ///   `PlatformWalletError.consensusRejection`, with its consensus code. A
    ///   call that failed in the contract (41605) is one of them, and is
    ///   charged for.
    public func callSmartContract(
        identityId: Identifier,
        contractId: Identifier,
        call: ContractCall,
        signer: KeychainSigner
    ) async throws -> ContractCallResult {
        try await writeSmartContract(
            identityId: identityId,
            contractId: contractId,
            json: try SmartContractJSON.encode(call),
            signer: signer,
            write: platform_wallet_smart_contract_call
        )
    }

    /// Do `action` on `contractId`, signed and paid for by `identityId`, an
    /// identity this wallet holds, and return what it left, as its proof
    /// shows it. Rust signs with a CRITICAL authentication key. Everything
    /// else is as for
    /// ``callSmartContract(identityId:contractId:call:signer:)``.
    public func actOnSmartContract(
        identityId: Identifier,
        contractId: Identifier,
        action: SmartContractAction,
        signer: KeychainSigner
    ) async throws -> SmartContractActionOutcome {
        try await writeSmartContract(
            identityId: identityId,
            contractId: contractId,
            json: try SmartContractJSON.encode(action),
            signer: signer,
            write: platform_wallet_smart_contract_act
        )
    }

    private typealias SmartContractWrite = @Sendable (
        Handle,
        UnsafePointer<UInt8>?,
        UnsafePointer<UInt8>?,
        UnsafePointer<CChar>?,
        OpaquePointer?,
        UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
    ) -> PlatformWalletFFIResult

    private func writeSmartContract<Outcome: Decodable & Sendable>(
        identityId: Identifier,
        contractId: Identifier,
        json: String,
        signer: KeychainSigner,
        write: @escaping SmartContractWrite
    ) async throws -> Outcome {
        // The FFI reads exactly 32 bytes of each identifier.
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be exactly 32 bytes")
        }
        guard contractId.count == 32 else {
            throw PlatformWalletError.invalidParameter("contractId must be exactly 32 bytes")
        }
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = [UInt8](identityId)
        let contractBytes = [UInt8](contractId)
        return try await Task.detached(priority: .userInitiated) { [self] in
            var jsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = jsonPtr { platform_wallet_string_free(p) } }

            // Pin the wallet and `signer` for the whole FFI call (see
            // `createDocument` for why a bare `_ = signer` is unreliable
            // under -O): a wallet deinit mid-call would destroy the handle
            // the FFI is still using.
            let result = try withExtendedLifetime((self, signer)) {
                try withDecisionProposalCString(
                    json, field: "json", invalid: { PlatformWalletError.invalidParameter($0) }
                ) { requestPtr in
                    identityBytes.withUnsafeBufferPointer { identityBp in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            write(
                                handle,
                                identityBp.baseAddress,
                                contractBp.baseAddress,
                                requestPtr,
                                signerHandle,
                                &jsonPtr
                            )
                        }
                    }
                }
            }

            try result.check()
            guard let jsonPtr else {
                throw PlatformWalletError.walletOperation(
                    "the smart contract action returned no JSON",
                    payment: .handbackFailure
                )
            }
            let outcome = Data(String(cString: jsonPtr).utf8)
            return try PlatformWalletError.readingPaidOutput {
                do {
                    return try JSONDecoder().decode(Outcome.self, from: outcome)
                } catch {
                    throw PlatformWalletError.deserialization("Malformed \(Outcome.self): \(error)")
                }
            }
        }.value
    }
}
