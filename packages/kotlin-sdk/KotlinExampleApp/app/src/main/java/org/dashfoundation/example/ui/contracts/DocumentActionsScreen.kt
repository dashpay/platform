package org.dashfoundation.example.ui.contracts

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.mutableStateSetOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.documents.DocumentEraseOutcome
import org.dashfoundation.dashsdk.documents.DocumentEraseNotSubmittedReason
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.queries.describeEraseProgress
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.RecipientPicker
import org.dashfoundation.example.ui.components.RecipientSelection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.LenientJson
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex
import org.dashfoundation.example.util.truncateMiddle

/**
 * Actions on one document — the DOC-03 replace / DOC-04
 * delete / DOC-05 transfer flows the iOS document ops menu ships, plus the
 * erase (`ManagedPlatformWallet.replaceDocument` / `deleteDocument` /
 * `eraseDocumentAndObserve` / `transferDocument`). Reached from a document row's
 * "Actions…" button and from the document replace/delete/erase/transfer
 * transition-catalog entries.
 *
 * The document is probed by id (debounced, like [DocumentWithPriceScreen]) so
 * the acting-identity ownership badge and the replace-field prefill reflect
 * on-chain state. Replace reuses [DocumentPropertyField] / [buildPropertiesJson]
 * (the create form's schema-driven field dispatch); all three actions sign
 * through [resolveWallet] / [submitDocumentTransaction] on the acting
 * identity's wallet, so cross-wallet ownership is honored; the Rust wallet
 * picks the signing key. Only the owner is offered them, except on a type with
 * permission rules (protocol version 16), where Platform judges who may act
 * ([mayOfferDocumentAction]).
 *
 * [documentJson] is the document as a search returned it, when the screen was
 * opened from one: an `indexOnly` type is deleted by its values ([DeleteByValuesSection]).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DocumentActionsScreen(
    contractIdHex: String,
    typeName: String,
    initialDocumentId: String,
    navController: NavHostController,
    documentJson: String = "",
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()
    val sdk by appState.sdk.collectAsStateWithLifecycle()
    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()

    val contractIdBytes = remember(contractIdHex) { contractIdHex.hexToBytes() }
    val contractIdBase58 = remember(contractIdHex) { Base58.encode(contractIdBytes) }

    val contractFlow = remember(contractIdHex) {
        container.database.dataContractDao().observeById(contractIdBytes)
    }
    val contract by contractFlow.collectEachAsStateWithLifecycle(initialValue = null)

    val identities by remember(network.ffiValue) {
        container.database.identityDao().observeWalletOwnedByNetwork(network.ffiValue)
    }.collectEachAsStateWithLifecycle(initialValue = emptyList())
    // The identity picked by hand, which stands whatever document is shown
    var pickedIdentity by remember { mutableStateOf<IdentityEntity?>(null) }

    var documentIdText by rememberSaveable { mutableStateOf(initialDocumentId) }
    var isLoading by remember { mutableStateOf(false) }
    var probeError by remember { mutableStateOf<String?>(null) }
    var probed by remember { mutableStateOf<ProbedActionDocument?>(null) }
    var probeTick by remember { mutableStateOf(0) }

    // Replace field state (mirror of CreateDocumentScreen), prefilled from the
    // probed document once per document id.
    val textValues = remember { mutableStateMapOf<String, String>() }
    val boolValues = remember { mutableStateMapOf<String, Boolean>() }
    val touchedBools = remember { mutableStateSetOf<String>() }
    // What the replace prefill seeded per key — a field that was seeded
    // non-blank and is blank at submit is an explicit REMOVE; a field that
    // was never seeded and stays blank is ABSENT (preserved by the merge).
    val seededTexts = remember { mutableStateMapOf<String, String>() }
    // Typed array rows, and what the prefill seeded for each: a list seeded
    // with elements and emptied at submit is an explicit REMOVE, like a text.
    val listValues = remember { mutableStateMapOf<String, List<String>>() }
    val seededLists = remember { mutableStateMapOf<String, List<String>>() }
    var seededForId by remember { mutableStateOf<String?>(null) }

    var pickedRecipient by remember { mutableStateOf<RecipientSelection?>(null) }
    var showDeleteConfirm by remember { mutableStateOf(false) }
    var showEraseConfirm by remember { mutableStateOf(false) }

    var isSubmitting by remember { mutableStateOf(false) }
    // Set after a submit that may have gone through: no second one is offered.
    var isHeld by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var replaceSuccess by remember { mutableStateOf<String?>(null) }
    var deleteSuccess by remember { mutableStateOf<String?>(null) }
    var eraseSuccess by remember { mutableStateOf<String?>(null) }
    var transferSuccess by remember { mutableStateOf<String?>(null) }

    val schema = remember(contract?.lastUpdated, typeName) {
        contract?.let { ParsedContract.from(it)?.documentTypes?.get(typeName) }
    }
    val properties = schema?.objectField("properties") ?: JsonObject(emptyMap())
    val required = schema?.arrayField("required")
        ?.mapNotNull { (it as? JsonPrimitive)?.content }
        ?.toSet()
        .orEmpty()
    val sortedProps = remember(properties) { properties.entries.sortedBy { it.key } }
    val isTransferable = (schema?.intField("transferable") ?: 0) == 1
    // Reproduce DPP's effective capability flags (see
    // `documentTypeCapabilities`): the per-type schema value, else the
    // contract config default, else `true`. Gating anything looser leaves
    // Replace/Delete enabled for transitions Drive rejects as paid-invalid.
    val contractConfig = remember(contract?.lastUpdated) {
        contract?.let { ParsedContract.from(it)?.root?.objectField("config") }
    }
    val capabilities = documentTypeCapabilities(schema, contractConfig)
    val documentsMutable = capabilities.documentsMutable
    val immutability = remember(schema) { documentTypeImmutability(schema) }
    val canBeDeleted = capabilities.canBeDeleted
    val canBeErased = capabilities.canBeErased

    // An index-only type keeps no document row: the probe by id finds none, so
    // the owner and the values come from the search result the row passed on.
    val isIndexOnly = schema?.boolField("indexOnly") == true
    val ownerBase58 = probed?.ownerBase58 ?: documentOwner(documentJson).takeIf { isIndexOnly }
    var valuesJson by rememberSaveable(documentJson) { mutableStateOf(indexOnlyDeleteValuesText(documentJson)) }
    var deleteByValuesResult by remember { mutableStateOf<String?>(null) }

    val actingIdentity = actingIdentityFor(pickedIdentity, identities, ownerBase58)

    // Debounced probe (← DocumentWithPriceScreen's 0.5 s debounce; also fires
    // for the pre-seeded id from the row / catalog).
    LaunchedEffect(documentIdText, sdk, probeTick) {
        probed = null
        probeError = null
        val currentSdk = sdk ?: return@LaunchedEffect
        val trimmed = documentIdText.trim()
        if (trimmed.isEmpty()) return@LaunchedEffect
        val docIdBytes = Base58.decodeIdentifier(trimmed)
        if (docIdBytes == null) {
            probeError = "Invalid document ID format"
            return@LaunchedEffect
        }
        delay(500)
        isLoading = true
        try {
            val json = currentSdk.contracts.fetch(contractIdBase58).use { c ->
                currentSdk.documents.fetch(c, typeName, Base58.encode(docIdBytes))
            }
            if (json == null) {
                probeError = "Document not found"
            } else {
                probed = parseActionDocument(json)
            }
        } catch (e: Exception) {
            probeError = e.message ?: "Fetch failed"
        } finally {
            isLoading = false
        }
    }

    // Seed the replace fields from the probed document, once per id, so the
    // full replacement payload starts from the current values.
    LaunchedEffect(probed, sortedProps) {
        val doc = probed ?: return@LaunchedEffect
        val trimmed = documentIdText.trim()
        if (seededForId == trimmed || sortedProps.isEmpty()) return@LaunchedEffect
        textValues.clear()
        boolValues.clear()
        touchedBools.clear()
        listValues.clear()
        seedReplaceFields(doc.fields, properties, textValues, boolValues, touchedBools, listValues)
        seededTexts.clear()
        seededTexts.putAll(textValues)
        seededLists.clear()
        seededLists.putAll(listValues)
        seededForId = trimmed
    }

    val actingB58 = actingIdentity?.let { Base58.encode(it.identityId) }
    val probedDoc = probed
    val hasRules = hasPermissionRules(schema)
    val mayOfferAction = mayOfferDocumentAction(schema, ownerBase58, actingB58)
    // Whoever signs, the document leaves its owner
    val ownerIdHex = probedDoc?.ownerBase58?.let { Base58.decodeIdentifier(it) }?.toHex()
    val recipient = transferRecipientFor(pickedRecipient, ownerIdHex)

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Document Actions") },
                navigationIcon = {
                    IconButton(
                        onClick = { navController.popBackStack() },
                        enabled = !isSubmitting,
                    ) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .imePadding()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Document") {
                LabeledContent("Contract", truncateMiddle(contractIdBase58, 10, 6))
                LabeledContent("Type", typeName)
                OutlinedTextField(
                    value = documentIdText,
                    onValueChange = { documentIdText = it },
                    label = { Text("Document ID (base58 or hex)") },
                    singleLine = true,
                    enabled = !isSubmitting,
                    modifier = Modifier.fillMaxWidth().testTag("documentActions.documentId"),
                )
                when {
                    isLoading -> Text(
                        "Loading…",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    probeError != null -> Text(
                        probeError!!,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.testTag("documentActions.probeError"),
                    )
                    probedDoc != null -> {
                        LabeledContent("Status", "Document found")
                        LabeledContent(
                            "Owner",
                            truncateMiddle(probedDoc.ownerBase58 ?: "unknown", 10, 6),
                        )
                    }
                }
            }

            FormSection(title = "Acting Identity") {
                if (identities.isEmpty()) {
                    Text(
                        "No wallet-owned identities on ${network.networkName} — " +
                            "create or load one first.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    AccessiblePicker(
                        label = "Identity",
                        options = identities,
                        selected = actingIdentity ?: identities.first(),
                        optionLabel = {
                            it.alias ?: it.mainDpnsName
                                ?: truncateMiddle(Base58.encode(it.identityId), 10, 6)
                        },
                        testTag = "documentActions.identityPicker",
                        onSelected = { pickedIdentity = it },
                    )
                    Text(
                        when {
                            hasRules ->
                                "This document type has permission rules. They decide who can " +
                                    "replace, delete, or transfer a document, its owner " +
                                    "included. Platform checks them when you submit, and can " +
                                    "charge a fee for a refused action."
                            mayOfferAction ->
                                "You own this document — replace, delete, or transfer it below."
                            else ->
                                "Only the current owner can replace, delete, or transfer a " +
                                    "document. Pick the owning identity."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = if (hasRules || mayOfferAction) {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        } else {
                            MaterialTheme.colorScheme.error
                        },
                        modifier = Modifier.testTag("documentActions.actingIdentityNote"),
                    )
                }
            }

            // ── Replace (DOC-03) ──────────────────────────────────────────
            FormSection(title = "Replace") {
                Text(
                    "Overwrite every field with the values below (revision bumps " +
                        "automatically).",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("documentActions.replace"),
                )
                if (sortedProps.isEmpty()) {
                    Text(
                        "This document type has no properties.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    sortedProps.forEach { (name, propEl) ->
                        // Frozen properties are locked up front: consensus
                        // rejects a change, addition or removal of one as a
                        // PAID invalid transition (code 40128). A settable-once
                        // property stays open only while the stored document
                        // has no value for it. A property frozen under a
                        // condition stays open and names the condition: only
                        // Rust evaluates it.
                        val lock = immutablePropertyLock(
                            property = name,
                            immutability = immutability,
                            hasStoredValue = probedDoc?.fields?.containsKey(name) == true,
                        )
                        DocumentPropertyField(
                            name = name,
                            prop = propEl as? JsonObject ?: JsonObject(emptyMap()),
                            isRequired = name in required,
                            enabled = !isSubmitting && lock != ImmutablePropertyLock.FROZEN,
                            textValues = textValues,
                            boolValues = boolValues,
                            touchedBools = touchedBools,
                            listValues = listValues,
                            tagPrefix = "replaceDocument.field",
                        )
                        when (lock) {
                            ImmutablePropertyLock.FROZEN -> Text(
                                "Immutable: frozen at creation, a replace cannot change it.",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.testTag("replaceDocument.immutable.$name"),
                            )
                            ImmutablePropertyLock.SETTABLE_ONCE -> Text(
                                "Immutable once set: this document has no value yet, so it " +
                                    "can be set exactly once.",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.tertiary,
                                modifier = Modifier.testTag("replaceDocument.settableOnce.$name"),
                            )
                            ImmutablePropertyLock.CONDITIONAL -> Text(
                                "Immutable under a condition: Platform refuses a replace " +
                                    "that changes, adds or removes it, and still charges " +
                                    "for it, when " +
                                    "${immutability.conditional[name]} holds.",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.tertiary,
                                modifier = Modifier.testTag("replaceDocument.conditional.$name"),
                            )
                            ImmutablePropertyLock.EDITABLE -> Unit
                        }
                    }
                }
                replaceSuccess?.let {
                    Text(
                        it,
                        color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.testTag("replaceDocument.success"),
                    )
                }
                if (!documentsMutable) {
                    Text(
                        "This document type is not mutable — a replace will be " +
                            "rejected by consensus (fees are still charged).",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                SubmitButton(
                    text = "Replace Document",
                    isLoading = isSubmitting,
                    enabled = !isSubmitting && !isHeld && mayOfferAction && manager != null &&
                        documentsMutable,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("replaceDocument.submitButton"),
                ) {
                    val signer = actingIdentity ?: return@SubmitButton
                    val docIdBytes = Base58.decodeIdentifier(documentIdText.trim())
                        ?: return@SubmitButton
                    val propertiesJson = try {
                        // Rust-side replace is a FULL overwrite
                        // (`set_properties`), and the form can neither
                        // render composite values (objects, and arrays
                        // other than typed arrays) nor
                        // distinguish "left blank" from "clear": overlay
                        // the form's values on the document's current
                        // fields so everything not re-entered keeps its
                        // existing value instead of being silently dropped.
                        run {
                            // Explicit removals: seeded non-blank, now blank.
                            val clearedKeys = seededTexts.keys.filter { key ->
                                seededTexts[key].orEmpty().isNotBlank() &&
                                    textValues[key].orEmpty().isBlank()
                            }.toSet() + seededLists.keys.filter { key ->
                                // A required typed array is sent even when
                                // emptied (minItems is judged on the form),
                                // so only an optional one counts as removed.
                                key !in required &&
                                    seededLists[key].orEmpty().isNotEmpty() &&
                                    listValues[key].orEmpty().isEmpty()
                            }
                            // Drive validates required properties AFTER
                            // broadcast and treats their absence as a
                            // paid-invalid transition — reject here so the
                            // user can't pay fees + burn a nonce for a
                            // guaranteed rejection.
                            val clearedRequired = clearedKeys.intersect(required)
                            require(clearedRequired.isEmpty()) {
                                "Required fields cannot be cleared: " +
                                    clearedRequired.sorted().joinToString()
                            }
                            mergeReplaceProperties(
                                probed?.fields,
                                buildPropertiesJson(
                                    properties, required, textValues, boolValues, touchedBools,
                                    listValues,
                                ),
                                clearedKeys = clearedKeys,
                            )
                        }
                    } catch (e: Exception) {
                        error = "Could not encode document fields: ${e.message}"
                        return@SubmitButton
                    }
                    submitDocumentTransaction(
                        begin = { isSubmitting = true; replaceSuccess = null },
                        end = { isSubmitting = false },
                        hold = { isHeld = true },
                        fail = { error = it },
                        scope = scope,
                    ) {
                        val (wallet, mgr) = resolveWallet(container, signer)
                        val json = mgr.documentTransactions.replace(
                            walletHandle = wallet,
                            ownerId = signer.identityId,
                            contractId = contractIdBytes,
                            documentType = typeName,
                            documentId = docIdBytes,
                            propertiesJson = propertiesJson,
                            signerHandle = mgr.signerHandle,
                        )
                        replaceSuccess =
                            "Replaced on-chain (${parseDocumentId(json) ?: "id in JSON"})."
                        probeTick++
                    }
                }
            }

            // ── Delete (DOC-04, DOC-26) ───────────────────────────────────
            if (isIndexOnly) {
                DeleteByValuesSection(
                    valuesJson = valuesJson,
                    onValuesJson = { valuesJson = it },
                    enabled = !isSubmitting && !isHeld && mayOfferAction && manager != null &&
                        deleteByValuesResult == null && documentIdText.isNotBlank(),
                    isSubmitting = isSubmitting,
                    result = deleteByValuesResult,
                ) {
                    val signer = actingIdentity ?: return@DeleteByValuesSection
                    val docIdBytes = Base58.decodeIdentifier(documentIdText.trim())
                    if (docIdBytes == null) {
                        error = "Invalid document ID format"
                        return@DeleteByValuesSection
                    }
                    submitDocumentTransaction(
                        begin = { isSubmitting = true },
                        end = { isSubmitting = false },
                        hold = { isHeld = true },
                        fail = { error = it },
                        scope = scope,
                    ) {
                        val (wallet, mgr) = resolveWallet(container, signer)
                        mgr.documentTransactions.deleteByValues(
                            walletHandle = wallet,
                            ownerId = signer.identityId,
                            contractId = contractIdBytes,
                            documentType = typeName,
                            documentId = docIdBytes,
                            propertiesJson = valuesJson,
                            signerHandle = mgr.signerHandle,
                        )
                        deleteByValuesResult = DELETED_BY_VALUES
                    }
                }
            } else FormSection(title = "Delete") {
                Text(
                    "Permanently remove this document. This cannot be undone.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("documentActions.delete"),
                )
                deleteSuccess?.let {
                    Text(
                        it,
                        color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.testTag("deleteDocument.success"),
                    )
                }
                if (!canBeDeleted) {
                    Text(
                        "This document type cannot be deleted — a delete will be " +
                            "rejected by consensus (fees are still charged).",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                SubmitButton(
                    text = "Delete Document…",
                    isLoading = false,
                    enabled = !isSubmitting && !isHeld && mayOfferAction && manager != null &&
                        deleteSuccess == null && canBeDeleted,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("deleteDocument.button"),
                ) { showDeleteConfirm = true }
            }

            // ── Erase ─────────────────────────────────────────────────────
            // The probe above is for presentation. Rust checks the newest
            // retained owner before starting erasure of a deleted document;
            // any submitting identity may continue an erasing document.
            FormSection(title = "Erase") {
                Text(
                    "Remove the retained revisions of a document that has already " +
                        "been deleted. Each erase removes up to 100 revisions; the " +
                        "lifecycle read after each one says how many remain.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("documentActions.erase"),
                )
                eraseSuccess?.let {
                    Text(
                        it,
                        color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.testTag("eraseDocument.success"),
                    )
                }
                if (!canBeErased) {
                    Text(
                        "This document type cannot be erased — an erase will be " +
                            "rejected by consensus (fees are still charged).",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                SubmitButton(
                    text = "Erase Document…",
                    isLoading = false,
                    enabled = !isSubmitting && !isHeld && actingIdentity != null && manager != null &&
                        canBeErased && documentIdText.isNotBlank(),
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("eraseDocument.button"),
                ) { showEraseConfirm = true }
            }

            // ── Transfer (DOC-05) ─────────────────────────────────────────
            FormSection(title = "Transfer") {
                Text(
                    "Send this document to another identity.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("documentActions.transfer"),
                )
                if (!isTransferable) {
                    Text(
                        "This document type is not marked transferable — a transfer " +
                            "will be rejected by consensus.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                RecipientPicker(
                    selection = recipient,
                    onSelectionChange = { pickedRecipient = it },
                    networkRaw = network.ffiValue,
                    excludeIdentityIdHex = ownerIdHex,
                )
                transferSuccess?.let {
                    Text(
                        it,
                        color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.testTag("transferDocument.success"),
                    )
                }
                SubmitButton(
                    text = "Transfer Document",
                    isLoading = isSubmitting,
                    enabled = !isSubmitting && !isHeld && mayOfferAction && manager != null &&
                        recipient != null && isTransferable,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("transferDocument.submitButton"),
                ) {
                    val signer = actingIdentity ?: return@SubmitButton
                    val recipientSel = recipient ?: return@SubmitButton
                    val docIdBytes = Base58.decodeIdentifier(documentIdText.trim())
                        ?: return@SubmitButton
                    val recipientBytes = recipientSel.identityIdHex.hexToBytes()
                    submitDocumentTransaction(
                        begin = { isSubmitting = true; transferSuccess = null },
                        end = { isSubmitting = false },
                        hold = { isHeld = true },
                        fail = { error = it },
                        scope = scope,
                    ) {
                        val (wallet, mgr) = resolveWallet(container, signer)
                        mgr.documentTransactions.transfer(
                            walletHandle = wallet,
                            ownerId = signer.identityId,
                            contractId = contractIdBytes,
                            documentType = typeName,
                            documentId = docIdBytes,
                            recipientId = recipientBytes,
                            signerHandle = mgr.signerHandle,
                        )
                        transferSuccess = "Transferred to ${recipientSel.label}."
                        probeTick++
                    }
                }
            }
        }
    }

    if (showDeleteConfirm) {
        AlertDialog(
            onDismissRequest = { showDeleteConfirm = false },
            title = { Text("Delete document?") },
            text = {
                Text("This permanently removes the document ${truncateMiddle(documentIdText.trim(), 8, 6)}.")
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        showDeleteConfirm = false
                        val signer = actingIdentity ?: return@TextButton
                        val docIdBytes = Base58.decodeIdentifier(documentIdText.trim())
                            ?: return@TextButton
                        submitDocumentTransaction(
                            begin = { isSubmitting = true; deleteSuccess = null },
                            end = { isSubmitting = false },
                            hold = { isHeld = true },
                            fail = { error = it },
                            scope = scope,
                        ) {
                            val (wallet, mgr) = resolveWallet(container, signer)
                            mgr.documentTransactions.delete(
                                walletHandle = wallet,
                                ownerId = signer.identityId,
                                contractId = contractIdBytes,
                                documentType = typeName,
                                documentId = docIdBytes,
                                signerHandle = mgr.signerHandle,
                            )
                            deleteSuccess = "Deleted on-chain."
                            probed = null
                        }
                    },
                    modifier = Modifier.testTag("deleteDocument.confirm"),
                ) { Text("Delete") }
            },
            dismissButton = {
                TextButton(onClick = { showDeleteConfirm = false }) { Text("Cancel") }
            },
        )
    }

    if (showEraseConfirm) {
        AlertDialog(
            onDismissRequest = { showEraseConfirm = false },
            title = { Text("Erase document history?") },
            text = {
                Text(
                    "This removes up to 100 retained revisions of the deleted document " +
                        "${truncateMiddle(documentIdText.trim(), 8, 6)}. " +
                        "Signing identity: $actingB58. " +
                        "This cannot be undone.",
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        showEraseConfirm = false
                        val signer = actingIdentity ?: return@TextButton
                        val docIdBytes = Base58.decodeIdentifier(documentIdText.trim())
                            ?: return@TextButton
                        submitDocumentTransaction(
                            begin = { isSubmitting = true; eraseSuccess = null },
                            end = { isSubmitting = false },
                            hold = { isHeld = true },
                            fail = { error = it },
                            scope = scope,
                        ) {
                            val mgr = container.walletManagerStore.activeManager.value
                                ?: throw IllegalStateException("Wallet manager not active")
                            val wallet = signer.walletId?.toHex()?.let { mgr.wallets.value[it] }
                                ?: throw IllegalStateException("Identity has no loaded wallet linkage; cannot erase document history")
                            // An erase that may have gone through is held by
                            // submitDocumentTransaction, which reads the
                            // wallet's class: no second erase is offered.
                            val outcome = mgr.documentTransactions.eraseAndObserve(
                                walletHandle = wallet.handle,
                                submittingIdentityId = signer.identityId,
                                contractId = contractIdBytes,
                                documentType = typeName,
                                documentId = docIdBytes,
                                signerHandle = mgr.signerHandle,
                            )
                            eraseSuccess = describeEraseOutcome(outcome)
                        }
                    },
                    modifier = Modifier.testTag("eraseDocument.confirm"),
                ) { Text("Erase") }
            },
            dismissButton = {
                TextButton(onClick = { showEraseConfirm = false }) { Text("Cancel") }
            },
        )
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/** Display the Rust outcome without making another submission decision. */
internal fun describeEraseOutcome(outcome: DocumentEraseOutcome): String = when (outcome) {
    is DocumentEraseOutcome.NotSubmitted -> "Erase not submitted. " + when (outcome.reason) {
        DocumentEraseNotSubmittedReason.ACTIVE -> "The document is active."
        DocumentEraseNotSubmittedReason.ABSENT -> "No retained revisions exist."
        DocumentEraseNotSubmittedReason.NOT_NEWEST_OWNER ->
            "The newest retained revision belongs to ${outcome.owner}. Select that identity."
        DocumentEraseNotSubmittedReason.PREFLIGHT_UNAVAILABLE ->
            "Lifecycle or ownership could not be read; read history before retrying."
    }
    is DocumentEraseOutcome.Submitted -> "Erase submitted; document absence observed. " +
        (outcome.after?.let { describeEraseProgress(outcome.before, it) }
            ?: "Lifecycle not read; query the document history to see what remains.")
}

/** The owner + current field values [DocumentActionsScreen]'s probe reads. */
private data class ProbedActionDocument(
    val ownerBase58: String?,
    /** The document's populated property values (for the replace prefill). */
    val fields: JsonObject,
)

/**
 * Read `$ownerId` and the document's field values off the fetched canonical
 * JSON. Fields live either nested under `data` or at the root alongside the
 * `$`-prefixed system fields, depending on the query surface — prefer `data`,
 * else strip the system fields from the root.
 */
private fun parseActionDocument(json: String): ProbedActionDocument? = try {
    val root = LenientJson.parseToJsonElement(json).jsonObject
    val data = root["data"] as? JsonObject
    val owner = ((root["\$ownerId"] ?: root["ownerId"]) as? JsonPrimitive)?.content
    val fields = data ?: JsonObject(
        root.filterKeys { !it.startsWith("$") && it != "id" && it != "ownerId" },
    )
    ProbedActionDocument(ownerBase58 = owner, fields = fields)
} catch (_: Exception) {
    null
}

/**
 * Overlay the replace form's encoded values on the document's existing
 * (system-stripped) fields. `set_properties` on the Rust side replaces the
 * whole property map, so a field absent from the form output — composite
 * values the form can't represent, or a field that was never populated —
 * carries over from [existing]; a field the user explicitly cleared
 * ([clearedKeys]) is dropped, making preserve / replace / remove three
 * distinct outcomes.
 */
