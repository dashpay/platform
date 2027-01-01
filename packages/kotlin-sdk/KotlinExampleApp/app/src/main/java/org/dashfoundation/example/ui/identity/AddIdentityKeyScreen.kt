package org.dashfoundation.example.ui.identity

import androidx.activity.compose.BackHandler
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
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.services.IdentityKeyAdditionFlow
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ConfirmedReleaseButton
import org.dashfoundation.example.ui.components.EmissionKey
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.contracts.ParsedContract
import org.dashfoundation.example.ui.credits.rememberManagedWalletFor
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.mayHaveGoneThroughMessage
import org.dashfoundation.example.util.paymentMayHaveGoneThrough

/**
 * Form for adding a new public key to an existing identity — port of
 * `AddIdentityKeyView.swift`. The form constrains the user's choices to
 * combinations Drive accepts:
 *
 * - Authentication → Critical / High / Medium, no contract bounds
 * - Encryption / Decryption → Medium (locked), contract bounds required, a
 *   secp256k1 key or a key exchange (ML-KEM) key
 * - Transfer → Critical (locked), no bounds
 *
 * Master / System / Voting / Owner aren't pickable — the first three are
 * minted at registration; Owner keys belong to masternode tooling.
 *
 * Submit runs [IdentityKeyAdditionFlow.prepareKeys] (derive → Keystore
 * persist → [org.dashfoundation.dashsdk.identity.IdentityPubkey]) and then
 * `PlatformWalletManager.identityUpdates.update` — the same
 * `platform_wallet_update_identity_with_signer` call Swift makes. The
 * derive step runs `PlatformWalletManager.deriveIdentityKeyPair` with the
 * picked key type.
 *
 * The pickers offer the types the wallet derives ([SIGNING_KEY_TYPES],
 * [ENCRYPTION_KEY_TYPES]), not a list of what the network takes: the types
 * added at protocol version 16 are refused below it, and which level takes a
 * type is Rust's and Platform's rule, whose refusal is shown.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AddIdentityKeyScreen(identityIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()

    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }
    val network by appState.currentNetwork.collectAsStateWithLifecycle()

    val identity by remember(idBytes) {
        container.database.identityDao().observeByIdentityId(idBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val keys by container.database.publicKeyDao()
        .observeByIdentityId(org.dashfoundation.example.util.Base58.encode(idBytes))
        .collectAsStateWithLifecycle(initialValue = emptyList())
    val savedContracts by remember(network.ffiValue) {
        container.database.dataContractDao().observeByNetwork(network.ffiValue)
    }.collectEachAsStateWithLifecycle(initialValue = emptyList())

    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallet = rememberManagedWalletFor(identity?.walletId)

    var keyType by remember { mutableStateOf(KeyType.ECDSA_SECP256K1) }
    var encryptionKeyType by remember { mutableStateOf(KeyType.ECDSA_SECP256K1) }
    var purpose by remember { mutableStateOf(KeyPurpose.AUTHENTICATION) }
    var authSecurityLevel by remember { mutableStateOf(SecurityLevel.HIGH) }
    var boundEntry by remember { mutableStateOf<BoundsPickerEntry?>(null) }
    var boundDocumentTypeName by remember { mutableStateOf("") }
    var isSubmitting by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    // Why no key is added: an earlier update may have been sent, so its key may be on the
    // identity. Kept on the device, so it outlives this screen.
    val holds = remember(network) { container.requestHolds("identityKeys.${network.ffiValue}") }
    var heldFor by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(holds, identityIdHex) {
        try {
            heldFor = holds.all()[identityIdHex]
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = "The state of an earlier request could not be read: ${e.message}"
        }
    }
    // Leaving would drop the answer of the update in flight.
    BackHandler(enabled = isSubmitting) {}

    // Locked combinations (← AddIdentityKeyView.effectiveKeyType /
    // effectiveSecurityLevel): a key to encrypt to is a secp256k1 key (ECDH)
    // or an ML-KEM one, and DPP pins its level to MEDIUM; TRANSFER is
    // protocol-locked to CRITICAL.
    val boundsRequired = purpose == KeyPurpose.ENCRYPTION || purpose == KeyPurpose.DECRYPTION
    val effectiveKeyType = if (boundsRequired) encryptionKeyType else keyType
    val effectiveSecurityLevel = when (purpose) {
        KeyPurpose.TRANSFER -> SecurityLevel.CRITICAL
        KeyPurpose.ENCRYPTION, KeyPurpose.DECRYPTION -> SecurityLevel.MEDIUM
        else -> authSecurityLevel
    }
    val nextKeyId = IdentityKeyAdditionFlow.nextKeyId(keys.map { it.keyId })

    // Bounds picker entries: DashPay (system, always available) first,
    // then user-saved contracts on this network (duplicates skipped).
    val pickerEntries = remember(EmissionKey(savedContracts)) {
        val system = listOf(dashPaySystemEntry())
        val systemIds = system.map { it.idHex }.toSet()
        system + savedContracts
            .filter { it.id.toHexLocal() !in systemIds }
            .map { entity ->
                BoundsPickerEntry(
                    idHex = entity.id.toHexLocal(),
                    displayName = entity.name,
                    allowsContractScope = true,
                    documentTypes = ParsedContract.from(entity)
                        ?.documentTypes?.keys?.sorted().orEmpty(),
                )
            }
    }
    val documentTypeRequired = boundEntry?.allowsContractScope == false
    val contractBoundsMissing = boundsRequired &&
        (boundEntry == null || (documentTypeRequired && boundDocumentTypeName.isBlank()))

    val canSubmit = !isSubmitting && heldFor == null && wallet != null && manager != null &&
        effectiveKeyType != KeyType.BLS12_381 && !contractBoundsMissing

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Add Identity Key") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !isSubmitting) {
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
            FormSection(title = "New Key") {
                AccessiblePicker(
                    label = "Key Type",
                    options = if (boundsRequired) ENCRYPTION_KEY_TYPES else SIGNING_KEY_TYPES,
                    selected = effectiveKeyType,
                    optionLabel = { it.displayName() },
                    testTag = "addIdentityKey.keyTypePicker",
                    optionTestTag = { "addIdentityKey.keyType.${it.name}" },
                    onSelected = {
                        if (boundsRequired) {
                            encryptionKeyType = it
                        } else {
                            keyType = it
                            authSecurityLevel = presetLevel(it, authSecurityLevel)
                        }
                    },
                )
                if (effectiveKeyType.ffiValue >= KeyType.ML_DSA_65.ffiValue) {
                    Text(
                        "A key type added at protocol version 16: a network below it refuses the key.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("addIdentityKey.newTypeNote"),
                    )
                }
                if (effectiveKeyType == KeyType.ECDSA_P384) {
                    Text(
                        "Above Medium, and for Transfer, Platform refuses a lasting P-384 key. It takes one " +
                            "with an expiry for Authentication, which this form cannot set.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("addIdentityKey.p384Note"),
                    )
                }
                AccessiblePicker(
                    label = "Purpose",
                    options = listOf(
                        KeyPurpose.AUTHENTICATION, KeyPurpose.ENCRYPTION,
                        KeyPurpose.DECRYPTION, KeyPurpose.TRANSFER,
                    ),
                    selected = purpose,
                    optionLabel = { it.displayName() },
                    testTag = "addIdentityKey.purposePicker",
                    onSelected = { newPurpose ->
                        purpose = newPurpose
                        // Reset bounds when leaving Encryption/Decryption so a
                        // stale binding can't ride along (← Swift onChange).
                        if (newPurpose != KeyPurpose.ENCRYPTION &&
                            newPurpose != KeyPurpose.DECRYPTION
                        ) {
                            boundEntry = null
                            boundDocumentTypeName = ""
                        }
                    },
                )
                when (purpose) {
                    KeyPurpose.TRANSFER -> LabeledContent("Security Level", "Critical")
                    KeyPurpose.ENCRYPTION, KeyPurpose.DECRYPTION ->
                        LabeledContent("Security Level", "Medium")
                    else -> AccessiblePicker(
                        label = "Security Level",
                        options = listOf(
                            SecurityLevel.CRITICAL, SecurityLevel.HIGH, SecurityLevel.MEDIUM,
                        ),
                        selected = authSecurityLevel,
                        optionLabel = { it.displayName() },
                        testTag = "addIdentityKey.securityLevelPicker",
                        onSelected = { authSecurityLevel = it },
                    )
                }
            }

            if (boundsRequired) {
                FormSection(title = "Contract Bounds (required)") {
                    AccessiblePicker(
                        label = "Contract",
                        options = listOf<BoundsPickerEntry?>(null) + pickerEntries,
                        selected = boundEntry,
                        optionLabel = { it?.displayName ?: "Select a contract" },
                        testTag = "addIdentityKey.boundsContractPicker",
                        onSelected = { entry ->
                            boundEntry = entry
                            // Switching contracts invalidates the doc-type pick;
                            // auto-pick the single required type (DashPay →
                            // contactRequest), else default to contract scope.
                            boundDocumentTypeName =
                                if (entry != null && !entry.allowsContractScope &&
                                    entry.documentTypes.size == 1
                                ) {
                                    entry.documentTypes.first()
                                } else {
                                    ""
                                }
                        },
                    )
                    val docTypes = boundEntry?.documentTypes.orEmpty()
                    if (docTypes.isNotEmpty()) {
                        val options = if (documentTypeRequired) docTypes else listOf("") + docTypes
                        AccessiblePicker(
                            label = if (documentTypeRequired) {
                                "Document Type (required)"
                            } else {
                                "Document Type (optional)"
                            },
                            options = options,
                            selected = boundDocumentTypeName,
                            optionLabel = { it.ifEmpty { "Any document type" } },
                            testTag = "addIdentityKey.boundsDocTypePicker",
                            onSelected = { boundDocumentTypeName = it },
                        )
                    }
                    Text(
                        if (documentTypeRequired) {
                            "This contract requires the key to be bound to a specific " +
                                "document type — a contract-scope-only bound is rejected " +
                                "at submit."
                        } else {
                            "Encryption / decryption keys must be scoped to a specific " +
                                "contract. A document type narrows the scope further; " +
                                "leaving it blank covers all the contract's document types."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }

            FormSection(title = "Slot") {
                LabeledContent("Auto-assigned key id", "#$nextKeyId")
                Text(
                    "Picked as max(existingKeyIds) + 1. Slots are non-recyclable — " +
                        "disabled keys leave a hole in the range; new keys always " +
                        "extend past the highest ever used.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            if (effectiveKeyType == KeyType.BLS12_381) {
                Text(
                    "BLS derivation is not yet wired through the FFI for this flow. " +
                        "Pick ECDSA secp256k1 or ECDSA Hash160 to add a key now.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }

            if (identity != null && identity?.walletId == null) {
                Text(
                    "Identity has no wallet linkage; cannot derive new keys.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }

            heldFor?.takeIf { !isSubmitting }?.let { why ->
                Text(
                    why,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("addIdentityKey.hold"),
                )
                ConfirmedReleaseButton(
                    testTag = "addIdentityKey.release",
                    label = "Outcome checked: allow another key",
                    dialogTitle = "Allow another key?",
                    dialogText = "Release only after the identity's keys, read again from Platform, show whether " +
                        "the key was added. Another update may otherwise be paid for twice.",
                ) {
                    scope.launch {
                        try {
                            holds.end(identityIdHex)
                            heldFor = null
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            error = "The release could not be recorded on this device: ${e.message}"
                        }
                    }
                }
            }

            SubmitButton(
                text = "Add Key",
                isLoading = isSubmitting,
                enabled = canSubmit,
                modifier = Modifier.fillMaxWidth().testTag("addIdentityKey.submit"),
            ) {
                val w = wallet ?: return@SubmitButton
                val mgr = manager ?: return@SubmitButton
                val ident = identity ?: return@SubmitButton
                val bounds: ContractBounds? = if (boundsRequired) {
                    val entry = boundEntry ?: return@SubmitButton
                    val trimmedType = boundDocumentTypeName.trim()
                    if (trimmedType.isEmpty()) {
                        ContractBounds.SingleContract(entry.idHex.hexToBytes())
                    } else {
                        ContractBounds.SingleContractDocumentType(
                            entry.idHex.hexToBytes(), trimmedType,
                        )
                    }
                } else {
                    null
                }
                val spec = IdentityKeyAdditionFlow.KeySpec(
                    keyType = effectiveKeyType,
                    purpose = purpose,
                    securityLevel = effectiveSecurityLevel,
                    contractBounds = bounds,
                )
                isSubmitting = true
                scope.launch {
                    var wasRecorded = false
                    try {
                        val rows = IdentityKeyAdditionFlow.prepareKeys(
                            specs = listOf(spec),
                            existingKeyIds = keys.map { it.keyId },
                            identityIndex = ident.identityIndex,
                            walletStorage = container.walletStorage,
                            walletId = w.walletId,
                            identityId = idBytes,
                            // Real slot derive of the spec's key type via the
                            // manager's resolver-keyed FFI; Rust gives the
                            // key's data as the identity will hold it.
                            deriver = { identityIndex, keyId, keyType ->
                                val (priv, publicKeyData) = mgr.deriveIdentityKeyPair(
                                    walletId = w.walletId,
                                    keyType = keyType,
                                    identityIndex = identityIndex,
                                    keyIndex = keyId,
                                )
                                IdentityKeyAdditionFlow.DerivedKey(
                                    publicKeyData = publicKeyData,
                                    privateKey = priv,
                                )
                            },
                        )
                        // Recorded before the update leaves: whatever ends this screen, the
                        // device knows that it may have been sent.
                        val earlier = holds.begin(identityIdHex)
                        if (earlier != null) {
                            heldFor = earlier
                            return@launch
                        }
                        wasRecorded = true
                        mgr.identityUpdates.update(
                            walletHandle = w.handle,
                            identityId = idBytes,
                            addPublicKeys = rows,
                            signerHandle = mgr.signerHandle,
                        )
                        // Should the record stay, the form offers its release.
                        runCatching { holds.end(identityIdHex) }
                        navController.popBackStack()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        if (wasRecorded && paymentMayHaveGoneThrough(e)) {
                            val why = mayHaveGoneThroughMessage(e)
                            heldFor = why
                            error = why
                            runCatching { holds.keep(identityIdHex, why) }
                        } else {
                            error = errorMessageWithCode(e) ?: "Add key failed"
                            if (wasRecorded) runCatching { holds.end(identityIdHex) }
                        }
                    } finally {
                        isSubmitting = false
                    }
                }
            }
        }
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/**
 * The Authentication level the form presets when [keyType] is picked: Medium
 * for P-384, the one level at which Platform takes a lasting key of it, and
 * [current] for any other. The user can still change it, and the wallet checks
 * the key before it signs.
 */
