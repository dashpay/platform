import CryptoKit
import Foundation
import SwiftData

// MARK: - Storing a masternode identity loaded for voting
//
// The Swift counterpart of the Kotlin SDK's
// `MasternodeVotingKeyStore.storeLoadedIdentity`
// (`voting/MasternodeLoadedIdentityStore.kt`). Rust decides which identity is
// loaded (`SDK.loadMasternodeForVoting`), whether the voting key is stored and
// what is recorded for it (`MasternodeVotingKeyCheck.outcome(votingAddress:slot:)`,
// `siblingRecord(votingAddress:sibling:)`); this persists that: the
// `PersistentIdentity` row and the Keychain voting key slot.

/// What ``KeychainManager/storeLoadedIdentity(_:proTxHash:identityType:network:votingPrivateKey:alias:in:)``
/// did.
public enum MasternodeLoadedIdentityStore: Sendable, Equatable {
    /// The identity's row is stored on the network, and `key` says what
    /// became of its voting key
    /// (``KeychainManager/storeSpecialKeyIfAbsent(_:identityId:keyType:)``):
    /// `nil` only when no voting key was given.
    ///
    /// `checkRecorded` is false when the load's check of the key could not be
    /// written on the row or on the masternode's other rows (the key is
    /// stored either way; a later load writes it).
    ///
    /// `earlierCheckKept` (Swift only) is true when the check was recorded
    /// as Rust's outcome says and that outcome kept what the row already
    /// recorded for the same key: an undetermined check of a key recorded
    /// valid or invalid before. A host words its report from it.
    case saved(
        key: KeychainManager.SpecialKeyStoreOutcome?,
        checkRecorded: Bool = true,
        earlierCheckKept: Bool = false
    )
    /// Rust's rules refused the voting key the load checked (`message` is
    /// the check's reason): nothing entered was stored, and neither was the
    /// identity's row. What Rust says to record for the same key already
    /// stored is recorded.
    ///
    /// `storedKeyUnreadable` (Swift only) is true when the Keychain could
    /// not be read to compare the stored key with the entered one, so
    /// nothing was recorded for it (Rust was told the slot holds a different
    /// key).
    case keyRefused(message: String, storedKeyUnreadable: Bool = false)
}

/// What ``KeychainManager/recordRefusedLoad(_:votingKeyRefusedFor:votingPrivateKey:network:in:)``
/// did with a refused load.
public struct MasternodeRefusedLoadRecord: Sendable, Equatable {
    /// True when Rust's record of the refusal was written and saved on the
    /// voter identity's row, which holds the refused key; false when nothing
    /// was written.
    public let recorded: Bool
    /// (Swift only) True when the Keychain could not be read to compare the
    /// stored key with the refused one, so nothing was recorded for it (Rust
    /// was told the slot holds a different key). A host words its report
    /// from it.
    public let storedKeyUnreadable: Bool

    public init(recorded: Bool, storedKeyUnreadable: Bool) {
        self.recorded = recorded
        self.storedKeyUnreadable = storedKeyUnreadable
    }
}

