import CoreFoundation
import Foundation

/// The DashPay area's conversions between the module's plain values and the
/// Swift SDK's types, for `DashSdkDashPayImpl`. Argument readers refuse a
/// value that does not convert with a `bridge` error naming the field, never
/// its value; result builders copy every field unchanged.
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

    /// The required `InvitationIdentityKey[]` field `key` of the object
    /// argument `object`, named `name`, as the Swift SDK's `IdentityPubkey`
    /// rows: each element converted field by field, in the order given, none
    /// added, dropped or reordered.
    static func identityKeys(
        _ object: Any?, _ key: String, _ name: String
    ) throws -> [ManagedPlatformWallet.IdentityPubkey] {
        guard let value = rawField(object, key) else {
            throw DashSdkBridgeError("\(name).\(key) is required")
        }
        guard let rows = value as? NSArray else {
            throw DashSdkBridgeError("\(name).\(key) must be an array")
        }
        return try rows.enumerated().map { index, row in
            try identityKey(row, "\(name).\(key)[\(index)]")
        }
    }

    /// One `InvitationIdentityKey` object, named `path`.
    private static func identityKey(_ value: Any?, _ path: String) throws -> ManagedPlatformWallet.IdentityPubkey {
        let key = try DashSdkArguments.object(value, path)
        let keyType = try key.number("keyType")
        let purpose = try key.number("purpose")
        let securityLevel = try key.number("securityLevel")
        guard let typeByte = UInt8(exactly: keyType), let type = KeyType(rawValue: typeByte) else {
            throw DashSdkBridgeError("\(path).keyType is not a key type the Swift SDK knows")
        }
        guard let purposeByte = UInt8(exactly: purpose), let keyPurpose = KeyPurpose(rawValue: purposeByte) else {
            throw DashSdkBridgeError("\(path).purpose is not a key purpose the Swift SDK knows")
        }
        guard let levelByte = UInt8(exactly: securityLevel), let level = SecurityLevel(rawValue: levelByte) else {
            throw DashSdkBridgeError("\(path).securityLevel is not a security level the Swift SDK knows")
        }
        return ManagedPlatformWallet.IdentityPubkey(
            keyId: try key.number("keyId"),
            keyType: type,
            purpose: keyPurpose,
            securityLevel: level,
            pubkeyBytes: try DashSdkArguments.bytes(try key.string("publicKey"), "\(path).publicKey"),
            readOnly: try bool(value, "readOnly", path),
            contractBounds: try contractBounds(value, key, path),
            totalBudget: try key.optionalString("totalBudget").map {
                try DashSdkArguments.uint64($0, "\(path).totalBudget")
            },
            expiresAt: try key.optionalString("expiresAt").map {
                try DashSdkArguments.uint64($0, "\(path).expiresAt")
            })
    }

    /// The `contractBounds` field of a key row, `nil` when absent or `null`.
    private static func contractBounds(
        _ row: Any?, _ key: DashSdkObject, _ path: String
    ) throws -> ManagedPlatformWallet.ContractBounds? {
        guard rawField(row, "contractBounds") != nil else { return nil }
        let bounds = try key.object("contractBounds")
        let id = try bounds.id("id")
        switch try bounds.string("kind") {
        case "singleContract":
            return .singleContract(id: id)
        case "singleContractDocumentType":
            return .singleContractDocumentType(id: id, documentTypeName: try bounds.string("documentTypeName"))
        case "contractGroup":
            return .contractGroup(id: id)
        default:
            throw DashSdkBridgeError(
                "\(path).contractBounds.kind must be singleContract, singleContractDocumentType or contractGroup")
        }
    }

    /// A Unix time in seconds the Swift SDK takes as `UInt32`, given as a
    /// decimal string.
    static func unixSeconds(_ given: DashSdkObject, _ key: String) throws -> UInt32 {
        guard let seconds = UInt32(exactly: try given.uint64(key)) else {
            throw DashSdkBridgeError("\(given.name).\(key) must fit in 32 bits for the Swift SDK")
        }
        return seconds
    }

    // MARK: - Results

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

    static func paymentSent(txid: Data, feeDuffs: UInt64) -> [String: Any] {
        ["txid": DashSdkMarshal.hex(txid), "feeDuffs": DashSdkMarshal.decimal(feeDuffs)]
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

    /// The stored numbers are Rust's: `UInt32` seconds and a `UInt64` amount
    /// the model keeps in signed types, written back unsigned.
    static func invitation(_ row: PersistentInvitation) -> [String: Any] {
        [
            "outPointHex": row.outPointHex,
            "rawOutPoint": DashSdkMarshal.hex(row.rawOutPoint),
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
