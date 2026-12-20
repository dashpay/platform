package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import org.dashfoundation.dashsdk.identity.DataContractUpdateSource
import org.dashfoundation.dashsdk.wallet.createPrivateDocumentEntry
import org.dashfoundation.dashsdk.wallet.privateDocumentCreateFee
import org.dashfoundation.dashsdk.wallet.privateDocumentRecipientKeys

/**
 * The contracts area's module, `DashSdkContracts`: the codegen spec of
 * `src/NativeDashSdkContracts.ts` over the Kotlin SDK. Data contracts,
 * documents, contract moderation, private document entries and GroveDB path
 * elements.
 *
 * Each call reads every argument first ([ContractArgs], [ContractsArgs]),
 * then makes its Kotlin SDK call and converts the result
 * ([ContractsResults]). JSON the SDK hands over crosses as that text. A
 * query the SDK makes on a fetched contract handle (`Sdk.contracts.fetch`)
 * fetches it, makes the query and closes the handle, as KotlinExampleApp
 * does. Where a Kotlin SDK parameter has a default and the argument was left
 * out, the call either leaves the parameter out or passes the SDK's own
 * default value, which is the same.
 *
 * A call whose feature only the Swift SDK has reads its arguments, then
 * rejects with the `bridge` error of [Unavailable.onAndroid].
 */