extension KeychainManager {
    /// Store a masternode or evonode identity that
    /// ``SDK/loadMasternodeForVoting(proTxHash:votingAddress:)`` loaded, with
    /// its voting key, so a host that writes no rows of its own can vote with
    /// the stored key (``KeychainSigner/withStoredMasternodeVotingKey(identityId:isolation:perform:)``)
    /// and list it among the stored voters. The counterpart of the Kotlin
    /// SDK's `MasternodeVotingKeyStore.storeLoadedIdentity`.
    ///
    /// In order:
    /// 1. The loaded identity is read: its balance (a non-negative integer
    ///    within `Int64`) and its key list
    ///    (``PersistentPublicKey/fromFetchedIdentity(_:identityId:)``). An
    ///    identity that cannot be read completely stops the store before
    ///    anything is written, a refusal's record included.
    /// 2. When the load checked the key
    ///    (``MasternodeVotingLoadedIdentity/votingKeyCheck``), Rust's rules
    ///    decide from that check and what this Keychain's voting key slot
    ///    holds whether the key is stored
    ///    (``MasternodeVotingKeyCheck/outcome(votingAddress:slot:)``; the slot
    ///    is compared by SHA-256 digest, see
    ///    ``votingKeySlot(holding:identityId:recorded:)``). A refusal stores
    ///    nothing and returns ``MasternodeLoadedIdentityStore/keyRefused(message:storedKeyUnreadable:)``;
    ///    what Rust says to record for the same key already stored is
    ///    recorded on its row.
    /// 3. The row is inserted when absent (with its owned contracts linked,
    ///    ``ContractIdentityLinker``), or the fields a load owns are updated:
    ///    the balance and the key rows of a row no wallet holds (a
    ///    wallet-held row's are written by its wallet alone), the alias when
    ///    one is given, `isLocal`, `identityType`, and on every row the
    ///    wire-order `proTxHash` and the load's role.
    /// 4. The voting key is stored only into an empty slot
    ///    (``storeSpecialKeyIfAbsent(_:identityId:keyType:)``): a different
    ///    stored key is kept and reported as conflicting. When the slot holds
    ///    the entered key, the row names it
    ///    (``PersistentIdentity/votingPrivateKeyIdentifier``).
    /// 5. When the slot holds the entered key, the load's check is recorded on
    ///    the row as Rust's outcome says, and on the masternode's other rows
    ///    on `network` that name a voting key what Rust says for theirs
    ///    (``PersistentIdentity/recordSiblingVotingKeyChecks(ofMasternode:except:network:check:votingAddress:in:)``).
    ///    When these cannot be read or saved, the context is rolled back, so
    ///    none of them is saved later by another save of `modelContext`.
    ///
    /// Each step's writes are saved before the next one: the row before the
    /// Keychain write, so a row that cannot be saved stores no key. Call it
    /// with no unsaved changes in `modelContext`: a failed save rolls the
    /// context back. A row that names the key could not be saved after the
    /// Keychain stored it is reported as `.failed`; a later load with the same
    /// key finds it stored and names it. `votingPrivateKey` stays the caller's
    /// to zero.
    ///
    /// - Parameters:
    ///   - loaded: The identity Rust loaded (``MasternodeVotingLoad/loaded(_:)``).
    ///   - proTxHash: The masternode's 32-byte pro_tx_hash in wire order, the
    ///     one the load was asked for; recorded on the row (a shared
    ///     masternode's row id is its voter identity's).
    ///   - identityType: ``IdentityType/masternode`` or ``IdentityType/evonode``.
    ///   - network: The network the identity was loaded from; the row is
    ///     stored under it.
    ///   - votingPrivateKey: The 32-byte voting private key, `nil` to store the
    ///     row without one (only for a load that checked no key).
    ///   - alias: The row's alias; `nil` keeps the stored one.
    ///   - modelContext: The context the row is written and saved in.
    /// - Throws: ``SDKError/invalidParameter(_:)`` for a pro_tx_hash that is
    ///   not 32 bytes, an identity type that is neither masternode nor
    ///   evonode, a voting key that is not a secp256k1 secret key, or a load
    ///   that checked a key when `votingPrivateKey` is not that key (its
    ///   voting address is not ``MasternodeVotingLoadedIdentity/checkedVotingAddress``):
    ///   the verdict is on another key, so nothing is written; load again with
    ///   this key. ``SDKError/invalidState(_:)`` when the identity is stored
    ///   for another network. ``SDKError/serializationError(_:)`` when the
    ///   loaded identity, its balance (missing, not an integer, negative or
    ///   above `Int64.max`) or its key list cannot be read: nothing is
    ///   written then. The store's error when a row cannot be read, or the
    ///   row or a refusal's record cannot be saved.
    public func storeLoadedIdentity(
        _ loaded: MasternodeVotingLoadedIdentity,
        proTxHash: Data,
        identityType: IdentityType,
        network: Network,
        votingPrivateKey: Data?,
        alias: String? = nil,
        in modelContext: ModelContext
    ) throws -> MasternodeLoadedIdentityStore {
        guard proTxHash.count == 32 else {
            throw SDKError.invalidParameter("proTxHash must be exactly 32 bytes, got \(proTxHash.count)")
        }
        guard identityType == .masternode || identityType == .evonode else {
            throw SDKError.invalidParameter("identityType must be masternode or evonode")
        }
        let identityId = loaded.identityId
        // A failed read is not "no row": inserting then could add a second
        // row for the identity, so the error stops the store.
        let existing = try Self.storedRow(of: identityId, in: modelContext)
        if let existing, existing.network != network {
            throw SDKError.invalidState("This identity is already stored for another network.")
        }
        // Formed in Rust, which refuses a key that is not a secp256k1 secret key.
        let enteredAddress = try votingPrivateKey.map { try SDK.masternodeVotingAddress(privateKey: $0) }
        let check = loaded.votingKeyCheck
        if check != nil, enteredAddress == nil || enteredAddress != loaded.checkedVotingAddress {
            throw SDKError.invalidParameter(
                "The voting key is not the one the load checked; load the masternode again with this key."
            )
        }

        // Read before anything is written, a refusal's record included.
        let identityObject = try loaded.identityObject()
        let balance = try Self.balance(of: identityObject)
        guard let fetchedKeys = PersistentPublicKey.fromFetchedIdentity(identityObject, identityId: identityId) else {
            throw SDKError.serializationError(
                "This identity's keys could not be read from the response, so nothing was saved. Load it again."
            )
        }

        if let check, let votingPrivateKey, let enteredAddress {
            let read = votingKeySlot(
                holding: votingPrivateKey,
                identityId: identityId,
                recorded: existing?.recordedVotingKey
            )
            let outcome = check.outcome(votingAddress: enteredAddress, slot: read.slot)
            if !outcome.storeKey {
                if let record = outcome.record, let existing, case .sameKey = read.slot {
                    existing.recordedVotingKey = record
                    try Self.save(modelContext)
                }
                return .keyRefused(message: Self.reason(of: check), storedKeyUnreadable: read.storedKeyUnreadable)
            }
        }

        let row = Self.writeLoadedRow(
            loaded,
            existing: existing,
            balance: balance,
            fetchedKeys: fetchedKeys,
            proTxHash: proTxHash,
            identityType: identityType,
            network: network,
            alias: alias,
            in: modelContext
        )
        try Self.save(modelContext)

        guard let votingPrivateKey else { return .saved(key: nil) }
        let key = storeSpecialKeyIfAbsent(votingPrivateKey, identityId: identityId, keyType: .voting)
        let identifier: String
        switch key {
        case .stored(let stored), .alreadyStored(let stored):
            identifier = stored
        case .conflicting, .failed, .changedSinceConfirmation:
            return .saved(key: key)
        }
        row.votingPrivateKeyIdentifier = identifier
        do {
            try Self.save(modelContext)
        } catch {
            return .saved(key: .failed)
        }

        guard let check, let enteredAddress else { return .saved(key: key) }
        var earlierCheckKept = false
        do {
            // The slot holds the entered key: Rust weighs it with what the
            // row records now. A record made of another key is ignored by
            // Rust, so a key just stored over an empty slot reads as never
            // checked.
            let outcome = check.outcome(
                votingAddress: enteredAddress,
                slot: .sameKey(recorded: row.recordedVotingKey)
            )
            if let record = outcome.record {
                row.recordedVotingKey = record
            } else {
                earlierCheckKept = true
            }
            try PersistentIdentity.recordSiblingVotingKeyChecks(
                ofMasternode: proTxHash,
                except: identityId,
                network: network,
                check: check,
                votingAddress: enteredAddress,
                in: modelContext
            )
            try Self.save(modelContext)
        } catch {
            // The row's record and the other rows' are dropped together, so
            // a later save of the context does not write some of them.
            modelContext.rollback()
            return .saved(key: key, checkRecorded: false)
        }
        return .saved(key: key, checkRecorded: true, earlierCheckKept: earlierCheckKept)
    }

