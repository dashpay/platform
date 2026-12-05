import DashSDKFFI
import Foundation
import SwiftData

public struct DataContractParser {

    // MARK: - Parse Data Contract
    public static func parseDataContract(contractData: [String: Any], contractId: Data, modelContext: ModelContext) throws {
        print("🔵 Parsing data contract with ID: \(contractId.toBase58String())")

        // Read the contract through its long-form view: Rust writes every
        // property type shorthand (protocol version 14: `"type": "identifier"`,
        // or `"type": "bytes"` with a `size`) as the byte array it stands for,
        // so every schema and row persisted below holds one form. What the
        // caller stores (`PersistentDataContract.serializedContract` and
        // `binarySerialization`) stays the contract as sent.
        let contractData = expandingPropertyTypeShorthands(in: contractData)

        // Parse tokens if present
        if let tokens = contractData["tokens"] as? [String: Any] {
            print("📦 Found \(tokens.count) tokens in contract")
            try parseTokens(tokens: tokens, contractId: contractId, modelContext: modelContext)
        }

        // Parse document types. A property may be a `$ref` to one of the
        // contract's definitions, which the serialization format names
        // `schemaDefs` and the contract itself `$defs`.
        let definitions = contractData["schemaDefs"] as? [String: Any]
            ?? contractData["$defs"] as? [String: Any]
            ?? [:]
        if let documents = contractData["documents"] as? [String: Any] {
            print("📄 Found \(documents.count) document types in contract")
            try parseDocumentTypes(documentTypes: documents, definitions: definitions, contractId: contractId, modelContext: modelContext)
        } else if let documentSchemas = contractData["documentSchemas"] as? [String: Any] {
            // Some contracts use "documentSchemas" instead
            print("📄 Found \(documentSchemas.count) document schemas in contract")
            try parseDocumentTypes(documentTypes: documentSchemas, definitions: definitions, contractId: contractId, modelContext: modelContext)
        }

        // Update contract metadata
        if let existingContract = try? modelContext.fetch(
            FetchDescriptor<PersistentDataContract>(
                predicate: #Predicate { $0.id == contractId }
            )
        ).first {
            if let version = contractData["version"] as? Int {
                existingContract.version = version
            }
            if let ownerIdString = contractData["ownerId"] as? String,
               let ownerIdData = Data.identifier(fromBase58: ownerIdString) {
                existingContract.ownerId = ownerIdData
            }

            // Contract configuration
            if let canBeDeleted = contractData["canBeDeleted"] as? Bool {
                existingContract.canBeDeleted = canBeDeleted
            }
            if let readonly = contractData["readonly"] as? Bool {
                existingContract.readonly = readonly
            }
            if let keepsHistory = contractData["keepsHistory"] as? Bool {
                existingContract.keepsHistory = keepsHistory
            }
            if let schemaDefs = contractData["schemaDefs"] as? Int {
                existingContract.schemaDefs = schemaDefs
            }

            // Document defaults
            if let documentsKeepHistoryContractDefault = contractData["documentsKeepHistoryContractDefault"] as? Bool {
                existingContract.documentsKeepHistoryContractDefault = documentsKeepHistoryContractDefault
            }
            if let documentsMutableContractDefault = contractData["documentsMutableContractDefault"] as? Bool {
                existingContract.documentsMutableContractDefault = documentsMutableContractDefault
            }
            if let documentsCanBeDeletedContractDefault = contractData["documentsCanBeDeletedContractDefault"] as? Bool {
                existingContract.documentsCanBeDeletedContractDefault = documentsCanBeDeletedContractDefault
            }

            // Groups — store the raw `groups` block on the contract
            // so the UI can render members + required power without
            // re-parsing the full contract JSON. The shape is
            // `{ "<position>": { "members": { "<idBase58>": power },
            // "requiredPower": <u32> } }`. Persisted as JSON bytes
            // because the contents are heterogeneous and the UI
            // already works in `[String: Any]` via the
            // `groups` computed accessor.
            if let groupsDict = contractData["groups"] as? [String: Any] {
                existingContract.groupsData = try? JSONSerialization.data(
                    withJSONObject: groupsDict,
                    options: []
                )
            }
        }
    }

    // MARK: - Property Type Shorthands

    /// `contractData` with its property type shorthands written in full, as
    /// `dash_sdk_data_contract_json_expand_property_type_shorthands` returns
    /// it: every document type schema and definition reads `"type": "array"`,
    /// `byteArray` and the sizes where the contract wrote `"identifier"` or
    /// `"bytes"`. Rust owns what a shorthand means; this only marshals. Logs
    /// and returns `contractData` unchanged when it cannot be read that way.
    static func expandingPropertyTypeShorthands(in contractData: [String: Any]) -> [String: Any] {
        // `JSONSerialization.data(withJSONObject:)` raises, rather than
        // throws, on a value JSON cannot hold
        guard JSONSerialization.isValidJSONObject(contractData),
              let json = try? JSONSerialization.data(withJSONObject: contractData, options: []),
              let text = String(data: json, encoding: .utf8)
        else {
            print("⚠️ Contract is not JSON; reading its property types as sent")
            return contractData
        }
        do {
            let result = text.withCString { contractJSON in
                dash_sdk_data_contract_json_expand_property_type_shorthands(contractJSON)
            }
            let expanded = try PropertyConstraintJSON.text(of: result)
            guard let object = try PropertyConstraintJSON.object(from: expanded) as? [String: Any] else {
                print("⚠️ Expanded contract is not a JSON object; reading its property types as sent")
                return contractData
            }
            return object
        } catch {
            print("⚠️ Could not expand the property type shorthands (\(error)); reading them as sent")
            return contractData
        }
    }

