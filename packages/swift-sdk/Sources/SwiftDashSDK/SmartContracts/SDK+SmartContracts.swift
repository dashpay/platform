import Foundation
import DashSDKFFI

// MARK: - Contracts with code (protocol version 17)
//
// Thin bridges over the `dash_sdk_smart_contract_*` functions of
// `rs-sdk-ffi`: what a node can be asked about contracts with code, and the
// vote of an evonode in a poll about one. rs-sdk and Platform decide
// everything; these wrappers marshal arguments in and decode the JSON out. A
// contract is called and managed with
// ``ManagedPlatformWallet/callSmartContract(identityId:contractId:call:signer:)``
// and ``ManagedPlatformWallet/actOnSmartContract(identityId:contractId:action:signer:)``.
//
// Every read is proved. Identifiers are base58 strings; a list without a
// `limit` has the SDK's default of 100 entries. Every read and the vote park
// their thread inside Rust until DAPI answers, so they run on the shared
// Platform query queue (``SDK/performBlockingQuery(_:)``).

extension SDK {

    // MARK: - Reads

    /// Which versions of a contract run and wait, and whether its code may
    /// run at all; `nil` for a contract without code, and for one that does
    /// not exist.
    public nonisolated func smartContractState(
        contractId: String
    ) async throws -> ContractExecutionState? {
        try await askSmartContracts("state", ["contractId": .string(contractId)])
    }

    /// The versions of a contract, by number, from the one after
    /// `startAfter`.
    public nonisolated func smartContractVersions(
        contractId: String,
        startAfter: UInt32? = nil,
        limit: UInt16? = nil
    ) async throws -> [UInt32: ContractVersion] {
        let versions: [String: ContractVersion] = try await askAllOfSmartContracts("versions", [
            "contractId": .string(contractId),
            "startAfter": startAfter.map { .uint(UInt64($0)) },
            "limit": limit.map { .uint(UInt64($0)) },
        ])
        return try Dictionary(uniqueKeysWithValues: versions.map { name, version in
            guard let number = UInt32(name) else {
                throw SDKError.serializationError("A contract version is numbered \(name)")
            }
            return (number, version)
        })
    }

    /// The modules (base64) with these hashes (base64), whichever contracts
    /// use them. `nil` for one that is not stored.
    public nonisolated func smartContractModules(
        codeHashes: [String]
    ) async throws -> [String: String?] {
        try await askAllOfSmartContracts("modules", ["codeHashes": .strings(codeHashes)])
    }

    /// The credits in each of these buckets of a contract.
    public nonisolated func smartContractCredits(
        contractId: String,
        buckets: [String]
    ) async throws -> [String: UInt64] {
        let credits: [String: ContractJSONInteger<UInt64>] = try await askAllOfSmartContracts(
            "credits", ["contractId": .string(contractId), "buckets": .strings(buckets)]
        )
        return credits.mapValues(\.wrappedValue)
    }

    /// The names of the buckets of a contract credits were put in, after
    /// `startAfter`.
    public nonisolated func smartContractBuckets(
        contractId: String,
        startAfter: String? = nil,
        limit: UInt16? = nil
    ) async throws -> [String] {
        try await askAllOfSmartContracts("buckets", [
            "contractId": .string(contractId),
            "startAfter": startAfter.map { .string($0) },
            "limit": limit.map { .uint(UInt64($0)) },
        ])
    }

    /// These receipts of a contract, `nil` for one never written or no longer
    /// kept.
    public nonisolated func smartContractReceipts(
        contractId: String,
        receiptIds: [String]
    ) async throws -> [String: ContractReceipt?] {
        try await askAllOfSmartContracts("receipts", [
            "contractId": .string(contractId), "receiptIds": .strings(receiptIds),
        ])
    }

    /// The calls a contract scheduled, by id, from the one after
    /// `startAfter`.
    public nonisolated func smartContractJobs(
        contractId: String,
        startAfter: String? = nil,
        limit: UInt16? = nil
    ) async throws -> [String: ContractJob] {
        try await askAllOfSmartContracts("jobs", [
            "contractId": .string(contractId),
            "startAfter": startAfter.map { .string($0) },
            "limit": limit.map { .uint(UInt64($0)) },
        ])
    }