class DashSdkContractsModule(reactContext: ReactApplicationContext) : NativeDashSdkContractsSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    /** The contract sections every create, preview and update reads. */
    private class Sections(args: ContractArgs) {
        val owner = args.id("ownerIdentityId")
        val documents = args.string("documentSchemasJson")
        val tokens = args.optString("tokenSchemasJson")
        val groups = args.optString("groupsJson")
        val keywords = args.optString("keywordsJson")
        val description = args.optString("description")
        val config = args.optString("contractConfigJson")
    }

    /** A document by its 32-byte ids, as the transitions read it. */
    private class DocumentRef(args: ContractArgs) {
        val contract = args.id("contractId")
        val type = args.string("documentType")
        val document = args.id("documentId")
    }

    /** The fields of `DocumentAggregateArgs` (and the `property` of a sum). */
    private class Aggregate(args: ContractArgs, needsProperty: Boolean) {
        val contract = args.string("contractId")
        val type = args.string("documentType")
        val property = if (needsProperty) args.string("property") else null
        val whereJson = args.optString("where")
        val orderBy = args.optString("orderBy")
        val groupBy = args.optString("groupBy")

        /** Left out: the SDK's own default, -1 (the server's). */
        val limit = args.optLong("limit") ?: -1L
    }

    // ── Data contracts ─────────────────────────────────────────────────

    /** `Sdk.contracts.fetchJson(contractId)`. */
    override fun fetchDataContract(managerId: String?, contractId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(contractId, "contractId")
        entry(managerId).sdk.contracts.fetchJson(id)
    }

    /** `Sdk.contracts.fetchWithSerialization(contractId)`. */
    override fun fetchDataContractWithSerialization(managerId: String?, contractId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(contractId, "contractId")
            entry(managerId).sdk.contracts.fetchWithSerialization(id)?.let { map(ContractsResults.withSerialization(it)) }
        }

    /** `Sdk.contracts.loadKnownContracts(contracts)`. */
    override fun loadKnownContracts(managerId: String?, contracts: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val known = ContractsArgs.objects(contracts, "contracts").map { it.string("contractId") to it.bytes("serialization") }
            entry(managerId).sdk.contracts.loadKnownContracts(known)
            null
        }

    /** Not available: the Kotlin SDK has no contract history query. */
    override fun fetchDataContractHistory(
        managerId: String?,
        contractId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        Marshal.present(contractId, "contractId")
        ContractArgs.optional(options, "options")?.let {
            it.optCount("limit")
            it.optCount("offset")
            it.optDecimal("startAtMs")
        }
        throw BridgeException(Unavailable.onAndroid("fetchDataContractHistory", "SDK.dataContractGetHistory"))
    }

    /** Not available: the Kotlin SDK has no multiple-contract query. */
    override fun fetchDataContracts(managerId: String?, contractIds: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            ContractsArgs.strings(contractIds, "contractIds")
            throw BridgeException(Unavailable.onAndroid("fetchDataContracts", "SDK.dataContractGetMultiple"))
        }

    /** `Sdk.contracts.fetchByRange(limit, startAfter, startAt, idsOnly)`. */
    override fun fetchDataContractsByRange(managerId: String?, options: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = ContractArgs.optional(options, "options")
            // Left out: the SDK's own defaults, limit 0 (its 100) and idsOnly false.
            val limit = given?.optCount("limit") ?: 0
            val startAfter = given?.optString("startAfter")
            val startAt = given?.optString("startAt")
            val idsOnly = given?.optBoolean("idsOnly") ?: false
            entry(managerId).sdk.contracts.fetchByRange(limit, startAfter, startAt, idsOnly)
        }

    /** `Sdk.tokenQueries.contractInfo(tokenId)`. */
    override fun getTokenContractInfo(managerId: String?, tokenId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(tokenId, "tokenId")
        entry(managerId).sdk.tokenQueries.contractInfo(id)
    }

    /** `Sdk.contracts.propertyConstraints(serializedContract, documentType)`. */
    override fun documentPropertyConstraints(
        managerId: String?,
        serializedContract: String?,
        documentType: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.bytes(Marshal.present(serializedContract, "serializedContract"), "serializedContract")
        val type = Marshal.present(documentType, "documentType")
        array(entry(managerId).sdk.contracts.propertyConstraints(contract, type).map(ContractsResults::propertyConstraint))
    }

    /** `Sdk.contracts.checkPropertyConstraints(serializedContract, documentType, propertiesJson, ownerId)`. */
    override fun checkDocumentPropertyConstraints(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = ContractArgs.of(args, "args")
            val contract = given.bytes("serializedContract")
            val type = given.string("documentType")
            val properties = given.string("propertiesJson")
            val owner = given.id("ownerId")
            val violation = entry(managerId).sdk.contracts.checkPropertyConstraints(contract, type, properties, owner)
            ContractsResults.violation(violation)?.let { map(it) }
        }

    /** `DataContractUpdateSource.split(text)`. */
    override fun splitDataContractUpdateSource(text: String?, promise: Promise) = calls.run(promise) {
        map(ContractsResults.updateSource(DataContractUpdateSource.split(Marshal.present(text, "text"))))
    }

    /** `ManagedPlatformWallet.dataContracts.create(..., signerHandle)`. */
    override fun createDataContract(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val s = Sections(ContractArgs.of(args, "args"))
            val entry = entry(managerId)
            val id = entry.wallet(walletBytes).dataContracts.create(
                ownerIdentityId = s.owner,
                documentsSchemaJson = s.documents,
                tokensSchemaJson = s.tokens,
                groupsSchemaJson = s.groups,
                keywordsJson = s.keywords,
                description = s.description,
                configJson = s.config,
                signerHandle = entry.manager.signerHandle,
            )
            Marshal.hex(id)
        }

    /** `ManagedPlatformWallet.dataContracts.previewUpdate(...)`. */
    override fun previewDataContractUpdate(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val contract = given.id("contractId")
        val s = Sections(given)
        val preview = entry(managerId).wallet(walletBytes).dataContracts.previewUpdate(
            ownerIdentityId = s.owner,
            contractId = contract,
            documentsSchemaJson = s.documents,
            tokensSchemaJson = s.tokens,
            groupsSchemaJson = s.groups,
            keywordsJson = s.keywords,
            description = s.description,
            configJson = s.config,
        )
        map(ContractsResults.updatePreview(preview))
    }

    /** `ManagedPlatformWallet.dataContracts.update(..., expectedCurrentVersion, signerHandle)`. */
    override fun updateDataContract(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val contract = given.id("contractId")
            val s = Sections(given)
            val expected = given.optCount("expectedCurrentVersion")
            val entry = entry(managerId)
            val contracts = entry.wallet(walletBytes).dataContracts
            val id = if (expected == null) {
                contracts.update(
                    ownerIdentityId = s.owner, contractId = contract, documentsSchemaJson = s.documents,
                    tokensSchemaJson = s.tokens, groupsSchemaJson = s.groups, keywordsJson = s.keywords,
                    description = s.description, configJson = s.config, signerHandle = entry.manager.signerHandle,
                )
            } else {
                contracts.update(
                    ownerIdentityId = s.owner, contractId = contract, documentsSchemaJson = s.documents,
                    tokensSchemaJson = s.tokens, groupsSchemaJson = s.groups, keywordsJson = s.keywords,
                    description = s.description, configJson = s.config, expectedCurrentVersion = expected.toLong(),
                    signerHandle = entry.manager.signerHandle,
                )
            }
            Marshal.hex(id)
        }

    // ── Documents: reads ───────────────────────────────────────────────

    /** `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.search(contract, documentType, whereJson, orderByJson, limit)`. */
    override fun queryDocuments(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = ContractArgs.of(args, "args")
        val contractId = given.string("contractId")
        val type = given.string("documentType")
        val whereJson = given.optString("where")
        val orderBy = given.optString("orderBy")
        // Left out: the SDK's own default, 0 (its 100).
        val limit = given.optCount("limit") ?: 0
        val sdk = entry(managerId).sdk
        sdk.contracts.fetch(contractId).use { contract ->
            sdk.documents.search(contract, type, whereJson, orderBy, limit)
        }
    }

    /** `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.fetch(contract, documentType, documentId)`. */
    override fun fetchDocument(
        managerId: String?,
        contractId: String?,
        documentType: String?,
        documentId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val contractText = Marshal.present(contractId, "contractId")
        val type = Marshal.present(documentType, "documentType")
        val document = Marshal.present(documentId, "documentId")
        val sdk = entry(managerId).sdk
        sdk.contracts.fetch(contractText).use { contract -> sdk.documents.fetch(contract, type, document) }
    }

    /** `Sdk.documents.history(contractId, documentType, documentId, filter, limit)`. */
    override fun fetchDocumentHistory(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = ContractArgs.of(args, "args")
        val contract = given.string("contractId")
        val type = given.string("documentType")
        val document = given.string("documentId")
        val filter = given.optObj("filter")?.let(ContractsArgs::historyFilter)
        // Left out: the SDK's own default, 0.
        val limit = given.optCount("limit") ?: 0
        val documents = entry(managerId).sdk.documents
        if (filter == null) {
            documents.history(contract, type, document, limit = limit)
        } else {
            documents.history(contract, type, document, filter, limit)
        }
    }

    /** `Sdk.documents.lifecycle(contractId, documentType, documentId)`. */
    override fun documentLifecycle(
        managerId: String?,
        contractId: String?,
        documentType: String?,
        documentId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val type = Marshal.present(documentType, "documentType")
        val document = Marshal.present(documentId, "documentId")
        ContractsResults.lifecycle(entry(managerId).sdk.documents.lifecycle(contract, type, document))?.let { map(it) }
    }

    /** `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.count(...)`. */
    override fun countDocuments(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val a = Aggregate(ContractArgs.of(args, "args"), needsProperty = false)
        val sdk = entry(managerId).sdk
        sdk.contracts.fetch(a.contract).use { contract ->
            sdk.documents.count(contract, a.type, a.whereJson, a.orderBy, a.groupBy, a.limit)
        }
    }

    /** `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.sum(...)`. */
    override fun sumDocuments(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val a = Aggregate(ContractArgs.of(args, "args"), needsProperty = true)
        val sdk = entry(managerId).sdk
        sdk.contracts.fetch(a.contract).use { contract ->
            sdk.documents.sum(contract, a.type, a.property.orEmpty(), a.whereJson, a.orderBy, a.groupBy, a.limit)
        }
    }

    /** `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.average(...)`. */
    override fun averageDocuments(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val a = Aggregate(ContractArgs.of(args, "args"), needsProperty = true)
        val sdk = entry(managerId).sdk
        sdk.contracts.fetch(a.contract).use { contract ->
            sdk.documents.average(contract, a.type, a.property.orEmpty(), a.whereJson, a.orderBy, a.groupBy, a.limit)
        }
    }

    // ── Documents: transitions ─────────────────────────────────────────

    /** `PlatformWalletManager.documentTransactions.create(walletHandle, ownerId, ..., signerHandle, maxContestFund)`. */
    override fun createDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val owner = given.id("ownerIdentityId")
            val contract = given.id("contractId")
            val type = given.string("documentType")
            val properties = given.string("propertiesJson")
            val maxContestFund = given.optDecimal("maxContestFund")
            val entry = entry(managerId)
            entry.manager.documentTransactions.create(
                walletHandle = entry.wallet(walletBytes).handle,
                ownerId = owner,
                contractId = contract,
                documentType = type,
                propertiesJson = properties,
                signerHandle = entry.manager.signerHandle,
                maxContestFund = maxContestFund,
            )
        }

    /** `PlatformWalletManager.documentTransactions.replace(...)`. */
    override fun replaceDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val owner = given.id("ownerIdentityId")
            val properties = given.string("propertiesJson")
            val entry = entry(managerId)
            entry.manager.documentTransactions.replace(
                entry.wallet(walletBytes).handle, owner, ref.contract, ref.type, ref.document, properties,
                entry.manager.signerHandle,
            )
        }

    /** `PlatformWalletManager.documentTransactions.delete(...)`. */
    override fun deleteDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val owner = given.id("ownerIdentityId")
            val entry = entry(managerId)
            Marshal.hex(
                entry.manager.documentTransactions.delete(
                    entry.wallet(walletBytes).handle, owner, ref.contract, ref.type, ref.document,
                    entry.manager.signerHandle,
                ),
            )
        }

    /** `PlatformWalletManager.documentTransactions.deleteByValues(...)`. */
    override fun deleteDocumentByValues(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val owner = given.id("ownerIdentityId")
            val properties = given.string("propertiesJson")
            val entry = entry(managerId)
            Marshal.hex(
                entry.manager.documentTransactions.deleteByValues(
                    entry.wallet(walletBytes).handle, owner, ref.contract, ref.type, ref.document, properties,
                    entry.manager.signerHandle,
                ),
            )
        }

    /** `PlatformWalletManager.documentTransactions.eraseAndObserve(...)`. */
    override fun eraseDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val submitter = given.id("submittingIdentityId")
            val entry = entry(managerId)
            val outcome = entry.manager.documentTransactions.eraseAndObserve(
                entry.wallet(walletBytes).handle, submitter, ref.contract, ref.type, ref.document,
                entry.manager.signerHandle,
            )
            map(ContractsResults.eraseOutcome(outcome))
        }

    /** `PlatformWalletManager.documentTransactions.transfer(...)`. */
    override fun transferDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val owner = given.id("ownerIdentityId")
            val recipient = given.id("recipientId")
            val entry = entry(managerId)
            entry.manager.documentTransactions.transfer(
                entry.wallet(walletBytes).handle, owner, ref.contract, ref.type, ref.document, recipient,
                entry.manager.signerHandle,
            )
        }

    /** `PlatformWalletManager.documentTransactions.setPrice(...)`. */
    override fun setDocumentPrice(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val owner = given.id("ownerIdentityId")
            val price = given.decimal("price")
            val entry = entry(managerId)
            entry.manager.documentTransactions.setPrice(
                entry.wallet(walletBytes).handle, owner, ref.contract, ref.type, ref.document, price,
                entry.manager.signerHandle,
            )
        }

    /** `PlatformWalletManager.documentTransactions.purchase(...)`. */
    override fun purchaseDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val purchaser = given.id("purchaserId")
            val price = given.decimal("price")
            val entry = entry(managerId)
            entry.manager.documentTransactions.purchase(
                entry.wallet(walletBytes).handle, purchaser, ref.contract, ref.type, ref.document, price,
                entry.manager.signerHandle,
            )
        }

    // ── Contract moderation: reads ─────────────────────────────────────

    /** `Sdk.contractModeration.status(contractId, identityId, lists)`. */
    override fun contractModerationStatus(
        managerId: String?,
        contractId: String?,
        identityId: String?,
        lists: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val identity = Marshal.present(identityId, "identityId")
        val chosen = lists?.let { array ->
            ContractsArgs.strings(array, "lists").mapIndexed { index, name ->
                ContractsArgs.moderationList(name, "lists[$index]")
            }
        }
        entry(managerId).sdk.contractModeration.status(contract, identity, chosen)
            ?.let { map(ContractsResults.status(it)) }
    }

    /** `Sdk.contractModeration.entries(contractId, list, startAfter, limit)`. */
    override fun contractModerationEntries(
        managerId: String?,
        contractId: String?,
        list: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val which = ContractsArgs.moderationList(Marshal.present(list, "list"), "list")
        val given = ContractArgs.optional(options, "options")
        val startAfter = given?.optString("startAfter")
        val limit = given?.optUInt("limit")
        entry(managerId).sdk.contractModeration.entries(contract, which, startAfter, limit)
            ?.let { map(ContractsResults.entriesPage(it)) }
    }

    /** `Sdk.contractModeration.documentRemovals(contractId, documentTypeName, startAfter, limit)`. */
    override fun contractDocumentRemovals(
        managerId: String?,
        contractId: String?,
        documentTypeName: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val type = Marshal.present(documentTypeName, "documentTypeName")
        val given = ContractArgs.optional(options, "options")
        val startAfter = given?.optString("startAfter")
        val limit = given?.optUInt("limit")
        entry(managerId).sdk.contractModeration.documentRemovals(contract, type, startAfter, limit)
            ?.let { map(ContractsResults.removalsPage(it)) }
    }

    /** `Sdk.contractModeration.documentRemovals(contractId, documentTypeName, documentIds)`. */
    override fun contractDocumentRemovalsByIds(
        managerId: String?,
        contractId: String?,
        documentTypeName: String?,
        documentIds: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val type = Marshal.present(documentTypeName, "documentTypeName")
        val ids = ContractsArgs.strings(documentIds, "documentIds")
        entry(managerId).sdk.contractModeration.documentRemovals(contract, type, ids)
            ?.let { map(ContractsResults.removalsPage(it)) }
    }

    /** `Sdk.contractModeration.teamActions(contractId, status, startAtActionId, startAtActionIdIncluded, limit)`. */
    override fun contractTeamActions(
        managerId: String?,
        contractId: String?,
        status: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val which = ContractsArgs.teamActionStatus(Marshal.present(status, "status"), "status")
        val given = ContractArgs.optional(options, "options")
        val startAt = given?.optString("startAtActionId")
        // Left out: the SDK's own default, false.
        val included = given?.optBoolean("startAtActionIdIncluded") ?: false
        val limit = given?.optUInt("limit")
        entry(managerId).sdk.contractModeration.teamActions(contract, which, startAt, included, limit)
            ?.let { map(ContractsResults.teamActionsPage(it)) }
    }

    /** `Sdk.contractModeration.teamActionSigners(contractId, status, actionId)`. */
    override fun contractTeamActionSigners(
        managerId: String?,
        contractId: String?,
        status: String?,
        actionId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val which = ContractsArgs.teamActionStatus(Marshal.present(status, "status"), "status")
        val action = Marshal.present(actionId, "actionId")
        entry(managerId).sdk.contractModeration.teamActionSigners(contract, which, action)
            ?.let { map(mapOf("signerIds" to it.signerIds)) }
    }

    /** `Sdk.contractModeration.actionCounts(contractId)`. */
    override fun contractModerationActionCounts(managerId: String?, contractId: String?, promise: Promise) =
        calls.run(promise) {
            val contract = Marshal.present(contractId, "contractId")
            entry(managerId).sdk.contractModeration.actionCounts(contract)
                ?.let { map(ContractsResults.actionCounts(it)) }
        }

    /** `Sdk.contractModeration.feePots(contractId)`. */
    override fun contractFeePots(managerId: String?, contractId: String?, promise: Promise) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        entry(managerId).sdk.contractModeration.feePots(contract)?.let { map(ContractsResults.feePots(it)) }
    }

    // ── Contract moderation: the wallet's actions (Swift SDK only) ─────

    /** The arguments of a wallet call, read before it rejects as not available. */
    private fun readWalletCall(managerId: String?, walletId: String?) {
        Marshal.present(managerId, "managerId")
        calls.walletIdBytes(walletId)
    }

    /** The arguments of the moderator calls on one document. */
    private fun readModeratedDocument(args: ReadableMap?): ContractArgs {
        val given = ContractArgs.of(args, "args")
        given.id("moderatorIdentityId")
        given.id("contractId")
        given.string("documentTypeName")
        given.id("documentId")
        readReason(given.obj("reason"))
        return given
    }

    private fun readReason(reason: ContractArgs) {
        reason.string("text")
        reason.optId("reasonDocumentId")
    }

    /** Not available: the Kotlin SDK has no contract fee claims. */
    override fun contractFeeClaimEligibility(
        managerId: String?,
        walletId: String?,
        contractId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        readWalletCall(managerId, walletId)
        identityIdBytes(contractId, "contractId")
        throw BridgeException(Unavailable.onAndroid("contractFeeClaimEligibility", "ManagedPlatformWallet.contractFeeClaimEligibility"))
    }

    /** Not available: the Kotlin SDK has no contract fee claims. */
    override fun claimContractFees(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            readWalletCall(managerId, walletId)
            val given = ContractArgs.of(args, "args")
            given.id("claimantIdentityId")
            given.id("contractId")
            given.string("pot")
            throw BridgeException(Unavailable.onAndroid("claimContractFees", "ManagedPlatformWallet.claimContractFees"))
        }

    /** Not available: the Kotlin SDK has no moderation offer. */
    override fun contractModerationOffer(
        managerId: String?,
        walletId: String?,
        contractId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        readWalletCall(managerId, walletId)
        identityIdBytes(contractId, "contractId")
        throw BridgeException(Unavailable.onAndroid("contractModerationOffer", "ManagedPlatformWallet.contractModerationOffer"))
    }

    /** Not available: the Kotlin SDK has no moderation writes. */
    override fun moderateContractUser(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            readWalletCall(managerId, walletId)
            val given = ContractArgs.of(args, "args")
            given.id("moderatorIdentityId")
            given.id("contractId")
            given.id("targetIdentityId")
            given.string("action")
            given.optDecimal("suspendUntilMs")
            readReason(given.obj("reason"))
            throw BridgeException(Unavailable.onAndroid("moderateContractUser", "ManagedPlatformWallet.moderateContractUser"))
        }

    /** Not available: the Kotlin SDK has no moderation writes. */
    override fun deleteContractDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            readWalletCall(managerId, walletId)
            readModeratedDocument(args)
            throw BridgeException(Unavailable.onAndroid("deleteContractDocument", "ManagedPlatformWallet.deleteContractDocument"))
        }

    /** Not available: the Kotlin SDK has no moderation writes. */
    override fun restoreContractDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            readWalletCall(managerId, walletId)
            val given = ContractArgs.of(args, "args")
            given.id("moderatorIdentityId")
            given.id("contractId")
            given.string("documentTypeName")
            given.bytes("documentBytes")
            throw BridgeException(Unavailable.onAndroid("restoreContractDocument", "ManagedPlatformWallet.restoreContractDocument"))
        }

    /** Not available: the Kotlin SDK has no moderation writes. */
    override fun changeContractDocumentFields(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        readWalletCall(managerId, walletId)
        readModeratedDocument(args).string("fieldsJson")
        throw BridgeException(
            Unavailable.onAndroid("changeContractDocumentFields", "ManagedPlatformWallet.changeContractDocumentFields"),
        )
    }

    /** Not available: the Kotlin SDK has no moderation writes. */
    override fun proposeSettledContractDocumentDeletion(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        readWalletCall(managerId, walletId)
        readModeratedDocument(args)
        throw BridgeException(
            Unavailable.onAndroid(
                "proposeSettledContractDocumentDeletion",
                "ManagedPlatformWallet.proposeSettledContractDocumentDeletion",
            ),
        )
    }

    /** Not available: the Kotlin SDK has no moderation writes. */
    override fun approveContractTeamAction(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        readWalletCall(managerId, walletId)
        val given = ContractArgs.of(args, "args")
        given.id("moderatorIdentityId")
        given.id("contractId")
        given.id("actionId")
        throw BridgeException(Unavailable.onAndroid("approveContractTeamAction", "ManagedPlatformWallet.approveContractTeamAction"))
    }

    // ── Private document entries ───────────────────────────────────────

    /** `ManagedPlatformWallet.privateDocuments.readPrivateDocumentEntries(contractId, documentTypeName, mnemonicResolverHandle, maxPages = maxPages)`. */
    override fun readPrivateDocumentEntries(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val contract = given.id("contractId")
        val type = given.string("documentTypeName")
        val maxPages = given.count("maxPages")
        val entry = entry(managerId)
        val read = entry.wallet(walletBytes).privateDocuments.readPrivateDocumentEntries(
            contractId = contract,
            documentTypeName = type,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
            maxPages = maxPages,
        )
        map(ContractsResults.privateRead(read))
    }

    /** `PlatformWalletManager.privateDocumentRecipientKeys(identityId)`. */
    override fun privateDocumentRecipientKeys(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            array(manager(managerId).privateDocumentRecipientKeys(identity).map(ContractsResults::recipientKey))
        }

    /** `PlatformWalletManager.privateDocumentCreateFee(contractId, documentTypeName[, entryCount])`. */
    override fun privateDocumentCreateFee(
        managerId: String?,
        contractId: String?,
        documentTypeName: String?,
        entryCount: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = identityIdBytes(contractId, "contractId")
        val type = Marshal.present(documentTypeName, "documentTypeName")
        val count = entryCount?.let { Marshal.count(it, "entryCount") }
        val manager = manager(managerId)
        val fee = if (count == null) {
            manager.privateDocumentCreateFee(contract, type)
        } else {
            manager.privateDocumentCreateFee(contract, type, count)
        }
        Marshal.decimal(fee)
    }

    /** `PlatformWalletManager.createPrivateDocumentEntry(walletId[, account], contractId, ...)`. */
    override fun createPrivateDocumentEntry(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val account = given.optCount("account")
        val contract = given.id("contractId")
        val type = given.string("documentTypeName")
        val sender = given.id("senderIdentityId")
        val recipient = given.id("recipientIdentityId")
        val recipientKey = given.count("recipientKeyId").toLong()
        val auth = ContractsArgs.senderAuth(given.string("auth"), "args.auth")
        val properties = given.string("propertiesJson")
        val manager = manager(managerId)
        val created = if (account == null) {
            manager.createPrivateDocumentEntry(
                walletId = walletBytes, contractId = contract, documentTypeName = type, senderIdentityId = sender,
                recipientIdentityId = recipient, recipientKeyId = recipientKey, auth = auth,
                propertiesJson = properties,
            )
        } else {
            manager.createPrivateDocumentEntry(
                walletId = walletBytes, account = account, contractId = contract, documentTypeName = type,
                senderIdentityId = sender, recipientIdentityId = recipient, recipientKeyId = recipientKey,
                auth = auth, propertiesJson = properties,
            )
        }
        map(ContractsResults.entryCreated(created))
    }

    // ── GroveDB ────────────────────────────────────────────────────────

    /** `Sdk.system.groveDbPathElements(pathJson, keysJson)`. */
    override fun groveDbPathElements(managerId: String?, path: ReadableArray?, keys: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val pathJson = ContractsResults.jsonStrings(ContractsArgs.strings(path, "path"))
            val keysJson = ContractsResults.jsonStrings(ContractsArgs.strings(keys, "keys"))
            entry(managerId).sdk.system.groveDbPathElements(pathJson, keysJson)
        }

    companion object {
        const val NAME = NativeDashSdkContractsSpec.NAME
    }
}
