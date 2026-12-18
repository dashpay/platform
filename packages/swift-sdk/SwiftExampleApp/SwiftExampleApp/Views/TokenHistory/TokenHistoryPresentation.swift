import Foundation
import SwiftDashSDK

/// One token history read the screen can ask the wallet for: each case is
/// one call of `ManagedPlatformWallet`.
enum TokenHistoryQuery: Hashable, Sendable {
    case byDate(kind: TokenHistoryKind)
    case byIdentity(kind: TokenHistoryKind, role: TokenHistoryRole, identityId: Data)
    case emergencyAction(TokenHistoryEmergencyAction)
    case configUpdate(changeItemType: UInt8)
}

/// A read and its page size. A change of either starts the list over.
struct TokenHistoryRequest: Hashable, Sendable {
    let query: TokenHistoryQuery
    let limit: UInt32
}

/// How the screen lists events.
enum TokenHistoryListing: String, CaseIterable, Identifiable {
    case byDate
    case byIdentity

    var id: String { rawValue }

    var title: String {
        switch self {
        case .byDate: return "By date"
        case .byIdentity: return "By identity"
        }
    }
}

/// Which reads the Rust wallet says each kind has. The app keeps no table of
/// its own: every answer here is `TokenHistoryKind.isIndexedByDate()` or
/// `isIndexed(byIdentityAs:)`.
struct TokenHistoryKindSupport: Equatable {
    var byDate: Set<TokenHistoryKind>
    var byActor: Set<TokenHistoryKind>
    var bySubject: Set<TokenHistoryKind>

    /// Ask the wallet about every kind. A kind whose question fails is
    /// offered anyway, so the read's own refusal is what the user sees.
    static func load() -> TokenHistoryKindSupport {
        var support = TokenHistoryKindSupport(byDate: [], byActor: [], bySubject: [])
        for kind in TokenHistoryKind.allCases {
            if (try? kind.isIndexedByDate()) ?? true { support.byDate.insert(kind) }
            if (try? kind.isIndexed(byIdentityAs: .actor)) ?? true { support.byActor.insert(kind) }
            if (try? kind.isIndexed(byIdentityAs: .subject)) ?? true { support.bySubject.insert(kind) }
        }
        return support
    }
}

/// One labelled value of a history row.
struct TokenHistoryField: Equatable {
    let label: String
    let value: String
    var monospaced = false
}

/// What the form's inputs amount to: a read, or what is still missing.
enum TokenHistoryDraft: Equatable {
    case ready(TokenHistoryRequest)
    case needsInput(String)
}

/// The token history screen's wording and the mapping of its inputs to a
/// read. It shows what the wallet returned: no sorting, filtering or merging.
enum TokenHistoryUI {
    static let pageSizes: [UInt32] = [1, 5, 25, 100]
    static let defaultPageSize: UInt32 = 25

    // MARK: Kinds

    static func kindName(_ kind: TokenHistoryKind) -> String {
        switch kind {
        case .mint: return "Mint"
        case .burn: return "Burn"
        case .transfer: return "Transfer"
        case .claim: return "Claim"
        case .directPricing: return "Direct pricing"
        case .directPurchase: return "Direct purchase"
        case .freeze: return "Freeze"
        case .unfreeze: return "Unfreeze"
        case .destroyFrozenFunds: return "Destroy frozen funds"
        case .emergencyAction: return "Emergency action"
        case .configUpdate: return "Config update"
        }
    }

    static func roleName(_ role: TokenHistoryRole) -> String {
        switch role {
        case .actor: return "Actor"
        case .subject: return "Subject"
        }
    }

    static func actionName(_ action: TokenHistoryEmergencyAction) -> String {
        switch action {
        case .pause: return "Pause"
        case .resume: return "Resume"
        }
    }

    /// The kinds the kind picker offers. By date: the kinds the wallet reads
    /// by date, and the two that have a call of their own (emergency actions
    /// and config updates). By identity: the kinds the wallet reads by an
    /// identity in `role`. Without `support` every kind is offered.
    static func offeredKinds(
        listing: TokenHistoryListing,
        role: TokenHistoryRole,
        support: TokenHistoryKindSupport?
    ) -> [TokenHistoryKind] {
        guard let support else { return TokenHistoryKind.allCases }
        switch listing {
        case .byDate:
            return TokenHistoryKind.allCases.filter {
                support.byDate.contains($0) || $0 == .emergencyAction || $0 == .configUpdate
            }
        case .byIdentity:
            let set = role == .actor ? support.byActor : support.bySubject
            return TokenHistoryKind.allCases.filter { set.contains($0) }
        }
    }