    /// One call a contract scheduled; `nil` once it is done or cancelled.
    public nonisolated func smartContractJob(
        contractId: String,
        jobId: String
    ) async throws -> ContractJob? {
        try await askSmartContracts("job", [
            "contractId": .string(contractId), "jobId": .string(jobId),
        ])
    }

    /// These polls about contracts, `nil` for one that is not open.
    public nonisolated func smartContractPolls(
        pollIds: [String]
    ) async throws -> [String: ContractPoll?] {
        try await askAllOfSmartContracts("polls", ["pollIds": .strings(pollIds)])
    }

    /// The open polls, those with the fewest votes in favour first.
    public nonisolated func openSmartContractPolls(
        startAfter: OpenContractPoll? = nil,
        limit: UInt16? = nil
    ) async throws -> [OpenContractPoll] {
        try await askAllOfSmartContracts("openPolls", [
            "startAfter": startAfter.map {
                .object(["inFavour": .uint(UInt64($0.inFavour)), "pollId": .string($0.pollId)])
            },
            "limit": limit.map { .uint(UInt64($0)) },
        ])
    }

    /// The votes in an open poll, by the evonode's pro_tx_hash: base58 of the
    /// bytes Core displays as hex.
    public nonisolated func smartContractPollVotes(
        pollId: String,
        startAfter: String? = nil,
        limit: UInt16? = nil
    ) async throws -> [String: StoredContractVote] {
        try await askAllOfSmartContracts("pollVotes", [
            "pollId": .string(pollId),
            "startAfter": startAfter.map { .string($0) },
            "limit": limit.map { .uint(UInt64($0)) },
        ])
    }

    /// The vote of one evonode in an open poll, named as
    /// ``smartContractPollVotes(pollId:startAfter:limit:)`` names it.
    public nonisolated func smartContractPollVote(
        pollId: String,
        proTxHash: String
    ) async throws -> StoredContractVote? {
        try await askSmartContracts("pollVote", [
            "pollId": .string(pollId), "proTxHash": .string(proTxHash),
        ])
    }

    /// The id the tokens of a contract's bucket are held under: what the
    /// token balance reads take in place of an identity's id. The main
    /// bucket's are held under the contract's own id.
    public nonisolated static func smartContractTokenHolderId(
        contractId: String,
        bucket: String
    ) throws -> String {
        let result = try withDecisionProposalCString(
            contractId, field: "contractId", invalid: SDKError.invalidParameter
        ) { contractPtr in
            try withDecisionProposalCString(
                bucket, field: "bucket", invalid: SDKError.invalidParameter
            ) { bucketPtr in
                dash_sdk_smart_contract_token_holder_id(contractPtr, bucketPtr)
            }
        }
        guard let holderId = try DecisionProposalFFI.consumeString(result) else {
            throw SDKError.internalError("dash_sdk_smart_contract_token_holder_id returned no data")
        }
        return holderId
    }

    // MARK: - Vote

    /// Vote for an evonode in a poll about a contract (`inFavour` true): that
    /// its node is ready to run a version. Or withdraw its vote (`inFavour`
    /// false). Waits for Platform's response (`dash_sdk_smart_contract_vote`).
    ///
    /// The vote is free. Platform decides whether it is accepted: only an
    /// evonode's counts, in a poll that is open, and it changes a limited
    /// number of times.
    ///
    /// - Parameters:
    ///   - contractId: The contract's id, base58.
    ///   - subject: What the poll is about, ``ContractPoll/subject``.
    ///   - inFavour: `true` to vote in favour, `false` to withdraw the vote.
    ///   - proTxHash: The evonode's 32-byte pro_tx_hash in **wire order**, as
    ///     ``castEmergencySwitchVote(emergencySwitch:flipped:proTxHash:votingPrivateKey:)``
    ///     takes it.
    ///   - votingPrivateKey: The evonode's 32-byte voting private key. It is
    ///     not retained.
    public nonisolated func castSmartContractVote(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Bool,
        proTxHash: Data,
        votingPrivateKey: Data
    ) async throws {
        try await castSmartContractVote(
            contractId: contractId, subject: subject, inFavour: inFavour, proTxHash: proTxHash,
            votingPrivateKey: votingPrivateKey, waitEvidence: .discard)
    }

