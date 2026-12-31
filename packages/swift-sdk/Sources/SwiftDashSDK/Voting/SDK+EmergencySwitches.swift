import Foundation
import DashSDKFFI

// MARK: - Emergency switches (protocol version 16)
//
// Thin bridges over the `dash_sdk_emergency_switch*` functions of
// `rs-sdk-ffi`, which call `dash_sdk::platform::emergency_switches`. rs-sdk
// and Platform decide everything: which switches exist, who may flip one,
// how often, and what a flip does. These wrappers marshal arguments in and
// decode the JSON out. Every string goes to C through
// ``withDecisionProposalCString(_:field:invalid:_:)``, which refuses one
// with an embedded NUL, and every result is consumed by
// `DecisionProposalFFI`, which frees what the FFI allocated.
//
// Every read and the vote park their thread inside Rust until DAPI answers,
// so they run on the shared Platform query queue
// (``SDK/performBlockingQuery(_:)``) and the caller only awaits.

extension SDK {

    // MARK: - Reads

    /// Where every emergency switch stands, as of the block that answered
    /// (`dash_sdk_emergency_switches_get`): that block's height, time and
    /// protocol version, and every switch that exists at that version, in id
    /// order (or, when that version is newer than this SDK knows, the
    /// switches of the newest version it knows). A switch nobody has voted
    /// on is listed with the default status. Throws on a network below
    /// protocol version 16, which refuses the query.
    public nonisolated func emergencySwitches() async throws -> EmergencySwitchSnapshot {
        try await performBlockingQuery { handle in
            let result = dash_sdk_emergency_switches_get(handle)
            guard let json = try DecisionProposalFFI.consumeString(result) else {
                throw SDKError.internalError("dash_sdk_emergency_switches_get returned no data")
            }
            return try DecisionProposalJSON.decode(EmergencySwitchSnapshot.self, from: json)
        }
    }

    /// One page of the evonodes' flips of an emergency switch, in
    /// pro_tx_hash order (`dash_sdk_emergency_switch_flips_get`).
    ///
    /// - Parameters:
    ///   - emergencySwitch: The switch's camelCase name, as
    ///     ``EmergencySwitchStatus/emergencySwitch`` writes it.
    ///   - startAfterProTxHash: The 32-byte **wire-order** pro_tx_hash of the
    ///     last flip of the previous page
    ///     (``EmergencySwitchFlip/proTxHashBytes``); `nil` for the first page.
    ///   - limit: The most flips to return; `nil` for the SDK's default.
    /// - Returns: The page; one shorter than `limit` is the last.
    public nonisolated func emergencySwitchFlips(
        emergencySwitch: String,
        startAfterProTxHash: Data? = nil,
        limit: UInt16? = nil
    ) async throws -> [EmergencySwitchFlip] {
        // The FFI reads exactly 32 bytes through the pointer.
        if let startAfterProTxHash, startAfterProTxHash.count != 32 {
            throw SDKError.invalidParameter("startAfterProTxHash must be exactly 32 bytes")
        }
        return try await performBlockingQuery { handle in
            let result = try withDecisionProposalCString(
                emergencySwitch, field: "emergencySwitch", invalid: SDKError.invalidParameter
            ) { switchPtr in
                if let startAfterProTxHash {
                    return startAfterProTxHash.withUnsafeBytes { proTxPtr in
                        dash_sdk_emergency_switch_flips_get(
                            handle,
                            switchPtr,
                            proTxPtr.bindMemory(to: UInt8.self).baseAddress,
                            limit ?? 0
                        )
                    }
                }
                // 0 is the FFI's "SDK default".
                return dash_sdk_emergency_switch_flips_get(handle, switchPtr, nil, limit ?? 0)
            }
            guard let json = try DecisionProposalFFI.consumeString(result) else {
                throw SDKError.internalError("dash_sdk_emergency_switch_flips_get returned no data")
            }
            return try DecisionProposalJSON.decode([EmergencySwitchFlip].self, from: json)
        }
    }

    // MARK: - Vote

    /// Flip an emergency switch for an evonode (`flipped` true), or withdraw
    /// its flip (`flipped` false), and wait for Platform's response
    /// (`dash_sdk_emergency_switch_vote`).
    ///
    /// The vote is built, signed with the masternode voting key derived from
    /// `votingPrivateKey` and broadcast on the Rust side, exactly as
    /// ``castDecisionProposalVote(proposalId:choice:proTxHash:votingPrivateKey:)``
    /// does for a proposal. Platform decides whether the vote is accepted
    /// (only an evonode's counts, a flip changes a limited number of times,
    /// and it is not withdrawn while the feature is paused) and a refused vote
    /// throws Platform's error.
    ///
    /// - Parameters:
    ///   - emergencySwitch: The switch's camelCase name.
    ///   - flipped: `true` to flip the switch, `false` to withdraw the flip.
    ///   - proTxHash: The evonode's 32-byte pro_tx_hash in **wire order**,
    ///     not the byte order of the hex Core displays (see
    ///     ``castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingPrivateKey:)``).
    ///   - votingPrivateKey: The evonode's 32-byte voting private key. It is
    ///     not retained.
    public nonisolated func castEmergencySwitchVote(
        emergencySwitch: String,
        flipped: Bool,
        proTxHash: Data,
        votingPrivateKey: Data
    ) async throws {
        try await castEmergencySwitchVote(
            emergencySwitch: emergencySwitch, flipped: flipped, proTxHash: proTxHash,
            votingPrivateKey: votingPrivateKey, waitEvidence: .discard)
    }

