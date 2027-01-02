package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import org.dashfoundation.dashsdk.identity.DataContractUpdateSource
import org.dashfoundation.dashsdk.persistence.saveDataContract
import org.dashfoundation.dashsdk.wallet.approveContractTeamAction
import org.dashfoundation.dashsdk.wallet.approveContractTeamActionWithWaitResult
import org.dashfoundation.dashsdk.wallet.changeContractDocumentFields
import org.dashfoundation.dashsdk.wallet.changeContractDocumentFieldsWithWaitResult
import org.dashfoundation.dashsdk.wallet.claimContractFees
import org.dashfoundation.dashsdk.wallet.claimContractFeesWithWaitResult
import org.dashfoundation.dashsdk.wallet.contractFeeClaimEligibility
import org.dashfoundation.dashsdk.wallet.contractModerationOffer
import org.dashfoundation.dashsdk.wallet.createPrivateDocumentEntry
import org.dashfoundation.dashsdk.wallet.createPrivateDocumentEntryWithWaitResult
import org.dashfoundation.dashsdk.wallet.deleteContractDocument
import org.dashfoundation.dashsdk.wallet.deleteContractDocumentWithWaitResult
import org.dashfoundation.dashsdk.wallet.moderateContractUser
import org.dashfoundation.dashsdk.wallet.moderateContractUserWithWaitResult
import org.dashfoundation.dashsdk.wallet.offerFeeShares
import org.dashfoundation.dashsdk.wallet.offerFeeSharesWithWaitResult
import org.dashfoundation.dashsdk.wallet.privateDocumentCreateFee
import org.dashfoundation.dashsdk.wallet.privateDocumentRecipientKeys
import org.dashfoundation.dashsdk.wallet.proposeSettledContractDocumentDeletion
import org.dashfoundation.dashsdk.wallet.proposeSettledContractDocumentDeletionWithWaitResult
import org.dashfoundation.dashsdk.wallet.purchaseFeeShares
import org.dashfoundation.dashsdk.wallet.purchaseFeeSharesWithWaitResult
import org.dashfoundation.dashsdk.wallet.restoreContractDocument
import org.dashfoundation.dashsdk.wallet.restoreContractDocumentWithWaitResult
import org.dashfoundation.dashsdk.wallet.transferFeeShares
import org.dashfoundation.dashsdk.wallet.transferFeeSharesWithWaitResult
import org.dashfoundation.dashsdk.wallet.withdrawFeeShareOffer
import org.dashfoundation.dashsdk.wallet.withdrawFeeShareOfferWithWaitResult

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

    /** `Sdk.saveDataContract(database, contractId, name, minimumVersion)` into the manager's database. */
    override fun saveDataContract(managerId: String?, contractId: String?, options: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(contractId, "contractId")
            val given = ContractArgs.optional(options, "options")
            val name = given?.optString("name")
            // Left out: the SDK's own default, 0.
            val minimumVersion = given?.optUInt("minimumVersion") ?: 0u
            val entry = entry(managerId)
            map(ContractsResults.saved(entry.sdk.saveDataContract(entry.database, id, name, minimumVersion)))
        }

    /** `Sdk.contracts.fetchHistory(contractId, limit, offset, startAtMs)`: the JSON text of the entries array. */
    override fun fetchDataContractHistory(
        managerId: String?,
        contractId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = Marshal.present(contractId, "contractId")
        val given = ContractArgs.optional(options, "options")
        // Left out: the SDK's own defaults, the Swift SDK's (Platform's limit, offset 0, start 0).
        val limit = given?.optUInt("limit")
        val offset = given?.optUInt("offset")
        val startAtMs = given?.optULong("startAtMs")
        entry(managerId).sdk.contracts.fetchHistory(id, limit, offset, startAtMs)
    }

    /**
     * `Sdk.contracts.fetchMany(contractIds)`: the contracts as the JSON text of an array in
     * the order asked, from one proved request; an id Platform proves absent is left out
     * ([ContractsResults.contractsArray]).
     */
    override fun fetchDataContracts(managerId: String?, contractIds: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val ids = ContractsArgs.strings(contractIds, "contractIds")
            ContractsResults.contractsArray(ids, entry(managerId).sdk.contracts.fetchMany(ids))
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

    /** `Sdk.contracts.documentActionFeeQuote(serializedContract, documentType, action, feeMultiplier)`. */
    override fun documentActionFeeQuote(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = ContractArgs.of(args, "args")
            val contract = given.bytes("serializedContract")
            val type = given.string("documentType")
            val action = ContractArgs.feeAction(given.string("action"), given.name("action"))
            val multiplier = BatchMarshal.feeMultiplier(given.obj("feeMultiplier").batchArgs())
            val quote = entry(managerId).sdk.contracts.documentActionFeeQuote(contract, type, action, multiplier)
            ContractsResults.actionFeeQuote(quote)?.let { map(it) }
        }

    /** `DataContractUpdateSource.split(text)`. */
    override fun splitDataContractUpdateSource(text: String?, promise: Promise) = calls.run(promise) {
        map(ContractsResults.updateSource(DataContractUpdateSource.split(Marshal.present(text, "text"))))
    }

    /** `ManagedPlatformWallet.dataContracts.create(..., signerHandle)`. */
    override fun createDataContract(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { createDataContract(managerId, walletId, args, wantWaitResult = false) }

    /** [createDataContract] with `dataContracts.createWithWaitResult`: `WalletWriteResult`. */
    override fun createDataContractWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { createDataContract(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.createDataContract(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val s = Sections(ContractArgs.of(args, "args"))
        val entry = entry(managerId)
        val contracts = entry.wallet(walletBytes).dataContracts
        if (!wantWaitResult) {
            return Marshal.hex(contracts.create(
                ownerIdentityId = s.owner,
                documentsSchemaJson = s.documents,
                tokensSchemaJson = s.tokens,
                groupsSchemaJson = s.groups,
                keywordsJson = s.keywords,
                description = s.description,
                configJson = s.config,
                signerHandle = entry.manager.signerHandle,
            ))
        }
        val written = contracts.createWithWaitResult(
            ownerIdentityId = s.owner,
            documentsSchemaJson = s.documents,
            tokensSchemaJson = s.tokens,
            groupsSchemaJson = s.groups,
            keywordsJson = s.keywords,
            description = s.description,
            configJson = s.config,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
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
        calls.run(promise) { updateDataContract(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [updateDataContract] with `dataContracts.updateWithWaitResult`: `WalletWriteResult`. An omitted
     * `expectedCurrentVersion` is left to the SDK's default, as for the plain form.
     */
    override fun updateDataContractWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { updateDataContract(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.updateDataContract(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val contract = given.id("contractId")
        val s = Sections(given)
        val expected = given.optCheckedVersion("expectedCurrentVersion")
        val entry = entry(managerId)
        val contracts = entry.wallet(walletBytes).dataContracts
        if (!wantWaitResult) {
            val id = if (expected == null) {
                contracts.update(
                    ownerIdentityId = s.owner,
                    contractId = contract,
                    documentsSchemaJson = s.documents,
                    tokensSchemaJson = s.tokens,
                    groupsSchemaJson = s.groups,
                    keywordsJson = s.keywords,
                    description = s.description,
                    configJson = s.config,
                    signerHandle = entry.manager.signerHandle,
                )
            } else {
                contracts.update(
                    ownerIdentityId = s.owner,
                    contractId = contract,
                    documentsSchemaJson = s.documents,
                    tokensSchemaJson = s.tokens,
                    groupsSchemaJson = s.groups,
                    keywordsJson = s.keywords,
                    description = s.description,
                    configJson = s.config,
                    expectedCurrentVersion = expected,
                    signerHandle = entry.manager.signerHandle,
                )
            }
            return Marshal.hex(id)
        }
        val written = if (expected == null) {
            contracts.updateWithWaitResult(
                ownerIdentityId = s.owner,
                contractId = contract,
                documentsSchemaJson = s.documents,
                tokensSchemaJson = s.tokens,
                groupsSchemaJson = s.groups,
                keywordsJson = s.keywords,
                description = s.description,
                configJson = s.config,
                signerHandle = entry.manager.signerHandle,
            )
        } else {
            contracts.updateWithWaitResult(
                ownerIdentityId = s.owner,
                contractId = contract,
                documentsSchemaJson = s.documents,
                tokensSchemaJson = s.tokens,
                groupsSchemaJson = s.groups,
                keywordsJson = s.keywords,
                description = s.description,
                configJson = s.config,
                expectedCurrentVersion = expected,
                signerHandle = entry.manager.signerHandle,
            )
        }
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    // ── Documents: reads ───────────────────────────────────────────────

    /**
     * `Sdk.contracts.fetch(contractId)`, then
     * `Sdk.documents.search(contract, documentType, whereJson, orderByJson, limit, startAt = 0, startAfter)`.
     */
    override fun queryDocuments(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = ContractArgs.of(args, "args")
        val contractId = given.string("contractId")
        val type = given.string("documentType")
        val whereJson = given.optString("where")
        val orderBy = given.optString("orderBy")
        // Left out: the SDK's own default, 0 (its 100).
        val limit = given.optCount("limit") ?: 0
        // Left out: the first page.
        val startAfter = given.optString("startAfter")
        val sdk = entry(managerId).sdk
        sdk.contracts.fetch(contractId).use { contract ->
            sdk.documents.search(contract, type, whereJson, orderBy, limit, 0, startAfter)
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

    /**
     * `PlatformWalletManager.documentTransactions.create(walletHandle, ownerId, ..., signerHandle,
     * maxContestFund)`.
     */
    override fun createDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { createDocument(managerId, walletId, args, wantWaitResult = false) }

    /** [createDocument] with `documentTransactions.createWithWaitResult`: `WalletWriteResult`. */
    override fun createDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { createDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.createDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val owner = given.id("ownerIdentityId")
        val contract = given.id("contractId")
        val type = given.string("documentType")
        val properties = given.string("propertiesJson")
        val maxContestFund = given.optDecimal("maxContestFund")
        val fee = BatchMarshal.actionFeeAgreement(given.batchArgs())
        val entry = entry(managerId)
        val documents = entry.manager.documentTransactions
        if (!wantWaitResult) {
            return documents.create(
                walletHandle = entry.wallet(walletBytes).handle,
                ownerId = owner,
                contractId = contract,
                documentType = type,
                propertiesJson = properties,
                signerHandle = entry.manager.signerHandle,
                maxContestFund = maxContestFund,
                actionFeeAgreement = fee,
            )
        }
        val written = documents.createWithWaitResult(
            walletHandle = entry.wallet(walletBytes).handle,
            ownerId = owner,
            contractId = contract,
            documentType = type,
            propertiesJson = properties,
            signerHandle = entry.manager.signerHandle,
            maxContestFund = maxContestFund,
            actionFeeAgreement = fee,
        )
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
    }

    /** `PlatformWalletManager.documentTransactions.replace(...)`. */
    override fun replaceDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { replaceDocument(managerId, walletId, args, wantWaitResult = false) }

    /** [replaceDocument] with `documentTransactions.replaceWithWaitResult`: `WalletWriteResult`. */
    override fun replaceDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { replaceDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.replaceDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val ref = DocumentRef(given)
        val owner = given.id("ownerIdentityId")
        val properties = given.string("propertiesJson")
        val fee = BatchMarshal.actionFeeAgreement(given.batchArgs())
        val entry = entry(managerId)
        val documents = entry.manager.documentTransactions
        val walletHandle = entry.wallet(walletBytes).handle
        if (!wantWaitResult) {
            return documents.replace(
                walletHandle, owner, ref.contract, ref.type, ref.document, properties, entry.manager.signerHandle,
                fee,
            )
        }
        val written = documents.replaceWithWaitResult(
            walletHandle, owner, ref.contract, ref.type, ref.document, properties, entry.manager.signerHandle,
            fee,
        )
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
    }

    /** `PlatformWalletManager.documentTransactions.delete(...)`. */
    override fun deleteDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { deleteDocument(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [deleteDocument] with `documentTransactions.deleteWithWaitResult`: `WalletWriteResult`.
     * [deleteDocumentByValues] has no such form: the Kotlin SDK has none for it.
     */
    override fun deleteDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { deleteDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.deleteDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val ref = DocumentRef(given)
        val owner = given.id("ownerIdentityId")
        val fee = BatchMarshal.actionFeeAgreement(given.batchArgs())
        val entry = entry(managerId)
        val documents = entry.manager.documentTransactions
        val walletHandle = entry.wallet(walletBytes).handle
        if (!wantWaitResult) {
            return Marshal.hex(
                documents.delete(
                    walletHandle, owner, ref.contract, ref.type, ref.document, entry.manager.signerHandle,
                    fee,
                ),
            )
        }
        val written = documents.deleteWithWaitResult(
            walletHandle, owner, ref.contract, ref.type, ref.document, entry.manager.signerHandle,
            fee,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    /** `PlatformWalletManager.documentTransactions.deleteByValues(...)`. */
    override fun deleteDocumentByValues(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = ContractArgs.of(args, "args")
            val ref = DocumentRef(given)
            val owner = given.id("ownerIdentityId")
            val properties = given.string("propertiesJson")
            val fee = BatchMarshal.actionFeeAgreement(given.batchArgs())
            val entry = entry(managerId)
            Marshal.hex(
                entry.manager.documentTransactions.deleteByValues(
                    entry.wallet(walletBytes).handle, owner, ref.contract, ref.type, ref.document, properties,
                    entry.manager.signerHandle, fee,
                ),
            )
        }

    /** `PlatformWalletManager.documentTransactions.eraseAndObserve(...)`. */
    override fun eraseDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { eraseDocument(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [eraseDocument] with `documentTransactions.eraseAndObserveWithWaitResult`: `WalletWriteResult`; an erase
     * that submitted nothing has no steps, which the value explains.
     */
    override fun eraseDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { eraseDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.eraseDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val ref = DocumentRef(given)
        val submitter = given.id("submittingIdentityId")
        val entry = entry(managerId)
        val documents = entry.manager.documentTransactions
        val walletHandle = entry.wallet(walletBytes).handle
        if (!wantWaitResult) {
            val outcome = documents.eraseAndObserve(
                walletHandle, submitter, ref.contract, ref.type, ref.document, entry.manager.signerHandle,
            )
            return map(ContractsResults.eraseOutcome(outcome))
        }
        val written = documents.eraseAndObserveWithWaitResult(
            walletHandle, submitter, ref.contract, ref.type, ref.document, entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.eraseOutcome(written.value), written.evidence))
    }

    /** `PlatformWalletManager.documentTransactions.transfer(...)`. */
    override fun transferDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { transferDocument(managerId, walletId, args, wantWaitResult = false) }

    /** [transferDocument] with `documentTransactions.transferWithWaitResult`: `WalletWriteResult`. */
    override fun transferDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { transferDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.transferDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val ref = DocumentRef(given)
        val owner = given.id("ownerIdentityId")
        val recipient = given.id("recipientId")
        val fee = BatchMarshal.actionFeeAgreement(given.batchArgs())
        val entry = entry(managerId)
        val documents = entry.manager.documentTransactions
        val walletHandle = entry.wallet(walletBytes).handle
        if (!wantWaitResult) {
            return documents.transfer(
                walletHandle, owner, ref.contract, ref.type, ref.document, recipient, entry.manager.signerHandle,
                fee,
            )
        }
        val written = documents.transferWithWaitResult(
            walletHandle, owner, ref.contract, ref.type, ref.document, recipient, entry.manager.signerHandle,
            fee,
        )
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
    }

    /** `PlatformWalletManager.documentTransactions.setPrice(...)`. */
    override fun setDocumentPrice(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { setDocumentPrice(managerId, walletId, args, wantWaitResult = false) }

    /** [setDocumentPrice] with `documentTransactions.setPriceWithWaitResult`: `WalletWriteResult`. */
    override fun setDocumentPriceWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { setDocumentPrice(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.setDocumentPrice(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val ref = DocumentRef(given)
        val owner = given.id("ownerIdentityId")
        val price = given.decimal("price")
        val fee = BatchMarshal.actionFeeAgreement(given.batchArgs())
        val entry = entry(managerId)
        val documents = entry.manager.documentTransactions
        val walletHandle = entry.wallet(walletBytes).handle
        if (!wantWaitResult) {
            return documents.setPrice(
                walletHandle, owner, ref.contract, ref.type, ref.document, price, entry.manager.signerHandle,
                fee,
            )
        }
        val written = documents.setPriceWithWaitResult(
            walletHandle, owner, ref.contract, ref.type, ref.document, price, entry.manager.signerHandle,
            fee,
        )
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
    }

    /** `PlatformWalletManager.documentTransactions.purchase(...)`. */
    override fun purchaseDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { purchaseDocument(managerId, walletId, args, wantWaitResult = false) }

    /** [purchaseDocument] with `documentTransactions.purchaseWithWaitResult`: `WalletWriteResult`. */
    override fun purchaseDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { purchaseDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.purchaseDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val ref = DocumentRef(given)
        val purchaser = given.id("purchaserId")
        val price = given.decimal("price")
        val fee = BatchMarshal.actionFeeAgreement(given.batchArgs())
        val entry = entry(managerId)
        val documents = entry.manager.documentTransactions
        val walletHandle = entry.wallet(walletBytes).handle
        if (!wantWaitResult) {
            return documents.purchase(
                walletHandle, purchaser, ref.contract, ref.type, ref.document, price, entry.manager.signerHandle,
                fee,
            )
        }
        val written = documents.purchaseWithWaitResult(
            walletHandle, purchaser, ref.contract, ref.type, ref.document, price, entry.manager.signerHandle,
            fee,
        )
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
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

    // ── Contract moderation: the wallet's actions ──────────────────────

    /** The arguments of the moderator calls on one document. */
    private class ModeratedDocument(given: ContractArgs) {
        val moderator = given.id("moderatorIdentityId")
        val contract = given.id("contractId")
        val type = given.string("documentTypeName")
        val document = given.id("documentId")
        val reason = ContractsArgs.reason(given.obj("reason"))
    }

    /** `ManagedPlatformWallet.contractFeeClaimEligibility(contractId)`. */
    override fun contractFeeClaimEligibility(
        managerId: String?,
        walletId: String?,
        contractId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val contract = identityIdBytes(contractId, "contractId")
        map(ContractsResults.eligibility(entry(managerId).wallet(wallet).contractFeeClaimEligibility(contract)))
    }

    /** `ManagedPlatformWallet.claimContractFees(claimantIdentityId, contractId, pot, signerHandle)`. */
    override fun claimContractFees(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { claimContractFees(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [claimContractFees] with `ManagedPlatformWallet.claimContractFeesWithWaitResult`: `WalletWriteResult`, the
     * value as the plain form gives it.
     */
    override fun claimContractFeesWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { claimContractFees(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.claimContractFees(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val claimant = given.id("claimantIdentityId")
        val contract = given.id("contractId")
        val pot = ContractsArgs.feePot(given.string("pot"), given.name("pot"))
        val entry = entry(managerId)
        val wallet = entry.wallet(walletBytes)
        if (!wantWaitResult) {
            val claimed = wallet.claimContractFees(
                claimantIdentityId = claimant,
                contractId = contract,
                pot = pot,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.claimedFees(claimed))
        }
        val written = wallet.claimContractFeesWithWaitResult(
            claimantIdentityId = claimant,
            contractId = contract,
            pot = pot,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.claimedFees(written.value), written.evidence))
    }

    // ── Contract fee shares (protocol version 16) ──────────────────────
    //
    // Each override reads its arguments and makes one Kotlin SDK call. A number of shares and
    // a price are passed on as they are: the SDK and Platform say what they may be.

    /** `Sdk.contractFeeShares.holding(contractId, identityId)`. */
    override fun contractFeeShareHolding(
        managerId: String?,
        contractId: String?,
        identityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val identity = Marshal.present(identityId, "identityId")
        entry(managerId).sdk.contractFeeShares.holding(contract, identity)
            ?.let { map(ContractsResults.feeShareHoldingState(it)) }
    }

    /** `Sdk.contractFeeShares.holders(contractId, startAfter, limit)`. */
    override fun contractFeeShareHolders(
        managerId: String?,
        contractId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val given = ContractArgs.optional(options, "options")
        val startAfter = given?.optString("startAfter")
        val limit = given?.optUInt("limit")
        entry(managerId).sdk.contractFeeShares.holders(contract, startAfter, limit)
            ?.let { map(ContractsResults.feeShareHoldersPage(it)) }
    }

    /** `Sdk.contractFeeShares.offers(contractId, startAfter, limit)`. */
    override fun contractFeeShareOffers(
        managerId: String?,
        contractId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val given = ContractArgs.optional(options, "options")
        val startAfter = given?.optString("startAfter")
        val limit = given?.optUInt("limit")
        entry(managerId).sdk.contractFeeShares.offers(contract, startAfter, limit)
            ?.let { map(ContractsResults.feeShareOffersPage(it)) }
    }

    /** `Sdk.contractFeeShares.offer(contractId, sellerId)`. */
    override fun contractFeeShareOffer(
        managerId: String?,
        contractId: String?,
        sellerId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.present(contractId, "contractId")
        val seller = Marshal.present(sellerId, "sellerId")
        entry(managerId).sdk.contractFeeShares.offer(contract, seller)
            ?.let { map(ContractsResults.feeShareOpenOffer(it)) }
    }

    /**
     * `ManagedPlatformWallet.transferFeeShares(senderIdentityId, contractId, recipientIdentityId, shares,
     * signerHandle)`.
     */
    override fun transferFeeShares(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { transferFeeShares(managerId, walletId, args, wantWaitResult = false) }

    /** [transferFeeShares] with `ManagedPlatformWallet.transferFeeSharesWithWaitResult`: `WalletWriteResult`. */
    override fun transferFeeSharesWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { transferFeeShares(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.transferFeeShares(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val sender = given.id("senderId")
        val contract = given.id("contractId")
        val recipient = given.id("recipientId")
        val shares = given.uint("shares")
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.transferFeeShares(
                senderIdentityId = sender,
                contractId = contract,
                recipientIdentityId = recipient,
                shares = shares,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.feeShareTransferState(result))
        }
        val written = managed.transferFeeSharesWithWaitResult(
            senderIdentityId = sender,
            contractId = contract,
            recipientIdentityId = recipient,
            shares = shares,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.feeShareTransferState(written.value), written.evidence))
    }

    /** `ManagedPlatformWallet.offerFeeShares(sellerIdentityId, contractId, shares, pricePerShare, signerHandle)`. */
    override fun offerFeeShares(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { offerFeeShares(managerId, walletId, args, wantWaitResult = false) }

    /** [offerFeeShares] with `ManagedPlatformWallet.offerFeeSharesWithWaitResult`: `WalletWriteResult`. */
    override fun offerFeeSharesWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { offerFeeShares(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.offerFeeShares(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val seller = given.id("sellerId")
        val contract = given.id("contractId")
        val shares = given.uint("shares")
        val price = given.ulong("pricePerShare")
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.offerFeeShares(
                sellerIdentityId = seller,
                contractId = contract,
                shares = shares,
                pricePerShare = price,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.feeShareOfferState(result))
        }
        val written = managed.offerFeeSharesWithWaitResult(
            sellerIdentityId = seller,
            contractId = contract,
            shares = shares,
            pricePerShare = price,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.feeShareOfferState(written.value), written.evidence))
    }

    /** `ManagedPlatformWallet.withdrawFeeShareOffer(sellerIdentityId, contractId, signerHandle)`. */
    override fun withdrawFeeShareOffer(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { withdrawFeeShareOffer(managerId, walletId, args, wantWaitResult = false) }

    /** [withdrawFeeShareOffer] with `ManagedPlatformWallet.withdrawFeeShareOfferWithWaitResult`: `WalletWriteResult`. */
    override fun withdrawFeeShareOfferWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) =
        calls.run(promise) { withdrawFeeShareOffer(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.withdrawFeeShareOffer(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val seller = given.id("sellerId")
        val contract = given.id("contractId")
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.withdrawFeeShareOffer(
                sellerIdentityId = seller,
                contractId = contract,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.feeShareOfferState(result))
        }
        val written = managed.withdrawFeeShareOfferWithWaitResult(
            sellerIdentityId = seller,
            contractId = contract,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.feeShareOfferState(written.value), written.evidence))
    }

    /**
     * `ManagedPlatformWallet.purchaseFeeShares(buyerIdentityId, contractId, sellerIdentityId, shares,
     * totalAgreedPrice, signerHandle)`.
     */
    override fun purchaseFeeShares(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { purchaseFeeShares(managerId, walletId, args, wantWaitResult = false) }

    /** [purchaseFeeShares] with `ManagedPlatformWallet.purchaseFeeSharesWithWaitResult`: `WalletWriteResult`. */
    override fun purchaseFeeSharesWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { purchaseFeeShares(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.purchaseFeeShares(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val buyer = given.id("buyerId")
        val contract = given.id("contractId")
        val seller = given.id("sellerId")
        val shares = given.uint("shares")
        val total = given.ulong("totalAgreedPrice")
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.purchaseFeeShares(
                buyerIdentityId = buyer,
                contractId = contract,
                sellerIdentityId = seller,
                shares = shares,
                totalAgreedPrice = total,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.feeSharePurchaseState(result))
        }
        val written = managed.purchaseFeeSharesWithWaitResult(
            buyerIdentityId = buyer,
            contractId = contract,
            sellerIdentityId = seller,
            shares = shares,
            totalAgreedPrice = total,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.feeSharePurchaseState(written.value), written.evidence))
    }

    /** `ManagedPlatformWallet.contractModerationOffer(contractId)`. */
    override fun contractModerationOffer(
        managerId: String?,
        walletId: String?,
        contractId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val contract = identityIdBytes(contractId, "contractId")
        map(ContractsResults.moderationOffer(entry(managerId).wallet(wallet).contractModerationOffer(contract)))
    }

    /**
     * `ManagedPlatformWallet.moderateContractUser(moderatorIdentityId, contractId, targetIdentityId, action,
     * suspendUntilMs, reason, signerHandle)`.
     */
    override fun moderateContractUser(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { moderateContractUser(managerId, walletId, args, wantWaitResult = false) }

    /** [moderateContractUser] with `ManagedPlatformWallet.moderateContractUserWithWaitResult`: `WalletWriteResult`. */
    override fun moderateContractUserWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { moderateContractUser(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.moderateContractUser(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val moderator = given.id("moderatorIdentityId")
        val contract = given.id("contractId")
        val target = given.id("targetIdentityId")
        val action = ContractsArgs.userModerationAction(given.string("action"), given.name("action"))
        val until = given.optULong("suspendUntilMs")
        val reason = ContractsArgs.reason(given.obj("reason"))
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.moderateContractUser(
                moderatorIdentityId = moderator,
                contractId = contract,
                targetIdentityId = target,
                action = action,
                suspendUntilMs = until,
                reason = reason,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.moderatedUser(result))
        }
        val written = managed.moderateContractUserWithWaitResult(
            moderatorIdentityId = moderator,
            contractId = contract,
            targetIdentityId = target,
            action = action,
            suspendUntilMs = until,
            reason = reason,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.moderatedUser(written.value), written.evidence))
    }

    /**
     * `ManagedPlatformWallet.deleteContractDocument(moderatorIdentityId, contractId, documentTypeName,
     * documentId, reason, signerHandle)`.
     */
    override fun deleteContractDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { deleteContractDocument(managerId, walletId, args, wantWaitResult = false) }

    /** [deleteContractDocument] with `ManagedPlatformWallet.deleteContractDocumentWithWaitResult`: `WalletWriteResult`. */
    override fun deleteContractDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) =
        calls.run(promise) { deleteContractDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.deleteContractDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val doc = ModeratedDocument(ContractArgs.of(args, "args"))
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.deleteContractDocument(
                moderatorIdentityId = doc.moderator,
                contractId = doc.contract,
                documentTypeName = doc.type,
                documentId = doc.document,
                reason = doc.reason,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.documentDeletion(result))
        }
        val written = managed.deleteContractDocumentWithWaitResult(
            moderatorIdentityId = doc.moderator,
            contractId = doc.contract,
            documentTypeName = doc.type,
            documentId = doc.document,
            reason = doc.reason,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.documentDeletion(written.value), written.evidence))
    }

    /**
     * `ManagedPlatformWallet.restoreContractDocument(moderatorIdentityId, contractId, documentTypeName,
     * documentBytes, signerHandle)`.
     */
    override fun restoreContractDocument(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { restoreContractDocument(managerId, walletId, args, wantWaitResult = false) }

    /** [restoreContractDocument] with `ManagedPlatformWallet.restoreContractDocumentWithWaitResult`: `WalletWriteResult`. */
    override fun restoreContractDocumentWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) =
        calls.run(promise) { restoreContractDocument(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.restoreContractDocument(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val moderator = given.id("moderatorIdentityId")
        val contract = given.id("contractId")
        val type = given.string("documentTypeName")
        val bytes = given.bytes("documentBytes")
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.restoreContractDocument(
                moderatorIdentityId = moderator,
                contractId = contract,
                documentTypeName = type,
                documentBytes = bytes,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.documentRestore(result))
        }
        val written = managed.restoreContractDocumentWithWaitResult(
            moderatorIdentityId = moderator,
            contractId = contract,
            documentTypeName = type,
            documentBytes = bytes,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.documentRestore(written.value), written.evidence))
    }

    /**
     * `ManagedPlatformWallet.changeContractDocumentFields(moderatorIdentityId, contractId, documentTypeName,
     * documentId, fieldsJson, reason, signerHandle)`.
     */
    override fun changeContractDocumentFields(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { changeContractDocumentFields(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [changeContractDocumentFields] with `ManagedPlatformWallet.changeContractDocumentFieldsWithWaitResult`:
     * `WalletWriteResult`.
     */
    override fun changeContractDocumentFieldsWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) =
        calls.run(promise) { changeContractDocumentFields(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.changeContractDocumentFields(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val doc = ModeratedDocument(given)
        val fields = given.string("fieldsJson")
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.changeContractDocumentFields(
                moderatorIdentityId = doc.moderator,
                contractId = doc.contract,
                documentTypeName = doc.type,
                documentId = doc.document,
                fieldsJson = fields,
                reason = doc.reason,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.fieldsChange(result))
        }
        val written = managed.changeContractDocumentFieldsWithWaitResult(
            moderatorIdentityId = doc.moderator,
            contractId = doc.contract,
            documentTypeName = doc.type,
            documentId = doc.document,
            fieldsJson = fields,
            reason = doc.reason,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.fieldsChange(written.value), written.evidence))
    }

    /**
     * `ManagedPlatformWallet.proposeSettledContractDocumentDeletion(moderatorIdentityId, contractId,
     * documentTypeName, documentId, reason, signerHandle)`.
     */
    override fun proposeSettledContractDocumentDeletion(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) =
        calls.run(promise) { proposeSettledContractDocumentDeletion(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [proposeSettledContractDocumentDeletion] with `ManagedPlatformWallet.proposeSettledContractDocumentDeletionWithWaitResult`:
     * `WalletWriteResult`.
     */
    override fun proposeSettledContractDocumentDeletionWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) =
        calls.run(promise) { proposeSettledContractDocumentDeletion(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.proposeSettledContractDocumentDeletion(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val doc = ModeratedDocument(ContractArgs.of(args, "args"))
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.proposeSettledContractDocumentDeletion(
                moderatorIdentityId = doc.moderator,
                contractId = doc.contract,
                documentTypeName = doc.type,
                documentId = doc.document,
                reason = doc.reason,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.teamActionSignature(result))
        }
        val written = managed.proposeSettledContractDocumentDeletionWithWaitResult(
            moderatorIdentityId = doc.moderator,
            contractId = doc.contract,
            documentTypeName = doc.type,
            documentId = doc.document,
            reason = doc.reason,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.teamActionSignature(written.value), written.evidence))
    }

    /** `ManagedPlatformWallet.approveContractTeamAction(moderatorIdentityId, contractId, actionId, signerHandle)`. */
    override fun approveContractTeamAction(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { approveContractTeamAction(managerId, walletId, args, wantWaitResult = false) }

    /** [approveContractTeamAction] with `ManagedPlatformWallet.approveContractTeamActionWithWaitResult`: `WalletWriteResult`. */
    override fun approveContractTeamActionWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) =
        calls.run(promise) { approveContractTeamAction(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.approveContractTeamAction(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val moderator = given.id("moderatorIdentityId")
        val contract = given.id("contractId")
        val action = given.id("actionId")
        val entry = entry(managerId)
        val managed = entry.wallet(wallet)
        if (!wantWaitResult) {
            val result = managed.approveContractTeamAction(
                moderatorIdentityId = moderator,
                contractId = contract,
                actionId = action,
                signerHandle = entry.manager.signerHandle,
            )
            return map(ContractsResults.teamActionSignature(result))
        }
        val written = managed.approveContractTeamActionWithWaitResult(
            moderatorIdentityId = moderator,
            contractId = contract,
            actionId = action,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(ContractsResults.teamActionSignature(written.value), written.evidence))
    }

    // ── Private document entries ───────────────────────────────────────

    /**
     * `ManagedPlatformWallet.privateDocuments.readPrivateDocumentEntries(contractId, documentTypeName,
     * mnemonicResolverHandle, maxPages = maxPages)`.
     */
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
    ) = calls.run(promise) { createPrivateEntry(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [createPrivateDocumentEntry] with `PlatformWalletManager.createPrivateDocumentEntryWithWaitResult`:
     * `WalletWriteResult`.
     */
    override fun createPrivateDocumentEntryWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { createPrivateEntry(managerId, walletId, args, wantWaitResult = true) }

    /** `createPrivateDocumentEntry`, or its `...WithWaitResult` form. */
    private suspend fun ModuleCalls.createPrivateEntry(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = ContractArgs.of(args, "args")
        val account = given.optCount("account")
        val contract = given.id("contractId")
        val type = given.string("documentTypeName")
        val sender = given.id("senderIdentityId")
        val recipient = given.id("recipientIdentityId")
        val recipientKey = given.uint("recipientKeyId").toLong()
        val auth = ContractsArgs.senderAuth(given.string("auth"), "args.auth")
        val properties = given.string("propertiesJson")
        val manager = manager(managerId)
        if (!wantWaitResult) {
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
            return map(ContractsResults.entryCreated(created))
        }
        val written = if (account == null) {
            manager.createPrivateDocumentEntryWithWaitResult(
                walletId = walletBytes, contractId = contract, documentTypeName = type, senderIdentityId = sender,
                recipientIdentityId = recipient, recipientKeyId = recipientKey, auth = auth,
                propertiesJson = properties,
            )
        } else {
            manager.createPrivateDocumentEntryWithWaitResult(
                walletId = walletBytes, account = account, contractId = contract, documentTypeName = type,
                senderIdentityId = sender, recipientIdentityId = recipient, recipientKeyId = recipientKey,
                auth = auth, propertiesJson = properties,
            )
        }
        return map(BatchMarshal.walletWriteResult(ContractsResults.entryCreated(written.value), written.evidence))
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