private fun mergeReplaceProperties(
    existing: JsonObject?,
    formJson: String,
    clearedKeys: Set<String> = emptySet(),
): String {
    if (existing == null) return formJson
    val form = LenientJson.parseToJsonElement(formJson).jsonObject
    return JsonObject(
        existing.toMutableMap().apply {
            // Tri-state: a key the user explicitly CLEARED (seeded
            // non-blank → blank) is removed from the replacement; a key the
            // form simply can't represent (composites) or never seeded
            // stays preserved; a filled key is overwritten below.
            clearedKeys.forEach { remove(it) }
            putAll(form)
        },
    ).toString()
}

/**
 * Prefill the replace form's field state from the document's current scalar
 * values, so a replace starts from the existing content. JSON-primitive
 * values are seeded, and typed arrays get one row per stored element (see
 * [typedArraySeedRows]). Objects and other arrays are left blank for the user
 * to re-enter, since their canonical encoding may not round-trip through the
 * string form.
 */
private fun seedReplaceFields(
    fields: JsonObject,
    properties: JsonObject,
    textValues: MutableMap<String, String>,
    boolValues: MutableMap<String, Boolean>,
    touchedBools: MutableSet<String>,
    listValues: MutableMap<String, List<String>>,
) {
    for ((name, propEl) in properties) {
        val prop = propEl as? JsonObject ?: continue
        val typedArray = documentTypedArray(name, prop)
        if (typedArray != null) {
            typedArraySeedRows(typedArray.items, fields[name])?.let { listValues[name] = it }
            continue
        }
        val value = fields[name] as? JsonPrimitive ?: continue
        if (prop.stringField("type") == "boolean") {
            value.content.toBooleanStrictOrNull()?.let {
                boolValues[name] = it
                touchedBools.add(name)
            }
        } else {
            textValues[name] = value.content
        }
    }
}

/**
 * The recipient a transfer goes to: the one [picked], unless it owns the document shown now. It
 * can come to own it after it was picked, by another document id or by the transfer itself.
 */
internal fun transferRecipientFor(picked: RecipientSelection?, ownerIdHex: String?): RecipientSelection? =
    picked?.takeIf { it.identityIdHex != ownerIdHex }

/**
 * Who acts on the document: the identity [picked] by hand, else the document's owner when it
 * is one of ours, else the first of [identities]: without permission rules only the owner may
 * replace, delete or transfer. [ownerBase58] is null until the document is loaded, and stays so
 * for a deleted one, which can still be erased.
 */
internal fun actingIdentityFor(
    picked: IdentityEntity?,
    identities: List<IdentityEntity>,
    ownerBase58: String?,
): IdentityEntity? = picked
    ?: identities.firstOrNull { Base58.encode(it.identityId) == ownerBase58 }
    ?: identities.firstOrNull()
