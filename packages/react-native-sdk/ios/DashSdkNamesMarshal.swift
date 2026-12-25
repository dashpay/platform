import Foundation

/// The DPNS names area's conversions: the Swift SDK's DPNS results as the
/// plain shapes of `src/NativeDashSdkNames.ts`, and its own argument kinds.
/// Every field is copied; nothing is renamed beyond the shape's field names,
/// filtered, sorted or defaulted.
enum DashSdkNamesMarshal {
    // MARK: - Arguments

    /// A required text argument the Swift SDK hands to Rust as a C string
    /// (`withCString`). A C string ends at its first NUL, so a value holding
    /// one would reach Rust cut short, naming something other than what was
    /// passed: it is refused before any call.
    static func text(_ value: Any?, _ name: String) throws -> String {
        try noNul(try DashSdkArguments.string(value, name), name)
    }

    /// ``text(_:_:)`` of an optional argument; `nil` when it is not given.
    static func optionalText(_ value: Any?, _ name: String) throws -> String? {
        try DashSdkArguments.optionalString(value, name).map { try noNul($0, name) }
    }

    /// `text` unchanged, or refused when it holds a NUL (see ``text(_:_:)``).
    static func noNul(_ text: String, _ name: String) throws -> String {
        guard !text.utf8.contains(0) else {
            throw DashSdkBridgeError("\(name) contains a NUL character, where the SDK's C call would cut it short")
        }
        return text
    }

    /// A stated contest-fund cap. The Swift SDK passes `0` to Rust for no
    /// cap (the current fund, read just before signing), so a stated `0`
    /// would pay that fund rather than nothing: it is refused. Omitting the
    /// cap asks for the current fund.
    static func maxContestFund(_ value: UInt64) throws -> UInt64 {
        guard value != 0 else {
            throw DashSdkBridgeError(
                "maxContestFund cannot be \"0\": the SDK reads 0 as no cap and pays the current fund; omit it for that")
        }
        return value
    }

    /// `DpnsNameGiveUpMethod` from `'delete'` or `'tombstone'`.
    static func giveUpMethod(_ text: String, _ name: String) throws -> DpnsNameGiveUpMethod {
        switch text {
        case "delete": return .delete
        case "tombstone": return .tombstone
        default: throw DashSdkBridgeError("\(name) must be 'delete' or 'tombstone'")
        }
    }

    // MARK: - Typed results

    static func syncSummary(_ summary: DpnsSyncSummary) -> [String: Any] {
        [
            "success": summary.success,
            "errors": summary.errors,
            "syncUnixSeconds": DashSdkMarshal.decimal(summary.syncUnixSeconds),
        ]
    }

    /// The Swift SDK's availability answer is the `available` flag alone.
    static func availability(_ available: Bool) -> [String: Any] {
        [
            "available": available,
            "valid": NSNull(),
            "isContested": NSNull(),
            "normalizedLabel": NSNull(),
            "message": NSNull(),
        ]
    }

    static func saleStatus(_ status: DpnsNameSaleStatus) -> String {
        switch status {
        case .owned: return "owned"
        case .sold: return "sold"
        case .transferred: return "transferred"
        }
    }

    /// The buyer or recipient a status names; `nil` while owned.
    static func counterparty(_ status: DpnsNameSaleStatus) -> Data? {
        switch status {
        case .owned: return nil
        case .sold(let to), .transferred(let to): return to
        }
    }

    /// A stored name row, read through the model's public members: its
    /// marketplace accessors (`listedPriceCredits`, `saleStatus`,
    /// `counterpartyId`) apply the model's read contract, and an id the
    /// model stores in base58 is returned as hex (`null` when it does not
    /// decode, as the model's own accessor reads it).
    static func storedName(_ row: PersistentDPNSName) -> [String: Any] {
        [
            "label": row.label,
            "normalizedLabel": row.normalizedLabel,
            "parentDomainName": row.parentDomainName,
            "normalizedParentDomainName": row.normalizedParentDomainName,
            "acquiredAt": DashSdkMarshal.decimal(row.acquiredAt),
            "documentId": DashSdkMarshal.orNull(
                row.documentIdBase58.flatMap { Data.identifier(fromBase58: $0) }.map(DashSdkMarshal.hex)),
            "priceCredits": DashSdkMarshal.orNull(row.listedPriceCredits.map(DashSdkMarshal.decimal)),
            "saleStatus": DashSdkMarshal.orNull(row.saleStatus.map(Self.saleStatus)),
            "counterpartyId": DashSdkMarshal.orNull(row.counterpartyId.map(DashSdkMarshal.hex)),
        ]
    }

    static func contested(labels: [String], refreshedCount: UInt32) -> [String: Any] {
        ["labels": labels, "refreshedCount": refreshedCount]
    }

    static func giveUpChoices(_ choices: DpnsNameGiveUpChoices) -> [String: Any] {
        [
            "documentId": DashSdkMarshal.hex(choices.documentId),
            "canDelete": choices.canDelete,
            "canTombstone": choices.canTombstone,
        ]
    }