    /// Record a voting key that ``SDK/loadMasternodeForVoting(proTxHash:votingAddress:)``
    /// refused (``MasternodeVotingLoad/refused(message:votingKeyRefusedFor:)``)
    /// on the row this device stores for the voter identity it was refused
    /// for, when this Keychain's voting key slot for that identity holds the
    /// same key: Rust's rules say what to record
    /// (``MasternodeVotingKeyCheck/outcome(votingAddress:slot:)`` with
    /// ``MasternodeVotingKeyCheck/invalid(message:)`` and the refusal's
    /// message), so a key Platform no longer accepts is not left recorded as
    /// valid. No row is created or replaced, and no key is stored. The
    /// counterpart of the Kotlin SDK's `MasternodeVotingKeyStore.recordRefusedLoad`.
    ///
    /// Nothing is written when `votingKeyRefusedFor` is `nil`, no row of it is
    /// stored on `network`, the slot holds no key or another key (or cannot be
    /// read, ``MasternodeRefusedLoadRecord/storedKeyUnreadable``), or Rust
    /// records nothing. Call it with no unsaved changes in `modelContext`: a
    /// failed save rolls the context back. `votingPrivateKey` stays the
    /// caller's to zero.
    ///
    /// - Parameters:
    ///   - message: The refusal's message, worded in Rust.
    ///   - votingKeyRefusedFor: The voter identity the refusal names, `nil`
    ///     when it names none.
    ///   - votingPrivateKey: The 32-byte voting private key the load was asked
    ///     about.
    ///   - network: The network the load was made on; only a row stored under
    ///     it is recorded on.
    ///   - modelContext: The context the row is read, written and saved in.
    /// - Throws: ``SDKError/invalidParameter(_:)`` for a voting key that is
    ///   not a secp256k1 secret key. The store's error when the row cannot be
    ///   read or the record cannot be saved; nothing is saved then.
    public func recordRefusedLoad(
        _ message: String,
        votingKeyRefusedFor: Data?,
        votingPrivateKey: Data,
        network: Network,
        in modelContext: ModelContext
    ) throws -> MasternodeRefusedLoadRecord {
        let nothing = MasternodeRefusedLoadRecord(recorded: false, storedKeyUnreadable: false)
        guard let identityId = votingKeyRefusedFor else { return nothing }
        // Formed in Rust, which refuses a key that is not a secp256k1 secret key.
        let votingAddress = try SDK.masternodeVotingAddress(privateKey: votingPrivateKey)
        guard let row = try Self.storedRow(of: identityId, in: modelContext), row.network == network else {
            return nothing
        }
        let read = votingKeySlot(
            holding: votingPrivateKey,
            identityId: identityId,
            recorded: row.recordedVotingKey
        )
        guard case .sameKey = read.slot else {
            return MasternodeRefusedLoadRecord(recorded: false, storedKeyUnreadable: read.storedKeyUnreadable)
        }
        let outcome = MasternodeVotingKeyCheck.invalid(message: message)
            .outcome(votingAddress: votingAddress, slot: read.slot)
        guard let record = outcome.record else { return nothing }
        row.recordedVotingKey = record
        try Self.save(modelContext)
        return MasternodeRefusedLoadRecord(recorded: true, storedKeyUnreadable: false)
    }

