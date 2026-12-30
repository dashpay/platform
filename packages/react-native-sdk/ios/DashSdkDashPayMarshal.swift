import CoreFoundation
import Foundation

/// The DashPay area's conversions between the module's plain values and the
/// Swift SDK's types, for `DashSdkDashPayImpl`. Argument readers refuse a
/// value that does not convert with a `bridge` error naming the field, never
/// its value; result builders copy every field unchanged, except that a Core
/// txid the SDK holds in wire order is written in display order.
enum DashSdkDashPayMarshal {
    // MARK: - Arguments

    /// The value of `key` in the object argument `object`, `nil` when absent
    /// (`nil` or `NSNull`). `DashSdkObject` reads the other field types; it
    /// has no reader for an optional object or a boolean, which this area's
    /// arguments carry.
    static func rawField(_ object: Any?, _ key: String) -> Any? {
        DashSdkArguments.given((DashSdkArguments.given(object) as? NSDictionary)?[key])
    }

    /// A required boolean field of the object argument `object`.
    static func bool(_ object: Any?, _ key: String, _ name: String) throws -> Bool {
        guard let value = rawField(object, key) else {
            throw DashSdkBridgeError("\(name).\(key) is required")
        }
        // JavaScript's booleans arrive as the `NSNumber` subclass that wraps
        // `CFBoolean`; a number is refused.
        guard let number = value as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name).\(key) must be a boolean")
        }
        return number.boolValue
    }

    /// The profile fields of `ProfileUpdateArgs`. An address left out keeps
    /// `DashPayProfileUpdate`'s own default.
    static func profileUpdate(_ args: Any?, _ given: DashSdkObject) throws -> DashPayProfileUpdate {
        var update = DashPayProfileUpdate(
            displayName: try given.optionalString("displayName"),
            publicMessage: try given.optionalString("publicMessage"),
            avatarUrl: try given.optionalString("avatarUrl"),
            avatarBytes: try given.optionalBytes("avatarBytes"))
        if let core = try addressUpdate(args, given, "corePaymentAddress") {
            update.corePaymentAddress = core
        }
        if let platform = try addressUpdate(args, given, "platformPaymentAddress") {
            update.platformPaymentAddress = platform
        }
        if let shielded = try addressUpdate(args, given, "shieldedAddress") {
            update.shieldedAddress = shielded
        }
        return update
    }

    /// One `PaymentAddressUpdate` field, `nil` when absent.
    private static func addressUpdate(
        _ args: Any?, _ given: DashSdkObject, _ key: String
    ) throws -> DashPayPaymentAddressUpdate? {
        guard rawField(args, key) != nil else { return nil }
        let update = try given.object(key)
        switch try update.string("action") {
        case "keep":
            return .keep
        case "set":
            return .set(try DashSdkArguments.bytes(try update.string("bytes"), "\(update.name).bytes"))
        case "remove":
            return .remove
        default:
            throw DashSdkBridgeError("\(update.name).action must be 'keep', 'set' or 'remove'")
        }
    }

    /// The `keys` field of a claim's or reclaim's object argument `args`: the
    /// identities area's `IdentityKey` rows, read by its own reader
    /// (`DashSdkIdentitiesArguments.identityKeys`), so a row the identities
    /// calls return converts here exactly as it does there. Each row is
    /// converted field by field, in the order given, none added, dropped or
    /// reordered.
    static func claimKeys(_ args: Any?) throws -> [ManagedPlatformWallet.IdentityPubkey] {
        try DashSdkIdentitiesArguments.Object(args, "args").identityKeys("keys")
    }

    /// A Unix time in seconds the Swift SDK takes as `UInt32`, given as a
    /// decimal string.
    static func unixSeconds(_ given: DashSdkObject, _ key: String) throws -> UInt32 {
        guard let seconds = UInt32(exactly: try given.uint64(key)) else {
            throw DashSdkBridgeError("\(given.name).\(key) must fit in 32 bits for the Swift SDK")
        }
        return seconds
    }

    /// `ContactRequestIntent`: which request of the older types the user asked for.
    static func contactRequestIntent(_ intent: String, _ name: String) throws -> ContactRequestIntent {
        switch intent {
        case "first": return .first
        case "again": return .again
        default: throw DashSdkBridgeError("\(name) must be 'first' or 'again'")
        }
    }

    /// `ShieldedAddressChoice` of an older request or reply; nil keeps the SDK's default.
    static func shieldedAddressChoice(_ choice: String?, _ name: String) throws -> ShieldedAddressChoice {
        switch choice {
        case nil, "give": return .give
        case "leaveOut": return .leaveOut
        default: throw DashSdkBridgeError("\(name) must be 'give' or 'leaveOut'")
        }
    }

    /// `KeyExchangeRequestIntent`: which request the user asked for.
    static func keyExchangeRequestIntent(_ intent: String, _ name: String) throws -> KeyExchangeRequestIntent {
        switch intent {
        case "first": return .first
        case "rotation": return .rotation
        default: throw DashSdkBridgeError("\(name) must be 'first' or 'rotation'")
        }
    }

    // MARK: - Results

    /// `ContactRequestRoute`: Rust's answer, by name.
    static func contactRequestRoute(_ route: ContactRequestRoute) -> String {
        switch route {
        case .classical: return "classical"
        case .keyExchange: return "keyExchange"
        case .keyExchangeKeysMissing: return "keyExchangeKeysMissing"
        case .classicalKeysMissing: return "classicalKeysMissing"
        }
    }

    /// `ContactRequestOutcome`, by name.
    static func contactRequestOutcome(_ outcome: ContactRequestOutcome) -> String {
        switch outcome {
        case .sent: return "sent"
        case .alreadySent: return "alreadySent"
        }
    }

    /// `ContactRequestResult` of a send. The request itself is the pair of ids the
    /// caller passed.
    static func contactRequestResult(_ outcome: ContactRequestOutcome) -> [String: Any] {
        [
            "outcome": contactRequestOutcome(outcome),
            "missingShieldedAddress": missingShieldedAddress(outcome.missingShieldedAddress),
        ]
    }

    /// `AcceptedContactRequest`. The contact itself is the pair of ids the caller
    /// passed.
    static func acceptedContactRequest(_ accepted: AcceptedContactRequest) -> [String: Any] {
        ["missingShieldedAddress": missingShieldedAddress(accepted.missingShieldedAddress)]
    }

    /// `MissingShieldedAddress`, or null. Rust says which reasons are expected.
    static func missingShieldedAddress(_ missing: MissingShieldedAddress?) -> Any {
        DashSdkMarshal.orNull(missing.map {
            ["reason": missingShieldedAddressReason($0.reason), "isExpected": $0.isExpected] as [String: Any]
        })
    }

    static func missingShieldedAddressReason(_ reason: MissingShieldedAddress.Reason) -> String {
        switch reason {
        case .networkDoesNotCarryIt: return "networkDoesNotCarryIt"
        case .builtWithoutShielded: return "builtWithoutShielded"
        case .shieldedNotSetUp: return "shieldedNotSetUp"
        case .identityNotProved: return "identityNotProved"
        case .identityChanged: return "identityChanged"
        case .noShieldedAccount: return "noShieldedAccount"
        case .notWanted: return "notWanted"
        }
    }

    /// `KeyExchangeRequestOutcome`. The request itself is the pair of ids the
    /// caller passed.
    static func keyExchangeRequestOutcome(_ outcome: KeyExchangeRequestOutcome) -> String {
        switch outcome {
        case .sent: return "sent"
        case .alreadySent: return "alreadySent"
        }
    }

    /// `KeyExchangeRequestFromCode`. That the request cannot be asked for its proof
    /// changes nothing about the send, which is over.
    static func keyExchangeRequestFromCode(_ outcome: KeyExchangeRequestOutcome) -> [String: Any] {
        [
            "outcome": keyExchangeRequestOutcome(outcome),
            "hasContactCodeProof": DashSdkMarshal.orNull(try? outcome.request.hasContactCodeProof()),
        ]
    }

    /// `ShownContactCode`. Its text has a key in it: it goes to the caller alone.
    static func shownContactCode(_ shown: ShownContactCode) -> [String: Any] {
        [
            "code": shown.code,
            "kind": contactCodeKind(shown.kind),
            "validUntil": NSNumber(value: shown.validUntil.timeIntervalSince1970),
            "recorded": shown.recorded,
        ]
    }

    static func contactCodeKind(_ kind: ContactCodeKind) -> String {
        switch kind {
        case .olderRequest: return "olderRequest"
        case .keyExchangeRequest: return "keyExchangeRequest"
        }
    }

    /// `LatestContactRequests`: Rust's three answers, by name.
    static func latestContactRequests(_ latest: LatestContactRequests) -> [String: Any] {
        [
            "sent": latestContactRequest(latest.sent),
            "received": latestContactRequest(latest.received),
            "rotation": keyExchangeRotation(latest.rotation),
        ]
    }

    static func latestContactRequest(_ request: LatestContactRequest) -> String {
        switch request {
        case .none: return "none"
        case .olderType: return "olderType"
        case .throughKeyExchange: return "keyExchange"
        }
    }

    static func keyExchangeRotation(_ rotation: KeyExchangeRotationReadiness) -> String {
        switch rotation {
        case .possible: return "possible"
        case .nothingToFollow: return "nothingToFollow"
        case .earlierUnsettled: return "earlierUnsettled"
        case .referencesUsedUp: return "referencesUsedUp"
        case .notReadYet: return "notReadYet"
        }
    }

    static func paymentAddressSupport(_ support: DashPayPaymentAddressSupport) -> [String: Any] {
        ["core": support.core, "platform": support.platform, "shielded": support.shielded]
    }

    static func contactInfoOutcome(_ outcome: ManagedPlatformWallet.ContactInfoPublishOutcome) -> String {
        switch outcome {
        case .published: return "published"
        case .deferredUntilTwoContacts: return "deferredUntilTwoContacts"
        case .skippedWatchOnly: return "skippedWatchOnly"
        }
    }

    static func readiness(_ readiness: PrivateContactReadiness) -> [String: Any] {
        [
            "privatePaymentsRestored": readiness.privatePaymentsRestored,
            "privateStoreRead": readiness.privateStoreRead,
            "unresolvedPrivatePayment": readiness.unresolvedPrivatePayment,
            "privatePaymentsRestoreFailed": readiness.privatePaymentsRestoreFailed,
        ]
    }

    /// `KeyExchangeContactSyncReport`. The Swift SDK returns the requests the
    /// read newly tracked; `newRequestCount` is how many there are.
    static func keyExchangeSyncReport(_ result: KeyExchangeContactRequestsResult) -> [String: Any] {
        [
            "newRequestCount": NSNumber(value: result.requests.count),
            "entriesRead": DashSdkMarshal.decimal(result.entriesRead),
            "requestsOpened": DashSdkMarshal.decimal(result.requestsOpened),
            "requestsRejected": DashSdkMarshal.decimal(result.requestsRejected),
            "entriesNotYet": DashSdkMarshal.decimal(result.entriesNotYet),
            "entriesNotServed": DashSdkMarshal.decimal(result.entriesNotServed),
            "bucketsReadCount": NSNumber(value: result.bucketsReadCount),
            "identitiesWaitingCount": NSNumber(value: result.identitiesWaitingCount),
            "unpersistedIdentityCount": NSNumber(value: result.unpersistedIdentityCount),
            "identitiesReplacedCount": NSNumber(value: result.identitiesReplacedCount),
            "wrappingKeyUnavailable": result.wrappingKeyUnavailable,
            "disposition": keyExchangeReadDisposition(result.disposition),
        ]
    }

    /// `KeyExchangeReadDisposition`: Rust's answer, by name.
    static func keyExchangeReadDisposition(_ disposition: KeyExchangeReadDisposition) -> String {
        switch disposition {
        case .complete: return "complete"
        case .blocked: return "blocked"
        case .readAgain: return "readAgain"
        }
    }

    /// `ContactRequestSyncReport`. The Swift SDK also returns the requests that
    /// were not known before; the stored rows hold them.
    static func contactRequestSyncReport(_ result: PublicContactRequestsResult) -> [String: Any] {
        [
            "failedIdentityIds": DashSdkMarshal.hexList(result.failedIdentities),
            "degradedIdentityIds": DashSdkMarshal.hexList(result.degradedIdentities),
            "unpersistedIdentityIds": DashSdkMarshal.hexList(result.unpersistedIdentities),
            "identitiesAttempted": NSNumber(value: result.identitiesAttempted),
            "complete": result.isComplete,
            "reachedNone": result.reachedNone,
        ]
    }

    /// `DashPayPaymentSent`. The Swift SDK returns the txid in wire order;
    /// it is written in display order (`DashSdkMarshal.displayHex`), the
    /// order of the payments list's `txid` and of block explorers.
    static func paymentSent(txid: Data, feeDuffs: UInt64) -> [String: Any] {
        ["txid": DashSdkMarshal.displayHex(txid), "feeDuffs": DashSdkMarshal.decimal(feeDuffs)]
    }

    static func payment(_ payment: DashPayPayment) -> [String: Any] {
        [
            "counterpartyIdentityId": DashSdkMarshal.hex(payment.counterpartyId),
            "amountDuffs": DashSdkMarshal.decimal(payment.amountDuffs),
            "direction": Int(payment.direction.rawValue),
            "status": Int(payment.status.rawValue),
            "txid": payment.txid,
            "memo": DashSdkMarshal.orNull(payment.memo),
        ]
    }

    static func invitationPreview(_ preview: ManagedPlatformWallet.InvitationPreview) -> [String: Any] {
        [
            "structurallyValid": preview.structurallyValid,
            "isInstant": preview.isInstant,
            "hasInviter": preview.hasInviter,
            "inviterUsername": DashSdkMarshal.orNull(preview.inviterUsername),
            "amountDuffs": DashSdkMarshal.decimal(preview.amountDuffs),
            "expiryUnix": DashSdkMarshal.decimal(UInt64(preview.expiryUnix)),
            "inviterDisplayName": DashSdkMarshal.orNull(preview.inviterDisplayName),
            "inviterAvatarUrl": DashSdkMarshal.orNull(preview.inviterAvatarURL),
        ]
    }

    // MARK: - Stored rows

    /// A stored `Date` in milliseconds since the Unix epoch.
    static func milliseconds(_ date: Date) -> String {
        DashSdkMarshal.decimal(UInt64(max(0, (date.timeIntervalSince1970 * 1000).rounded(.down))))
    }

    static func contactRequest(_ row: PersistentDashpayContactRequest) -> [String: Any] {
        [
            "ownerIdentityId": DashSdkMarshal.hex(row.ownerIdentityId),
            "contactIdentityId": DashSdkMarshal.hex(row.contactIdentityId),
            "isOutgoing": row.isOutgoing,
            "senderKeyIndex": row.senderKeyIndex,
            "recipientKeyIndex": row.recipientKeyIndex,
            "accountReference": row.accountReference,
            "coreHeightCreatedAt": row.coreHeightCreatedAt,
            "createdAtMillis": DashSdkMarshal.decimal(row.createdAtMillis),
            "autoAcceptProof": DashSdkMarshal.orNull(row.autoAcceptProof.map(DashSdkMarshal.hex)),
            "paymentChannelBroken": row.paymentChannelBroken,
            "contactAlias": DashSdkMarshal.orNull(row.contactAlias),
            "contactNote": DashSdkMarshal.orNull(row.contactNote),
            "contactHidden": row.contactHidden,
            "contactAccountLabel": DashSdkMarshal.orNull(row.contactAccountLabel),
        ]
    }

    static func ignoredSender(_ row: PersistentDashpayIgnoredSender) -> [String: Any] {
        [
            "ownerIdentityId": DashSdkMarshal.hex(row.ownerIdentityId),
            "ignoredSenderId": DashSdkMarshal.hex(row.ignoredSenderId),
            "ignoredAtMs": milliseconds(row.ignoredAt),
        ]
    }

    static func storedPayment(_ row: PersistentDashpayPayment) -> [String: Any] {
        [
            "ownerIdentityId": DashSdkMarshal.hex(row.ownerIdentityId),
            "counterpartyIdentityId": DashSdkMarshal.hex(row.counterpartyIdentityId),
            "amountDuffs": DashSdkMarshal.decimal(row.amountDuffs),
            "direction": Int(row.directionRaw),
            "status": Int(row.statusRaw),
            "txid": row.txid,
            "memo": DashSdkMarshal.orNull(row.memo),
            "createdAtMs": milliseconds(row.createdAt),
        ]
    }

    /// `StoredInvitation`. The stored numbers are Rust's: `UInt32` seconds
    /// and a `UInt64` amount the model keeps in signed types, written back
    /// unsigned. The row's 36-byte `rawOutPoint` (txid in wire order, vout
    /// little-endian) is written as the two values the reclaim calls take:
    /// the txid in display order and the vout (`DashSdkMarshal.outPoint`).
    static func invitation(_ row: PersistentInvitation) throws -> [String: Any] {
        let outPoint = try DashSdkMarshal.outPoint(row.rawOutPoint, "rawOutPoint")
        return [
            "outPointHex": row.outPointHex,
            "outPointTxid": outPoint.txid,
            "outPointVout": NSNumber(value: outPoint.vout),
            "walletId": DashSdkMarshal.hex(row.walletId),
            "fundingIndex": row.fundingIndexRaw,
            "amountDuffs": DashSdkMarshal.decimal(UInt64(bitPattern: row.amountDuffs)),
            "expiryUnix": String(UInt32(truncatingIfNeeded: row.expiryUnix)),
            "createdAtSecs": String(UInt32(truncatingIfNeeded: row.createdAtSecs)),
            "hasInviter": row.hasInviter,
            "status": row.statusRaw,
            "reclaimInFlight": row.reclaimInFlight,
        ]
    }
}
