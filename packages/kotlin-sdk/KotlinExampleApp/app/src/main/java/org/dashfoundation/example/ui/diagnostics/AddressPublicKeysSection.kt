package org.dashfoundation.example.ui.diagnostics

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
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
 * line, of any type, as bech32m (read by Rust through `PlatformAddressText.storageBytes`) or
 * as the hex of its storage bytes; Rust decodes them. Test tags are the iOS accessibility
 * identifiers.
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
                "address per line, as bech32m or as the hex of its storage bytes: 21 bytes for " +
                "P2PKH or P2SH, 33 for P2PQKH or P2PQSH.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        OutlinedTextField(
            value = addressesText,
            onValueChange = { addressesText = it },
            label = { Text("Addresses (one per line, bech32m or hex)") },
            modifier = Modifier
                .fillMaxWidth()
                .testTag("addressPublicKeys.addressesInput"),
        )
        Row {
            TextButton(onClick = { addressesText = TEST_BECH32M_ADDRESSES }) { Text("Use Bech32m Test") }
            TextButton(onClick = { addressesText = TEST_HEX_ADDRESSES }) { Text("Use Hex Test") }
        }
        SubmitButton(
            text = "Fetch Public Keys",
            isLoading = loading,
            enabled = addressesText.isNotBlank() && sdk != null && !loading,
            modifier = Modifier.testTag("addressPublicKeys.fetchButton"),
        ) {
            val currentSdk = sdk ?: return@SubmitButton
            val addresses = addressLinesStorageBytes(addressesText).getOrElse {
                entries = null
                error = it.message
                return@SubmitButton
            }
            scope.launch {
                loading = true
                runCatching { currentSdk.addresses.fetchPublicKeys(addresses) }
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

/** A P2PQKH address and a P2PKH one as bech32m strings, as iOS's "Use Bech32m Test". */
private const val TEST_BECH32M_ADDRESSES =
    "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592q\n" +
        "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl"

private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }
