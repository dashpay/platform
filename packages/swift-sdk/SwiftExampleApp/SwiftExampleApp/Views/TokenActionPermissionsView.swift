import SwiftUI
import SwiftData
import SwiftDashSDK

// MARK: - Permission Result
//
// Three states per row:
// - `.allowed`           : the row is enabled and tappable.
// - `.denied(reason)`    : the row is rendered but disabled, with
//                          `reason` shown as a subtitle so the user
//                          understands *why* they can't do this.
// - `.hidden`             : the row is omitted from the list entirely.
//                          Used when the action genuinely doesn't exist
//                          for this token configuration (e.g. direct
//                          purchase on a token with no pricing rules).
enum TokenActionPermission: Equatable {
    case allowed
    case denied(reason: String)
    case hidden

    var isAllowed: Bool {
        if case .allowed = self { return true }
        return false
    }

    var isHidden: Bool {
        if case .hidden = self { return true }
        return false
    }

    var deniedReason: String? {
        if case .denied(let reason) = self { return reason }
        return nil
    }
}

// MARK: - Action Kind

/// Every token action this view knows how to render. Order in the
/// declaration drives the order they show up in the list (Transfer is
/// surfaced first via a dedicated insertion in the ordering helper —
/// the rest fall in declaration order).
enum TokenActionKind: String, CaseIterable, Identifiable {
    case transfer
    case shield
    case mint
    case burn
    case freeze
    case unfreeze
    case destroyFrozenFunds
    case pause
    case resume
    case claim
    case directPurchase
    case setDirectPurchasePrice
    case setConventions
    case updateMaxSupply
    case updateTradeMode
    case updateNewTokensDestination
    case updateMintingDestinationChoice
    case updateMainControlGroup
    case updatePermissions
    case changeDistribution

    var id: String { rawValue }

    var title: String {
        switch self {
        case .transfer: return "Transfer"
        case .shield: return "Shield"
        case .mint: return "Mint"
        case .burn: return "Burn"
        case .freeze: return "Freeze"
        case .unfreeze: return "Unfreeze"
        case .destroyFrozenFunds: return "Destroy Frozen Funds"
        case .pause: return "Pause"
        case .resume: return "Resume"
        case .claim: return "Claim"
        case .directPurchase: return "Direct Purchase"
        case .setDirectPurchasePrice: return "Set Direct Purchase Price"
        case .setConventions: return "Set / Change Conventions"
        case .updateMaxSupply: return "Update Max Supply"
        case .updateTradeMode: return "Update Trade Mode"
        case .updateNewTokensDestination: return "Update Mint Destination"
        case .updateMintingDestinationChoice: return "Update Mint Recipient Choice"
        case .updateMainControlGroup: return "Update Main Control Group"
        case .updatePermissions: return "Change Permissions"
        case .changeDistribution: return "Change Distribution Rules"
        }
    }

    var subtitle: String {
        switch self {
        case .transfer: return "Move tokens to another identity"
        case .shield: return "Move tokens into the token's shielded pool"
        case .mint: return "Issue new tokens"
        case .burn: return "Destroy tokens you hold"
        case .freeze: return "Freeze a holder's balance"
        case .unfreeze: return "Unfreeze a holder's balance"
        case .destroyFrozenFunds: return "Permanently destroy frozen funds"
        case .pause: return "Halt all token operations"
        case .resume: return "Resume operations after a pause"
        case .claim: return "Claim distribution rewards"
        case .directPurchase: return "Buy tokens at the listed price"
        case .setDirectPurchasePrice: return "Configure or disable the price for direct purchase"
        case .setConventions: return "Update token name / localizations"
        case .updateMaxSupply: return "Change the maximum supply"
        case .updateTradeMode: return "Allow or stop marketplace trading"
        case .updateNewTokensDestination: return "Change where newly minted tokens go"
        case .updateMintingDestinationChoice: return "Let a mint name its recipient, or not"
        case .updateMainControlGroup: return "Change the group that main-group rules refer to"
        case .updatePermissions: return "Change who may do something, or who may change that rule"
        case .changeDistribution: return "Change perpetual / pre-programmed distribution"
        }
    }

    var icon: String {
        switch self {
        case .transfer: return "arrow.right.arrow.left"
        case .shield: return "lock.shield"
        case .mint: return "plus.circle"
        case .burn: return "flame"
        case .freeze: return "snowflake"
        case .unfreeze: return "sun.max"
        case .destroyFrozenFunds: return "trash"
        case .pause: return "pause.circle"
        case .resume: return "play.circle"
        case .claim: return "gift"
        case .directPurchase: return "cart"
        case .setDirectPurchasePrice: return "dollarsign.circle"
        case .setConventions: return "textformat"
        case .updateMaxSupply: return "chart.line.uptrend.xyaxis"
        case .updateTradeMode: return "storefront"
        case .updateNewTokensDestination: return "tray.and.arrow.down"
        case .updateMintingDestinationChoice: return "arrow.triangle.branch"
        case .updateMainControlGroup: return "person.3"
        case .updatePermissions: return "person.badge.key"
        case .changeDistribution: return "slider.horizontal.3"
        }
    }
}

// MARK: - Evaluator

/// Resolves "is this identity allowed to perform this action on this
/// token, given the contract's groups configuration?"
///
/// The evaluator only handles the easy cases of `authorizedToMakeChange`
/// for now — `noOne`, `contractOwner`, `identity:<id>`, `mainGroup`, and
/// `group:<position>`. The harder cases (nested groups, admin-action-takers
/// overrides) are surfaced as `.denied(reason: "TODO: ...")` so they're
/// visible in the UI rather than silently treated as "allowed". When the
/// permission can't be determined (e.g. the contract row isn't loaded),
/// the row falls back to "Group data unavailable" rather than crashing.
enum TokenActionEvaluator {
    /// Evaluate a `ChangeControlRules` against a candidate identity.
    /// `feature` is the human-readable name used in the denial reason
    /// (e.g. "Manual minting") so the row subtitle reads naturally.
    static func evaluate(
        rule: ChangeControlRules?,
        feature: String,
        identity: PersistentIdentity,
        contract: PersistentDataContract?,
        token: PersistentToken
    ) -> TokenActionPermission {
        guard let rule = rule else {
            return .denied(reason: "\(feature) is not configured for this token")
        }

        return resolveTaker(
            authorized: rule.authorizedToMakeChange,
            feature: feature,
            identity: identity,
            contract: contract,
            token: token
        )
    }

    /// Resolve a single `authorizedToMakeChange` string into a
    /// permission for this identity. The string format mirrors what
    /// `DataContractParser` writes via `AuthorizedActionTakers`:
    /// - "NoOne"
    /// - "ContractOwner"
    /// - "MainGroup"
    /// - "Identity:<base58>"
    /// - "Group:<position>"
    /// Anything else lands in the TODO bucket.
    static func resolveTaker(
        authorized: String,
        feature: String,
        identity: PersistentIdentity,
        contract: PersistentDataContract?,
        token: PersistentToken
    ) -> TokenActionPermission {
        // Easy cases first.
        if authorized == AuthorizedActionTakers.noOne.rawValue {
            return .denied(reason: "\(feature): no one is authorized")
        }

        if authorized == AuthorizedActionTakers.contractOwner.rawValue {
            guard let ownerId = contract?.ownerId else {
                return .denied(reason: "\(feature): contract owner unknown locally")
            }
            return ownerId == identity.identityId
                ? .allowed
                : .denied(reason: "\(feature): only the contract owner")
        }

        if authorized == AuthorizedActionTakers.mainGroup.rawValue {
            return resolveMainGroup(
                feature: feature,
                identity: identity,
                contract: contract,
                token: token
            )
        }

        if let prefix = "Identity:".asPrefixOf(authorized) {
            let idBase58 = prefix
            guard let target = Data.identifier(fromBase58: idBase58) else {
                return .denied(reason: "\(feature): authorized identity unparseable")
            }
            return target == identity.identityId
                ? .allowed
                : .denied(reason: "\(feature): only identity \(short(idBase58))")
        }

        if let posStr = "Group:".asPrefixOf(authorized), let position = Int(posStr) {
            return resolveGroup(
                position: position,
                feature: feature,
                identity: identity,
                contract: contract
            )
        }

        // TODO: nested groups and admin-action-takers overrides — the
        // shape is documented in rs-dpp's TokenConfigurationConvention
        // but we don't have a parsed Swift model for it yet. Surface
        // the gap rather than silently green-lighting the action.
        return .denied(reason: "\(feature): authorization rule '\(authorized)' not yet evaluated")
    }

    private static func resolveMainGroup(
        feature: String,
        identity: PersistentIdentity,
        contract: PersistentDataContract?,
        token: PersistentToken
    ) -> TokenActionPermission {
        guard let position = token.mainControlGroupPosition else {
            return .denied(reason: "\(feature): main control group not configured")
        }
        return resolveGroup(
            position: position,
            feature: feature,
            identity: identity,
            contract: contract
        )
    }

    private static func resolveGroup(
        position: Int,
        feature: String,
        identity: PersistentIdentity,
        contract: PersistentDataContract?
    ) -> TokenActionPermission {
        guard let contract = contract else {
            return .denied(reason: "\(feature): contract not loaded")
        }
        guard let groups = contract.groups else {
            return .denied(reason: "\(feature): group data unavailable")
        }
        // groups is `[String: [String: Any]]` keyed by position string;
        // each entry has `members: [base58Id: power]`. See parser at
        // packages/swift-sdk/Sources/SwiftDashSDK/Core/Utils/DataContractParser.swift.
        guard let group = groups[String(position)] as? [String: Any] else {
            return .denied(reason: "\(feature): group \(position) not found")
        }
        guard let members = group["members"] as? [String: Any] else {
            return .denied(reason: "\(feature): group \(position) has no members")
        }
        let identityBase58 = identity.identityIdBase58
        return members[identityBase58] != nil
            ? .allowed
            : .denied(reason: "\(feature): not in group \(position)")
    }

    private static func short(_ s: String) -> String {
        guard s.count > 12 else { return s }
        return "\(s.prefix(6))..\(s.suffix(4))"
    }
}

// Local `String` helper so the prefix-strip reads cleanly above.
private extension String {
    /// If `self` is a prefix of `value`, return the rest of `value`
    /// (i.e. the part after the prefix). Otherwise nil.
    func asPrefixOf(_ value: String) -> String? {
        guard value.hasPrefix(self) else { return nil }
        return String(value.dropFirst(self.count))
    }
}

// MARK: - Resolved Action

/// A single computed row, ready to render.
struct ResolvedTokenAction: Identifiable {
    let kind: TokenActionKind
    let permission: TokenActionPermission

    var id: String { kind.id }
}

// MARK: - Action Resolution

/// Pulls together the full list of actions for a `(token, identity)`
/// pair. The result is already in display order; the caller just
/// filters out `.hidden` rows and renders.
enum TokenActionResolver {
    /// Transfer always shows. It is denied for a token its contract
    /// declares non-transferable and for a paused one.
    ///
    /// The non-transferable reason comes first because it is permanent: the
    /// flag is fixed when the contract is created, so resuming the token
    /// would not make a transfer possible. Platform always refuses such a
    /// transfer (consensus 40726), which is why the row is disabled rather
    /// than left to fail. When the stored contract cannot say (nil), the
    /// row stays enabled and Platform decides.
    static func resolveTransfer(token: PersistentToken) -> TokenActionPermission {
        if token.isTransferable == false {
            return .denied(reason: "Token is not transferable")
        }
        if token.isPaused {
            return .denied(reason: "Token is paused")
        }
        return .allowed
    }