internal fun presetLevel(keyType: KeyType, current: SecurityLevel): SecurityLevel =
    if (keyType == KeyType.ECDSA_P384) SecurityLevel.MEDIUM else current

/** The types of key that sign which the form offers, as the wallet derives them; BLS is shown as not derivable. */
internal val SIGNING_KEY_TYPES = listOf(
    KeyType.ECDSA_SECP256K1, KeyType.ECDSA_HASH160, KeyType.ECDSA_P384, KeyType.ML_DSA_65_ECDSA_P384,
    KeyType.ML_DSA_65_ECDSA_P384_HASH256, KeyType.ML_DSA_65, KeyType.ML_DSA_65_HASH256, KeyType.ML_DSA_44,
    KeyType.SLH_DSA_SHA2_128S, KeyType.BLS12_381,
)

/** The types of key to encrypt to which the form offers, as the wallet derives them. */
internal val ENCRYPTION_KEY_TYPES = listOf(
    KeyType.ECDSA_SECP256K1, KeyType.ML_KEM_768, KeyType.ML_KEM_1024, KeyType.ML_KEM_768_ECDH_P384,
)

/**
 * Unified row shape for the bounds picker — covers the static system
 * registry and per-network Room contract rows (← Swift
 * `BoundsPickerEntry`).
 */
