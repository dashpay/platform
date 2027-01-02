import Foundation

/// The Swift half of the React Native module `DashSdkContracts` (the
/// contracts area: data contracts, documents, contract moderation, private
/// document entries, GroveDB path elements), for its Objective-C++ class only
/// (`ios/DashSdkContracts.mm`); hosts call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkContracts.ts` first (`DashSdkContractsObject` and
/// `DashSdkContractsMarshal` for this area's fields), then makes one SDK call
/// on the main actor and converts the result. A call on a manager finds it
/// with `DashSdkCalls.entry`, whichever `DashSdk` instance opened it.
///
/// Where the Swift SDK hands over JSON it parsed (`[String: Any]`), the
/// result crosses as that JSON's text; where it hands over a typed result of
/// a JSON payload (a count, a sum, path elements), that payload is written
/// back as the JSON text the Kotlin SDK passes on.
@objc(DashSdkContractsImpl)
public final class DashSdkContractsImpl: NSObject, Sendable {
    @objc public override init() {
        super.init()
    }

    /// The module is going away. It holds nothing per module instance or
    /// per manager.
    @objc public func invalidate() {}

    /// A manager id and a wallet id, as `DashSdkCalls.managerAndWallet` reads them.
    private typealias Ids = (manager: String, wallet: Data)

    /// The signer of the wallet calls that sign: the identity keys the SDK
    /// keeps in the Keychain for this manager's store and network.
    ///
    /// Rust holds an unretained pointer to the signer for the whole SDK
    /// call, and some SDK wrappers (`createDataContract`) leave keeping it
    /// alive to the caller. Every call site therefore binds it to a name and
    /// ends with `defer { withExtendedLifetime(signer) {} }`, which keeps it
    /// until the awaited call has returned.
    @MainActor
    private static func signer(_ entry: DashSdkManagerEntry) -> KeychainSigner {
        KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    /// The SDK of the open manager `managerId` names.
    @MainActor
    private static func sdk(_ managerId: String) throws -> SDK {
        try DashSdkCalls.entry(managerId).sdk
    }

    /// The manager id argument.
    private static func manager(_ managerId: Any?) throws -> String {
        try DashSdkArguments.string(managerId, "managerId")
    }

    /// The contract sections every create, preview and update reads.
    private struct ContractSections: Sendable {
        let owner: Data
        let documents: String
        let tokens: String?
        let groups: String?
        let keywords: String?
        let description: String?
        let config: String?

        init(_ args: DashSdkContractsObject) throws {
            owner = try args.id("ownerIdentityId")
            documents = try args.string("documentSchemasJson")
            tokens = try args.optionalString("tokenSchemasJson")
            groups = try args.optionalString("groupsJson")
            keywords = try args.optionalString("keywordsJson")
            description = try args.optionalString("description")
            config = try args.optionalString("contractConfigJson")
        }
    }

    /// A document by its 32-byte ids, as the transitions read it.
    private struct DocumentRef: Sendable {
        let contract: Data
        let type: String
        let document: Data

        init(_ args: DashSdkContractsObject) throws {
            contract = try args.id("contractId")
            type = try args.string("documentType")
            document = try args.id("documentId")
        }
    }

    /// The fields of `DocumentAggregateArgs` (and the `property` of a sum).
    private struct Aggregate: Sendable {
        let contract: String
        let type: String
        let property: String?
        let whereJSON: String?
        let orderBy: String?
        let groupBy: String?
        let limit: Int64?

        init(_ args: DashSdkContractsObject, property needsProperty: Bool) throws {
            contract = try args.string("contractId")
            type = try args.string("documentType")
            property = needsProperty ? try args.string("property") : nil
            whereJSON = try args.optionalString("where")
            orderBy = try args.optionalString("orderBy")
            groupBy = try args.optionalString("groupBy")
            limit = try args.optionalInt64("limit")
        }
    }

    // MARK: - Data contracts

    @objc(fetchDataContract:contractId:resolve:reject:)
    public func fetchDataContract(
        _ managerId: Any?, contractId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), contract: try DashSdkArguments.string(contractId, "contractId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let json = try await Self.sdk(input.manager).dataContractGetOffMain(id: input.contract)
            return try DashSdkContractsMarshal.jsonText(json)
        }
    }