    // MARK: - Parse Tokens
    private static func parseTokens(tokens: [String: Any], contractId: Data, modelContext: ModelContext) throws {
        // First, get the contract
        let descriptor = FetchDescriptor<PersistentDataContract>(
            predicate: #Predicate { $0.id == contractId }
        )
        guard let contract = try modelContext.fetch(descriptor).first else {
            print("⚠️ Could not find contract to link tokens")
            return
        }

        for (positionKey, tokenData) in tokens {
            guard let position = Int(positionKey),
                  let tokenDict = tokenData as? [String: Any] else {
                print("⚠️ Skipping invalid token at position: \(positionKey)")
                continue
            }

            // Extract token name (might be in different places)
            let tokenName = extractTokenName(from: tokenDict, position: position)

            // Extract base supply
            let baseSupply = extractTokenSupply(from: tokenDict, key: "baseSupply")
            print("📊 Token \(position) - Base Supply: \(baseSupply), raw value: \(tokenDict["baseSupply"] ?? "nil")")

            // Create persistent token
            let token = PersistentToken(
                contractId: contractId,
                position: position,
                name: tokenName,
                baseSupply: baseSupply
            )

            // Parse and set all token properties
            parseTokenConfiguration(token: token, from: tokenDict)

            // A contract parsed again (after an update) already has this
            // token's row, with balances and history hanging off it. Give
            // that row the parsed definition instead of inserting a second
            // row with the same unique id.
            let tokenId = token.id
            if let existing = try modelContext.fetch(
                FetchDescriptor<PersistentToken>(predicate: #Predicate { $0.id == tokenId })
            ).first {
                replaceDefinition(of: existing, with: token)
                existing.dataContract = contract
                print("✅ Refreshed token: \(tokenName) at position \(position)")
                continue
            }

            // Link to contract
            token.dataContract = contract

            modelContext.insert(token)
            print("✅ Created token: \(tokenName) at position \(position)")
        }
    }

    // MARK: - Refreshing Existing Rows

    // A contract parsed a second time (after a contract update) meets the
    // rows of its first parse. Each definition row is rebuilt as on the
    // first parse, into a row that is never inserted, and its values are
    // copied onto the stored row with the same unique id. The stored row
    // keeps its identity and relationships: a token's balances and history,
    // a document type's documents. Every definition attribute the parser
    // writes must be copied here, or a refresh keeps the old value. An
    // attribute the parser only seeds and live state owns afterwards is not
    // copied.

    private static func replaceDefinition(of token: PersistentToken, with parsed: PersistentToken) {
        token.name = parsed.name
        token.baseSupply = parsed.baseSupply
        token.maxSupply = parsed.maxSupply
        token.decimals = parsed.decimals
        token.localizations = parsed.localizations
        // `isPaused` is not copied. The parser seeds it from the contract's
        // `startAsPaused`, but the stored value is the token's live paused
        // status (written by the pause and resume actions and the token
        // status sync), which the contract definition does not carry.
        token.allowTransferToFrozenBalance = parsed.allowTransferToFrozenBalance
        token.keepsTransferHistory = parsed.keepsTransferHistory
        token.keepsFreezingHistory = parsed.keepsFreezingHistory
        token.keepsMintingHistory = parsed.keepsMintingHistory
        token.keepsBurningHistory = parsed.keepsBurningHistory
        token.keepsDirectPricingHistory = parsed.keepsDirectPricingHistory
        token.keepsDirectPurchaseHistory = parsed.keepsDirectPurchaseHistory
        token.conventionsChangeRules = parsed.conventionsChangeRules
        token.maxSupplyChangeRules = parsed.maxSupplyChangeRules
        token.manualMintingRules = parsed.manualMintingRules
        token.manualBurningRules = parsed.manualBurningRules
        token.freezeRules = parsed.freezeRules
        token.unfreezeRules = parsed.unfreezeRules
        token.destroyFrozenFundsRules = parsed.destroyFrozenFundsRules
        token.emergencyActionRules = parsed.emergencyActionRules
        token.perpetualDistribution = parsed.perpetualDistribution
        token.preProgrammedDistribution = parsed.preProgrammedDistribution
        token.newTokensDestinationIdentity = parsed.newTokensDestinationIdentity
        token.mintingAllowChoosingDestination = parsed.mintingAllowChoosingDestination
        token.distributionChangeRules = parsed.distributionChangeRules
        token.tradeMode = parsed.tradeMode
        token.tradeModeChangeRules = parsed.tradeModeChangeRules
        token.mainControlGroupPosition = parsed.mainControlGroupPosition
        token.mainControlGroupCanBeModified = parsed.mainControlGroupCanBeModified
        token.tokenDescription = parsed.tokenDescription
        token.lastUpdatedAt = Date()
    }

    private static func replaceDefinition(
        of documentType: PersistentDocumentType,
        with parsed: PersistentDocumentType
    ) {
        documentType.schemaJSON = parsed.schemaJSON
        documentType.propertiesJSON = parsed.propertiesJSON
        documentType.documentsKeepHistory = parsed.documentsKeepHistory
        documentType.documentsMutable = parsed.documentsMutable
        documentType.documentsCanBeDeleted = parsed.documentsCanBeDeleted
        documentType.documentsTransferable = parsed.documentsTransferable
        documentType.indexOnly = parsed.indexOnly
        documentType.requiredFieldsJSON = parsed.requiredFieldsJSON
        documentType.securityLevel = parsed.securityLevel
        documentType.tradeMode = parsed.tradeMode
        documentType.creationRestrictionMode = parsed.creationRestrictionMode
        documentType.requiresIdentityEncryptionBoundedKey = parsed.requiresIdentityEncryptionBoundedKey
        documentType.requiresIdentityDecryptionBoundedKey = parsed.requiresIdentityDecryptionBoundedKey
    }

    private static func replaceDefinition(of index: PersistentIndex, with parsed: PersistentIndex) {
        index.unique = parsed.unique
        index.nullSearchable = parsed.nullSearchable
        index.contested = parsed.contested
        index.countable = parsed.countable
        index.rangeCountable = parsed.rangeCountable
        index.summable = parsed.summable
        index.rangeSummable = parsed.rangeSummable
        index.averageable = parsed.averageable
        index.rangeAverageable = parsed.rangeAverageable
        index.rankedCountable = parsed.rankedCountable
        index.rankedSummable = parsed.rankedSummable
        index.rankedAverageable = parsed.rankedAverageable
        index.terminal = parsed.terminal
        index.preallocated = parsed.preallocated
        index.timeRangeJSON = parsed.timeRangeJSON
        index.propertiesJSON = parsed.propertiesJSON
        index.contestedDetailsJSON = parsed.contestedDetailsJSON
    }

    private static func replaceDefinition(of property: PersistentProperty, with parsed: PersistentProperty) {
        property.type = parsed.type
        property.format = parsed.format
        property.contentMediaType = parsed.contentMediaType
        property.byteArray = parsed.byteArray
        property.minItems = parsed.minItems
        property.maxItems = parsed.maxItems
        property.pattern = parsed.pattern
        property.minLength = parsed.minLength
        property.maxLength = parsed.maxLength
        property.minValue = parsed.minValue
        property.maxValue = parsed.maxValue
        property.fieldDescription = parsed.fieldDescription
        property.transient = parsed.transient
        property.isRequired = parsed.isRequired
    }

    // MARK: - Parse Document Types
    private static func parseDocumentTypes(documentTypes: [String: Any], definitions: [String: Any], contractId: Data, modelContext: ModelContext) throws {
        // First, get the contract
        let descriptor = FetchDescriptor<PersistentDataContract>(
            predicate: #Predicate { $0.id == contractId }
        )
        guard let contract = try modelContext.fetch(descriptor).first else {
            print("⚠️ Could not find contract to link document types")
            return
        }

        for (typeName, typeData) in documentTypes {
            guard let typeDict = typeData as? [String: Any] else {
                print("⚠️ Skipping invalid document type: \(typeName)")
                continue
            }

            // Extract schema - make sure we store the whole typeDict as schema
            // and only properties as the properties field. Both come from the
            // long-form view, property type shorthands written in full.
            let schemaJSON = try JSONSerialization.data(withJSONObject: typeDict, options: [])

            // Extract actual properties for the form
            let properties = typeDict["properties"] as? [String: Any] ?? [:]
            let propertiesJSON = try JSONSerialization.data(withJSONObject: properties, options: [])

            // Create document type
            let docType = PersistentDocumentType(
                contractId: contractId,
                name: typeName,
                schemaJSON: schemaJSON,
                propertiesJSON: propertiesJSON
            )

            // Set document behavior
            if let keepsHistory = typeDict["documentsKeepHistory"] as? Bool {
                docType.documentsKeepHistory = keepsHistory
            }

            if let mutable = typeDict["documentsMutable"] as? Bool {
                docType.documentsMutable = mutable
            }

            if let indexOnly = typeDict["indexOnly"] as? Bool {
                docType.indexOnly = indexOnly
            }

            // The protocol-version-14 `immutable` / `immutableAllowSetting`
            // keywords need no column of their own: `schemaJSON` above is the
            // whole `typeDict`, so they are persisted with it and read back
            // through `PersistentDocumentType.immutability`. Keep that true
            // when touching the schema stored here.

            // The actual field name is just "canBeDeleted" not "documentsCanBeDeleted"
            if let canDelete = typeDict["canBeDeleted"] as? Bool {
                docType.documentsCanBeDeleted = canDelete
            } else if (typeDict["canBeDeleted"] as? String) == "onlyWhenConsumed" {
                // Protocol version 14: only a create that consumes the document
                // (a `refersTo` with `consume`) deletes it. Its owner cannot, so
                // for the app this is `false`; offering a delete would be refused.
                docType.documentsCanBeDeleted = false
            }

            // The actual field name is "transferable" and it can be an integer (0 = false, non-zero = true)
            if let transferable = typeDict["transferable"] {
                // Handle both boolean and integer values (0 = false, non-zero = true)
                if let boolValue = transferable as? Bool {
                    docType.documentsTransferable = boolValue
                } else if let intValue = transferable as? Int {
                    docType.documentsTransferable = intValue != 0
                }
            }

            // Trade mode - can be integer or boolean
            if let tradeMode = typeDict["tradeMode"] {
                if let intValue = tradeMode as? Int {
                    docType.tradeMode = intValue
                } else if let boolValue = tradeMode as? Bool {
                    docType.tradeMode = boolValue ? 1 : 0
                }
            }

            // Creation restriction mode
            if let creationRestrictionMode = typeDict["creationRestrictionMode"] as? Int {
                docType.creationRestrictionMode = creationRestrictionMode
            }

            // Identity encryption keys
            if let requiresEncryption = typeDict["requiresIdentityEncryptionBoundedKey"] as? Bool {
                docType.requiresIdentityEncryptionBoundedKey = requiresEncryption
            }

            if let requiresDecryption = typeDict["requiresIdentityDecryptionBoundedKey"] as? Bool {
                docType.requiresIdentityDecryptionBoundedKey = requiresDecryption
            }

            // Extract required fields
            if let required = typeDict["required"] as? [String] {
                docType.requiredFieldsJSON = try? JSONSerialization.data(withJSONObject: required, options: [])
            }

            // Security level - the field name in contracts is "signatureSecurityLevelRequirement"
            if let securityLevel = typeDict["signatureSecurityLevelRequirement"] as? Int {
                docType.securityLevel = securityLevel
            } else if let securityLevel = typeDict["securityLevelRequirement"] as? Int {
                // Fallback to old name for compatibility
                docType.securityLevel = securityLevel
            } else {
                // Default to HIGH (value 2) as per DPP specification
                docType.securityLevel = 2
            }

            // A contract parsed again (after an update) already has this
            // type's row, with the contract's documents hanging off it. Give
            // that row the parsed definition instead of inserting a second
            // row with the same unique id.
            let docTypeId = docType.id
            let storedType: PersistentDocumentType
            if let existing = try modelContext.fetch(
                FetchDescriptor<PersistentDocumentType>(predicate: #Predicate { $0.id == docTypeId })
            ).first {
                replaceDefinition(of: existing, with: docType)
                existing.dataContract = contract
                storedType = existing
                print("✅ Refreshed document type: \(typeName)")
            } else {
                // Link to contract
                docType.dataContract = contract

                modelContext.insert(docType)
                storedType = docType
                print("✅ Created document type: \(typeName)")
            }

            // Parse indices
            let indices = typeDict["indices"] as? [[String: Any]] ?? []
            let indexIds = try parseIndices(indices: indices, contractId: contractId, documentTypeName: typeName, documentType: storedType, modelContext: modelContext)

            // Parse properties into separate entities (`properties` is the
            // type's `properties` read above, empty when it has none)
            let propertyIds = try parseProperties(properties: properties, definitions: definitions, contractId: contractId, documentTypeName: typeName, documentType: storedType, requiredFields: typeDict["required"] as? [String] ?? [], modelContext: modelContext)

            // On a refresh, an index or property the type no longer
            // declares is removed. Nothing hangs off these rows.
            for index in storedType.indices ?? [] where !indexIds.contains(index.id) {
                modelContext.delete(index)
            }
            for property in storedType.propertiesList ?? [] where !propertyIds.contains(property.id) {
                modelContext.delete(property)
            }
        }
    }

    // MARK: - Parse Indices
    /// Returns the ids of the index rows `indices` stands for.
    @discardableResult
    private static func parseIndices(indices: [[String: Any]], contractId: Data, documentTypeName: String, documentType: PersistentDocumentType, modelContext: ModelContext) throws -> Set<Data> {
        var parsedIds: Set<Data> = []
        for indexData in indices {
            guard let name = indexData["name"] as? String else {
                print("⚠️ Skipping index without name")
                continue
            }

            // Extract properties array with sorting
            let properties = indexData["properties"] as? [[String: Any]] ?? []
            var propertyNames: [String] = []

            // Parse property names with their sort order
            for prop in properties {
                if let propName = prop.keys.first {
                    // Include sort order if not default "asc"
                    if let sortOrder = prop[propName] as? String, sortOrder != "asc" {
                        propertyNames.append("\(propName) (\(sortOrder))")
                    } else {
                        propertyNames.append(propName)
                    }
                }
            }

            // Create persistent index
            let index = PersistentIndex(
                contractId: contractId,
                documentTypeName: documentTypeName,
                name: name,
                properties: propertyNames
            )

            // Set index attributes
            if let unique = indexData["unique"] as? Bool {
                index.unique = unique
            }

            if let nullSearchable = indexData["nullSearchable"] as? Bool {
                index.nullSearchable = nullSearchable
            }

            // Protocol v14 index keywords, persisted VERBATIM as authored.
            // Interpreting the spellings (countable's bool-or-string forms,
            // the averageable desugar, the indexOnly $ownerId terminal
            // default) is DPP protocol logic that stays out of the SDK -
            // display layers apply it for presentation.
            if let countableBool = indexData["countable"] as? Bool {
                index.countable = countableBool ? "true" : "false"
            } else if let countableString = indexData["countable"] as? String {
                index.countable = countableString
            }
            if let rangeCountable = indexData["rangeCountable"] as? Bool {
                index.rangeCountable = rangeCountable
            }
            if let summable = indexData["summable"] as? String {
                index.summable = summable
            }
            if let rangeSummable = indexData["rangeSummable"] as? Bool {
                index.rangeSummable = rangeSummable
            }
            if let averageable = indexData["averageable"] as? String {
                index.averageable = averageable
            }
            if let rangeAverageable = indexData["rangeAverageable"] as? Bool {
                index.rangeAverageable = rangeAverageable
            }
            // A ranking is authored as `true` or as `{ "at": <property or
            // properties> }`; the column records that it is declared. The
            // `at` levels and `summableOffCountIndex` have no column: they
            // are read back off the document type's persisted schema through
            // `PersistentIndex.rankedCountableAt` (and its siblings) and
            // `PersistentIndex.summableOffCountIndex`.
            index.rankedCountable = declaresRanking(indexData["rankedCountable"])
            index.rankedSummable = declaresRanking(indexData["rankedSummable"])
            index.rankedAverageable = declaresRanking(indexData["rankedAverageable"])
            // A composite terminal is an ordered list of component names;
            // the persisted string keeps them joined, in order, so display
            // layers show the whole member key.
            if let terminal = indexData["terminal"] as? String {
                index.terminal = terminal
            } else if let components = indexData["terminal"] as? [String],
                      !components.isEmpty {
                index.terminal = components.joined(separator: " ‖ ")
            }
            if let preallocated = indexData["preallocated"] as? Bool {
                index.preallocated = preallocated
            }

            // Time-range bucketing transform
            if let timeRange = indexData["timeRange"] as? [String: Any],
               let timeRangeData = try? JSONSerialization.data(withJSONObject: timeRange, options: []) {
                index.timeRangeJSON = timeRangeData
            }

            // Handle contested - can be bool or object
            if let contestedBool = indexData["contested"] as? Bool {
                index.contested = contestedBool
            } else if let contestedDict = indexData["contested"] as? [String: Any] {
                index.contested = true
                // Store contested details as JSON
                if let contestedData = try? JSONSerialization.data(withJSONObject: contestedDict, options: []) {
                    index.contestedDetailsJSON = contestedData
                }
            }

            let indexId = index.id
            if let existing = try modelContext.fetch(
                FetchDescriptor<PersistentIndex>(predicate: #Predicate { $0.id == indexId })
            ).first {
                // See `definitionRowIdCollides`.
                if definitionRowIdCollides(
                    storedTypeName: existing.documentTypeName,
                    storedName: existing.name,
                    parsedTypeName: documentTypeName,
                    parsedName: name
                ) {
                    print("⚠️ Skipping index \(documentTypeName).\(name): its row id is taken by index \(existing.documentTypeName).\(existing.name)")
                    continue
                }
                parsedIds.insert(indexId)
                replaceDefinition(of: existing, with: index)
                existing.documentType = documentType
                continue
            }

            // Link to document type
            parsedIds.insert(indexId)
            index.documentType = documentType

            modelContext.insert(index)
            print("✅ Created index: \(name) for document type: \(documentTypeName)")
        }
        return parsedIds
    }

    /// Whether a ranking keyword's value declares the ranking: `true`, or the
    /// `{ "at": ... }` object form (protocol version 14).
    private static func declaresRanking(_ value: Any?) -> Bool {
        if let flag = value as? Bool {
            return flag
        }
        return value is [String: Any]
    }

    // MARK: - Parse Properties
    /// Returns the ids of the property rows `properties` stands for.
    @discardableResult
    private static func parseProperties(properties: [String: Any], definitions: [String: Any], contractId: Data, documentTypeName: String, documentType: PersistentDocumentType, requiredFields: [String], modelContext: ModelContext) throws -> Set<Data> {
        var parsedIds: Set<Data> = []
        for (propertyName, propertyData) in properties {
            guard let declared = propertyData as? [String: Any] else {
                print("⚠️ Skipping invalid property: \(propertyName)")
                continue
            }
            // A property written `{ "$ref": "#/$defs/<name>", ... }` is read
            // from the definition it names, which DPP reads in place of the
            // whole property schema
            let propertyDict = referencedDefinition(of: declared, in: definitions) ?? declared

            // Extract type
            let type = propertyDict["type"] as? String ?? "unknown"

            // A protocol-version-14 typed array (an array declaring `items`
            // instead of `byteArray`) is persisted like any array: `type`
            // "array", `byteArray` false, `minItems` / `maxItems` counting
            // elements. Its element schema needs no column of its own:
            // `schemaJSON` is the whole type dictionary, and
            // `PersistentDocumentType.typedArrays` reads it back. Keep that
            // true when touching the schema stored there.

            // Create persistent property
            let property = PersistentProperty(
                contractId: contractId,
                documentTypeName: documentTypeName,
                name: propertyName,
                type: type
            )

            // Set property attributes
            if let format = propertyDict["format"] as? String {
                property.format = format
            }

            if let contentMediaType = propertyDict["contentMediaType"] as? String {
                property.contentMediaType = contentMediaType
            }

            if let byteArray = propertyDict["byteArray"] as? Bool {
                property.byteArray = byteArray
            }

            if let minItems = propertyDict["minItems"] as? Int {
                property.minItems = minItems
            }

            if let maxItems = propertyDict["maxItems"] as? Int {
                property.maxItems = maxItems
            }

            if let pattern = propertyDict["pattern"] as? String {
                property.pattern = pattern
            }

            if let minLength = propertyDict["minLength"] as? Int {
                property.minLength = minLength
            }

            if let maxLength = propertyDict["maxLength"] as? Int {
                property.maxLength = maxLength
            }

            if let minValue = propertyDict["minValue"] as? Int {
                property.minValue = minValue
            } else if let minimum = propertyDict["minimum"] as? Int {
                property.minValue = minimum
            }

            if let maxValue = propertyDict["maxValue"] as? Int {
                property.maxValue = maxValue
            } else if let maximum = propertyDict["maximum"] as? Int {
                property.maxValue = maximum
            }

            if let description = propertyDict["description"] as? String {
                property.fieldDescription = description
                print("  📝 Property \(propertyName) has description: \(description)")
            } else {
                print("  ⚠️ Property \(propertyName) has no description")
            }

            if let transient = propertyDict["transient"] as? Bool {
                property.transient = transient
            }

            // Check if required
            property.isRequired = requiredFields.contains(propertyName)

            let propertyId = property.id
            if let existing = try modelContext.fetch(
                FetchDescriptor<PersistentProperty>(predicate: #Predicate { $0.id == propertyId })
            ).first {
                // See `definitionRowIdCollides`.
                if definitionRowIdCollides(
                    storedTypeName: existing.documentTypeName,
                    storedName: existing.name,
                    parsedTypeName: documentTypeName,
                    parsedName: propertyName
                ) {
                    print("⚠️ Skipping property \(documentTypeName).\(propertyName): its row id is taken by property \(existing.documentTypeName).\(existing.name)")
                    continue
                }
                parsedIds.insert(propertyId)
                replaceDefinition(of: existing, with: property)
                existing.documentType = documentType
                continue
            }

            // Link to document type
            parsedIds.insert(propertyId)
            property.documentType = documentType

            modelContext.insert(property)
            print("✅ Created property: \(propertyName) for document type: \(documentTypeName)")
        }
        return parsedIds
    }

    // MARK: - Helper Methods

    /// Whether the stored row found under a parsed index or property's id
    /// belongs to another definition. The id is the contract id, the type
    /// name and the index or property name concatenated without a
    /// separator, so `note`.`title` and `notet`.`itle` share one. Such a row
    /// is neither refreshed nor moved to the parsed type, and the parsed
    /// definition is skipped, since inserting it would collide on the unique
    /// id. The id scheme stays: the stored ids predate this check.
    private static func definitionRowIdCollides(
        storedTypeName: String,
        storedName: String,
        parsedTypeName: String,
        parsedName: String
    ) -> Bool {
        storedTypeName != parsedTypeName || storedName != parsedName
    }

    /// The definition a property schema's `$ref` names, when the reference is
    /// `#/$defs/<name>` and `definitions` holds a dictionary under `<name>`;
    /// `nil` otherwise, and the property is read as written.
    private static func referencedDefinition(
        of propertySchema: [String: Any],
        in definitions: [String: Any]
    ) -> [String: Any]? {
        let prefix = "#/$defs/"
        guard let reference = propertySchema["$ref"] as? String,
              reference.hasPrefix(prefix)
        else {
            return nil
        }
        return definitions[String(reference.dropFirst(prefix.count))] as? [String: Any]
    }

    private static func extractTokenName(from tokenDict: [String: Any], position: Int) -> String {
        // Try different possible locations for the name
        if let name = tokenDict["name"] as? String { return name }
        if let conventions = tokenDict["conventions"] as? [String: Any],
           let name = conventions["name"] as? String { return name }
        if let description = tokenDict["description"] as? String { return description }
        return "Token \(position)"
    }

    private static func extractTokenSupply(from tokenDict: [String: Any], key: String) -> String {
        // Handle different number formats
        if let supplyInt = tokenDict[key] as? Int {
            return String(supplyInt)
        }
        if let supplyDouble = tokenDict[key] as? Double {
            return String(format: "%.0f", supplyDouble)
        }
        if let supplyString = tokenDict[key] as? String {
            return supplyString
        }
        return "0"
    }

    /// Render a pre-programmed distribution amount to a canonical
    /// decimal string. JSONSerialization decodes numeric JSON values as
    /// `NSNumber` and string values as `String`; token amounts can
    /// exceed `Int.max`, so read through `UInt64`/`NSNumber` rather than
    /// `Int` to avoid truncating large balances. Returns `nil` for
    /// unparseable values so the caller can skip the malformed entry.
    private static func stringifyDistributionAmount(_ value: Any) -> String? {
        if let string = value as? String {
            return string
        }
        // `NSNumber` covers Int/UInt/Double bridged from JSON. Prefer a
        // lossless UInt64 read; fall back to the number's own string.
        if let number = value as? NSNumber {
            if let unsigned = UInt64(exactly: number) {
                return String(unsigned)
            }
            if let signed = Int64(exactly: number) {
                return String(signed)
            }
            return number.stringValue
        }
        if let unsigned = value as? UInt64 {
            return String(unsigned)
        }
        if let signed = value as? Int64 {
            return String(signed)
        }
        if let intValue = value as? Int {
            return String(intValue)
        }
        return nil
    }

    /// Render a once-per-identity `amount` to a canonical decimal string,
    /// accepting what the carrier type can hold: a non-negative integer that
    /// fits in `u64`, the protocol's `TokenAmount`.
    ///
    /// This checks the encoding, not the rule. rs-dpp's
    /// `validate_once_per_identity_distribution` narrows the value further
    /// (1 to `i64::MAX`) and enforced that when the contract was registered,
    /// so a contract that came from chain cannot carry anything outside it.
    /// Mirroring that range here would be a second copy of a protocol
    /// constant living where it cannot be kept in step.
    ///
    /// Still stricter than `stringifyDistributionAmount`, which hands any
    /// string back verbatim and stringifies negative or fractional numbers.
    /// That leniency is fine for the pre-programmed schedule, whose
    /// malformed entries are skipped one by one, but here it would make
    /// `"abc"`, `-5` or `1.5` read as a distribution the token does not
    /// have.
    ///
    /// JSON booleans bridge to `NSNumber` and would otherwise pass as 0 or
    /// 1, so they are rejected by identity against `CFBoolean` before the
    /// numeric read.
    private static func oncePerIdentityAmount(_ value: Any) -> String? {
        if CFGetTypeID(value as CFTypeRef) == CFBooleanGetTypeID() {
            return nil
        }
        if let string = value as? String {
            // `UInt64(_:)` rejects a fractional, negative or non-numeric
            // string and anything above `UInt64.max`; re-rendering the
            // parsed value drops leading zeros and a leading `+`.
            guard let parsed = UInt64(string.trimmingCharacters(in: .whitespaces)) else {
                return nil
            }
            return String(parsed)
        }
        // `NSNumber` covers every numeric JSON value. `UInt64(exactly:)`
        // fails on a negative, fractional or out-of-range number, which is
        // exactly the set the carrier cannot hold.
        if let number = value as? NSNumber, let exact = UInt64(exactly: number) {
            return String(exact)
        }
        return nil
    }

    /// Read a token's once-per-identity distribution out of its
    /// `distributionRules` block (protocol version 14).
    ///
    /// rs-dpp emits the block as
    /// `"oncePerIdentityDistribution": {"$formatVersion": "0", "amount": 5000}`.
    /// `amount` is a protocol `u64`, so it arrives as a JSON number up to
    /// 2^53 - 1 and as a decimal string above that; both normalise to an
    /// exact decimal string, which is what the value type carries.
    ///
    /// Returns nil when the block is absent, is not a dictionary, or carries
    /// an `amount` the `u64` carrier cannot hold. A malformed block
    /// therefore reads the same as "this token has no once-per-identity
    /// distribution" rather than claiming an amount that was never authored.
    /// Which amounts the protocol itself allows (1 to `i64::MAX`) is rs-dpp's
    /// rule, checked when the contract was registered, and is deliberately
    /// not mirrored here.
    ///
    /// This is the single place that shape is parsed:
    /// `PersistentToken.oncePerIdentityDistribution` derives its value by
    /// calling straight back into here.
    static func parseOncePerIdentityDistribution(
        _ value: Any?
    ) -> TokenOncePerIdentityDistribution? {
        guard let dict = value as? [String: Any],
              let amountValue = dict["amount"],
              let amount = oncePerIdentityAmount(amountValue) else {
            return nil
        }
        return TokenOncePerIdentityDistribution(amount: amount)
    }

    /// Whether a token configuration lets holders move the token to another
    /// identity (protocol version 14).
    ///
    /// rs-dpp writes `transferable` as a JSON bool on a format-1 token
    /// configuration and reads a missing key as true; a format-0
    /// configuration has no such key and is always transferable. The value
    /// is fixed when the contract is created: no token config update
    /// changes it.
    ///
    /// This is the single place that key is read:
    /// `PersistentToken.isTransferable` derives its value by calling
    /// straight back into here.
    static func parseTokenTransferable(_ tokenDict: [String: Any]) -> Bool {
        tokenDict["transferable"] as? Bool ?? true
    }

    private static func parseTokenConfiguration(token: PersistentToken, from tokenDict: [String: Any]) {
        // Basic properties
        // `maxSupply` is optional: absent or null means no cap, and an
        // explicit 0 is a cap of zero. `extractTokenSupply` answers "0" for
        // both, so the cap is read only when the field holds a value.
        if let maxSupply = tokenDict["maxSupply"], !(maxSupply is NSNull) {
            token.maxSupply = extractTokenSupply(from: tokenDict, key: "maxSupply")
        }

        if let decimals = tokenDict["decimals"] as? Int {
            token.decimals = decimals
        }

        if let description = tokenDict["description"] as? String {
            token.tokenDescription = description
        }

        // Status flags
        if let startAsPaused = tokenDict["startAsPaused"] as? Bool {
            token.isPaused = startAsPaused
        }

        if let allowTransfer = tokenDict["allowTransferToFrozenBalance"] as? Bool {
            token.allowTransferToFrozenBalance = allowTransfer
        }

        // Parse conventions/localizations
        if let conventions = tokenDict["conventions"] as? [String: Any] {
            if let decimals = conventions["decimals"] as? Int {
                token.decimals = decimals
            }
            if let localizations = conventions["localizations"] as? [String: Any] {
                var tokenLocalizations: [String: TokenLocalization] = [:]
                for (langCode, locData) in localizations {
                    if let locDict = locData as? [String: Any] {
                        // Skip format version keys
                        if langCode == "$formatVersion" { continue }

                        tokenLocalizations[langCode] = TokenLocalization(
                            singularForm: locDict["singular"] as? String ?? locDict["singularForm"] as? String ?? "",
                            pluralForm: locDict["plural"] as? String ?? locDict["pluralForm"] as? String ?? "",
                            description: locDict["description"] as? String
                        )
                    }
                }
                token.localizations = tokenLocalizations
            }
        }

        // Parse history keeping rules
        if let keepsHistory = tokenDict["keepsHistory"] as? [String: Any] {
            token.keepsTransferHistory = keepsHistory["keepsTransferHistory"] as? Bool ?? true
            token.keepsFreezingHistory = keepsHistory["keepsFreezingHistory"] as? Bool ?? true
            token.keepsMintingHistory = keepsHistory["keepsMintingHistory"] as? Bool ?? true
            token.keepsBurningHistory = keepsHistory["keepsBurningHistory"] as? Bool ?? true
            token.keepsDirectPricingHistory = keepsHistory["keepsDirectPricingHistory"] as? Bool ?? true
            token.keepsDirectPurchaseHistory = keepsHistory["keepsDirectPurchaseHistory"] as? Bool ?? true
        } else if let keepsHistory = tokenDict["keepsHistory"] as? Bool {
            // Simple boolean for all history
            token.keepsTransferHistory = keepsHistory
            token.keepsFreezingHistory = keepsHistory
            token.keepsMintingHistory = keepsHistory
            token.keepsBurningHistory = keepsHistory
            token.keepsDirectPricingHistory = keepsHistory
            token.keepsDirectPurchaseHistory = keepsHistory
        }

        // Parse control rules
        token.conventionsChangeRules = parseChangeControlRule(tokenDict["conventionsChangeRules"])
        token.maxSupplyChangeRules = parseChangeControlRule(tokenDict["maxSupplyChangeRules"])
        token.manualMintingRules = parseChangeControlRule(tokenDict["manualMintingRules"])
        token.manualBurningRules = parseChangeControlRule(tokenDict["manualBurningRules"])
        token.freezeRules = parseChangeControlRule(tokenDict["freezeRules"])
        token.unfreezeRules = parseChangeControlRule(tokenDict["unfreezeRules"])
        token.destroyFrozenFundsRules = parseChangeControlRule(tokenDict["destroyFrozenFundsRules"])
        token.emergencyActionRules = parseChangeControlRule(tokenDict["emergencyActionRules"])

        // Parse distribution rules
        if let distributionRules = tokenDict["distributionRules"] as? [String: Any] {
            // Perpetual distribution
            if let perpetual = distributionRules["perpetualDistribution"] as? [String: Any] {
                var dist = TokenPerpetualDistribution()
                if let distType = perpetual["distributionType"] {
                    // Convert to JSON string for storage
                    if let jsonData = try? JSONSerialization.data(withJSONObject: distType, options: []),
                       let jsonString = String(data: jsonData, encoding: .utf8) {
                        dist.distributionType = jsonString
                    } else {
                        dist.distributionType = "{}"
                    }
                }
                // The recipient arrives as the flat, `$type`-tagged map that
                // rs-dpp has emitted since 4.0.0-beta.4, for example
                // {"$type": "contractOwner"} or
                // {"$type": "identity", "identity": "<base58>"}. The old bare
                // string shape ("ContractOwner") is neither emitted nor
                // accepted any more, so it is not parsed here.
                if let recipient = perpetual["distributionRecipient"] as? [String: Any],
                   let wireType = recipient["$type"] as? String {
                    switch wireType {
                    case TokenDistributionRecipient.WireType.contractOwner:
                        dist.distributionRecipient = TokenDistributionRecipient.contractOwner.rawValue
                    case TokenDistributionRecipient.WireType.identity:
                        if let identityBase58 = recipient["identity"] as? String {
                            // Already base58 on the wire, store it verbatim.
                            dist.distributionRecipient = TokenDistributionRecipient.identity(identityBase58)
                        } else {
                            // Malformed `identity` variant (missing or
                            // non-string `identity`): keep the raw `$type`
                            // instead of crashing or claiming a recipient we
                            // do not have.
                            dist.distributionRecipient = wireType
                        }
                    case TokenDistributionRecipient.WireType.evonodesByParticipation:
                        dist.distributionRecipient = TokenDistributionRecipient.evonodesByParticipation.rawValue
                    default:
                        // A variant added by a newer protocol version. Store
                        // the raw discriminator so the value is visible rather
                        // than silently replaced by the init default.
                        dist.distributionRecipient = wireType
                    }
                }
                // Set enabled flag if it exists (defaults to true in init)
                if let enabled = perpetual["enabled"] as? Bool {
                    dist.enabled = enabled
                } else {
                    dist.enabled = true // Default to enabled if not specified
                }
                token.perpetualDistribution = dist
            }

            // The once-per-identity distribution is parsed too, but not
            // here: it has no column on `PersistentToken`, so it is derived
            // from the contract JSON persisted on the owning
            // `PersistentDataContract` through
            // `PersistentToken.oncePerIdentityDistribution`, which calls
            // `parseOncePerIdentityDistribution` above. Adding a stored
            // property instead would move the model's entity hash and cost a
            // schema version (see `DashModelContainer.modelTypes`).

            // Pre-programmed distribution
            if let preProgrammed = distributionRules["preProgrammedDistribution"] as? [String: Any] {
                var dist = TokenPreProgrammedDistribution()

                // Real contract JSON shape (rs-dpp): a `distributions`
                // map keyed by timestamp-in-milliseconds, each value a
                // map of recipient-base58 -> amount. Flatten it into the
                // existing `DistributionEvent` list so downstream
                // eligibility checks (see `resolveClaim`) can find the
                // recipient. Amounts may be encoded as JSON numbers or
                // strings — including large UInt64 values — so render
                // whatever we get back to a canonical decimal string.
                if let distributions = preProgrammed["distributions"] as? [String: Any] {
                    var events: [DistributionEvent] = []
                    for (timestampKey, recipientsAny) in distributions {
                        guard let recipients = recipientsAny as? [String: Any] else { continue }
                        let triggerTime: Date? = UInt64(timestampKey).map {
                            Date(timeIntervalSince1970: Double($0) / 1000.0)
                        }
                        for (recipient, amountAny) in recipients {
                            guard let amountString = Self.stringifyDistributionAmount(amountAny) else {
                                continue
                            }
                            var event = DistributionEvent(
                                triggerTime: triggerTime ?? Date(),
                                amount: amountString,
                                recipient: recipient
                            )
                            if triggerTime == nil {
                                event.triggerTime = nil
                            }
                            events.append(event)
                        }
                    }
                    dist.distributionSchedule = events
                } else if let schedule = preProgrammed["distributionSchedule"] as? [[String: Any]] {
                    // Backward-compat: older/synthetic shape carrying an
                    // explicit array of pre-built event dictionaries.
                    dist.distributionSchedule = schedule.compactMap { eventDict in
                        guard let amount = eventDict["amount"] as? String else { return nil }
                        var event = DistributionEvent(
                            triggerTime: Date(),
                            amount: amount
                        )
                        if let triggerType = eventDict["triggerType"] as? String {
                            event.triggerType = triggerType
                        }
                        if let time = eventDict["triggerTime"] as? TimeInterval {
                            event.triggerTime = Date(timeIntervalSince1970: time)
                        }
                        if let block = eventDict["triggerBlock"] as? Int64 {
                            event.triggerBlock = block
                        }
                        if let condition = eventDict["triggerCondition"] as? String {
                            event.triggerCondition = condition
                        }
                        if let recipient = eventDict["recipient"] as? String {
                            event.recipient = recipient
                        }
                        if let desc = eventDict["description"] as? String {
                            event.description = desc
                        }
                        return event
                    }
                }
                token.preProgrammedDistribution = dist
            }

            // New tokens destination
            if let destinationId = distributionRules["newTokensDestinationIdentity"] as? String,
               let destinationData = Data.identifier(fromBase58: destinationId) {
                token.newTokensDestinationIdentity = destinationData
            }

            // Minting destination choice
            if let allowChoice = distributionRules["mintingAllowChoosingDestination"] as? Bool {
                token.mintingAllowChoosingDestination = allowChoice
            }

            // Store distribution change rules
            var changeRules = TokenDistributionChangeRules()
            changeRules.perpetualDistributionRules = parseChangeControlRule(distributionRules["perpetualDistributionRules"])
            changeRules.newTokensDestinationIdentityRules = parseChangeControlRule(distributionRules["newTokensDestinationIdentityRules"])
            changeRules.mintingAllowChoosingDestinationRules = parseChangeControlRule(distributionRules["mintingAllowChoosingDestinationRules"])
            changeRules.changeDirectPurchasePricingRules = parseChangeControlRule(distributionRules["changeDirectPurchasePricingRules"])
            token.distributionChangeRules = changeRules
        }

        // Parse marketplace rules
        if let marketplaceRules = tokenDict["marketplaceRules"] as? [String: Any] {
            if let tradeMode = parseTokenTradeMode(marketplaceRules["tradeMode"]) {
                token.tradeMode = tradeMode
            }
            token.tradeModeChangeRules = parseChangeControlRule(marketplaceRules["tradeModeChangeRules"])
        }

        // Main control group
        if let mainControlGroup = tokenDict["mainControlGroup"] as? Int {
            token.mainControlGroupPosition = mainControlGroup
        }

        if let canModify = tokenDict["mainControlGroupCanBeModified"] as? String {
            token.mainControlGroupCanBeModified = canModify
        }
    }

    /// rs-dpp writes `TokenTradeMode` externally tagged: `NotTradeable` as a
    /// bare string, and `Tradeable` (protocol version 16) as an object holding
    /// its fields, `{"Tradeable": {"minFill": 1000}}`. The variant name, the
    /// string or the object's single key, is the mode; `minFill` is not kept.
    private static func parseTokenTradeMode(_ value: Any?) -> TokenTradeMode? {
        if let name = value as? String {
            return TokenTradeMode(rawValue: name)
        }
        if let tagged = value as? [String: Any], tagged.count == 1, let name = tagged.keys.first {
            return TokenTradeMode(rawValue: name)
        }
        return nil
    }

    private static func parseChangeControlRule(_ ruleData: Any?) -> ChangeControlRules? {
        guard let ruleContainer = ruleData as? [String: Any] else { return nil }

        // Handle V0 format where the actual rules are nested under "V0" key
        let rule: [String: Any]
        if let v0Rules = ruleContainer["V0"] as? [String: Any] {
            rule = v0Rules
        } else {
            // Fall back to direct format if not wrapped in V0
            rule = ruleContainer
        }

        var controlRules = ChangeControlRules.mostRestrictive()

        // Both action-taker fields arrive as the flat, `$type`-tagged
        // map that rs-dpp has emitted since 4.0.0-beta.4, for example
        // {"$type": "contractOwner"} or
        // {"$type": "group", "position": 3}. The old bare string shape
        // ("ContractOwner") is neither emitted nor accepted any more,
        // so it is not parsed here.
        if let authorized = parseAuthorizedActionTakers(rule["authorizedToMakeChange"]) {
            controlRules.authorizedToMakeChange = authorized
        }

        if let admin = parseAuthorizedActionTakers(rule["adminActionTakers"]) {
            controlRules.adminActionTakers = admin
        }

        // The boolean flags are read from both snake_case and camelCase.
        if let flag = rule["changing_authorized_action_takers_to_no_one_allowed"] as? Bool ?? rule["changingAuthorizedActionTakersToNoOneAllowed"] as? Bool {
            controlRules.changingAuthorizedActionTakersToNoOneAllowed = flag
        }

        if let flag = rule["changing_admin_action_takers_to_no_one_allowed"] as? Bool ?? rule["changingAdminActionTakersToNoOneAllowed"] as? Bool {
            controlRules.changingAdminActionTakersToNoOneAllowed = flag
        }

        if let flag = rule["self_changing_admin_action_takers_allowed"] as? Bool ?? rule["selfChangingAdminActionTakersAllowed"] as? Bool {
            controlRules.selfChangingAdminActionTakersAllowed = flag
        }

        return controlRules
    }

    /// Map one rs-dpp `AuthorizedActionTakers` wire value onto the
    /// canonical string the persistence layer stores and the example app
    /// compares against (see `AuthorizedActionTakers`).
    ///
    /// Returns nil when the value is missing or is not a `$type`-tagged
    /// map, so the caller keeps whatever default it started from.
    private static func parseAuthorizedActionTakers(_ value: Any?) -> String? {
        guard let taker = value as? [String: Any],
              let wireType = taker["$type"] as? String else {
            return nil
        }

        switch wireType {
        case AuthorizedActionTakers.WireType.noOne:
            return AuthorizedActionTakers.noOne.rawValue
        case AuthorizedActionTakers.WireType.contractOwner:
            return AuthorizedActionTakers.contractOwner.rawValue
        case AuthorizedActionTakers.WireType.mainGroup:
            return AuthorizedActionTakers.mainGroup.rawValue
        case AuthorizedActionTakers.WireType.identity:
            guard let identityBase58 = taker["identity"] as? String else {
                // Tagged as an identity but carrying no usable id: keep
                // the discriminator rather than name an identity we do
                // not have.
                return wireType
            }
            return AuthorizedActionTakers.identity(identityBase58)
        case AuthorizedActionTakers.WireType.group:
            // JSONSerialization hands back an NSNumber for `position`.
            guard let position = taker["position"] as? Int else {
                return wireType
            }
            return AuthorizedActionTakers.group(position)
        default:
            // A variant added by a newer protocol version. Store the raw
            // discriminator so the value stays visible rather than being
            // silently collapsed to the most restrictive default.
            return wireType
        }
    }
}
