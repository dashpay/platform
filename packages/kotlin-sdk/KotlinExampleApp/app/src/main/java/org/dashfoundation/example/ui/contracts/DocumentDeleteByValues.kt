package org.dashfoundation.example.ui.contracts

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.LenientJson
import org.dashfoundation.example.util.prettyPrintJson

// Deleting a document of an `indexOnly` type (DOC-26). Such a type keeps no
// document row, so its delete carries the values that identify its entries.

/** The one system field a delete by values takes, for a type whose entries commit to it. */
private const val CREATED_AT = "\$createdAt"

/**
 * The values that identify the entries of [document], as a search returned it:
 * its own properties and, when it has one, its `$createdAt` (a document without one
 * is returned with null, which the wallet refuses). Every other system field is left
 * out, as the wallet refuses them. The result carries both side by
 * side (`document_to_json` in rs-sdk-ffi), a system field by its `$`, so a
 * property may have any other name, `data` and `id` included.
 */
internal fun indexOnlyDeleteValues(document: JsonObject): JsonObject {
    return JsonObject(
        document.filter { (name, value) -> !name.startsWith("$") || (name == CREATED_AT && value !is JsonNull) },
    )
}

/** [indexOnlyDeleteValues] of the document JSON a row passed on, ready to edit; empty object without one. */
internal fun indexOnlyDeleteValuesText(documentJson: String): String {
    val document = runCatching { LenientJson.parseToJsonElement(documentJson) as? JsonObject }.getOrNull()
        ?: return "{}"
    return prettyPrintJson(indexOnlyDeleteValues(document).toString())
}

/** The owner a search result names, base58; null without one. */
internal fun documentOwner(documentJson: String): String? =
    runCatching { LenientJson.parseToJsonElement(documentJson) as? JsonObject }.getOrNull()
        ?.stringField("\$ownerId")

/**
 * The delete of an `indexOnly` document, in place of the delete by id, which
 * the wallet refuses for such a type. The values are prefilled from the search
 * result and can be edited; the wallet judges them before it signs.
 */
@Composable
internal fun DeleteByValuesSection(
    valuesJson: String,
    onValuesJson: (String) -> Unit,
    enabled: Boolean,
    isSubmitting: Boolean,
    result: String?,
    onDelete: () -> Unit,
) {
    var confirming by remember { mutableStateOf(false) }
    FormSection(title = "Delete by Values") {
        Text(
            "This document type is index only: its entries are the documents, and a delete names them by " +
                "their values. They are the document's own properties as it was created, and its " +
                "$CREATED_AT in milliseconds when the type's entries hold it.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        OutlinedTextField(
            value = valuesJson,
            onValueChange = onValuesJson,
            label = { Text("Values (JSON)") },
            enabled = !isSubmitting,
            minLines = 3,
            textStyle = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
            modifier = Modifier.fillMaxWidth().testTag("documentDeleteByValues.values"),
        )
        SubmitButton(
            text = "Delete by Values…",
            isLoading = isSubmitting,
            enabled = enabled,
            modifier = Modifier.fillMaxWidth().testTag("documentDeleteByValues.submit"),
        ) { confirming = true }
        result?.let {
            Text(
                it,
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.primary,
                modifier = Modifier.testTag("documentDeleteByValues.result"),
            )
        }
    }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text("Delete document?") },
            text = { Text("This permanently removes the index entries with these values.") },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = false
                        onDelete()
                    },
                    modifier = Modifier.testTag("documentDeleteByValues.confirm"),
                ) { Text("Delete", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { confirming = false }) { Text("Cancel") } },
        )
    }
}

/**
 * Said after a delete by values returned. An index-only document keeps no row,
 * so the proof of its absence would hold even had it never existed.
 */
internal const val DELETED_BY_VALUES =
    "Platform proved that no entry has these values. That does not prove that this delete removed one."