    /// `SDK.dataContractGetWithSerialization(id:)`, as
    /// `{"json": <JSON text>, "serialization": <hex> | null}`. A contract
    /// Platform does not hold rejects (`SDKError.notFound`), as on Android.
    @objc(fetchDataContractWithSerialization:contractId:resolve:reject:)
    public func fetchDataContractWithSerialization(
        _ managerId: Any?, contractId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), contract: try DashSdkArguments.string(contractId, "contractId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let fetched = try await Self.sdk(input.manager).dataContractGetWithSerialization(id: input.contract)
            return [
                "json": fetched.json,
                "serialization": DashSdkMarshal.orNull(fetched.binarySerialization.map(DashSdkMarshal.hex)),
            ] as [String: Any]
        }
    }

    @objc(loadKnownContracts:contracts:resolve:reject:)
    public func loadKnownContracts(
        _ managerId: Any?, contracts: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contracts: try DashSdkContractsMarshal.objects(contracts, "contracts").map {
                 (id: try $0.string("contractId"), data: try $0.bytes("serialization"))
             })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try Self.sdk(input.manager).loadKnownContracts(input.contracts)
            return nil
        }
    }

    /// `SDK.saveDataContract(id:name:minimumVersion:in:)` into the manager's
    /// main context, as SwiftExampleApp passes its main `ModelContext`.
    @objc(saveDataContract:contractId:options:resolve:reject:)
    public func saveDataContract(
        _ managerId: Any?, contractId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                contract: try DashSdkArguments.string(contractId, "contractId"),
                name: try given?.optionalString("name"),
                minimumVersion: try given?.optionalNumber("minimumVersion"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            // `minimumVersion` left out is the SDK's own default, 0.
            let saved = try await entry.sdk.saveDataContract(
                id: input.contract, name: input.name, minimumVersion: input.minimumVersion ?? 0,
                in: entry.modelContainer.mainContext)
            return DashSdkContractsMarshal.savedContract(saved)
        }
    }

    @objc(fetchDataContractHistory:contractId:options:resolve:reject:)
    public func fetchDataContractHistory(
        _ managerId: Any?, contractId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                contract: try DashSdkArguments.string(contractId, "contractId"),
                limit: try given?.optionalNumber("limit"),
                offset: try given?.optionalNumber("offset"),
                startAtMs: try given?.optionalUInt64("startAtMs"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entries = try await Self.sdk(input.manager).dataContractGetHistory(
                id: input.contract, limit: input.limit, offset: input.offset, startAtMs: input.startAtMs)
            return try DashSdkContractsMarshal.jsonText(entries)
        }
    }

    @objc(fetchDataContracts:contractIds:resolve:reject:)
    public func fetchDataContracts(
        _ managerId: Any?, contractIds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             ids: try DashSdkContractsMarshal.strings(contractIds, "contractIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let contracts = try await Self.sdk(input.manager).dataContractGetMultiple(ids: input.ids)
            return try DashSdkContractsMarshal.jsonText(contracts)
        }
    }

    @objc(fetchDataContractsByRange:options:resolve:reject:)
    public func fetchDataContractsByRange(
        _ managerId: Any?, options: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                limit: try given?.optionalNumber("limit"),
                startAfter: try given?.optionalString("startAfter"),
                startAt: try given?.optionalString("startAt"),
                idsOnly: try given?.optionalBool("idsOnly"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // `idsOnly` left out is the SDK's own default, `false`.
            let page = try await Self.sdk(input.manager).getDataContractsByRange(
                limit: input.limit, startAfter: input.startAfter, startAt: input.startAt,
                idsOnly: input.idsOnly ?? false)
            return try DashSdkContractsMarshal.jsonText(page)
        }
    }

    @objc(getTokenContractInfo:tokenId:resolve:reject:)
    public func getTokenContractInfo(
        _ managerId: Any?, tokenId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), token: try DashSdkArguments.string(tokenId, "tokenId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let info = try await Self.sdk(input.manager).getTokenContractInfo(tokenId: input.token)
            return try DashSdkContractsMarshal.jsonText(info)
        }
    }

    @objc(documentPropertyConstraints:serializedContract:documentType:resolve:reject:)
    public func documentPropertyConstraints(
        _ managerId: Any?, serializedContract: Any?, documentType: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.bytes(
                 try DashSdkArguments.string(serializedContract, "serializedContract"), "serializedContract"),
             type: try DashSdkArguments.string(documentType, "documentType"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try Self.sdk(input.manager)
                .documentPropertyConstraints(serializedContract: input.contract, documentType: input.type)
                .map(DashSdkContractsMarshal.propertyConstraint)
        }
    }

    @objc(checkDocumentPropertyConstraints:args:resolve:reject:)
    public func checkDocumentPropertyConstraints(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject(args, "args")
            return (
                manager: try Self.manager(managerId),
                contract: try given.bytes("serializedContract"),
                type: try given.string("documentType"),
                properties: try given.string("propertiesJson"),
                owner: try given.id("ownerId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkContractsMarshal.violation(
                try Self.sdk(input.manager).checkDocumentPropertyConstraints(
                    serializedContract: input.contract, documentType: input.type,
                    propertiesJSON: input.properties, ownerId: input.owner))
        }
    }

    @objc(documentActionFeeQuote:args:resolve:reject:)
    public func documentActionFeeQuote(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject(args, "args")
            let action = try given.string("action")
            guard let feeAction = DocumentFeeAction(rawValue: action) else {
                let names = DocumentFeeAction.allCases.map { "\"\($0.rawValue)\"" }.joined(separator: ", ")
                throw DashSdkBridgeError("args.action must be one of \(names)")
            }
            return (
                manager: try Self.manager(managerId),
                contract: try given.bytes("serializedContract"),
                type: try given.string("documentType"),
                action: feeAction,
                feeMultiplier: try DashSdkBatchMarshal.feeMultiplier(given.object("feeMultiplier").batchArgs))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkContractsMarshal.actionFeeQuote(
                try Self.sdk(input.manager).documentActionFeeQuote(
                    serializedContract: input.contract, documentType: input.type,
                    action: input.action, feeMultiplier: input.feeMultiplier))
        }
    }

    @objc(splitDataContractUpdateSource:resolve:reject:)
    public func splitDataContractUpdateSource(
        _ text: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let source = DashSdkCalls.read(reject, { try DashSdkArguments.string(text, "text") }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkContractsMarshal.updateSource(try DataContractUpdateSource.split(source))
        }
    }

    /// The arguments of `createDataContract` and its `...WithWaitResult` sibling.
    private static func createContractInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), sections: ContractSections)
    {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (ids: ids, sections: try ContractSections(try DashSdkContractsObject(args, "args")))
    }

    @objc(createDataContract:walletId:args:resolve:reject:)
    public func createDataContract(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createContractInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let id = try await DashSdkCalls.wallet(entry, input.ids.wallet).createDataContract(
                ownerIdentityId: input.sections.owner, documentSchemasJSON: input.sections.documents,
                tokenSchemasJSON: input.sections.tokens, groupsJSON: input.sections.groups,
                keywordsJSON: input.sections.keywords, description: input.sections.description,
                contractConfigJSON: input.sections.config, signer: signer)
            return DashSdkMarshal.hex(id)
        }
    }

    @objc(createDataContractWithWaitResult:walletId:args:resolve:reject:)
    public func createDataContractWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createContractInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).createDataContractWithWaitResult(
                ownerIdentityId: input.sections.owner, documentSchemasJSON: input.sections.documents,
                tokenSchemasJSON: input.sections.tokens, groupsJSON: input.sections.groups,
                keywordsJSON: input.sections.keywords, description: input.sections.description,
                contractConfigJSON: input.sections.config, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value), evidence: written.evidence)
        }
    }

    @objc(previewDataContractUpdate:walletId:args:resolve:reject:)
    public func previewDataContractUpdate(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkContractsObject(args, "args")
            return (ids: ids, contract: try given.id("contractId"), sections: try ContractSections(given))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let s = input.sections
            let preview = try await DashSdkCalls.wallet(entry, input.ids.wallet).previewDataContractUpdate(
                ownerIdentityId: s.owner, contractId: input.contract, documentSchemasJSON: s.documents,
                tokenSchemasJSON: s.tokens, groupsJSON: s.groups, keywordsJSON: s.keywords,
                description: s.description, contractConfigJSON: s.config)
            return DashSdkContractsMarshal.updatePreview(preview)
        }
    }

    /// The arguments of `updateDataContract` and its `...WithWaitResult` sibling.
    private static func updateContractInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), contract: Data, sections: ContractSections, expected: UInt32?)
    {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: ids, contract: try given.id("contractId"), sections: try ContractSections(given),
            expected: try given.optionalNumber("expectedCurrentVersion"))
    }

    @objc(updateDataContract:walletId:args:resolve:reject:)
    public func updateDataContract(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.updateContractInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let id = try await DashSdkCalls.wallet(entry, input.ids.wallet).updateDataContract(
                ownerIdentityId: input.sections.owner, contractId: input.contract,
                documentSchemasJSON: input.sections.documents, tokenSchemasJSON: input.sections.tokens,
                groupsJSON: input.sections.groups, keywordsJSON: input.sections.keywords,
                description: input.sections.description, contractConfigJSON: input.sections.config,
                expectedCurrentVersion: input.expected, signer: signer)
            return DashSdkMarshal.hex(id)
        }
    }

    @objc(updateDataContractWithWaitResult:walletId:args:resolve:reject:)
    public func updateDataContractWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.updateContractInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).updateDataContractWithWaitResult(
                ownerIdentityId: input.sections.owner, contractId: input.contract,
                documentSchemasJSON: input.sections.documents, tokenSchemasJSON: input.sections.tokens,
                groupsJSON: input.sections.groups, keywordsJSON: input.sections.keywords,
                description: input.sections.description, contractConfigJSON: input.sections.config,
                expectedCurrentVersion: input.expected, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value), evidence: written.evidence)
        }
    }

    // MARK: - Documents: reads

    @objc(queryDocuments:args:resolve:reject:)
    public func queryDocuments(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject(args, "args")
            return (
                manager: try Self.manager(managerId),
                contract: try given.string("contractId"),
                type: try given.string("documentType"),
                whereJSON: try given.optionalString("where"),
                orderBy: try given.optionalString("orderBy"),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let page = try await Self.sdk(input.manager).documentList(
                dataContractId: input.contract, documentType: input.type, whereClause: input.whereJSON,
                orderByClause: input.orderBy, limit: input.limit, startAfter: input.startAfter)
            return try DashSdkContractsMarshal.jsonText(page)
        }
    }

    @objc(fetchDocument:contractId:documentType:documentId:resolve:reject:)
    public func fetchDocument(
        _ managerId: Any?, contractId: Any?, documentType: Any?, documentId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.string(contractId, "contractId"),
             type: try DashSdkArguments.string(documentType, "documentType"),
             document: try DashSdkArguments.string(documentId, "documentId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let document = try await Self.sdk(input.manager).documentGet(
                dataContractId: input.contract, documentType: input.type, documentId: input.document)
            return try DashSdkContractsMarshal.jsonText(document)
        }
    }

    @objc(fetchDocumentHistory:args:resolve:reject:)
    public func fetchDocumentHistory(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject(args, "args")
            return (
                manager: try Self.manager(managerId),
                contract: try given.string("contractId"),
                type: try given.string("documentType"),
                document: try given.string("documentId"),
                filter: try given.optionalObject("filter").map(DashSdkContractsMarshal.historyFilter),
                limit: try given.optionalNumber("limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try Self.sdk(input.manager)
            let page: [String: Any]
            if let filter = input.filter {
                page = try await sdk.documentGetHistory(
                    dataContractId: input.contract, documentType: input.type, documentId: input.document,
                    filter: filter, limit: input.limit)
            } else {
                page = try await sdk.documentGetHistory(
                    dataContractId: input.contract, documentType: input.type, documentId: input.document,
                    limit: input.limit)
            }
            return try DashSdkContractsMarshal.jsonText(page)
        }
    }

    @objc(documentLifecycle:contractId:documentType:documentId:resolve:reject:)
    public func documentLifecycle(
        _ managerId: Any?, contractId: Any?, documentType: Any?, documentId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.string(contractId, "contractId"),
             type: try DashSdkArguments.string(documentType, "documentType"),
             document: try DashSdkArguments.string(documentId, "documentId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkContractsMarshal.lifecycle(
                try await Self.sdk(input.manager).documentGetLifecycle(
                    dataContractId: input.contract, documentType: input.type, documentId: input.document))
        }
    }

    @objc(countDocuments:args:resolve:reject:)
    public func countDocuments(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             args: try Aggregate(try DashSdkContractsObject(args, "args"), property: false))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let a = input.args
            // `limit` left out is the SDK's own default, -1 (the server's).
            let result = try await Self.sdk(input.manager).documentCount(
                dataContractId: a.contract, documentType: a.type, whereJSON: a.whereJSON,
                orderByJSON: a.orderBy, groupByJSON: a.groupBy, limit: a.limit ?? -1)
            return try DashSdkContractsMarshal.countJSON(result)
        }
    }

    @objc(sumDocuments:args:resolve:reject:)
    public func sumDocuments(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             args: try Aggregate(try DashSdkContractsObject(args, "args"), property: true))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let a = input.args
            let result = try await Self.sdk(input.manager).documentSum(
                dataContractId: a.contract, documentType: a.type, sumProperty: a.property ?? "",
                whereJSON: a.whereJSON, orderByJSON: a.orderBy, groupByJSON: a.groupBy, limit: a.limit ?? -1)
            return try DashSdkContractsMarshal.sumJSON(result)
        }
    }

    @objc(averageDocuments:args:resolve:reject:)
    public func averageDocuments(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             args: try Aggregate(try DashSdkContractsObject(args, "args"), property: true))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let a = input.args
            let result = try await Self.sdk(input.manager).documentAverage(
                dataContractId: a.contract, documentType: a.type, sumProperty: a.property ?? "",
                whereJSON: a.whereJSON, orderByJSON: a.orderBy, groupByJSON: a.groupBy, limit: a.limit ?? -1)
            return try DashSdkContractsMarshal.averageJSON(result)
        }
    }

    // MARK: - Documents: transitions

    /// The arguments of `createDocument` and its `...WithWaitResult` sibling.
    private static func createDocumentInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), owner: Data, contract: Data, type: String, properties: String,
            maxContestFund: UInt64?,
            fee: DocumentActionFeeAgreement?)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            owner: try given.id("ownerIdentityId"),
            contract: try given.id("contractId"),
            type: try given.string("documentType"),
            properties: try given.string("propertiesJson"),
            maxContestFund: try given.optionalUInt64("maxContestFund"),
            fee: try DashSdkBatchMarshal.actionFeeAgreement(given.batchArgs))
    }

    @objc(createDocument:walletId:args:resolve:reject:)
    public func createDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (_, json) = try await DashSdkCalls.wallet(entry, input.ids.wallet).createDocument(
                ownerIdentityId: input.owner, contractId: input.contract, documentType: input.type,
                propertiesJSON: input.properties, signer: signer, maxContestFund: input.maxContestFund,
                actionFeeAgreement: input.fee)
            return json
        }
    }

    @objc(createDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func createDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.createDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).createDocumentWithWaitResult(
                ownerIdentityId: input.owner, contractId: input.contract, documentType: input.type,
                propertiesJSON: input.properties, signer: signer, maxContestFund: input.maxContestFund,
                actionFeeAgreement: input.fee)
            return DashSdkBatchMarshal.walletWriteResult(
                value: written.value.1, evidence: written.evidence)
        }
    }

    /// The arguments of `replaceDocument` and its `...WithWaitResult` sibling.
    private static func replaceDocumentInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), ref: DocumentRef, owner: Data, properties: String,
            fee: DocumentActionFeeAgreement?)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            ref: try DocumentRef(given),
            owner: try given.id("ownerIdentityId"),
            properties: try given.string("propertiesJson"),
            fee: try DashSdkBatchMarshal.actionFeeAgreement(given.batchArgs))
    }

    @objc(replaceDocument:walletId:args:resolve:reject:)
    public func replaceDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.replaceDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (_, json) = try await DashSdkCalls.wallet(entry, input.ids.wallet).replaceDocument(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, propertiesJSON: input.properties, signer: signer,
                actionFeeAgreement: input.fee)
            return json
        }
    }

    @objc(replaceDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func replaceDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.replaceDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).replaceDocumentWithWaitResult(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, propertiesJSON: input.properties, signer: signer,
                actionFeeAgreement: input.fee)
            return DashSdkBatchMarshal.walletWriteResult(
                value: written.value.1, evidence: written.evidence)
        }
    }

    /// The arguments of `deleteDocument` and its `...WithWaitResult` sibling.
    private static func deleteDocumentInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), ref: DocumentRef, owner: Data,
            fee: DocumentActionFeeAgreement?)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            ref: try DocumentRef(given),
            owner: try given.id("ownerIdentityId"),
            fee: try DashSdkBatchMarshal.actionFeeAgreement(given.batchArgs))
    }

    @objc(deleteDocument:walletId:args:resolve:reject:)
    public func deleteDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.deleteDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let id = try await DashSdkCalls.wallet(entry, input.ids.wallet).deleteDocument(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, signer: signer,
                actionFeeAgreement: input.fee)
            return DashSdkMarshal.hex(id)
        }
    }

    @objc(deleteDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func deleteDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.deleteDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).deleteDocumentWithWaitResult(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, signer: signer,
                actionFeeAgreement: input.fee)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value), evidence: written.evidence)
        }
    }

    @objc(deleteDocumentByValues:walletId:args:resolve:reject:)
    public func deleteDocumentByValues(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject(args, "args")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                ref: try DocumentRef(given),
                owner: try given.id("ownerIdentityId"),
                properties: try given.string("propertiesJson"),
                fee: try DashSdkBatchMarshal.actionFeeAgreement(given.batchArgs))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let id = try await DashSdkCalls.wallet(entry, input.ids.wallet).deleteDocument(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, propertiesJSON: input.properties, signer: signer,
                actionFeeAgreement: input.fee)
            return DashSdkMarshal.hex(id)
        }
    }

    /// The arguments of `eraseDocument` and its `...WithWaitResult` sibling.
    private static func eraseDocumentInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), ref: DocumentRef, submitter: Data)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            ref: try DocumentRef(given),
            submitter: try given.id("submittingIdentityId"))
    }

    @objc(eraseDocument:walletId:args:resolve:reject:)
    public func eraseDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.eraseDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let outcome = try await DashSdkCalls.wallet(entry, input.ids.wallet).eraseDocumentAndObserve(
                submittingIdentityId: input.submitter, contractId: input.ref.contract,
                documentType: input.ref.type, documentId: input.ref.document, signer: signer)
            return DashSdkContractsMarshal.eraseOutcome(outcome)
        }
    }

    /// An erase that submitted nothing gives no steps (`{kind: available,
    /// steps: []}`), which the value explains.
    @objc(eraseDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func eraseDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.eraseDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).eraseDocumentAndObserveWithWaitResult(
                submittingIdentityId: input.submitter, contractId: input.ref.contract,
                documentType: input.ref.type, documentId: input.ref.document, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.eraseOutcome(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `transferDocument` and its `...WithWaitResult` sibling.
    private static func transferDocumentInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), ref: DocumentRef, owner: Data, recipient: Data,
            fee: DocumentActionFeeAgreement?)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            ref: try DocumentRef(given),
            owner: try given.id("ownerIdentityId"),
            recipient: try given.id("recipientId"),
            fee: try DashSdkBatchMarshal.actionFeeAgreement(given.batchArgs))
    }

    @objc(transferDocument:walletId:args:resolve:reject:)
    public func transferDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (_, json) = try await DashSdkCalls.wallet(entry, input.ids.wallet).transferDocument(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, recipientId: input.recipient, signer: signer,
                actionFeeAgreement: input.fee)
            return json
        }
    }

    @objc(transferDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func transferDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).transferDocumentWithWaitResult(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, recipientId: input.recipient, signer: signer,
                actionFeeAgreement: input.fee)
            return DashSdkBatchMarshal.walletWriteResult(
                value: written.value.1, evidence: written.evidence)
        }
    }

    /// The arguments of `setDocumentPrice` and its `...WithWaitResult` sibling.
    private static func setDocumentPriceInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), ref: DocumentRef, owner: Data, price: UInt64,
            fee: DocumentActionFeeAgreement?)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            ref: try DocumentRef(given),
            owner: try given.id("ownerIdentityId"),
            price: try given.uint64("price"),
            fee: try DashSdkBatchMarshal.actionFeeAgreement(given.batchArgs))
    }

    @objc(setDocumentPrice:walletId:args:resolve:reject:)
    public func setDocumentPrice(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.setDocumentPriceInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (_, json) = try await DashSdkCalls.wallet(entry, input.ids.wallet).setDocumentPrice(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, price: input.price, signer: signer,
                actionFeeAgreement: input.fee)
            return json
        }
    }

    @objc(setDocumentPriceWithWaitResult:walletId:args:resolve:reject:)
    public func setDocumentPriceWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.setDocumentPriceInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).setDocumentPriceWithWaitResult(
                ownerIdentityId: input.owner, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, price: input.price, signer: signer,
                actionFeeAgreement: input.fee)
            return DashSdkBatchMarshal.walletWriteResult(
                value: written.value.1, evidence: written.evidence)
        }
    }

    /// The arguments of `purchaseDocument` and its `...WithWaitResult` sibling.
    private static func purchaseDocumentInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), ref: DocumentRef, purchaser: Data, price: UInt64,
            fee: DocumentActionFeeAgreement?)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            ref: try DocumentRef(given),
            purchaser: try given.id("purchaserId"),
            price: try given.uint64("price"),
            fee: try DashSdkBatchMarshal.actionFeeAgreement(given.batchArgs))
    }

    @objc(purchaseDocument:walletId:args:resolve:reject:)
    public func purchaseDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.purchaseDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (_, json) = try await DashSdkCalls.wallet(entry, input.ids.wallet).purchaseDocument(
                purchaserId: input.purchaser, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, price: input.price, signer: signer,
                actionFeeAgreement: input.fee)
            return json
        }
    }

    @objc(purchaseDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func purchaseDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.purchaseDocumentInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).purchaseDocumentWithWaitResult(
                purchaserId: input.purchaser, contractId: input.ref.contract, documentType: input.ref.type,
                documentId: input.ref.document, price: input.price, signer: signer,
                actionFeeAgreement: input.fee)
            return DashSdkBatchMarshal.walletWriteResult(
                value: written.value.1, evidence: written.evidence)
        }
    }

    // MARK: - Contract moderation: reads

    @objc(contractModerationStatus:contractId:identityId:lists:resolve:reject:)
    public func contractModerationStatus(
        _ managerId: Any?, contractId: Any?, identityId: Any?, lists: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.string(contractId, "contractId"),
             identity: try DashSdkArguments.string(identityId, "identityId"),
             lists: try DashSdkArguments.given(lists).map { given in
                 try DashSdkContractsMarshal.strings(given, "lists").enumerated().map {
                     try DashSdkContractsMarshal.moderationList($1, "lists[\($0)]")
                 }
             })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let status = try await Self.sdk(input.manager).contractModerationStatus(
                contractId: input.contract, identityId: input.identity, lists: input.lists)
            return status.map(DashSdkContractsMarshal.status) ?? NSNull()
        }
    }

    @objc(contractModerationEntries:contractId:list:options:resolve:reject:)
    public func contractModerationEntries(
        _ managerId: Any?, contractId: Any?, list: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                contract: try DashSdkArguments.string(contractId, "contractId"),
                list: try DashSdkContractsMarshal.moderationList(try DashSdkArguments.string(list, "list"), "list"),
                startAfter: try given?.optionalString("startAfter"),
                limit: try given?.optionalNumber("limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let page = try await Self.sdk(input.manager).contractModerationEntries(
                contractId: input.contract, list: input.list, startAfter: input.startAfter, limit: input.limit)
            return page.map(DashSdkContractsMarshal.entriesPage) ?? NSNull()
        }
    }

    @objc(contractDocumentRemovals:contractId:documentTypeName:options:resolve:reject:)
    public func contractDocumentRemovals(
        _ managerId: Any?, contractId: Any?, documentTypeName: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                contract: try DashSdkArguments.string(contractId, "contractId"),
                type: try DashSdkArguments.string(documentTypeName, "documentTypeName"),
                startAfter: try given?.optionalString("startAfter"),
                limit: try given?.optionalNumber("limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let page = try await Self.sdk(input.manager).contractDocumentRemovals(
                contractId: input.contract, documentTypeName: input.type, startAfter: input.startAfter,
                limit: input.limit)
            return page.map(DashSdkContractsMarshal.removalsPage) ?? NSNull()
        }
    }

    @objc(contractDocumentRemovalsByIds:contractId:documentTypeName:documentIds:resolve:reject:)
    public func contractDocumentRemovalsByIds(
        _ managerId: Any?, contractId: Any?, documentTypeName: Any?, documentIds: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.string(contractId, "contractId"),
             type: try DashSdkArguments.string(documentTypeName, "documentTypeName"),
             ids: try DashSdkContractsMarshal.strings(documentIds, "documentIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let page = try await Self.sdk(input.manager).contractDocumentRemovals(
                contractId: input.contract, documentTypeName: input.type, documentIds: input.ids)
            return page.map(DashSdkContractsMarshal.removalsPage) ?? NSNull()
        }
    }

    @objc(contractTeamActions:contractId:status:options:resolve:reject:)
    public func contractTeamActions(
        _ managerId: Any?, contractId: Any?, status: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                contract: try DashSdkArguments.string(contractId, "contractId"),
                status: try DashSdkContractsMarshal.teamActionStatus(
                    try DashSdkArguments.string(status, "status"), "status"),
                startAt: try given?.optionalString("startAtActionId"),
                included: try given?.optionalBool("startAtActionIdIncluded"),
                limit: try given?.optionalNumber("limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // `startAtActionIdIncluded` left out is the SDK's own default, `false`.
            let page = try await Self.sdk(input.manager).contractTeamActions(
                contractId: input.contract, status: input.status, startAtActionId: input.startAt,
                startAtActionIdIncluded: input.included ?? false, limit: input.limit)
            return page.map(DashSdkContractsMarshal.teamActionsPage) ?? NSNull()
        }
    }

    @objc(contractTeamActionSigners:contractId:status:actionId:resolve:reject:)
    public func contractTeamActionSigners(
        _ managerId: Any?, contractId: Any?, status: Any?, actionId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.string(contractId, "contractId"),
             status: try DashSdkContractsMarshal.teamActionStatus(
                 try DashSdkArguments.string(status, "status"), "status"),
             action: try DashSdkArguments.string(actionId, "actionId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let signers = try await Self.sdk(input.manager).contractTeamActionSigners(
                contractId: input.contract, status: input.status, actionId: input.action)
            return signers.map { ["signerIds": $0.signerIds] } ?? NSNull()
        }
    }

    @objc(contractModerationActionCounts:contractId:resolve:reject:)
    public func contractModerationActionCounts(
        _ managerId: Any?, contractId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), contract: try DashSdkArguments.string(contractId, "contractId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let counts = try await Self.sdk(input.manager).contractModerationActionCounts(contractId: input.contract)
            return counts.map(DashSdkContractsMarshal.actionCounts) ?? NSNull()
        }
    }

    @objc(contractFeePots:contractId:resolve:reject:)
    public func contractFeePots(
        _ managerId: Any?, contractId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), contract: try DashSdkArguments.string(contractId, "contractId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let pots = try await Self.sdk(input.manager).contractFeePots(contractId: input.contract)
            return pots.map(DashSdkContractsMarshal.feePots) ?? NSNull()
        }
    }

    // MARK: - Contract moderation: the wallet's actions

    @objc(contractFeeClaimEligibility:walletId:contractId:resolve:reject:)
    public func contractFeeClaimEligibility(
        _ managerId: Any?, walletId: Any?, contractId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             contract: try DashSdkCalls.id(contractId, "contractId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let eligibility = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .contractFeeClaimEligibility(contractId: input.contract)
            return DashSdkContractsMarshal.eligibility(eligibility)
        }
    }

    /// The arguments of `claimContractFees` and its `...WithWaitResult` sibling.
    private static func claimContractFeesInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: (manager: String, wallet: Data), claimant: Data, contract: Data, pot: ContractFeePot)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            claimant: try given.id("claimantIdentityId"),
            contract: try given.id("contractId"),
            pot: try DashSdkContractsMarshal.feePot(try given.string("pot"), "args.pot"))
    }

    @objc(claimContractFees:walletId:args:resolve:reject:)
    public func claimContractFees(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.claimContractFeesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let claimed = try await DashSdkCalls.wallet(entry, input.ids.wallet).claimContractFees(
                claimantIdentityId: input.claimant, contractId: input.contract, pot: input.pot,
                signer: signer)
            return DashSdkContractsMarshal.claimedFees(claimed)
        }
    }

    @objc(claimContractFeesWithWaitResult:walletId:args:resolve:reject:)
    public func claimContractFeesWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.claimContractFeesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).claimContractFeesWithWaitResult(
                claimantIdentityId: input.claimant, contractId: input.contract, pot: input.pot,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.claimedFees(written.value), evidence: written.evidence)
        }
    }

    // MARK: - Contract fee shares (protocol version 16)
    //
    // Each method reads its arguments and makes one Swift SDK call. A number
    // of shares and a price are passed on as they are: the SDK and Platform
    // say what they may be.

    @objc(contractFeeShareHolding:contractId:identityId:resolve:reject:)
    public func contractFeeShareHolding(
        _ managerId: Any?, contractId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.string(contractId, "contractId"),
             identity: try DashSdkArguments.string(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let state = try await Self.sdk(input.manager).contractFeeShareHolding(
                contractId: input.contract, identityId: input.identity)
            return state.map(DashSdkContractsMarshal.feeShareHoldingState) ?? NSNull()
        }
    }

    @objc(contractFeeShareHolders:contractId:options:resolve:reject:)
    public func contractFeeShareHolders(
        _ managerId: Any?, contractId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                contract: try DashSdkArguments.string(contractId, "contractId"),
                startAfter: try given?.optionalString("startAfter"),
                limit: try given?.optionalNumber("limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let page = try await Self.sdk(input.manager).contractFeeShareHolders(
                contractId: input.contract, startAfter: input.startAfter, limit: input.limit)
            return page.map(DashSdkContractsMarshal.feeShareHoldersPage) ?? NSNull()
        }
    }

    @objc(contractFeeShareOffers:contractId:options:resolve:reject:)
    public func contractFeeShareOffers(
        _ managerId: Any?, contractId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject.optional(options, "options")
            return (
                manager: try Self.manager(managerId),
                contract: try DashSdkArguments.string(contractId, "contractId"),
                startAfter: try given?.optionalString("startAfter"),
                limit: try given?.optionalNumber("limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let page = try await Self.sdk(input.manager).contractFeeShareOffers(
                contractId: input.contract, startAfter: input.startAfter, limit: input.limit)
            return page.map(DashSdkContractsMarshal.feeShareOffersPage) ?? NSNull()
        }
    }

    @objc(contractFeeShareOffer:contractId:sellerId:resolve:reject:)
    public func contractFeeShareOffer(
        _ managerId: Any?, contractId: Any?, sellerId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkArguments.string(contractId, "contractId"),
             seller: try DashSdkArguments.string(sellerId, "sellerId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let offer = try await Self.sdk(input.manager).contractFeeShareOffer(
                contractId: input.contract, sellerId: input.seller)
            return offer.map(DashSdkContractsMarshal.feeShareOpenOffer) ?? NSNull()
        }
    }

    /// The arguments of `transferFeeShares` and its `...WithWaitResult` sibling.
    private static func transferFeeSharesInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, sender: Data, contract: Data, recipient: Data, shares: UInt32)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            sender: try given.id("senderId"),
            contract: try given.id("contractId"),
            recipient: try given.id("recipientId"),
            shares: try given.number("shares"))
    }

    @objc(transferFeeShares:walletId:args:resolve:reject:)
    public func transferFeeShares(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferFeeSharesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await DashSdkCalls.wallet(entry, input.ids.wallet).transferFeeShares(
                senderIdentityId: input.sender, contractId: input.contract,
                recipientIdentityId: input.recipient, shares: input.shares, signer: signer)
            return DashSdkContractsMarshal.feeShareTransferState(state)
        }
    }

    @objc(transferFeeSharesWithWaitResult:walletId:args:resolve:reject:)
    public func transferFeeSharesWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferFeeSharesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).transferFeeSharesWithWaitResult(
                senderIdentityId: input.sender, contractId: input.contract,
                recipientIdentityId: input.recipient, shares: input.shares, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.feeShareTransferState(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `offerFeeShares` and its `...WithWaitResult` sibling.
    private static func offerFeeSharesInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, seller: Data, contract: Data, shares: UInt32, price: UInt64)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            seller: try given.id("sellerId"),
            contract: try given.id("contractId"),
            shares: try given.number("shares"),
            price: try given.uint64("pricePerShare"))
    }

    @objc(offerFeeShares:walletId:args:resolve:reject:)
    public func offerFeeShares(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.offerFeeSharesInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await DashSdkCalls.wallet(entry, input.ids.wallet).offerFeeShares(
                sellerIdentityId: input.seller, contractId: input.contract,
                shares: input.shares, pricePerShare: input.price, signer: signer)
            return DashSdkContractsMarshal.feeShareOfferState(state)
        }
    }

    @objc(offerFeeSharesWithWaitResult:walletId:args:resolve:reject:)
    public func offerFeeSharesWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.offerFeeSharesInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).offerFeeSharesWithWaitResult(
                sellerIdentityId: input.seller, contractId: input.contract,
                shares: input.shares, pricePerShare: input.price, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.feeShareOfferState(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `withdrawFeeShareOffer` and its `...WithWaitResult` sibling.
    private static func withdrawFeeShareOfferInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, seller: Data, contract: Data)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            seller: try given.id("sellerId"),
            contract: try given.id("contractId"))
    }

    @objc(withdrawFeeShareOffer:walletId:args:resolve:reject:)
    public func withdrawFeeShareOffer(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.withdrawFeeShareOfferInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await DashSdkCalls.wallet(entry, input.ids.wallet).withdrawFeeShareOffer(
                sellerIdentityId: input.seller, contractId: input.contract, signer: signer)
            return DashSdkContractsMarshal.feeShareOfferState(state)
        }
    }

    @objc(withdrawFeeShareOfferWithWaitResult:walletId:args:resolve:reject:)
    public func withdrawFeeShareOfferWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.withdrawFeeShareOfferInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).withdrawFeeShareOfferWithWaitResult(
                sellerIdentityId: input.seller, contractId: input.contract, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.feeShareOfferState(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `purchaseFeeShares` and its `...WithWaitResult` sibling.
    private static func purchaseFeeSharesInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, buyer: Data, contract: Data, seller: Data, shares: UInt32, total: UInt64)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            buyer: try given.id("buyerId"),
            contract: try given.id("contractId"),
            seller: try given.id("sellerId"),
            shares: try given.number("shares"),
            total: try given.uint64("totalAgreedPrice"))
    }

    @objc(purchaseFeeShares:walletId:args:resolve:reject:)
    public func purchaseFeeShares(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.purchaseFeeSharesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await DashSdkCalls.wallet(entry, input.ids.wallet).purchaseFeeShares(
                buyerIdentityId: input.buyer, contractId: input.contract, sellerIdentityId: input.seller,
                shares: input.shares, totalAgreedPrice: input.total, signer: signer)
            return DashSdkContractsMarshal.feeSharePurchaseState(state)
        }
    }

    @objc(purchaseFeeSharesWithWaitResult:walletId:args:resolve:reject:)
    public func purchaseFeeSharesWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.purchaseFeeSharesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).purchaseFeeSharesWithWaitResult(
                buyerIdentityId: input.buyer, contractId: input.contract, sellerIdentityId: input.seller,
                shares: input.shares, totalAgreedPrice: input.total, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.feeSharePurchaseState(written.value), evidence: written.evidence)
        }
    }

    @objc(contractModerationOffer:walletId:contractId:resolve:reject:)
    public func contractModerationOffer(
        _ managerId: Any?, walletId: Any?, contractId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             contract: try DashSdkCalls.id(contractId, "contractId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let offer = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .contractModerationOffer(contractId: input.contract)
            return DashSdkContractsMarshal.moderationOffer(offer)
        }
    }

    /// The arguments of `moderateContractUser` and its `...WithWaitResult` sibling.
    private static func moderateUserInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (
        ids: Ids, moderator: Data, contract: Data, target: Data, action: ContractUserModerationAction,
        until: UInt64?, reason: ContractModerationReasonInput
    )
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            moderator: try given.id("moderatorIdentityId"),
            contract: try given.id("contractId"),
            target: try given.id("targetIdentityId"),
            action: try DashSdkContractsMarshal.userModerationAction(try given.string("action"), "args.action"),
            until: try given.optionalUInt64("suspendUntilMs"),
            reason: try DashSdkContractsMarshal.reason(try given.object("reason")))
    }

    @objc(moderateContractUser:walletId:args:resolve:reject:)
    public func moderateContractUser(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.moderateUserInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let moderated = try await DashSdkCalls.wallet(entry, input.ids.wallet).moderateContractUser(
                moderatorIdentityId: input.moderator, contractId: input.contract, targetIdentityId: input.target,
                action: input.action, suspendUntilMs: input.until, reason: input.reason, signer: signer)
            return DashSdkContractsMarshal.moderatedUser(moderated)
        }
    }

    @objc(moderateContractUserWithWaitResult:walletId:args:resolve:reject:)
    public func moderateContractUserWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.moderateUserInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).moderateContractUserWithWaitResult(
                moderatorIdentityId: input.moderator, contractId: input.contract, targetIdentityId: input.target,
                action: input.action, suspendUntilMs: input.until, reason: input.reason, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.moderatedUser(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of the moderator calls on one document.
    private static func moderatedDocument(_ args: Any?) throws -> (
        moderator: Data, contract: Data, type: String, document: Data, reason: ContractModerationReasonInput
    ) {
        let given = try DashSdkContractsObject(args, "args")
        return (
            moderator: try given.id("moderatorIdentityId"),
            contract: try given.id("contractId"),
            type: try given.string("documentTypeName"),
            document: try given.id("documentId"),
            reason: try DashSdkContractsMarshal.reason(try given.object("reason")))
    }

    @objc(deleteContractDocument:walletId:args:resolve:reject:)
    public func deleteContractDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId), doc: try Self.moderatedDocument(args))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let doc = input.doc
            let deletion = try await DashSdkCalls.wallet(entry, input.ids.wallet).deleteContractDocument(
                moderatorIdentityId: doc.moderator, contractId: doc.contract, documentTypeName: doc.type,
                documentId: doc.document, reason: doc.reason, signer: signer)
            return DashSdkContractsMarshal.documentDeletion(deletion)
        }
    }

    @objc(deleteContractDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func deleteContractDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId), doc: try Self.moderatedDocument(args))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let doc = input.doc
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).deleteContractDocumentWithWaitResult(
                moderatorIdentityId: doc.moderator, contractId: doc.contract, documentTypeName: doc.type,
                documentId: doc.document, reason: doc.reason, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.documentDeletion(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `restoreContractDocument` and its `...WithWaitResult`
    /// sibling.
    private static func restoreDocumentInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, moderator: Data, contract: Data, type: String, bytes: Data)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            moderator: try given.id("moderatorIdentityId"),
            contract: try given.id("contractId"),
            type: try given.string("documentTypeName"),
            bytes: try given.bytes("documentBytes"))
    }

    @objc(restoreContractDocument:walletId:args:resolve:reject:)
    public func restoreContractDocument(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.restoreDocumentInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let restored = try await DashSdkCalls.wallet(entry, input.ids.wallet).restoreContractDocument(
                moderatorIdentityId: input.moderator, contractId: input.contract, documentTypeName: input.type,
                documentBytes: input.bytes, signer: signer)
            return DashSdkContractsMarshal.documentRestore(restored)
        }
    }

    @objc(restoreContractDocumentWithWaitResult:walletId:args:resolve:reject:)
    public func restoreContractDocumentWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.restoreDocumentInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet).restoreContractDocumentWithWaitResult(
                moderatorIdentityId: input.moderator, contractId: input.contract, documentTypeName: input.type,
                documentBytes: input.bytes, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.documentRestore(written.value), evidence: written.evidence)
        }
    }

    @objc(changeContractDocumentFields:walletId:args:resolve:reject:)
    public func changeContractDocumentFields(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             doc: try Self.moderatedDocument(args),
             fields: try DashSdkContractsObject(args, "args").string("fieldsJson"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let doc = input.doc
            let change = try await DashSdkCalls.wallet(entry, input.ids.wallet).changeContractDocumentFields(
                moderatorIdentityId: doc.moderator, contractId: doc.contract, documentTypeName: doc.type,
                documentId: doc.document, fieldsJSON: input.fields, reason: doc.reason, signer: signer)
            return DashSdkContractsMarshal.fieldsChange(change)
        }
    }

    @objc(changeContractDocumentFieldsWithWaitResult:walletId:args:resolve:reject:)
    public func changeContractDocumentFieldsWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             doc: try Self.moderatedDocument(args),
             fields: try DashSdkContractsObject(args, "args").string("fieldsJson"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let doc = input.doc
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .changeContractDocumentFieldsWithWaitResult(
                    moderatorIdentityId: doc.moderator, contractId: doc.contract, documentTypeName: doc.type,
                    documentId: doc.document, fieldsJSON: input.fields, reason: doc.reason, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.fieldsChange(written.value), evidence: written.evidence)
        }
    }

    @objc(proposeSettledContractDocumentDeletion:walletId:args:resolve:reject:)
    public func proposeSettledContractDocumentDeletion(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId), doc: try Self.moderatedDocument(args))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let doc = input.doc
            let signature = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .proposeSettledContractDocumentDeletion(
                    moderatorIdentityId: doc.moderator, contractId: doc.contract, documentTypeName: doc.type,
                    documentId: doc.document, reason: doc.reason, signer: signer)
            return DashSdkContractsMarshal.teamActionSignature(signature)
        }
    }

    @objc(proposeSettledContractDocumentDeletionWithWaitResult:walletId:args:resolve:reject:)
    public func proposeSettledContractDocumentDeletionWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId), doc: try Self.moderatedDocument(args))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let doc = input.doc
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .proposeSettledContractDocumentDeletionWithWaitResult(
                    moderatorIdentityId: doc.moderator, contractId: doc.contract, documentTypeName: doc.type,
                    documentId: doc.document, reason: doc.reason, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.teamActionSignature(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `approveContractTeamAction` and its
    /// `...WithWaitResult` sibling.
    private static func approveTeamActionInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, moderator: Data, contract: Data, action: Data)
    {
        let given = try DashSdkContractsObject(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            moderator: try given.id("moderatorIdentityId"),
            contract: try given.id("contractId"),
            action: try given.id("actionId"))
    }

    @objc(approveContractTeamAction:walletId:args:resolve:reject:)
    public func approveContractTeamAction(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.approveTeamActionInput(managerId, walletId, args) })
        else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let signature = try await DashSdkCalls.wallet(entry, input.ids.wallet).approveContractTeamAction(
                moderatorIdentityId: input.moderator, contractId: input.contract, actionId: input.action,
                signer: signer)
            return DashSdkContractsMarshal.teamActionSignature(signature)
        }
    }

    @objc(approveContractTeamActionWithWaitResult:walletId:args:resolve:reject:)
    public func approveContractTeamActionWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.approveTeamActionInput(managerId, walletId, args) })
        else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .approveContractTeamActionWithWaitResult(
                    moderatorIdentityId: input.moderator, contractId: input.contract, actionId: input.action,
                    signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkContractsMarshal.teamActionSignature(written.value), evidence: written.evidence)
        }
    }

    // MARK: - Private document entries

    @objc(readPrivateDocumentEntries:walletId:args:resolve:reject:)
    public func readPrivateDocumentEntries(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject(args, "args")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                contract: try given.id("contractId"),
                type: try given.string("documentTypeName"),
                maxPages: try given.number("maxPages"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let read = try await DashSdkCalls.wallet(entry, input.ids.wallet).readPrivateDocumentEntries(
                contractId: input.contract, documentTypeName: input.type, maxPages: input.maxPages)
            return DashSdkContractsMarshal.privateRead(read)
        }
    }

    @objc(privateDocumentRecipientKeys:identityId:resolve:reject:)
    public func privateDocumentRecipientKeys(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let keys = try await DashSdkCalls.entry(input.manager).manager
                .privateDocumentRecipientKeys(identityId: input.identity)
            return keys.map { ["keyId": NSNumber(value: $0.keyId), "purpose": NSNumber(value: $0.purpose)] }
        }
    }

    @objc(privateDocumentCreateFee:contractId:documentTypeName:entryCount:resolve:reject:)
    public func privateDocumentCreateFee(
        _ managerId: Any?, contractId: Any?, documentTypeName: Any?, entryCount: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkCalls.id(contractId, "contractId"),
             type: try DashSdkArguments.string(documentTypeName, "documentTypeName"),
             count: try DashSdkArguments.optionalNumber(entryCount, "entryCount"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let manager = try DashSdkCalls.entry(input.manager).manager
            let fee: UInt64
            if let count = input.count {
                fee = try await manager.privateDocumentCreateFee(
                    contractId: input.contract, documentTypeName: input.type, entryCount: count)
            } else {
                fee = try await manager.privateDocumentCreateFee(
                    contractId: input.contract, documentTypeName: input.type)
            }
            return DashSdkMarshal.decimal(fee)
        }
    }

    @objc(createPrivateDocumentEntry:walletId:args:resolve:reject:)
    public func createPrivateDocumentEntry(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        createPrivateEntry(managerId, walletId, args, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(createPrivateDocumentEntryWithWaitResult:walletId:args:resolve:reject:)
    public func createPrivateDocumentEntryWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        createPrivateEntry(managerId, walletId, args, wantWaitResult: true, resolve, reject)
    }

    /// `createPrivateDocumentEntry`, or its `...WithWaitResult` form.
    private func createPrivateEntry(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkContractsObject(args, "args")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                account: try given.optionalNumber("account"),
                contract: try given.id("contractId"),
                type: try given.string("documentTypeName"),
                sender: try given.id("senderIdentityId"),
                recipient: try given.id("recipientIdentityId"),
                recipientKey: try given.number("recipientKeyId"),
                auth: try DashSdkContractsMarshal.senderAuth(try given.string("auth"), "args.auth"),
                properties: try given.string("propertiesJson"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let manager = try DashSdkCalls.entry(input.ids.manager).manager
            if !wantWaitResult {
                let created: PrivateDocumentEntryCreated
                if let account = input.account {
                    created = try await manager.createPrivateDocumentEntry(
                        walletId: input.ids.wallet, resolver: MnemonicResolver(), account: account,
                        contractId: input.contract, documentTypeName: input.type, senderIdentityId: input.sender,
                        recipientIdentityId: input.recipient, recipientKeyId: input.recipientKey, auth: input.auth,
                        propertiesJSON: input.properties)
                } else {
                    created = try await manager.createPrivateDocumentEntry(
                        walletId: input.ids.wallet, resolver: MnemonicResolver(),
                        contractId: input.contract, documentTypeName: input.type, senderIdentityId: input.sender,
                        recipientIdentityId: input.recipient, recipientKeyId: input.recipientKey, auth: input.auth,
                        propertiesJSON: input.properties)
                }
                return Self.entryCreated(created)
            }
            let written: WalletWriteResult<PrivateDocumentEntryCreated>
            if let account = input.account {
                written = try await manager.createPrivateDocumentEntryWithWaitResult(
                    walletId: input.ids.wallet, resolver: MnemonicResolver(), account: account,
                    contractId: input.contract, documentTypeName: input.type, senderIdentityId: input.sender,
                    recipientIdentityId: input.recipient, recipientKeyId: input.recipientKey, auth: input.auth,
                    propertiesJSON: input.properties)
            } else {
                written = try await manager.createPrivateDocumentEntryWithWaitResult(
                    walletId: input.ids.wallet, resolver: MnemonicResolver(),
                    contractId: input.contract, documentTypeName: input.type, senderIdentityId: input.sender,
                    recipientIdentityId: input.recipient, recipientKeyId: input.recipientKey, auth: input.auth,
                    propertiesJSON: input.properties)
            }
            return DashSdkBatchMarshal.walletWriteResult(
                value: Self.entryCreated(written.value), evidence: written.evidence)
        }
    }

    /// `PrivateDocumentEntryCreated` of `src/contracts.ts`.
    private static func entryCreated(_ created: PrivateDocumentEntryCreated) -> [String: Any] {
        ["commitment": DashSdkMarshal.hex(created.commitment), "senderKeyId": NSNumber(value: created.senderKeyId)]
    }

    // MARK: - GroveDB

    @objc(groveDbPathElements:path:keys:resolve:reject:)
    public func groveDbPathElements(
        _ managerId: Any?, path: Any?, keys: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             path: try DashSdkContractsMarshal.strings(path, "path"),
             keys: try DashSdkContractsMarshal.strings(keys, "keys"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let rows = try await Self.sdk(input.manager).systemPathElements(path: input.path, keys: input.keys)
            return try DashSdkContractsMarshal.pathElementsJSON(rows)
        }
    }
}