private data class BoundsPickerEntry(
    val idHex: String,
    val displayName: String,
    /**
     * Mirrors the contract-level `requiresIdentityEncryptionBoundedKey`
     * flag — when false, `ContractBounds.SingleContract` is rejected by
     * DPP and a document type must be picked.
     */
    val allowsContractScope: Boolean,
    val documentTypes: List<String>,
)

/**
 * DashPay — the one system contract whose schema declares
 * `requiresIdentityEncryptionBoundedKey` (on `contactRequest` only, so
 * contract scope is not allowed). The contract id + document type come from
 * the SDK's single source of truth
 * ([org.dashfoundation.dashsdk.identity.RegistrationKeys]), the same policy the
 * registration flow provisions its DashPay keys from.
 */
private fun dashPaySystemEntry(): BoundsPickerEntry = BoundsPickerEntry(
    idHex = org.dashfoundation.dashsdk.identity.RegistrationKeys.DASHPAY_CONTRACT_ID.toHexLocal(),
    displayName = "DashPay (System)",
    allowsContractScope = false,
    documentTypes = listOf(
        org.dashfoundation.dashsdk.identity.RegistrationKeys.DASHPAY_CONTACT_REQUEST_DOCUMENT_TYPE,
    ),
)

private fun ByteArray.toHexLocal(): String = joinToString("") { "%02x".format(it) }

