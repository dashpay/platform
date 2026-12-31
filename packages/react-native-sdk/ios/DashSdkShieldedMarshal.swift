import Foundation

/// One object argument of `src/NativeDashSdkShielded.ts`, or an object nested
/// in one, read field by field. The shielded area's own reader: it adds the
/// field types `DashSdkObject` has no reader for (booleans, arrays of
/// objects, 16-bit numbers, UUIDs) and reads every other type through
/// `DashSdkArguments`, so a refusal is the same `bridge` error, naming the
/// argument and field (`args.keys[0].keyType`), never the value.
struct DashSdkShieldedFields {
    let name: String
    private let fields: NSDictionary

    private init(name: String, fields: NSDictionary) {
        self.name = name
        self.fields = fields
    }

    /// The required object argument `name`.
    static func of(_ value: Any?, _ name: String) throws -> DashSdkShieldedFields {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let fields = given as? NSDictionary else {
            throw DashSdkBridgeError("\(name) must be an object")
        }
        return DashSdkShieldedFields(name: name, fields: fields)
    }

    private func path(_ key: String) -> String {
        "\(name).\(key)"
    }

    private func field(_ key: String) -> Any? {
        fields[key]
    }

    func string(_ key: String) throws -> String {
        try DashSdkArguments.string(field(key), path(key))
    }

    func optionalString(_ key: String) throws -> String? {
        try DashSdkArguments.optionalString(field(key), path(key))
    }

    /// A number the Swift SDK takes as `UInt32`.
    func number(_ key: String) throws -> UInt32 {
        try DashSdkArguments.number(field(key), path(key))
    }

    func optionalNumber(_ key: String) throws -> UInt32? {
        try DashSdkArguments.optionalNumber(field(key), path(key))
    }

    /// A token position, which the Swift SDK takes as `UInt16`.
    func uint16(_ key: String) throws -> UInt16 {
        try DashSdkShieldedArguments.uint16(field(key), path(key))
    }

    func bool(_ key: String) throws -> Bool {
        try DashSdkShieldedArguments.bool(field(key), path(key))
    }

    /// A required 32-byte id, as hex.
    func id(_ key: String) throws -> Data {
        try DashSdkArguments.id(string(key), path(key))
    }

    /// A required txid in display order, as the wire-order bytes the Swift
    /// SDK takes (`DashSdkArguments.txid`).
    func txid(_ key: String) throws -> Data {
        try DashSdkArguments.txid(string(key), path(key))
    }

    /// A required 43-byte shielded address, as hex.
    func shieldedAddress(_ key: String) throws -> Data {
        try DashSdkArguments.shieldedAddress(string(key), path(key))
    }

    /// Required bytes of any length, as hex.
    func bytes(_ key: String) throws -> Data {
        try DashSdkArguments.bytes(string(key), path(key))
    }

    /// Optional bytes of any length, as hex.
    func optionalBytes(_ key: String) throws -> Data? {
        try optionalString(key).map { try DashSdkArguments.bytes($0, path(key)) }
    }

    /// A required unsigned 64-bit integer, as a decimal string.
    func uint64(_ key: String) throws -> UInt64 {
        try DashSdkArguments.uint64(string(key), path(key))
    }

    func optionalUInt64(_ key: String) throws -> UInt64? {
        try optionalString(key).map { try DashSdkArguments.uint64($0, path(key)) }
    }

    /// A required UUID in its canonical text form.
    func uuid(_ key: String) throws -> UUID {
        try DashSdkShieldedArguments.uuid(string(key), path(key))
    }

    func object(_ key: String) throws -> DashSdkShieldedFields {
        try Self.of(field(key), path(key))
    }

    /// An optional nested object: absent or `null` reads as `nil`.
    func optionalObject(_ key: String) throws -> DashSdkShieldedFields? {
        guard DashSdkArguments.given(field(key)) != nil else { return nil }
        return try object(key)
    }

    /// A required array whose elements are all objects.
    func objects(_ key: String) throws -> [DashSdkShieldedFields] {
        guard let given = DashSdkArguments.given(field(key)) else {
            throw DashSdkBridgeError("\(path(key)) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(path(key)) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try Self.of(element, "\(path(key))[\(index)]")
        }
    }
}

/// Reads of top-level arguments of the types `DashSdkArguments` has no
/// reader for. Foundation only, as `DashSdkArguments` is.
enum DashSdkShieldedArguments {
    /// A JavaScript boolean: an `NSNumber` that wraps a `CFBoolean`.
    static func bool(_ value: Any?, _ name: String) throws -> Bool {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let number = given as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name) must be a boolean")
        }
        return number.boolValue
    }

    /// A number the Swift SDK takes as `UInt16` (a token position).
    static func uint16(_ value: Any?, _ name: String) throws -> UInt16 {
        let number = try DashSdkArguments.number(value, name)
        guard let narrow = UInt16(exactly: number) else {
            throw DashSdkBridgeError("\(name) must be an integer from 0 to \(UInt16.max)")
        }
        return narrow
    }

    /// A UUID in its canonical text form (`8-4-4-4-12` hex digits, either
    /// letter case), as `UUID(uuidString:)` reads it.
    static func uuid(_ text: String, _ name: String) throws -> UUID {
        guard let uuid = UUID(uuidString: text) else {
            throw DashSdkBridgeError("\(name) must be a UUID in its canonical text form")
        }
        return uuid
    }
}

/// Conversions between the encodings of `src/shielded.ts` and the Swift
/// SDK's shielded types. Each converts; none decides.
enum DashSdkShieldedMarshal {
    // MARK: - Arguments

    static func feeKind(_ text: String, _ name: String) throws -> PlatformWalletManager.ShieldedFeeKind {
        switch text {
        case "transfer": return .transfer
        case "unshield": return .unshield
        case "withdrawal": return .withdrawal
        case "shieldFromIdentity": return .shieldFromIdentity
        case "identityTopUpFromPool": return .identityTopUpFromPool
        case "tokenPurchaseFromPool": return .tokenPurchaseFromPool
        default:
            throw DashSdkBridgeError(
                "\(name) must be transfer, unshield, withdrawal, shieldFromIdentity, "
                    + "identityTopUpFromPool or tokenPurchaseFromPool")
        }
    }

    static func tokenSpendKind(_ text: String, _ name: String) throws -> ShieldedTokenPoolSpendKind {
        switch text {
        case "shieldedTransfer": return .shieldedTransfer
        case "unshield": return .unshield
        default: throw DashSdkBridgeError("\(name) must be shieldedTransfer or unshield")
        }
    }

    static func drainPreviewStatus(_ text: String, _ name: String) throws -> WalletDrainPreview.Status {
        switch text {
        case "ready": return .ready
        case "insufficientFunds": return .insufficientFunds
        case "inputLimitMayBeExceeded": return .inputLimitMayBeExceeded
        default: throw DashSdkBridgeError("\(name) must be ready, insufficientFunds or inputLimitMayBeExceeded")
        }
    }

    static func drainState(_ text: String, _ name: String) throws -> WalletDrainOutcome.State {
        switch text {
        case "notSent": return .notSent
        case "pending": return .pending
        case "completed": return .completed
        default: throw DashSdkBridgeError("\(name) must be notSent, pending or completed")
        }
    }

    /// `WalletDrainStatusRead`: `{ kind: 'reported', state }` or `{ kind: 'failed' }`.
    static func drainStatusRead(_ read: DashSdkShieldedFields) throws -> WalletDrainStatusRead {
        switch try read.string("kind") {
        case "reported": return .reported(try drainState(try read.string("state"), "\(read.name).state"))
        case "failed": return .failed
        default: throw DashSdkBridgeError("\(read.name).kind must be reported or failed")
        }
    }

