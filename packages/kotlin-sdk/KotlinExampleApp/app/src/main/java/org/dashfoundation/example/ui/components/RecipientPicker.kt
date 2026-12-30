package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.LenientJson
import org.dashfoundation.example.util.toHex
import org.dashfoundation.example.util.truncateMiddle

/**
 * A 32-byte identity selection produced by [RecipientPicker] —
 * port of `RecipientSelection` (RecipientPickerView.swift).
 * [identityIdHex] is the hex form (nav-arg / FFI friendly); [label] is
 * the human-readable form for the confirmation summary.
 */
data class RecipientSelection(
    val identityIdHex: String,
    val label: String,
)

/** Keeps a [RecipientSelection] over a rotation and process death. */
internal val RecipientSelectionSaver = listSaver<RecipientSelection?, String>(
    save = { it?.let { s -> listOf(s.identityIdHex, s.label) } ?: emptyList() },
    restore = { if (it.size == 2) RecipientSelection(it[0], it[1]) else null },
)

/** The identity whose id [text] holds, as base58 or hex; null for anything else and for [excludeIdentityIdHex]. */
internal fun manualRecipient(text: String, excludeIdentityIdHex: String?): RecipientSelection? {
    val trimmed = text.trim()
    val idHex = Base58.decodeIdentifier(trimmed)?.toHex()?.takeIf { it != excludeIdentityIdHex } ?: return null
    return RecipientSelection(idHex, truncateMiddle(trimmed, 6, 4))
}

/**
 * Reusable recipient slot for the credit, token and document forms — port of
 * `RecipientPickerView.swift`, with all three of its source modes:
 * local identities (IdentityDao, network-scoped), DPNS name resolution
 * (debounced `sdk.dpns.resolve`, matching the iOS `scheduleDpnsResolve`
 * flow), and manual base58 (or hex) entry with on-the-fly validation.
 *
 * [selection] is only ever the recipient of what the picker shows: it is
 * dropped with the first change of the name or id, before a lookup starts, and
 * with a change of [networkRaw], so a form that is on while there is a
 * selection cannot pay an earlier one.
 *
 * testTags reuse the iOS accessibility identifiers
 * (`recipient.identityPicker`, `recipient.identity.<base58>`).
 */
@Composable
fun RecipientPicker(
    selection: RecipientSelection?,
    onSelectionChange: (RecipientSelection?) -> Unit,
    networkRaw: Int,
    excludeIdentityIdHex: String? = null,
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val sdk by appState.sdk.collectAsStateWithLifecycle()
    val identitiesFlow = remember(networkRaw) {
        container.database.identityDao().observeWalletOwnedByNetwork(networkRaw)
    }
    val identities by identitiesFlow.collectEachAsStateWithLifecycle(initialValue = emptyList())
    val resolveName = remember(sdk) {
        sdk?.let { active -> RecipientNameLookup { name -> active.dpns.resolve(name) } }
    }

    RecipientPickerContent(
        selection, onSelectionChange, networkRaw, identities, resolveName, excludeIdentityIdHex,
    )
}

/** Looks a DPNS name up: its record as JSON; null, blank or an exception when there is none. */
internal fun interface RecipientNameLookup {
    suspend fun resolve(name: String): String?
}

