import DashSDKFFI
import Foundation
import SwiftData

/// What a save did to the stored contract. Rust decides it
/// (`plan_contract_save`); the raw values are the names Rust writes.
public enum DataContractSaveChange: String, Decodable, Sendable {
    /// The contract was not stored; it is now.
    case added
    /// A newer version replaced the stored one.
    case updated
    /// The stored version is the fetched one; its rows were written again.
    case unchanged
    /// The stored version is newer than the fetched one (the node is behind)
    /// and was kept.
    case keptNewer
}

/// The row a save left in the store, and what the save did to it.
public struct SavedDataContract {
    /// The row, in the model context the caller passed.
    public let contract: PersistentDataContract
    public let change: DataContractSaveChange
}

extension SDK {
    /// Fetch the data contract `id` (base58) and save it with its tokens and
    /// document types, for this SDK's network. The Kotlin SDK's
    /// `Sdk.saveDataContract`.
    ///
    /// Saving a contract that is already stored brings it up to date and adds
    /// no second row. The stored row keeps its name, creation date and
    /// documents, and its tokens keep their paused status, balances and
    /// history. A stored version newer than the fetched one is kept
    /// (``DataContractSaveChange/keptNewer``).
    ///
    /// The contract is put in the SDK's context (``loadKnownContracts(_:)``)
    /// before any row is written, and the rows are saved together, so a
    /// failure of either stores nothing. A failure to store leaves the
    /// contract in the SDK's context: it is the one Platform proved, stored
    /// or not. When the stored version is kept, that one is put in the
    /// context, unless its row holds no serialization
    /// (``PersistentDataContract/binarySerialization`` is `nil`): then nothing
    /// is put in the context, and a save that fetches that version or a newer
    /// one stores it. Nothing pending in `modelContext` is saved or discarded,
    /// and the saved rows are visible there on return.
    ///
    /// One failure comes after the save: the rows are stored but could not be
    /// read again in `modelContext` (`SDKError.internalError`, whose message
    /// says so). Saving again reads them.
    ///
    /// - Parameters:
    ///   - name: The name to store a new contract under; `nil` or blank for
    ///     one made from its first document type, its token or its id.
    ///   - minimumVersion: The version the caller knows Platform holds, such
    ///     as that of an update just confirmed: an older answer is refused.
    /// - Throws: `SDKError.notFound` when Platform holds no such contract;
    ///   any other `SDKError` when `id` is not a base58 32-byte identifier,
    ///   the fetch fails or the SDK's context refuses the contract;
    ///   `PlatformWalletError.invalidParameter` when the answer is older than
    ///   `minimumVersion` or the contract is stored for another network (the
    ///   store keeps one row per contract id); or the store's own error.
    @MainActor
    public func saveDataContract(
        id: String,
        name: String? = nil,
        minimumVersion: UInt32 = 0,
        in modelContext: ModelContext
    ) async throws -> SavedDataContract {
        guard let contractId = Data.identifier(fromBase58: id), contractId.count == 32 else {
            throw SDKError.invalidParameter("id is not a base58 32-byte identifier")
        }
        let fetched = try await dataContractGetWithSerialization(id: id)
        return try DataContractStore.save(
            fetched,
            contractId: contractId,
            network: network,
            name: name,
            minimumVersion: minimumVersion,
            in: modelContext
        ) { serialization in
            try loadKnownContracts([(id: id, data: serialization)])
        }
    }
}

/// Writes fetched data contracts to the SwiftData store.
public enum DataContractStore {
    /// ``SDK/saveDataContract(id:name:minimumVersion:in:)`` for a contract the
    /// caller already holds, such as the one a confirmed token configuration
    /// update returns (``TokenConfigUpdateOutcome/applied(contractJSON:serialization:)``).
    /// Writes the store only: no network call, and nothing is put in an SDK's
    /// context. The Kotlin SDK's `DashDatabase.storeDataContract`.
    ///
    /// - Parameters:
    ///   - contractId: The 32-byte id `fetched` must have.
    ///   - network: The network `fetched` came from.
    @MainActor
    public static func save(
        _ fetched: DataContractWithSerialization,
        contractId: Data,
        network: Network,
        name: String? = nil,
        in modelContext: ModelContext
    ) throws -> SavedDataContract {
        try save(
            fetched,
            contractId: contractId,
            network: network,
            name: name,
            minimumVersion: 0,
            in: modelContext
        ) { _ in }
    }