    /// One `ShieldedIdentityKey` as the Swift SDK's `IdentityPubkey`. The
    /// numbers are the protocol's; one the Swift SDK has no case for is
    /// refused, as it has no value to pass on.
    static func identityPubkey(_ key: DashSdkShieldedFields) throws -> ManagedPlatformWallet.IdentityPubkey {
        let keyType = try key.number("keyType")
        let purpose = try key.number("purpose")
        let securityLevel = try key.number("securityLevel")
        guard let type = UInt8(exactly: keyType).flatMap(KeyType.init(rawValue:)) else {
            throw DashSdkBridgeError("\(key.name).keyType is not a key type the Swift SDK has")
        }
        guard let keyPurpose = UInt8(exactly: purpose).flatMap(KeyPurpose.init(rawValue:)) else {
            throw DashSdkBridgeError("\(key.name).purpose is not a key purpose the Swift SDK has")
        }
        guard let level = UInt8(exactly: securityLevel).flatMap(SecurityLevel.init(rawValue:)) else {
            throw DashSdkBridgeError("\(key.name).securityLevel is not a security level the Swift SDK has")
        }
        return ManagedPlatformWallet.IdentityPubkey(
            keyId: try key.number("keyId"),
            keyType: type,
            purpose: keyPurpose,
            securityLevel: level,
            pubkeyBytes: try key.bytes("publicKey"),
            readOnly: try key.bool("readOnly"),
            contractBounds: try key.optionalObject("contractBounds").map(contractBounds),
            totalBudget: try key.optionalUInt64("totalBudget"),
            expiresAt: try key.optionalUInt64("expiresAt"))
    }

    static func contractBounds(_ bounds: DashSdkShieldedFields) throws -> ManagedPlatformWallet.ContractBounds {
        switch try bounds.string("kind") {
        case "singleContract":
            return .singleContract(id: try bounds.id("contractId"))
        case "singleContractDocumentType":
            return .singleContractDocumentType(
                id: try bounds.id("contractId"), documentTypeName: try bounds.string("documentType"))
        case "contractGroup":
            return .contractGroup(id: try bounds.id("contractGroupId"))
        default:
            throw DashSdkBridgeError(
                "\(bounds.name).kind must be singleContract, singleContractDocumentType or contractGroup")
        }
    }

    // MARK: - Results

    static func recoveryRecord(_ record: ShieldedIdentityDebitRecoveryRecord) -> [String: Any] {
        [
            "account": NSNumber(value: record.accountIndex),
            "activityId": DashSdkMarshal.hex(record.activityId),
            "identityId": DashSdkMarshal.orNull(record.identityId.map(DashSdkMarshal.hex)),
            "nonce": DashSdkMarshal.orNull(record.nonce.map(DashSdkMarshal.decimal)),
            "amount": DashSdkMarshal.orNull(record.amount.map(DashSdkMarshal.decimal)),
            "status": recoveryStatus(record.status),
        ]
    }

    static func recoveryStatus(_ status: ShieldedIdentityDebitRecoveryStatus) -> String {
        switch status {
        case .retrying: return "retrying"
        case .parked: return "parked"
        case .unknown: return "unknown"
        }
    }

    static func transferHold(_ hold: ShieldedTransferHold) -> [String: Any] {
        [
            "transfers": hold.transfers.map(unresolvedTransfer),
            "unreadable": hold.unreadable,
        ]
    }

    static func unresolvedTransfer(_ transfer: UnresolvedShieldedTransfer) -> [String: Any] {
        [
            "account": NSNumber(value: transfer.accountIndex),
            "activityId": DashSdkMarshal.hex(transfer.activityId),
            "recipient": DashSdkMarshal.orNull(transfer.recipient.map(DashSdkMarshal.hex)),
            "amount": DashSdkMarshal.orNull(transfer.amount.map(DashSdkMarshal.decimal)),
            "fee": DashSdkMarshal.orNull(transfer.fee.map(DashSdkMarshal.decimal)),
            "startedAtMs": DashSdkMarshal.orNull(transfer.startedAtMs.map(DashSdkMarshal.decimal)),
            "rebroadcasts": NSNumber(value: transfer.rebroadcasts),
        ]
    }