    /// ``castSmartContractVote(contractId:subject:inFavour:proTxHash:votingPrivateKey:)``
    /// with the evidence of its wait: what Rust verified about the vote.
    ///
    /// - Returns: The evidence of its wait (`.success`), or the reason there
    ///   is none: `.notWritten` when the call wrote none, `.unreadable` when
    ///   this SDK could not read it. Either way the write succeeded.
    /// - Throws: What the plain method throws.
    public nonisolated func castSmartContractVoteWithWaitResult(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Bool,
        proTxHash: Data,
        votingPrivateKey: Data
    ) async throws -> Result<WaitEvidence, WaitEvidenceError> {
        try await castSmartContractVote(
            contractId: contractId, subject: subject, inFavour: inFavour, proTxHash: proTxHash,
            votingPrivateKey: votingPrivateKey, waitEvidence: .keep)
    }

    private nonisolated func castSmartContractVote<Evidence>(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Bool,
        proTxHash: Data,
        votingPrivateKey: Data,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        // The FFI reads exactly 32 bytes through each pointer.
        guard proTxHash.count == 32 else {
            throw SDKError.invalidParameter("proTxHash must be exactly 32 bytes")
        }
        guard votingPrivateKey.count == 32 else {
            throw SDKError.invalidParameter("votingPrivateKey must be exactly 32 bytes")
        }
        let subjectJSON = try SmartContractJSON.encode(subject)
        let networkValue = network.ffiValue

        return try await performBlockingQuery { handle in
            var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
            defer { dash_sdk_string_free(waitEvidenceJSON) }
            let result = try waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                try proTxHash.withUnsafeBytes { proTxPtr in
                    try votingPrivateKey.withUnsafeBytes { keyPtr in
                        try withSmartContractPoll(
                            contractId, subjectJSON
                        ) { contractPtr, subjectPtr in
                            dash_sdk_smart_contract_vote_with_wait_result(
                                handle,
                                contractPtr,
                                subjectPtr,
                                inFavour,
                                proTxPtr.bindMemory(to: UInt8.self).baseAddress,
                                keyPtr.bindMemory(to: UInt8.self).baseAddress,
                                networkValue,
                                waitResultOut
                            )
                        }
                    }
                }
            }
            // No data on success.
            _ = try DecisionProposalFFI.consumeString(result)
            return waitEvidence.read(waitEvidenceJSON)
        }
    }

    /// The vote of
    /// ``castSmartContractVote(contractId:subject:inFavour:proTxHash:votingPrivateKey:)``
    /// with `signer`: no key bytes cross the FFI
    /// (`dash_sdk_smart_contract_vote_with_signer`). Use
    /// ``KeychainSigner/withStoredMasternodeVotingKey(identityId:proTxHash:sdk:isolation:perform:)``
    /// to make a loaded masternode identity's stored voting key signable for
    /// the call.
    ///
    /// - Parameters:
    ///   - votingAddress: The evonode's 20-byte voting address, the hash160
    ///     of the voting public key.
    ///   - signer: Signs with the voting key. Kept alive for the whole call.
    public nonisolated func castSmartContractVote(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Bool,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner
    ) async throws {
        try await castSmartContractVote(
            contractId: contractId, subject: subject, inFavour: inFavour, proTxHash: proTxHash,
            votingAddress: votingAddress, signer: signer, waitEvidence: .discard)
    }

    /// ``castSmartContractVote(contractId:subject:inFavour:proTxHash:votingAddress:signer:)``
    /// with the evidence of its wait: what Rust verified about the vote.
    ///
    /// - Returns: The evidence of its wait (`.success`), or the reason there
    ///   is none: `.notWritten` when the call wrote none, `.unreadable` when
    ///   this SDK could not read it. Either way the write succeeded.
    /// - Throws: What the plain method throws.
    public nonisolated func castSmartContractVoteWithWaitResult(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Bool,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner
    ) async throws -> Result<WaitEvidence, WaitEvidenceError> {
        try await castSmartContractVote(
            contractId: contractId, subject: subject, inFavour: inFavour, proTxHash: proTxHash,
            votingAddress: votingAddress, signer: signer, waitEvidence: .keep)
    }

    private nonisolated func castSmartContractVote<Evidence>(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Bool,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try signer.verifyCheckedVotingScope(network: network, proTxHash: proTxHash, votingAddress: votingAddress)
        // The FFI reads exactly 32 and 20 bytes through these pointers.
        guard proTxHash.count == 32 else {
            throw SDKError.invalidParameter("proTxHash must be exactly 32 bytes")
        }
        guard votingAddress.count == 20 else {
            throw SDKError.invalidParameter("votingAddress must be exactly 20 bytes")
        }
        let subjectJSON = try SmartContractJSON.encode(subject)

        return try await performBlockingQuery { handle in
            var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
            defer { dash_sdk_string_free(waitEvidenceJSON) }
            // The signer's FFI handle holds an unretained pointer to
            // `signer`, so pin it for the whole call (see the lifetime
            // contract on `KeychainSigner`).
            let result = try withExtendedLifetime(signer) {
                try waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    try proTxHash.withUnsafeBytes { proTxPtr in
                        try votingAddress.withUnsafeBytes { addressPtr in
                            try withSmartContractPoll(
                                contractId, subjectJSON
                            ) { contractPtr, subjectPtr in
                                dash_sdk_smart_contract_vote_with_signer_with_wait_result(
                                    handle,
                                    contractPtr,
                                    subjectPtr,
                                    inFavour,
                                    proTxPtr.bindMemory(to: UInt8.self).baseAddress,
                                    addressPtr.bindMemory(to: UInt8.self).baseAddress,
                                    signer.handle,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }
            // No data on success.
            _ = try DecisionProposalFFI.consumeString(result)
            return waitEvidence.read(waitEvidenceJSON)
        }
    }

    // MARK: - Asking

    /// The answer to one question, or `nil` when what it asks for does not
    /// exist (`dash_sdk_smart_contract_query`). A `nil` field is left out.
    private nonisolated func askSmartContracts<Answer: Decodable & Sendable>(
        _ question: String,
        _ fields: [String: BatchJSONValue?]
    ) async throws -> Answer? {
        var query = fields.compactMapValues { $0 }
        query["$type"] = .string(question)
        let json = try SmartContractJSON.encode(query)
        return try await performBlockingQuery { handle in
            let result = try withDecisionProposalCString(
                json, field: "query", invalid: SDKError.invalidParameter
            ) { dash_sdk_smart_contract_query(handle, $0) }
            return try DecisionProposalFFI.consumeString(result)
                .map { try DecisionProposalJSON.decode(Answer.self, from: $0) }
        }
    }

    /// ``askSmartContracts(_:_:)`` for what a node always answers.
    private nonisolated func askAllOfSmartContracts<Answer: Decodable & Sendable>(
        _ question: String,
        _ fields: [String: BatchJSONValue?]
    ) async throws -> Answer {
        guard let answer: Answer = try await askSmartContracts(question, fields) else {
            throw SDKError.internalError("dash_sdk_smart_contract_query returned no data")
        }
        return answer
    }
}

/// Calls `body` with what names a poll about a contract.
private func withSmartContractPoll<R>(
    _ contractId: String,
    _ subjectJSON: String,
    _ body: (UnsafePointer<CChar>?, UnsafePointer<CChar>?) throws -> R
) throws -> R {
    try withDecisionProposalCString(
        contractId, field: "contractId", invalid: SDKError.invalidParameter
    ) { contractPtr in
        try withDecisionProposalCString(
            subjectJSON, field: "subject", invalid: SDKError.invalidParameter
        ) { subjectPtr in
            try body(contractPtr, subjectPtr)
        }
    }
}

extension BatchJSONValue {
    fileprivate static func strings(_ values: [String]) -> BatchJSONValue {
        .array(values.map { .string($0) })
    }
}
