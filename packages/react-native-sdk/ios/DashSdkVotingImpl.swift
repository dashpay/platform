import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkVoting` (the voting
/// area), for its Objective-C++ class only (`ios/DashSdkVoting.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkVoting.ts` first (`DashSdkVotingObject`,
/// `DashSdkVotingMarshal`), then makes its Swift SDK call on the main actor
/// and converts the result. A stored-key vote is the one call the Swift SDK
/// documents for it: the vote inside
/// `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`, which hands
/// it the voting address.
@objc(DashSdkVotingImpl)
public final class DashSdkVotingImpl: NSObject, Sendable {
    @objc public override init() {
        super.init()
    }

    /// The module is going away. It holds nothing per manager or instance.
    @objc public func invalidate() {}

    /// The manager's signer for a wallet write that signs. Rust holds an
    /// unretained pointer to it for the whole SDK call, so every call site
    /// binds it to a name and ends with `defer { withExtendedLifetime(signer) {} }`,
    /// which keeps it until the awaited call has returned.
    @MainActor
    private static func signer(_ entry: DashSdkManagerEntry) -> KeychainSigner {
        KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    // MARK: - Emergency switches

    @objc(fetchEmergencySwitches:resolve:reject:)
    public func fetchEmergencySwitches(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(manager).sdk
            return DashSdkVotingMarshal.emergencySwitches(try await sdk.emergencySwitches())
        }
    }

    // MARK: - Decision proposals

    @objc(fetchDecisionProposal:proposalId:resolve:reject:)
    public func fetchDecisionProposal(
        _ managerId: Any?, proposalId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let proposal = try await sdk.decisionProposal(id: input.proposal)
            return DashSdkMarshal.orNull(proposal.map(DashSdkVotingMarshal.decisionProposal))
        }
    }

    @objc(listDecisionProposalsByEndDate:args:resolve:reject:)
    public func listDecisionProposalsByEndDate(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                from: try given.optionalUInt64("fromMs").map(DashSdkVotingMarshal.date),
                to: try given.optionalUInt64("toMs").map(DashSdkVotingMarshal.date),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let page = try await sdk.decisionProposalsByEndDate(
                from: input.from, to: input.to, limit: input.limit, startAfter: input.startAfter)
            return page.map(DashSdkVotingMarshal.decisionProposal)
        }
    }

    @objc(listDecisionProposalsByOwner:ownerId:args:resolve:reject:)
    public func listDecisionProposalsByOwner(
        _ managerId: Any?, ownerId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                owner: try DashSdkArguments.string(ownerId, "ownerId"),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let page = try await sdk.decisionProposalsByOwner(
                ownerId: input.owner, limit: input.limit, startAfter: input.startAfter)
            return page.map(DashSdkVotingMarshal.decisionProposal)
        }
    }

    @objc(listDecisionProposalsByCreatedAt:args:resolve:reject:)
    public func listDecisionProposalsByCreatedAt(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let page = try await sdk.decisionProposalsByCreatedAt(limit: input.limit, startAfter: input.startAfter)
            return page.map(DashSdkVotingMarshal.decisionProposal)
        }
    }

    @objc(decisionProposalEndDate:requestedEndDateMs:resolve:reject:)
    public func decisionProposalEndDate(
        _ managerId: Any?, requestedEndDateMs: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             requested: DashSdkVotingMarshal.date(milliseconds: try DashSdkArguments.uint64(
                try DashSdkArguments.string(requestedEndDateMs, "requestedEndDateMs"), "requestedEndDateMs")))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return DashSdkVotingMarshal.milliseconds(try await sdk.decisionProposalEndDate(requested: input.requested))
        }
    }

    @objc(decisionProposalVotePollId:proposalId:resolve:reject:)
    public func decisionProposalVotePollId(
        _ managerId: Any?, proposalId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return try await sdk.decisionProposalVotePollId(proposalId: input.proposal)
        }
    }

    @objc(decisionProposalVotePollState:proposalId:resolve:reject:)
    public func decisionProposalVotePollState(
        _ managerId: Any?, proposalId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let state = try await sdk.decisionProposalVotePollState(proposalId: input.proposal)
            return DashSdkMarshal.orNull(state.map(DashSdkVotingMarshal.pollState))
        }
    }

    @objc(decisionProposalMasternodeVote:proposalId:proTxHash:resolve:reject:)
    public func decisionProposalMasternodeVote(
        _ managerId: Any?, proposalId: Any?, proTxHash: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"),
             proTxHash: try Self.proTxHash(proTxHash))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let vote = try await sdk.decisionProposalMasternodeVote(proposalId: input.proposal, proTxHash: input.proTxHash)
            return DashSdkMarshal.orNull(vote.map(DashSdkVotingMarshal.masternodeYesNoVote))
        }
    }

    /// The arguments of `createDecisionProposal` and its `...WithWaitResult`
    /// sibling.
    private static func createDecisionProposalInput(
        _ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ params: Any?
    ) throws -> (manager: String, wallet: Data, owner: Data, params: DecisionProposalParams) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkVotingObject.of(params, "params")
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            params: DecisionProposalParams(
                title: try given.string("title"),
                description: try given.string("description"),
                url: try given.optionalString("url"),
                passPercent: try given.uint8("passPercent"),
                minimumTurnoutPercent: try given.uint8("minimumTurnoutPercent"),
                endDateMs: try given.uint64("endDateMs")))
    }

    @objc(createDecisionProposal:walletId:ownerIdentityId:params:resolve:reject:)
    public func createDecisionProposal(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, params: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createDecisionProposalInput(managerId, walletId, ownerIdentityId, params)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (id, documentJson) = try await DashSdkCalls.wallet(entry, input.wallet).createDecisionProposal(
                ownerIdentityId: input.owner,
                params: input.params,
                signer: signer)
            return DashSdkVotingMarshal.createdDocument(id, documentJson)
        }
    }

    @objc(createDecisionProposalWithWaitResult:walletId:ownerIdentityId:params:resolve:reject:)
    public func createDecisionProposalWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, params: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createDecisionProposalInput(managerId, walletId, ownerIdentityId, params)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.wallet).createDecisionProposalWithWaitResult(
                ownerIdentityId: input.owner,
                params: input.params,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkVotingMarshal.createdDocument(written.value.0, written.value.1),
                evidence: written.evidence)
        }
    }

    /// The arguments of `editDecisionProposal` and its `...WithWaitResult`
    /// sibling.
    private static func editDecisionProposalInput(
        _ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ proposalId: Any?, _ edit: Any?
    ) throws -> (manager: String, wallet: Data, owner: Data, proposal: Data, edit: DecisionProposalEdit) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkVotingObject.of(edit, "edit")
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            proposal: try DashSdkVotingMarshal.base58Id(
                try DashSdkArguments.string(proposalId, "proposalId"), "proposalId"),
            edit: DecisionProposalEdit(
                title: try given.optionalString("title"),
                description: try given.optionalString("description"),
                url: try DashSdkVotingMarshal.urlChange(given)))
    }

    @objc(editDecisionProposal:walletId:ownerIdentityId:proposalId:edit:resolve:reject:)
    public func editDecisionProposal(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, proposalId: Any?, edit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.editDecisionProposalInput(managerId, walletId, ownerIdentityId, proposalId, edit)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            return try await DashSdkCalls.wallet(entry, input.wallet).editDecisionProposal(
                ownerIdentityId: input.owner,
                proposalId: input.proposal,
                edit: input.edit,
                signer: signer)
        }
    }

    @objc(editDecisionProposalWithWaitResult:walletId:ownerIdentityId:proposalId:edit:resolve:reject:)
    public func editDecisionProposalWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, proposalId: Any?, edit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.editDecisionProposalInput(managerId, walletId, ownerIdentityId, proposalId, edit)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.wallet).editDecisionProposalWithWaitResult(
                ownerIdentityId: input.owner,
                proposalId: input.proposal,
                edit: input.edit,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(value: written.value, evidence: written.evidence)
        }
    }

    @objc(castDecisionProposalVote:proposalId:choice:voter:resolve:reject:)
    public func castDecisionProposalVote(
        _ managerId: Any?, proposalId: Any?, choice: Any?, voter: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.decisionProposalVoteArguments(managerId, proposalId, choice, voter)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.withStoredVotingKey(try DashSdkCalls.entry(input.manager), input.voter) { sdk, address, signer in
                try await sdk.castDecisionProposalVote(
                    proposalId: input.proposal,
                    choice: input.choice,
                    proTxHash: input.voter.proTxHash,
                    votingAddress: address,
                    signer: signer)
            }
            return nil
        }
    }

    @objc(castDecisionProposalVoteWithWaitResult:proposalId:choice:voter:resolve:reject:)
    public func castDecisionProposalVoteWithWaitResult(
        _ managerId: Any?, proposalId: Any?, choice: Any?, voter: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.decisionProposalVoteArguments(managerId, proposalId, choice, voter)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await Self.withStoredVotingKey(
                try DashSdkCalls.entry(input.manager), input.voter
            ) { sdk, address, signer in
                try await sdk.castDecisionProposalVoteWithWaitResult(
                    proposalId: input.proposal,
                    choice: input.choice,
                    proTxHash: input.voter.proTxHash,
                    votingAddress: address,
                    signer: signer)
            }
            return try Self.waitEvidenceAsBefore(evidence)
        }
    }

    /// The arguments of `castDecisionProposalVote` and its
    /// `...WithWaitResult` sibling.
    private static func decisionProposalVoteArguments(
        _ managerId: Any?, _ proposalId: Any?, _ choice: Any?, _ voter: Any?
    ) throws -> (manager: String, proposal: String, choice: YesNoAbstainVoteChoice, voter: Voter) {
        (manager: try DashSdkArguments.string(managerId, "managerId"),
         proposal: try DashSdkArguments.string(proposalId, "proposalId"),
         choice: try DashSdkVotingMarshal.yesNoChoice(try DashSdkArguments.string(choice, "choice"), "choice"),
         voter: try DashSdkVotingMarshal.voter(try DashSdkVotingObject.of(voter, "voter")))
    }

    // MARK: - Multiple choice proposals

    @objc(fetchMultipleChoiceProposal:proposalId:resolve:reject:)
    public func fetchMultipleChoiceProposal(
        _ managerId: Any?, proposalId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let proposal = try await sdk.multipleChoiceProposal(id: input.proposal)
            return DashSdkMarshal.orNull(proposal.map(DashSdkVotingMarshal.multipleChoiceProposal))
        }
    }

    @objc(listMultipleChoiceProposalsByOwner:ownerId:args:resolve:reject:)
    public func listMultipleChoiceProposalsByOwner(
        _ managerId: Any?, ownerId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                owner: try DashSdkArguments.string(ownerId, "ownerId"),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let page = try await sdk.multipleChoiceProposalsByOwner(
                ownerId: input.owner, limit: input.limit, startAfter: input.startAfter)
            return page.map(DashSdkVotingMarshal.multipleChoiceProposal)
        }
    }

    @objc(listMultipleChoiceProposalsByCreatedAt:args:resolve:reject:)
    public func listMultipleChoiceProposalsByCreatedAt(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let page = try await sdk.multipleChoiceProposalsByCreatedAt(limit: input.limit, startAfter: input.startAfter)
            return page.map(DashSdkVotingMarshal.multipleChoiceProposal)
        }
    }

    @objc(multipleChoiceProposalVote:proposalId:resolve:reject:)
    public func multipleChoiceProposalVote(
        _ managerId: Any?, proposalId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return DashSdkVotingMarshal.multipleChoiceProposalVote(
                try await sdk.multipleChoiceProposalVote(proposalId: input.proposal))
        }
    }

    @objc(multipleChoiceProposalKeptChoice:proposalId:resolve:reject:)
    public func multipleChoiceProposalKeptChoice(
        _ managerId: Any?, proposalId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let choice = try await sdk.multipleChoiceProposalKeptChoice(proposalId: input.proposal)
            return DashSdkMarshal.orNull(choice.map(DashSdkVotingMarshal.proposalChoice))
        }
    }

    @objc(multipleChoiceProposalMasternodeVote:proposalId:proTxHash:resolve:reject:)
    public func multipleChoiceProposalMasternodeVote(
        _ managerId: Any?, proposalId: Any?, proTxHash: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"),
             proTxHash: try Self.proTxHash(proTxHash))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let choice = try await sdk.multipleChoiceProposalMasternodeVote(
                proposalId: input.proposal, proTxHash: input.proTxHash)
            return DashSdkMarshal.orNull(choice.map(DashSdkVotingMarshal.multipleChoiceVoteChoice))
        }
    }

    @objc(multipleChoiceProposalProcessingFee:resolve:reject:)
    public func multipleChoiceProposalProcessingFee(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(manager).sdk
            return DashSdkMarshal.decimal(try await sdk.multipleChoiceProposalProcessingFee())
        }
    }

    @objc(multipleChoiceProposalChoiceFundToJoin:proposalId:resolve:reject:)
    public func multipleChoiceProposalChoiceFundToJoin(
        _ managerId: Any?, proposalId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proposal: try DashSdkArguments.string(proposalId, "proposalId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return DashSdkMarshal.decimal(try await sdk.multipleChoiceProposalChoiceFundToJoin(proposalId: input.proposal))
        }
    }

    /// The arguments of `createMultipleChoiceProposal` and its
    /// `...WithWaitResult` sibling.
    private static func createMultipleChoiceProposalInput(
        _ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ params: Any?
    ) throws -> (manager: String, wallet: Data, owner: Data, params: MultipleChoiceProposalParams) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkVotingObject.of(params, "params")
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            params: MultipleChoiceProposalParams(
                title: try given.string("title"),
                descriptionDocument: try given.optionalObject("descriptionDocument")
                    .map(DashSdkVotingMarshal.descriptionDocument),
                url: try given.optionalString("url"),
                open: try given.boolean("open")))
    }

    @objc(createMultipleChoiceProposal:walletId:ownerIdentityId:params:resolve:reject:)
    public func createMultipleChoiceProposal(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, params: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createMultipleChoiceProposalInput(managerId, walletId, ownerIdentityId, params)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (id, documentJson) = try await DashSdkCalls.wallet(entry, input.wallet).createMultipleChoiceProposal(
                ownerIdentityId: input.owner,
                params: input.params,
                signer: signer)
            return DashSdkVotingMarshal.createdDocument(id, documentJson)
        }
    }

    @objc(createMultipleChoiceProposalWithWaitResult:walletId:ownerIdentityId:params:resolve:reject:)
    public func createMultipleChoiceProposalWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, params: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createMultipleChoiceProposalInput(managerId, walletId, ownerIdentityId, params)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.wallet)
                .createMultipleChoiceProposalWithWaitResult(
                    ownerIdentityId: input.owner,
                    params: input.params,
                    signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkVotingMarshal.createdDocument(written.value.0, written.value.1),
                evidence: written.evidence)
        }
    }

    /// The arguments of `editMultipleChoiceProposal` and its
    /// `...WithWaitResult` sibling.
    private static func editMultipleChoiceProposalInput(
        _ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ proposalId: Any?, _ edit: Any?
    ) throws -> (manager: String, wallet: Data, owner: Data, proposal: Data, edit: MultipleChoiceProposalEdit) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkVotingObject.of(edit, "edit")
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            proposal: try DashSdkVotingMarshal.base58Id(
                try DashSdkArguments.string(proposalId, "proposalId"), "proposalId"),
            edit: MultipleChoiceProposalEdit(
                title: try given.optionalString("title"),
                descriptionDocument: try DashSdkVotingMarshal.change(given, "descriptionDocument") {
                    try DashSdkVotingMarshal.descriptionDocument(try $0.object("value"))
                },
                url: try DashSdkVotingMarshal.change(given, "url") { try $0.string("value") }))
    }

    @objc(editMultipleChoiceProposal:walletId:ownerIdentityId:proposalId:edit:resolve:reject:)
    public func editMultipleChoiceProposal(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, proposalId: Any?, edit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.editMultipleChoiceProposalInput(managerId, walletId, ownerIdentityId, proposalId, edit)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            return try await DashSdkCalls.wallet(entry, input.wallet).editMultipleChoiceProposal(
                ownerIdentityId: input.owner,
                proposalId: input.proposal,
                edit: input.edit,
                signer: signer)
        }
    }

    @objc(editMultipleChoiceProposalWithWaitResult:walletId:ownerIdentityId:proposalId:edit:resolve:reject:)
    public func editMultipleChoiceProposalWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, proposalId: Any?, edit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.editMultipleChoiceProposalInput(managerId, walletId, ownerIdentityId, proposalId, edit)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.wallet).editMultipleChoiceProposalWithWaitResult(
                ownerIdentityId: input.owner,
                proposalId: input.proposal,
                edit: input.edit,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(value: written.value, evidence: written.evidence)
        }
    }

    /// The arguments of `enterMultipleChoiceProposalChoice` and its
    /// `...WithWaitResult` sibling.
    private static func enterChoiceInput(
        _ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ proposalId: Any?, _ params: Any?
    ) throws -> (manager: String, wallet: Data, owner: Data, proposal: Data, params: ProposalChoiceParams) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkVotingObject.of(params, "params")
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            proposal: try DashSdkVotingMarshal.base58Id(
                try DashSdkArguments.string(proposalId, "proposalId"), "proposalId"),
            params: ProposalChoiceParams(
                title: try given.string("title"),
                description: try given.optionalString("description")))
    }

    @objc(enterMultipleChoiceProposalChoice:walletId:ownerIdentityId:proposalId:params:resolve:reject:)
    public func enterMultipleChoiceProposalChoice(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, proposalId: Any?, params: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.enterChoiceInput(managerId, walletId, ownerIdentityId, proposalId, params)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (id, documentJson) = try await DashSdkCalls.wallet(entry, input.wallet).enterMultipleChoiceProposalChoice(
                ownerIdentityId: input.owner,
                proposalId: input.proposal,
                params: input.params,
                signer: signer)
            return DashSdkVotingMarshal.createdDocument(id, documentJson)
        }
    }

    @objc(enterMultipleChoiceProposalChoiceWithWaitResult:walletId:ownerIdentityId:proposalId:params:resolve:reject:)
    public func enterMultipleChoiceProposalChoiceWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, proposalId: Any?, params: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.enterChoiceInput(managerId, walletId, ownerIdentityId, proposalId, params)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.wallet)
                .enterMultipleChoiceProposalChoiceWithWaitResult(
                    ownerIdentityId: input.owner,
                    proposalId: input.proposal,
                    params: input.params,
                    signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkVotingMarshal.createdDocument(written.value.0, written.value.1),
                evidence: written.evidence)
        }
    }

    @objc(castMultipleChoiceProposalVote:proposalId:choice:voter:resolve:reject:)
    public func castMultipleChoiceProposalVote(
        _ managerId: Any?, proposalId: Any?, choice: Any?, voter: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.multipleChoiceProposalVoteArguments(managerId, proposalId, choice, voter)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.withStoredVotingKey(try DashSdkCalls.entry(input.manager), input.voter) { sdk, address, signer in
                try await sdk.castMultipleChoiceProposalVote(
                    proposalId: input.proposal,
                    choice: input.choice,
                    proTxHash: input.voter.proTxHash,
                    votingAddress: address,
                    signer: signer)
            }
            return nil
        }
    }

    @objc(castMultipleChoiceProposalVoteWithWaitResult:proposalId:choice:voter:resolve:reject:)
    public func castMultipleChoiceProposalVoteWithWaitResult(
        _ managerId: Any?, proposalId: Any?, choice: Any?, voter: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.multipleChoiceProposalVoteArguments(managerId, proposalId, choice, voter)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await Self.withStoredVotingKey(
                try DashSdkCalls.entry(input.manager), input.voter
            ) { sdk, address, signer in
                try await sdk.castMultipleChoiceProposalVoteWithWaitResult(
                    proposalId: input.proposal,
                    choice: input.choice,
                    proTxHash: input.voter.proTxHash,
                    votingAddress: address,
                    signer: signer)
            }
            return try Self.waitEvidenceAsBefore(evidence)
        }
    }

    /// The arguments of `castMultipleChoiceProposalVote` and its
    /// `...WithWaitResult` sibling.
    private static func multipleChoiceProposalVoteArguments(
        _ managerId: Any?, _ proposalId: Any?, _ choice: Any?, _ voter: Any?
    ) throws -> (manager: String, proposal: String, choice: MultipleChoiceVoteChoice, voter: Voter) {
        (manager: try DashSdkArguments.string(managerId, "managerId"),
         proposal: try DashSdkArguments.string(proposalId, "proposalId"),
         choice: try DashSdkVotingMarshal.multipleChoiceVote(try DashSdkVotingObject.of(choice, "choice")),
         voter: try DashSdkVotingMarshal.voter(try DashSdkVotingObject.of(voter, "voter")))
    }

    // MARK: - Contested resources (DPNS contests)

    @objc(normalizeDpnsLabel:label:resolve:reject:)
    public func normalizeDpnsLabel(
        _ managerId: Any?, label: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             label: try DashSdkArguments.string(label, "label"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).sdk.dpnsNormalizeLabel(input.label)
        }
    }

    @objc(contestedIndexValueText:resolve:reject:)
    public func contestedIndexValueText(
        _ value: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let text = DashSdkCalls.read(reject, { try DashSdkArguments.string(value, "value") }) else { return }
        DashSdkCalls.run(resolve, reject) {
            ContestedIndexValue.text(text)
        }
    }

    @objc(fetchContestVoteState:walletId:identityId:label:resolve:reject:)
    public func fetchContestVoteState(
        _ managerId: Any?, walletId: Any?, identityId: Any?, label: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                identity: try DashSdkCalls.id(identityId, "identityId"),
                label: try DashSdkArguments.string(label, "label"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let state = try await wallet.fetchContestVoteState(identityId: input.identity, label: input.label)
            return DashSdkMarshal.orNull(state.map(DashSdkVotingMarshal.contestVoteState))
        }
    }

    @objc(castContestedResourceVote:args:resolve:reject:)
    public func castContestedResourceVote(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.contestedResourceVoteArguments(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.withStoredVotingKey(try DashSdkCalls.entry(input.manager), input.voter) { sdk, address, signer in
                try await sdk.castContestedResourceVote(
                    dataContractId: input.poll.contractId,
                    documentTypeName: input.poll.documentType,
                    indexName: input.poll.indexName,
                    indexValues: input.poll.indexValues,
                    choice: input.choice,
                    proTxHash: input.voter.proTxHash,
                    votingAddress: address,
                    signer: signer)
            }
            return nil
        }
    }

    @objc(castContestedResourceVoteWithWaitResult:args:resolve:reject:)
    public func castContestedResourceVoteWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.contestedResourceVoteArguments(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await Self.withStoredVotingKey(
                try DashSdkCalls.entry(input.manager), input.voter
            ) { sdk, address, signer in
                try await sdk.castContestedResourceVoteWithWaitResult(
                    dataContractId: input.poll.contractId,
                    documentTypeName: input.poll.documentType,
                    indexName: input.poll.indexName,
                    indexValues: input.poll.indexValues,
                    choice: input.choice,
                    proTxHash: input.voter.proTxHash,
                    votingAddress: address,
                    signer: signer)
            }
            return try Self.waitEvidenceAsBefore(evidence)
        }
    }

    /// The arguments of `castContestedResourceVote` and its
    /// `...WithWaitResult` sibling.
    private static func contestedResourceVoteArguments(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String,
        poll: (contractId: String, documentType: String, indexName: String, indexValues: [String]),
        choice: ContestedResourceVoteChoice,
        voter: Voter
    ) {
        let given = try DashSdkVotingObject.of(args, "args")
        return (
            manager: try DashSdkArguments.string(managerId, "managerId"),
            poll: try DashSdkVotingMarshal.poll(given),
            choice: try DashSdkVotingMarshal.contestedChoice(try given.object("choice")),
            voter: try DashSdkVotingMarshal.voter(try given.object("voter")))
    }

    /// The arguments of `castMasternodeContestedResourceVote` and its
    /// `...WithWaitResult` sibling.
    private static func masternodeVoteInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data,
        poll: (contractId: String, documentType: String, indexName: String, indexValues: [String]),
        proTxHash: Data, choice: ContestedResourceVoteChoice, keyIndexHint: UInt32?
    ) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkVotingObject.of(args, "args")
        return (
            manager: ids.manager, wallet: ids.wallet,
            poll: try DashSdkVotingMarshal.poll(given),
            proTxHash: try given.bytes("proTxHash", length: DashSdkVotingMarshal.proTxHashLength),
            choice: try DashSdkVotingMarshal.contestedChoice(try given.object("choice")),
            keyIndexHint: try given.optionalNumber("votingKeyIndexHint"))
    }

    @objc(castMasternodeContestedResourceVote:walletId:args:resolve:reject:)
    public func castMasternodeContestedResourceVote(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.masternodeVoteInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let keyIndex = try await DashSdkCalls.entry(input.manager).manager.castMasternodeContestedResourceVote(
                walletId: input.wallet,
                proTxHash: input.proTxHash,
                dataContractId: input.poll.contractId,
                documentTypeName: input.poll.documentType,
                indexName: input.poll.indexName,
                indexValues: input.poll.indexValues,
                choice: input.choice,
                votingKeyIndexHint: input.keyIndexHint)
            return NSNumber(value: keyIndex)
        }
    }

    /// A wallet write, unlike the other votes' `...WithWaitResult` forms:
    /// it resolves with a `WalletWriteResult` (the key's index and the
    /// evidence), not a `WaitEvidence`.
    @objc(castMasternodeContestedResourceVoteWithWaitResult:walletId:args:resolve:reject:)
    public func castMasternodeContestedResourceVoteWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.masternodeVoteInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let written = try await DashSdkCalls.entry(input.manager).manager
                .castMasternodeContestedResourceVoteWithWaitResult(
                    walletId: input.wallet,
                    proTxHash: input.proTxHash,
                    dataContractId: input.poll.contractId,
                    documentTypeName: input.poll.documentType,
                    indexName: input.poll.indexName,
                    indexValues: input.poll.indexValues,
                    choice: input.choice,
                    votingKeyIndexHint: input.keyIndexHint)
            return DashSdkBatchMarshal.walletWriteResult(
                value: NSNumber(value: written.value), evidence: written.evidence)
        }
    }

    // MARK: - Masternode voting keys

    @objc(masternodeVotingAddress:privateKey:resolve:reject:)
    public func masternodeVotingAddress(
        _ managerId: Any?, privateKey: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             text: try DashSdkArguments.string(privateKey, "privateKey"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // The manager is not used on iOS; it is looked up so that an
            // unknown id is refused as on Android.
            _ = try DashSdkCalls.entry(input.manager)
            var key = try KeyValidation.privateKeyBytes(fromText: input.text)
            defer { key.resetBytes(in: 0..<key.count) }
            return DashSdkMarshal.hex(try SDK.masternodeVotingAddress(privateKey: key).data)
        }
    }

    @objc(loadMasternodeForVoting:proTxHash:votingAddress:resolve:reject:)
    public func loadMasternodeForVoting(
        _ managerId: Any?, proTxHash: Any?, votingAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proTxHash: try Self.proTxHash(proTxHash),
             address: try DashSdkArguments.optionalString(votingAddress, "votingAddress").map {
                 try Self.votingAddress($0, "votingAddress")
             })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return DashSdkVotingMarshal.votingLoad(
                try await sdk.loadMasternodeForVoting(proTxHash: input.proTxHash, votingAddress: input.address))
        }
    }

    @objc(checkMasternodeVotingKey:proTxHash:votingAddress:resolve:reject:)
    public func checkMasternodeVotingKey(
        _ managerId: Any?, proTxHash: Any?, votingAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             proTxHash: try Self.proTxHash(proTxHash),
             address: try Self.votingAddress(
                try DashSdkArguments.string(votingAddress, "votingAddress"), "votingAddress"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return DashSdkVotingMarshal.votingKeyCheck(
                try await sdk.checkMasternodeVotingKey(proTxHash: input.proTxHash, votingAddress: input.address.data))
        }
    }

    /// The load and the store SwiftExampleApp's Load Identity makes for a
    /// masternode's voting key, in one call: the key's voting address (formed
    /// in Rust), `SDK.loadMasternodeForVoting` with it, then, for a loaded
    /// identity, `KeychainManager.storeLoadedIdentity` in a context of the
    /// manager's container. A refused load stores no row and no key;
    /// `KeychainManager.recordRefusedLoad` records the refusal on a row this
    /// device already stores for the voter identity it names, holding the
    /// same key. `checkRecorded` of a `keyRefused` or `refused` answer is
    /// false when the stored key could not be read (a locked device), so the
    /// refusal is not recorded: unlock and load again. A manager closed during
    /// the load is refused and nothing is written. The key is zeroed once the
    /// call ends.
    @objc(loadAndStoreMasternodeIdentity:args:resolve:reject:)
    public func loadAndStoreMasternodeIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                proTxHash: try given.bytes("proTxHash", length: DashSdkVotingMarshal.proTxHashLength),
                identityType: try DashSdkVotingMarshal.masternodeIdentityType(
                    try given.string("identityType"), "args.identityType"),
                text: try given.string("votingPrivateKey"),
                alias: try given.optionalString("alias"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            var key = try KeyValidation.privateKeyBytes(fromText: input.text)
            defer { key.resetBytes(in: 0..<key.count) }
            let address = try SDK.masternodeVotingAddress(privateKey: key)
            let load = try await entry.sdk.loadMasternodeForVoting(proTxHash: input.proTxHash, votingAddress: address)
            // A close during the load has begun the manager's shutdown, so its
            // store is not written; nothing below suspends, so no close starts
            // before the writes end.
            guard (try? DashSdkCalls.entry(input.manager)) === entry else {
                throw DashSdkBridgeError("the manager was closed during the load, so nothing was stored")
            }
            let loaded: MasternodeVotingLoadedIdentity
            switch load {
            case .refused(let message, let votingKeyRefusedFor):
                // A failed record rejects the call, as a refusal's failed
                // record in the store does.
                let record = try KeychainManager.shared.recordRefusedLoad(
                    message,
                    votingKeyRefusedFor: votingKeyRefusedFor,
                    votingPrivateKey: key,
                    network: entry.network,
                    in: ModelContext(entry.modelContainer))
                return DashSdkVotingMarshal.masternodeIdentityStoreRefused(load, record: record)
            case .loaded(let identity):
                loaded = identity
            }
            let store = try KeychainManager.shared.storeLoadedIdentity(
                loaded,
                proTxHash: input.proTxHash,
                identityType: input.identityType,
                network: entry.network,
                votingPrivateKey: key,
                alias: input.alias,
                in: ModelContext(entry.modelContainer))
            return DashSdkVotingMarshal.masternodeIdentityStore(store, of: loaded)
        }
    }

    /// The SwiftData rows the voter pickers of SwiftExampleApp read: the
    /// manager's network, a masternode or evonode identity, a stored voting
    /// key. Read only.
    @objc(storedMasternodeVoters:resolve:reject:)
    public func storedMasternodeVoters(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(manager)
            let network = entry.network.rawValue
            let masternode = IdentityType.masternode.rawValue
            let evonode = IdentityType.evonode.rawValue
            let rows = try ModelContext(entry.modelContainer).fetch(FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate {
                    $0.networkRaw == network && $0.votingPrivateKeyIdentifier != nil
                        && ($0.identityType == masternode || $0.identityType == evonode)
                },
                sortBy: [SortDescriptor(\.createdAt)]))
            return rows.compactMap { row -> [String: Any]? in
                row.votingPrivateKeyIdentifier.map { DashSdkVotingMarshal.storedVoter(row, votingKeyIdentifier: $0) }
            }
        }
    }

    @objc(storedMasternodeVotingAddress:voter:resolve:reject:)
    public func storedMasternodeVotingAddress(
        _ managerId: Any?, voter: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             voter: try DashSdkVotingMarshal.voter(try DashSdkVotingObject.of(voter, "voter")))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            return DashSdkMarshal.hex(try await signer.storedMasternodeVotingAddress(identityId: input.voter.identityId))
        }
    }

    @objc(storeMasternodeKey:identityId:keyType:privateKey:resolve:reject:)
    public func storeMasternodeKey(
        _ managerId: Any?, identityId: Any?, keyType: Any?, privateKey: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             identity: try DashSdkCalls.id(identityId, "identityId"),
             type: try DashSdkVotingMarshal.keyType(try DashSdkArguments.string(keyType, "keyType"), "keyType"),
             text: try DashSdkArguments.string(privateKey, "privateKey"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // The manager is not used on iOS (the Keychain is the device's);
            // it is looked up so that an unknown id is refused as elsewhere.
            _ = try DashSdkCalls.entry(input.manager)
            var key = try KeyValidation.privateKeyBytes(fromText: input.text)
            defer { key.resetBytes(in: 0..<key.count) }
            return DashSdkVotingMarshal.keyStoreOutcome(
                KeychainManager.shared.storeSpecialKeyIfAbsent(key, identityId: input.identity, keyType: input.type))
        }
    }

    // MARK: - Voting queries

    @objc(contestedResources:args:resolve:reject:)
    public func contestedResources(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                contractId: try given.string("dataContractId"),
                documentType: try given.string("documentTypeName"),
                indexName: try given.string("indexName"),
                start: try given.optionalStrings("startIndexValues"),
                end: try given.optionalStrings("endIndexValues"),
                limit: try given.optionalNumber("limit"),
                ascending: try given.boolean("orderAscending"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return try DashSdkVotingMarshal.jsonText(try await sdk.getContestedResources(
                documentTypeName: input.documentType,
                dataContractId: input.contractId,
                indexName: input.indexName,
                startIndexValues: input.start,
                endIndexValues: input.end,
                limit: input.limit,
                orderAscending: input.ascending))
        }
    }

    @objc(contestedResourceVoteState:args:resolve:reject:)
    public func contestedResourceVoteState(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                poll: try DashSdkVotingMarshal.poll(given),
                resultType: try given.string("resultType"),
                allowLockedAndAbstaining: try given.boolean("allowIncludeLockedAndAbstainingVoteTally"),
                count: try given.optionalNumber("count"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return try DashSdkVotingMarshal.jsonText(try await sdk.getContestedResourceVoteState(
                dataContractId: input.poll.contractId,
                documentTypeName: input.poll.documentType,
                indexName: input.poll.indexName,
                indexValues: input.poll.indexValues,
                resultType: input.resultType,
                allowIncludeLockedAndAbstainingVoteTally: input.allowLockedAndAbstaining,
                count: input.count))
        }
    }

    @objc(contestedResourceVotersForIdentity:args:resolve:reject:)
    public func contestedResourceVotersForIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                poll: try DashSdkVotingMarshal.poll(given),
                contestant: try given.string("contestantId"),
                count: try given.optionalNumber("count"),
                ascending: try given.boolean("orderAscending"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return try DashSdkVotingMarshal.jsonText(try await sdk.getContestedResourceVotersForIdentity(
                dataContractId: input.poll.contractId,
                documentTypeName: input.poll.documentType,
                indexName: input.poll.indexName,
                indexValues: input.poll.indexValues,
                contestantId: input.contestant,
                count: input.count,
                orderAscending: input.ascending))
        }
    }

    @objc(contestedResourceIdentityVotes:args:resolve:reject:)
    public func contestedResourceIdentityVotes(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            try given.refuseOffset("to page, pass the last vote's vote_poll_id as startAfter")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                identity: try given.string("identityId"),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"),
                ascending: try given.boolean("orderAscending"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return try DashSdkVotingMarshal.jsonText(try await sdk.getContestedResourceIdentityVotes(
                identityId: input.identity,
                limit: input.limit,
                startAfter: input.startAfter,
                orderAscending: input.ascending))
        }
    }

    @objc(votePollsByEndDate:args:resolve:reject:)
    public func votePollsByEndDate(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkVotingObject.of(args, "args")
            try given.refuseOffset("to page, move startTimeMs or endTimeMs to the last timestamp")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                start: try given.optionalUInt64("startTimeMs"),
                end: try given.optionalUInt64("endTimeMs"),
                limit: try given.optionalNumber("limit"),
                ascending: try given.boolean("orderAscending"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            return try DashSdkVotingMarshal.jsonText(try await sdk.getVotePollsByEndDate(
                startTimeMs: input.start,
                endTimeMs: input.end,
                limit: input.limit,
                orderAscending: input.ascending))
        }
    }

    // MARK: - Helpers

    /// A required pro_tx_hash argument: 32 bytes as hex, wire order.
    private static func proTxHash(_ value: Any?) throws -> Data {
        try DashSdkArguments.bytes(
            try DashSdkArguments.string(value, "proTxHash"), length: DashSdkVotingMarshal.proTxHashLength, "proTxHash")
    }

    /// A voting address: 20 bytes as hex.
    private static func votingAddress(_ hex: String, _ name: String) throws -> MasternodeVotingKeyAddress {
        let bytes = try DashSdkArguments.bytes(hex, length: DashSdkVotingMarshal.votingAddressLength, name)
        guard let address = MasternodeVotingKeyAddress(bytes) else {
            throw DashSdkBridgeError("\(name) must be \(DashSdkVotingMarshal.votingAddressLength) bytes")
        }
        return address
    }

    /// D-100: JavaScript keeps today's rejection for missing evidence until the React Native form changes.
    private static func waitEvidenceAsBefore(_ evidence: Result<WaitEvidence, WaitEvidenceError>) throws -> [String: Any] {
        switch evidence {
        case .success(let evidence):
            return DashSdkBatchMarshal.waitEvidence(evidence)
        case .failure(.notWritten):
            throw SDKError.serializationError("the call succeeded but wrote no wait evidence")
        case .failure(.unreadable(let reason)):
            throw SDKError.serializationError("the wait evidence could not be read: \(reason)")
        }
    }

    /// A masternode vote's voter, as `DashSdkVotingMarshal.voter` reads it:
    /// the identity whose stored voting key signs, and its pro_tx_hash.
    private typealias Voter = (identityId: Data, proTxHash: Data)

    /// Runs `cast` with the voting key stored for `voter.identityId` signable,
    /// as the Swift SDK's `_with_signer` votes are made: inside
    /// `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`, which
    /// hands `cast` the key's voting address and zeroes the key afterwards.
    /// Returns what `cast` returns.
    @MainActor
    private static func withStoredVotingKey<T: Sendable>(
        _ entry: DashSdkManagerEntry,
        _ voter: Voter,
        _ cast: (SDK, Data, KeychainSigner) async throws -> T
    ) async throws -> T {
        let sdk = entry.sdk
        let signer = KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
        defer { withExtendedLifetime(signer) {} }
        return try await signer.withStoredMasternodeVotingKey(
            identityId: voter.identityId, proTxHash: voter.proTxHash, sdk: sdk
        ) { votingAddress in
            guard (try? DashSdkCalls.entry(entry.id)) === entry else {
                throw DashSdkBridgeError("the manager was closed before the vote")
            }
            return try await cast(sdk, votingAddress, signer)
        }
    }
}
