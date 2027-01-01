package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.HoldSecureWindow
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.errorMessageWithCode

/** What typing a private key for an identity key came to. */
internal data class ImportedKeyNotice(val text: String, val isError: Boolean)

/**
 * The notice for a private key typed on key [shownKeyId]'s screen that Rust
 * matched to key [storedForKeyId] of the identity, or to none (null). The
 * private key is stored for the key it belongs to, whichever screen it was
 * typed on.
 */
internal fun importedKeyNotice(storedForKeyId: Int?, shownKeyId: Int): ImportedKeyNotice = when (storedForKeyId) {
    null -> ImportedKeyNotice("This private key belongs to no key of this identity. Nothing was stored.", true)
    shownKeyId -> ImportedKeyNotice("Private key validated and stored. This device can now sign with this key.", false)
    else -> ImportedKeyNotice(
        "This private key belongs to key #$storedForKeyId of this identity, not to key #$shownKeyId. It was " +
            "stored for key #$storedForKeyId.",
        false,
    )
}

/**
 * Store the private key of an identity key this device does not hold (ID-32).
 * ← the **Add Private Key** section of `KeyDetailView.swift`.
 *
 * [import] is `PlatformWalletManager.importIdentityPrivateKey`, which has Rust
 * read the text and find the identity key it belongs to, and returns that key's
 * id, or null when the identity has no such key. The typed text is masked, never
 * saved with the screen and cleared once stored.
 */
@Composable
internal fun AddPrivateKeySection(
    shownKeyId: Int,
    enabled: Boolean,
    import: suspend (privateKeyText: String) -> Int?,
    onStored: () -> Unit,
) {
    HoldSecureWindow()
    val scope = rememberCoroutineScope()
    var text by remember { mutableStateOf("") }
    var isImporting by remember { mutableStateOf(false) }
    var notice by remember { mutableStateOf<ImportedKeyNotice?>(null) }

    FormSection(title = "Add Private Key") {
        OutlinedTextField(
            value = text,
            onValueChange = {
                text = it
                notice = null
            },
            label = { Text("Private key (hex or WIF)") },
            singleLine = true,
            enabled = !isImporting,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth().testTag("keyDetail.addPrivateKey.input"),
        )
        SubmitButton(
            text = "Validate and Store",
            isLoading = isImporting,
            enabled = enabled && text.isNotBlank(),
            modifier = Modifier.fillMaxWidth().testTag("keyDetail.addPrivateKey.submit"),
        ) {
            isImporting = true
            notice = null
            scope.launch {
                try {
                    val storedFor = import(text)
                    notice = importedKeyNotice(storedFor, shownKeyId)
                    if (storedFor != null) {
                        text = ""
                        onStored()
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    notice = ImportedKeyNotice(errorMessageWithCode(e) ?: "The key could not be stored.", true)
                } finally {
                    isImporting = false
                }
            }
        }
        notice?.let {
            Text(
                it.text,
                style = MaterialTheme.typography.bodySmall,
                color = if (it.isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary,
                modifier = Modifier.testTag("keyDetail.addPrivateKey.result"),
            )
        }
    }
}