    static func resolve(
        token: PersistentToken,
        identity: PersistentIdentity
    ) -> [ResolvedTokenAction] {
        let contract = token.dataContract

        var rows: [ResolvedTokenAction] = []
        let transfer = resolveTransfer(token: token)
        rows.append(ResolvedTokenAction(kind: .transfer, permission: transfer))
        // Shield moves the balance out of the identity like a transfer,
        // so the row is gated the same way. Whether the token has a
        // shielded pool is Rust's answer, asked by the form itself.
        rows.append(ResolvedTokenAction(kind: .shield, permission: transfer))

        // Mint
        if token.canManuallyMint {
            let perm = TokenActionEvaluator.evaluate(
                rule: token.manualMintingRules,
                feature: "Manual minting",
                identity: identity,
                contract: contract,
                token: token
            )
            // Even when the caller is authorized, mint is impossible
            // when the contract neither allows runtime destination
            // choice nor pins a fixed `newTokensDestinationIdentity` —
            // Platform rejects with "Destination identity for minting
            // not set". Surface that here instead of routing the user
            // to a screen whose submission is guaranteed to fail.
            let final: TokenActionPermission = {
                let pausedGuarded = applyPausedGuard(perm, token: token, allowWhenPaused: false)
                if case .allowed = pausedGuarded,
                   !token.mintingAllowChoosingDestination,
                   token.newTokensDestinationIdentity == nil {
                    return .denied(
                        reason: "Mint: no destination configured (contract forbids choosing one and didn't pin a recipient)"
                    )
                }
                return pausedGuarded
            }()
            rows.append(ResolvedTokenAction(kind: .mint, permission: final))
        } else {
            rows.append(ResolvedTokenAction(
                kind: .mint,
                permission: .denied(reason: "Manual minting not enabled for this token")
            ))
        }

        // Burn
        if token.canManuallyBurn {
            let perm = TokenActionEvaluator.evaluate(
                rule: token.manualBurningRules,
                feature: "Manual burning",
                identity: identity,
                contract: contract,
                token: token
            )
            let final = applyPausedGuard(perm, token: token, allowWhenPaused: false)
            rows.append(ResolvedTokenAction(kind: .burn, permission: final))
        } else {
            rows.append(ResolvedTokenAction(
                kind: .burn,
                permission: .denied(reason: "Manual burning not enabled for this token")
            ))
        }

        // Freeze
        if token.canFreeze {
            let perm = TokenActionEvaluator.evaluate(
                rule: token.freezeRules,
                feature: "Freezing",
                identity: identity,
                contract: contract,
                token: token
            )
            rows.append(ResolvedTokenAction(kind: .freeze, permission: perm))
        } else {
            rows.append(ResolvedTokenAction(
                kind: .freeze,
                permission: .denied(reason: "Freezing not enabled for this token")
            ))
        }

        // Unfreeze
        if token.canUnfreeze {
            let perm = TokenActionEvaluator.evaluate(
                rule: token.unfreezeRules,
                feature: "Unfreezing",
                identity: identity,
                contract: contract,
                token: token
            )
            rows.append(ResolvedTokenAction(kind: .unfreeze, permission: perm))
        } else {
            rows.append(ResolvedTokenAction(
                kind: .unfreeze,
                permission: .denied(reason: "Unfreezing not enabled for this token")
            ))
        }

        // Destroy frozen funds
        if token.canDestroyFrozenFunds {
            let perm = TokenActionEvaluator.evaluate(
                rule: token.destroyFrozenFundsRules,
                feature: "Destroy frozen funds",
                identity: identity,
                contract: contract,
                token: token
            )
            rows.append(ResolvedTokenAction(kind: .destroyFrozenFunds, permission: perm))
        } else {
            rows.append(ResolvedTokenAction(
                kind: .destroyFrozenFunds,
                permission: .denied(reason: "Destroying frozen funds not enabled")
            ))
        }

        // Emergency action -> Pause + Resume
        if token.hasEmergencyActions {
            let basePerm = TokenActionEvaluator.evaluate(
                rule: token.emergencyActionRules,
                feature: "Emergency action",
                identity: identity,
                contract: contract,
                token: token
            )
            // Pause is unavailable while already paused.
            let pausePerm: TokenActionPermission = {
                if case .allowed = basePerm, token.isPaused {
                    return .denied(reason: "Token is already paused")
                }
                return basePerm
            }()
            // Resume is unavailable while not paused.
            let resumePerm: TokenActionPermission = {
                if case .allowed = basePerm, !token.isPaused {
                    return .denied(reason: "Token is not paused")
                }
                return basePerm
            }()
            rows.append(ResolvedTokenAction(kind: .pause, permission: pausePerm))
            rows.append(ResolvedTokenAction(kind: .resume, permission: resumePerm))
        } else {
            rows.append(ResolvedTokenAction(
                kind: .pause,
                permission: .denied(reason: "Emergency actions not enabled")
            ))
            rows.append(ResolvedTokenAction(
                kind: .resume,
                permission: .denied(reason: "Emergency actions not enabled")
            ))
        }

        // Claim: perpetual / pre-programmed / once-per-identity
        // distribution. Always shown; enabled when this identity is a
        // recipient of at least one of the kinds the token declares (see
        // `resolveClaim`).
        let claim: TokenActionPermission = resolveClaim(token: token, identity: identity)
        rows.append(ResolvedTokenAction(kind: .claim, permission: claim))

        // Direct purchase. PersistentToken doesn't carry a current
        // direct-purchase price field — only the rules that govern who
        // can *change* the pricing. Treat "rules configured" as a weak
        // proxy for "direct pricing exists" and surface the gap as a
        // TODO. If neither rule is set, hide the row entirely.
        let directPurchase: TokenActionPermission = resolveDirectPurchase(
            token: token,
            identity: identity,
            contract: contract
        )
        rows.append(ResolvedTokenAction(kind: .directPurchase, permission: directPurchase))

        // Set direct-purchase price. Visible whenever the contract
        // configures pricing-change rules — that's the same proxy we
        // use for `directPurchase` above, just from the seller side.
        // Hidden when no rule exists; otherwise authorization comes
        // straight from `changeDirectPurchasePricingRules`.
        if let pricingRule = token.distributionChangeRules?.changeDirectPurchasePricingRules {
            rows.append(ResolvedTokenAction(
                kind: .setDirectPurchasePrice,
                permission: TokenActionEvaluator.evaluate(
                    rule: pricingRule,
                    feature: "Direct purchase pricing",
                    identity: identity,
                    contract: contract,
                    token: token
                )
            ))
        } else {
            rows.append(ResolvedTokenAction(
                kind: .setDirectPurchasePrice,
                permission: .hidden
            ))
        }

        // Conventions. Not gated on the cached rule: the wallet builds the
        // update from the live contract and Platform decides whether this
        // identity may make the change.
        rows.append(ResolvedTokenAction(
            kind: .setConventions,
            permission: .allowed
        ))

        // Max supply
        rows.append(ResolvedTokenAction(
            kind: .updateMaxSupply,
            permission: TokenActionEvaluator.evaluate(
                rule: token.maxSupplyChangeRules,
                feature: "Max supply change",
                identity: identity,
                contract: contract,
                token: token
            )
        ))

        // Marketplace trade mode. Not gated on the cached rule: the wallet
        // builds the update from the live contract and Platform decides
        // whether this identity may make the change, so a rule that changed
        // since the contract was stored cannot lock the form.
        rows.append(ResolvedTokenAction(
            kind: .updateTradeMode,
            permission: .allowed
        ))

        // The mint destination, the mint recipient choice, the main control
        // group and the rules themselves. Not gated on the cached rules, for
        // the same reason as the trade mode.
        for kind in [
            TokenActionKind.updateNewTokensDestination,
            .updateMintingDestinationChoice,
            .updateMainControlGroup,
            .updatePermissions,
        ] {
            rows.append(ResolvedTokenAction(kind: kind, permission: .allowed))
        }

        // Change distribution rules — `TokenDistributionChangeRules`
        // bundles four sub-rules. We pick perpetualDistributionRules
        // as the headline rule for the row; if it's nil, fall back to
        // newTokensDestinationIdentityRules. Either rule resolving
        // allowed lets the user into the distribution-edit flow; once
        // we have separate edit views per sub-rule we can break this
        // out into multiple rows.
        let distributionRule = token.distributionChangeRules?.perpetualDistributionRules
            ?? token.distributionChangeRules?.newTokensDestinationIdentityRules
            ?? token.distributionChangeRules?.mintingAllowChoosingDestinationRules
        rows.append(ResolvedTokenAction(
            kind: .changeDistribution,
            permission: TokenActionEvaluator.evaluate(
                rule: distributionRule,
                feature: "Distribution change",
                identity: identity,
                contract: contract,
                token: token
            )
        ))

        return rows
    }

