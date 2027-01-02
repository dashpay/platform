import Foundation
import SwiftDashSDK

/// An identity some loaded wallet's Rust answer named for a pot, with that
/// wallet, which signs the claim. Two wallets can hold the same identity, so
/// the wallet is part of the id.
struct FeePotClaimant: Identifiable, Hashable {
    let pot: ContractFeePot
    let identityIdBase58: String
    let walletId: Data
    /// What Rust says a claim of the owner pot would pay this identity's
    /// holding, on a contract with fee shares; `nil` for any other claim.
    var feeShareOwed: UInt64?

    var id: String {
        "\(pot.rawValue).\(identityIdBase58).\(walletId.map { String(format: "%02x", $0) }.joined())"
    }
}

/// What the loaded wallets answered about a contract's fee pots, merged.
struct FeePotEligibility {
    /// Every identity some wallet named for a pot, in the order they were asked.
    private(set) var claimants: [FeePotClaimant] = []
    /// Who the moderators pot belongs to, as the first wallet answered.
    private(set) var moderatorsPotTeam: ContractModeratorsPotTeam?
    /// Why some wallet could not answer.
    var errorText: String?

    /// Add the answer of the wallet `walletId`.
    mutating func add(_ answer: ContractFeeClaimEligibility, of walletId: Data) {
        moderatorsPotTeam = moderatorsPotTeam ?? answer.moderatorsPotTeam
        for pot in ContractFeePot.allCases {
            claimants += answer.claimants(of: pot).map { identityId in
                FeePotClaimant(
                    pot: pot,
                    identityIdBase58: identityId,
                    walletId: walletId,
                    feeShareOwed: pot == .owner
                        ? answer.feeShareOwed.first { $0.identityId == identityId }?.owed
                        : nil
                )
            }
        }
    }
}

/// The claims of a contract's fee pots on one screen: who may claim, who is
/// picked, the claim being sent and what the last one came to.
///
/// The pick, the result and the error belong to the contract and the
/// connection they were made on (``ModerationScope``). They stay while that is
/// shown, however often the screen appears or reads again, and go with it.
struct FeePotClaims {
    private var shown = ShownSubject<ModerationScope>()
    private(set) var eligibility = FeePotEligibility()
    /// The claimant (``FeePotClaimant/id``) picked for each pot.
    private var picked: [ContractFeePot: String] = [:]
    /// The claimant whose claim is being sent, as it was when it was tapped.
    private(set) var sending: FeePotClaimant?
    /// Who the last claim was tried as, sent or not: another one may be picked
    /// while its result or error is still shown.
    private(set) var attemptedAs: FeePotClaimant?
    private(set) var result: ClaimedContractFees?
    private(set) var errorText: String?
    /// The newest question and the newest claim: what an older one brings
    /// back is dropped.
    private var question = 0
    private var claim = 0

    /// The screen appeared for `scope`. Another scope than before forgets
    /// everything; the same one nothing.
    mutating func show(_ scope: ModerationScope) {
        if shown.changes(to: scope) { clear() }
    }

    /// Forget who may claim, the picks and the last claim, and drop what a
    /// running question or claim still brings back.
    mutating func clear() {
        eligibility = FeePotEligibility()
        picked = [:]
        sending = nil
        attemptedAs = nil
        result = nil
        errorText = nil
        question += 1
        claim += 1
    }

    // MARK: - Who may claim

    /// The wallets are about to be asked about `scope`. Returns the question
    /// to answer, or `nil` when the screen shows another scope by now. Who may
    /// claim stays as it was until the answer.
    mutating func ask(about scope: ModerationScope) -> Int? {
        guard scope == shown.current else { return nil }
        question += 1
        eligibility.errorText = nil
        return question
    }

    /// The answer to `question`, unless a newer one was asked since.
    mutating func answer(_ question: Int, _ eligibility: FeePotEligibility) {
        guard question == self.question else { return }
        self.eligibility = eligibility
    }

    /// The identities that may claim `pot`. The one whose claim is being sent
    /// is among them until it ended, whatever an answer says meanwhile.
    func claimants(of pot: ContractFeePot) -> [FeePotClaimant] {
        let named = eligibility.claimants.filter { $0.pot == pot }
        guard let sending, sending.pot == pot, !named.contains(where: { $0.id == sending.id }) else {
            return named
        }
        return [sending] + named
    }

    /// Who a claim of `pot` is made as: the claimant whose claim is being
    /// sent, else the picked one while it may claim, else the first one named.
    /// The button's text, the amount owed and the signer are all read from
    /// this one value.
    func claimant(of pot: ContractFeePot) -> FeePotClaimant? {
        if let sending, sending.pot == pot { return sending }
        let claimants = claimants(of: pot)
        return claimants.first { $0.id == picked[pot] } ?? claimants.first
    }

    mutating func pick(_ claimantId: String, for pot: ContractFeePot) {
        picked[pot] = claimantId
    }

    // MARK: - The claim

    /// `claimant`'s claim is about to be sent. Returns the claim to finish, or
    /// `nil` while another one is being sent.
    mutating func begin(_ claimant: FeePotClaimant) -> Int? {
        guard sending == nil else { return nil }
        claim += 1
        sending = claimant
        attemptedAs = claimant
        result = nil
        errorText = nil
        return claim
    }

    /// `claim` ended with its proved result or with the error to show. False,
    /// and nothing is shown, when the screen was cleared since.
    mutating func finish(_ claim: Int, result: ClaimedContractFees?, errorText: String?) -> Bool {
        guard claim == self.claim, sending != nil else { return false }
        sending = nil
        self.result = result
        self.errorText = errorText
        return true
    }

    /// Show `errorText` for `claimant`'s claim, which could not be sent.
    mutating func refuse(_ claimant: FeePotClaimant, _ errorText: String) {
        guard sending == nil else { return }
        attemptedAs = claimant
        result = nil
        self.errorText = errorText
    }
}