/** [RecipientPicker] over the [identities] and the name lookup it was given; null [resolveName] while there is no SDK. */
@Composable
internal fun RecipientPickerContent(
    selection: RecipientSelection?,
    onSelectionChange: (RecipientSelection?) -> Unit,
    networkRaw: Int,
    identities: List<IdentityEntity>,
    resolveName: RecipientNameLookup?,
    excludeIdentityIdHex: String?,
) {
    var mode by rememberSaveable { mutableStateOf(0) } // 0 = Identities, 1 = DPNS, 2 = Manual
    var pastedBase58 by rememberSaveable { mutableStateOf("") }
    var dpnsInput by rememberSaveable { mutableStateOf("") }
    // null = idle/blank; "resolving"/"notFound"/"failed:<msg>" are transient
    // status strings surfaced under the DPNS field, mirroring the iOS
    // `dpnsState` enum. A successful resolution reports via onSelectionChange
    // and clears the status.
    var dpnsStatus by remember { mutableStateOf<String?>(null) }

    // An identity of one network is none on another, however it was entered. Kept with
    // the form, so that a restored form keeps its recipient while the network is the same.
    var shownNetwork by rememberSaveable { mutableStateOf(networkRaw) }
    LaunchedEffect(networkRaw) {
        if (shownNetwork != networkRaw) {
            shownNetwork = networkRaw
            pastedBase58 = ""
            onSelectionChange(null)
        }
    }

    val candidates = identities.filter { it.identityId.toHex() != excludeIdentityIdHex }

    // Debounced DPNS resolution — mirrors RecipientPickerView.swift's
    // `scheduleDpnsResolve` (250ms debounce, late-arrival tolerant via the
    // LaunchedEffect key re-keying on every keystroke). Uses the already-
    // bridged `dash_sdk_dpns_resolve` (QueriesNative.dpnsResolve → Sdk.dpns).
    LaunchedEffect(dpnsInput, mode, resolveName, networkRaw) {
        if (mode != 1) return@LaunchedEffect
        dpnsStatus = null
        // Also here, not only where the text changes: another SDK or
        // network is asked again, and a lookup begun before is given up.
        onSelectionChange(null)
        val name = dpnsInput.trim()
        if (name.isEmpty()) return@LaunchedEffect
        val lookup = resolveName ?: run {
            dpnsStatus = "failed:SDK not ready"
            return@LaunchedEffect
        }
        delay(250)
        dpnsStatus = "resolving"
        val json = try {
            lookup.resolve(name)
        } catch (cancelled: CancellationException) {
            // Superseded by other text or another source: it has no say in
            // what those show or select.
            throw cancelled
        } catch (_: Exception) {
            // resolve() throws "not found" as an exception; a null/blank JSON
            // is the same "unregistered" outcome.
            null
        }
        ensureActive()
        if (json.isNullOrBlank()) {
            dpnsStatus = "notFound"
            return@LaunchedEffect
        }
        val base58 = runCatching {
            LenientJson.parseToJsonElement(json).jsonObject["identityId"]?.jsonPrimitive?.content
        }.getOrNull()
        val decoded = base58?.let { Base58.decodeIdentifier(it) }
        if (decoded == null || decoded.toHex() == excludeIdentityIdHex) {
            dpnsStatus = if (decoded != null) "failed:That's the sender" else "notFound"
        } else {
            onSelectionChange(RecipientSelection(decoded.toHex(), name))
            dpnsStatus = null
        }
    }

    Column {
        SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
            listOf("Identities", "DPNS", "Manual").forEachIndexed { index, label ->
                SegmentedButton(
                    selected = mode == index,
                    onClick = {
                        if (mode != index) {
                            mode = index
                            dpnsStatus = null
                            // The id left in the Manual field counts again when
                            // it is shown again; a name is looked up again.
                            onSelectionChange(
                                if (index == 2) manualRecipient(pastedBase58, excludeIdentityIdHex) else null,
                            )
                        }
                    },
                    shape = SegmentedButtonDefaults.itemShape(index = index, count = 3),
                    modifier = Modifier.testTag("recipient.mode.$label"),
                ) { Text(label) }
            }
        }

        if (mode == 0) {
            if (candidates.isEmpty()) {
                Text(
                    "No other local identities on this network",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(vertical = 8.dp),
                )
            } else {
                data class Option(val idHex: String?, val label: String)

                val options = listOf(Option(null, "Choose…")) + candidates.map { identity ->
                    Option(
                        idHex = identity.identityId.toHex(),
                        label = identity.mainDpnsName
                            ?: identity.alias
                            ?: truncateMiddle(Base58.encode(identity.identityId), 6, 4),
                    )
                }
                val selected = options.firstOrNull { it.idHex == selection?.identityIdHex }
                    ?: options.first()
                AccessiblePicker(
                    label = "Identity",
                    options = options,
                    selected = selected,
                    optionLabel = { it.label },
                    testTag = "recipient.identityPicker",
                    modifier = Modifier.padding(vertical = 8.dp),
                ) { option ->
                    onSelectionChange(
                        option.idHex?.let { RecipientSelection(it, option.label) },
                    )
                }
            }
        } else if (mode == 1) {
            OutlinedTextField(
                value = dpnsInput,
                onValueChange = {
                    if (it != dpnsInput) onSelectionChange(null)
                    dpnsInput = it
                },
                label = { Text("DPNS name (e.g. alice.dash)") },
                singleLine = true,
                isError = dpnsStatus?.let { it == "notFound" || it.startsWith("failed:") } == true,
                supportingText = {
                    when (val status = dpnsStatus) {
                        null -> {}
                        "resolving" -> Text("Resolving…")
                        "notFound" -> Text("Name not registered")
                        else ->
                            if (status.startsWith("failed:")) {
                                Text("Lookup failed: ${status.removePrefix("failed:")}")
                            }
                    }
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 8.dp)
                    .testTag("recipient.dpnsField"),
            )
        } else {
            val trimmed = pastedBase58.trim()
            val decoded = if (trimmed.isEmpty()) null else Base58.decodeIdentifier(trimmed)
            val isExcluded = decoded != null && decoded.toHex() == excludeIdentityIdHex
            OutlinedTextField(
                value = pastedBase58,
                onValueChange = { newValue ->
                    pastedBase58 = newValue
                    onSelectionChange(manualRecipient(newValue, excludeIdentityIdHex))
                },
                label = { Text("Identity ID (base58 or hex)") },
                singleLine = true,
                isError = trimmed.isNotEmpty() && selection == null,
                supportingText = {
                    if (trimmed.isNotEmpty() && selection == null) {
                        Text(
                            when {
                                isExcluded -> "That's the sender — pick a different recipient."
                                decoded != null -> "Identity id is invalid."
                                else -> "Identity id is neither base58 nor hex."
                            },
                        )
                    }
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 8.dp)
                    .testTag("recipient.manualField"),
            )
        }

        if (selection != null) {
            HorizontalDivider()
            Row(modifier = Modifier.padding(vertical = 8.dp)) {
                Column {
                    Text(selection.label, style = MaterialTheme.typography.bodyMedium)
                    Text(
                        truncateMiddle(selection.identityIdHex, 8, 6),
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}