    /// If the action would otherwise be allowed but the token is
    /// paused, return a denied permission instead. Used for actions
    /// like minting/burning where a paused token should block the
    /// action regardless of the caller's role.
    private static func applyPausedGuard(
        _ permission: TokenActionPermission,
        token: PersistentToken,
        allowWhenPaused: Bool
    ) -> TokenActionPermission {
        if !allowWhenPaused, case .allowed = permission, token.isPaused {
            return .denied(reason: "Token is paused")
        }
        return permission
    }

    /// Whether `identity` may claim the token's perpetual distribution, or
    /// nil when the token has none.
    ///
    /// Decided by the distribution's own `distributionRecipient`, the same
    /// field Drive's wrong-claimant check compares: a contract-owner
    /// recipient pays the contract's owner, an identity recipient pays that
    /// identity. The minting settings (`newTokensDestinationIdentity`,
    /// `mintingAllowChoosingDestination`) say where minted tokens go and
    /// play no part in who may claim.
    static func perpetualClaim(
        token: PersistentToken,
        identity: PersistentIdentity
    ) -> TokenActionPermission? {
        guard let recipient = token.perpetualDistribution?.distributionRecipient else {
            return nil
        }
        let notRecipient = TokenActionPermission.denied(
            reason: "Not the designated distribution recipient"
        )
        let identityPrefix = TokenDistributionRecipient.identity("")
        if recipient.hasPrefix(identityPrefix) {
            let recipientBase58 = String(recipient.dropFirst(identityPrefix.count))
            return !recipientBase58.isEmpty && recipientBase58 == identity.identityIdBase58
                ? .allowed
                : notRecipient
        }
        switch recipient {
        case TokenDistributionRecipient.contractOwner.rawValue:
            guard let ownerId = token.dataContract?.ownerId else {
                return .denied(reason: "Distribution recipient (contract owner) unknown locally")
            }
            return ownerId == identity.identityId ? .allowed : notRecipient
        case TokenDistributionRecipient.evonodesByParticipation.rawValue:
            // Drive works out an evonode's share from chain state at submit
            // time, and this app has no proof of which identities are
            // evonodes, so it does not offer the claim: a wrong claim costs
            // a fee. The identity type chosen in Load Identity is a label
            // the user picks, not that proof, so it is deliberately not
            // consulted here.
            return .denied(
                reason: "Distribution pays evonodes by participation; eligibility not evaluated by this app"
            )
        case legacyUnrecordedRecipient:
            // Rows parsed before the parser read the `$type` map kept the
            // `TokenPerpetualDistribution` init default, which never named
            // a real recipient. Loading a contract that is already saved
            // keeps its rows as they are, so only deleting the contract and
            // loading it again re-parses the token. Deleting it also drops
            // the documents saved locally under it (they stay on-chain), so
            // the reason says so.
            return .denied(
                reason: "Distribution recipient not recorded; delete the contract and load it again "
                    + "(this also clears its locally saved documents)"
            )
        default:
            return .denied(reason: "Distribution recipient '\(recipient)' not recognised by this app")
        }
    }

    /// The `TokenPerpetualDistribution` init default, left on rows parsed
    /// before the parser read the recipient's `$type` map.
    private static let legacyUnrecordedRecipient = "AllEqualShare"

    /// Whether `identity` is named in any of the token's pre-programmed
    /// payout events.
    static func isPreProgrammedRecipient(
        token: PersistentToken,
        identity: PersistentIdentity
    ) -> Bool {
        guard let schedule = token.preProgrammedDistribution?.distributionSchedule else {
            return false
        }
        let identityBase58 = identity.identityIdBase58
        return schedule.contains { $0.recipient == identityBase58 }
    }

    /// Whether the token has a once-per-identity distribution that
    /// `identity` has not been seen to claim yet.
    ///
    /// Eligibility for the kind itself is universal: it pays a fixed amount
    /// to every identity, so there is no recipient list to match and no
    /// designated-recipient guard to apply. The single claim is the whole
    /// limit, and once it is taken Drive rejects the next attempt with a
    /// paid error, so `claims` subtracts the ones this app knows about.
    static func canClaimOncePerIdentity(
        token: PersistentToken,
        identity: PersistentIdentity,
        claims: OncePerIdentityClaimReading = OncePerIdentityClaimStore.shared
    ) -> Bool {
        guard token.oncePerIdentityDistribution != nil else { return false }
        return !claims.hasClaimed(token: token, identity: identity)
    }

    /// The distribution kinds this identity could actually claim, in Drive's
    /// claim order (perpetual, then pre-programmed, then once-per-identity).
    ///
    /// A kind the token declares is not a kind this identity can claim: a
    /// perpetual payout goes to the distribution's own `distributionRecipient`
    /// (not the minting destination) and a pre-programmed one to the
    /// identities its schedule names, so offering
    /// either to anyone else buys a rejection at the user's expense. The
    /// list is therefore what the token declares narrowed by who is asking,
    /// and it is empty when the answer is "nothing".
    ///
    /// Shares its eligibility rules with `resolveClaim` so what the claim row
    /// allows and what the form offers cannot drift apart.
    static func claimableDistributions(
        token: PersistentToken,
        identity: PersistentIdentity,
        claims: OncePerIdentityClaimReading = OncePerIdentityClaimStore.shared
    ) -> [TokenDistributionType] {
        var claimable: [TokenDistributionType] = []
        if perpetualClaim(token: token, identity: identity)?.isAllowed == true {
            claimable.append(.perpetual)
        }
        if token.preProgrammedDistribution != nil,
           isPreProgrammedRecipient(token: token, identity: identity) {
            claimable.append(.preProgrammed)
        }
        if canClaimOncePerIdentity(token: token, identity: identity, claims: claims) {
            claimable.append(.oncePerIdentity)
        }
        return claimable
    }