    /// What this Keychain's voting key slot for `identityId` holds compared
    /// with `enteredKey`, the fact Rust's rules take
    /// (``MasternodeVotingKeyCheck/outcome(votingAddress:slot:)``), and
    /// whether the stored key could not be read. The keys are compared by
    /// SHA-256 digest, so no copy of the stored key outlives the read.
    /// `recorded` is what the identity's row records for its voting key, if
    /// any, passed on for a slot holding the same key.
    ///
    /// A stored key that cannot be read is not known to be the entered one:
    /// it is reported as a different key, the conservative fact (Rust records
    /// nothing on a different key), with `storedKeyUnreadable` set so the
    /// host can say so.
    public func votingKeySlot(
        holding enteredKey: Data,
        identityId: Data,
        recorded: MasternodeRecordedVotingKey?
    ) -> (slot: MasternodeVotingKeySlot, storedKeyUnreadable: Bool) {
        let storedDigest: Data
        switch readSpecialKey(identityId: identityId, keyType: .voting) {
        case .success(nil):
            return (.empty, false)
        case .success(let stored?):
            storedDigest = Data(SHA256.hash(data: stored))
        case .failure:
            return (.differentKey, true)
        }
        guard storedDigest == Data(SHA256.hash(data: enteredKey)) else {
            return (.differentKey, false)
        }
        return (.sameKey(recorded: recorded), false)
    }

    /// Insert the loaded identity's row, or update the fields a load owns on
    /// `existing`. Does not save.
    private static func writeLoadedRow(
        _ loaded: MasternodeVotingLoadedIdentity,
        existing: PersistentIdentity?,
        balance: Int64,
        fetchedKeys: [PersistentPublicKey],
        proTxHash: Data,
        identityType: IdentityType,
        network: Network,
        alias: String?,
        in modelContext: ModelContext
    ) -> PersistentIdentity {
        let row: PersistentIdentity
        if let existing {
            // A wallet that holds this identity is the only writer of its
            // balance and key rows (its proved refresh never lets an older
            // answer undo a newer one); a load leaves both alone.
            if existing.wallet == nil {
                existing.balance = balance
                existing.mergeFetchedPublicKeys(fetchedKeys)
            }
            if let alias {
                existing.alias = alias
            }
            // A loaded identity is tracked on this device.
            existing.isLocal = true
            existing.identityType = identityType.rawValue
            existing.lastUpdated = Date()
            row = existing
        } else {
            row = PersistentIdentity(
                identityId: loaded.identityId,
                balance: balance,
                revision: 0,
                isLocal: true,
                alias: alias,
                identityType: identityType,
                network: network
            )
            modelContext.insert(row)
            ContractIdentityLinker.linkIdentityToOwnedContracts(identity: row, modelContext: modelContext)
            row.mergeFetchedPublicKeys(fetchedKeys)
        }
        row.masternodeProTxHash = proTxHash
        row.masternodeRole = loaded.role
        return row
    }