    /// ``castEmergencySwitchVote(emergencySwitch:flipped:proTxHash:votingPrivateKey:)``
    /// with the evidence of its wait: what Rust verified about the vote.
    ///
    /// - Returns: The evidence of its wait (`.success`), or the reason there
    ///   is none: `.notWritten` when the call wrote none, `.unreadable` when
    ///   this SDK could not read it. Either way the write succeeded.
    /// - Throws: What the plain method throws.
    public nonisolated func castEmergencySwitchVoteWithWaitResult(
        emergencySwitch: String,
        flipped: Bool,
        proTxHash: Data,
        votingPrivateKey: Data
    ) async throws -> Result<WaitEvidence, WaitEvidenceError> {
        try await castEmergencySwitchVote(
            emergencySwitch: emergencySwitch, flipped: flipped, proTxHash: proTxHash,
            votingPrivateKey: votingPrivateKey, waitEvidence: .keep)
    }

    private nonisolated func castEmergencySwitchVote<Evidence>(
        emergencySwitch: String,
        flipped: Bool,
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
        let networkValue = network.ffiValue

        return try await performBlockingQuery { handle in
            var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
            defer { dash_sdk_string_free(waitEvidenceJSON) }
            let result = try waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                try proTxHash.withUnsafeBytes { proTxPtr in
                    try votingPrivateKey.withUnsafeBytes { keyPtr in
                        try withDecisionProposalCString(
                            emergencySwitch, field: "emergencySwitch", invalid: SDKError.invalidParameter
                        ) { switchPtr in
                            dash_sdk_emergency_switch_vote_with_wait_result(
                                handle,
                                switchPtr,
                                flipped,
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

    /// Flip an emergency switch for an evonode, or withdraw its flip, with
    /// `signer` and wait for Platform's response
    /// (`dash_sdk_emergency_switch_vote_with_signer`).
    ///
    /// The same vote as
    /// ``castEmergencySwitchVote(emergencySwitch:flipped:proTxHash:votingPrivateKey:)``,
    /// but no key bytes cross the FFI: the Rust side builds the evonode's
    /// voting key from `votingAddress` and asks `signer` to sign with it. Use
    /// ``KeychainSigner/withStoredMasternodeVotingKey(identityId:proTxHash:sdk:isolation:perform:)``
    /// to make a loaded masternode identity's stored voting key signable for
    /// the call.
    ///
    /// - Parameters:
    ///   - emergencySwitch: The switch's camelCase name.
    ///   - flipped: `true` to flip the switch, `false` to withdraw the flip.
    ///   - proTxHash: The evonode's 32-byte pro_tx_hash in **wire order**.
    ///   - votingAddress: The evonode's 20-byte voting address, the hash160
    ///     of the voting public key.
    ///   - signer: Signs with the voting key. Kept alive for the whole call.
    public nonisolated func castEmergencySwitchVote(
        emergencySwitch: String,
        flipped: Bool,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner
    ) async throws {
        try await castEmergencySwitchVote(
            emergencySwitch: emergencySwitch, flipped: flipped, proTxHash: proTxHash,
            votingAddress: votingAddress, signer: signer, waitEvidence: .discard)
    }

    /// ``castEmergencySwitchVote(emergencySwitch:flipped:proTxHash:votingAddress:signer:)``
    /// with the evidence of its wait: what Rust verified about the vote.
    ///
    /// - Returns: The evidence of its wait (`.success`), or the reason there
    ///   is none: `.notWritten` when the call wrote none, `.unreadable` when
    ///   this SDK could not read it. Either way the write succeeded.
    /// - Throws: What the plain method throws.
    public nonisolated func castEmergencySwitchVoteWithWaitResult(
        emergencySwitch: String,
        flipped: Bool,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner
    ) async throws -> Result<WaitEvidence, WaitEvidenceError> {
        try await castEmergencySwitchVote(
            emergencySwitch: emergencySwitch, flipped: flipped, proTxHash: proTxHash,
            votingAddress: votingAddress, signer: signer, waitEvidence: .keep)
    }

    private nonisolated func castEmergencySwitchVote<Evidence>(
        emergencySwitch: String,
        flipped: Bool,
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
                            try withDecisionProposalCString(
                                emergencySwitch, field: "emergencySwitch", invalid: SDKError.invalidParameter
                            ) { switchPtr in
                                dash_sdk_emergency_switch_vote_with_signer_with_wait_result(
                                    handle,
                                    switchPtr,
                                    flipped,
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
}