    static func givenUp(_ result: DpnsNameGivenUp) -> [String: Any] {
        [
            "documentId": DashSdkMarshal.hex(result.documentId),
            "method": result.method == .delete ? "delete" : "tombstone",
            "tombstoneId": DashSdkMarshal.orNull(result.tombstoneId.map(DashSdkMarshal.hex)),
        ]
    }

    static func marketplaceName(_ name: DpnsMarketplaceName) -> [String: Any] {
        [
            "documentId": DashSdkMarshal.hex(name.documentId),
            "ownerId": DashSdkMarshal.hex(name.ownerId),
            "recordsIdentityId": DashSdkMarshal.orNull(name.recordsIdentityId.map(DashSdkMarshal.hex)),
            "label": name.label,
            "normalizedLabel": name.normalizedLabel,
            "priceCredits": DashSdkMarshal.orNull(name.priceCredits.map(DashSdkMarshal.decimal)),
            "createdAtMs": DashSdkMarshal.orNull(name.createdAtMs.map(DashSdkMarshal.decimal)),
            "updatedAtMs": DashSdkMarshal.orNull(name.updatedAtMs.map(DashSdkMarshal.decimal)),
            "transferredAtMs": DashSdkMarshal.orNull(name.transferredAtMs.map(DashSdkMarshal.decimal)),
        ]
    }

    static func nameState(_ row: DpnsNameStateRow) -> [String: Any] {
        [
            "documentId": DashSdkMarshal.hex(row.documentId),
            "walletIdentityId": DashSdkMarshal.hex(row.walletIdentityId),
            "label": row.label,
            "normalizedLabel": row.normalizedLabel,
            "priceCredits": DashSdkMarshal.orNull(row.priceCredits.map(DashSdkMarshal.decimal)),
            "status": Self.saleStatus(row.status),
            "counterpartyId": DashSdkMarshal.orNull(Self.counterparty(row.status).map(DashSdkMarshal.hex)),
            "createdAtMs": DashSdkMarshal.orNull(row.createdAtMs.map(DashSdkMarshal.decimal)),
            "updatedAtMs": DashSdkMarshal.orNull(row.updatedAtMs.map(DashSdkMarshal.decimal)),
            "transferredAtMs": DashSdkMarshal.orNull(row.transferredAtMs.map(DashSdkMarshal.decimal)),
            "lastSyncedAtMs": DashSdkMarshal.decimal(row.lastSyncedAtMs),
        ]
    }

    /// A history event as one shape: the fields its kind lacks are `null`.
    /// A purchase's seller and buyer are `fromId` and `toId`, as for a
    /// transfer.
    static func historyEvent(_ event: DpnsNameHistoryEvent) -> [String: Any] {
        let kind: String
        var price: UInt64?
        var from: Data?
        var to: Data?
        var height: UInt64?
        switch event {
        case .registered:
            kind = "registered"
        case .priceSet(let value, _, let blockHeight):
            kind = "priceSet"
            price = value
            height = blockHeight
        case .purchased(let value, let seller, let buyer, _, let blockHeight):
            kind = "purchased"
            price = value
            from = seller
            to = buyer
            height = blockHeight
        case .transferred(let sender, let recipient, _, let blockHeight):
            kind = "transferred"
            from = sender
            to = recipient
            height = blockHeight
        }
        return [
            "kind": kind,
            "atMs": DashSdkMarshal.decimal(event.atMs),
            "blockHeight": DashSdkMarshal.orNull(height.map(DashSdkMarshal.decimal)),
            "priceCredits": DashSdkMarshal.orNull(price.map(DashSdkMarshal.decimal)),
            "fromId": DashSdkMarshal.orNull(from.map(DashSdkMarshal.hex)),
            "toId": DashSdkMarshal.orNull(to.map(DashSdkMarshal.hex)),
        ]
    }

    static func marketplaceSyncSummary(_ summary: DpnsMarketplaceSyncSummary) -> [String: Any] {
        [
            "tracked": summary.tracked,
            "added": summary.addedNames.map { added -> [String: Any] in
                ["identityId": DashSdkMarshal.hex(added.identityId), "label": added.label]
            },
            "departed": summary.departedNames.map { departed -> [String: Any] in
                [
                    "identityId": DashSdkMarshal.hex(departed.identityId),
                    "label": departed.label,
                    "documentId": DashSdkMarshal.orNull(departed.documentId.map(DashSdkMarshal.hex)),
                    "status": DashSdkMarshal.orNull(departed.status.map(Self.saleStatus)),
                    "counterpartyId": DashSdkMarshal.orNull(
                        departed.status.flatMap(Self.counterparty).map(DashSdkMarshal.hex)),
                ]
            },
            "pricesChanged": summary.priceChanges.map { change -> [String: Any] in
                [
                    "documentId": DashSdkMarshal.hex(change.documentId),
                    "label": change.label,
                    "previousPriceCredits": DashSdkMarshal.orNull(
                        change.previousPriceCredits.map(DashSdkMarshal.decimal)),
                    "currentPriceCredits": DashSdkMarshal.orNull(
                        change.currentPriceCredits.map(DashSdkMarshal.decimal)),
                ]
            },
            "syncUnixMs": DashSdkMarshal.decimal(summary.syncUnixMs),
        ]
    }