    /// `ShieldedAssetLock`: one `PersistentAssetLock` row, its values unchanged.
    static func assetLock(_ row: PersistentAssetLock) -> [String: Any] {
        [
            "outPoint": row.outPointHex,
            "status": NSNumber(value: row.statusRaw),
            "amountDuffs": String(row.amountDuffs),
            "account": NSNumber(value: row.accountIndexRaw),
            "recipient": DashSdkMarshal.orNull(row.shieldedRecipientRaw43.map(DashSdkMarshal.hex)),
            "operationId": DashSdkMarshal.orNull(row.operationId.map(DashSdkMarshal.hex)),
            "createdAtMs": milliseconds(row.createdAt),
            "updatedAtMs": milliseconds(row.updatedAt),
        ]
    }

    /// Milliseconds since 1970 as a decimal string.
    static func milliseconds(_ date: Date) -> String {
        String(Int64((date.timeIntervalSince1970 * 1000).rounded()))
    }

    static func drainPreview(_ preview: WalletDrainPreview) -> [String: Any] {
        [
            "status": drainPreviewStatusName(preview.status),
            "candidateInputCount": DashSdkMarshal.decimal(preview.candidateInputCount),
            "candidateBalanceDuffs": DashSdkMarshal.decimal(preview.candidateBalanceDuffs),
            "poolFeeCredits": DashSdkMarshal.decimal(preview.poolFeeCredits),
            "estimatedL1FeeDuffs": DashSdkMarshal.orNull(preview.estimatedL1FeeDuffs.map(DashSdkMarshal.decimal)),
            "estimatedRecipientCredits": DashSdkMarshal.orNull(
                preview.estimatedRecipientCredits.map(DashSdkMarshal.decimal)),
            "estimatedLockDuffs": DashSdkMarshal.orNull(preview.estimatedLockDuffs.map(DashSdkMarshal.decimal)),
        ]
    }

    static func drainPreviewStatusName(_ status: WalletDrainPreview.Status) -> String {
        switch status {
        case .ready: return "ready"
        case .insufficientFunds: return "insufficientFunds"
        case .inputLimitMayBeExceeded: return "inputLimitMayBeExceeded"
        }
    }

    static func drainStateName(_ state: WalletDrainOutcome.State) -> String {
        switch state {
        case .notSent: return "notSent"
        case .pending: return "pending"
        case .completed: return "completed"
        }
    }

    /// `WalletDrainOutcome`; its error as the `DashSdkErrorInfo` fields a
    /// rejection carries. The outpoint's `txidWire` is written in display
    /// order (`DashSdkMarshal.displayHex`), as the lock rows' `outPoint`.
    static func drainOutcome(_ outcome: WalletDrainOutcome) -> [String: Any] {
        [
            "state": drainStateName(outcome.state),
            "outpoint": DashSdkMarshal.orNull(outcome.outpoint.map { outpoint -> [String: Any] in
                ["txid": DashSdkMarshal.displayHex(outpoint.txidWire), "vout": NSNumber(value: outpoint.vout)]
            }),
            "error": DashSdkMarshal.orNull(outcome.error.map { DashSdkErrors.fields(of: $0) }),
        ]
    }

    /// `WalletDrainWithEvidence` of `src/shielded.ts`: the plain call's
    /// outcome, unchanged, beside its evidence. The SDK hands out evidence
    /// only for a drain whose outcome has no error, and `null` otherwise;
    /// nothing here decides which.
    static func drainWithEvidence(
        _ outcome: WalletDrainOutcome, _ evidence: Result<WalletWriteEvidence, WalletWriteEvidenceError>?
    ) -> [String: Any] {
        [
            "outcome": drainOutcome(outcome),
            "evidence": DashSdkMarshal.orNull(evidence.map(DashSdkBatchMarshal.walletWriteEvidence)),
        ]
    }