    /// The save behind both public calls. `register` gets the serialization of
    /// the contract the store ends up with, once Rust accepts the fetched one
    /// and before any row is written; a throw from it leaves the store as it
    /// was.
    ///
    /// The rows are written in a context of their own on
    /// `modelContext.container`, saved once at the end. A failure drops that
    /// context, so nothing pending in `modelContext` (the caller's, usually
    /// the app's main context) is saved or discarded.
    @MainActor
    static func save(
        _ fetched: DataContractWithSerialization,
        contractId: Data,
        network: Network,
        name: String?,
        minimumVersion: UInt32,
        in modelContext: ModelContext,
        register: (Data) throws -> Void
    ) throws -> SavedDataContract {
        // Dropped unsaved on any throw below.
        let context = ModelContext(modelContext.container)
        context.autosaveEnabled = false
        let stored = try context.fetch(
            FetchDescriptor<PersistentDataContract>(predicate: #Predicate { $0.id == contractId })
        ).first
        let plan = try ContractSavePlan.make(
            contractJSON: fetched.json,
            contractId: contractId,
            stored: stored,
            network: network,
            minimumVersion: minimumVersion
        )

        if let stored, plan.change == .keptNewer {
            // The SDK's context gets the version this device goes on using,
            // not the older one the node answered with.
            if let serialization = stored.binarySerialization {
                try register(serialization)
            }
            stored.updateLastAccessed()
        } else {
            let json = Data(fetched.json.utf8)
            guard let contractData = try JSONSerialization.jsonObject(with: json) as? [String: Any] else {
                throw SDKError.serializationError("The contract is not a JSON object")
            }
            if let serialization = fetched.binarySerialization {
                try register(serialization)
            }

            let row: PersistentDataContract
            if let stored {
                row = stored
            } else {
                let given = name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                row = PersistentDataContract(
                    id: contractId,
                    name: given.isEmpty ? plan.defaultName : given,
                    serializedContract: json,
                    network: network
                )
                context.insert(row)
            }
            try write(
                contractData,
                json: json,
                serialization: fetched.binarySerialization,
                to: row,
                in: context
            )
        }
        try context.save()
        return SavedDataContract(
            contract: try reloadRows(ofContractWithId: contractId, in: modelContext),
            change: plan.change
        )
    }

    /// Write the contract's definition over `row`: the contract as sent, its
    /// tokens and document types, its description and keywords, and the links
    /// to its owner when that identity is stored too and to the documents that
    /// were stored before it.
    private static func write(
        _ contractData: [String: Any],
        json: Data,
        serialization: Data?,
        to row: PersistentDataContract,
        in context: ModelContext
    ) throws {
        let now = Date()
        row.serializedContract = json
        row.binarySerialization = serialization
        row.lastAccessedAt = now
        row.lastUpdated = now
        row.lastSyncedAt = now
        try DataContractParser.parseDataContract(
            contractData: contractData,
            contractId: row.id,
            modelContext: context
        )
        row.contractDescription = contractData["description"] as? String
        let documents = contractData["documentSchemas"] as? [String: Any]
            ?? contractData["documents"] as? [String: Any]
            ?? [:]
        row.schema = documents
        row.documentTypesList = documents.keys.sorted()
        // Sets `hasTokens` too.
        let tokens = contractData["tokens"] as? [String: Any] ?? [:]
        row.tokenConfigurations = tokens.isEmpty ? nil : tokens
        writeKeywords(contractData["keywords"] as? [String] ?? [], to: row, in: context)
        ContractIdentityLinker.linkContractToOwner(contract: row, modelContext: context)
        let contractId = row.idBase58
        let networkRaw = row.networkRaw
        let documentsBefore = try context.fetch(
            FetchDescriptor<PersistentDocument>(
                predicate: #Predicate { $0.contractId == contractId && $0.networkRaw == networkRaw }
            )
        )
        for document in documentsBefore where document.dataContract == nil {
            document.dataContract = row
            document.documentType_relation = document.documentTypeRow
        }
    }

    /// Make `keywords` the row's keywords. One the contract still has keeps
    /// its row (the id is the contract id and the keyword, unique); the others
    /// are deleted and the new ones inserted.
    ///
    /// Keywords are matched by their UTF-8 bytes, as Platform compares them.
    /// Swift `String` equality treats canonically equivalent spellings
    /// (`caf\u{E9}` and `cafe\u{301}`) as equal, which would keep a replaced
    /// keyword's row or drop one of two distinct keywords.
    private static func writeKeywords(
        _ keywords: [String],
        to row: PersistentDataContract,
        in context: ModelContext
    ) {
        var fetchedBytes = Set<Data>()
        let fetched = keywords.filter { fetchedBytes.insert(Data($0.utf8)).inserted }
        let storedRows = row.keywordRelations
        let kept = storedRows.filter { fetchedBytes.contains(Data($0.keyword.utf8)) }
        let keptBytes = Set(kept.map { Data($0.keyword.utf8) })
        let added = fetched
            .filter { !keptBytes.contains(Data($0.utf8)) }
            .map { PersistentKeyword(keyword: $0, contractId: row.idBase58) }
        for stale in storedRows where !fetchedBytes.contains(Data(stale.keyword.utf8)) {
            context.delete(stale)
        }
        for keyword in added {
            context.insert(keyword)
        }
        row.keywordRelations = kept + added
    }

    /// Fetch the contract's row, keywords, tokens, document types (with their
    /// indexes and properties) and documents again in `modelContext`. A context does
    /// not take in another context's save by itself: the rows it already
    /// holds keep their old values, and can still point at rows the save
    /// deleted, until a fetch reads them from the store. A fetch leaves the
    /// context's pending edits alone.
    ///
    /// The contract is saved by then: a throw means only those copies are
    /// stale, and saving it again reads them again.
    private static func reloadRows(
        ofContractWithId contractId: Data,
        in modelContext: ModelContext
    ) throws -> PersistentDataContract {
        do {
            var contract = FetchDescriptor<PersistentDataContract>(predicate: #Predicate { $0.id == contractId })
            contract.relationshipKeyPathsForPrefetching = [\.keywordRelations, \.tokens, \.documentTypes]
            let row = try modelContext.fetch(contract).first
            var documentTypes = FetchDescriptor<PersistentDocumentType>(
                predicate: #Predicate { $0.contractId == contractId }
            )
            documentTypes.relationshipKeyPathsForPrefetching = [\.indices, \.propertiesList]
            _ = try modelContext.fetch(documentTypes)
            let contractIdBase58 = contractId.toBase58String()
            var documents = FetchDescriptor<PersistentDocument>(
                predicate: #Predicate { $0.contractId == contractIdBase58 }
            )
            documents.relationshipKeyPathsForPrefetching = [\.dataContract, \.documentType_relation]
            _ = try modelContext.fetch(documents)
            guard let row else {
                throw SDKError.notFound("no row under its id")
            }
            return row
        } catch {
            throw SDKError.internalError(
                "Contract \(contractId.toBase58String()) was saved, but could not be read again: "
                    + error.localizedDescription
            )
        }
    }
}

/// What Rust says to do with a fetched contract.
struct ContractSavePlan: Decodable, Equatable {
    let change: DataContractSaveChange
    /// The name to store a new row under when the caller gave none.
    let defaultName: String

    /// Decode the JSON `platform_wallet_plan_contract_save` writes.
    static func decode(fromJSON json: String) throws -> ContractSavePlan {
        do {
            return try JSONDecoder().decode(ContractSavePlan.self, from: Data(json.utf8))
        } catch {
            throw PlatformWalletError.deserialization("Failed to decode the contract save plan: \(error)")
        }
    }

    /// Ask Rust's `plan_contract_save` (via
    /// `platform_wallet_plan_contract_save`) what saving `contractJSON` over
    /// `stored` does. It owns the version, network and default name rules.
    ///
    /// - Throws: `PlatformWalletError.invalidParameter` for a contract that
    ///   must not be stored; its message is meant to be shown as is.
    static func make(
        contractJSON: String,
        contractId: Data,
        stored: PersistentDataContract?,
        network: Network,
        minimumVersion: UInt32
    ) throws -> ContractSavePlan {
        // `withCString` would hand Rust the text cut at the NUL.
        try KeyDerivation.requireNoNUL(contractJSON, "Contract JSON")

        // Receives an owned JSON C string on success; freed with
        // `platform_wallet_string_free` on every path.
        var planJsonPtr: UnsafeMutablePointer<CChar>? = nil
        defer { if let p = planJsonPtr { platform_wallet_string_free(p) } }

        // Rust reads both borrowed pointers synchronously, inside their
        // scopes.
        let result = try contractJSON.withCString { jsonPtr in
            try contractId.withFFIBytes { idPtr in
                platform_wallet_plan_contract_save(
                    jsonPtr,
                    idPtr,
                    stored != nil,
                    UInt32(clamping: stored?.version ?? 0),
                    stored?.networkRaw == network.rawValue,
                    minimumVersion,
                    &planJsonPtr
                )
            }
        }

        try result.check()
        // On success the Rust side always writes the JSON; a null pointer is
        // an FFI contract violation.
        guard let jsonPtr = planJsonPtr else {
            throw PlatformWalletError.walletOperation("plan_contract_save returned no plan JSON")
        }
        return try decode(fromJSON: String(cString: jsonPtr))
    }
}
