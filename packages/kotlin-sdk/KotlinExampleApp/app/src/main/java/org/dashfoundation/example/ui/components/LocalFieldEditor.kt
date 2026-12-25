package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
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

/**
 * Edits one line of text kept for the user, such as an alias. [onSave] receives it trimmed,
 * or null when it was emptied, which clears the stored value. Test tags:
 * `"$identifierPrefix.field"`, `.save` and `.cancel`.
 */
@Composable
internal fun LocalFieldEditor(
    title: String,
    prompt: String,
    initialValue: String,
    identifierPrefix: String,
    onDismiss: () -> Unit,
    onSave: (String?) -> Unit,
) {
    var value by remember { mutableStateOf(initialValue) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = {
            OutlinedTextField(
                value = value,
                onValueChange = { value = it },
                modifier = Modifier.fillMaxWidth().testTag("$identifierPrefix.field"),
                placeholder = { Text(prompt) },
                singleLine = true,
            )
        },
        confirmButton = {
            TextButton(
                onClick = { onSave(value.trim().ifEmpty { null }) },
                modifier = Modifier.testTag("$identifierPrefix.save"),
            ) { Text("Save") }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, modifier = Modifier.testTag("$identifierPrefix.cancel")) {
                Text("Cancel")
            }
        },
    )
}