private fun KeyType.displayName(): String = when (this) {
    KeyType.ECDSA_SECP256K1 -> "ECDSA secp256k1"
    KeyType.ECDSA_HASH160 -> "ECDSA Hash160"
    KeyType.BLS12_381 -> "BLS12-381"
    KeyType.BIP13_SCRIPT_HASH -> "BIP13 Script Hash"
    KeyType.EDDSA_25519_HASH160 -> "EdDSA 25519 Hash160"
    KeyType.ML_DSA_65 -> "ML-DSA-65"
    KeyType.ML_KEM_768 -> "ML-KEM-768"
    KeyType.ML_KEM_1024 -> "ML-KEM-1024"
    KeyType.SLH_DSA_SHA2_128S -> "SLH-DSA-SHA2-128s"
    KeyType.ML_DSA_65_HASH256 -> "ML-DSA-65 Hash256"
    KeyType.ECDSA_P384 -> "ECDSA P-384"
    KeyType.ML_DSA_65_ECDSA_P384 -> "ML-DSA-65 ECDSA P-384"
    KeyType.ML_DSA_44 -> "ML-DSA-44"
    KeyType.ML_KEM_768_ECDH_P384 -> "ML-KEM-768 ECDH P-384"
    KeyType.ML_DSA_65_ECDSA_P384_HASH256 -> "ML-DSA-65 ECDSA P-384 Hash256"
}

private fun KeyPurpose.displayName(): String = when (this) {
    KeyPurpose.AUTHENTICATION -> "Authentication"
    KeyPurpose.ENCRYPTION -> "Encryption"
    KeyPurpose.DECRYPTION -> "Decryption"
    KeyPurpose.TRANSFER -> "Transfer"
    KeyPurpose.SYSTEM -> "System"
    KeyPurpose.VOTING -> "Voting"
    KeyPurpose.OWNER -> "Owner"
}

private fun SecurityLevel.displayName(): String = when (this) {
    SecurityLevel.MASTER -> "Master"
    SecurityLevel.CRITICAL -> "Critical"
    SecurityLevel.HIGH -> "High"
    SecurityLevel.MEDIUM -> "Medium"
}
