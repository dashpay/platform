import DashSDKFFI
import Foundation

// A masternode vote signed with the wallet's own HD voting key. The key is
// found and derived inside Rust (`platform_wallet::wallet::masternode_vote`)
// through the Keychain-backed mnemonic resolver, so no voting private key is
// handed to Swift. Everything here is marshalling.

extension PlatformWalletManager {
    /// Cast a wallet-owned masternode's vote on a contested resource (a
    /// contested DPNS name), signed with the wallet's `ProviderVotingKeys`
    /// key that the masternode registered as its voting key.
    ///
    /// The wallet finds which of its voting keys the masternode registered,
    /// derives it through the mnemonic resolver (the seed never becomes
    /// resident), signs, broadcasts, and waits for Platform's proof of the
    /// recorded vote. The voting private key never reaches Swift.
    ///
    /// This call asks nothing of the user. A host that requires device
    /// authentication before a vote authenticates first and then calls this.
    ///
    /// - Parameters:
    ///   - walletId: The 32-byte id of the wallet that owns the masternode.
    ///   - proTxHash: The masternode's 32-byte proTxHash in **WIRE order**,
    ///     as `PlatformMasternode.proTxHash` carries it.
    ///   - dataContractId: Base58 id of the contract the poll belongs to.
    ///   - documentTypeName: The contested document type, e.g. `"domain"`.
    ///   - indexName: The contested index, e.g. `"parentNameAndLabel"`.
    ///   - indexValues: The index values naming the contested resource, as
    ///     ``SDK/castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingAddress:signer:)``
    ///     takes them.
    ///   - choice: The vote.
    ///   - votingKeyIndexHint: A `ProviderVotingKeys` index already known
    ///     for this key, such as a previous call's result. It is verified in
    ///     Rust, not trusted; `nil` scans the wallet's voting pool.
    /// - Returns: The `ProviderVotingKeys` index of the key that signed.
    /// - Throws: `PlatformWalletError.notFound` when the wallet does not know
    ///   the masternode or holds no voting key with the registered hash
    ///   (nothing was signed or sent); `.signingKeyUnavailable` when the
    ///   wallet's mnemonic cannot be read; Platform's own refusals otherwise.
    ///   `.transactionBroadcastUnconfirmed` means the vote may have been
    ///   recorded: read the masternode's vote on the poll before voting
    ///   again, since Platform refuses a repeat of the recorded choice and
    ///   counts every changed choice against the masternode's vote changes.
    public func castMasternodeContestedResourceVote(
        walletId: Data,
        proTxHash: Data,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        votingKeyIndexHint: UInt32? = nil
    ) async throws -> UInt32 {
        try await castMasternodeContestedResourceVote(
            walletId: walletId, proTxHash: proTxHash, dataContractId: dataContractId,
            documentTypeName: documentTypeName, indexName: indexName, indexValues: indexValues,
            choice: choice, votingKeyIndexHint: votingKeyIndexHint, waitEvidence: .discard
        ).value
    }

    /// ``castMasternodeContestedResourceVote(walletId:proTxHash:dataContractId:documentTypeName:indexName:indexValues:choice:votingKeyIndexHint:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// index of the key that signed. Refuses, fails and succeeds exactly as
    /// the plain call does.
    ///
    /// Its one step, ``WalletWriteStep/masternodeVote``, always holds what
    /// the wait established: this write gives no absent reason.
    public func castMasternodeContestedResourceVoteWithWaitResult(
        walletId: Data,
        proTxHash: Data,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        votingKeyIndexHint: UInt32? = nil
    ) async throws -> WalletWriteResult<UInt32> {
        let (value, evidence) = try await castMasternodeContestedResourceVote(
            walletId: walletId, proTxHash: proTxHash, dataContractId: dataContractId,
            documentTypeName: documentTypeName, indexName: indexName, indexValues: indexValues,
            choice: choice, votingKeyIndexHint: votingKeyIndexHint, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func castMasternodeContestedResourceVote<Evidence>(
        walletId: Data,
        proTxHash: Data,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        votingKeyIndexHint: UInt32?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt32, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE,
            walletId.count == 32, proTxHash.count == 32
        else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or wallet id / proTxHash not 32 bytes")
        }

        let indexValuesData = try JSONSerialization.data(withJSONObject: indexValues)
        let indexValuesJson = String(data: indexValuesData, encoding: .utf8) ?? "[]"
        let voteChoiceTag = choice.ffiTag
        let contenderId: String? = {
            if case let .towardsIdentity(id) = choice { return id }
            return nil
        }()

        // Admitted, so `shutdown()` waits for the native call instead of
        // destroying the manager under it.
        return try await withAdmittedNativeOperation("castMasternodeContestedResourceVote") {
            handle -> (value: UInt32, evidence: Evidence) in
            // Resolver-backed signer: the mnemonic is fetched from the
            // Keychain inside the resolver vtable Rust-side. Kept alive
            // across the synchronous FFI call, whose callback fires during it.
            let resolver = MnemonicResolver()
            var outIndex: UInt32 = 0
            let invalid: (String) -> PlatformWalletError = { .invalidParameter($0) }
            return try waitEvidence.walletCall({ waitResultOut in
                try withExtendedLifetime(resolver) { () throws -> PlatformWalletFFIResult in
                    try withDecisionProposalCString(dataContractId, field: "dataContractId", invalid: invalid) { contractPtr in
                        try withDecisionProposalCString(documentTypeName, field: "documentTypeName", invalid: invalid) { typePtr in
                            try withDecisionProposalCString(indexName, field: "indexName", invalid: invalid) { indexPtr in
                                try withDecisionProposalCString(indexValuesJson, field: "indexValues", invalid: invalid) { valuesPtr in
                                    try withDecisionProposalCString(contenderId, field: "contenderId", invalid: invalid) { contenderPtr in
                                        walletId.withUnsafeBytes { (widRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                                            proTxHash.withUnsafeBytes { (ptRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                                                platform_wallet_manager_masternode_cast_contested_resource_vote_with_wait_result(
                                                    handle,
                                                    widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                                    ptRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                                    contractPtr,
                                                    typePtr,
                                                    indexPtr,
                                                    valuesPtr,
                                                    voteChoiceTag,
                                                    contenderPtr,
                                                    votingKeyIndexHint != nil,
                                                    votingKeyIndexHint ?? 0,
                                                    resolver.handle,
                                                    &outIndex,
                                                    waitResultOut
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: { outIndex })
        }
    }
}