    // MARK: - JSON results of the SDK's queries
    //
    // The Swift SDK returns these queries as the objects JSONSerialization
    // parsed from Rust's JSON. A field missing or of another type than Rust
    // writes is refused as a `bridge` error rather than passed on.

    /// One name of `dpnsGetUsername` and `dpnsSearch`.
    static func username(_ row: [String: Any], _ name: String) throws -> [String: Any] {
        let json = JsonFields(row, name)
        return [
            "label": try json.string("label"),
            "normalizedLabel": try json.string("normalizedLabel"),
            "fullName": try json.string("fullName"),
            "ownerId": try json.string("ownerId"),
            "recordsIdentityId": DashSdkMarshal.orNull(try json.optionalString("recordsIdentityId")),
        ]
    }

    static func usernames(_ rows: [[String: Any]], _ name: String) throws -> [[String: Any]] {
        try rows.enumerated().map { index, row in try username(row, "\(name)[\(index)]") }
    }

    /// `dpnsGetContestedVoteState`'s object.
    static func contestedVoteState(_ state: [String: Any]) throws -> [String: Any] {
        let json = JsonFields(state, "result")
        let blockInfo: Any
        if let info = try json.optionalObject("blockInfo") {
            blockInfo = [
                "height": DashSdkMarshal.decimal(try info.uint64("height")),
                "coreHeight": try info.uint32("coreHeight"),
                "timeMs": DashSdkMarshal.decimal(try info.uint64("timeMs")),
            ] as [String: Any]
        } else {
            blockInfo = NSNull()
        }
        let contenders = try json.objects("contenders").map { contender -> [String: Any] in
            [
                "identifier": try contender.string("identifier"),
                "votes": try contender.string("votes"),
                "voteCount": DashSdkMarshal.orNull(try contender.optionalUInt32("voteCount")),
            ]
        }
        return [
            "winner": DashSdkMarshal.orNull(try json.optionalString("winner")),
            "blockInfo": blockInfo,
            "contenders": contenders,
            "abstainVotes": DashSdkMarshal.orNull(try json.optionalUInt32("abstainVotes")),
            "lockVotes": DashSdkMarshal.orNull(try json.optionalUInt32("lockVotes")),
        ]
    }

    /// `dpnsGetContestedVotersForIdentity`'s rows: `{"voter_id": base58}`.
    static func voters(_ rows: [[String: Any]]) throws -> [[String: Any]] {
        try rows.enumerated().map { index, row in
            ["voterId": try JsonFields(row, "result[\(index)]").string("voter_id")]
        }
    }
}

/// Reads the fields of one JSON object the Swift SDK parsed, naming the
/// field in a refusal. `NSNull` and an absent key are both "not given".
private struct JsonFields {
    let object: [String: Any]
    let path: String

    init(_ object: [String: Any], _ path: String) {
        self.object = object
        self.path = path
    }

    private func given(_ key: String) -> Any? {
        DashSdkArguments.given(object[key])
    }

    private func refuse(_ key: String, _ what: String) -> DashSdkBridgeError {
        DashSdkBridgeError("the SDK's \(path).\(key) is not \(what)")
    }

    func string(_ key: String) throws -> String {
        guard let value = try optionalString(key) else { throw refuse(key, "a string") }
        return value
    }

    func optionalString(_ key: String) throws -> String? {
        guard let value = given(key) else { return nil }
        guard let text = value as? String else { throw refuse(key, "a string") }
        return text
    }

    func optionalObject(_ key: String) throws -> JsonFields? {
        guard let value = given(key) else { return nil }
        guard let fields = value as? [String: Any] else { throw refuse(key, "an object") }
        return JsonFields(fields, "\(path).\(key)")
    }

    func objects(_ key: String) throws -> [JsonFields] {
        guard let value = given(key), let rows = value as? [Any] else { throw refuse(key, "an array") }
        return try rows.enumerated().map { index, row in
            guard let fields = row as? [String: Any] else { throw refuse("\(key)[\(index)]", "an object") }
            return JsonFields(fields, "\(path).\(key)[\(index)]")
        }
    }

    func uint64(_ key: String) throws -> UInt64 {
        // The decimal text of the parsed number: exact for every unsigned
        // 64-bit integer, and refused for a fraction or a negative number.
        guard let number = given(key) as? NSNumber, let value = UInt64(number.stringValue) else {
            throw refuse(key, "an unsigned 64-bit integer")
        }
        return value
    }

    func uint32(_ key: String) throws -> UInt32 {
        guard let value = try optionalUInt32(key) else { throw refuse(key, "an unsigned 32-bit integer") }
        return value
    }

    func optionalUInt32(_ key: String) throws -> UInt32? {
        guard let value = given(key) else { return nil }
        guard let number = value as? NSNumber, let integer = UInt32(exactly: number.doubleValue) else {
            throw refuse(key, "an unsigned 32-bit integer")
        }
        return integer
    }
}