    /// Which distribution kind a claim form should start on for this
    /// identity, or nil when there is nothing it could claim.
    ///
    /// The first kind in `claimableDistributions`, so the form starts on the
    /// one Drive would settle first among those the identity is eligible
    /// for. Preselecting a kind on eligibility the identity does not have
    /// costs a real fee: a stranger to a token with an owner-paid perpetual
    /// distribution plus a once-per-identity one would otherwise open the
    /// form on Perpetual and have Drive reject the claim as the wrong
    /// claimant.
    static func preferredClaimDistribution(
        token: PersistentToken,
        identity: PersistentIdentity,
        claims: OncePerIdentityClaimReading = OncePerIdentityClaimStore.shared
    ) -> TokenDistributionType? {
        claimableDistributions(token: token, identity: identity, claims: claims).first
    }

    static func resolveClaim(
        token: PersistentToken,
        identity: PersistentIdentity,
        claims: OncePerIdentityClaimReading = OncePerIdentityClaimStore.shared
    ) -> TokenActionPermission {
        let hasOncePerIdentity = token.oncePerIdentityDistribution != nil
        let columnBacked = resolveColumnBackedClaim(token: token, identity: identity)

        // A kind the identity is eligible for through the token's own
        // recipient rules wins: it stays claimable however many times the
        // once-per-identity claim has been taken.
        if case .allowed = columnBacked {
            return .allowed
        }

        if canClaimOncePerIdentity(token: token, identity: identity, claims: claims) {
            return .allowed
        }
        if hasOncePerIdentity {
            // The once-per-identity kind was the only thing that would have
            // let this identity claim, and it is spent. Say so instead of
            // falling through to a perpetual/pre-programmed reason that
            // describes a different kind.
            return .denied(reason: "Already claimed the once-per-identity distribution")
        }
        return columnBacked
    }

    /// The claim rules for the two kinds stored on the token row. Split out
    /// so `resolveClaim` can fold the derived once-per-identity kind around
    /// them without restating them.
    private static func resolveColumnBackedClaim(
        token: PersistentToken,
        identity: PersistentIdentity
    ) -> TokenActionPermission {
        let perpetual = perpetualClaim(token: token, identity: identity)
        let hasPreProgrammed = token.preProgrammedDistribution != nil

        // Match the rest of the screen's pattern: rows stay visible
        // and surface a denial reason instead of disappearing:
        // freeze / unfreeze / destroy-frozen-funds all do this when
        // "no one is authorized." Hiding Claim outright made it look
        // like the screen was missing an action entirely.
        //
        // Drive's claim mechanic only fires against an actual
        // distribution schedule, so without one the token has
        // nothing to claim, so surface that as the disabled-state
        // reason rather than offering a tappable action that
        // would round-trip into a "no distribution" error.
        if perpetual == nil && !hasPreProgrammed {
            return .denied(reason: "Token has no distribution schedule")
        }

        if perpetual?.isAllowed == true {
            return .allowed
        }

        // Pre-programmed distributions pin their payouts to explicit
        // recipient identities at each scheduled timestamp. If this
        // identity appears as a recipient in any scheduled event, let the
        // Claim row open. We deliberately do NOT evaluate maturity or
        // already-claimed status here; those are enforced on-chain by
        // Drive when the claim state transition is submitted. Mirrors the
        // Android fix in `TokenActionResolver.resolveClaim`.
        if hasPreProgrammed && isPreProgrammedRecipient(token: token, identity: identity) {
            return .allowed
        }

        return perpetual ?? .denied(reason: "Not a recipient of any pre-programmed release")
    }

    private static func resolveDirectPurchase(
        token: PersistentToken,
        identity: PersistentIdentity,
        contract: PersistentDataContract?
    ) -> TokenActionPermission {
        // No direct-purchase pricing infrastructure on the token row -> hide.
        let hasPricingRules = token.distributionChangeRules?.changeDirectPurchasePricingRules != nil
        if !hasPricingRules {
            return .hidden
        }
        if token.isPaused {
            return .denied(reason: "Token is paused")
        }
        // The token has direct-purchase pricing rules and isn't paused, so
        // the row is tappable. `TokenPurchaseActionView` fetches the
        // configured price on appear (`getTokenDirectPurchasePrices`) and
        // computes the buyer's total cost client-side — including the
        // "no price configured" case — so the price no longer needs to be
        // pre-resolved here to keep the user off a broken screen.
        _ = identity
        _ = contract
        return .allowed
    }
}

// MARK: - View

/// "What can this identity do with this token, right now?"
///
/// Render a list of every supported token action, with each row showing
/// whether the current identity is permitted and — when not — why. Tap
/// targets currently route to a placeholder; the real state-transition
/// flows are out of scope for this PR.
struct TokenActionPermissionsView: View {
    let token: PersistentToken
    /// Optional caller-supplied identity. When nil, the view shows a
    /// Picker over the local identities that share the token's network
    /// so the user can pick one to evaluate against.
    @State private var pickedIdentity: PersistentIdentity?
    private let initialIdentity: PersistentIdentity?

    /// Live balance for `(resolvedIdentity, token)`. Seeded from the
    /// caller's `initialBalance` so the first paint isn't blank when
    /// the parent screen already has the value, then refreshed via
    /// `sdk.getIdentityTokenBalances` whenever the identity changes, and
    /// replaced when the token sync stores a new one (`storedBalance`).
    @State private var fetchedBalance: UInt64?
    /// Monotonic counter for in-flight balance fetches. The previous
    /// "compare identityId at start vs at end" guard didn't cover the
    /// A → B → A case (an older A-fetch passes the equality check and
    /// overwrites a newer one). Capture this at the top of every
    /// refresh and reject any late assignment whose generation no
    /// longer matches.
    @State private var balanceFetchGeneration: Int = 0
    /// Tracks which identity the current `fetchedBalance` belongs
    /// to. The previous unconditional `fetchedBalance = nil` at the
    /// top of every refresh wiped the parent-supplied
    /// `initialBalance` before the async fetch returned and lost it
    /// permanently on a failed fetch. Comparing against this marker
    /// lets us only clear when the user has *actually* switched
    /// identities — the case the clear was originally meant to guard
    /// against. The `balanceFetchGeneration` counter still handles
    /// the A→B→A overwrite race independently.
    @State private var lastFetchedBalanceIdentityId: Data?
    /// Mirrors `balanceFetchGeneration` for the on-chain pause-flag
    /// reconciliation. Today the status `.task` only runs once per
    /// view appearance, so a slow response can't be raced by a
    /// fresher one — but adding a future trigger (pull-to-refresh,
    /// post-action poll, etc.) without this guard would silently
    /// reintroduce the same A→B→A overwrite bug the balance counter
    /// exists to prevent.
    @State private var tokenStatusGeneration: Int = 0

