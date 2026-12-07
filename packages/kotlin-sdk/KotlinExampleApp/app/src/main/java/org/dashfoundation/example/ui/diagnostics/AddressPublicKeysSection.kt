package org.dashfoundation.example.ui.diagnostics

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.queries.AddressPublicKeyEntry
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton

/**
 * The public keys some Platform addresses have stored (ADDR-12): port of
 * `GetAddressesPublicKeysView.swift` / `GetAddressesPublicKeysViewModel.swift`, through
 * `Sdk.addresses.fetchPublicKeys` (`dash_sdk_addresses_fetch_public_keys`). One address per
 * line as the hex of its storage bytes, of any type; Rust decodes them. Test tags are the iOS
 * accessibility identifiers.
 */
@Composable
internal fun AddressPublicKeysSection(sdk: Sdk?) {
    val scope = rememberCoroutineScope()
    var addressesText by rememberSaveable { mutableStateOf("") }
    var loading by remember { mutableStateOf(false) }
    var entries by remember { mutableStateOf<List<AddressPublicKeyEntry>?>(null) }
    var error by remember { mutableStateOf<String?>(null) }

    FormSection(title = "Get Addresses Public Keys", modifier = Modifier.testTag("addressQueries.getAddressesPublicKeys")) {
        Text(
            "Fetch the public keys Platform addresses have stored (protocol version 16). One " +
                "address per line as hex storage bytes: 21 bytes for P2PKH or P2SH, 33 for P2PQKH " +
                "or P2PQSH.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        OutlinedTextField(
            value = addressesText,
            onValueChange = { addressesText = it },
            label = { Text("Addresses (one per line, hex)") },
            modifier = Modifier
                .fillMaxWidth()
                .testTag("addressPublicKeys.addressesInput"),
        )
        TextButton(onClick = { addressesText = TEST_HEX_ADDRESSES }) { Text("Use Hex Test") }
        SubmitButton(
            text = "Fetch Public Keys",
            isLoading = loading,
            enabled = addressesText.isNotBlank() && sdk != null && !loading,
            modifier = Modifier.testTag("addressPublicKeys.fetchButton"),
        ) {
            val currentSdk = sdk ?: return@SubmitButton
            val lines = addressesText.split("\n").map { it.trim() }.filter { it.isNotEmpty() }
            val addresses = lines.map { hexToBytes(it) }
            val badLine = addresses.indexOfFirst { it == null }
            if (badLine >= 0) {
                entries = null
                error = "Line ${badLine + 1} is not hex"
                return@SubmitButton
            }
            scope.launch {
                loading = true
                runCatching { currentSdk.addresses.fetchPublicKeys(addresses.filterNotNull()) }
                    .onSuccess { entries = it; error = null }
                    .onFailure { entries = null; error = it.message ?: "Query failed." }
                loading = false
            }
        }
        error?.let {
            Text(
                it,
                color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("addressPublicKeys.error"),
            )
        }
        entries?.forEachIndexed { index, entry ->
            Column(modifier = Modifier.fillMaxWidth().testTag("addressPublicKeys.row.$index")) {
                Text(
                    entry.addressBytes.toHex(),
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                val key = entry.publicKey
                if (key == null) {
                    Text("No stored key", style = MaterialTheme.typography.bodySmall)
                } else {
                    Text("Key type ${key.keyType}, ${key.data.size} bytes", style = MaterialTheme.typography.bodySmall)
                    Text(
                        key.data.toHex(),
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

/** A P2PQKH address (`02`) and a P2PKH one (`00`), as iOS's "Use Hex Test". */
private val TEST_HEX_ADDRESSES = "02" + "11".repeat(32) + "\n" + "00" + "22".repeat(20)

/** The bytes of an even-length hex string, or null. The address length is Rust's to judge. */
private fun hexToBytes(input: String): ByteArray? {
    if (input.length % 2 != 0 || !input.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' }) return null
    return input.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
}

private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }
