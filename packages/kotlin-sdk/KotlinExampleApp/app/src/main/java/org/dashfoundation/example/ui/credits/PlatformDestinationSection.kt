package org.dashfoundation.example.ui.credits

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.PlatformRecipientInput
import org.dashfoundation.example.util.destination
import org.dashfoundation.example.util.toHex
import org.dashfoundation.example.util.truncateMiddle

/** One of the wallet's own addresses a payment can go to. */
internal data class OwnDestination(val label: String, val destination: PlatformAddressDestination) {
    /** The address's storage bytes in hex: what the selection is kept by. */
    val key: String get() = destination.storageBytes.toHex()
}

/**
 * The wallet's own addresses a payment can go to, by Rust's answer: the
 * post-quantum one it offers, or the P2PKH [rows] where it says the network
 * has no post-quantum addresses. Empty while there is no answer.
 */
internal fun ownDestinations(
    recipient: OwnFundingRecipient,
    rows: List<PlatformAddressEntity>,
): List<OwnDestination> = when (recipient) {
    is OwnFundingRecipient.PostQuantum -> listOf(
        OwnDestination(
            "Post-quantum · ${truncateMiddle(recipient.address.bech32m, 14, 8)}",
            recipient.address.destination,
        ),
    )
    OwnFundingRecipient.Classical -> rows
        .sortedWith(compareBy({ it.accountIndex }, { it.addressIndex }))
        .take(MAX_OWN_DESTINATIONS)
        .map { OwnDestination("acct ${it.accountIndex} · ${truncateMiddle(it.address, 14, 8)}", it.destination()) }
    OwnFundingRecipient.Asking, is OwnFundingRecipient.Unavailable -> emptyList()
}

private const val MAX_OWN_DESTINATIONS = 20

/**
 * What the "Destination" section of a form that pays credits to a Platform
 * address holds: one of the wallet's own addresses, or a pasted address of
 * any type.
 */
internal class PlatformDestinationForm(
    private val useOwnWalletState: MutableState<Boolean>,
    private val selectedKeyState: MutableState<String?>,
    private val externalTextState: MutableState<String>,
    val ownRecipient: OwnRecipientState,
    val options: List<OwnDestination>,
    val external: PlatformAddressDestination?,
) {
    var useOwnWallet by useOwnWalletState
    var externalText by externalTextState

    /** The chosen own address; a choice that is no longer offered falls back to the first one. */
    val selected: OwnDestination?
        get() = options.firstOrNull { it.key == selectedKeyState.value } ?: options.firstOrNull()

    /** The address to pay, null while there is none. Whether the network credits it is Rust's to say. */
    val destination: PlatformAddressDestination?
        get() = if (useOwnWallet) selected?.destination else external

    fun select(option: OwnDestination) {
        selectedKeyState.value = option.key
    }
}

/** @param accountIndex the account of [walletId] to receive in; null for Rust's default. */
@Composable
internal fun rememberPlatformDestinationForm(walletId: ByteArray?, accountIndex: Int? = null): PlatformDestinationForm {
    val database = LocalAppContainer.current.database
    val network by LocalAppState.current.currentNetwork.collectAsStateWithLifecycle()
    val useOwnWallet = rememberSaveable { mutableStateOf(true) }
    val selectedKey = rememberSaveable { mutableStateOf<String?>(null) }
    val externalText = rememberSaveable { mutableStateOf("") }

    val ownRecipient = rememberOwnRecipient(walletId, accountIndex, enabled = useOwnWallet.value)
    val rows by remember(walletId?.toHex()) {
        database.platformAddressDao().observeByWallet(walletId ?: ByteArray(0))
    }.collectAsStateWithLifecycle(initialValue = emptyList())
    val options = remember(ownRecipient.recipient, rows) { ownDestinations(ownRecipient.recipient, rows) }
    val external = remember(externalText.value, network) {
        PlatformRecipientInput.destination(externalText.value, network)
    }
    return PlatformDestinationForm(useOwnWallet, selectedKey, externalText, ownRecipient, options, external)
}

/**
 * The "Destination" section of the forms that pay credits to a Platform
 * address (`ADDR-02`, `ID-11`). [tagPrefix] names the form in the test tags.
 * ← Swift `TransferPlatformAddressView.destinationSection`.
 */
@Composable
internal fun PlatformDestinationSection(form: PlatformDestinationForm, tagPrefix: String) {
    FormSection(title = "Destination") {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(
                selected = form.useOwnWallet,
                onClick = { form.useOwnWallet = true },
                label = { Text("My Wallet") },
                modifier = Modifier.testTag("$tagPrefix.destOwn"),
            )
            FilterChip(
                selected = !form.useOwnWallet,
                onClick = { form.useOwnWallet = false },
                label = { Text("External") },
                modifier = Modifier.testTag("$tagPrefix.destExternal"),
            )
        }
        if (form.useOwnWallet) {
            when (val recipient = form.ownRecipient.recipient) {
                OwnFundingRecipient.Asking -> OwnRecipientAsking(tagPrefix)
                is OwnFundingRecipient.Unavailable -> {
                    Note("The wallet has no post-quantum Platform address to pay: ${recipient.message}")
                    OwnRecipientActions(form.ownRecipient, tagPrefix)
                }
                OwnFundingRecipient.Classical, is OwnFundingRecipient.PostQuantum ->
                    if (form.options.isEmpty()) {
                        Note("No platform addresses yet. Sync first, or paste an external address.")
                    }
            }
            form.options.forEachIndexed { index, option ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .selectable(selected = option == form.selected, onClick = { form.select(option) })
                        .testTag("$tagPrefix.own.$index"),
                ) {
                    RadioButton(selected = option == form.selected, onClick = { form.select(option) })
                    Text(option.label, style = MaterialTheme.typography.bodySmall)
                }
            }
        } else {
            val invalid = form.externalText.isNotBlank() && form.external == null
            OutlinedTextField(
                value = form.externalText,
                onValueChange = { form.externalText = it },
                label = { Text("Platform address, or a 20-byte hash in hex") },
                singleLine = true,
                isError = invalid,
                supportingText = {
                    if (invalid) Text("Enter a Platform address of this network, or exactly 40 hex characters.")
                },
                modifier = Modifier.fillMaxWidth().testTag("$tagPrefix.externalHash"),
            )
        }
    }
}

@Composable
private fun Note(text: String) = Text(
    text,
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
)