    // MARK: Inputs

    /// The read the form's inputs ask for. Only what cannot be handed to the
    /// wallet at all is caught here (text that is not base58, or not a
    /// number); every other refusal is the wallet's.
    static func draft(
        listing: TokenHistoryListing,
        kind: TokenHistoryKind,
        role: TokenHistoryRole,
        identityText: String,
        action: TokenHistoryEmergencyAction,
        changeItemTypeText: String,
        limit: UInt32
    ) -> TokenHistoryDraft {
        switch listing {
        case .byIdentity:
            let trimmed = identityText.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                return .needsInput("Enter an identity ID and tap Load.")
            }
            guard let identityId = Data.identifier(fromBase58: trimmed) else {
                return .needsInput("The identity ID is not base58 text.")
            }
            return .ready(TokenHistoryRequest(
                query: .byIdentity(kind: kind, role: role, identityId: identityId),
                limit: limit
            ))
        case .byDate:
            switch kind {
            case .emergencyAction:
                return .ready(TokenHistoryRequest(query: .emergencyAction(action), limit: limit))
            case .configUpdate:
                let trimmed = changeItemTypeText.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !trimmed.isEmpty else {
                    return .needsInput("Enter a change item type number and tap Load.")
                }
                guard let number = UInt8(trimmed) else {
                    return .needsInput("The change item type is a number from 0 to 255.")
                }
                return .ready(TokenHistoryRequest(
                    query: .configUpdate(changeItemType: number),
                    limit: limit
                ))
            default:
                return .ready(TokenHistoryRequest(query: .byDate(kind: kind), limit: limit))
            }
        }
    }

    // MARK: Empty state

    static func emptyText(_ kind: TokenHistoryKind) -> String {
        "No \(kindName(kind).lowercased()) events returned."
    }

    /// The token's own history-keeping flag for `kind`, as its contract was
    /// stored; `nil` for a kind the token configuration has no flag for.
    static func keepsHistoryFlag(_ kind: TokenHistoryKind, token: PersistentToken) -> Bool? {
        switch kind {
        case .mint: return token.keepsMintingHistory
        case .burn: return token.keepsBurningHistory
        case .transfer: return token.keepsTransferHistory
        case .freeze, .unfreeze: return token.keepsFreezingHistory
        case .directPricing: return token.keepsDirectPricingHistory
        case .directPurchase: return token.keepsDirectPurchaseHistory
        case .claim, .destroyFrozenFunds, .emergencyAction, .configUpdate: return nil
        }
    }

    /// The line under an empty list when the token's stored configuration
    /// says it keeps no history of `kind`; `nil` otherwise.
    static func notKeptText(_ kind: TokenHistoryKind, token: PersistentToken) -> String? {
        guard keepsHistoryFlag(kind, token: token) == false else { return nil }
        return "This token's configuration does not keep \(kindName(kind).lowercased()) history."
    }

    // MARK: Rows

    static func rowIdentifier(_ entry: TokenHistoryEntry) -> String {
        "tokenHistory.row.\(entry.documentId.toBase58String().prefix(8))"
    }

    /// The row's first line: the kind, and the token amount when the event
    /// has one.
    static func headline(_ entry: TokenHistoryEntry, decimals: Int, locale: Locale? = nil) -> String {
        let name = kindName(entry.event.kind)
        guard let amount = amount(of: entry.event) else { return name }
        return "\(name) \(formatTokenAmount(amount, decimals: decimals, locale: locale))"
    }

    static func amount(of event: TokenHistoryEvent) -> UInt64? {
        switch event {
        case .mint(let amount, _, _),
             .burn(let amount, _, _),
             .transfer(let amount, _, _, _, _),
             .claim(let amount, _, _, _, _),
             .directPurchase(let amount, _),
             .destroyFrozenFunds(_, let amount, _):
            return amount
        case .directPricing, .freeze, .unfreeze, .emergencyAction, .configUpdate:
            return nil
        }
    }

    /// Every value of `entry`, in the order shown: the event's own fields,
    /// then who caused it and where it was recorded.
    static func fields(
        for entry: TokenHistoryEntry,
        decimals: Int,
        locale: Locale? = nil,
        formatDate: (UInt64) -> String = { moderationDate(ms: $0) }
    ) -> [TokenHistoryField] {
        var fields = eventFields(entry.event, decimals: decimals, locale: locale)
        fields.append(id("Actor", entry.actorId))
        fields.append(TokenHistoryField(label: "Time", value: formatDate(entry.createdAtMs)))
        fields.append(TokenHistoryField(label: "Block", value: "\(entry.blockHeight)"))
        return fields
    }

    private static func eventFields(
        _ event: TokenHistoryEvent,
        decimals: Int,
        locale: Locale?
    ) -> [TokenHistoryField] {
        var fields: [TokenHistoryField] = []
        switch event {
        case .mint(_, let recipientId, let note):
            fields.append(id("Recipient", recipientId))
            appendNote(note, to: &fields)
        case .burn(_, let burnFromId, let note):
            fields.append(id("Burned from", burnFromId))
            appendNote(note, to: &fields)
        case .transfer(_, let recipientId, let publicNote, let shared, let personal):
            fields.append(id("Recipient", recipientId))
            appendNote(publicNote, label: "Public note", to: &fields)
            if let shared {
                fields.append(TokenHistoryField(
                    label: "Shared encrypted note",
                    value: "\(shared.data.count) bytes, sender key \(shared.senderKeyIndex), "
                        + "recipient key \(shared.recipientKeyIndex)"
                ))
            }
            if let personal {
                fields.append(TokenHistoryField(
                    label: "Personal encrypted note",
                    value: "\(personal.data.count) bytes, root key \(personal.rootEncryptionKeyIndex), "
                        + "derivation key \(personal.derivationEncryptionKeyIndex)"
                ))
            }
        case .claim(_, let recipientId, let distribution, let recipientKind, let note):
            fields.append(id("Recipient", recipientId))
            fields.append(TokenHistoryField(label: "Distribution", value: distributionName(distribution)))
            fields.append(TokenHistoryField(label: "Recipient kind", value: recipientKindName(recipientKind)))
            appendNote(note, to: &fields)
        case .directPricing(let schedule, let note):
            switch schedule {
            case .none:
                fields.append(TokenHistoryField(label: "Price", value: "Direct purchase off"))
            case .singlePrice(let price):
                fields.append(TokenHistoryField(label: "Price", value: "\(price) credits per base unit"))
            case .setPrices(let tiers):
                for tier in tiers {
                    let from = formatTokenAmount(tier.minimumAmount, decimals: decimals, locale: locale)
                    fields.append(TokenHistoryField(
                        label: "Price from \(from)",
                        value: "\(tier.pricePerToken) credits per base unit"
                    ))
                }
            }
            appendNote(note, to: &fields)
        case .directPurchase(_, let totalCost):
            fields.append(TokenHistoryField(label: "Total cost", value: "\(totalCost) credits"))
        case .freeze(let frozenIdentityId, let note), .unfreeze(let frozenIdentityId, let note):
            fields.append(id("Frozen identity", frozenIdentityId))
            appendNote(note, to: &fields)
        case .destroyFrozenFunds(let frozenIdentityId, _, let note):
            fields.append(id("Frozen identity", frozenIdentityId))
            appendNote(note, to: &fields)
        case .emergencyAction(let action, let note):
            fields.append(TokenHistoryField(label: "Action", value: actionName(action)))
            appendNote(note, to: &fields)
        case .configUpdate(let changeItemType, let description, let note):
            fields.append(TokenHistoryField(label: "Change", value: description))
            fields.append(TokenHistoryField(label: "Change item type", value: "\(changeItemType)"))
            appendNote(note, to: &fields)
        }
        return fields
    }

    private static func id(_ label: String, _ value: Data) -> TokenHistoryField {
        TokenHistoryField(label: label, value: value.toBase58String(), monospaced: true)
    }

    private static func appendNote(
        _ note: String?,
        label: String = "Note",
        to fields: inout [TokenHistoryField]
    ) {
        guard let note else { return }
        fields.append(TokenHistoryField(label: label, value: note))
    }

    private static func distributionName(_ distribution: TokenHistoryClaimDistribution) -> String {
        switch distribution {
        case .preProgrammed: return "Pre-programmed"
        case .perpetual: return "Perpetual"
        case .oncePerIdentity: return "Once per identity"
        }
    }

    private static func recipientKindName(_ kind: TokenHistoryClaimRecipientKind) -> String {
        switch kind {
        case .identity: return "Identity"
        case .contractOwner: return "Contract owner"
        case .evonode: return "Evonode"
        }
    }

    // MARK: Paging

    /// A wallet page as the paged loader takes it: its entries as received
    /// and the wallet's cursor for the next page.
    static func loaderPage(_ page: TokenHistoryPage) -> ModerationPage<TokenHistoryEntry, Data> {
        ModerationPage(items: page.entries, nextCursor: page.nextStartAfter)
    }
}