    /// Saves `modelContext`; a failed save rolls it back and throws, so its
    /// unsaved writes never reach the store later.
    private static func save(_ modelContext: ModelContext) throws {
        do {
            try modelContext.save()
        } catch {
            modelContext.rollback()
            throw error
        }
    }

    /// The row of `identityId` on any network, `nil` when none is stored.
    private static func storedRow(of identityId: Data, in modelContext: ModelContext) throws -> PersistentIdentity? {
        let target = identityId
        return try modelContext.fetch(
            FetchDescriptor<PersistentIdentity>(predicate: #Predicate { $0.identityId == target })
        ).first
    }

    /// The identity JSON's `balance` (the shape ``SDK/identityGet(identityId:)``
    /// returns): a JSON number that is an exact integer from 0 to `Int64.max`,
    /// or a decimal string of one.
    ///
    /// - Throws: ``SDKError/serializationError(_:)`` for a balance that is
    ///   missing, not a number or decimal string, a boolean, fractional,
    ///   negative or above `Int64.max`: an unreadable balance is never
    ///   stored as 0 or as a wrapped value.
    private static func balance(of identity: [String: Any]) throws -> Int64 {
        guard let balance = exactBalance(identity["balance"]) else {
            throw SDKError.serializationError(
                "This identity's balance could not be read from the response, so nothing was saved. Load it again."
            )
        }
        return balance
    }

    private static func exactBalance(_ value: Any?) -> Int64? {
        switch value {
        case let text as String:
            // Decimal digits with an optional sign; anything else is nil.
            guard let balance = Int64(text), balance >= 0 else { return nil }
            return balance
        case let decimal as NSDecimalNumber:
            // An integral decimal prints with no fraction and no exponent.
            guard let balance = Int64(decimal.stringValue), balance >= 0 else { return nil }
            return balance
        case let number as NSNumber:
            // JSON `true` and `false` parse as NSNumber too.
            guard CFGetTypeID(number) != CFBooleanGetTypeID() else { return nil }
            switch UInt8(bitPattern: number.objCType.pointee) {
            case UInt8(ascii: "c"), UInt8(ascii: "s"), UInt8(ascii: "i"), UInt8(ascii: "l"), UInt8(ascii: "q"):
                let balance = number.int64Value
                return balance >= 0 ? balance : nil
            case UInt8(ascii: "C"), UInt8(ascii: "S"), UInt8(ascii: "I"), UInt8(ascii: "L"), UInt8(ascii: "Q"):
                let balance = number.uint64Value
                return balance <= UInt64(Int64.max) ? Int64(balance) : nil
            case UInt8(ascii: "f"), UInt8(ascii: "d"):
                let balance = number.doubleValue
                // 2^63 is the least double above Int64.max.
                guard balance >= 0, balance < 9_223_372_036_854_775_808.0,
                      balance.rounded(.towardZero) == balance else { return nil }
                return Int64(balance)
            default:
                return nil
            }
        default:
            return nil
        }
    }

    /// The reason a check carries; empty for a valid one.
    private static func reason(of check: MasternodeVotingKeyCheck) -> String {
        switch check {
        case .valid: return ""
        case .invalid(let message), .undetermined(let message): return message
        }
    }
}

extension PersistentIdentity {
    /// Once the voting key with `votingAddress` is stored for `identityId`
    /// and was checked (`check`), record on the other rows on `network` of
    /// the masternode `proTxHash` that name a voting key what Rust says for
    /// theirs (``MasternodeVotingKeyCheck/siblingRecord(votingAddress:sibling:)``):
    /// a valid record of a different key becomes undetermined, so it is
    /// checked again before it votes. A rotation gives each voting address its
    /// own voter identity, so one masternode can have several rows here.
    /// Does not save.
    ///
    /// - Throws: The store's error when the rows cannot be read; nothing is
    ///   written then.
    public static func recordSiblingVotingKeyChecks(
        ofMasternode proTxHash: Data,
        except identityId: Data,
        network: Network,
        check: MasternodeVotingKeyCheck,
        votingAddress: MasternodeVotingKeyAddress,
        in modelContext: ModelContext
    ) throws {
        let masternode: Data? = proTxHash
        let siblings = try modelContext.fetch(
            FetchDescriptor<PersistentIdentity>(predicate: #Predicate { $0.masternodeProTxHash == masternode })
        )
        for sibling in siblings
        where sibling.identityId != identityId && sibling.network == network
            && sibling.votingPrivateKeyIdentifier != nil {
            if let record = check.siblingRecord(votingAddress: votingAddress, sibling: sibling.recordedVotingKey) {
                sibling.recordedVotingKey = record
            }
        }
    }
}