    @EnvironmentObject var appState: AppState
    @Environment(\.modelContext) private var modelContext
    @Query private var localIdentities: [PersistentIdentity]
    /// The balances the token sync stores; `storedBalance` picks this token's.
    @Query private var tokenBalanceRows: [PersistentTokenBalance]

    init(
        token: PersistentToken,
        identity: PersistentIdentity? = nil,
        initialBalance: UInt64? = nil
    ) {
        self.token = token
        self.initialIdentity = identity
        self._pickedIdentity = State(initialValue: identity)
        self._fetchedBalance = State(initialValue: initialBalance)
        // Seed the identity marker only when the parent gave us an
        // `initialBalance` to seed from — otherwise the first refresh
        // has nothing worth preserving and should clear normally.
        self._lastFetchedBalanceIdentityId = State(
            initialValue: initialBalance != nil ? identity?.identityId : nil
        )
        // Filter to wallet-owned identities on the same network as
        // this token's parent contract; falls back to "any
        // wallet-owned" if the contract isn't loaded.
        //
        // Routes through the SDK-side
        // `PersistentIdentity.walletOwnedIdentitiesPredicate(network:)`
        // helper rather than a hand-rolled `#Predicate` block. The
        // bespoke predicate that lived here referenced a captured
        // local `networkRaw: Int` whose name shadowed the model's
        // `identity.networkRaw` property, and SwiftData's predicate
        // translator chokes on the resulting ambiguity mid-fetch —
        // surfaces as a `_swift_runtime_on_report` / `_assertionFailure`
        // crash from `ModelContext.fetch` (the `@Query` getter is the
        // visible frame). The helper captures the raw Int by a unique
        // name so the translator stays unambiguous.
        let resolvedNetwork: Network? = token.dataContract
            .flatMap { Network(rawValue: $0.networkRaw) }
        if let resolvedNetwork {
            self._localIdentities = Query(
                filter: PersistentIdentity.walletOwnedIdentitiesPredicate(network: resolvedNetwork),
                sort: [SortDescriptor(\.identityIndex), SortDescriptor(\.alias)]
            )
        } else {
            self._localIdentities = Query(
                filter: PersistentIdentity.walletOwnedIdentitiesPredicate,
                sort: [SortDescriptor(\.identityIndex), SortDescriptor(\.alias)]
            )
        }
    }

    private var resolvedIdentity: PersistentIdentity? {
        pickedIdentity ?? localIdentities.first
    }

    private struct StoredBalance: Equatable {
        let identityId: Data
        /// `nil` when no balance is stored.
        let amount: UInt64?
    }

    /// The acting identity's stored balance of this token.
    private var storedBalance: StoredBalance? {
        guard let identityId = resolvedIdentity?.identityId,
              let sdk = appState.sdk,
              let tokenId = IdentityTokenWatch.canonicalTokenId(
                of: token, calculateTokenId: sdk.calculateTokenId(contractId:position:))
        else { return nil }
        let row = tokenBalanceRows.first {
            $0.identityId == identityId && $0.tokenId == tokenId
        }
        return StoredBalance(identityId: identityId, amount: row?.unsignedBalance)
    }

    var body: some View {
        List {
            // Identity selector — only when the caller didn't pin
            // one. Mirrors the GroupDetailView "live @Query, render
            // as a Picker" pattern so the list updates if a new
            // identity is loaded while this view is on screen.
            if initialIdentity == nil {
                Section("Acting as") {
                    if localIdentities.isEmpty {
                        Text("No local identities on this network")
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    } else {
                        Picker("Identity", selection: identityPickerBinding) {
                            ForEach(localIdentities, id: \.identityId) { identity in
                                Text(identity.displayName)
                                    .tag(Optional(identity.identityId))
                            }
                        }
                    }
                }
            } else if let identity = pickedIdentity {
                Section("Acting as") {
                    HStack {
                        Text(identity.displayName)
                            .font(.subheadline)
                        Spacer()
                        Text(short(identity.identityIdBase58))
                            .font(.caption.monospaced())
                            .foregroundColor(.secondary)
                    }
                }
            }

            // Status banner (paused / read-only signal)
            if token.isPaused {
                Section {
                    HStack {
                        Image(systemName: "pause.circle.fill")
                            .foregroundColor(.orange)
                        Text("This token is currently paused. Most actions are unavailable.")
                            .font(.subheadline)
                    }
                }
            }

            // Pending group-action proposals — only surface when the
            // token's rules reference at least one group, so tokens
            // with no group governance don't render an empty section.
            if let identity = resolvedIdentity, hasGroupCapableRule {
                Section {
                    NavigationLink {
                        PendingGroupActionsView(token: token, identity: identity)
                    } label: {
                        HStack(spacing: 12) {
                            Image(systemName: "person.3.sequence")
                                .font(.title3)
                                .frame(width: 28)
                                .foregroundColor(.accentColor)
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Pending Group Actions")
                                    .font(.body)
                                Text("Review and co-sign open proposals")
                                    .font(.caption)
                                    .foregroundColor(.secondary)
                            }
                        }
                        .padding(.vertical, 4)
                    }
                }
            }

            // Recorded events. A public read, so it needs no identity.
            Section {
                NavigationLink {
                    TokenHistoryView(token: token, identity: resolvedIdentity)
                } label: {
                    HStack(spacing: 12) {
                        Image(systemName: "clock.arrow.circlepath")
                            .font(.title3)
                            .frame(width: 28)
                            .foregroundColor(.accentColor)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("History")
                                .font(.body)
                            Text("Page through this token's recorded events")
                                .font(.caption)
                                .foregroundColor(.secondary)
                        }
                    }
                    .padding(.vertical, 4)
                }
                .accessibilityIdentifier("tokenActions.history")
            }

            // Action rows
            if let identity = resolvedIdentity {
                Section("Actions") {
                    ForEach(visibleActions(for: identity)) { row in
                        actionRow(row)
                    }
                }
            } else {
                Section("Actions") {
                    Text("Pick an identity to see available actions")
                        .font(.subheadline)
                        .foregroundColor(.secondary)
                }
            }
        }
        .navigationTitle("Token Actions")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            if pickedIdentity == nil {
                pickedIdentity = localIdentities.first
            }
        }
        // Refresh the balance for whichever identity is resolved.
        // `.task(id:)` re-runs when the user switches identity via the
        // picker, so the value forwarded into Transfer/Burn always
        // matches the current selection.
        .task(id: resolvedIdentity?.identityId) {
            await refreshTokenBalance()
        }
        // A balance the token sync stores while this screen is open replaces
        // the fetched one. Another identity's is not a change: the task above
        // reads it.
        .onChange(of: storedBalance) { old, new in
            guard let new, new.identityId == old?.identityId else { return }
            fetchedBalance = new.amount ?? 0
        }
        // Refresh the on-chain pause flag every time this screen
        // appears. `PersistentToken.isPaused` is otherwise only
        // populated from `startAsPaused` at initial contract parse and
        // by the in-app pause/resume action success branches — it
        // doesn't reflect a token paused in another session, on
        // another device, or before this fix shipped. The
        // Resume/Pause row gates depend on it, so without this fetch
        // the user can land on this screen and see "Token is not
        // paused" when the chain knows otherwise.
        .task {
            await refreshTokenStatus()
        }
    }

    private func refreshTokenBalance() async {
        balanceFetchGeneration &+= 1
        let gen = balanceFetchGeneration

        let currentIdentityId = resolvedIdentity?.identityId

        // Only drop the seeded/previous balance when the active
        // identity actually changed. The previous unconditional
        // clear wiped the parent-supplied `initialBalance` before
        // the async fetch returned and lost it permanently on a
        // failed fetch. The `balanceFetchGeneration` counter below
        // still guards the A→B→A overwrite race that motivated the
        // original clear.
        if currentIdentityId != lastFetchedBalanceIdentityId {
            await MainActor.run { self.fetchedBalance = nil }
        }

        guard let identity = resolvedIdentity, let sdk = appState.sdk else {
            return
        }

        // `PersistentToken.id` is a SwiftData uniqueness key
        // (`contractId + position.bigEndian`) — *not* the on-chain
        // canonical token id. The SDK's balance lookup is keyed by
        // the canonical id, so derive it via `calculateTokenId` here
        // (same shape `IdentityDetailView` uses).
        guard let position = UInt16(exactly: token.position) else { return }
        let contractIdString = token.contractId.toBase58String()
        do {
            let canonicalTokenId = try sdk.calculateTokenId(
                contractId: contractIdString,
                position: position
            )
            let balances = try await sdk.getIdentityTokenBalances(
                identityId: identity.identityIdBase58,
                tokenIds: [canonicalTokenId]
            )
            await MainActor.run {
                // Generation guards against A → B → A: an older
                // A-fetch resolving after a fresher one would
                // otherwise pass an identity-equality check and
                // overwrite the newer value with stale data.
                guard self.balanceFetchGeneration == gen else { return }
                // Default missing entries to 0 — the SDK omits tokens
                // the identity has never held.
                self.fetchedBalance = balances[canonicalTokenId] ?? 0
                // Stamp the marker so the next refresh on the same
                // identity skips the clear-on-entry branch.
                self.lastFetchedBalanceIdentityId = currentIdentityId
            }
        } catch {
            // Was previously a silent `catch { }`. Surface as a dev
            // breadcrumb so failed fetches are at least observable
            // from the console; per-action views still fall back to
            // the persisted row when `fetchedBalance` stays nil.
            print("⚠️ refreshTokenBalance failed for \(identity.identityIdBase58): \(error)")
        }
    }

    /// Pull the token's pause flag from chain and reconcile it onto
    /// the local `PersistentToken`. The action-row gates in this view
    /// (Pause / Resume) read `token.isPaused` directly, so a stale
    /// flag locks the user out of a legitimate next step. Cheap one-
    /// shot query — `getTokenStatuses` returns just `{ paused: Bool }`
    /// per token id — and idempotent (only writes when the value
    /// actually changed). Failures fall back to the existing local
    /// flag rather than wiping it.
    private func refreshTokenStatus() async {
        tokenStatusGeneration &+= 1
        let gen = tokenStatusGeneration
        guard let sdk = appState.sdk else { return }
        guard let position = UInt16(exactly: token.position) else { return }
        let contractIdString = token.contractId.toBase58String()
        do {
            let canonicalTokenId = try sdk.calculateTokenId(
                contractId: contractIdString,
                position: position
            )
            let statuses = try await sdk.getTokenStatuses(tokenIds: [canonicalTokenId])
            // Shape: `{ "<base58_token_id>": { "paused": Bool } }`.
            // rs-drive writes a `TokenStatus` row at token creation
            // (including for `start_as_paused = true`), so a missing
            // or shape-mismatched entry is *not* "this token is
            // unpaused" — it's a transient parse edge, an FFI shape
            // change, or a partial response. Treat that the same way
            // the surrounding `catch` treats a transport error:
            // preserve the existing local flag rather than silently
            // relaxing the Pause / Resume gate.
            guard let entry = statuses[canonicalTokenId] as? [String: Any],
                  let chainPaused = entry["paused"] as? Bool else {
                print("⚠️ refreshTokenStatus: missing/malformed status entry for \(canonicalTokenId) — preserving local isPaused=\(token.isPaused)")
                return
            }
            await MainActor.run {
                // Late-arriving status responses are dropped if a fresher
                // refresh has already started — same shape as the balance
                // path's generation guard.
                guard self.tokenStatusGeneration == gen else { return }
                guard token.isPaused != chainPaused else { return }
                token.isPaused = chainPaused
                do {
                    try modelContext.save()
                } catch {
                    print("⚠️ refreshTokenStatus: failed to persist isPaused flip for \(contractIdString):\(token.position): \(error)")
                }
            }
        } catch {
            print("⚠️ refreshTokenStatus failed for token at \(contractIdString):\(token.position): \(error)")
        }
    }

    private var identityPickerBinding: Binding<Data?> {
        Binding(
            get: { pickedIdentity?.identityId },
            set: { newId in
                guard let newId = newId else {
                    pickedIdentity = nil
                    return
                }
                pickedIdentity = localIdentities.first(where: { $0.identityId == newId })
            }
        )
    }

    private func visibleActions(for identity: PersistentIdentity) -> [ResolvedTokenAction] {
        TokenActionResolver.resolve(token: token, identity: identity)
            .filter { !$0.permission.isHidden }
    }

    /// Whether any of this token's rules name a group as the
    /// authorized taker. Drives the "Pending Group Actions" section's
    /// visibility — there's nothing to surface for tokens with
    /// no group governance configured.
    private var hasGroupCapableRule: Bool {
        !TokenGroupRuleResolver.relevantGroupPositions(for: token).isEmpty
    }

    @ViewBuilder
    private func actionRow(_ row: ResolvedTokenAction) -> some View {
        // Allowed rows navigate to the per-action form. Wave 1 wires
        // `.transfer` and `.burn`; the rest still fall through to the
        // placeholder until their waves land. The router lives in
        // `actionDestination` so future waves replace one case at a
        // time without churning this row builder.
        if row.permission.isAllowed, let identity = resolvedIdentity {
            NavigationLink(destination: actionDestination(row, identity: identity)) {
                actionRowContent(row)
            }
        } else if row.permission.isAllowed {
            // Should not happen — `actionRow` is only called when
            // `resolvedIdentity` is non-nil because that's what gates
            // the Actions section in `body`. Render the placeholder
            // defensively so the type checker stays happy.
            NavigationLink(destination: TokenActionPlaceholderView(kind: row.kind, status: .comingSoon)) {
                actionRowContent(row)
            }
        } else {
            actionRowContent(row)
                .opacity(0.55)
        }
    }

    @ViewBuilder
    private func actionDestination(
        _ row: ResolvedTokenAction,
        identity: PersistentIdentity
    ) -> some View {
        // `fetchedBalance` is refreshed by `.task(id: resolvedIdentity)`
        // so it's always for the identity the action will run as.
        switch row.kind {
        case .transfer:
            TokenTransferActionView(
                token: token,
                identity: identity,
                initialBalance: fetchedBalance
            )
        case .shield:
            TokenShieldActionView(
                token: token,
                identity: identity,
                initialBalance: fetchedBalance
            )
        case .burn:
            TokenBurnActionView(
                token: token,
                identity: identity,
                initialBalance: fetchedBalance
            )
        case .mint:
            TokenMintActionView(token: token, identity: identity)
        case .claim:
            TokenClaimActionView(token: token, identity: identity)
        case .freeze:
            TokenFreezeActionView(token: token, identity: identity)
        case .unfreeze:
            TokenUnfreezeActionView(token: token, identity: identity)
        case .destroyFrozenFunds:
            TokenDestroyFrozenFundsActionView(token: token, identity: identity)
        case .pause:
            TokenPauseActionView(token: token, identity: identity)
        case .resume:
            TokenResumeActionView(token: token, identity: identity)
        case .directPurchase:
            TokenPurchaseActionView(token: token, identity: identity)
        case .setDirectPurchasePrice:
            TokenSetPriceActionView(token: token, identity: identity)
        case .updateMaxSupply:
            TokenUpdateMaxSupplyActionView(token: token, identity: identity)
        case .updateTradeMode:
            TokenUpdateTradeModeActionView(token: token, identity: identity)
        case .updateNewTokensDestination:
            TokenUpdateNewTokensDestinationActionView(token: token, identity: identity)
        case .updateMintingDestinationChoice:
            TokenUpdateMintingDestinationChoiceActionView(token: token, identity: identity)
        case .updateMainControlGroup:
            TokenUpdateMainControlGroupActionView(token: token, identity: identity)
        case .updatePermissions:
            TokenUpdateActionTakersActionView(token: token, identity: identity)
        case .setConventions:
            TokenUpdateConventionsActionView(token: token, identity: identity)
        case .changeDistribution:
            // No editor: Platform refuses a change of the perpetual
            // distribution as an unsupported feature, and there is no
            // configuration item for the pre-programmed one.
            TokenActionPlaceholderView(kind: row.kind, status: .deferredToFutureRelease)
        }
    }

    @ViewBuilder
    private func actionRowContent(_ row: ResolvedTokenAction) -> some View {
        HStack(spacing: 12) {
            Image(systemName: row.kind.icon)
                .font(.title3)
                .frame(width: 28)
                .foregroundColor(row.permission.isAllowed ? .accentColor : .secondary)

            VStack(alignment: .leading, spacing: 2) {
                Text(row.kind.title)
                    .font(.body)
                    .foregroundColor(row.permission.isAllowed ? .primary : .secondary)

                if let reason = row.permission.deniedReason {
                    Text(reason)
                        .font(.caption)
                        .foregroundColor(.secondary)
                } else {
                    Text(row.kind.subtitle)
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }

            Spacer()

            // Allowed rows are wrapped in a `NavigationLink` (see
            // `actionRow`) which already draws its own trailing
            // chevron; drawing one here too produced the doubled
            // `> >` users were seeing. Only render the lock for
            // denied rows; the system chevron handles the rest.
            if !row.permission.isAllowed {
                Image(systemName: "lock.fill")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
        .padding(.vertical, 4)
    }

    private func short(_ s: String) -> String {
        guard s.count > 12 else { return s }
        return "\(s.prefix(6))..\(s.suffix(4))"
    }
}

// MARK: - Placeholder Destination

/// Distinguishes "this action's wiring is in flight" from "this
/// action has been intentionally pushed to a later release." The
/// router picks the right status per `TokenActionKind` so the user
/// gets a truthful signal rather than a generic "coming soon."
enum TokenActionPlaceholderStatus {
    case comingSoon
    case deferredToFutureRelease

    var message: String {
        switch self {
        case .comingSoon:
            return "Action coming soon"
        case .deferredToFutureRelease:
            return "This action is deferred to a future release"
        }
    }
}

/// Stub destination for tappable rows. The actual mint/burn/transfer
/// flows live behind their own state-transition entry points; this
/// view intentionally just confirms which action was selected so the
/// navigation wiring can be tested without dragging in the full
/// transition pipeline.
private struct TokenActionPlaceholderView: View {
    let kind: TokenActionKind
    let status: TokenActionPlaceholderStatus

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: kind.icon)
                .font(.system(size: 56))
                .foregroundColor(.accentColor)
            Text(kind.title)
                .font(.title2)
                .fontWeight(.semibold)
            Text(status.message)
                .font(.subheadline)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.center)
        }
        .padding()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .navigationTitle(kind.title)
        .navigationBarTitleDisplayMode(.inline)
    }
}