    static func recoveryActionName(_ action: WalletDrainRecoveryAction) -> String {
        switch action {
        case .inProgress: return "inProgress"
        case .resume: return "resume"
        case .checkAgain: return "checkAgain"
        }
    }

    static func lockListingName(_ listing: WalletDrainLockListing) -> String {
        switch listing {
        case .unaffected: return "unaffected"
        case .hidden: return "hidden"
        case .offered: return "offered"
        }
    }

    static func tokenPoolBalance(_ balance: ShieldedTokenPoolBalance) -> [String: Any] {
        [
            "tokenId": DashSdkMarshal.hex(balance.tokenId),
            "dataContractId": DashSdkMarshal.hex(balance.dataContractId),
            "tokenPosition": NSNumber(value: balance.tokenContractPosition),
            "account": NSNumber(value: balance.accountIndex),
            "balance": DashSdkMarshal.decimal(balance.balance),
            "unspentNoteCount": NSNumber(value: balance.unspentNoteCount),
            "reservedBalance": DashSdkMarshal.decimal(balance.reservedBalance),
            "scannedNoteCount": DashSdkMarshal.orNull(balance.scannedNoteCount.map(DashSdkMarshal.decimal)),
            "poolNoteCount": DashSdkMarshal.orNull(balance.poolNoteCount.map(DashSdkMarshal.decimal)),
            "scannedHeight": DashSdkMarshal.orNull(balance.scannedHeight.map(DashSdkMarshal.decimal)),
            "lastError": DashSdkMarshal.orNull(balance.lastError),
        ]
    }

    static func tokenSpendPreview(_ preview: ShieldedTokenSpendPreview) -> [String: Any] {
        [
            "tokenNotes": NSNumber(value: preview.tokenNotes),
            "feeNotes": NSNumber(value: preview.feeNotes),
            "fee": DashSdkMarshal.decimal(preview.fee),
        ]
    }

    static func purchaseAvailability(_ availability: PlatformWalletManager.ShieldedTokenPurchaseAvailability) -> String {
        switch availability {
        case .available: return "available"
        case .noShieldedPool: return "noShieldedPool"
        case .configurationUnreadable: return "configurationUnreadable"
        }
    }

    // MARK: - Events

    /// `shieldedAssetLockBuilt`: the lock a funding built, reported before
    /// it is stored or sent. Its wire-order txid is written in display order
    /// (`DashSdkMarshal.displayHex`).
    static func assetLockBuiltEvent(
        managerId: String, walletId: Data, operationId: String?, outPoint: AssetLockBuiltOutPoint
    ) -> NSDictionary {
        [
            "type": "shieldedAssetLockBuilt",
            "managerId": managerId,
            "walletId": DashSdkMarshal.hex(walletId),
            "operationId": DashSdkMarshal.orNull(operationId),
            "txid": DashSdkMarshal.displayHex(outPoint.txid),
            "vout": NSNumber(value: outPoint.vout),
            "outPoint": outPoint.outPointHex,
        ]
    }

    /// `shieldedSeedProgress`.
    static func seedProgressEvent(
        managerId: String, walletId: Data, operationId: String?, progress: SeedShieldedPoolProgress
    ) -> NSDictionary {
        [
            "type": "shieldedSeedProgress",
            "managerId": managerId,
            "walletId": DashSdkMarshal.hex(walletId),
            "operationId": DashSdkMarshal.orNull(operationId),
            "batchIndex": DashSdkMarshal.decimal(progress.batchIndex),
            "batchesTotalEstimate": DashSdkMarshal.decimal(progress.batchesTotalEstimate),
            "poolNotesNow": DashSdkMarshal.decimal(progress.poolNotesNow),
            "target": DashSdkMarshal.decimal(progress.target),
        ]
    }
}
